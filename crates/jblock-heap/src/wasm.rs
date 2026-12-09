//! wasm-bindgen surface of the heap analyzer (loaded lazily by `heap.worker.ts`).

use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
}

/// Version of the heap module (lets the page verify which artifact it loaded).
#[wasm_bindgen(js_name = heapVersion)]
pub fn heap_version() -> String {
    crate::VERSION.to_string()
}

use std::cell::Cell;
use std::io::{self, BufReader};
use std::rc::Rc;

use wasm_bindgen::JsCast;

use crate::gz::{is_gzip, parse_gzip_header, GzInfo, MemberReader, ReadAtReader};
use crate::hprof::{scan_read_with_progress, ScanOutcome};
use crate::source::ReadAt;
use crate::summary::{query_histogram, HeapSummary, HistogramQuery, SummaryBuilder, SummaryOptions};

/// Sequential read size (S2, feat-087: 16 MiB with FileReaderSync).
const CHUNK: usize = 16 << 20;

#[wasm_bindgen]
extern "C" {
    /// The dump as seen from the worker: `{ size, readInto(offset, dest), progress(done, total) }`.
    /// `readInto` must fill `dest` synchronously (FileReaderSync), see U1.
    pub type HeapSource;

    #[wasm_bindgen(method, getter)]
    fn size(this: &HeapSource) -> f64;

    #[wasm_bindgen(method, catch, js_name = readInto)]
    fn read_into(this: &HeapSource, offset: f64, dest: &mut [u8]) -> Result<(), JsValue>;

    #[wasm_bindgen(method)]
    fn progress(this: &HeapSource, done: f64, total: f64);
}

/// [`ReadAt`] over the JS source; remembers the furthest byte read (gzip progress).
struct JsReadAt {
    src: HeapSource,
    size: u64,
    furthest: Rc<Cell<u64>>,
}

impl ReadAt for JsReadAt {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if offset.saturating_add(buf.len() as u64) > self.size {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "read beyond the end of the file"));
        }
        self.src
            .read_into(offset as f64, buf)
            .map_err(|e| io::Error::other(e.as_string().unwrap_or_else(|| format!("{e:?}"))))?;
        self.furthest.set(self.furthest.get().max(offset + buf.len() as u64));
        Ok(())
    }
}

/// What the page shows first: the summary without histogram rows (paged
/// through [`HeapSession::histogram`]) plus how the file was stored.
#[derive(serde::Serialize)]
struct SummaryView<'a> {
    #[serde(flatten)]
    summary: HeapSummary,
    histogram_rows: usize,
    compressed: &'a Option<GzInfo>,
}

/// One analyzed heap dump, kept in the worker (same pattern as `GcSession`).
#[wasm_bindgen]
pub struct HeapSession {
    summary: HeapSummary,
    compressed: Option<GzInfo>,
}

/// Plain objects (not `Map`s: the summary view is flattened, i.e. a map) and
/// `null` for `None`, matching `web/src/heapTypes.ts`.
fn to_js<T: serde::Serialize>(value: &T) -> Result<JsValue, JsValue> {
    let ser = serde_wasm_bindgen::Serializer::new().serialize_maps_as_objects(true).serialize_missing_as_null(true);
    value.serialize(&ser).map_err(|e| JsValue::from_str(&e.to_string()))
}

#[wasm_bindgen]
impl HeapSession {
    /// Stream the whole dump once (plain or gzip) and build the summary.
    pub fn open(src: HeapSource) -> Result<HeapSession, JsValue> {
        let size = src.size() as u64;
        let total = size as f64;
        // Second handle to the same JS object, for progress while `file` is borrowed.
        let notify: HeapSource = AsRef::<JsValue>::as_ref(&src).clone().unchecked_into();
        let furthest = Rc::new(Cell::new(0u64));
        let mut file = JsReadAt { src, size, furthest: furthest.clone() };
        let progress = |_: u64| notify.progress(furthest.get() as f64, total);
        let mut head = vec![0u8; size.min(4096) as usize];
        file.read_exact_at(0, &mut head).map_err(|e| JsValue::from_str(&e.to_string()))?;
        let mut builder = SummaryBuilder::new(SummaryOptions::default());
        let (outcome, compressed) = if is_gzip(&head) {
            let block = parse_gzip_header(&head).and_then(|h| h.hotspot_block_size);
            let mut members = MemberReader::new(BufReader::with_capacity(1 << 20, ReadAtReader::new(&mut file, 0)));
            let out = scan_read_with_progress(&mut members, CHUNK, &mut builder, progress);
            let info = GzInfo { compressed_bytes: size, members: members.members().len() as u64, hotspot_block_size: block };
            (out, Some(info))
        } else {
            (scan_read_with_progress(ReadAtReader::new(&mut file, 0), CHUNK, &mut builder, progress), None)
        };
        let outcome: ScanOutcome = outcome.map_err(|e| JsValue::from_str(&e.to_string()))?;
        notify.progress(total, total);
        if outcome.header.is_none() {
            let why = outcome.error.map_or_else(|| "not an HPROF heap dump".to_string(), |e| e.to_string());
            return Err(JsValue::from_str(&why));
        }
        Ok(HeapSession { summary: builder.finish(&outcome), compressed })
    }

    pub fn summary(&self) -> Result<JsValue, JsValue> {
        // Rows are paged through `histogram()`; everything else is small.
        let summary = HeapSummary { histogram: Vec::new(), ..self.summary.clone() };
        to_js(&SummaryView { summary, histogram_rows: self.summary.histogram.len(), compressed: &self.compressed })
    }

    /// `{ offset, limit, sort: "shallow" | "count" | "name", descending, filter }`.
    pub fn histogram(&self, query: JsValue) -> Result<JsValue, JsValue> {
        let q: HistogramQuery = serde_wasm_bindgen::from_value(query).map_err(|e| JsValue::from_str(&e.to_string()))?;
        to_js(&query_histogram(&self.summary.histogram, &q))
    }
}

/// Scanner throughput benchmark (S2, feat-087): a histogram-shaped visitor fed
/// from JS chunks, so the cost matches the streaming summary pass.
#[cfg(feature = "bench")]
#[wasm_bindgen]
pub struct ScanBench {
    scanner: crate::hprof::Scanner,
    hist: BenchHistogram,
}

#[cfg(feature = "bench")]
#[derive(Default)]
struct BenchHistogram {
    by_class: std::collections::HashMap<u64, (u64, u64)>,
    elements: u64,
    prim_bytes: u64,
}

#[cfg(feature = "bench")]
impl crate::hprof::Visitor for BenchHistogram {
    fn instance(&mut self, i: &crate::hprof::Instance<'_>) {
        let e = self.by_class.entry(i.class_id).or_default();
        e.0 += 1;
        e.1 += i.fields.len() as u64;
    }
    fn obj_array_start(&mut self, a: &crate::hprof::ObjArray) {
        let e = self.by_class.entry(a.class_id).or_default();
        e.0 += 1;
        e.1 += a.len as u64 * 8;
    }
    fn obj_array_elements(&mut self, e: crate::hprof::IdSlice<'_>) {
        self.elements += e.len() as u64;
    }
    fn prim_array(&mut self, a: &crate::hprof::PrimArray) {
        self.prim_bytes += a.len as u64;
    }
}

#[cfg(feature = "bench")]
#[wasm_bindgen]
impl ScanBench {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self { scanner: crate::hprof::Scanner::new(), hist: BenchHistogram::default() }
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Result<(), JsValue> {
        self.scanner.feed(chunk, &mut self.hist).map_err(|e| JsValue::from_str(&e.to_string()))
    }

    /// `[bytes, classes, elements, complete(0/1)]`
    pub fn finish(&mut self) -> Vec<f64> {
        let out = self.scanner.finish(&mut self.hist);
        vec![out.bytes as f64, self.hist.by_class.len() as f64, self.hist.elements as f64, out.complete as u8 as f64]
    }
}

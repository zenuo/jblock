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
use std::collections::HashMap;
use std::io::{self, BufReader};
use std::rc::Rc;

use wasm_bindgen::JsCast;

use crate::dominator::{compute_dominators, AnalysisOptions, DominatorTree};
use crate::estimate::{estimate, MemoryEstimate, WASM32_BUDGET, WASM64_BUDGET};
use crate::gz::{is_gzip, parse_gzip_header, GzInfo, GzReadAt, Member, MemberReader, ReadAtReader};
use crate::hprof::{scan_read_with_progress, ScanOutcome};
use crate::index::{build_index, HeapIndex, IndexOptions};
use crate::inspect::thread_name;
use crate::report::{
    analysis_summary, dominator_page, path_to_root, query_retained, retained_by_class, AnalysisSummary, RetainedQuery,
    RetainedRow,
};
use crate::source::{BlockCache, ReadAt};
use crate::suspects::leak_suspects;
use crate::threadleaks::thread_leaks;
use crate::threads::{thread_details, thread_overview, ThreadRow};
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

    /// A new long-running phase starts (`index`, `link`, `dominators`).
    #[wasm_bindgen(method)]
    fn phase(this: &HeapSource, name: &str);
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
/// through [`HeapSession::histogram`]), how the file was stored, and whether
/// the dominator analysis fits this build's memory budget (D21).
#[derive(serde::Serialize)]
struct SummaryView<'a> {
    #[serde(flatten)]
    summary: HeapSummary,
    histogram_rows: usize,
    compressed: &'a Option<GzInfo>,
    estimate: MemoryEstimate,
    /// Memory budget of this build (wasm32: 3 GiB, wasm64: 12 GiB).
    budget: u64,
    wasm64: bool,
}

/// Result of [`HeapSession::analyze`].
#[derive(serde::Serialize)]
struct AnalysisView {
    #[serde(flatten)]
    summary: AnalysisSummary,
    /// Thread serial (as a string: JS object keys) → `Thread.name`.
    thread_names: HashMap<String, String>,
    /// Whether object contents (field names, strings) can be read back.
    random_access: bool,
}

fn budget() -> u64 {
    if cfg!(target_pointer_width = "64") {
        WASM64_BUDGET
    } else {
        WASM32_BUDGET
    }
}

/// One analyzed heap dump, kept in the worker (same pattern as `GcSession`).
#[wasm_bindgen]
pub struct HeapSession {
    summary: HeapSummary,
    compressed: Option<GzInfo>,
    /// The dump again (JS handle), for the index passes and random reads.
    source: HeapSource,
    size: u64,
    members: Vec<Member>,
    index: Option<HeapIndex>,
    tree: Option<DominatorTree>,
    retained: Option<Vec<RetainedRow>>,
    threads: Option<Vec<ThreadRow>>,
    reader: Option<Box<dyn ReadAt>>,
}

/// Plain objects (not `Map`s: the summary view is flattened, i.e. a map) and
/// `null` for `None`, matching `web/src/heapTypes.ts`.
fn to_js<T: serde::Serialize>(value: &T) -> Result<JsValue, JsValue> {
    let ser = serde_wasm_bindgen::Serializer::new().serialize_maps_as_objects(true).serialize_missing_as_null(true);
    value.serialize(&ser).map_err(|e| JsValue::from_str(&e.to_string()))
}

fn js_err(e: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&e.to_string())
}

fn handle(src: &HeapSource) -> HeapSource {
    AsRef::<JsValue>::as_ref(src).clone().unchecked_into()
}

#[wasm_bindgen]
impl HeapSession {
    /// Stream the whole dump once (plain or gzip) and build the summary.
    pub fn open(src: HeapSource) -> Result<HeapSession, JsValue> {
        let size = src.size() as u64;
        let total = size as f64;
        // Second handle to the same JS object, for progress while `file` is borrowed.
        let notify = handle(&src);
        let source = handle(&src);
        let furthest = Rc::new(Cell::new(0u64));
        let mut file = JsReadAt { src, size, furthest: furthest.clone() };
        let progress = |_: u64| notify.progress(furthest.get() as f64, total);
        let mut head = vec![0u8; size.min(4096) as usize];
        file.read_exact_at(0, &mut head).map_err(js_err)?;
        let mut builder = SummaryBuilder::new(SummaryOptions::default());
        let mut members = Vec::new();
        let (outcome, compressed) = if is_gzip(&head) {
            let block = parse_gzip_header(&head).and_then(|h| h.hotspot_block_size);
            let mut reader = MemberReader::new(BufReader::with_capacity(1 << 20, ReadAtReader::new(&mut file, 0)));
            let out = scan_read_with_progress(&mut reader, CHUNK, &mut builder, progress);
            members = reader.members().to_vec();
            let info = GzInfo { compressed_bytes: size, members: members.len() as u64, hotspot_block_size: block };
            (out, Some(info))
        } else {
            (scan_read_with_progress(ReadAtReader::new(&mut file, 0), CHUNK, &mut builder, progress), None)
        };
        let outcome: ScanOutcome = outcome.map_err(js_err)?;
        notify.progress(total, total);
        if outcome.header.is_none() {
            let why = outcome.error.map_or_else(|| "not an HPROF heap dump".to_string(), |e| e.to_string());
            return Err(JsValue::from_str(&why));
        }
        Ok(HeapSession {
            summary: builder.finish(&outcome),
            compressed,
            source,
            size,
            members,
            index: None,
            tree: None,
            retained: None,
            threads: None,
            reader: None,
        })
    }

    pub fn summary(&self) -> Result<JsValue, JsValue> {
        // Rows are paged through `histogram()`; everything else is small.
        let summary = HeapSummary { histogram: Vec::new(), ..self.summary.clone() };
        let estimate = estimate(&self.summary);
        to_js(&SummaryView {
            summary,
            histogram_rows: self.summary.histogram.len(),
            compressed: &self.compressed,
            estimate,
            budget: budget(),
            wasm64: cfg!(target_pointer_width = "64"),
        })
    }

    /// `{ offset, limit, sort: "shallow" | "count" | "name", descending, filter }`.
    pub fn histogram(&self, query: JsValue) -> Result<JsValue, JsValue> {
        let q: HistogramQuery = serde_wasm_bindgen::from_value(query).map_err(js_err)?;
        to_js(&query_histogram(&self.summary.histogram, &q))
    }

    /// Random-access reader over the dump (plain file, or the gzip block table).
    fn reader(&mut self) -> Option<&mut dyn ReadAt> {
        if self.reader.is_none() {
            let file = JsReadAt { src: handle(&self.source), size: self.size, furthest: Rc::new(Cell::new(0)) };
            self.reader = if self.compressed.is_none() {
                Some(Box::new(BlockCache::new(file, 64 << 10, 256)))
            } else {
                GzReadAt::new(file, self.members.clone(), self.summary.file_bytes, 16).ok().map(|g| Box::new(g) as Box<dyn ReadAt>)
            };
        }
        self.reader.as_mut().map(|b| &mut **b as &mut dyn ReadAt)
    }

    /// Build the object index (two more passes, reported through
    /// `source.phase(name)` + `progress`) unless it exists, then the dominator
    /// tree with `keep_unreachable`.
    pub fn analyze(&mut self, keep_unreachable: bool) -> Result<JsValue, JsValue> {
        if self.index.is_none() {
            let (size, total) = (self.size, self.size as f64);
            let gz = self.compressed.is_some();
            let source = handle(&self.source);
            let mut pass = 0;
            let ix = build_index(
                |v| {
                    pass += 1;
                    source.phase(if pass == 1 { "index" } else { "link" });
                    let furthest = Rc::new(Cell::new(0u64));
                    let mut file = JsReadAt { src: handle(&source), size, furthest: furthest.clone() };
                    let progress = |_: u64| source.progress(furthest.get() as f64, total);
                    if gz {
                        let reader = MemberReader::new(BufReader::with_capacity(1 << 20, ReadAtReader::new(&mut file, 0)));
                        scan_read_with_progress(reader, CHUNK, v, progress)
                    } else {
                        scan_read_with_progress(ReadAtReader::new(&mut file, 0), CHUNK, v, progress)
                    }
                },
                &IndexOptions { expected_objects: Some(self.summary.totals.objects), ..IndexOptions::default() },
            )
            .map_err(js_err)?;
            self.index = Some(ix);
        }
        self.source.phase("dominators");
        self.tree = None;
        self.retained = None;
        self.threads = None;
        let ix = self.index.as_ref().expect("built above");
        let dt = compute_dominators(ix, AnalysisOptions { keep_unreachable }).map_err(js_err)?;
        let summary = analysis_summary(ix, &dt);
        self.tree = Some(dt);
        let threads: Vec<(u32, u64)> = self.summary.threads.iter().map(|t| (t.serial, t.object_id)).collect();
        let mut thread_names = HashMap::new();
        let random_access = self.reader().is_some();
        let (ix, reader) = (self.index.as_ref().expect("built above"), self.reader.as_mut().map(|b| &mut **b as &mut dyn ReadAt));
        if let Some(r) = reader {
            for (serial, id) in threads {
                if let Some(name) = ix.ids.index_of(id).and_then(|i| thread_name(ix, r, i)) {
                    thread_names.insert(serial.to_string(), name);
                }
            }
        }
        to_js(&AnalysisView { summary, thread_names, random_access })
    }

    fn analyzed(&self) -> Result<(&HeapIndex, &DominatorTree), JsValue> {
        match (&self.index, &self.tree) {
            (Some(ix), Some(dt)) => Ok((ix, dt)),
            _ => Err(JsValue::from_str("run analyze() first")),
        }
    }

    /// Fill the thread overview cache (feat-098).
    fn thread_rows(&mut self) -> Result<(), JsValue> {
        self.analyzed()?;
        if self.threads.is_none() {
            let _ = self.reader();
            let (ix, dt) = (self.index.as_ref().expect("checked"), self.tree.as_ref().expect("checked"));
            let reader = self.reader.as_mut().map(|b| &mut **b as &mut dyn ReadAt);
            self.threads = Some(thread_overview(ix, dt, reader));
        }
        Ok(())
    }

    /// Children of `parent` (an object index, or `undefined` for the top level).
    pub fn dominators(&mut self, parent: Option<u32>, offset: u32, limit: u32) -> Result<JsValue, JsValue> {
        self.analyzed()?;
        let _ = self.reader();
        let (ix, dt) = (self.index.as_ref().expect("checked"), self.tree.as_ref().expect("checked"));
        let reader = self.reader.as_mut().map(|b| &mut **b as &mut dyn ReadAt);
        to_js(&dominator_page(ix, dt, reader, parent, offset, limit))
    }

    /// `{ offset, limit, sort: "retained" | "shallow" | "count" | "name", descending, filter }`.
    pub fn retained(&mut self, query: JsValue) -> Result<JsValue, JsValue> {
        let q: RetainedQuery = serde_wasm_bindgen::from_value(query).map_err(js_err)?;
        let (ix, dt) = self.analyzed()?;
        if self.retained.is_none() {
            let rows = retained_by_class(ix, dt);
            self.retained = Some(rows);
        }
        to_js(&query_retained(self.retained.as_ref().expect("filled above"), &q))
    }

    /// Leak Suspects (feat-099); `threshold_percent` defaults to 10.
    pub fn suspects(&mut self, threshold_percent: Option<u32>) -> Result<JsValue, JsValue> {
        self.analyzed()?;
        let _ = self.reader();
        let (ix, dt) = (self.index.as_ref().expect("checked"), self.tree.as_ref().expect("checked"));
        let reader = self.reader.as_mut().map(|b| &mut **b as &mut dyn ReadAt);
        let p = threshold_percent.unwrap_or(crate::suspects::DEFAULT_THRESHOLD_PERCENT);
        to_js(&leak_suspects(ix, dt, reader, p))
    }

    /// Thread overview (feat-098): every thread with name, state, sizes, largest retained first.
    pub fn threads(&mut self) -> Result<JsValue, JsValue> {
        self.thread_rows()?;
        to_js(self.threads.as_ref().expect("filled by thread_rows()"))
    }

    /// Thread-leak analysis (feat-100): name templates, executors (orphaned or
    /// not), ThreadLocal values and findings HT01–HT05.
    #[wasm_bindgen(js_name = threadLeaks)]
    pub fn thread_leaks(&mut self) -> Result<JsValue, JsValue> {
        self.thread_rows()?;
        let (ix, dt) = (self.index.as_ref().expect("checked"), self.tree.as_ref().expect("checked"));
        let reader = self.reader.as_mut().map(|b| &mut **b as &mut dyn ReadAt);
        to_js(&thread_leaks(ix, dt, reader, self.threads.as_ref().expect("filled by thread_rows()")))
    }

    /// Stack frames of one thread with the local variables each frame holds.
    #[wasm_bindgen(js_name = threadDetails)]
    pub fn thread_details(&mut self, index: u32) -> Result<JsValue, JsValue> {
        self.analyzed()?;
        let _ = self.reader();
        let (ix, dt) = (self.index.as_ref().expect("checked"), self.tree.as_ref().expect("checked"));
        if index >= ix.len() {
            return Err(JsValue::from_str("no such object"));
        }
        let reader = self.reader.as_mut().map(|b| &mut **b as &mut dyn ReadAt);
        to_js(&thread_details(ix, dt, reader, index))
    }

    /// Shortest path from a GC root to object `index` (root first); `null` if unreachable.
    pub fn path(&mut self, index: u32) -> Result<JsValue, JsValue> {
        self.analyzed()?;
        let _ = self.reader();
        let (ix, dt) = (self.index.as_ref().expect("checked"), self.tree.as_ref().expect("checked"));
        if index >= ix.len() {
            return Err(JsValue::from_str("no such object"));
        }
        let reader = self.reader.as_mut().map(|b| &mut **b as &mut dyn ReadAt);
        to_js(&path_to_root(ix, dt, reader, index))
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

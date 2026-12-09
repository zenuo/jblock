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

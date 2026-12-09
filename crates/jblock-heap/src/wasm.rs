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

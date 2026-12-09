//! S1 spike (feat-084): identical code for wasm32 and wasm64.

use wasm_bindgen::prelude::*;

/// Allocate `mib` MiB, write one byte per 4 KiB page, return the checksum.
/// Errors instead of trapping when the allocation cannot be satisfied.
#[wasm_bindgen]
pub fn touch(mib: u32) -> Result<f64, JsValue> {
    let bytes = (mib as u64) << 20;
    let len = usize::try_from(bytes).map_err(|_| JsValue::from_str("size exceeds usize"))?;
    let mut v: Vec<u8> = Vec::new();
    v.try_reserve_exact(len).map_err(|e| JsValue::from_str(&format!("reserve {mib} MiB: {e}")))?;
    v.resize(len, 0);
    let mut sum = 0u64;
    let mut i = 0usize;
    while i < len {
        v[i] = (i >> 12) as u8;
        sum += v[i] as u64;
        i += 4096;
    }
    Ok(sum as f64)
}

/// Pointer chasing over `n` u32 slots for `steps` steps (graph-traversal-like
/// random access, the dominant cost of the planned index / dominator phases).
#[wasm_bindgen]
pub fn chase(n: u32, steps: u32) -> u32 {
    let n = n as usize;
    let mut next: Vec<u32> = (0..n as u32).collect();
    // Deterministic permutation (single cycle via Sattolo's algorithm).
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    for i in (1..n).rev() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let j = (x % i as u64) as usize;
        next.swap(i, j);
    }
    let mut at = 0usize;
    let mut acc = 0u32;
    for _ in 0..steps {
        at = next[at] as usize;
        acc = acc.wrapping_add(at as u32);
    }
    acc
}

/// Linear scan cost (bounds checks dominate sequential loops).
#[wasm_bindgen]
pub fn sum_scan(n: u32, rounds: u32) -> u32 {
    let v: Vec<u32> = (0..n).collect();
    let mut acc = 0u32;
    for _ in 0..rounds {
        for &x in &v {
            acc = acc.wrapping_add(x ^ (acc >> 3));
        }
    }
    acc
}

/// Pointer width the module was built with (32 or 64).
#[wasm_bindgen]
pub fn pointer_bits() -> u32 {
    usize::BITS
}

/// Allocate `count` buffers of `mib` MiB each and keep them alive until the
/// end: how much total memory the module can hold. Returns MiB reached.
#[wasm_bindgen]
pub fn touch_many(count: u32, mib: u32) -> u32 {
    let len = (mib as usize) << 20;
    let mut held: Vec<Vec<u8>> = Vec::new();
    for _ in 0..count {
        let mut v: Vec<u8> = Vec::new();
        if v.try_reserve_exact(len).is_err() {
            break;
        }
        v.resize(len, 1);
        held.push(v);
    }
    held.len() as u32 * mib
}

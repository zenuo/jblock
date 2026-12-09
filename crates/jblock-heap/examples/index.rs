//! Build the object index for a dump and print timings / memory (feat-091, feat-093).
//!
//! cargo run --release -p jblock-heap --example index -- FILE.hprof

use std::alloc::{GlobalAlloc, Layout, System};
use std::fs::File;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

/// Counts live heap bytes and the peak since the last `reset_peak` (feat-093).
struct Tracking;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Tracking {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            let now = LIVE.fetch_add(l.size(), Relaxed) + l.size();
            PEAK.fetch_max(now, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        LIVE.fetch_sub(l.size(), Relaxed);
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, new) };
        if !q.is_null() {
            // Old and new blocks briefly coexist when realloc moves.
            let now = LIVE.fetch_add(new, Relaxed) + new;
            PEAK.fetch_max(now, Relaxed);
            LIVE.fetch_sub(l.size(), Relaxed);
        }
        q
    }
}

#[global_allocator]
static ALLOC: Tracking = Tracking;

fn mib(b: usize) -> usize {
    b >> 20
}

fn phase(name: &str) {
    println!("  [{name}] heap peak {} MiB, live {} MiB", mib(PEAK.load(Relaxed)), mib(LIVE.load(Relaxed)));
    PEAK.store(LIVE.load(Relaxed), Relaxed);
}

use jblock_heap::dominator::{compute_dominators, AnalysisOptions};
use jblock_heap::estimate::estimate;
use jblock_heap::hprof::scan_read;
use jblock_heap::index::{build_index, IndexOptions};
use jblock_heap::summary::{SummaryBuilder, SummaryOptions};

fn main() {
    let path = std::env::args().nth(1).expect("usage: index FILE.hprof");
    let t = Instant::now();
    let mut b = SummaryBuilder::new(SummaryOptions::default());
    let out = scan_read(File::open(&path).unwrap(), 16 << 20, &mut b).unwrap();
    let summary = b.finish(&out);
    println!("summary pass: {:.2}s, {} objects", t.elapsed().as_secs_f64(), summary.totals.objects);
    phase("summary");
    let est = estimate(&summary);
    println!(
        "estimate: index {} MiB (peak {} MiB), dominators peak {} MiB, resident {} MiB; references {} (bound {})",
        est.index_bytes >> 20,
        est.index_peak_bytes >> 20,
        est.dominator_peak_bytes >> 20,
        est.resident_bytes >> 20,
        summary.references.estimated,
        summary.references.bound
    );
    let t = Instant::now();
    let mut pass = 0;
    let ix = build_index(
        |v| {
            pass += 1;
            let t = Instant::now();
            let r = scan_read(File::open(&path)?, 16 << 20, v);
            eprintln!("  pass {pass}: scan {:.2}s", t.elapsed().as_secs_f64());
            r
        },
        &IndexOptions { expected_objects: Some(summary.totals.objects), ..Default::default() },
    )
    .unwrap();
    let n = ix.len() as u64;
    println!(
        "index: {:.2}s, {} objects, {} edges ({:.2}/object), {} MiB = {:.1} B/object (ids compact: {})",
        t.elapsed().as_secs_f64(),
        n,
        ix.edge_count(),
        ix.edge_count() as f64 / n as f64,
        ix.memory_bytes() >> 20,
        ix.memory_bytes() as f64 / n as f64,
        ix.ids.is_compact()
    );
    phase("index");
    let t = Instant::now();
    let dt = compute_dominators(&ix, AnalysisOptions::default()).unwrap();
    println!(
        "dominators: {:.2}s, {} reachable, {} unreachable ({} MiB), result {} MiB = {:.1} B/object, heap {} MiB",
        t.elapsed().as_secs_f64(),
        dt.reachable_objects,
        dt.unreachable_objects,
        dt.unreachable_bytes >> 20,
        dt.memory_bytes() >> 20,
        dt.memory_bytes() as f64 / n as f64,
        dt.total_bytes >> 20
    );
    phase("dominators");
    for &top in dt.children(None).iter().take(5) {
        println!("  {:>12} B retained  {}  0x{:x}", dt.retained(top), ix.class_name(top), ix.ids.id_of(top));
    }
}

//! Build the object index for a dump and print timings / memory (feat-091, feat-093).
//!
//! cargo run --release -p jblock-heap --example index -- FILE.hprof

use std::fs::File;
use std::time::Instant;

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
}

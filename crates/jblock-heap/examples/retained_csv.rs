//! Per-object shallow / retained sizes as CSV, for comparisons with Eclipse MAT
//! (`SELECT toHex(o.@objectAddress), o.@usedHeapSize, o.@retainedHeapSize FROM INSTANCEOF java.lang.Object o`).
//!
//! cargo run --release -p jblock-heap --example retained_csv -- FILE.hprof [--keep-unreachable] > jblock.csv

use std::fs::File;
use std::io::{BufWriter, Write};

use jblock_heap::dominator::{compute_dominators, AnalysisOptions, VIRTUAL_ROOT};
use jblock_heap::hprof::scan_read;
use jblock_heap::index::{build_index, IndexOptions};

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: retained_csv FILE.hprof [--keep-unreachable]");
    let keep_unreachable = args.any(|a| a == "--keep-unreachable");
    let ix = build_index(|v| scan_read(File::open(&path)?, 16 << 20, v), &IndexOptions::default()).unwrap();
    let dt = compute_dominators(&ix, AnalysisOptions { keep_unreachable }).unwrap();
    let mut out = BufWriter::new(std::io::stdout().lock());
    writeln!(out, "addr,kind,class,shallow,retained,idom").unwrap();
    for i in 0..ix.len() {
        let Some(d) = dt.idom(i) else { continue };
        let idom = if d == VIRTUAL_ROOT { "root".to_string() } else { format!("0x{:x}", ix.ids.id_of(d)) };
        let class = if ix.kind(i) == jblock_heap::index::ObjKind::Class { ix.class_object_name(i) } else { ix.class_name(i) };
        writeln!(out, "0x{:x},{:?},{},{},{},{}", ix.ids.id_of(i), ix.kind(i), class.replace(',', ";"), ix.shallow(i), dt.retained(i), idom).unwrap();
    }
}

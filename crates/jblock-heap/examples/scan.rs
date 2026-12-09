//! Scan an HPROF file and print record counts + throughput (S2 native baseline).
//!
//! cargo run --release -p jblock-heap --example scan -- FILE.hprof [CHUNK_MIB]

use std::collections::HashMap;
use std::io::Read;
use std::time::Instant;

use jblock_heap::hprof::{IdSlice, Instance, ObjArray, PrimArray, Scanner, Visitor};

#[derive(Default)]
struct Counts {
    instances: u64,
    obj_arrays: u64,
    elements: u64,
    prim_arrays: u64,
    by_class: HashMap<u64, u64>,
    names: HashMap<u64, u64>,
    utf8: HashMap<u64, String>,
}

impl Visitor for Counts {
    fn utf8(&mut self, id: u64, bytes: &[u8]) {
        if bytes.starts_with(b"HeapWorkload") {
            self.utf8.insert(id, String::from_utf8_lossy(bytes).into_owned());
        }
    }
    fn load_class(&mut self, _: u32, class_id: u64, _: u32, name_id: u64) {
        self.names.insert(class_id, name_id);
    }
    fn instance(&mut self, i: &Instance<'_>) {
        self.instances += 1;
        *self.by_class.entry(i.class_id).or_default() += 1;
    }
    fn obj_array_start(&mut self, _: &ObjArray) {
        self.obj_arrays += 1;
    }
    fn obj_array_elements(&mut self, e: IdSlice<'_>) {
        self.elements += e.len() as u64;
    }
    fn prim_array(&mut self, _: &PrimArray) {
        self.prim_arrays += 1;
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: scan FILE.hprof [CHUNK_MIB]");
    let chunk_mib: usize = args.next().map_or(16, |s| s.parse().expect("chunk MiB"));
    let mut file = std::fs::File::open(&path).expect("open");
    let mut buf = vec![0u8; chunk_mib << 20];
    let mut counts = Counts::default();
    let mut scanner = Scanner::new();
    let t = Instant::now();
    loop {
        let n = file.read(&mut buf).expect("read");
        if n == 0 {
            break;
        }
        scanner.feed(&buf[..n], &mut counts).expect("scan");
    }
    let out = scanner.finish(&mut counts);
    let secs = t.elapsed().as_secs_f64();
    println!("{out:?}");
    println!(
        "instances {} obj_arrays {} elements {} prim_arrays {}",
        counts.instances, counts.obj_arrays, counts.elements, counts.prim_arrays
    );
    let mut app: Vec<(String, u64)> = counts
        .by_class
        .iter()
        .filter_map(|(c, n)| counts.names.get(c).and_then(|id| counts.utf8.get(id)).map(|s| (s.clone(), *n)))
        .collect();
    app.sort();
    for (name, n) in app {
        println!("  {name}: {n}");
    }
    println!(
        "{:.1} MB in {:.2}s = {:.0} MB/s (chunk {} MiB)",
        out.bytes as f64 / 1e6,
        secs,
        out.bytes as f64 / 1e6 / secs,
        chunk_mib
    );
}

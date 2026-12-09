//! Experiment (feat-091): how sorted are object ids in file order?
use std::io::Read;
use jblock_heap::hprof::{ClassDump, Instance, ObjArray, PrimArray, Scanner, Visitor};

#[derive(Default)]
struct Ids { ids: Vec<u64>, kinds: Vec<u8> }
impl Visitor for Ids {
    fn class_dump(&mut self, c: &ClassDump<'_>) { self.ids.push(c.class_id); self.kinds.push(0); }
    fn instance(&mut self, i: &Instance<'_>) { self.ids.push(i.id); self.kinds.push(1); }
    fn obj_array_start(&mut self, a: &ObjArray) { self.ids.push(a.id); self.kinds.push(2); }
    fn prim_array(&mut self, a: &PrimArray) { self.ids.push(a.id); self.kinds.push(3); }
}

fn main() {
    let path = std::env::args().nth(1).unwrap();
    let mut f = std::fs::File::open(path).unwrap();
    let mut buf = vec![0u8; 16 << 20];
    let mut v = Ids::default();
    let mut s = Scanner::new();
    loop { let n = f.read(&mut buf).unwrap(); if n == 0 { break; } s.feed(&buf[..n], &mut v).unwrap(); }
    let ids = &v.ids;
    let descents = ids.windows(2).filter(|w| w[1] < w[0]).count();
    let non_class: Vec<u64> = ids.iter().zip(&v.kinds).filter(|(_, &k)| k != 0).map(|(&i, _)| i).collect();
    let d2 = non_class.windows(2).filter(|w| w[1] < w[0]).count();
    let classes = v.kinds.iter().filter(|&&k| k == 0).count();
    let (min, max) = (ids.iter().min().unwrap(), ids.iter().max().unwrap());
    let aligned = ids.iter().all(|i| i % 8 == 0);
    let mut sorted = ids.clone(); sorted.sort_unstable(); let dups = sorted.windows(2).filter(|w| w[0] == w[1]).count();
    println!("objects {} classes {} descents(all) {} descents(non-class) {} span {} MiB aligned8 {} duplicate ids {}", ids.len(), classes, descents, d2, (max - min) >> 20, aligned, dups);
}

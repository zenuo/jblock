use std::collections::{BTreeMap, HashMap};

use super::writer::{to_v101, HprofWriter, Val};
use super::*;
use crate::testutil::{fixture, reference_counts};

/// Counts every event and folds them into an order-sensitive digest.
#[derive(Default)]
struct Recorder {
    digest: u64,
    header: Option<Header>,
    top: BTreeMap<&'static str, u64>,
    sub: BTreeMap<&'static str, u64>,
    roots: BTreeMap<RootKind, u64>,
    obj_array_elements: u64,
    open_arrays: i64,
    prim_array_bytes: u64,
    min_id: Option<u64>,
    max_id: u64,
    utf8: HashMap<u64, String>,
    class_names: HashMap<u64, u64>,
    instances_by_class: HashMap<u64, u64>,
    heap_infos: Vec<(u32, u64)>,
    nodata_arrays: u64,
    classes: Vec<(u64, Vec<FieldDesc>, Vec<StaticField>)>,
}

impl Recorder {
    fn mix(&mut self, x: u64) {
        // FNV-1a over the 8 bytes of x.
        let mut h = if self.digest == 0 { 0xcbf2_9ce4_8422_2325 } else { self.digest };
        for b in x.to_le_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
        }
        self.digest = h;
    }

    fn see(&mut self, id: u64) {
        self.min_id = Some(self.min_id.map_or(id, |m| m.min(id)));
        self.max_id = self.max_id.max(id);
    }

    fn class_name(&self, class_id: u64) -> String {
        self.class_names
            .get(&class_id)
            .and_then(|n| self.utf8.get(n))
            .cloned()
            .unwrap_or_else(|| format!("0x{class_id:x}"))
    }

    fn app_instances(&self) -> BTreeMap<String, u64> {
        self.instances_by_class
            .iter()
            .map(|(&c, &n)| (self.class_name(c).replace('/', "."), n))
            .filter(|(name, _)| name.contains("HeapWorkload"))
            .collect()
    }
}

impl Visitor for Recorder {
    fn header(&mut self, h: &Header) {
        self.header = Some(*h);
    }
    fn utf8(&mut self, id: u64, bytes: &[u8]) {
        *self.top.entry("utf8").or_default() += 1;
        self.mix(id);
        self.utf8.insert(id, String::from_utf8_lossy(bytes).into_owned());
    }
    fn load_class(&mut self, serial: u32, class_id: u64, _stack: u32, name_id: u64) {
        *self.top.entry("load_class").or_default() += 1;
        self.mix(serial as u64 ^ class_id);
        self.class_names.insert(class_id, name_id);
    }
    fn stack_frame(&mut self, f: &StackFrame) {
        *self.top.entry("stack_frame").or_default() += 1;
        self.mix(f.frame_id ^ f.line as u64);
    }
    fn stack_trace(&mut self, serial: u32, thread: u32, frames: IdSlice<'_>) {
        *self.top.entry("stack_trace").or_default() += 1;
        self.mix(((serial as u64) << 32) | thread as u64);
        for f in frames.iter() {
            self.mix(f);
        }
    }
    fn heap_dump_start(&mut self, offset: u64, len: u64) {
        self.mix(offset ^ len);
    }
    fn heap_dump_end(&mut self, offset: u64) {
        self.mix(offset);
    }
    fn gc_root(&mut self, r: &GcRoot) {
        *self.sub.entry("root").or_default() += 1;
        *self.roots.entry(r.kind).or_default() += 1;
        self.mix(r.object_id ^ r.extra as u64);
    }
    fn class_dump(&mut self, c: &ClassDump<'_>) {
        *self.sub.entry("class_dump").or_default() += 1;
        self.see(c.class_id);
        self.mix(c.class_id ^ c.super_id ^ c.offset);
        self.classes.push((c.class_id, c.fields().collect(), c.statics().collect()));
    }
    fn instance(&mut self, i: &Instance<'_>) {
        *self.sub.entry("instance").or_default() += 1;
        self.see(i.id);
        *self.instances_by_class.entry(i.class_id).or_default() += 1;
        self.mix(i.id ^ i.offset ^ i.fields.len() as u64);
        if let Some(&b) = i.fields.first() {
            self.mix(b as u64);
        }
    }
    fn obj_array_start(&mut self, a: &ObjArray) {
        *self.sub.entry("obj_array").or_default() += 1;
        self.open_arrays += 1;
        self.see(a.id);
        self.mix(a.id ^ a.offset ^ a.len as u64);
    }
    fn obj_array_elements(&mut self, e: IdSlice<'_>) {
        // Not mixed per call: element pieces depend on chunk boundaries.
        self.obj_array_elements += e.len() as u64;
        for id in e.iter() {
            self.digest ^= id.rotate_left((id % 61) as u32);
        }
    }
    fn obj_array_end(&mut self) {
        self.open_arrays -= 1;
        self.mix(0xa77a);
    }
    fn prim_array(&mut self, a: &PrimArray) {
        *self.sub.entry("prim_array").or_default() += 1;
        self.see(a.id);
        match a.data_offset {
            Some(_) => self.prim_array_bytes += a.len as u64 * a.elem.size(8) as u64,
            None => self.nodata_arrays += 1,
        }
        self.mix(a.id ^ a.offset ^ a.elem as u64);
    }
    fn heap_dump_info(&mut self, heap: u32, name: u64) {
        self.heap_infos.push((heap, name));
    }
}

fn scan_chunks(data: &[u8], chunk: impl Fn(usize) -> usize) -> (Recorder, ScanOutcome) {
    let mut rec = Recorder::default();
    let mut s = Scanner::new();
    let (mut at, mut i) = (0usize, 0usize);
    while at < data.len() {
        let n = chunk(i).clamp(1, data.len() - at);
        if s.feed(&data[at..at + n], &mut rec).is_err() {
            break;
        }
        at += n;
        i += 1;
    }
    let out = s.finish(&mut rec);
    (rec, out)
}

fn scan(data: &[u8]) -> (Recorder, ScanOutcome) {
    scan_chunks(data, |_| usize::MAX)
}

fn root_name(k: RootKind) -> &'static str {
    match k {
        RootKind::Unknown => "unknown",
        RootKind::JniGlobal => "jni_global",
        RootKind::JniLocal => "jni_local",
        RootKind::JavaFrame => "java_frame",
        RootKind::NativeStack => "native_stack",
        RootKind::StickyClass => "sticky_class",
        RootKind::ThreadBlock => "thread_block",
        RootKind::MonitorUsed => "monitor_used",
        RootKind::ThreadObject => "thread_object",
        _ => "android",
    }
}

fn assert_matches_reference(stem: &str, file: &str) {
    let data = fixture(file);
    let reference = reference_counts(stem);
    let (rec, out) = scan(&data);
    assert!(out.complete, "{stem}: {out:?}");
    assert!(out.heap_dump_end_seen);
    assert_eq!(rec.open_arrays, 0);
    assert_eq!(out.bytes, reference["file_bytes"].as_u64().unwrap());
    assert_eq!(rec.header.unwrap().id_size as u64, reference["id_size"].as_u64().unwrap());

    let mut top: BTreeMap<String, u64> = rec.top.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    top.insert("heap_dump_segment".into(), out.heap_dump_records);
    top.insert("heap_dump_end".into(), 1);
    let want_top: BTreeMap<String, u64> =
        reference["top_level"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_u64().unwrap())).collect();
    assert_eq!(top, want_top, "{stem} top-level");

    let sub: BTreeMap<String, u64> = rec.sub.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    let want_sub: BTreeMap<String, u64> =
        reference["sub_records"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_u64().unwrap())).collect();
    assert_eq!(sub, want_sub, "{stem} sub-records");

    let roots: BTreeMap<String, u64> = rec.roots.iter().map(|(k, v)| (root_name(*k).to_string(), *v)).collect();
    let want_roots: BTreeMap<String, u64> =
        reference["roots"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_u64().unwrap())).collect();
    assert_eq!(roots, want_roots, "{stem} roots");

    assert_eq!(rec.obj_array_elements, reference["obj_array_elements"].as_u64().unwrap());
    assert_eq!(rec.prim_array_bytes, reference["prim_array_bytes"].as_u64().unwrap());
    assert_eq!(rec.min_id, reference["min_object_id"].as_u64());
    assert_eq!(rec.max_id, reference["max_object_id"].as_u64().unwrap());

    let want_app: BTreeMap<String, u64> = reference["app_instances"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.replace('/', "."), v.as_u64().unwrap()))
        .collect();
    assert_eq!(rec.app_instances(), want_app, "{stem} app instances");
}

#[test]
fn scanner_matches_reference_jdk21_all() {
    assert_matches_reference("jdk21-all", "jdk21-all.hprof.gz");
}

#[test]
fn scanner_matches_reference_jdk21_live() {
    assert_matches_reference("jdk21-live", "jdk21-live.hprof.gz");
}

#[test]
fn scanner_matches_reference_jdk8_live() {
    assert_matches_reference("jdk8-live", "jdk8-live.hprof.gz");
}

#[test]
fn scanner_app_counts_match_workload() {
    let (rec, _) = scan(&fixture("jdk21-all.hprof.gz"));
    let app = rec.app_instances();
    assert_eq!(app["HeapWorkload$Node"], 10_000);
    assert_eq!(app["HeapWorkload$LeakEntry"], 2_000);
    assert_eq!(app["HeapWorkload$Garbage"], 1_000);
    assert_eq!(app["HeapWorkload$Holder"], 4);
    let (live, _) = scan(&fixture("jdk21-live.hprof.gz"));
    assert!(!live.app_instances().contains_key("HeapWorkload$Garbage"));
}

#[test]
fn scanner_events_independent_of_chunk_boundaries() {
    let data = fixture("jdk8-live.hprof.gz");
    let (whole, _) = scan(&data);
    // Deterministic pseudo-random chunk sizes, with long runs of tiny chunks.
    let lcg = |i: usize| {
        let x = (i as u64).wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let r = (x >> 33) as usize;
        if i % 7 < 3 {
            1 + r % 13
        } else {
            1 + r % 70_000
        }
    };
    for chunker in [&lcg as &dyn Fn(usize) -> usize, &|_| 1usize, &|_| 4096, &|_| 1 << 20] {
        let (rec, out) = scan_chunks(&data, chunker);
        assert!(out.complete);
        assert_eq!(rec.digest, whole.digest);
        assert_eq!(rec.sub, whole.sub);
        assert_eq!(rec.obj_array_elements, whole.obj_array_elements);
    }
}

#[test]
fn scanner_reads_v101_single_heap_dump_record() {
    let v102 = fixture("jdk21-live.hprof.gz");
    let (a, out_a) = scan(&v102);
    let (b, out_b) = scan(&to_v101(&v102));
    assert_eq!(b.header.unwrap().version, Version::V101);
    assert!(out_b.complete, "{out_b:?}");
    assert_eq!(out_b.heap_dump_records, 1);
    assert!(out_a.heap_dump_records > 1);
    assert!(!out_b.heap_dump_end_seen);
    assert_eq!(a.sub, b.sub);
    assert_eq!(a.app_instances(), b.app_instances());
    assert_eq!(a.obj_array_elements, b.obj_array_elements);
}

fn tiny_dump(version: &str, id_size: u32, android: bool) -> Vec<u8> {
    let mut w = HprofWriter::new(version, id_size);
    w.utf8(1, "Thing").utf8(2, "next").utf8(3, "count").utf8(4, "INSTANCE");
    w.load_class(1, 0x100, 1);
    w.stack_frame(0x70, 2, 3, 4, 1, 42).stack_trace(5, 1, &[0x70]);
    w.begin_heap(tag::HEAP_DUMP_SEGMENT);
    if android {
        w.u1(sub::HEAP_DUMP_INFO).u4(3).id(4);
        for t in [
            sub::ROOT_INTERNED_STRING,
            sub::ROOT_FINALIZING,
            sub::ROOT_DEBUGGER,
            sub::ROOT_REFERENCE_CLEANUP,
            sub::ROOT_VM_INTERNAL,
            sub::ROOT_JNI_MONITOR,
            sub::ROOT_UNREACHABLE,
        ] {
            w.root(t, 0x200);
        }
        w.u1(sub::PRIM_ARRAY_NODATA).id(0x400).u4(0).u4(1000).u1(BasicType::Int as u8);
    }
    w.root(sub::ROOT_JAVA_FRAME, 0x200).root(sub::ROOT_JNI_GLOBAL, 0x300).root(sub::ROOT_THREAD_OBJECT, 0x200);
    w.class_dump(
        0x100,
        0,
        &[(4, Val::Obj(0x200)), (3, Val::Long(-5))],
        &[(2, BasicType::Object), (3, BasicType::Int)],
    );
    w.instance(0x200, 0x100, &[Val::Obj(0x300), Val::Int(7)]);
    w.instance(0x300, 0x100, &[Val::Obj(0), Val::Int(8)]);
    w.obj_array(0x500, 0x100, &[0x200, 0x300, 0]);
    w.prim_array(0x600, BasicType::Char, 5);
    w.end_heap().heap_dump_end();
    w.finish()
}

#[test]
fn scanner_android_v103_extra_records() {
    let (rec, out) = scan(&tiny_dump("1.0.3", 4, true));
    assert!(out.complete, "{out:?}");
    assert_eq!(rec.header.unwrap().version, Version::V103);
    assert_eq!(rec.heap_infos, vec![(3, 4)]);
    assert_eq!(rec.nodata_arrays, 1);
    for k in [RootKind::InternedString, RootKind::JniMonitor, RootKind::Unreachable, RootKind::VmInternal] {
        assert_eq!(rec.roots[&k], 1, "{k:?}");
    }
    // Ordinary records after the Android ones are still read.
    assert_eq!(rec.sub["instance"], 2);
    assert_eq!(rec.obj_array_elements, 3);
}

#[test]
fn scanner_four_byte_ids_and_class_details() {
    for id_size in [4, 8] {
        let data = tiny_dump("1.0.2", id_size, false);
        let (rec, out) = scan(&data);
        assert!(out.complete);
        assert_eq!(rec.class_name(0x100), "Thing");
        let (class_id, fields, statics) = &rec.classes[0];
        assert_eq!(*class_id, 0x100);
        assert_eq!(fields, &vec![FieldDesc { name_id: 2, ty: BasicType::Object }, FieldDesc { name_id: 3, ty: BasicType::Int }]);
        assert_eq!(statics[0], StaticField { name_id: 4, ty: BasicType::Object, value: 0x200 });
        assert_eq!(statics[1].value, (-5i64) as u64);
        assert_eq!(rec.prim_array_bytes, 10);
        assert_eq!(rec.top["stack_trace"], 1);
        // The same bytes fed one at a time give the same events.
        let (bytewise, _) = scan_chunks(&data, |_| 1);
        assert_eq!(bytewise.digest, rec.digest);
    }
}

#[test]
fn scanner_reports_truncation_without_error() {
    let data = fixture("jdk8-live.hprof.gz");
    let (full, _) = scan(&data);
    // Cut points: inside the header, early records, and many points in the heap.
    let mut cuts = vec![5, 30, 1000];
    cuts.extend((1..40).map(|i| data.len() * i / 40 + i * 13));
    for cut in cuts {
        let (rec, out) = scan(&data[..cut]);
        assert!(out.error.is_none(), "cut {cut}: {:?}", out.error);
        let t = out.truncated.unwrap_or_else(|| panic!("cut {cut} not reported"));
        assert!(t.offset <= cut as u64);
        assert!(!out.complete);
        assert_eq!(rec.open_arrays, 0, "cut {cut}: object array left open");
        assert!(rec.sub.get("instance").unwrap_or(&0) <= &full.sub["instance"]);
    }
    // A cut exactly on a record boundary of a complete file is not truncation.
    let (_, out) = scan(&data);
    assert!(out.truncated.is_none());
}

#[test]
fn scanner_truncated_inside_primitive_array_data() {
    let data = tiny_dump("1.0.2", 8, false);
    // The dump ends with char[5] (10 data bytes) and a 9-byte HEAP_DUMP_END.
    let (_, out) = scan(&data[..data.len() - 9 - 3]);
    assert_eq!(out.truncated.unwrap().context, "primitive array data");
}

#[test]
fn scanner_rejects_non_hprof_and_bad_records() {
    let (_, out) = scan(b"2024-01-01 Full thread dump OpenJDK 64-Bit Server VM");
    assert_eq!(out.error, Some(ScanError::NotHprof));

    let mut w = HprofWriter::new("1.0.2", 8);
    w.begin_heap(tag::HEAP_DUMP_SEGMENT);
    w.u1(0x42).id(1);
    w.end_heap();
    let data = w.finish();
    let (_, out) = scan(&data);
    assert!(matches!(out.error, Some(ScanError::UnknownSubRecord { tag: 0x42, .. })), "{out:?}");

    let mut w = HprofWriter::new("1.0.2", 8);
    w.begin_heap(tag::HEAP_DUMP_SEGMENT);
    w.instance(1, 2, &[Val::Long(1)]);
    w.end_heap();
    let mut data = w.finish();
    let seg_len_at = data.len() - (1 + 8 + 4 + 8 + 4 + 8) - 4;
    data[seg_len_at..seg_len_at + 4].copy_from_slice(&10u32.to_be_bytes());
    let (_, out) = scan(&data);
    assert!(matches!(out.error, Some(ScanError::SubRecordOverrunsSegment { .. })), "{out:?}");

    let (_, out) = scan(b"JAVA PROFILE 9.9.9\0\0\0\0\x08\0\0\0\0\0\0\0\0");
    assert!(matches!(out.error, Some(ScanError::UnsupportedVersion(_))));
}

#[test]
fn scanner_skips_unknown_top_level_records() {
    let mut w = HprofWriter::new("1.0.2", 8);
    w.record(0x55, |w| {
        w.u4(1).u4(2);
    });
    w.record(0x0D, |w| {
        w.u4(0);
    });
    w.utf8(9, "after");
    let (rec, out) = scan(&w.finish());
    assert!(out.complete);
    assert_eq!(out.unknown_records, 1);
    assert_eq!(out.skipped_records, 1);
    assert_eq!(rec.utf8[&9], "after");
}

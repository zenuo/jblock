use super::*;
use crate::hprof::writer::{to_v101, HprofWriter, Val};
use crate::hprof::{sub, tag, Scanner};
use crate::testutil::{fixture, reference_counts};

pub(crate) fn index_of_bytes(data: &[u8], opts: &IndexOptions) -> Result<HeapIndex, IndexError> {
    build_index(
        |v| {
            let mut s = Scanner::new();
            let _ = s.feed(data, v);
            Ok(s.finish(v))
        },
        opts,
    )
}

/// Class ids, field names etc. for the synthetic graph.
const A: u64 = 0x100;
const B: u64 = 0x200;
const ARR: u64 = 0x300;
const CLASS: u64 = 0x400;

fn synthetic() -> Vec<u8> {
    let mut w = HprofWriter::new("1.0.2", 8);
    w.utf8(1, "A").utf8(2, "B").utf8(3, "[LA;").utf8(4, "java/lang/Class").utf8(10, "next").utf8(11, "val").utf8(12, "other").utf8(13, "S");
    w.load_class(1, A, 1).load_class(2, B, 2).load_class(3, ARR, 3).load_class(4, CLASS, 4);
    w.begin_heap(tag::HEAP_DUMP_SEGMENT);
    w.root(sub::ROOT_STICKY_CLASS, A).root(sub::ROOT_JAVA_FRAME, 0x1000).root(sub::ROOT_JNI_GLOBAL, 0xdead_0000);
    // Instances before the classes and out of id order: ranking must sort them.
    w.instance(0x1020, B, &[Val::Obj(0x1000), Val::Obj(0x1000), Val::Int(2)]);
    w.instance(0x1000, A, &[Val::Obj(0x1010), Val::Int(1)]);
    w.instance(0x1010, A, &[Val::Obj(0), Val::Int(3)]);
    w.instance(0x1030, A, &[Val::Obj(0xbad0), Val::Int(4)]); // dangling reference
    w.obj_array(0x1040, ARR, &[0x1000, 0, 0x1020, 0xbad0]);
    w.prim_array(0x1050, BasicType::Int, 3);
    w.class_dump(CLASS, 0, &[], &[]);
    w.class_dump(A, 0, &[(13, Val::Obj(0x1030)), (11, Val::Long(7))], &[(10, BasicType::Object), (11, BasicType::Int)]);
    w.class_dump(B, A, &[], &[(12, BasicType::Object)]);
    w.class_dump(ARR, 0, &[], &[]);
    w.end_heap().heap_dump_end();
    w.finish()
}

#[test]
fn index_synthetic_graph_is_exact() {
    let ix = index_of_bytes(&synthetic(), &IndexOptions::default()).unwrap();
    let idx = |id: u64| ix.ids.index_of(id).unwrap();
    assert_eq!(ix.len(), 10);
    // Ranks follow ids.
    let ids: Vec<u64> = (0..ix.len()).map(|i| ix.ids.id_of(i)).collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(ix.kind(idx(A)), ObjKind::Class);
    assert_eq!(ix.kind(idx(0x1040)), ObjKind::ObjectArray);
    assert_eq!(ix.kind(idx(0x1050)), ObjKind::PrimitiveArray);
    assert_eq!(ix.class_of(idx(0x1020)), Some(idx(B)));
    assert_eq!(ix.class_of(idx(A)), Some(idx(CLASS)));
    assert_eq!(ix.class_of(idx(0x1050)), None);
    assert_eq!(ix.prim_type(idx(0x1050)), Some(BasicType::Int));
    assert_eq!(ix.class_name(idx(0x1020)), "B");
    assert_eq!(ix.class_name(idx(0x1040)), "A[]");
    assert_eq!(ix.class_name(idx(0x1050)), "int[]");
    assert_eq!(ix.class_object_name(idx(B)), "B");
    // Outbound: class edge first, then fields in dump order (B's own, then A's).
    let out = |id: u64| ix.outbound(idx(id)).iter().map(|&t| ix.ids.id_of(t)).collect::<Vec<_>>();
    assert_eq!(out(0x1020), vec![B, 0x1000, 0x1000]);
    assert_eq!(out(0x1000), vec![A, 0x1010]);
    assert_eq!(out(0x1010), vec![A]);
    assert_eq!(out(0x1030), vec![A], "dangling reference skipped");
    assert_eq!(out(0x1040), vec![ARR, 0x1000, 0x1020]);
    assert!(out(0x1050).is_empty());
    assert_eq!(out(A), vec![0x1030], "class statics");
    assert_eq!(out(B), vec![A], "super class");
    assert_eq!(ix.edge_count(), 12);
    // Roots: the dangling JNI global is dropped.
    let roots: Vec<(u64, RootKind)> = ix.roots().iter().map(|&(i, k)| (ix.ids.id_of(i), k)).collect();
    assert_eq!(roots, vec![(A, RootKind::StickyClass), (0x1000, RootKind::JavaFrame)]);
    // Shallow sizes: compressed oops (small span), 12-byte headers.
    assert_eq!(ix.shallow(idx(0x1000)), 24); // 12 + 4 + 4 → 24
    assert_eq!(ix.shallow(idx(0x1020)), 24); // 12 + 4 + 4 + 4 → 24
    assert_eq!(ix.shallow(idx(0x1040)), 32); // 16 + 4·4
    assert_eq!(ix.shallow(idx(0x1050)), 32); // 16 + 3·4 → 32
    // Offsets point at the sub-record tag.
    let data = synthetic();
    for id in [0x1000, 0x1040, 0x1050, A] {
        assert!(matches!(data[ix.offset(idx(id)) as usize], 0x20..=0x23), "{id:#x}");
    }
}

#[test]
fn index_matches_reference_counts() {
    for stem in ["jdk21-all", "jdk21-live", "jdk8-live"] {
        let reference = reference_counts(stem);
        let data = fixture(&format!("{stem}.hprof.gz"));
        let ix = index_of_bytes(&data, &IndexOptions::default()).unwrap();
        assert_eq!(ix.len() as u64, reference["objects"].as_u64().unwrap(), "{stem} objects");
        assert_eq!(ix.edge_count(), reference["edges"]["total"].as_u64().unwrap(), "{stem} edges");
        assert!(ix.ids.is_compact(), "{stem}: HotSpot ids are aligned with a small span");
        let root_records = reference["sub_records"]["root"].as_u64().unwrap();
        assert!(ix.roots().len() as u64 <= root_records && ix.roots().len() as u64 > root_records * 9 / 10);
        // The same dump as 1.0.1 indexes identically.
        if stem == "jdk8-live" {
            let v1 = index_of_bytes(&to_v101(&data), &IndexOptions::default()).unwrap();
            assert_eq!((v1.len(), v1.edge_count()), (ix.len(), ix.edge_count()));
        }
    }
}

#[test]
fn index_presized_and_grown_columns_agree() {
    let data = fixture("jdk8-live.hprof.gz");
    let grown = index_of_bytes(&data, &IndexOptions::default()).unwrap();
    let pre = index_of_bytes(&data, &IndexOptions { expected_objects: Some(grown.len() as u64), ..Default::default() }).unwrap();
    assert_eq!((pre.len(), pre.edge_count()), (grown.len(), grown.edge_count()));
    for i in (0..pre.len()).step_by(101) {
        assert_eq!(pre.outbound(i), grown.outbound(i));
        assert_eq!(pre.shallow(i), grown.shallow(i));
        assert_eq!(pre.offset(i), grown.offset(i));
    }
    // Columns + CSR stay well under 64 B per object for this dump.
    assert!(pre.memory_bytes() / pre.len() as u64 <= 64, "{} B/object", pre.memory_bytes() / pre.len() as u64);
}

#[test]
fn index_shallow_sizes_match_summary() {
    let data = fixture("jdk21-live.hprof.gz");
    let ix = index_of_bytes(&data, &IndexOptions::default()).unwrap();
    let s = crate::summary::tests::summarize(&data);
    assert_eq!(ix.size_model, s.size_model);
    // Per-class totals from the index equal the summary histogram (instances and arrays).
    let mut by_name: std::collections::HashMap<String, (u64, u64)> = Default::default();
    for i in 0..ix.len() {
        if ix.kind(i) != ObjKind::Class {
            let e = by_name.entry(ix.class_name(i)).or_default();
            e.0 += 1;
            e.1 += ix.shallow(i);
        }
    }
    for row in s.histogram.iter().filter(|r| r.kind != crate::summary::RowKind::Class) {
        if row.class_name == "java.lang.Class" {
            continue;
        }
        assert_eq!(by_name.get(&row.class_name), Some(&(row.count, row.shallow_bytes)), "{}", row.class_name);
    }
}

#[test]
fn index_rejects_duplicate_ids_and_survives_truncation() {
    let mut w = HprofWriter::new("1.0.2", 8);
    w.begin_heap(tag::HEAP_DUMP_SEGMENT);
    w.prim_array(0x10, BasicType::Byte, 1).prim_array(0x10, BasicType::Byte, 2);
    w.end_heap();
    assert!(matches!(index_of_bytes(&w.finish(), &IndexOptions::default()), Err(IndexError::DuplicateIds(1))));

    let data = fixture("jdk21-live.hprof.gz");
    let full = index_of_bytes(&data, &IndexOptions::default()).unwrap();
    let cut = index_of_bytes(&data[..data.len() * 2 / 3], &IndexOptions::default()).unwrap();
    assert!(cut.outcome.truncated.is_some());
    assert!(cut.len() < full.len() && cut.edge_count() < full.edge_count());
}

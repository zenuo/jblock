use std::collections::BTreeMap;

use super::*;
use crate::hprof::Scanner;
use crate::testutil::{fixture, fixture_path};
use crate::util::java_class_name;

pub(crate) fn summarize(data: &[u8]) -> HeapSummary {
    let mut b = SummaryBuilder::new(SummaryOptions::default());
    let mut s = Scanner::new();
    let _ = s.feed(data, &mut b);
    let out = s.finish(&mut b);
    b.finish(&out)
}

/// `GC.class_histogram` rows: Java-form name → (instances, bytes).
fn jvm_histogram(name: &str) -> BTreeMap<String, (u64, u64)> {
    let text = std::fs::read_to_string(fixture_path(name)).unwrap();
    text.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            if !it.next()?.ends_with(':') {
                return None;
            }
            let count = it.next()?.parse().ok()?;
            let bytes = it.next()?.parse().ok()?;
            // Hidden classes: `Foo$$Lambda/0x…` in the VM, `Foo$$Lambda+0x…` in HPROF;
            // JDK 8 VM-anonymous classes: `Foo$$Lambda$1/303563356` vs `Foo$$Lambda$1`.
            let mut class = it.next()?.replace("$$Lambda/", "$$Lambda+");
            if let (Some(at), true) = (class.rfind('/'), class.contains("$$Lambda$")) {
                class.truncate(at);
            }
            Some((java_class_name(&class), (count, bytes)))
        })
        .collect()
}

/// Compare with the JVM's own histogram taken right after the dump.
fn check_against_jvm(dump: &str, histo: &str, min_exact_pct: f64) -> HeapSummary {
    let s = summarize(&fixture(dump));
    let jvm = jvm_histogram(histo);
    let rows: Vec<&HistogramRow> = s.histogram.iter().filter(|r| r.kind != RowKind::Class).collect();
    let exact = rows.iter().filter(|r| jvm.get(&r.class_name) == Some(&(r.count, r.shallow_bytes))).count();
    let pct = 100.0 * exact as f64 / rows.len() as f64;
    eprintln!("{dump}: {exact}/{} histogram rows equal the JVM's ({pct:.1}%), layout packed = {}", rows.len(), s.size_model.packed_fields);
    assert!(pct >= min_exact_pct, "{dump}: only {exact}/{} rows exact", rows.len());
    // Application classes: exact count and shallow size.
    for r in rows.iter().filter(|r| r.class_name.starts_with("HeapWorkload")) {
        assert_eq!(jvm.get(&r.class_name), Some(&(r.count, r.shallow_bytes)), "{dump}: {}", r.class_name);
    }
    // Whole heap without Class mirrors within 2%.
    let ours: u64 = rows.iter().map(|r| r.shallow_bytes).sum();
    let theirs: u64 = jvm.iter().filter(|(k, _)| *k != "java.lang.Class").map(|(_, v)| v.1).sum();
    let diff = (ours as f64 - theirs as f64).abs() / theirs as f64;
    assert!(diff < 0.02, "{dump}: shallow total {ours} vs JVM {theirs}");
    s
}

#[test]
fn summary_matches_jvm_histogram_jdk21() {
    let s = check_against_jvm("jdk21-live.hprof.gz", "jdk21-live.histo.txt", 95.0);
    let jvm = jvm_histogram("jdk21-live.histo.txt");
    for name in ["long[]", "byte[]", "java.lang.String", "java.lang.Object[]", "java.util.HashMap$Node"] {
        let r = s.histogram.iter().find(|r| r.class_name == name).unwrap();
        assert_eq!(jvm[name], (r.count, r.shallow_bytes), "{name}");
    }
    assert!(s.size_model.compressed_oops && s.size_model.inferred);
    assert!(s.complete);
}

#[test]
fn summary_matches_jvm_histogram_jdk8() {
    check_against_jvm("jdk8-live.hprof.gz", "jdk8-live.histo.txt", 93.0);
}

#[test]
fn summary_field_layout_follows_the_jdk() {
    // JDK 8 pads each superclass's field block (Permissions: 12 + 1 → 16, + 9 → 32);
    // JDK 15+ packs subclass fields into the gap (24). Both equal the JVM's own histogram.
    for (dump, histo, packed, names) in [
        ("jdk8-live.hprof.gz", "jdk8-live.histo.txt", false, ["java.security.Permissions", "java.security.BasicPermissionCollection", "java.security.AllPermissionCollection"]),
        ("jdk21-live.hprof.gz", "jdk21-live.histo.txt", true, ["java.security.Permissions", "java.security.BasicPermissionCollection", "sun.security.util.LazyCodeSourcePermissionCollection"]),
    ] {
        let s = summarize(&fixture(dump));
        assert_eq!(s.size_model.packed_fields, packed, "{dump}");
        let jvm = jvm_histogram(histo);
        for name in names {
            let r = s.histogram.iter().find(|r| r.class_name == name).unwrap();
            assert_eq!(jvm[name], (r.count, r.shallow_bytes), "{dump}: {name}");
        }
    }
    let legacy = SizeModel { packed_fields: false, ..SizeModel::infer(8, 0, 1 << 20, None) };
    assert_eq!(legacy.instance_from_blocks(&[9, 1]), 32);
    assert_eq!(SizeModel::infer(8, 0, 1 << 20, None).instance_from_blocks(&[9, 1]), 24);
}

#[test]
fn summary_class_row_includes_primitive_mirrors() {
    let s = summarize(&fixture("jdk21-live.hprof.gz"));
    let class_rows: Vec<_> = s.histogram.iter().filter(|r| r.class_name == "java.lang.Class").collect();
    assert_eq!(class_rows.len(), 1);
    assert_eq!(class_rows[0].kind, RowKind::Class);
    // 627 CLASS_DUMP records + 11 primitive mirrors dumped as instances.
    assert_eq!(class_rows[0].count, 638);
    assert_eq!(s.totals.classes, 638);
    assert_eq!(
        s.totals.objects,
        s.totals.instances + s.totals.object_arrays + s.totals.primitive_arrays + s.totals.classes
    );
}

#[test]
fn summary_largest_arrays_and_roots() {
    let s = summarize(&fixture("jdk21-live.hprof.gz"));
    let top: Vec<_> = s.largest_arrays.iter().take(3).collect();
    for a in &top {
        assert_eq!((a.class_name.as_str(), a.length, a.shallow_bytes), ("long[]", 100_000, 800_016));
    }
    assert!(s.largest_arrays.windows(2).all(|w| w[0].shallow_bytes >= w[1].shallow_bytes));
    assert_eq!(s.largest_arrays.len(), 25);
    let roots: BTreeMap<String, u64> =
        s.roots.iter().map(|r| (serde_json::to_value(r.kind).unwrap().as_str().unwrap().to_string(), r.count)).collect();
    let reference = crate::testutil::reference_counts("jdk21-live");
    for (k, v) in reference["roots"].as_object().unwrap() {
        assert_eq!(roots[&k.replace('_', "-")], v.as_u64().unwrap(), "{k}");
    }
    assert_eq!(s.totals.gc_roots, reference["sub_records"]["root"].as_u64().unwrap());
}

#[test]
fn summary_threads_have_stacks() {
    let s = summarize(&fixture("jdk21-live.hprof.gz"));
    let main = s
        .threads
        .iter()
        .find(|t| t.frames.iter().any(|f| f.class_name == "HeapWorkload" && f.method == "main"))
        .expect("main thread");
    assert!(main.local_roots > 0);
    assert_eq!(main.frames.last().unwrap().method, "main");
    assert_eq!(main.frames.last().unwrap().source_file.as_deref(), Some("HeapWorkload.java"));
    let workers = s.threads.iter().filter(|t| t.frames.iter().any(|f| f.method.starts_with("lambda$main$"))).count();
    assert_eq!(workers, 4);
}

#[test]
fn summary_size_model_inference() {
    let c = SizeModel::infer(8, 0x7_0000_0000, 0x7_4000_0000, None);
    assert!(c.compressed_oops && c.inferred);
    assert_eq!((c.object_header, c.array_header, c.reference), (12, 16, 4));
    let w = SizeModel::infer(8, 0, 40 << 30, None);
    assert!(!w.compressed_oops);
    assert_eq!((w.object_header, w.array_header, w.reference), (16, 24, 8));
    let forced = SizeModel::infer(8, 0, 40 << 30, Some(true));
    assert!(forced.compressed_oops && !forced.inferred);
    let b32 = SizeModel::infer(4, 0, 1 << 20, None);
    assert_eq!((b32.object_header, b32.array_header, b32.reference), (8, 12, 4));
    assert_eq!(c.instance(9), 24);
    assert_eq!(c.array(3, BasicType::Byte), 24);
    assert_eq!(w.array(3, BasicType::Object), 48);
}

#[test]
fn summary_forced_wide_model_changes_array_sizes() {
    let mut b = SummaryBuilder::new(SummaryOptions { compressed_oops: Some(false), ..SummaryOptions::default() });
    let mut sc = Scanner::new();
    sc.feed(&fixture("jdk21-live.hprof.gz"), &mut b).unwrap();
    let out = sc.finish(&mut b);
    let s = b.finish(&out);
    let longs = s.histogram.iter().find(|r| r.class_name == "long[]").unwrap();
    // 24-byte array headers instead of 16.
    let narrow = summarize(&fixture("jdk21-live.hprof.gz"));
    let narrow_longs = narrow.histogram.iter().find(|r| r.class_name == "long[]").unwrap();
    assert_eq!(longs.shallow_bytes, narrow_longs.shallow_bytes + 8 * longs.count);
}

#[test]
fn summary_of_truncated_dump_is_partial() {
    let data = fixture("jdk21-live.hprof.gz");
    let s = summarize(&data[..data.len() / 2]);
    assert!(!s.complete);
    assert!(s.truncated.is_some());
    let full = summarize(&data);
    assert!(s.totals.objects > 0 && s.totals.objects < full.totals.objects);
}

#[test]
fn summary_histogram_query_sorts_filters_and_pages() {
    let s = summarize(&fixture("jdk21-live.hprof.gz"));
    let q = |sort, descending, filter: &str, offset, limit| {
        query_histogram(&s.histogram, &HistogramQuery { offset, limit, sort, descending, filter: filter.into() })
    };
    let top = q(HistogramSort::Shallow, true, "", 0, 3);
    assert_eq!(top.total, s.histogram.len());
    assert_eq!(top.rows, s.histogram[..3].to_vec());
    assert_eq!(top.shallow_bytes, s.totals.shallow_bytes);
    let by_count = q(HistogramSort::Count, true, "", 0, 1);
    assert_eq!(by_count.rows[0].class_name, "byte[]");
    let workload = q(HistogramSort::Name, false, "heapworkload$", 0, 50);
    let names: Vec<_> = workload.rows.iter().map(|r| r.class_name.as_str()).collect();
    assert!(names.windows(2).all(|w| w[0] <= w[1]), "{names:?}");
    assert!(names.contains(&"HeapWorkload$Node") && workload.total == names.len());
    assert_eq!(workload.count, workload.rows.iter().map(|r| r.count).sum::<u64>());
    let page2 = q(HistogramSort::Shallow, true, "", 3, 3);
    assert_eq!(page2.rows, s.histogram[3..6].to_vec());
    assert!(q(HistogramSort::Shallow, true, "no-such-class", 0, 10).rows.is_empty());
}

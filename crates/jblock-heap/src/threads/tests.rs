use std::collections::HashMap;

use super::*;
use crate::dominator::{compute_dominators, AnalysisOptions};
use crate::index::tests::index_of_bytes;
use crate::index::IndexOptions;
use crate::testutil::{fixture, fixture_path};

/// MAT's thread_overview CSV row by thread address.
struct MatThread {
    name: String,
    shallow: u64,
    retained: u64,
    loader: Option<u64>,
    daemon: bool,
    priority: u32,
    state_value: u32,
}

fn csv_fields(line: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted) = (Vec::new(), String::new(), false);
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

fn addr(s: &str) -> Option<u64> {
    s.split("@ 0x").nth(1).and_then(|h| u64::from_str_radix(h.split_whitespace().next()?, 16).ok())
}

fn mat_threads(name: &str) -> HashMap<u64, MatThread> {
    let text = std::fs::read_to_string(fixture_path(name)).unwrap();
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let f = csv_fields(l);
            Some((
                addr(&f[0])?,
                MatThread {
                    name: f[1].clone(),
                    shallow: f[2].replace(',', "").parse().ok()?,
                    retained: f[3].replace(',', "").parse().ok()?,
                    loader: addr(&f[5]),
                    daemon: f[6] == "true",
                    priority: f[7].parse().ok()?,
                    state_value: f[9].parse().ok()?,
                },
            ))
        })
        .collect()
}

#[test]
fn thread_state_follows_jvmti_bits() {
    assert_eq!(thread_state(0), ThreadState::New);
    assert_eq!(thread_state(0x2), ThreadState::Terminated);
    assert_eq!(thread_state(0x5), ThreadState::Runnable);
    assert_eq!(thread_state(0x291), ThreadState::Waiting); // alive, waiting indefinitely, parked
    assert_eq!(thread_state(0x2a1), ThreadState::TimedWaiting);
    assert_eq!(thread_state(0x401), ThreadState::Blocked);
}

#[test]
fn threads_match_eclipse_mat_overview() {
    for (v, layout_diffs) in [("jdk21", 2usize), ("jdk8", 0)] {
        let data = fixture(&format!("{v}-threads.hprof.gz"));
        let ix = index_of_bytes(&data, &IndexOptions::default()).unwrap();
        let dt = compute_dominators(&ix, AnalysisOptions::default()).unwrap();
        let mut src: &[u8] = &data;
        let rows = thread_overview(&ix, &dt, Some(&mut src));
        let mat = mat_threads(&format!("{v}-threads.mat-threads.csv"));
        let by_id: HashMap<u64, &ThreadRow> = rows.iter().map(|r| (r.object_id, r)).collect();
        let mut size_diffs = 0;
        for (a, m) in &mat {
            let r = by_id.get(a).unwrap_or_else(|| panic!("{v}: MAT thread {a:#x} {} missing", m.name));
            assert_eq!(r.name.as_deref(), Some(m.name.as_str()), "{v} {a:#x}");
            assert_eq!((r.daemon, r.priority, r.state_value), (Some(m.daemon), Some(m.priority), Some(m.state_value)), "{v} {}", m.name);
            assert_eq!(r.context_loader.as_ref().map(|l| l.object_id), m.loader, "{v} {}", m.name);
            if (r.shallow_bytes, r.retained_bytes) != (m.shallow, m.retained) {
                // JDK 15+ field packing (MAT assumes the old layout; jblock follows the JVM).
                assert_eq!(r.retained_bytes as i64 - m.retained as i64, r.shallow_bytes as i64 - m.shallow as i64, "{v} {}", m.name);
                size_diffs += 1;
            }
        }
        assert_eq!(size_diffs, layout_diffs, "{v}");
        // Same set of threads as MAT, including the terminated but referenced one.
        assert_eq!(rows.len(), mat.len(), "{v}");
        let finished = rows.iter().find(|r| r.name.as_deref() == Some("jblock-finished")).unwrap();
        assert_eq!((finished.serial, finished.state), (None, Some(ThreadState::Terminated)), "{v}");
        assert!(rows.windows(2).all(|w| w[0].retained_bytes >= w[1].retained_bytes));
        // Holder first (2 MiB local), then the ThreadLocal owner.
        assert_eq!(rows[0].name.as_deref(), Some("jblock-holder"));
        assert_eq!(rows[1].name.as_deref(), Some("jblock-tl-owner"));
        assert_eq!(rows.iter().filter(|r| r.name.as_deref().is_some_and(|n| n.starts_with("pool-"))).count(), 30);
    }
}

#[test]
fn thread_details_attribute_locals_to_frames() {
    for v in ["jdk21", "jdk8"] {
        let data = fixture(&format!("{v}-threads.hprof.gz"));
        let ix = index_of_bytes(&data, &IndexOptions::default()).unwrap();
        let dt = compute_dominators(&ix, AnalysisOptions::default()).unwrap();
        let mut src: &[u8] = &data;
        let holder = thread_overview(&ix, &dt, Some(&mut src)).into_iter().find(|r| r.name.as_deref() == Some("jblock-holder")).unwrap();
        let d = thread_details(&ix, &dt, Some(&mut src), holder.index);
        let level3 = d.frames.iter().find(|f| f.frame.as_ref().is_some_and(|f| f.method == "level3")).unwrap();
        let big = level3.locals.iter().find(|l| l.object.class_name == "byte[]").unwrap();
        // As in MAT's report: byte[2097152] retained 2,097,168 in Holder.level3().
        assert_eq!(big.object.retained_bytes, 2_097_168, "{v}");
        assert_eq!(big.kind, RootKind::JavaFrame);
        assert_eq!(holder.max_local_retained, 2_097_168);
        let suspects: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(fixture_path(&format!("{v}-threads.mat-suspects.json"))).unwrap()).unwrap();
        let mat_local = suspects["suspects"].as_array().unwrap().iter().find(|s| s["kind"] == "thread").unwrap()["frames"][0]["local"].clone();
        assert_eq!(format!("{:#x}", big.object.object_id), mat_local.as_str().unwrap(), "{v}");
        // Frames keep stack order; other frames hold the Holder (`this`) and smaller locals.
        assert!(d.frames.windows(2).all(|w| w[0].depth + 1 == w[1].depth));
        assert_eq!(d.frames.len() as u32, holder.frames);
    }
}

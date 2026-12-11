use super::*;
use crate::dominator::{compute_dominators, AnalysisOptions};
use crate::index::tests::index_of_bytes;
use crate::index::IndexOptions;
use crate::testutil::{fixture, fixture_path};

fn hex(s: &str) -> u64 {
    u64::from_str_radix(s.trim_start_matches("0x"), 16).unwrap()
}

fn analyzed(v: &str) -> (Vec<u8>, HeapIndex, DominatorTree) {
    let data = fixture(&format!("{v}-threads.hprof.gz"));
    let ix = index_of_bytes(&data, &IndexOptions::default()).unwrap();
    let dt = compute_dominators(&ix, AnalysisOptions::default()).unwrap();
    (data, ix, dt)
}

/// Same suspects, sizes, accumulation points and significant locals as the
/// committed MAT Leak Suspects reports (scripts/mat-suspects.py).
#[test]
fn suspects_match_eclipse_mat() {
    for v in ["jdk21", "jdk8"] {
        let (data, ix, dt) = analyzed(v);
        let mut src: &[u8] = &data;
        let report = leak_suspects(&ix, &dt, Some(&mut src), DEFAULT_THRESHOLD_PERCENT);
        let mat: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(fixture_path(&format!("{v}-threads.mat-suspects.json"))).unwrap()).unwrap();
        let mat = mat["suspects"].as_array().unwrap();
        assert_eq!(report.suspects.len(), mat.len(), "{v}: {:#?}", report.suspects.iter().map(|s| (&s.class_name, s.retained_bytes)).collect::<Vec<_>>());
        for (s, m) in report.suspects.iter().zip(mat) {
            let ctx = format!("{v} suspect {}", m["number"]);
            assert_eq!(serde_json::to_value(s.kind).unwrap(), m["kind"], "{ctx}");
            assert_eq!(s.retained_bytes, m["retained"].as_u64().unwrap(), "{ctx}");
            let share = (s.retained_bytes as f64 * 10_000.0 / report.total_bytes as f64).round() / 100.0;
            assert_eq!(share, m["share"].as_f64().unwrap(), "{ctx}");
            match s.kind {
                SuspectKind::Class => {
                    assert_eq!(s.class_name, m["subject"].as_str().unwrap(), "{ctx}");
                    assert_eq!(s.count, m["count"].as_u64().unwrap(), "{ctx}");
                }
                SuspectKind::Object => assert_eq!(s.class_name, m["subject"].as_str().unwrap(), "{ctx}"),
                SuspectKind::Thread => {
                    assert_eq!(s.subject.object_id, hex(m["address"].as_str().unwrap()), "{ctx}");
                    let t = s.thread.as_ref().unwrap();
                    assert_eq!(t.thread.name.as_deref(), m["thread"].as_str(), "{ctx}");
                    let locals: Vec<(String, u64, u64)> = t
                        .frames
                        .iter()
                        .flat_map(|f| {
                            let fi = f.frame.as_ref().unwrap();
                            let loc = format!("{}.{}{} ({}:{})", fi.class_name, fi.method, fi.signature, fi.source_file.as_deref().unwrap_or(""), fi.line);
                            f.locals.iter().map(move |l| (loc.clone(), l.object.object_id, l.object.retained_bytes))
                        })
                        .collect();
                    let want: Vec<(String, u64, u64)> = m["frames"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|f| (f["frame"].as_str().unwrap().to_string(), hex(f["local"].as_str().unwrap()), f["retained"].as_u64().unwrap()))
                        .collect();
                    assert_eq!(locals, want, "{ctx}");
                }
            }
            match (&s.accumulation, m.get("accumulation")) {
                (Some(a), Some(want)) => {
                    assert_eq!(a.class_name, want["class"].as_str().unwrap(), "{ctx}");
                    assert_eq!(a.retained_bytes, want["retained"].as_u64().unwrap(), "{ctx}");
                    assert_eq!(a.object_id, hex(want["address"].as_str().unwrap()), "{ctx}");
                    assert_eq!(s.path.last().map(|p| p.object.index), Some(a.index), "{ctx}: path ends at the accumulation point");
                }
                (None, None) => {}
                (got, want) => panic!("{ctx}: accumulation {got:?} vs MAT {want:?}"),
            }
        }
    }
}

/// MAT's "top consumers of its minimum retained heap" for the class suspect.
#[test]
fn suspect_consumers_match_eclipse_mat() {
    let (data, ix, dt) = analyzed("jdk21");
    let mut src: &[u8] = &data;
    let report = leak_suspects(&ix, &dt, Some(&mut src), DEFAULT_THRESHOLD_PERCENT);
    let top: Vec<(&str, u64, u64)> = report.suspects[0].consumers.iter().take(3).map(|c| (c.class_name.as_str(), c.objects, c.shallow_bytes)).collect();
    assert_eq!(top, [("byte[]", 20_008, 4_160_248), ("ThreadLeakWorkload$Item", 20_000, 480_000), ("java.lang.Object[]", 4, 84_528)]);
    let holder = report.suspects.iter().find(|s| s.kind == SuspectKind::Thread).unwrap();
    assert_eq!((holder.consumers[0].class_name.as_str(), holder.consumers[0].shallow_bytes), ("byte[]", 2_097_168));
    // The group of threads: no reference path most of them share (each is a GC root).
    let threads = report.suspects.iter().find(|s| s.kind == SuspectKind::Class).unwrap();
    assert!(threads.chain.is_empty() && threads.accumulation.is_none());
    assert_eq!(threads.members.len(), 10);
}

/// A lower threshold adds the ThreadLocal owner (≈9% of the heap); 100% finds nothing.
#[test]
fn suspects_follow_the_threshold() {
    let (data, ix, dt) = analyzed("jdk21");
    let mut src: &[u8] = &data;
    let low = leak_suspects(&ix, &dt, Some(&mut src), 5);
    assert!(low.suspects.iter().any(|s| s.thread.as_ref().and_then(|t| t.thread.name.as_deref()) == Some("jblock-tl-owner")));
    assert!(leak_suspects(&ix, &dt, None, 100).suspects.is_empty());
    assert_eq!(leak_suspects(&ix, &dt, None, 0).threshold_percent, 1);
}

/// Common path of a group: the static list all items hang off.
#[test]
fn common_path_ends_at_the_shared_container() {
    let (_, ix, dt) = analyzed("jdk21");
    let item = ix.symbols.class_id_by_raw_name("ThreadLeakWorkload$Item").and_then(|c| ix.ids.index_of(c)).unwrap();
    let items: Vec<ObjIdx> = (0..ix.len()).filter(|&i| ix.class_of(i) == Some(item)).collect();
    assert_eq!(items.len(), 20_000);
    let path = common_path(&dt, &items);
    let names: Vec<String> = path.iter().map(|&p| ix.class_name(p)).collect();
    assert_eq!(names.last().map(String::as_str), Some("java.lang.Object[]"), "{names:?}");
    assert_eq!(names[names.len() - 2], "java.util.ArrayList");
    // Fewer than 80% sharing a start: no common path.
    assert!(common_path(&dt, &[]).is_empty());
}

/// The largest suspects carry their threads' complete stacks, with the
/// frames holding the suspect marked.
#[test]
fn top_suspects_carry_complete_stacks() {
    for (v, level3) in [("jdk21", 6), ("jdk8", 7)] {
        let (data, ix, dt) = analyzed(v);
        let mut src: &[u8] = &data;
        let report = leak_suspects(&ix, &dt, Some(&mut src), 5);
        assert!(report.suspects.len() > FULL_STACK_SUSPECTS - 1, "{v}");
        let names = |s: &LeakSuspect| s.stacks.iter().map(|st| (st.reason, st.thread.name.clone().unwrap())).collect::<Vec<_>>();
        // A static field holds suspect 1: no stack refers to it.
        assert!(report.suspects[0].stacks.is_empty(), "{v}: {:?}", names(&report.suspects[0]));
        // The thread suspect: every frame of jblock-holder, level3() marked for its 2 MiB byte[].
        let holder = &report.suspects[2];
        assert_eq!(names(holder), [(StackReason::Suspect, "jblock-holder".into()), (StackReason::Local, "main".into())], "{v}");
        let st = &holder.stacks[0];
        assert_eq!(st.frames.len() as u32, st.thread.frames, "{v}: complete stack");
        assert_eq!(st.marked, [level3], "{v}");
        let f = &st.frames[level3 as usize];
        assert_eq!(f.frame.as_ref().unwrap().method, "level3", "{v}");
        let big = f.locals.iter().find(|l| l.object.class_name == "byte[]" && l.object.retained_bytes >= 2 << 20).unwrap();
        assert_eq!(st.held, [big.object.index], "{v}: the local holding the suspect");
        // main() keeps a reference to the holder thread in a local.
        let main = &holder.stacks[1];
        assert_eq!(main.marked.len(), 1, "{v}");
        assert_eq!(main.frames[main.marked[0] as usize].frame.as_ref().unwrap().method, "main", "{v}");
        // Of main's large locals, only the holder thread is this suspect's.
        assert_eq!(main.held, [holder.subject.index], "{v}");
        // A thread group's largest member: its own locals are not "held".
        let group = &report.suspects[1];
        assert_eq!(group.kind, SuspectKind::Class);
        assert_eq!(group.stacks.len(), 1, "{v}: {:?}", names(group));
        assert!(group.stacks[0].marked.is_empty(), "{v}");
        // Only the largest suspects.
        assert!(report.suspects.iter().skip(FULL_STACK_SUSPECTS).all(|s| s.stacks.is_empty()));
        assert!(report.suspects.iter().all(|s| s.stacks.len() <= MAX_STACKS));
    }
}

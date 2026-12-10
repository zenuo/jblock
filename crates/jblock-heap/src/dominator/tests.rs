use std::collections::HashMap;

use super::*;
use crate::hprof::writer::{HprofWriter, Val};
use crate::hprof::{sub, tag, BasicType};
use crate::index::tests::index_of_bytes;
use crate::index::IndexOptions;
use crate::testutil::fixture;

/// Independent reference: Cooper–Harvey–Kennedy iterative dominators over the
/// same graph (virtual root = `n`), plus each node's reachability from it.
fn chk_idoms(ix: &HeapIndex, seeds: &[u32]) -> Vec<Option<u32>> {
    let n = ix.len() as usize;
    let root = n;
    let succ = |v: usize| -> Vec<usize> {
        if v == root {
            seeds.iter().map(|&s| s as usize).collect()
        } else {
            ix.outbound(v as u32).iter().map(|&t| t as usize).collect()
        }
    };
    // Postorder (iterative DFS).
    let mut post = vec![usize::MAX; n + 1];
    let mut order = Vec::new();
    let mut seen = vec![false; n + 1];
    let mut stack = vec![(root, 0usize)];
    seen[root] = true;
    while let Some(&mut (v, ref mut k)) = stack.last_mut() {
        let s = succ(v);
        if *k < s.len() {
            let t = s[*k];
            *k += 1;
            if !seen[t] {
                seen[t] = true;
                stack.push((t, 0));
            }
        } else {
            post[v] = order.len();
            order.push(v);
            stack.pop();
        }
    }
    let mut preds = vec![Vec::new(); n + 1];
    for v in 0..=n {
        if seen[v] {
            for t in succ(v) {
                preds[t].push(v);
            }
        }
    }
    let mut idom = vec![usize::MAX; n + 1];
    idom[root] = root;
    let intersect = |idom: &[usize], mut a: usize, mut b: usize| {
        while a != b {
            while post[a] < post[b] {
                a = idom[a];
            }
            while post[b] < post[a] {
                b = idom[b];
            }
        }
        a
    };
    let mut changed = true;
    while changed {
        changed = false;
        for &b in order.iter().rev() {
            if b == root {
                continue;
            }
            let mut new = usize::MAX;
            for &p in &preds[b] {
                if idom[p] != usize::MAX {
                    new = if new == usize::MAX { p } else { intersect(&idom, p, new) };
                }
            }
            if new != idom[b] {
                idom[b] = new;
                changed = true;
            }
        }
    }
    (0..n).map(|v| seen[v].then(|| if idom[v] == root { VIRTUAL_ROOT } else { idom[v] as u32 })).collect()
}

/// Deduplicated GC root objects in record order (what `compute_dominators` seeds with).
fn root_seeds(ix: &HeapIndex) -> Vec<u32> {
    let mut seen = vec![false; ix.len() as usize];
    ix.dominator_roots().filter_map(|(r, _)| (!std::mem::replace(&mut seen[r as usize], true)).then_some(r)).collect()
}

fn check_against_reference(ix: &HeapIndex, dt: &DominatorTree) {
    let reference = chk_idoms(ix, &root_seeds(ix));
    for i in 0..ix.len() {
        assert_eq!(dt.idom(i), reference[i as usize], "object {i}");
    }
}

/// Small random object graphs as real HPROF (one class with 3 reference fields).
fn random_graph(seed: u64, n: u64, roots: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut rnd = move |m: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % m
    };
    let (class, f) = (0x10u64, 0x20u64);
    let mut w = HprofWriter::new("1.0.2", 8);
    w.utf8(1, "N").utf8(2, "a").utf8(3, "b").utf8(4, "c").load_class(1, class, 1);
    w.begin_heap(tag::HEAP_DUMP_SEGMENT);
    w.class_dump(class, 0, &[], &[(2, BasicType::Object), (3, BasicType::Object), (4, BasicType::Object)]);
    let id = |i: u64| f + i * 16;
    for _ in 0..roots {
        w.root(sub::ROOT_JNI_GLOBAL, id(rnd(n)));
    }
    for i in 0..n {
        let r = |rnd: &mut dyn FnMut(u64) -> u64| if rnd(4) == 0 { Val::Obj(0) } else { Val::Obj(id(rnd(n))) };
        let vals = [r(&mut rnd), r(&mut rnd), r(&mut rnd)];
        w.instance(id(i), class, &vals);
    }
    w.end_heap();
    w.finish()
}

#[test]
fn dominators_match_reference_on_random_graphs() {
    for seed in 1..60u64 {
        let n = 5 + seed * 3;
        let data = random_graph(seed, n, 1 + seed % 4);
        let ix = index_of_bytes(&data, &IndexOptions::default()).unwrap();
        for keep in [false, true] {
            let dt = compute_dominators(&ix, AnalysisOptions { keep_unreachable: keep }).unwrap();
            if !keep {
                check_against_reference(&ix, &dt);
            }
            // Retained size by definition: shallow bytes that become unreachable
            // from the virtual root when the object is removed.
            let included: Vec<u32> = (0..ix.len()).filter(|&i| dt.included(i)).collect();
            let seeds: Vec<u32> = dt.children(None).iter().copied().filter(|&c| dt.idom(c) == Some(VIRTUAL_ROOT)).collect();
            let reach = |skip: Option<u32>| {
                let mut seen = vec![false; ix.len() as usize];
                let starts: Vec<u32> = if keep {
                    // kept components hang off the virtual root through their seeds
                    seeds.clone()
                } else {
                    root_seeds(&ix)
                };
                let mut stack: Vec<u32> = starts.into_iter().filter(|&s| Some(s) != skip).collect();
                for &s in &stack {
                    seen[s as usize] = true;
                }
                while let Some(v) = stack.pop() {
                    for &t in ix.outbound(v) {
                        if Some(t) != skip && !seen[t as usize] {
                            seen[t as usize] = true;
                            stack.push(t);
                        }
                    }
                }
                seen
            };
            if !keep {
                let all = reach(None);
                for &v in &included {
                    let without = reach(Some(v));
                    let lost: u64 = (0..ix.len()).filter(|&i| all[i as usize] && !without[i as usize]).map(|i| ix.shallow(i)).sum();
                    assert_eq!(dt.retained(v), lost, "seed {seed} object {v}");
                }
                assert_eq!(dt.total_bytes, (0..ix.len()).filter(|&i| all[i as usize]).map(|i| ix.shallow(i)).sum::<u64>());
            } else {
                assert_eq!(included.len() as u32, ix.len(), "keep_unreachable includes everything");
            }
            // Children lists are sorted by retained size and partition the analyzed objects.
            let mut listed = 0;
            for parent in std::iter::once(None).chain(included.iter().map(|&i| Some(i))) {
                let kids = dt.children(parent);
                assert!(kids.windows(2).all(|w| dt.retained(w[0]) >= dt.retained(w[1])));
                listed += kids.len();
            }
            assert_eq!(listed, included.len());
        }
    }
}

#[test]
fn dominators_deep_chain_does_not_recurse() {
    // 10⁶-node singly linked list: deep enough to overflow any recursive DFS.
    let n = 1_000_000u64;
    let (class, base) = (0x10u64, 0x1000u64);
    let mut w = HprofWriter::new("1.0.2", 8);
    w.utf8(1, "Node").utf8(2, "next").load_class(1, class, 1);
    w.begin_heap(tag::HEAP_DUMP_SEGMENT);
    w.class_dump(class, 0, &[], &[(2, BasicType::Object)]);
    w.root(sub::ROOT_JNI_GLOBAL, base);
    for i in 0..n {
        let next = if i + 1 < n { base + (i + 1) * 16 } else { 0 };
        w.instance(base + i * 16, class, &[Val::Obj(next)]);
    }
    w.end_heap();
    let ix = index_of_bytes(&w.finish(), &IndexOptions::default()).unwrap();
    let dt = compute_dominators(&ix, AnalysisOptions::default()).unwrap();
    let head = ix.ids.index_of(base).unwrap();
    let tail = ix.ids.index_of(base + (n - 1) * 16).unwrap();
    // 16 B per node (12-byte header + 4-byte ref), plus the class object, which
    // is only reached through the nodes.
    let class_obj = ix.ids.index_of(class).unwrap();
    assert_eq!(dt.retained(head), n * 16 + ix.shallow(class_obj));
    assert_eq!(dt.idom(head), Some(VIRTUAL_ROOT));
    assert_eq!(dt.idom(tail), Some(ix.ids.index_of(base + (n - 2) * 16).unwrap()));
    assert_eq!(dt.path_to_root(tail).unwrap().len() as u64, n);
    assert_eq!(dt.dominator_chain(tail).len() as u64, n);
    // The class object is reached through every node but dominated only by the head.
    assert_eq!(dt.idom(ix.ids.index_of(class).unwrap()), Some(head));
}

/// Objects of one class in an index, by Java-form class name.
fn instances_of(ix: &HeapIndex, name: &str) -> Vec<u32> {
    (0..ix.len()).filter(|&i| ix.kind(i) == crate::index::ObjKind::Instance && ix.class_name(i) == name).collect()
}

#[test]
fn dominators_fixture_workload_retained_sizes() {
    let ix = index_of_bytes(&fixture("jdk21-live.hprof.gz"), &IndexOptions::default()).unwrap();
    let dt = compute_dominators(&ix, AnalysisOptions::default()).unwrap();
    check_against_reference(&ix, &dt);
    // The static list head retains the whole 10,000-node list (24 B each).
    let nodes = instances_of(&ix, "HeapWorkload$Node");
    assert_eq!(nodes.len(), 10_000);
    assert_eq!(nodes.iter().map(|&i| dt.retained(i)).max(), Some(240_000));
    // Each Holder retains itself (24 B) and its int[256] (1,040 B); the name String is shared with the Thread.
    let holders = instances_of(&ix, "HeapWorkload$Holder");
    assert_eq!(holders.iter().map(|&h| dt.retained(h)).collect::<Vec<_>>(), vec![1_064; 4]);
    // LeakEntry objects are shared between the map and the previous entry: each
    // retains itself (32 B) and its byte[64] payload (80 B).
    let leaks = instances_of(&ix, "HeapWorkload$LeakEntry");
    assert_eq!(leaks.len(), 2_000);
    assert!(leaks.iter().all(|&l| dt.retained(l) == 112));
    // Shortest path from a GC root to the last list node: a root, then the
    // 10,000 nodes of the list (main's stack frame still holds the head).
    let tail = *nodes.iter().min_by_key(|&&i| dt.retained(i)).unwrap();
    let path = dt.path_to_root(tail).unwrap();
    assert!(ix.roots().iter().any(|&(r, _)| r == path[0]));
    assert_eq!(*path.last().unwrap(), tail);
    let list_part = &path[path.len() - 10_000..];
    assert!(list_part.iter().all(|&p| ix.class_name(p) == "HeapWorkload$Node"));
    assert!(path.len() <= 10_002, "shortest path: {} hops", path.len());
    // The dominator chain of the tail runs down the whole list.
    assert!(dt.dominator_chain(tail).len() >= 10_000);
    // Top-level dominators are sorted and sum to the analyzed heap.
    let top = dt.children(None);
    assert_eq!(top.iter().map(|&t| dt.retained(t)).sum::<u64>(), dt.total_bytes);
    assert_eq!(dt.unreachable_objects, ix.len() as u64 - dt.reachable_objects);
}

#[test]
fn dominators_unreachable_discarded_or_kept() {
    // `-all` dump: the 1,000 Garbage objects are unreachable.
    let ix = index_of_bytes(&fixture("jdk21-all.hprof.gz"), &IndexOptions::default()).unwrap();
    let garbage = instances_of(&ix, "HeapWorkload$Garbage");
    assert_eq!(garbage.len(), 1_000);
    let default = compute_dominators(&ix, AnalysisOptions::default()).unwrap();
    assert!(garbage.iter().all(|&g| !default.included(g) && default.path_to_root(g).is_none()));
    assert!(default.unreachable_objects >= 1_000);
    let kept = compute_dominators(&ix, AnalysisOptions { keep_unreachable: true }).unwrap();
    assert!(garbage.iter().all(|&g| kept.included(g)));
    // The chain head (created last) retains all 1,000 Garbage objects (24 B each).
    assert_eq!(garbage.iter().map(|&g| kept.retained(g)).max(), Some(24_000));
    assert_eq!(kept.total_bytes, default.total_bytes + default.unreachable_bytes);
    // Kept garbage can point into live objects and so change their dominators
    // (as in MAT). Check against the reference with every object the virtual
    // root dominates directly as an extra seed: a root edge to a node already
    // dominated only by the root changes no dominance relation.
    let mut seeds = root_seeds(&ix);
    seeds.extend((0..ix.len()).filter(|&i| kept.idom(i) == Some(VIRTUAL_ROOT)));
    let reference = chk_idoms(&ix, &seeds);
    for i in 0..ix.len() {
        assert_eq!(kept.idom(i), reference[i as usize], "object {i}");
    }
    let by_kind: HashMap<bool, usize> = garbage.iter().fold(HashMap::new(), |mut m, &g| {
        *m.entry(kept.idom(g) == Some(VIRTUAL_ROOT)).or_default() += 1;
        m
    });
    assert_eq!(by_kind.get(&true), Some(&1), "one seed per unreachable component");
}

/// Per-object shallow / retained sizes exported by Eclipse MAT 1.17 (OQL CSV,
/// see scripts/compare-with-mat.py), keyed by address.
fn mat_sizes(name: &str) -> HashMap<u64, (u64, u64)> {
    let text = String::from_utf8(fixture(name)).unwrap();
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let mut f = l.split(',');
            let addr = u64::from_str_radix(f.next()?.trim_start_matches("0x"), 16).ok()?;
            Some((addr, (f.next()?.parse().ok()?, f.next()?.parse().ok()?)))
        })
        .collect()
}

#[test]
fn dominators_match_eclipse_mat() {
    // JDK 21: MAT pads every superclass's field block (the JDK ≤ 14 layout); the
    // JVM packs them (JDK 15+). These objects differ for that reason only, and
    // jblock's shallow sizes equal the JVM's own histogram (summary tests).
    let jdk21_layout: HashMap<u64, i64> = [
        (0xfd66d470, -24), // LazyCodeSourcePermissionCollection (shallow 24 vs MAT 32)
        (0xfd66d760, -24), // ProtectionDomain (dominates the three collections)
        (0xfd66d4f0, -16), // Permissions (shallow 24 vs MAT 32)
        (0xfd669f28, -8),  // Finalizer$FinalizerThread
        (0xfd66d2e0, -8),  // InnocuousThread
        (0xfd66d608, -8),  // BasicPermissionCollection (shallow 24 vs MAT 32)
        (0xfd66d508, -8),  // ConcurrentHashMap ┐ dominate BasicPermissionCollection
        (0xfd66d660, -8),  // Node[]            │
        (0xfd66d6b0, -8),  // Node              ┘
    ]
    .into_iter()
    .collect();
    for (dump, mat_csv, allowed) in [
        ("jdk21-live.hprof.gz", "jdk21-live.mat.csv.gz", jdk21_layout),
        ("jdk8-live.hprof.gz", "jdk8-live.mat.csv.gz", HashMap::new()),
    ] {
        let ix = index_of_bytes(&fixture(dump), &IndexOptions::default()).unwrap();
        let dt = compute_dominators(&ix, AnalysisOptions::default()).unwrap();
        let mat = mat_sizes(mat_csv);
        let mut checked = 0;
        for (&addr, &(shallow, retained)) in &mat {
            if addr == 0 {
                continue; // MAT's pseudo <system class loader>
            }
            let i = ix.ids.index_of(addr).unwrap_or_else(|| panic!("{dump}: {addr:#x} not indexed"));
            assert!(dt.included(i), "{dump}: {addr:#x} reachable in MAT");
            let delta = dt.retained(i) as i64 - retained as i64;
            assert_eq!(delta, allowed.get(&addr).copied().unwrap_or(0), "{dump}: retained of {addr:#x} {}", ix.class_name(i));
            if !allowed.contains_key(&addr) {
                assert_eq!(ix.shallow(i), shallow, "{dump}: shallow of {addr:#x} {}", ix.class_name(i));
            }
            checked += 1;
        }
        // Same analyzed object set: everything jblock keeps is in MAT's export.
        assert_eq!(checked as u64, dt.reachable_objects, "{dump}");
    }
}

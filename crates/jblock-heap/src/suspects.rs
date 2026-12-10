//! Leak Suspects (feat-099), after Eclipse MAT's `FindLeaksQuery`:
//!
//! 1. every top-level dominator retaining more than `p` of the analyzed heap
//!    is a suspect on its own (a *thread* suspect when it is a `Thread`);
//! 2. the remaining top-level dominators are grouped by class (class object,
//!    so class + loader); a group retaining more than `p` together is a suspect;
//! 3. from a single suspect, the accumulation point is found by walking down
//!    the dominator tree to the largest child while it keeps at least `r` of
//!    its parent's retained size;
//! 4. for a group, the accumulation point is the end of the reference path
//!    from the GC roots that more than 80% of the members share.
//!
//! `p` = 10% and `r` = 0.7, as in MAT; checked against MAT's reports on the
//! thread fixtures (docs/design/heap-thread-leak-analysis.md §4.4).

use crate::dominator::{DominatorTree, VIRTUAL_ROOT};
use crate::idmap::ObjIdx;
use crate::index::HeapIndex;
use crate::report::{object_row, path_to_root, ObjectRow, PathStep};
use crate::source::ReadAt;
use crate::threads::{thread_details, FrameLocals, ObjectRef, ThreadClasses, ThreadRow};
use crate::util::FastMap;

/// Suspects retain more than this share of the analyzed heap (percent).
pub const DEFAULT_THRESHOLD_PERCENT: u32 = 10;
/// Keep descending while the largest child retains at least this share of its parent.
pub const BIG_DROP_RATIO: f64 = 0.7;
/// A group's common path continues while more than this share of the members share it.
pub const COMMON_PATH_SHARE: f64 = 0.8;
/// Members of a group whose paths are followed (largest first).
pub const MAX_PATHS: usize = 10_000;
/// Locals shown for a thread suspect retain at least this share of the heap.
const SIGNIFICANT_LOCAL_SHARE: f64 = 0.01;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SuspectKind {
    /// One object (a class object for static fields, a collection…).
    Object,
    /// Many top-level instances of one class.
    Class,
    /// A thread, usually through its stack locals.
    Thread,
}

/// Objects of one class inside a suspect's retained set.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Consumer {
    pub class_name: String,
    pub objects: u64,
    pub shallow_bytes: u64,
}

/// The thread behind a thread suspect and its frames holding large locals.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ThreadSuspect {
    pub thread: ThreadRow,
    pub frames: Vec<FrameLocals>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LeakSuspect {
    pub kind: SuspectKind,
    /// The suspect object; for a class group its largest member.
    pub subject: ObjectRow,
    /// Class of the suspect (of the group's members), Java form.
    pub class_name: String,
    /// Loader of that class (of the class itself for class objects); `None`
    /// for the bootstrap loader.
    pub loader: Option<ObjectRef>,
    /// 1, or the number of group members.
    pub count: u64,
    pub retained_bytes: u64,
    /// Object suspects: dominator chain from the subject to the accumulation
    /// point. Groups: the reference path most members share, from a GC root.
    pub chain: Vec<ObjectRow>,
    /// Where the memory is accumulated, when not the subject itself.
    pub accumulation: Option<ObjectRow>,
    /// Shortest path from a GC root to the accumulation point (else the subject).
    pub path: Vec<PathStep>,
    /// Largest classes in the retained set, by shallow size.
    pub consumers: Vec<Consumer>,
    /// Largest group members (class suspects only).
    pub members: Vec<ObjectRow>,
    pub thread: Option<ThreadSuspect>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SuspectsReport {
    pub threshold_percent: u32,
    pub threshold_bytes: u64,
    /// Analyzed heap (shares are relative to it).
    pub total_bytes: u64,
    /// Largest first.
    pub suspects: Vec<LeakSuspect>,
}

fn again<'s>(src: &'s mut Option<&mut dyn ReadAt>) -> Option<&'s mut dyn ReadAt> {
    match src {
        Some(s) => Some(&mut **s),
        None => None,
    }
}

fn object_ref(ix: &HeapIndex, i: ObjIdx) -> ObjectRef {
    ObjectRef { index: i, object_id: ix.ids.id_of(i), class_name: ix.class_name(i) }
}

/// Walk down to the largest child while it keeps `BIG_DROP_RATIO` of its parent.
pub fn accumulation_chain(dt: &DominatorTree, from: ObjIdx) -> Vec<ObjIdx> {
    let mut chain = vec![from];
    let mut at = from;
    while let Some(&child) = dt.children(Some(at)).first() {
        let (parent_size, child_size) = (dt.retained(at), dt.retained(child));
        if parent_size == 0 || (child_size as f64) < BIG_DROP_RATIO * parent_size as f64 {
            break;
        }
        chain.push(child);
        at = child;
    }
    chain
}

/// The path from the GC roots that more than `COMMON_PATH_SHARE` of `members`
/// share (root first; empty when they have no common start).
pub fn common_path(dt: &DominatorTree, members: &[ObjIdx]) -> Vec<ObjIdx> {
    // Nodes on the members' shortest paths (a tree, from the BFS parents) with
    // how many members lie below them. Each walk up stops at a known node.
    let mut parent: FastMap<u32> = FastMap::default();
    let mut hits: FastMap<u64> = FastMap::default();
    let mut tops = Vec::new();
    let mut sampled = 0u64;
    for &m in members.iter().take(MAX_PATHS) {
        if dt.path_parent(m).is_none() {
            continue;
        }
        sampled += 1;
        *hits.entry(m as u64).or_default() += 1;
        let mut at = m;
        while !parent.contains_key(&(at as u64)) {
            let Some(p) = dt.path_parent(at) else { break };
            parent.insert(at as u64, p);
            if p == VIRTUAL_ROOT {
                tops.push(at);
                break;
            }
            at = p;
        }
    }
    if sampled == 0 {
        return Vec::new();
    }
    let mut children: FastMap<Vec<u32>> = FastMap::default();
    for (&node, &p) in &parent {
        children.entry(p as u64).or_default().push(node as u32);
    }
    // Subtree counts, children before parents (iterative post-order).
    let mut count: FastMap<u64> = FastMap::default();
    let mut stack: Vec<(u32, bool)> = tops.iter().map(|&t| (t, false)).collect();
    while let Some((node, done)) = stack.pop() {
        if done {
            let below: u64 = children.get(&(node as u64)).map_or(0, |cs| cs.iter().map(|c| count[&(*c as u64)]).sum());
            count.insert(node as u64, below + hits.get(&(node as u64)).copied().unwrap_or(0));
        } else {
            stack.push((node, true));
            if let Some(cs) = children.get(&(node as u64)) {
                stack.extend(cs.iter().map(|&c| (c, false)));
            }
        }
    }
    let need = COMMON_PATH_SHARE * sampled as f64;
    let mut path = Vec::new();
    let mut level: &[u32] = &tops;
    // Largest count first; ties by index so the result is deterministic.
    while let Some(&best) = level.iter().max_by_key(|&&n| (count[&(n as u64)], std::cmp::Reverse(n))) {
        if count[&(best as u64)] as f64 <= need {
            break;
        }
        path.push(best);
        level = children.get(&(best as u64)).map_or(&[], Vec::as_slice);
    }
    path
}

/// Classes in the union of the dominator subtrees of `tops`, largest shallow first.
fn consumers(ix: &HeapIndex, dt: &DominatorTree, tops: &[ObjIdx], limit: usize) -> Vec<Consumer> {
    let mut by_class: FastMap<(ObjIdx, u64, u64)> = FastMap::default();
    let mut stack: Vec<ObjIdx> = tops.to_vec();
    while let Some(i) = stack.pop() {
        let e = by_class.entry(ix.class_key(i) as u64).or_insert((i, 0, 0));
        e.1 += 1;
        e.2 += ix.shallow(i);
        stack.extend_from_slice(dt.children(Some(i)));
    }
    let mut rows: Vec<Consumer> =
        by_class.into_values().map(|(rep, objects, shallow_bytes)| Consumer { class_name: ix.class_name(rep), objects, shallow_bytes }).collect();
    rows.sort_by(|a, b| b.shallow_bytes.cmp(&a.shallow_bytes).then_with(|| a.class_name.cmp(&b.class_name)));
    rows.truncate(limit);
    rows
}

/// Class of a suspect as MAT names it: the class itself for class objects.
fn subject_class(ix: &HeapIndex, i: ObjIdx) -> String {
    match ix.kind(i) {
        crate::index::ObjKind::Class => format!("class {}", ix.class_object_name(i)),
        _ => ix.class_name(i),
    }
}

fn thread_suspect(ix: &HeapIndex, dt: &DominatorTree, src: Option<&mut dyn ReadAt>, thread: ObjIdx) -> ThreadSuspect {
    let details = thread_details(ix, dt, src, thread);
    let min = (SIGNIFICANT_LOCAL_SHARE * dt.total_bytes as f64) as u64;
    let frames = details
        .frames
        .into_iter()
        .filter_map(|mut f| {
            f.locals.retain(|l| l.object.index != thread && l.object.retained_bytes >= min.max(1));
            f.retained_bytes = f.locals.iter().map(|l| l.object.retained_bytes).sum();
            (!f.locals.is_empty()).then_some(f)
        })
        .take(10)
        .collect();
    ThreadSuspect { thread: details.thread, frames }
}

/// Leak suspects of an analyzed heap; `threshold_percent` is `p` (1–100).
pub fn leak_suspects(ix: &HeapIndex, dt: &DominatorTree, mut src: Option<&mut dyn ReadAt>, threshold_percent: u32) -> SuspectsReport {
    let p = threshold_percent.clamp(1, 100);
    let threshold = dt.total_bytes * p as u64 / 100;
    let tops = dt.children(None);
    let mut threads = ThreadClasses::new(ix);
    let mut suspects = Vec::new();

    // 1. Single objects (top-level dominators are sorted, largest first).
    let big = tops.iter().take_while(|&&t| dt.retained(t) > threshold).count();
    for &t in &tops[..big] {
        let chain = accumulation_chain(dt, t);
        let acc = *chain.last().unwrap_or(&t);
        let is_thread = threads.is_thread(t);
        let thread_on_chain = chain.iter().copied().find(|&c| threads.is_thread(c));
        suspects.push(LeakSuspect {
            kind: if is_thread { SuspectKind::Thread } else { SuspectKind::Object },
            subject: object_row(ix, dt, again(&mut src), t),
            class_name: subject_class(ix, t),
            loader: ix.loader_of(t).map(|l| object_ref(ix, l)),
            count: 1,
            retained_bytes: dt.retained(t),
            chain: chain.iter().map(|&c| object_row(ix, dt, again(&mut src), c)).collect(),
            accumulation: (acc != t).then(|| object_row(ix, dt, again(&mut src), acc)),
            path: path_to_root(ix, dt, again(&mut src), acc).unwrap_or_default(),
            consumers: consumers(ix, dt, &[t], 5),
            members: Vec::new(),
            thread: thread_on_chain.map(|th| thread_suspect(ix, dt, again(&mut src), th)),
        });
    }

    // 2. The other top-level dominators, grouped by class.
    let mut groups: FastMap<(u64, Vec<ObjIdx>)> = FastMap::default();
    for &t in &tops[big..] {
        let g = groups.entry(ix.class_key(t) as u64).or_default();
        g.0 += dt.retained(t);
        g.1.push(t);
    }
    let mut groups: Vec<(u64, Vec<ObjIdx>)> = groups.into_values().filter(|(retained, _)| *retained > threshold).collect();
    groups.sort_by(|a, b| b.0.cmp(&a.0).then(a.1[0].cmp(&b.1[0])));
    for (retained, members) in groups {
        // Members keep the dominator order: largest first.
        let path = common_path(dt, &members);
        let acc = path.last().copied();
        let first = members[0];
        suspects.push(LeakSuspect {
            kind: SuspectKind::Class,
            subject: object_row(ix, dt, again(&mut src), first),
            class_name: ix.class_name(first),
            loader: ix.loader_of(first).map(|l| object_ref(ix, l)),
            count: members.len() as u64,
            retained_bytes: retained,
            chain: path.iter().map(|&c| object_row(ix, dt, again(&mut src), c)).collect(),
            accumulation: acc.map(|a| object_row(ix, dt, again(&mut src), a)),
            path: path_to_root(ix, dt, again(&mut src), acc.unwrap_or(first)).unwrap_or_default(),
            consumers: consumers(ix, dt, &members, 5),
            members: members.iter().take(10).map(|&m| object_row(ix, dt, again(&mut src), m)).collect(),
            thread: None,
        });
    }
    suspects.sort_by(|a, b| b.retained_bytes.cmp(&a.retained_bytes));
    SuspectsReport { threshold_percent: p, threshold_bytes: threshold, total_bytes: dt.total_bytes, suspects }
}

#[cfg(test)]
mod tests;

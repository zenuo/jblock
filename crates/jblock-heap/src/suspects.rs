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
//!
//! Beyond MAT, the largest [`FULL_STACK_SUSPECTS`] suspects carry the complete
//! stacks of the threads involved (the suspect thread, a thread on the path
//! from the GC roots, or threads whose stack locals point into the suspect),
//! with the frames holding the suspect marked: the code to look at.

use crate::dominator::{DominatorTree, VIRTUAL_ROOT};
use crate::idmap::ObjIdx;
use crate::index::HeapIndex;
use crate::report::{object_row, path_to_root, ObjectRow, PathStep};
use crate::source::ReadAt;
use crate::threads::{thread_details, FrameLocals, LocalRow, ObjectRef, ThreadClasses, ThreadRow};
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
/// The largest suspects whose threads' complete stacks are included.
pub const FULL_STACK_SUSPECTS: usize = 4;
/// Complete stacks per suspect.
pub const MAX_STACKS: usize = 3;
/// Dominator-tree steps walked up from a stack local to find the suspect above it.
const MAX_IDOM_WALK: usize = 4096;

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

/// Why a thread's stack is shown with a suspect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StackReason {
    /// The thread is the suspect, on its dominator chain, or a group member.
    Suspect,
    /// The thread is on the path from a GC root to the suspect.
    Path,
    /// A stack local of the thread refers into (or retains) the suspect.
    Local,
}

/// A thread's complete stack, as shown with one of the largest suspects.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SuspectStack {
    pub reason: StackReason,
    pub thread: ThreadRow,
    /// Every frame, top first; `locals` keeps the frame's locals that belong
    /// to the suspect and those retaining ≥ 1% of the heap.
    pub frames: Vec<FrameLocals>,
    /// Depths of the frames whose locals belong to the suspect.
    pub marked: Vec<u32>,
    /// The locals (object indices) that belong to the suspect.
    pub held: Vec<ObjIdx>,
    /// Locals of the suspect without a known frame (JNI, native stack).
    pub other_locals: Vec<LocalRow>,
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
    /// Complete stacks of the threads involved (largest suspects only, at
    /// most [`MAX_STACKS`]); empty when no thread holds the suspect.
    pub stacks: Vec<SuspectStack>,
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

/// Objects that make up a suspect, to tell whether a stack local belongs to it.
struct SuspectObjects {
    /// Subject, chain, accumulation point, path and shown members.
    on_suspect: FastMap<()>,
    /// Dominators above the accumulation point (a local there retains it).
    above: FastMap<()>,
    /// The accumulation point (else the subject): locals below it are inside
    /// the suspect. `None` for a thread, whose own locals all lie below it.
    acc: Option<ObjIdx>,
    /// Class groups of non-thread classes: top-level dominators of this class
    /// at most the threshold are members (a thread member's own locals say nothing).
    group: Option<(u32, u64)>,
    /// `holds` answers by object, for the objects its walks went through.
    memo: std::cell::RefCell<FastMap<bool>>,
}

impl SuspectObjects {
    fn new(ix: &HeapIndex, dt: &DominatorTree, threads: &mut ThreadClasses, s: &LeakSuspect, threshold: u64) -> Self {
        let mut on_suspect = FastMap::default();
        let rows = std::iter::once(&s.subject).chain(&s.chain).chain(&s.accumulation).chain(&s.members);
        for i in rows.map(|r| r.index).chain(s.path.iter().map(|p| p.object.index)) {
            on_suspect.insert(i as u64, ());
        }
        let acc = s.accumulation.as_ref().map_or(s.subject.index, |a| a.index);
        let mut above: FastMap<()> = dt.dominator_chain(acc).into_iter().rev().take(MAX_IDOM_WALK).map(|i| (i as u64, ())).collect();
        above.remove(&(acc as u64));
        let group = (s.kind == SuspectKind::Class && !threads.is_thread(s.subject.index)).then(|| (ix.class_key(s.subject.index), threshold));
        let acc = (!threads.is_thread(acc)).then_some(acc);
        Self { on_suspect, above, acc, group, memo: Default::default() }
    }

    /// Whether a stack local is part of the suspect, retains it, or lies below
    /// its accumulation point (a group member) in the dominator tree. Answers
    /// are remembered for every object walked through, so many locals sharing
    /// a dominator chain cost one walk.
    fn holds(&self, ix: &HeapIndex, dt: &DominatorTree, local: ObjIdx) -> bool {
        if self.on_suspect.contains_key(&(local as u64)) || self.above.contains_key(&(local as u64)) {
            return true;
        }
        let mut memo = self.memo.borrow_mut();
        let mut walked = Vec::new();
        let mut at = local;
        let answer = loop {
            if let Some(&known) = memo.get(&(at as u64)) {
                break known;
            }
            if walked.len() >= MAX_IDOM_WALK {
                break false;
            }
            walked.push(at);
            match dt.idom(at) {
                Some(d) if Some(d) == self.acc => break true,
                Some(VIRTUAL_ROOT) => {
                    break self.group.is_some_and(|(key, threshold)| ix.class_key(at) == key && dt.retained(at) <= threshold);
                }
                Some(d) => at = d,
                None => break false,
            }
        };
        for w in walked {
            memo.insert(w as u64, answer);
        }
        answer
    }
}

/// Complete stacks of the threads involved in a suspect: the suspect thread,
/// threads on its path from a GC root, then threads whose locals hold it.
fn suspect_stacks(
    ix: &HeapIndex,
    dt: &DominatorTree,
    mut src: Option<&mut dyn ReadAt>,
    threads: &mut ThreadClasses,
    s: &LeakSuspect,
    threshold: u64,
) -> Vec<SuspectStack> {
    let objects = SuspectObjects::new(ix, dt, threads, s, threshold);
    let mut picked: Vec<(ObjIdx, StackReason)> = Vec::new();
    let mut pick = |t: ObjIdx, reason: StackReason| {
        if picked.len() < MAX_STACKS && !picked.iter().any(|&(p, _)| p == t) {
            picked.push((t, reason));
        }
    };
    let own = std::iter::once(&s.subject).chain(&s.chain).map(|r| r.index);
    for t in own.filter(|&t| threads.is_thread(t)) {
        pick(t, StackReason::Suspect);
    }
    for t in s.path.iter().map(|p| p.object.index).filter(|&t| threads.is_thread(t)) {
        pick(t, StackReason::Path);
    }
    // Threads whose locals hold the suspect, the largest such local first.
    let mut by_local: Vec<(u64, ObjIdx)> = ix
        .thread_roots()
        .iter()
        .filter_map(|r| {
            let held = ix.stack_locals(r.object).iter().filter(|l| l.object != r.object && objects.holds(ix, dt, l.object));
            held.map(|l| dt.retained(l.object)).max().map(|size| (size, r.object))
        })
        .collect();
    by_local.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    for (_, t) in by_local {
        pick(t, StackReason::Local);
    }
    let min = ((SIGNIFICANT_LOCAL_SHARE * dt.total_bytes as f64) as u64).max(1);
    picked
        .into_iter()
        .map(|(t, reason)| {
            let details = thread_details(ix, dt, again(&mut src), t);
            let mut marked = Vec::new();
            let mut held: Vec<ObjIdx> = Vec::new();
            let frames = details
                .frames
                .into_iter()
                .map(|mut f| {
                    let mine: Vec<ObjIdx> = f.locals.iter().map(|l| l.object.index).filter(|&i| i != t && objects.holds(ix, dt, i)).collect();
                    f.locals.retain(|l| l.object.index != t && (l.object.retained_bytes >= min || mine.contains(&l.object.index)));
                    f.retained_bytes = f.locals.iter().map(|l| l.object.retained_bytes).sum();
                    if !mine.is_empty() {
                        marked.push(f.depth);
                    }
                    held.extend(mine);
                    f
                })
                .collect();
            let other_locals: Vec<LocalRow> =
                details.other_locals.into_iter().filter(|l| l.object.index != t && objects.holds(ix, dt, l.object.index)).collect();
            held.extend(other_locals.iter().map(|l| l.object.index));
            held.sort_unstable();
            held.dedup();
            SuspectStack { reason, thread: details.thread, frames, marked, held, other_locals }
        })
        .collect()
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
            stacks: Vec::new(),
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
            stacks: Vec::new(),
        });
    }
    suspects.sort_by(|a, b| b.retained_bytes.cmp(&a.retained_bytes));
    for s in suspects.iter_mut().take(FULL_STACK_SUSPECTS) {
        s.stacks = suspect_stacks(ix, dt, again(&mut src), &mut threads, s, threshold);
    }
    SuspectsReport { threshold_percent: p, threshold_bytes: threshold, total_bytes: dt.total_bytes, suspects }
}

#[cfg(test)]
mod tests;

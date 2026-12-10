//! Threads in a heap dump (feat-098): overview rows and stack frames with the
//! local variables they hold — Eclipse MAT's Thread Overview / Thread Details.
//!
//! Thread fields live on `java.lang.Thread` up to JDK 18 and partly in
//! `Thread.holder` (`Thread$FieldHolder`) from JDK 19 on; both are read.

use crate::dominator::DominatorTree;
use crate::hprof::{BasicType, RootKind};
use crate::idmap::ObjIdx;
use crate::index::{HeapIndex, ObjKind, StackLocal};
use crate::inspect::{instance_fields, string_value, FieldValue};
use crate::report::{object_row, ObjectRow};
use crate::source::ReadAt;
use crate::symbols::FrameInfo;
use crate::util::FastMap;

/// `java.lang.Thread.State`, decoded from the JVMTI bits of `threadStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThreadState {
    New,
    Runnable,
    Blocked,
    Waiting,
    TimedWaiting,
    Terminated,
}

/// Same order of tests as `jdk.internal.misc.VM.toThreadState`.
pub fn thread_state(status: u32) -> ThreadState {
    const ALIVE: u32 = 0x1;
    const TERMINATED: u32 = 0x2;
    const RUNNABLE: u32 = 0x4;
    const WAITING_INDEFINITELY: u32 = 0x10;
    const WAITING_WITH_TIMEOUT: u32 = 0x20;
    const BLOCKED_ON_MONITOR_ENTER: u32 = 0x400;
    if status & RUNNABLE != 0 {
        ThreadState::Runnable
    } else if status & BLOCKED_ON_MONITOR_ENTER != 0 {
        ThreadState::Blocked
    } else if status & WAITING_INDEFINITELY != 0 {
        ThreadState::Waiting
    } else if status & WAITING_WITH_TIMEOUT != 0 {
        ThreadState::TimedWaiting
    } else if status & TERMINATED != 0 {
        ThreadState::Terminated
    } else if status & ALIVE == 0 {
        ThreadState::New
    } else {
        ThreadState::Runnable
    }
}

/// A class loader (or other referenced object) by index, id and class.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ObjectRef {
    pub index: ObjIdx,
    pub object_id: u64,
    pub class_name: String,
}

/// Fields of a thread object that the views use (any may be missing when
/// the dump cannot be re-read or the JDK lacks the field).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadFields {
    pub name: Option<String>,
    pub status: Option<u32>,
    pub daemon: Option<bool>,
    pub priority: Option<u32>,
    pub context_loader: Option<ObjIdx>,
    /// The thread's `Runnable` (`target` up to JDK 18, `holder.task` from 19).
    pub task: Option<ObjIdx>,
    pub thread_locals: Option<ObjIdx>,
    pub inheritable_thread_locals: Option<ObjIdx>,
}

fn obj(ix: &HeapIndex, f: Option<&FieldValue>) -> Option<ObjIdx> {
    f.filter(|f| f.ty == BasicType::Object && f.value != 0).and_then(|f| ix.ids.index_of(f.value))
}

pub fn thread_fields(ix: &HeapIndex, src: &mut dyn ReadAt, thread: ObjIdx) -> ThreadFields {
    let Ok(fields) = instance_fields(ix, src, thread) else { return ThreadFields::default() };
    let get = |fs: &[FieldValue], name: &str| fs.iter().find(|f| f.name == name).cloned();
    // JDK 19+: group / task / priority / daemon / threadStatus moved to Thread.holder.
    let holder = obj(ix, get(&fields, "holder").as_ref()).and_then(|h| instance_fields(ix, src, h).ok()).unwrap_or_default();
    let pick = |name: &str| get(&fields, name).or_else(|| get(&holder, name));
    ThreadFields {
        name: obj(ix, get(&fields, "name").as_ref()).and_then(|s| string_value(ix, src, s, 256)),
        status: pick("threadStatus").map(|f| f.value as u32),
        daemon: pick("daemon").map(|f| f.value != 0),
        priority: pick("priority").map(|f| f.value as u32),
        context_loader: obj(ix, get(&fields, "contextClassLoader").as_ref()),
        task: obj(ix, pick("target").or_else(|| pick("task")).as_ref()),
        thread_locals: obj(ix, get(&fields, "threadLocals").as_ref()),
        inheritable_thread_locals: obj(ix, get(&fields, "inheritableThreadLocals").as_ref()),
    }
}

/// One line of the thread overview (MAT's Thread Overview columns + ours).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ThreadRow {
    pub index: ObjIdx,
    pub object_id: u64,
    /// HPROF thread serial; `None` for Thread objects without a thread root
    /// (terminated or never started, but still referenced).
    pub serial: Option<u32>,
    pub class_name: String,
    pub name: Option<String>,
    pub state: Option<ThreadState>,
    /// Raw `threadStatus` (JVMTI bits), as MAT's "State value".
    pub state_value: Option<u32>,
    pub daemon: Option<bool>,
    pub priority: Option<u32>,
    pub context_loader: Option<ObjectRef>,
    pub shallow_bytes: u64,
    pub retained_bytes: u64,
    pub frames: u32,
    pub locals: u32,
    /// Largest retained size among the thread's stack locals.
    pub max_local_retained: u64,
}

/// Whether instances of each class are threads (`java.lang.Thread` or a subclass).
pub(crate) struct ThreadClasses<'a> {
    ix: &'a HeapIndex,
    thread_class: Option<u64>,
    memo: FastMap<bool>,
}

impl<'a> ThreadClasses<'a> {
    pub(crate) fn new(ix: &'a HeapIndex) -> Self {
        Self { ix, thread_class: ix.symbols.class_id_by_raw_name("java/lang/Thread"), memo: FastMap::default() }
    }

    pub(crate) fn is_thread(&mut self, object: ObjIdx) -> bool {
        let (Some(tc), Some(class)) = (self.thread_class, self.ix.class_of(object)) else { return false };
        if self.ix.kind(object) != ObjKind::Instance {
            return false;
        }
        let class_id = self.ix.ids.id_of(class);
        if let Some(&b) = self.memo.get(&class_id) {
            return b;
        }
        let mut c = class_id;
        let mut found = false;
        for _ in 0..1024 {
            if c == tc {
                found = true;
                break;
            }
            match self.ix.layouts.get(&c) {
                Some(l) if l.super_id != 0 => c = l.super_id,
                _ => break,
            }
        }
        self.memo.insert(class_id, found);
        found
    }
}

fn trace_len(ix: &HeapIndex, trace_serial: u32) -> u32 {
    ix.symbols.trace(trace_serial).map_or(0, |(_, frames)| frames.len() as u32)
}

fn row(
    ix: &HeapIndex,
    dt: &DominatorTree,
    src: &mut Option<&mut dyn ReadAt>,
    t: ObjIdx,
    serial: Option<u32>,
    frames: u32,
) -> ThreadRow {
    let f = match src {
        Some(s) => thread_fields(ix, &mut **s, t),
        None => ThreadFields::default(),
    };
    let locals = ix.stack_locals(t);
    ThreadRow {
        index: t,
        object_id: ix.ids.id_of(t),
        serial,
        class_name: ix.class_name(t),
        name: f.name,
        state: f.status.map(thread_state),
        state_value: f.status,
        daemon: f.daemon,
        priority: f.priority,
        context_loader: f.context_loader.map(|l| ObjectRef { index: l, object_id: ix.ids.id_of(l), class_name: ix.class_name(l) }),
        shallow_bytes: ix.shallow(t),
        retained_bytes: if dt.included(t) { dt.retained(t) } else { 0 },
        frames,
        locals: locals.len() as u32,
        // A frame's `this` can be the thread itself; it is not one of "its" locals.
        max_local_retained: locals
            .iter()
            .filter(|l| l.object != t && dt.included(l.object))
            .map(|l| dt.retained(l.object))
            .max()
            .unwrap_or(0),
    }
}

/// All threads: live ones (thread roots) and other analyzed `Thread` objects
/// (terminated or never started but still referenced); largest retained first.
pub fn thread_overview(ix: &HeapIndex, dt: &DominatorTree, mut src: Option<&mut dyn ReadAt>) -> Vec<ThreadRow> {
    let mut rows = Vec::new();
    let mut seen = FastMap::default();
    for r in ix.thread_roots() {
        if seen.insert(r.object as u64, ()).is_none() {
            let frames = trace_len(ix, r.trace_serial);
            rows.push(row(ix, dt, &mut src, r.object, Some(r.serial), frames));
        }
    }
    let mut classes = ThreadClasses::new(ix);
    for i in 0..ix.len() {
        // Without a thread root, list only analyzed objects (MAT drops unreachable
        // ones, e.g. JVM-internal threads hidden from the dumper).
        if !seen.contains_key(&(i as u64)) && dt.included(i) && classes.is_thread(i) {
            rows.push(row(ix, dt, &mut src, i, None, 0));
        }
    }
    rows.sort_by(|a, b| b.retained_bytes.cmp(&a.retained_bytes).then(a.object_id.cmp(&b.object_id)));
    rows
}

/// A stack local with its object row.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LocalRow {
    pub kind: RootKind,
    pub object: ObjectRow,
}

/// One stack frame and the locals it holds.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FrameLocals {
    /// 0 = top of the stack.
    pub depth: u32,
    pub frame: Option<FrameInfo>,
    pub locals: Vec<LocalRow>,
    /// Sum of the locals' retained sizes (they may overlap).
    pub retained_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ThreadDetails {
    pub thread: ThreadRow,
    pub frames: Vec<FrameLocals>,
    /// Locals whose frame is unknown (native stack, thread block, frame -1).
    pub other_locals: Vec<LocalRow>,
}

pub fn thread_details(ix: &HeapIndex, dt: &DominatorTree, mut src: Option<&mut dyn ReadAt>, thread: ObjIdx) -> ThreadDetails {
    let root = ix.thread_roots().iter().find(|r| r.object == thread).copied();
    let frame_ids: Vec<u64> = root.and_then(|r| ix.symbols.trace(r.trace_serial)).map(|(_, f)| f.clone()).unwrap_or_default();
    let row = row(ix, dt, &mut src, thread, root.map(|r| r.serial), frame_ids.len() as u32);
    let mut local_row = |l: &StackLocal| LocalRow { kind: l.kind, object: object_row(ix, dt, src.as_mut().map(|s| &mut **s as &mut dyn ReadAt), l.object) };
    let mut frames: Vec<FrameLocals> = frame_ids
        .iter()
        .enumerate()
        .map(|(d, &id)| FrameLocals { depth: d as u32, frame: ix.symbols.frame(id), locals: Vec::new(), retained_bytes: 0 })
        .collect();
    let mut other_locals = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for l in ix.stack_locals(thread) {
        // A frame can list one object in several slots; show it once per frame.
        if !seen.insert((l.frame, l.object)) {
            continue;
        }
        let lr = local_row(l);
        match l.frame.and_then(|f| frames.get_mut(f as usize)) {
            Some(f) => {
                f.retained_bytes += lr.object.retained_bytes;
                f.locals.push(lr);
            }
            None => other_locals.push(lr),
        }
    }
    for f in &mut frames {
        f.locals.sort_by(|a, b| b.object.retained_bytes.cmp(&a.object.retained_bytes));
    }
    ThreadDetails { thread: row, frames, other_locals }
}

#[cfg(test)]
mod tests;

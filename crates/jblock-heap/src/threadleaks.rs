//! Thread-leak analysis of a heap dump (feat-100), beyond Eclipse MAT:
//! thread name templates, the executor each worker thread belongs to,
//! executors the application no longer references (orphaned: nobody can call
//! `shutdown()` any more), ThreadLocal values (incl. stale entries whose key
//! was collected) and findings HT01–HT05.
//! Design: docs/design/heap-thread-leak-analysis.md §4.5.

use crate::dominator::DominatorTree;
use crate::hprof::{BasicType, RootKind};
use crate::idmap::ObjIdx;
use crate::index::HeapIndex;
use crate::inspect::{instance_fields, obj_array_elements, FieldValue};
use crate::report::{object_row, ObjectRow};
use crate::source::ReadAt;
use crate::threads::{thread_fields, ThreadRow, ThreadState};
use crate::util::FastMap;

/// HT01: orphaned executors — one is a warning, this many critical.
pub const ORPHANED_CRITICAL: usize = 10;
/// HT02: one template with at least this many pool numbers…
pub const POOL_PER_CALL_MIN_POOLS: u32 = 20;
/// …each with at most this many threads.
pub const POOL_PER_CALL_MAX_THREADS: u32 = 2;
/// HT03: at least this many threads of one template, this share idle.
pub const IDLE_MIN_THREADS: u32 = 100;
pub const IDLE_MIN_SHARE: f64 = 0.9;
/// HT03 becomes a warning from this many idle threads.
pub const IDLE_WARNING_THREADS: u32 = 500;
/// HT04: stale ThreadLocal values of at least 1% of the heap or 10 MB.
pub const STALE_MIN_SHARE: f64 = 0.01;
pub const STALE_MIN_BYTES: u64 = 10 << 20;
/// HT05: one thread's stack locals retain at least 10% of the heap.
pub const STACK_MIN_SHARE: f64 = 0.10;

/// `pool-12-thread-3` → (`pool-#-thread-#`, first number 12).
pub fn name_template(name: &str) -> (String, Option<u64>) {
    let mut out = String::with_capacity(name.len());
    let mut first = None;
    let mut digits = String::new();
    let flush = |digits: &mut String, out: &mut String, first: &mut Option<u64>| {
        if !digits.is_empty() {
            if first.is_none() {
                *first = Some(digits.parse().unwrap_or(u64::MAX));
            }
            out.push('#');
            digits.clear();
        }
    };
    for c in name.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            flush(&mut digits, &mut out, &mut first);
            out.push(c);
        }
    }
    flush(&mut digits, &mut out, &mut first);
    (out, first)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct StateCount {
    pub state: Option<ThreadState>,
    pub count: u32,
}

/// Threads whose names differ only in their numbers.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TemplateGroup {
    pub template: String,
    pub threads: u32,
    /// WAITING / TIMED_WAITING (parked in the pool's queue, sleeping…).
    pub idle: u32,
    pub states: Vec<StateCount>,
    pub retained_bytes: u64,
    /// Distinct values of the first number (`pool-#-…`: how many pools).
    pub first_numbers: u32,
    /// Most threads sharing one first number (threads per pool).
    pub max_per_first_number: u32,
    /// Distinct executors the threads work for, and how many of them are orphaned.
    pub executors: u32,
    pub orphaned_executors: u32,
    pub samples: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutorKind {
    /// `ThreadPoolExecutor` (and subclasses: scheduled, custom) via `Worker.this$0`.
    ThreadPool,
    /// `ForkJoinPool` via `ForkJoinWorkerThread.pool`.
    ForkJoin,
    /// `java.util.Timer`, identified by its `TaskQueue` (`TimerThread.queue`).
    Timer,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ExecutorRow {
    pub kind: ExecutorKind,
    pub executor: ObjectRow,
    pub workers: u32,
    pub worker_names: Vec<String>,
    /// Nothing but its own worker threads reaches it.
    pub orphaned: bool,
    /// Class of the thread factory (thread pools, fork-join pools).
    pub thread_factory: Option<String>,
    /// Retained by its worker threads together.
    pub workers_retained_bytes: u64,
}

/// ThreadLocal values held by one thread.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ThreadLocalRow {
    pub thread: ObjIdx,
    pub thread_object_id: u64,
    pub name: Option<String>,
    pub entries: u32,
    pub stale_entries: u32,
    pub retained_bytes: u64,
    pub stale_bytes: u64,
}

/// One ThreadLocal (the key object) across threads; `key = None` groups stale entries.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ThreadLocalKeyRow {
    pub key: Option<ObjectRow>,
    pub threads: u32,
    pub entries: u32,
    pub retained_bytes: u64,
    /// Class of the largest value.
    pub value_class: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct ThreadLocalSummary {
    pub entries: u32,
    pub stale_entries: u32,
    pub retained_bytes: u64,
    pub stale_bytes: u64,
    /// Threads with at least one value, largest first.
    pub threads: Vec<ThreadLocalRow>,
    /// Largest first.
    pub keys: Vec<ThreadLocalKeyRow>,
}

/// Evidence-first finding, like the GC findings: `detail` is `key=value;…`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ThreadLeakFinding {
    /// `HT01` … `HT05`.
    pub rule: String,
    /// `critical` | `warning` | `info`
    pub severity: String,
    pub detail: String,
    /// Sample thread names.
    pub threads: Vec<String>,
    /// Objects to open (executors, threads).
    pub objects: Vec<ObjectRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ThreadLeakReport {
    /// Templates with at least two threads, most threads first.
    pub templates: Vec<TemplateGroup>,
    /// Orphaned first, then most workers.
    pub executors: Vec<ExecutorRow>,
    pub thread_locals: ThreadLocalSummary,
    pub findings: Vec<ThreadLeakFinding>,
    /// False when the dump could not be re-read (no fields: no executors or ThreadLocals).
    pub fields_read: bool,
}

fn field_obj(ix: &HeapIndex, fields: &[FieldValue], name: &str) -> Option<ObjIdx> {
    fields.iter().find(|f| f.name == name).filter(|f| f.ty == BasicType::Object && f.value != 0).and_then(|f| ix.ids.index_of(f.value))
}

fn read_obj_field(ix: &HeapIndex, src: &mut dyn ReadAt, obj: ObjIdx, name: &str) -> Option<ObjIdx> {
    field_obj(ix, &instance_fields(ix, src, obj).ok()?, name)
}

/// Whether the object's class is `raw` (HPROF form) or a subclass of it.
fn extends(ix: &HeapIndex, obj: ObjIdx, raw: Option<u64>) -> bool {
    let (Some(target), Some(class)) = (raw, ix.class_of(obj)) else { return false };
    let mut c = ix.ids.id_of(class);
    for _ in 0..1024 {
        if c == target {
            return true;
        }
        match ix.layouts.get(&c) {
            Some(l) if l.super_id != 0 => c = l.super_id,
            _ => return false,
        }
    }
    false
}

/// Objects the application still references: reachable from the GC roots
/// without passing through `blocked` (the worker threads), a Reference's
/// `referent` (JDK 8 pools are on the Finalizer list), a PhantomReference
/// (Cleaner actions, e.g. `Timer$ThreadReaper` holding a dropped Timer's
/// queue) or a monitor-in-use root (a Timer thread waiting on its queue).
/// Bit set over object indices.
fn reachable_without(ix: &HeapIndex, blocked: &FastMap<()>) -> Vec<u64> {
    let phantom = ix.symbols.class_id_by_raw_name("java/lang/ref/PhantomReference");
    let mut phantom_classes: FastMap<bool> = FastMap::default();
    let mut skip = |i: u32| {
        if blocked.contains_key(&(i as u64)) {
            return true;
        }
        let Some(c) = ix.class_of(i) else { return false };
        *phantom_classes.entry(c as u64).or_insert_with(|| extends(ix, i, phantom))
    };
    let n = ix.len() as usize;
    let mut seen = vec![0u64; n.div_ceil(64)];
    let mark = |seen: &mut Vec<u64>, i: u32| {
        let (w, b) = (i as usize / 64, 1u64 << (i % 64));
        let new = seen[w] & b == 0;
        seen[w] |= b;
        new
    };
    let mut queue: Vec<u32> = Vec::new();
    for (r, kind) in ix.dominator_roots() {
        if kind != RootKind::MonitorUsed && !skip(r) && mark(&mut seen, r) {
            queue.push(r);
        }
    }
    while let Some(i) = queue.pop() {
        for &t in ix.strong_outbound(i) {
            if !skip(t) && mark(&mut seen, t) {
                queue.push(t);
            }
        }
    }
    seen
}

fn is_set(bits: &[u64], i: ObjIdx) -> bool {
    bits[i as usize / 64] & (1u64 << (i % 64)) != 0
}

struct Resolved {
    executor: Option<(ExecutorKind, ObjIdx)>,
    thread_locals: [Option<ObjIdx>; 2],
}

struct ClassIds {
    worker: Option<u64>,
    fork_join_thread: Option<u64>,
    timer_thread: Option<u64>,
}

fn resolve(ix: &HeapIndex, src: &mut dyn ReadAt, ids: &ClassIds, t: ObjIdx) -> Resolved {
    let f = thread_fields(ix, src, t);
    let executor = if extends(ix, t, ids.fork_join_thread) {
        read_obj_field(ix, src, t, "pool").map(|p| (ExecutorKind::ForkJoin, p))
    } else if extends(ix, t, ids.timer_thread) {
        read_obj_field(ix, src, t, "queue").map(|q| (ExecutorKind::Timer, q))
    } else {
        f.task
            .filter(|&w| extends(ix, w, ids.worker))
            .and_then(|w| read_obj_field(ix, src, w, "this$0"))
            .map(|p| (ExecutorKind::ThreadPool, p))
    };
    Resolved { executor, thread_locals: [f.thread_locals, f.inheritable_thread_locals] }
}

/// `(key, value)` of each entry of a `ThreadLocalMap` (`key = 0`: stale).
fn map_entries(ix: &HeapIndex, src: &mut dyn ReadAt, map: ObjIdx) -> Vec<(Option<ObjIdx>, Option<ObjIdx>)> {
    let Some(table) = read_obj_field(ix, src, map, "table") else { return Vec::new() };
    let Ok(ids) = obj_array_elements(ix, src, table, 1 << 24) else { return Vec::new() };
    let mut out = Vec::new();
    for id in ids.into_iter().filter(|&id| id != 0) {
        let Some(e) = ix.ids.index_of(id) else { continue };
        let Ok(fields) = instance_fields(ix, src, e) else { continue };
        out.push((field_obj(ix, &fields, "referent"), field_obj(ix, &fields, "value")));
    }
    out
}

fn thread_locals(ix: &HeapIndex, dt: &DominatorTree, src: &mut dyn ReadAt, rows: &[ThreadRow], maps: &[[Option<ObjIdx>; 2]]) -> ThreadLocalSummary {
    let mut s = ThreadLocalSummary::default();
    // key (or u64::MAX for stale) → (threads, entries, bytes, largest value)
    let mut keys: FastMap<(u32, u32, u64, Option<(u64, ObjIdx)>)> = FastMap::default();
    for (row, maps) in rows.iter().zip(maps) {
        let mut tl = ThreadLocalRow {
            thread: row.index,
            thread_object_id: row.object_id,
            name: row.name.clone(),
            entries: 0,
            stale_entries: 0,
            retained_bytes: 0,
            stale_bytes: 0,
        };
        let mut seen_keys: FastMap<()> = FastMap::default();
        for &map in maps.iter().flatten() {
            for (key, value) in map_entries(ix, src, map) {
                let bytes = value.filter(|&v| dt.included(v)).map_or(0, |v| dt.retained(v));
                tl.entries += 1;
                tl.retained_bytes += bytes;
                if key.is_none() {
                    tl.stale_entries += 1;
                    tl.stale_bytes += bytes;
                }
                let k = key.map_or(u64::MAX, |k| k as u64);
                let e = keys.entry(k).or_insert((0, 0, 0, None));
                if seen_keys.insert(k, ()).is_none() {
                    e.0 += 1;
                }
                e.1 += 1;
                e.2 += bytes;
                if let Some(v) = value {
                    if e.3.is_none_or(|(b, _)| bytes > b) {
                        e.3 = Some((bytes, v));
                    }
                }
            }
        }
        if tl.entries > 0 {
            s.entries += tl.entries;
            s.stale_entries += tl.stale_entries;
            s.retained_bytes += tl.retained_bytes;
            s.stale_bytes += tl.stale_bytes;
            s.threads.push(tl);
        }
    }
    s.threads.sort_by(|a, b| b.retained_bytes.cmp(&a.retained_bytes).then(a.thread_object_id.cmp(&b.thread_object_id)));
    let mut key_rows: Vec<ThreadLocalKeyRow> = keys
        .into_iter()
        .map(|(k, (threads, entries, retained_bytes, largest))| ThreadLocalKeyRow {
            key: (k != u64::MAX).then(|| object_row(ix, dt, None, k as ObjIdx)),
            threads,
            entries,
            retained_bytes,
            value_class: largest.map(|(_, v)| ix.class_name(v)),
        })
        .collect();
    key_rows.sort_by(|a, b| b.retained_bytes.cmp(&a.retained_bytes).then(b.entries.cmp(&a.entries)));
    s.keys = key_rows;
    s
}

fn templates(rows: &[ThreadRow], executor_of: &[Option<ObjIdx>], orphaned: &FastMap<()>) -> Vec<TemplateGroup> {
    struct Acc {
        rows: Vec<usize>,
    }
    let mut by: Vec<(String, Acc)> = Vec::new();
    let mut at: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (k, r) in rows.iter().enumerate() {
        let Some(name) = &r.name else { continue };
        let (tpl, _) = name_template(name);
        let slot = *at.entry(tpl.clone()).or_insert_with(|| {
            by.push((tpl, Acc { rows: Vec::new() }));
            by.len() - 1
        });
        by[slot].1.rows.push(k);
    }
    let mut out: Vec<TemplateGroup> = by
        .into_iter()
        .filter(|(_, a)| a.rows.len() >= 2)
        .map(|(template, a)| {
            let mut states: Vec<StateCount> = Vec::new();
            let mut per_first: std::collections::HashMap<Option<u64>, u32> = std::collections::HashMap::new();
            let mut executors: FastMap<()> = FastMap::default();
            let (mut idle, mut retained) = (0u32, 0u64);
            for &k in &a.rows {
                let r = &rows[k];
                match states.iter_mut().find(|s| s.state == r.state) {
                    Some(s) => s.count += 1,
                    None => states.push(StateCount { state: r.state, count: 1 }),
                }
                if matches!(r.state, Some(ThreadState::Waiting | ThreadState::TimedWaiting)) {
                    idle += 1;
                }
                retained += r.retained_bytes;
                *per_first.entry(r.name.as_deref().and_then(|n| name_template(n).1)).or_default() += 1;
                if let Some(e) = executor_of[k] {
                    executors.insert(e as u64, ());
                }
            }
            states.sort_by(|a, b| b.count.cmp(&a.count));
            TemplateGroup {
                threads: a.rows.len() as u32,
                idle,
                states,
                retained_bytes: retained,
                first_numbers: per_first.keys().filter(|k| k.is_some()).count() as u32,
                max_per_first_number: per_first.values().copied().max().unwrap_or(0),
                orphaned_executors: executors.keys().filter(|e| orphaned.contains_key(e)).count() as u32,
                executors: executors.len() as u32,
                samples: a.rows.iter().take(5).filter_map(|&k| rows[k].name.clone()).collect(),
                template,
            }
        })
        .collect();
    out.sort_by(|a, b| b.threads.cmp(&a.threads).then_with(|| a.template.cmp(&b.template)));
    out
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// Inputs of the HT rules (separate so the rules can be tested on synthetic data).
pub struct RuleInput<'a> {
    pub total_bytes: u64,
    pub templates: &'a [TemplateGroup],
    pub executors: &'a [ExecutorRow],
    pub thread_locals: &'a ThreadLocalSummary,
    /// Threads with the retained size of the stack locals they dominate.
    pub stack_bytes: &'a [(ObjectRow, Option<String>, u64)],
}

pub fn findings(input: &RuleInput) -> Vec<ThreadLeakFinding> {
    let total = input.total_bytes.max(1) as f64;
    let mut out = Vec::new();

    // HT01: orphaned executors.
    let orphaned: Vec<&ExecutorRow> = input.executors.iter().filter(|e| e.orphaned).collect();
    if !orphaned.is_empty() {
        let count = |k: ExecutorKind| orphaned.iter().filter(|e| e.kind == k).count();
        let mut factories: Vec<(String, usize)> = Vec::new();
        for f in orphaned.iter().filter_map(|e| e.thread_factory.clone()) {
            match factories.iter_mut().find(|(n, _)| *n == f) {
                Some((_, c)) => *c += 1,
                None => factories.push((f, 1)),
            }
        }
        factories.sort_by(|a, b| b.1.cmp(&a.1));
        let threads: u32 = orphaned.iter().map(|e| e.workers).sum();
        let bytes: u64 = orphaned.iter().map(|e| e.workers_retained_bytes).sum();
        out.push(ThreadLeakFinding {
            rule: "HT01".into(),
            severity: if orphaned.len() >= ORPHANED_CRITICAL { "critical" } else { "warning" }.into(),
            detail: format!(
                "count={};thread_pools={};fork_join={};timers={};threads={threads};bytes={bytes};factories={}",
                orphaned.len(),
                count(ExecutorKind::ThreadPool),
                count(ExecutorKind::ForkJoin),
                count(ExecutorKind::Timer),
                factories.iter().map(|(n, c)| format!("{n}:{c}")).collect::<Vec<_>>().join(",")
            ),
            threads: orphaned.iter().flat_map(|e| e.worker_names.iter().take(1).cloned()).take(8).collect(),
            objects: orphaned.iter().take(10).map(|e| e.executor.clone()).collect(),
        });
    }

    // HT02: a new pool per call (many pool numbers, each with one or two threads).
    // The first number is a pool number only next to a thread number
    // (`pool-#-thread-#`) or when the threads do work for that many executors.
    for t in input.templates {
        let pooled = t.template.matches('#').count() >= 2 || t.executors >= POOL_PER_CALL_MIN_POOLS;
        if pooled && t.first_numbers >= POOL_PER_CALL_MIN_POOLS && t.max_per_first_number <= POOL_PER_CALL_MAX_THREADS {
            out.push(ThreadLeakFinding {
                rule: "HT02".into(),
                severity: "warning".into(),
                detail: format!(
                    "template={};pools={};threads={};idle={};orphaned={};bytes={}",
                    t.template, t.first_numbers, t.threads, t.idle, t.orphaned_executors, t.retained_bytes
                ),
                threads: t.samples.clone(),
                objects: Vec::new(),
            });
        }
    }

    // HT03: many idle threads of one template.
    for t in input.templates {
        if t.threads >= IDLE_MIN_THREADS && t.idle as f64 >= IDLE_MIN_SHARE * t.threads as f64 {
            out.push(ThreadLeakFinding {
                rule: "HT03".into(),
                severity: if t.idle >= IDLE_WARNING_THREADS { "warning" } else { "info" }.into(),
                detail: format!(
                    "template={};threads={};idle={};idle_pct={};pools={};bytes={}",
                    t.template,
                    t.threads,
                    t.idle,
                    round2(100.0 * t.idle as f64 / t.threads as f64),
                    t.first_numbers,
                    t.retained_bytes
                ),
                threads: t.samples.clone(),
                objects: Vec::new(),
            });
        }
    }

    // HT04: stale ThreadLocal entries (key collected, value still held).
    let tl = input.thread_locals;
    if tl.stale_entries > 0 && (tl.stale_bytes as f64 >= STALE_MIN_SHARE * total || tl.stale_bytes >= STALE_MIN_BYTES) {
        let threads: Vec<&ThreadLocalRow> = tl.threads.iter().filter(|t| t.stale_entries > 0).collect();
        out.push(ThreadLeakFinding {
            rule: "HT04".into(),
            severity: "warning".into(),
            detail: format!(
                "entries={};bytes={};share_pct={};threads={}",
                tl.stale_entries,
                tl.stale_bytes,
                round2(100.0 * tl.stale_bytes as f64 / total),
                threads.len()
            ),
            threads: threads.iter().take(8).map(|t| t.name.clone().unwrap_or_else(|| format!("0x{:x}", t.thread_object_id))).collect(),
            objects: Vec::new(),
        });
    }

    // HT05: a thread's stack locals retain a large share of the heap.
    let mut heavy: Vec<&(ObjectRow, Option<String>, u64)> =
        input.stack_bytes.iter().filter(|(_, _, b)| *b as f64 >= STACK_MIN_SHARE * total).collect();
    heavy.sort_by(|a, b| b.2.cmp(&a.2));
    for (thread, name, bytes) in heavy.into_iter().take(5) {
        out.push(ThreadLeakFinding {
            rule: "HT05".into(),
            severity: "warning".into(),
            detail: format!(
                "thread={};bytes={bytes};share_pct={}",
                name.as_deref().unwrap_or("?"),
                round2(100.0 * *bytes as f64 / total)
            ),
            threads: name.iter().cloned().collect(),
            objects: vec![thread.clone()],
        });
    }
    let rank = |s: &str| match s {
        "critical" => 0,
        "warning" => 1,
        _ => 2,
    };
    out.sort_by(|a, b| rank(&a.severity).cmp(&rank(&b.severity)).then_with(|| a.rule.cmp(&b.rule)));
    out
}

fn again<'s>(src: &'s mut Option<&mut dyn ReadAt>) -> Option<&'s mut dyn ReadAt> {
    match src {
        Some(s) => Some(&mut **s),
        None => None,
    }
}

/// Thread-leak report for the thread rows of [`crate::threads::thread_overview`].
pub fn thread_leaks(ix: &HeapIndex, dt: &DominatorTree, mut src: Option<&mut dyn ReadAt>, rows: &[ThreadRow]) -> ThreadLeakReport {
    let fields_read = src.is_some();
    let ids = ClassIds {
        worker: ix.symbols.class_id_by_raw_name("java/util/concurrent/ThreadPoolExecutor$Worker"),
        fork_join_thread: ix.symbols.class_id_by_raw_name("java/util/concurrent/ForkJoinWorkerThread"),
        timer_thread: ix.symbols.class_id_by_raw_name("java/util/TimerThread"),
    };
    let resolved: Vec<Resolved> = rows
        .iter()
        .map(|r| match again(&mut src) {
            Some(s) => resolve(ix, s, &ids, r.index),
            None => Resolved { executor: None, thread_locals: [None, None] },
        })
        .collect();

    // Executors and their workers.
    let mut by_exec: Vec<(ExecutorKind, ObjIdx, Vec<usize>)> = Vec::new();
    let mut slot: FastMap<usize> = FastMap::default();
    let mut workers: FastMap<()> = FastMap::default();
    for (k, r) in resolved.iter().enumerate() {
        if let Some((kind, e)) = r.executor {
            workers.insert(rows[k].index as u64, ());
            let s = *slot.entry(e as u64).or_insert_with(|| {
                by_exec.push((kind, e, Vec::new()));
                by_exec.len() - 1
            });
            by_exec[s].2.push(k);
        }
    }
    // One BFS from the GC roots that does not enter worker threads: executors
    // it misses are reachable only through their own workers.
    let reached = if by_exec.is_empty() { Vec::new() } else { reachable_without(ix, &workers) };
    let mut orphaned: FastMap<()> = FastMap::default();
    let mut executors: Vec<ExecutorRow> = Vec::new();
    for (kind, e, ks) in &by_exec {
        let is_orphaned = !is_set(&reached, *e);
        if is_orphaned {
            orphaned.insert(*e as u64, ());
        }
        let factory_field = match kind {
            ExecutorKind::ThreadPool => Some("threadFactory"),
            ExecutorKind::ForkJoin => Some("factory"),
            ExecutorKind::Timer => None,
        };
        let thread_factory = factory_field
            .and_then(|f| again(&mut src).and_then(|s| read_obj_field(ix, s, *e, f)))
            .map(|f| ix.class_name(f));
        executors.push(ExecutorRow {
            kind: *kind,
            executor: object_row(ix, dt, None, *e),
            workers: ks.len() as u32,
            worker_names: ks.iter().take(5).filter_map(|&k| rows[k].name.clone()).collect(),
            orphaned: is_orphaned,
            thread_factory,
            workers_retained_bytes: ks.iter().map(|&k| rows[k].retained_bytes).sum(),
        });
    }
    executors.sort_by(|a, b| b.orphaned.cmp(&a.orphaned).then(b.workers.cmp(&a.workers)).then(a.executor.object_id.cmp(&b.executor.object_id)));

    let executor_of: Vec<Option<ObjIdx>> = resolved.iter().map(|r| r.executor.map(|(_, e)| e)).collect();
    let templates = templates(rows, &executor_of, &orphaned);
    let maps: Vec<[Option<ObjIdx>; 2]> = resolved.iter().map(|r| r.thread_locals).collect();
    let thread_locals = match again(&mut src) {
        Some(s) => thread_locals(ix, dt, s, rows, &maps),
        None => ThreadLocalSummary::default(),
    };
    let stack_bytes: Vec<(ObjectRow, Option<String>, u64)> = rows
        .iter()
        .map(|r| {
            let mut seen: FastMap<()> = FastMap::default();
            let bytes = ix
                .stack_locals(r.index)
                .iter()
                // Only what the stack alone keeps alive: locals the thread dominates
                // (not, say, other Thread objects, which are GC roots themselves).
                .filter(|l| dt.idom(l.object) == Some(r.index) && seen.insert(l.object as u64, ()).is_none())
                .map(|l| dt.retained(l.object))
                .sum();
            (object_row(ix, dt, None, r.index), r.name.clone(), bytes)
        })
        .collect();
    let findings = findings(&RuleInput { total_bytes: dt.total_bytes, templates: &templates, executors: &executors, thread_locals: &thread_locals, stack_bytes: &stack_bytes });
    ThreadLeakReport { templates, executors, thread_locals, findings, fields_read }
}

#[cfg(test)]
mod tests;

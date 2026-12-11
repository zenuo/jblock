/**
 * Shapes returned by the heap wasm (`crates/jblock-heap`, feat-090). Keep in
 * sync with `summary.rs` / `gz.rs` (serde: enums in kebab-case).
 */

export type HprofVersion = "v101" | "v102" | "v103";

export type RootKind =
  | "unknown"
  | "jni-global"
  | "jni-local"
  | "java-frame"
  | "native-stack"
  | "sticky-class"
  | "thread-block"
  | "monitor-used"
  | "thread-object"
  | "interned-string"
  | "finalizing"
  | "debugger"
  | "reference-cleanup"
  | "vm-internal"
  | "jni-monitor"
  | "unreachable";

export type RowKind = "instance" | "object-array" | "primitive-array" | "class";

export interface SizeModel {
  compressed_oops: boolean;
  inferred: boolean;
  object_header: number;
  array_header: number;
  reference: number;
  alignment: number;
}

export interface HistogramRow {
  class_name: string;
  class_id: number;
  kind: RowKind;
  count: number;
  shallow_bytes: number;
}

export interface ArrayInfo {
  object_id: number;
  class_name: string;
  length: number;
  shallow_bytes: number;
}

export interface FrameInfo {
  class_name: string;
  method: string;
  signature: string;
  source_file: string | null;
  /** > 0 line; 0 none; -1 unknown; -2 compiled; -3 native. */
  line: number;
}

export interface HeapThread {
  serial: number;
  object_id: number;
  frames: FrameInfo[];
  local_roots: number;
}

export interface HeapTotals {
  objects: number;
  instances: number;
  object_arrays: number;
  primitive_arrays: number;
  classes: number;
  shallow_bytes: number;
  gc_roots: number;
}

export interface Truncation {
  offset: number;
  context: string;
}

export interface GzInfo {
  compressed_bytes: number;
  members: number;
  hotspot_block_size: number | null;
}

/** Reference counts from the summary pass (feat-093). */
export interface ReferenceStats {
  estimated: number;
  bound: number;
}

/** Memory needed by the dominator analysis (`estimate.rs`). */
export interface MemoryEstimate {
  objects: number;
  references: number;
  index_bytes: number;
  index_peak_bytes: number;
  dominator_peak_bytes: number;
  resident_bytes: number;
  peak_bytes: number;
}

/** `HeapSession.summary()`: everything except histogram rows. */
export interface HeapSummary {
  version: HprofVersion;
  id_size: number;
  timestamp_ms: number;
  /** Uncompressed dump bytes. */
  file_bytes: number;
  complete: boolean;
  truncated: Truncation | null;
  error: string | null;
  unknown_records: number;
  size_model: SizeModel;
  totals: HeapTotals;
  largest_arrays: ArrayInfo[];
  roots: { kind: RootKind; count: number }[];
  threads: HeapThread[];
  histogram_rows: number;
  compressed: GzInfo | null;
  references: ReferenceStats;
  estimate: MemoryEstimate;
  /** Memory budget of the loaded heap wasm (wasm32 3 GiB, wasm64 12 GiB). */
  budget: number;
  wasm64: boolean;
}

export type ObjKind = "instance" | "object-array" | "primitive-array" | "class";

/** `HeapSession.analyze()` (feat-094). */
export interface HeapAnalysis {
  keep_unreachable: boolean;
  objects: number;
  references: number;
  reachable_objects: number;
  unreachable_objects: number;
  unreachable_bytes: number;
  total_bytes: number;
  top_level: number;
  memory_bytes: number;
  /** Thread serial → Thread.name. */
  thread_names: Record<string, string>;
  random_access: boolean;
}

export interface ObjectRow {
  index: number;
  object_id: number;
  class_name: string;
  /** Class name for class objects, value for strings. */
  label: string | null;
  kind: ObjKind;
  shallow_bytes: number;
  retained_bytes: number;
  children: number;
}

export interface ObjectPage {
  total: number;
  rows: ObjectRow[];
}

export interface RetainedRow {
  class_name: string;
  kind: RowKind;
  count: number;
  shallow_bytes: number;
  retained_bytes: number;
}

export type RetainedSort = "retained" | "shallow" | "count" | "name";

export interface RetainedQuery {
  offset: number;
  limit: number;
  sort: RetainedSort;
  descending: boolean;
  filter: string;
}

export interface RetainedPage {
  total: number;
  rows: RetainedRow[];
}

export interface PathStep {
  object: ObjectRow;
  via: string | null;
  root_kinds: RootKind[];
}

export type HistogramSort = "shallow" | "count" | "name";

export interface HistogramQuery {
  offset: number;
  limit: number;
  sort: HistogramSort;
  descending: boolean;
  filter: string;
}

export interface HistogramPage {
  total: number;
  count: number;
  shallow_bytes: number;
  rows: HistogramRow[];
}

/** feat-098: thread overview and stack frames with locals. */
export type ThreadState = "new" | "runnable" | "blocked" | "waiting" | "timed-waiting" | "terminated";

export interface ObjectRef {
  index: number;
  object_id: number;
  class_name: string;
}

export interface ThreadRow {
  index: number;
  object_id: number;
  /** null: Thread object without a thread root (terminated / not started). */
  serial: number | null;
  class_name: string;
  name: string | null;
  state: ThreadState | null;
  state_value: number | null;
  daemon: boolean | null;
  priority: number | null;
  context_loader: ObjectRef | null;
  shallow_bytes: number;
  retained_bytes: number;
  frames: number;
  locals: number;
  max_local_retained: number;
}

export interface LocalRow {
  kind: RootKind;
  object: ObjectRow;
}

export interface FrameLocals {
  depth: number;
  frame: FrameInfo | null;
  locals: LocalRow[];
  retained_bytes: number;
}

export interface ThreadDetails {
  thread: ThreadRow;
  frames: FrameLocals[];
  other_locals: LocalRow[];
}

/** Leak Suspects (feat-099); mirrors `jblock_heap::suspects`. */
export type SuspectKind = "object" | "class" | "thread";

export interface SuspectConsumer {
  class_name: string;
  objects: number;
  shallow_bytes: number;
}

export interface ThreadSuspect {
  thread: ThreadRow;
  frames: FrameLocals[];
}

/** Suspects with complete thread stacks (`FULL_STACK_SUSPECTS` in suspects.rs). */
export const FULL_STACK_SUSPECTS = 4;

/** Why a thread's complete stack is shown with a suspect. */
export type StackReason = "suspect" | "path" | "local";

/** A thread's complete stack under one of the largest suspects. */
export interface SuspectStack {
  reason: StackReason;
  thread: ThreadRow;
  /** Every frame, top first; locals: the suspect's and those ≥ 1% of the heap. */
  frames: FrameLocals[];
  /** Depths of the frames holding the suspect. */
  marked: number[];
  /** The locals (object indices) holding the suspect. */
  held: number[];
  other_locals: LocalRow[];
}

export interface LeakSuspect {
  kind: SuspectKind;
  subject: ObjectRow;
  /** `class X` for class objects. */
  class_name: string;
  loader: ObjectRef | null;
  count: number;
  retained_bytes: number;
  /** Object suspects: dominator chain to the accumulation point; groups: shared path from a GC root. */
  chain: ObjectRow[];
  accumulation: ObjectRow | null;
  path: PathStep[];
  consumers: SuspectConsumer[];
  members: ObjectRow[];
  thread: ThreadSuspect | null;
  /** Complete stacks of the threads involved (largest four suspects only). */
  stacks: SuspectStack[];
}

export interface SuspectsReport {
  threshold_percent: number;
  threshold_bytes: number;
  total_bytes: number;
  suspects: LeakSuspect[];
}

/** Thread-leak analysis (feat-100); mirrors `jblock_heap::threadleaks`. */
export interface TemplateStateCount {
  state: ThreadState | null;
  count: number;
}

export interface TemplateGroup {
  template: string;
  threads: number;
  idle: number;
  states: TemplateStateCount[];
  retained_bytes: number;
  first_numbers: number;
  max_per_first_number: number;
  executors: number;
  orphaned_executors: number;
  samples: string[];
}

export type ExecutorKind = "thread-pool" | "fork-join" | "timer";

export interface ExecutorRow {
  kind: ExecutorKind;
  executor: ObjectRow;
  workers: number;
  worker_names: string[];
  orphaned: boolean;
  thread_factory: string | null;
  workers_retained_bytes: number;
}

export interface ThreadLocalRow {
  thread: number;
  thread_object_id: number;
  name: string | null;
  entries: number;
  stale_entries: number;
  retained_bytes: number;
  stale_bytes: number;
}

export interface ThreadLocalKeyRow {
  /** `null`: stale entries (key collected). */
  key: ObjectRow | null;
  threads: number;
  entries: number;
  retained_bytes: number;
  value_class: string | null;
}

export interface ThreadLocalSummary {
  entries: number;
  stale_entries: number;
  retained_bytes: number;
  stale_bytes: number;
  threads: ThreadLocalRow[];
  keys: ThreadLocalKeyRow[];
}

/** HT01–HT05; `detail` is `key=value;…` like the GC findings. */
export interface ThreadLeakFinding {
  rule: string;
  severity: "critical" | "warning" | "info";
  detail: string;
  threads: string[];
  objects: ObjectRow[];
}

export interface ThreadLeakReport {
  templates: TemplateGroup[];
  executors: ExecutorRow[];
  thread_locals: ThreadLocalSummary;
  findings: ThreadLeakFinding[];
  fields_read: boolean;
}

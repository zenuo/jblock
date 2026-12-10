// Mirror of the Rust `Analysis` struct serialized from the WASM module.
// Keep this in sync with `src/parser.rs`.

export type DumpFormat =
  | "jstack"
  | "thread-mx-bean"
  | "thread-dump-json"
  | "unknown";

export type ThreadKind = "platform" | "virtual" | "carrier";

export interface ThreadInfo {
  name: string;
  id: string | null;
  state: string;
  waiting_on: string | null;
  held_locks: string[];
  stack_depth: number;
  /** Full stack frames without the leading `at ` (feat-046). */
  stack: string[];
  /** Platform / virtual / carrier (feat-049). */
  kind: ThreadKind;
  /** When kind is virtual, optional carrier thread id. */
  carrier_id: string | null;
  /** When kind is carrier, optional mounted virtual thread id. */
  mounted_id: string | null;
}

export interface StateCount {
  state: string;
  count: number;
}

export interface BlockedEdge {
  blocked_thread: string;
  lock: string;
  owner_thread: string | null;
}

export interface Deadlock {
  threads: string[];
  edges: BlockedEdge[];
}

export type PatternKind =
  | "thread-pool-exhaustion"
  | "sync-io-hotspot"
  | "dangerous-hot-lock-owner"
  | "connection-pool-borrow"
  | "future-latch-wait-tree"
  | "logging-appender-contention"
  | "busy-wait-spin-hotspot"
  | "condition-park-starvation"
  | "lock-order-inconsistency"
  | "finalizer-pressure"
  | "sleep-as-scheduler"
  | "framework-pool-saturation"
  | "dns-resolution-stall"
  | "thread-leak"
  | "livelock";

/** Threads whose names differ only in their numbers (feat-100). */
export interface TemplateCount {
  template: string;
  threads: number;
  /** Distinct values of the first number (pools). */
  pools: number;
  /** Series: threads added since the first dump; `null` for a single dump. */
  added: number | null;
}

export interface PatternHit {
  kind: PatternKind;
  severity: string;
  thread_names: string[];
  detail: string;
  /** Thread-leak hits only. */
  templates?: TemplateCount[];
}

export interface Analysis {
  format: DumpFormat;
  total_threads: number;
  state_counts: StateCount[];
  threads: ThreadInfo[];
  blocked_edges: BlockedEdge[];
  deadlocks: Deadlock[];
  patterns: PatternHit[];
}

/** Ordered multi-dump analysis with cross-dump patterns (feat-041). */
export interface MultiDumpAnalysis {
  dumps: Analysis[];
  cross_patterns: PatternHit[];
}

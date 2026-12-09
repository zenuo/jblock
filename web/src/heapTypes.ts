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

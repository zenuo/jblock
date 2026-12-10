/** Message protocol between the main thread and `heap.worker.ts` (feat-090). */

import type { HeapEngine } from "./heapEngine";
import type { HistogramQuery, RetainedQuery } from "./heapTypes";

export type HeapWorkerRequest =
  | { id: number; type: "open"; file: File; engine: HeapEngine }
  | { id: number; type: "histogram"; query: HistogramQuery }
  | { id: number; type: "analyze"; keepUnreachable: boolean }
  | { id: number; type: "dominators"; parent: number | null; offset: number; limit: number }
  | { id: number; type: "retained"; query: RetainedQuery }
  | { id: number; type: "path"; index: number }
  | { id: number; type: "threads" }
  | { id: number; type: "threadDetails"; index: number }
  | { id: number; type: "suspects"; thresholdPercent: number }
  | { id: number; type: "threadLeaks" };

/** Long-running phases reported while a request runs. */
export type HeapPhase = "summary" | "index" | "link" | "dominators";

export type HeapWorkerResponse =
  | { id: number; type: "ok"; result?: unknown }
  | { id: number; type: "error"; error: string }
  /** Bytes of the (possibly compressed) file read so far. */
  | { id: number; type: "progress"; done: number; total: number }
  | { id: number; type: "phase"; phase: HeapPhase };

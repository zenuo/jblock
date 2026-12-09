/** Message protocol between the main thread and `heap.worker.ts` (feat-090). */

import type { HistogramQuery } from "./heapTypes";

export type HeapWorkerRequest =
  | { id: number; type: "open"; file: File }
  | { id: number; type: "histogram"; query: HistogramQuery };

export type HeapWorkerResponse =
  | { id: number; type: "ok"; result?: unknown }
  | { id: number; type: "error"; error: string }
  /** Bytes of the (possibly compressed) file read so far. */
  | { id: number; type: "progress"; done: number; total: number };

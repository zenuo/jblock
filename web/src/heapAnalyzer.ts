/**
 * Main-thread facade for the heap worker (feat-090).
 *
 * The worker is created on first use, so neither it nor the heap wasm is
 * loaded for thread dumps and GC logs. `cancelHeap()` terminates it; a worker
 * that dies on its own (Firefox kills workers near the 16 GiB wasm limit
 * instead of failing the allocation, S1) is reported as `HeapWorkerCrashed`.
 */

import type { HeapPhase, HeapWorkerRequest, HeapWorkerResponse } from "./heapProtocol";
import type {
  HeapAnalysis,
  HeapSummary,
  HistogramPage,
  HistogramQuery,
  ObjectPage,
  PathStep,
  RetainedPage,
  RetainedQuery,
} from "./heapTypes";

export type { HeapPhase } from "./heapProtocol";

/** Progress callback: bytes done of total within the current phase. */
export type HeapProgress = (done: number, total: number, phase: HeapPhase) => void;

type Pending = {
  resolve: (value: unknown) => void;
  reject: (reason?: unknown) => void;
  onProgress?: HeapProgress;
  phase: HeapPhase;
};

type DistributiveOmit<T, K extends PropertyKey> = T extends unknown ? Omit<T, K> : never;

/** Raised when the user cancels; callers ignore it. */
export class HeapCancelled extends Error {
  constructor() {
    super("cancelled");
    this.name = "HeapCancelled";
  }
}

/** The worker died without an answer (most often: out of memory). */
export class HeapWorkerCrashed extends Error {
  constructor(detail: string) {
    super(detail);
    this.name = "HeapWorkerCrashed";
  }
}

let worker: Worker | null = null;
let nextId = 1;
const pending = new Map<number, Pending>();

function rejectAll(err: Error): void {
  for (const [, p] of pending) p.reject(err);
  pending.clear();
}

function getWorker(): Worker {
  if (worker) return worker;
  const w = new Worker(new URL("./heap.worker.ts", import.meta.url), { type: "module" });
  w.onmessage = (event: MessageEvent<HeapWorkerResponse>) => {
    const msg = event.data;
    const entry = pending.get(msg.id);
    if (!entry) return;
    if (msg.type === "progress") {
      entry.onProgress?.(msg.done, msg.total, entry.phase);
      return;
    }
    if (msg.type === "phase") {
      entry.phase = msg.phase;
      entry.onProgress?.(0, 1, msg.phase);
      return;
    }
    pending.delete(msg.id);
    if (msg.type === "ok") entry.resolve(msg.result);
    else entry.reject(new Error(msg.error));
  };
  w.onerror = (event) => {
    event.preventDefault();
    rejectAll(new HeapWorkerCrashed(event.message || ""));
    w.terminate();
    if (worker === w) worker = null;
  };
  worker = w;
  return w;
}

function call(
  request: DistributiveOmit<HeapWorkerRequest, "id">,
  onProgress?: HeapProgress,
  phase: HeapPhase = "summary",
): Promise<unknown> {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject, onProgress, phase });
    try {
      getWorker().postMessage({ ...request, id } as HeapWorkerRequest);
    } catch (e) {
      pending.delete(id);
      reject(e);
    }
  });
}

/** Stream and summarize one heap dump (plain or gzip). */
export async function openHeapDump(file: File, onProgress: HeapProgress): Promise<HeapSummary> {
  return (await call({ type: "open", file }, onProgress)) as HeapSummary;
}

export async function heapHistogram(query: HistogramQuery): Promise<HistogramPage> {
  return (await call({ type: "histogram", query })) as HistogramPage;
}

/** Object index (two more passes) + dominator tree (feat-094). */
export async function analyzeHeap(keepUnreachable: boolean, onProgress: HeapProgress): Promise<HeapAnalysis> {
  return (await call({ type: "analyze", keepUnreachable }, onProgress, "index")) as HeapAnalysis;
}

/** Children of `parent` in the dominator tree (`null` = top level). */
export async function heapDominators(parent: number | null, offset: number, limit: number): Promise<ObjectPage> {
  return (await call({ type: "dominators", parent, offset, limit })) as ObjectPage;
}

export async function heapRetained(query: RetainedQuery): Promise<RetainedPage> {
  return (await call({ type: "retained", query })) as RetainedPage;
}

/** Shortest path from a GC root to an object; `null` if no root reaches it. */
export async function heapPath(index: number): Promise<PathStep[] | null> {
  return (await call({ type: "path", index })) as PathStep[] | null;
}

/** Stop any running analysis and free the worker's memory. */
export function cancelHeap(): void {
  if (!worker) return;
  worker.terminate();
  worker = null;
  rejectAll(new HeapCancelled());
}

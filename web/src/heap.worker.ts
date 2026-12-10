/**
 * Dedicated worker owning the heap analyzer wasm (feat-090).
 *
 * Separate from `analyze.worker.ts` so the thread-dump / GC wasm stays small
 * and the heap module is only downloaded when a heap dump is opened. The dump
 * is never loaded whole: Rust pulls 16 MiB slices synchronously through
 * `FileReaderSync` (design doc D01 / U1). Cancelling terminates this worker,
 * which also frees all wasm memory (it never shrinks otherwise).
 */

import type { HeapSession } from "./wasm-heap/jblock_heap";
import type { HeapEngine } from "./heapEngine";
import type { HeapPhase, HeapWorkerRequest, HeapWorkerResponse } from "./heapProtocol";

/** The two builds export the same API (feat-095); the 64-bit one is optional at build time. */
type HeapModule = typeof import("./wasm-heap/jblock_heap");
const WASM64 = import.meta.glob<HeapModule>("./wasm-heap64/jblock_heap.js");

// eslint-disable-next-line @typescript-eslint/no-explicit-any
const workerScope = self as any;

// Worker-only API; the app tsconfig uses the DOM lib, which does not declare it.
declare const FileReaderSync: { new (): { readAsArrayBuffer(blob: Blob): ArrayBuffer } };

/** One engine per worker: the main thread starts a new worker to switch. */
let engine: Promise<HeapModule> | null = null;
let session: HeapSession | null = null;

function load(kind: HeapEngine): Promise<HeapModule> {
  engine ??= (async () => {
    const loader = kind === "wasm64" ? WASM64["./wasm-heap64/jblock_heap.js"] : undefined;
    if (kind === "wasm64" && !loader) throw new Error("the 64-bit heap analyzer is not part of this build");
    const mod = loader ? await loader() : await import("./wasm-heap/jblock_heap");
    await mod.default();
    return mod;
  })();
  return engine;
}

/** Progress messages at most this often (design budget: ≤ 250 ms apart). */
const PROGRESS_MS = 100;

function reply(msg: HeapWorkerResponse): void {
  workerScope.postMessage(msg);
}

/** Request id that progress / phase messages belong to (the source outlives `open`). */
let currentId = 0;

/** The `HeapSource` contract of `crates/jblock-heap/src/wasm.rs`. */
function sourceFor(file: File) {
  const reader = new FileReaderSync();
  let last = 0;
  return {
    size: file.size,
    readInto(offset: number, dest: Uint8Array): void {
      const buf = reader.readAsArrayBuffer(file.slice(offset, offset + dest.length));
      if (buf.byteLength !== dest.length) {
        throw new Error(`short read at ${offset}: ${buf.byteLength} of ${dest.length} bytes`);
      }
      dest.set(new Uint8Array(buf));
    },
    progress(done: number, total: number): void {
      const now = performance.now();
      if (now - last < PROGRESS_MS && done < total) return;
      last = now;
      reply({ id: currentId, type: "progress", done, total });
    },
    phase(name: HeapPhase): void {
      last = 0;
      reply({ id: currentId, type: "phase", phase: name });
    },
  };
}

function requireSession(): HeapSession {
  if (!session) throw new Error("no heap dump loaded");
  return session;
}

workerScope.onmessage = (event: MessageEvent<HeapWorkerRequest>) => {
  const msg = event.data;
  void (async () => {
    try {
      const mod = await load(msg.type === "open" ? msg.engine : "wasm32");
      currentId = msg.id;
      switch (msg.type) {
        case "open": {
          session?.free();
          session = null;
          session = mod.HeapSession.open(sourceFor(msg.file));
          reply({ id: msg.id, type: "ok", result: session.summary() });
          break;
        }
        case "histogram": {
          reply({ id: msg.id, type: "ok", result: requireSession().histogram(msg.query) });
          break;
        }
        case "analyze": {
          reply({ id: msg.id, type: "ok", result: requireSession().analyze(msg.keepUnreachable) });
          break;
        }
        case "dominators": {
          const result = requireSession().dominators(msg.parent ?? undefined, msg.offset, msg.limit);
          reply({ id: msg.id, type: "ok", result });
          break;
        }
        case "retained": {
          reply({ id: msg.id, type: "ok", result: requireSession().retained(msg.query) });
          break;
        }
        case "path": {
          reply({ id: msg.id, type: "ok", result: requireSession().path(msg.index) });
          break;
        }
        case "threads": {
          reply({ id: msg.id, type: "ok", result: requireSession().threads() });
          break;
        }
        case "threadDetails": {
          reply({ id: msg.id, type: "ok", result: requireSession().threadDetails(msg.index) });
          break;
        }
        case "threadLeaks": {
          reply({ id: msg.id, type: "ok", result: requireSession().threadLeaks() });
          break;
        }
        case "suspects": {
          reply({ id: msg.id, type: "ok", result: requireSession().suspects(msg.thresholdPercent) });
          break;
        }
        default: {
          const _exhaustive: never = msg;
          throw new Error(`unknown heap worker request: ${JSON.stringify(_exhaustive)}`);
        }
      }
    } catch (e) {
      reply({ id: msg.id, type: "error", error: e instanceof Error ? e.message : String(e) });
    }
  })();
};

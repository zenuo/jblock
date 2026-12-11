/**
 * Which heap analyzer build to run (feat-095, design doc D14).
 *
 * The 64-bit build (Memory64, `scripts/build-heap-wasm64.sh`) can use up to
 * 12 GiB instead of 3 GiB but is optional at build time and needs browser
 * support (Chrome / Edge 133+, Firefox 134+; Safari 27.3+). The engine has to
 * be picked before the summary pass, because the session lives in one
 * module's memory; the file size stands in for the estimate until then.
 * Pure functions: Node-testable (scripts/test-heap-engine.mjs).
 */

export type HeapEngine = "wasm32" | "wasm64";

/** Smallest module with a 64-bit memory: header + memory section (flags 0x04 = i64 limits, min 1). */
const MEMORY64_PROBE = new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x05, 0x03, 0x01, 0x04, 0x01]);

export function supportsMemory64(): boolean {
  try {
    return typeof WebAssembly === "object" && WebAssembly.validate(MEMORY64_PROBE);
  } catch {
    return false;
  }
}

/**
 * Uncompressed dump bytes above which the 32-bit build is unlikely to fit:
 * the 2.6 GB / 49 M-object corpus peaks at ~2.9 GiB of the 3 GiB budget.
 */
export const WASM32_DUMP_LIMIT = 2 * 1024 ** 3;

/** gzip'd HPROF shrinks ~4–5× (fixtures: 4.7–5.7×); assume 4 to err towards 64-bit. */
const GZIP_RATIO = 4;

export function chooseHeapEngine(opts: {
  fileSize: number;
  gzip: boolean;
  memory64: boolean;
  available64: boolean;
  force?: HeapEngine | null;
}): HeapEngine {
  const can64 = opts.memory64 && opts.available64;
  if (opts.force) return opts.force === "wasm64" && can64 ? "wasm64" : "wasm32";
  const dumpBytes = opts.gzip ? opts.fileSize * GZIP_RATIO : opts.fileSize;
  return can64 && dumpBytes > WASM32_DUMP_LIMIT ? "wasm64" : "wasm32";
}

/**
 * After a wasm32 summary: whether switching to wasm64 would let the
 * dominator analysis run (`peak` / budgets in bytes).
 */
export function suggestWasm64(opts: { engine: HeapEngine; peak: number; budget: number; budget64: number; can64: boolean }): boolean {
  return opts.engine === "wasm32" && opts.can64 && opts.peak > opts.budget && opts.peak <= opts.budget64;
}

/** wasm64 budget (`WASM64_BUDGET` in estimate.rs): Firefox kills workers near 15 GiB (S1). */
export const WASM64_BUDGET = 12 * 1024 ** 3;

/**
 * Chromium (Chrome / Edge / Opera) grows a Memory64 instance to 16,128 MiB
 * (S1); 15 GiB of estimated peak leaves ~0.75 GiB for the summary, scanner
 * buffers and the module itself.
 */
export const WASM64_BUDGET_CHROMIUM = 15 * 1024 ** 3;

/** The wasm64 analysis budget for this browser (`navigator.userAgent`). */
export function wasm64Budget(userAgent: string): number {
  if (/Firefox\//.test(userAgent)) return WASM64_BUDGET;
  return /(Chrome|Chromium|Edg)\//.test(userAgent) ? WASM64_BUDGET_CHROMIUM : WASM64_BUDGET;
}

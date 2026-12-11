#!/usr/bin/env node
// Unit tests for web/src/heapEngine.ts (feat-095): engine choice and Memory64 probe.
import assert from "node:assert/strict";
import { chooseHeapEngine, suggestWasm64, supportsMemory64, WASM32_DUMP_LIMIT, WASM64_BUDGET } from "../web/src/heapEngine.ts";

const GiB = 1024 ** 3;
// Node 26 (V8) supports Memory64.
assert.equal(supportsMemory64(), true);
const base = { memory64: true, available64: true, gzip: false };
assert.equal(chooseHeapEngine({ ...base, fileSize: 700e6 }), "wasm32");
assert.equal(chooseHeapEngine({ ...base, fileSize: WASM32_DUMP_LIMIT + 1 }), "wasm64");
assert.equal(chooseHeapEngine({ ...base, fileSize: 600e6, gzip: true }), "wasm64", "gzip counts ~4x");
assert.equal(chooseHeapEngine({ ...base, fileSize: 5 * GiB, memory64: false }), "wasm32", "no Memory64 (Safari stable)");
assert.equal(chooseHeapEngine({ ...base, fileSize: 5 * GiB, available64: false }), "wasm32", "site built without wasm64");
assert.equal(chooseHeapEngine({ ...base, fileSize: 10, force: "wasm64" }), "wasm64");
assert.equal(chooseHeapEngine({ ...base, fileSize: 10 * GiB, force: "wasm32" }), "wasm32");
assert.equal(chooseHeapEngine({ ...base, fileSize: 10, force: "wasm64", memory64: false }), "wasm32", "forced but unsupported");
const s = { engine: "wasm32", budget: 3 * GiB, budget64: WASM64_BUDGET, can64: true };
assert.equal(suggestWasm64({ ...s, peak: 2 * GiB }), false, "fits wasm32");
assert.equal(suggestWasm64({ ...s, peak: 5 * GiB }), true);
assert.equal(suggestWasm64({ ...s, peak: 20 * GiB }), false, "too big for wasm64 too");
assert.equal(suggestWasm64({ ...s, peak: 5 * GiB, can64: false }), false);
assert.equal(suggestWasm64({ ...s, peak: 5 * GiB, engine: "wasm64" }), false);
console.log("heap-engine: all assertions passed");

// feat-102 follow-up: the wasm64 budget follows the browser (S1: Chrome 16,128 MiB, Firefox killed at 15 GiB).
import { wasm64Budget, WASM64_BUDGET_CHROMIUM } from "../web/src/heapEngine.ts";
const chrome = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/157.0.0.0 Safari/537.36";
const edge = `${chrome} Edg/157.0.0.0`;
const firefox = "Mozilla/5.0 (X11; Linux x86_64; rv:158.0) Gecko/20100101 Firefox/158.0";
const safari = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_0) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.3 Safari/605.1.15";
assert.equal(wasm64Budget(chrome), WASM64_BUDGET_CHROMIUM);
assert.equal(wasm64Budget(edge), WASM64_BUDGET_CHROMIUM);
// Chromium builds report Chrome/<version>; some distros add Chromium/<version>.
assert.equal(wasm64Budget("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/149.0.0.0 Safari/537.36"), WASM64_BUDGET_CHROMIUM);
assert.equal(wasm64Budget("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chromium/149.0.7827.53 Chrome/149.0.7827.53 Safari/537.36"), WASM64_BUDGET_CHROMIUM);
assert.equal(wasm64Budget(firefox), WASM64_BUDGET);
assert.equal(wasm64Budget(safari), WASM64_BUDGET);
assert.equal(WASM64_BUDGET_CHROMIUM, 15 * GiB);
// A dump needing 12.0x GiB: too large for wasm32, fits wasm64 on Chromium only.
assert.equal(suggestWasm64({ ...s, peak: 12.05 * GiB, budget64: wasm64Budget(chrome) }), true);
assert.equal(suggestWasm64({ ...s, peak: 12.05 * GiB, budget64: wasm64Budget(firefox) }), false);
console.log("heap-engine budgets: all assertions passed");

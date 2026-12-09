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

// feat-102: heap reports of the jblock CLI (`jblock heap.hprof -j`) open in the
// web page. The fixture is the CLI's JSON for tests/fixtures/heap/jdk8-threads:
//   jblock jdk8-threads.hprof -j | gzip -9n > tests/fixtures/heap/jdk8-threads.report.json.gz
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { gunzipSync } from "node:zlib";
import { isHeapReportHead, parseHeapReport, queryHistogram, queryRetained, reportCommand, REPORT_SNIFF_BYTES } from "../web/src/heapReport.ts";
import { isHeapDumpFile, isHeapReportFile, splitHeapFiles } from "../web/src/importFiles.ts";

const text = gunzipSync(readFileSync(new URL("../tests/fixtures/heap/jdk8-threads.report.json.gz", import.meta.url))).toString("utf8");
const enc = new TextEncoder();
function fakeFile(name, content) {
  const bytes = enc.encode(content);
  return {
    name,
    size: bytes.length,
    slice: (s = 0, e = bytes.length) => ({ arrayBuffer: async () => bytes.slice(s, e).buffer }),
    text: async () => content,
  };
}

// Recognized from its first bytes; other JSON and text are not reports.
assert.equal(isHeapReportHead(text.slice(0, REPORT_SNIFF_BYTES)), true);
assert.equal(isHeapReportHead('{"name": "x", "version": "1.0"}'), false);
assert.equal(isHeapReportHead("\"main\" #1 prio=5"), false);
// Keys sorted alphabetically (re-saved by another tool): `version` is at the end.
assert.equal(isHeapReportHead('{\n  "analysis": {', '"unknown_records": 0,\n  "version": "v102"\n}'), true);
const report = fakeFile("heap.json", text);
assert.equal(await isHeapReportFile(report), true);
assert.equal(await isHeapDumpFile(report), false);
const split = await splitHeapFiles([fakeFile("gc.log", "[0.001s][info][gc] Using G1\n"), report, fakeFile("other.json", '{"a": 1}')]);
assert.deepEqual(split.reports.map((f) => f.name), ["heap.json"]);
assert.deepEqual(split.rest.map((f) => f.name), ["gc.log", "other.json"]);
assert.deepEqual(split.heap, []);

// Parsed into the shapes the heap views use.
const r = parseHeapReport(text);
assert.ok(r);
assert.match(r.generator, /^jblock \d/);
assert.equal(r.summary.version, "v102");
assert.equal(r.summary.histogram_rows, r.summary.histogram.length);
assert.equal(r.summary.estimate.peak_bytes <= r.summary.budget, true, "never 'too large'");
assert.ok(r.analysis && r.analysis.total_bytes > 0 && r.analysis.random_access);
assert.equal(parseHeapReport("{}"), null);
assert.equal(parseHeapReport("not json"), null);

const b = r.backend;
assert.equal(b.report, true);
const suspects = await b.suspects(99);
assert.equal(suspects.threshold_percent, 10, "the report's threshold, whatever is asked");
assert.equal(suspects.suspects.length, 3);
const holder = suspects.suspects.find((s) => s.kind === "thread");
assert.equal(holder.stacks[0].reason, "suspect");
assert.equal(holder.stacks[0].thread.name, "jblock-holder");
assert.equal(holder.stacks[0].frames.length, 12, "complete stack");
assert.deepEqual(holder.stacks[0].marked, [7]);
assert.equal(holder.stacks[0].frames[7].frame.method, "level3");
assert.equal(holder.stacks[0].held.length, 1, "the byte[] local holding the suspect");

const threads = await b.threads();
assert.ok(threads.length > 40);
const details = await b.threadDetails(threads[0].index);
assert.equal(details.thread.index, threads[0].index);
assert.equal(await b.threadDetails(-1), null);
const leaks = await b.threadLeaks();
assert.ok(leaks.findings.some((f) => f.rule === "HT01"));

// Top-level rows only; a suspect's path is known, other paths are not.
const top = await b.dominators(null, 0, 5);
assert.equal(top.rows.length, 5);
assert.deepEqual(await b.dominators(top.rows[0].index, 0, 5), { total: 0, rows: [] });
const s1 = suspects.suspects[0];
const end = s1.path[s1.path.length - 1].object.index;
assert.deepEqual(await b.path(end), s1.path);
assert.equal(await b.path(-1), null);

// Histogram / retained queries: filter, sort, page.
const h = queryHistogram(r.summary.histogram, { offset: 0, limit: 3, sort: "shallow", descending: true, filter: "" });
assert.equal(h.total, r.summary.histogram.length);
assert.ok(h.rows[0].shallow_bytes >= h.rows[1].shallow_bytes && h.rows.length === 3);
const hb = await b.histogram({ offset: 0, limit: 50, sort: "name", descending: false, filter: "BYTE[" });
assert.deepEqual(hb.rows.map((x) => x.class_name), ["byte[]", "java.lang.Byte[]"], "case-insensitive substring, by name");
const ret = await b.retained({ offset: 0, limit: 50, sort: "count", descending: true, filter: "thread" });
assert.ok(ret.rows.length > 0 && ret.rows.every((x) => x.class_name.toLowerCase().includes("thread")));
assert.ok(ret.rows.every((x, i) => i === 0 || ret.rows[i - 1].count >= x.count));
assert.equal(queryRetained([], { offset: 0, limit: 5, sort: "retained", descending: true, filter: "" }).total, 0);

assert.equal(reportCommand("heap-2026.hprof"), "jblock heap-2026.hprof -j > heap-2026.json");
assert.equal(reportCommand("big.hprof.gz"), "jblock big.hprof.gz -j > big.json");
console.log("heap-report: all assertions passed");

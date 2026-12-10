#!/usr/bin/env node
// Unit tests for web/src/heapFindings.ts (feat-100): thread-leak findings HT01–HT05 in every locale.
import assert from "node:assert/strict";
import { threadLeakText } from "../web/src/heapFindings.ts";
import { HEAP_MESSAGES } from "../web/src/i18n/heapMessages.ts";

const fill = (cat) => (key, params = {}) => {
  assert.ok(key in cat, `missing ${key}`);
  return cat[key].replace(/\{(\w+)\}/g, (m, k) => (k in params ? String(params[k]) : m));
};
const t = fill(HEAP_MESSAGES.en);
const finding = (rule, detail) => ({ rule, severity: "warning", detail, threads: [], objects: [] });

// Details exactly as the Rust rules write them (crates/jblock-heap/src/threadleaks.rs).
const details = {
  HT01: "count=23;thread_pools=20;fork_join=0;timers=3;threads=23;bytes=1991264;factories=java.util.concurrent.Executors$DefaultThreadFactory:20",
  HT02: "template=pool-#-thread-#;pools=30;threads=30;idle=30;orphaned=20;bytes=2977760",
  HT03: "template=http-nio-#-exec-#;threads=200;idle=190;idle_pct=95;pools=1;bytes=409600",
  HT04: "entries=5;bytes=327760;share_pct=2.74;threads=1",
  HT05: "thread=jblock-holder;bytes=2097424;share_pct=17.54",
};

const ht01 = threadLeakText(finding("HT01", details.HT01), t);
assert.equal(ht01.title, "23 executors were dropped without shutdown");
assert.match(ht01.body, /^23 executors \(20 thread pools, 0 fork-join pools, 3 timers\) are referenced only by their own worker threads \(23\)\./);
assert.match(ht01.body, /the workers retain 1\.90 MB\. Thread factories: java\.util\.concurrent\.Executors\$DefaultThreadFactory ×20\.$/);
const noFactories = threadLeakText(finding("HT01", "count=3;thread_pools=0;fork_join=0;timers=3;threads=3;bytes=864;factories="), t);
assert.ok(!noFactories.body.includes("Thread factories"), noFactories.body);
assert.equal(threadLeakText(finding("HT02", details.HT02), t).title, "A new thread pool per call: pool-#-thread-#");
assert.match(threadLeakText(finding("HT03", details.HT03), t).body, /^190 of 200 threads \(95\.0%\) named http-nio-#-exec-# are waiting/);
assert.match(threadLeakText(finding("HT04", details.HT04), t).body, /^5 ThreadLocal entries in 1 thread\(s\).*: 320 KB \(2\.7% of the heap\)/);
assert.equal(threadLeakText(finding("HT05", details.HT05), t).title, "The stack of thread jblock-holder keeps 2.00 MB alive");
assert.deepEqual(threadLeakText(finding("HT99", "x=1"), t), { title: "HT99", body: "x=1", fix: "" });

// Every rule renders without leftover placeholders or missing keys in every locale.
for (const [locale, cat] of Object.entries(HEAP_MESSAGES)) {
  const tl = fill(cat);
  for (const [rule, detail] of Object.entries(details)) {
    const text = threadLeakText(finding(rule, detail), tl);
    for (const part of [text.title, text.body, text.fix]) {
      assert.ok(part.length > 0, `${locale} ${rule} empty`);
      assert.ok(!/\{\w+\}/.test(part), `${locale} ${rule}: unfilled placeholder in "${part}"`);
      assert.ok(!part.includes("undefined") && !part.includes("NaN"), `${locale} ${rule}: bad value in "${part}"`);
    }
  }
}
console.log("heap findings: ok (5 rules × 8 locales)");

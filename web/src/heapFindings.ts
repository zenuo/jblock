/**
 * Render the heap thread-leak findings HT01–HT05 (feat-100) from the Rust
 * `detail` evidence (`key=value;…`) into localized title / body / fix, like
 * the GC findings. Pure; Node-testable with a stub translator.
 */

import { parseDetail, type FindingText, type Translate } from "./gcFindings.ts";
import { formatBytes, formatCount } from "./heapFormat.ts";
import type { ThreadLeakFinding } from "./heapTypes.ts";

const count = (v: string | undefined) => formatCount(Number(v ?? 0));
const bytes = (v: string | undefined) => formatBytes(Number(v ?? 0));
const pct = (v: string | undefined) => `${Number(v ?? 0).toFixed(1)}%`;

/** `a.B:20,c.D:3` → `a.B ×20, c.D ×3`. */
function formatFactories(raw: string | undefined): string {
  return (raw ?? "")
    .split(",")
    .filter(Boolean)
    .map((pair) => {
      const i = pair.lastIndexOf(":");
      return i > 0 ? `${pair.slice(0, i)} ×${pair.slice(i + 1)}` : pair;
    })
    .join(", ");
}

export function threadLeakText(f: ThreadLeakFinding, t: Translate): FindingText {
  const d = parseDetail(f.detail);
  const key = (part: "title" | "body" | "fix") => `heap.rule.${f.rule}.${part}`;
  let params: Record<string, string | number> = {};
  let extra = "";
  switch (f.rule) {
    case "HT01": {
      params = { count: count(d.count), pools: count(d.thread_pools), forkJoin: count(d.fork_join), timers: count(d.timers), threads: count(d.threads), bytes: bytes(d.bytes) };
      const factories = formatFactories(d.factories);
      if (factories) extra = t("heap.rule.HT01.factories", { factories });
      break;
    }
    case "HT02":
      params = { template: d.template ?? "?", pools: count(d.pools), threads: count(d.threads), idle: count(d.idle), orphaned: count(d.orphaned), bytes: bytes(d.bytes) };
      break;
    case "HT03":
      params = { template: d.template ?? "?", threads: count(d.threads), idle: count(d.idle), idlePct: pct(d.idle_pct), pools: count(d.pools), bytes: bytes(d.bytes) };
      break;
    case "HT04":
      params = { entries: count(d.entries), bytes: bytes(d.bytes), share: pct(d.share_pct), threads: count(d.threads) };
      break;
    case "HT05":
      params = { thread: d.thread ?? "?", bytes: bytes(d.bytes), share: pct(d.share_pct) };
      break;
    default:
      return { title: f.rule, body: f.detail, fix: "" };
  }
  return { title: t(key("title"), params), body: t(key("body"), params) + extra, fix: t(key("fix"), params) };
}

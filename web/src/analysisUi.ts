import type { Analysis, BlockedEdge, ThreadInfo } from "./types";
import type { TranslateFn } from "./i18n";

export type FindingSeverity = "critical" | "warning" | "info";

export type FindingKind =
  | "deadlock"
  | "hot-lock"
  | "blocked"
  | "clean"
  | "thread-pool-exhaustion"
  | "sync-io-hotspot"
  | "dangerous-hot-lock-owner"
  | "connection-pool-borrow"
  | "future-latch-wait-tree"
  | "logging-appender-contention"
  | "busy-wait-spin-hotspot"
  | "condition-park-starvation"
  | "lock-order-inconsistency"
  | "finalizer-pressure"
  | "sleep-as-scheduler"
  | "framework-pool-saturation"
  | "dns-resolution-stall"
  | "thread-leak"
  | "livelock";

/** Actors shown in the pattern legend animation (feat-023). */
export interface FindingActor {
  /** Thread name from the dump. */
  thread: string;
  /** Dump thread id (`#N` / `Id=N` ordinal) when known (feat-052). */
  id: string | null;
  /** Top-of-stack Java class name when available. */
  className: string | null;
}

export interface FindingActors {
  /** Primary nodes (cycle members, sample healthy threads, or blocked threads). */
  nodes: FindingActor[];
  /** Lock owner when applicable. */
  owner: FindingActor | null;
  /** Waiters on the hottest / contended lock. */
  waiters: FindingActor[];
  /** Contended lock id (short form for display). */
  lock: string | null;
  /**
   * Total peer threads represented by the finding (feat-047).
   * Legend demos may sample ≤3 nodes but must show this total when larger.
   */
  peerTotal: number;
}

export interface Finding {
  severity: FindingSeverity;
  /** Pattern kind for legend/demo modal (feat-023). */
  kind: FindingKind;
  title: string;
  detail: string;
  /** Concrete dump actors for the legend animation. */
  actors: FindingActors;
}

/** Extract the Java class FQCN from a stack frame (`pkg.Cls.method(File:line)`). */
export function classNameFromFrame(frame: string): string | null {
  const trimmed = frame.trim().replace(/^at\s+/, "");
  if (!trimmed) return null;
  const beforeParen = trimmed.split("(")[0] ?? trimmed;
  const lastDot = beforeParen.lastIndexOf(".");
  if (lastDot <= 0) return beforeParen || null;
  return beforeParen.slice(0, lastDot);
}

function actorFor(
  analysis: Analysis,
  threadName: string | null | undefined,
): FindingActor | null {
  if (!threadName) return null;
  const th = analysis.threads.find((t) => t.name === threadName);
  const className = th?.stack[0] ? classNameFromFrame(th.stack[0]) : null;
  return { thread: threadName, id: th?.id ?? null, className };
}

/**
 * Map pattern thread names to legend actors.
 *
 * When many threads share one name (e.g. Flink `OutputFlusher for …`), walk
 * `analysis.threads` in order and do not reuse the same ThreadInfo so each
 * peer can carry a distinct id for the hover tip (feat-052).
 */
function actorsForNames(
  analysis: Analysis,
  names: string[],
  limit = 6,
): FindingActor[] {
  const used = new Set<number>();
  const out: FindingActor[] = [];
  for (const name of names) {
    const idx = analysis.threads.findIndex(
      (t, i) => t.name === name && !used.has(i),
    );
    if (idx < 0) {
      out.push({ thread: name, id: null, className: null });
    } else {
      used.add(idx);
      const th = analysis.threads[idx];
      out.push({
        thread: name,
        id: th.id,
        className: th.stack[0] ? classNameFromFrame(th.stack[0]) : null,
      });
    }
    if (out.length >= limit) break;
  }
  return out;
}

/** Truncate labels for SVG nodes. */
export function shortLabel(value: string, max = 14): string {
  if (value.length <= max) return value;
  return `${value.slice(0, Math.max(1, max - 1))}…`;
}

/** Prefer simple class name (`Foo` from `com.example.Foo`). */
export function shortClassName(className: string | null, max = 16): string {
  if (!className) return "";
  const simple = className.includes(".")
    ? className.slice(className.lastIndexOf(".") + 1)
    : className;
  return shortLabel(simple, max);
}

export interface ContentionGroup {
  lock: string;
  owner_thread: string | null;
  waiters: string[];
}

export interface StackCluster {
  signature: string;
  frames: string[];
  count: number;
  sample_names: string[];
  state: string;
}

/** feat-013: actionable findings for the top of the results page. */
export function buildFindings(
  analysis: Analysis,
  t: TranslateFn,
): Finding[] {
  const findings: Finding[] = [];
  const blocked =
    analysis.state_counts.find((s) => s.state === "BLOCKED")?.count ?? 0;
  const blockedPct =
    analysis.total_threads === 0
      ? 0
      : Math.round((blocked / analysis.total_threads) * 100);

  if (analysis.deadlocks.length > 0) {
    for (const d of analysis.deadlocks) {
      findings.push({
        severity: "critical",
        kind: "deadlock",
        title: t("findings.deadlockTitle", { count: d.threads.length }),
        detail: `${d.threads.join(" → ")} → ${d.threads[0] ?? ""}`,
        actors: {
          nodes: actorsForNames(analysis, d.threads, 8),
          owner: null,
          waiters: [],
          lock: d.edges[0]?.lock ?? null,
          peerTotal: d.threads.length,
        },
      });
    }
  }

  for (const p of analysis.patterns ?? []) {
    if (p.kind === "thread-pool-exhaustion") {
      findings.push({
        severity: (p.severity as FindingSeverity) || "critical",
        kind: "thread-pool-exhaustion",
        title: t("findings.poolExhaustionTitle", {
          count: p.thread_names.length,
        }),
        detail: t("findings.poolExhaustionDetail", { detail: p.detail }),
        actors: {
          nodes: actorsForNames(analysis, p.thread_names, 6),
          owner: null,
          waiters: [],
          lock: null,
          peerTotal: p.thread_names.length,
        },
      });
    } else if (p.kind === "sync-io-hotspot") {
      findings.push({
        severity: (p.severity as FindingSeverity) || "warning",
        kind: "sync-io-hotspot",
        title: t("findings.syncIoHotspotTitle", {
          count: p.thread_names.length,
        }),
        detail: t("findings.syncIoHotspotDetail", { detail: p.detail }),
        actors: {
          nodes: actorsForNames(analysis, p.thread_names, 6),
          owner: null,
          waiters: [],
          lock: null,
          peerTotal: p.thread_names.length,
        },
      });
    } else if (p.kind === "dangerous-hot-lock-owner") {
      const ownerName = p.thread_names[0] ?? null;
      const waiters = p.thread_names.slice(1);
      const lockMatch = /^lock (\S+)/.exec(p.detail);
      findings.push({
        severity: (p.severity as FindingSeverity) || "critical",
        kind: "dangerous-hot-lock-owner",
        title: t("findings.dangerousHotLockTitle", {
          count: waiters.length,
        }),
        detail: t("findings.dangerousHotLockDetail", { detail: p.detail }),
        actors: {
          nodes: [],
          owner: actorFor(analysis, ownerName),
          waiters: actorsForNames(analysis, waiters, 5),
          lock: lockMatch?.[1] ?? null,
          peerTotal: waiters.length,
        },
      });
    } else if (p.kind === "connection-pool-borrow") {
      findings.push({
        severity: (p.severity as FindingSeverity) || "warning",
        kind: "connection-pool-borrow",
        title: t("findings.connectionPoolTitle", {
          count: p.thread_names.length,
        }),
        detail: t("findings.connectionPoolDetail", { detail: p.detail }),
        actors: {
          nodes: actorsForNames(analysis, p.thread_names, 6),
          owner: null,
          waiters: [],
          lock: null,
          peerTotal: p.thread_names.length,
        },
      });
    } else if (p.kind === "future-latch-wait-tree") {
      findings.push({
        severity: (p.severity as FindingSeverity) || "critical",
        kind: "future-latch-wait-tree",
        title: t("findings.futureLatchTitle", {
          count: p.thread_names.length,
        }),
        detail: t("findings.futureLatchDetail", { detail: p.detail }),
        actors: {
          nodes: actorsForNames(analysis, p.thread_names, 8),
          owner: null,
          waiters: [],
          lock: null,
          peerTotal: p.thread_names.length,
        },
      });
    } else if (p.kind === "logging-appender-contention") {
      const ownerName =
        p.thread_names.find((n) => n.includes("holder") || n.includes("log-holder")) ??
        p.thread_names[0] ??
        null;
      const waiters = p.thread_names.filter((n) => n !== ownerName);
      findings.push({
        severity: (p.severity as FindingSeverity) || "warning",
        kind: "logging-appender-contention",
        title: t("findings.loggingAppenderTitle", {
          count: p.thread_names.length,
        }),
        detail: t("findings.loggingAppenderDetail", { detail: p.detail }),
        actors: {
          nodes: [],
          owner: actorFor(analysis, ownerName),
          waiters: actorsForNames(analysis, waiters, 5),
          lock: "Appender",
          peerTotal: waiters.length,
        },
      });
    } else if (p.kind === "busy-wait-spin-hotspot") {
      findings.push({
        severity: (p.severity as FindingSeverity) || "warning",
        kind: "busy-wait-spin-hotspot",
        title: t("findings.busyWaitTitle", {
          count: p.thread_names.length,
        }),
        detail: t("findings.busyWaitDetail", { detail: p.detail }),
        actors: {
          nodes: actorsForNames(analysis, p.thread_names, 6),
          owner: null,
          waiters: [],
          lock: null,
          peerTotal: p.thread_names.length,
        },
      });
    } else if (p.kind === "condition-park-starvation") {
      findings.push({
        severity: (p.severity as FindingSeverity) || "warning",
        kind: "condition-park-starvation",
        title: t("findings.conditionStarvationTitle", {
          count: p.thread_names.length,
        }),
        detail: t("findings.conditionStarvationDetail", { detail: p.detail }),
        actors: {
          nodes: actorsForNames(analysis, p.thread_names, 6),
          owner: null,
          waiters: [],
          lock: "Condition",
          peerTotal: p.thread_names.length,
        },
      });
    } else if (p.kind === "lock-order-inconsistency") {
      findings.push({
        severity: (p.severity as FindingSeverity) || "warning",
        kind: "lock-order-inconsistency",
        title: t("findings.lockOrderTitle", {
          count: p.thread_names.length,
        }),
        detail: t("findings.lockOrderDetail", { detail: p.detail }),
        actors: {
          nodes: actorsForNames(analysis, p.thread_names, 6),
          owner: null,
          waiters: [],
          lock: null,
          peerTotal: p.thread_names.length,
        },
      });
    } else if (p.kind === "finalizer-pressure") {
      const ownerName =
        p.thread_names.find(
          (n) =>
            n === "Finalizer" ||
            n === "Reference Handler" ||
            n === "Common-Cleaner" ||
            n.startsWith("Cleaner-"),
        ) ??
        p.thread_names.find((n) => n.includes("holder")) ??
        p.thread_names[0] ??
        null;
      const waiters = p.thread_names.filter((n) => n !== ownerName);
      findings.push({
        severity: (p.severity as FindingSeverity) || "warning",
        kind: "finalizer-pressure",
        title: t("findings.finalizerPressureTitle", {
          count: p.thread_names.length,
        }),
        detail: t("findings.finalizerPressureDetail", { detail: p.detail }),
        actors: {
          // Keep all pattern threads as nodes so the legend can fall back
          // when there are no separate app waiters.
          nodes: actorsForNames(analysis, p.thread_names, 6),
          owner: actorFor(analysis, ownerName),
          waiters: actorsForNames(analysis, waiters, 5),
          lock: "finalize",
          peerTotal: p.thread_names.length,
        },
      });
    } else if (p.kind === "sleep-as-scheduler") {
      findings.push({
        severity: (p.severity as FindingSeverity) || "warning",
        kind: "sleep-as-scheduler",
        title: t("findings.sleepAsSchedulerTitle", {
          count: p.thread_names.length,
        }),
        detail: t("findings.sleepAsSchedulerDetail", { detail: p.detail }),
        actors: {
          nodes: actorsForNames(analysis, p.thread_names, 6),
          owner: null,
          waiters: [],
          lock: null,
          peerTotal: p.thread_names.length,
        },
      });
    } else if (p.kind === "framework-pool-saturation") {
      findings.push({
        severity: (p.severity as FindingSeverity) || "warning",
        kind: "framework-pool-saturation",
        title: t("findings.frameworkPoolTitle", {
          count: p.thread_names.length,
        }),
        detail: t("findings.frameworkPoolDetail", { detail: p.detail }),
        actors: {
          nodes: actorsForNames(analysis, p.thread_names, 6),
          owner: null,
          waiters: [],
          lock: null,
          peerTotal: p.thread_names.length,
        },
      });
    } else if (p.kind === "dns-resolution-stall") {
      findings.push({
        severity: (p.severity as FindingSeverity) || "warning",
        kind: "dns-resolution-stall",
        title: t("findings.dnsStallTitle", {
          count: p.thread_names.length,
        }),
        detail: t("findings.dnsStallDetail", { detail: p.detail }),
        actors: {
          nodes: actorsForNames(analysis, p.thread_names, 6),
          owner: null,
          waiters: [],
          lock: null,
          peerTotal: p.thread_names.length,
        },
      });
    } else if (p.kind === "thread-leak") {
      // One dump: a new pool per call (templates without growth); a series: growth.
      const perCall = p.templates?.[0] && p.templates[0].added == null ? p.templates[0] : null;
      findings.push({
        severity: (p.severity as FindingSeverity) || "warning",
        kind: "thread-leak",
        title: perCall
          ? t("findings.poolPerCallTitle", { template: perCall.template, pools: perCall.pools })
          : t("findings.threadLeakTitle", {
              count: p.thread_names.length,
            }),
        detail: t("findings.threadLeakDetail", { detail: p.detail }),
        actors: {
          nodes: actorsForNames(analysis, p.thread_names, 6),
          owner: null,
          waiters: [],
          lock: null,
          peerTotal: p.thread_names.length,
        },
      });
    } else if (p.kind === "livelock") {
      findings.push({
        severity: (p.severity as FindingSeverity) || "warning",
        kind: "livelock",
        title: t("findings.livelockTitle", {
          count: p.thread_names.length,
        }),
        detail: t("findings.livelockDetail", { detail: p.detail }),
        actors: {
          nodes: actorsForNames(analysis, p.thread_names, 6),
          owner: null,
          waiters: [],
          lock: null,
          peerTotal: p.thread_names.length,
        },
      });
    }
  }

  const groups = aggregateContention(analysis.blocked_edges);
  if (groups.length > 0) {
    const hot = groups[0];
    findings.push({
      severity: analysis.deadlocks.length > 0 ? "warning" : "critical",
      kind: "hot-lock",
      title: t("findings.hotLockTitle", { count: hot.waiters.length }),
      detail: t("findings.hotLockDetail", {
        lock: hot.lock,
        owner: hot.owner_thread ?? t("deadlocks.unknown"),
      }),
      actors: {
        nodes: [],
        owner: actorFor(analysis, hot.owner_thread),
        waiters: actorsForNames(analysis, hot.waiters, 5),
        lock: hot.lock,
        peerTotal: hot.waiters.length,
      },
    });
  }

  if (blocked > 0) {
    const blockedNames = analysis.blocked_edges.map((e) => e.blocked_thread);
    const firstOwner = analysis.blocked_edges.find(
      (e) => e.owner_thread,
    )?.owner_thread;
    const firstLock = analysis.blocked_edges[0]?.lock ?? null;
    findings.push({
      severity: blockedPct >= 20 ? "warning" : "info",
      kind: "blocked",
      title: t("findings.blockedTitle", { count: blocked, pct: blockedPct }),
      detail: t("findings.blockedDetail", {
        count: analysis.blocked_edges.length,
      }),
      actors: {
        nodes: actorsForNames(analysis, blockedNames, 5),
        owner: actorFor(analysis, firstOwner),
        waiters: [],
        lock: firstLock,
        peerTotal: blockedNames.length,
      },
    });
  }
  // feat-054: do not emit a "clean" / "No lock contention or deadlock detected"
  // placeholder when nothing is wrong — Findings stays empty (header meta remains).

  return findings;
}

/** feat-014: group edges by lock, hottest first. */
export function aggregateContention(edges: BlockedEdge[]): ContentionGroup[] {
  const map = new Map<string, ContentionGroup>();
  for (const e of edges) {
    let g = map.get(e.lock);
    if (!g) {
      g = { lock: e.lock, owner_thread: e.owner_thread, waiters: [] };
      map.set(e.lock, g);
    }
    if (!g.owner_thread && e.owner_thread) g.owner_thread = e.owner_thread;
    if (!g.waiters.includes(e.blocked_thread)) {
      g.waiters.push(e.blocked_thread);
    }
  }
  return [...map.values()].sort((a, b) => b.waiters.length - a.waiters.length);
}

/** feat-018: common HotSpot / JDK system thread names. */
export function isJvmNoise(name: string): boolean {
  const n = name.toLowerCase();
  const exact = [
    "reference handler",
    "finalizer",
    "signal dispatcher",
    "attach listener",
    "service thread",
    "common-cleaner",
    "notification thread",
    "monitor deflation thread",
    "vm thread",
    "vm periodic task thread",
    "destroyjavavm",
    "process reaper",
    "sweeper thread",
  ];
  if (exact.includes(n)) return true;
  return (
    n.startsWith("c1 compiler") ||
    n.startsWith("c2 compiler") ||
    n.startsWith("gc ") ||
    n.includes("gc thread") ||
    n.startsWith("g1 ") ||
    n.startsWith("gang worker") ||
    n.includes("parallelgc") ||
    n.startsWith("jvmci") ||
    n.includes("cleaner-")
  );
}

function stackSignature(frames: string[], depth = 5): string {
  return frames.slice(0, depth).join(" | ");
}

/** feat-019: cluster threads that share the same top frames. */
export function clusterByStack(
  threads: ThreadInfo[],
  minCount = 2,
): StackCluster[] {
  const map = new Map<string, StackCluster>();
  for (const t of threads) {
    if (t.stack.length === 0) continue;
    const frames = t.stack.slice(0, 5);
    const signature = stackSignature(frames);
    let c = map.get(signature);
    if (!c) {
      c = {
        signature,
        frames,
        count: 0,
        sample_names: [],
        state: t.state,
      };
      map.set(signature, c);
    }
    c.count += 1;
    if (c.sample_names.length < 5) c.sample_names.push(t.name);
  }
  return [...map.values()]
    .filter((c) => c.count >= minCount)
    .sort((a, b) => b.count - a.count);
}

export function threadKey(t: ThreadInfo, index: number): string {
  return `${t.name}::${t.id ?? index}`;
}

/** Safe DOM id for scrolling/highlighting a thread row. */
export function threadDomId(index: number): string {
  return `thread-row-${index}`;
}

export type ThreadSortKey =
  | "name"
  | "id"
  | "state"
  | "waiting"
  | "stack"
  | "locks";

export type ThreadSortSpec = { key: ThreadSortKey; dir: "asc" | "desc" };

export function threadHasWaitingOn(thread: ThreadInfo): boolean {
  return Boolean(thread.waiting_on && thread.waiting_on.trim() !== "");
}

function isMissingId(id: string | null): boolean {
  return id == null || id === "";
}

function hasThreadId(id: string | null): id is string {
  return !isMissingId(id);
}

/** Numeric when both ids parse as numbers; missing ids are ordered by the caller. */
function comparePresentThreadId(a: string, b: string): number {
  const an = Number(a);
  const bn = Number(b);
  if (Number.isFinite(an) && Number.isFinite(bn) && an !== bn) return an - bn;
  return a.localeCompare(b, undefined, { numeric: true });
}

function compareByKey(
  a: ThreadInfo,
  b: ThreadInfo,
  key: ThreadSortKey,
  dir: "asc" | "desc",
): number {
  const mul = dir === "asc" ? 1 : -1;
  switch (key) {
    case "name":
      return a.name.localeCompare(b.name) * mul;
    case "id": {
      const aMissing = isMissingId(a.id);
      const bMissing = isMissingId(b.id);
      if (aMissing !== bMissing) return aMissing ? 1 : -1;
      if (hasThreadId(a.id) && hasThreadId(b.id)) {
        const idCmp = comparePresentThreadId(a.id, b.id);
        if (idCmp !== 0) return idCmp * mul;
      }
      return 0;
    }
    case "state":
      return a.state.localeCompare(b.state) * mul;
    case "waiting": {
      const aw = a.waiting_on?.trim() ?? "";
      const bw = b.waiting_on?.trim() ?? "";
      if ((aw === "") !== (bw === "")) return aw ? -1 : 1;
      return aw.localeCompare(bw) * mul;
    }
    case "stack":
      return (a.stack_depth - b.stack_depth) * mul;
    case "locks":
      return (a.held_locks.length - b.held_locks.length) * mul;
  }
}

/** Click a header: replace the sort, or Shift-click to add/toggle another key. */
export function applySortClick(
  specs: ThreadSortSpec[],
  key: ThreadSortKey,
  additive: boolean,
): ThreadSortSpec[] {
  const idx = specs.findIndex((s) => s.key === key);
  if (additive) {
    if (idx >= 0) {
      const next = specs.slice();
      next[idx] = { key, dir: specs[idx].dir === "asc" ? "desc" : "asc" };
      return next;
    }
    return [...specs, { key, dir: "asc" }];
  }
  if (specs.length === 1 && idx === 0) {
    return [{ key, dir: specs[0].dir === "asc" ? "desc" : "asc" }];
  }
  return [{ key, dir: "asc" }];
}

export function sortThreads(
  threads: ThreadInfo[],
  specs: ThreadSortSpec[],
): ThreadInfo[] {
  const keys = specs.length > 0 ? specs : [{ key: "name" as const, dir: "asc" as const }];
  return [...threads].sort((a, b) => {
    for (const spec of keys) {
      const cmp = compareByKey(a, b, spec.key, spec.dir);
      if (cmp !== 0) return cmp;
    }
    return a.name.localeCompare(b.name);
  });
}

/** Share of all threads in one state, as shown left of the state (`40%`, `<1%`). */
export function formatStateShare(count: number, total: number): string {
  if (total <= 0 || count <= 0) return "0%";
  const pct = (100 * count) / total;
  return pct < 1 ? "<1%" : `${Math.round(pct)}%`;
}

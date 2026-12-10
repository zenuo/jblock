import type { MessageKey } from "./i18n/types";

export type ReportSectionId =
  | "findings"
  | "deadlocks"
  | "contention"
  | "states"
  | "clusters"
  | "threads"
  | "flamegraph"
  // GC log report (feat-075+)
  | "gc-overview"
  | "gc-findings"
  | "gc-jvm"
  | "gc-pauses"
  | "gc-heap"
  | "gc-distribution"
  | "gc-rates"
  | "gc-metaspace"
  | "gc-events"
  | "gc-diagnostics"
  // Heap dump report (feat-090+)
  | "heap-overview"
  | "heap-suspects"
  | "heap-histogram"
  | "heap-retained"
  | "heap-dominators"
  | "heap-path"
  | "heap-arrays"
  | "heap-roots"
  | "heap-threads"
  | "heap-thread-leaks";

export interface ReportSection {
  id: ReportSectionId;
}

export const NAV_STORAGE_KEY = "jblock.reportNavCollapsed";

export const NAV_LABEL_KEYS: Record<ReportSectionId, MessageKey> = {
  findings: "nav.findings",
  deadlocks: "nav.deadlocks",
  contention: "nav.contention",
  states: "nav.states",
  clusters: "nav.clusters",
  threads: "nav.threads",
  flamegraph: "nav.flamegraph",
  "gc-overview": "gc.nav.overview",
  "gc-findings": "gc.nav.findings",
  "gc-jvm": "gc.nav.jvm",
  "gc-pauses": "gc.nav.pauses",
  "gc-heap": "gc.nav.heap",
  "gc-distribution": "gc.nav.distribution",
  "gc-rates": "gc.nav.rates",
  "gc-metaspace": "gc.nav.metaspace",
  "gc-events": "gc.nav.events",
  "gc-diagnostics": "gc.nav.diagnostics",
  "heap-overview": "heap.nav.overview",
  "heap-suspects": "heap.nav.suspects",
  "heap-histogram": "heap.nav.histogram",
  "heap-retained": "heap.nav.retained",
  "heap-dominators": "heap.nav.dominators",
  "heap-path": "heap.nav.path",
  "heap-arrays": "heap.nav.arrays",
  "heap-roots": "heap.nav.roots",
  "heap-threads": "heap.nav.threads",
  "heap-thread-leaks": "heap.nav.threadLeaks",
};

export function sectionDomId(id: ReportSectionId): string {
  return `section-${id}`;
}

export function parseSectionId(domId: string): ReportSectionId | null {
  if (!domId.startsWith("section-")) return null;
  const id = domId.slice("section-".length);
  if (id in NAV_LABEL_KEYS) return id as ReportSectionId;
  return null;
}

export function reportSections(opts: {
  hasDeadlocks: boolean;
  hasClusters: boolean;
}): ReportSection[] {
  const items: ReportSection[] = [{ id: "findings" }];
  if (opts.hasDeadlocks) items.push({ id: "deadlocks" });
  items.push({ id: "contention" }, { id: "states" });
  if (opts.hasClusters) items.push({ id: "clusters" });
  items.push({ id: "threads" }, { id: "flamegraph" });
  return items;
}

/** Sections of the GC report, in page order. */
export function gcReportSections(opts: { hasEvents: boolean }): ReportSection[] {
  const items: ReportSection[] = [{ id: "gc-overview" }, { id: "gc-findings" }];
  if (opts.hasEvents) {
    items.push({ id: "gc-pauses" }, { id: "gc-heap" }, { id: "gc-distribution" }, { id: "gc-rates" }, { id: "gc-metaspace" }, { id: "gc-events" });
  }
  items.push({ id: "gc-jvm" }, { id: "gc-diagnostics" });
  return items;
}

export function readNavCollapsed(): boolean {
  try {
    return localStorage.getItem(NAV_STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

export function storeNavCollapsed(collapsed: boolean): void {
  try {
    localStorage.setItem(NAV_STORAGE_KEY, collapsed ? "1" : "0");
  } catch {
    /* ignore quota / private mode */
  }
}

/** Sections of the heap dump report, in page order; dominator views need the analysis. */
export function heapReportSections(opts: { analyzed: boolean }): ReportSection[] {
  const items: ReportSection[] = [{ id: "heap-overview" }];
  if (opts.analyzed) items.push({ id: "heap-suspects" });
  items.push({ id: "heap-histogram" });
  if (opts.analyzed) items.push({ id: "heap-retained" }, { id: "heap-dominators" }, { id: "heap-path" });
  items.push({ id: "heap-arrays" }, { id: "heap-roots" }, { id: "heap-threads" });
  if (opts.analyzed) items.push({ id: "heap-thread-leaks" });
  return items;
}

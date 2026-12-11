/**
 * Heap reports written by the jblock CLI (`jblock heap.hprof -j > report.json`,
 * feat-102): the page shows them like a dump it analyzed itself, so dumps too
 * big for the browser (wasm32 3 GiB / wasm64 12 GiB, Safari without Memory64)
 * still get their leak suspects, thread leaks and tables on the web.
 *
 * `HeapBackend` is what the heap views query: the worker for a live dump, or
 * the report's rows (no dominator subtrees, no paths of other objects).
 * Pure functions: Node-testable (scripts/test-heap-report.mjs).
 */

import type {
  HeapAnalysis,
  HeapSummary,
  HistogramPage,
  HistogramQuery,
  HistogramRow,
  ObjectPage,
  ObjectRow,
  PathStep,
  RetainedPage,
  RetainedQuery,
  RetainedRow,
  SuspectsReport,
  ThreadDetails,
  ThreadLeakReport,
  ThreadRow,
} from "./heapTypes";

export interface HeapBackend {
  /** A CLI report: fixed rows, no subtrees / other paths / new thresholds. */
  report: boolean;
  histogram(query: HistogramQuery): Promise<HistogramPage>;
  /** Children of `parent` in the dominator tree (`null` = top level). */
  dominators(parent: number | null, offset: number, limit: number): Promise<ObjectPage>;
  retained(query: RetainedQuery): Promise<RetainedPage>;
  path(index: number): Promise<PathStep[] | null>;
  threads(): Promise<ThreadRow[]>;
  /** `null` when the report has no frames for this thread. */
  threadDetails(index: number): Promise<ThreadDetails | null>;
  suspects(thresholdPercent: number): Promise<SuspectsReport>;
  threadLeaks(): Promise<ThreadLeakReport>;
}

/** The `analysis` object of the CLI's heap JSON (`src/cli/heap.rs` `HeapAnalysis`). */
export interface CliHeapAnalysis {
  summary: Omit<HeapAnalysis, "thread_names" | "random_access">;
  dominators: ObjectRow[];
  retained: RetainedRow[];
  thread_names: Record<string, string>;
  threads: ThreadRow[];
  suspects: SuspectsReport;
  thread_leaks: ThreadLeakReport;
  thread_details?: ThreadDetails[];
}

export interface HeapReport {
  summary: HeapSummary;
  analysis: HeapAnalysis | null;
  backend: HeapBackend;
  /** `jblock 0.1.0` */
  generator: string;
}

/** `jblock heap.hprof -j > heap.json`: how to get a report for the page. */
export function reportCommand(name: string): string {
  const stem = name.replace(/\.gz$/i, "").replace(/\.hprof$/i, "") || "heap";
  return `jblock ${name} -j > ${stem}.json`;
}

/** Bytes read to recognize a report before parsing all of it. */
export const REPORT_SNIFF_BYTES = 4096;

/**
 * Whether a file looks like the CLI's heap JSON, from its first (and last)
 * bytes: `generator` / `version` lead the CLI's output; reports re-saved with
 * sorted keys end with `version`.
 */
export function isHeapReportHead(head: string, tail = ""): boolean {
  const t = head.replace(/^\uFEFF/, "").trimStart();
  if (!t.startsWith("{")) return false;
  const version = /"version"\s*:\s*"v10[123]"/;
  return (/"generator"\s*:\s*"jblock/.test(t) || version.test(t) || version.test(tail)) && /"(id_size|analysis)"\s*:/.test(t + tail);
}

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

/** Case-insensitive substring filter, sort and page, as `query_histogram` in summary.rs. */
export function queryHistogram(rows: HistogramRow[], q: HistogramQuery): HistogramPage {
  const needle = q.filter.trim().toLowerCase();
  const hits = needle ? rows.filter((r) => r.class_name.toLowerCase().includes(needle)) : [...rows];
  const key = (r: HistogramRow) => (q.sort === "count" ? r.count : q.sort === "name" ? r.class_name : r.shallow_bytes);
  sortRows(hits, key, q.descending);
  return {
    total: hits.length,
    count: hits.reduce((n, r) => n + r.count, 0),
    shallow_bytes: hits.reduce((n, r) => n + r.shallow_bytes, 0),
    rows: hits.slice(q.offset, q.offset + q.limit),
  };
}

export function queryRetained(rows: RetainedRow[], q: RetainedQuery): RetainedPage {
  const needle = q.filter.trim().toLowerCase();
  const hits = needle ? rows.filter((r) => r.class_name.toLowerCase().includes(needle)) : [...rows];
  const key = (r: RetainedRow) =>
    q.sort === "count" ? r.count : q.sort === "name" ? r.class_name : q.sort === "shallow" ? r.shallow_bytes : r.retained_bytes;
  sortRows(hits, key, q.descending);
  return { total: hits.length, rows: hits.slice(q.offset, q.offset + q.limit) };
}

function sortRows<T extends { class_name: string }>(rows: T[], key: (r: T) => number | string, descending: boolean): void {
  rows.sort((a, b) => {
    const ka = key(a);
    const kb = key(b);
    const c = ka < kb ? -1 : ka > kb ? 1 : a.class_name < b.class_name ? -1 : a.class_name > b.class_name ? 1 : 0;
    return descending ? -c : c;
  });
}

/** Backend over a parsed CLI report. */
export function reportBackend(summary: HeapSummary & { histogram: HistogramRow[] }, a: CliHeapAnalysis | null): HeapBackend {
  const details = new Map((a?.thread_details ?? []).map((d) => [d.thread.index, d]));
  // Paths the report carries: each suspect's path ends at its accumulation point (or subject).
  const paths = new Map<number, PathStep[]>();
  for (const s of a?.suspects.suspects ?? []) {
    const last = s.path[s.path.length - 1];
    if (last) paths.set(last.object.index, s.path);
  }
  const missing = () => Promise.reject(new Error("not in this report"));
  return {
    report: true,
    histogram: async (q) => queryHistogram(summary.histogram, q),
    dominators: async (parent, offset, limit) => {
      const rows = parent == null ? (a?.dominators ?? []) : [];
      return { total: rows.length, rows: rows.slice(offset, offset + limit) };
    },
    retained: async (q) => queryRetained(a?.retained ?? [], q),
    path: async (index) => paths.get(index) ?? null,
    threads: async () => a?.threads ?? [],
    threadDetails: async (index) => details.get(index) ?? null,
    suspects: async () => (a ? a.suspects : missing()),
    threadLeaks: async () => (a ? a.thread_leaks : missing()),
  };
}

/**
 * Parse the CLI's heap JSON (one dump; the first of an array). Returns null
 * when the text is not such a report.
 */
export function parseHeapReport(text: string): HeapReport | null {
  let doc: unknown;
  try {
    doc = JSON.parse(text.replace(/^\uFEFF/, ""));
  } catch {
    return null;
  }
  if (Array.isArray(doc)) doc = doc[0];
  if (!isObject(doc) || !isObject(doc.totals) || !Array.isArray(doc.histogram) || !isObject(doc.size_model)) return null;
  if (doc.version !== "v101" && doc.version !== "v102" && doc.version !== "v103") return null;
  const raw = doc as unknown as HeapSummary & { histogram: HistogramRow[]; analysis?: CliHeapAnalysis; generator?: string };
  const a = isObject(raw.analysis) ? raw.analysis : null;
  const summary: HeapSummary & { histogram: HistogramRow[] } = {
    ...raw,
    compressed: raw.compressed ?? null,
    histogram_rows: raw.histogram.length,
    // The CLI has no memory budget: never offer the "too large" path.
    estimate: { objects: raw.totals.objects, references: 0, index_bytes: 0, index_peak_bytes: 0, dominator_peak_bytes: 0, resident_bytes: 0, peak_bytes: 0 },
    budget: Number.MAX_SAFE_INTEGER,
    wasm64: false,
  };
  const analysis: HeapAnalysis | null = a ? { ...a.summary, thread_names: a.thread_names ?? {}, random_access: true } : null;
  if (a) {
    // Older reports: no complete stacks.
    for (const s of a.suspects.suspects) {
      s.stacks ??= [];
      for (const st of s.stacks) st.held ??= [];
    }
  }
  return { summary, analysis, backend: reportBackend(summary, a), generator: typeof raw.generator === "string" ? raw.generator : "jblock" };
}

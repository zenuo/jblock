import { createContext, Fragment, useCallback, useContext, useEffect, useMemo, useState } from "react";
import { useActiveSection } from "./activeSection";
import { CLI_RELEASES_URL } from "./cliRelease";
import { formatWall } from "./gcFormat";
import { workerBackend } from "./heapAnalyzer";
import { reportCommand, type HeapBackend } from "./heapReport";
import type { Translate } from "./gcFindings";
import { threadLeakText } from "./heapFindings";
import { formatBytes, formatCount, formatObjectId, formatShare, frameLocation } from "./heapFormat";
import type {
  HeapAnalysis,
  HeapSummary,
  HeapThread,
  HistogramPage,
  HistogramSort,
  LeakSuspect,
  LocalRow,
  ObjectPage,
  ObjectRef,
  ObjectRow,
  PathStep,
  RetainedPage,
  RetainedSort,
  SuspectsReport,
  SuspectStack,
  ThreadDetails,
  ThreadLeakReport,
  ThreadRow,
} from "./heapTypes";
import { FULL_STACK_SUSPECTS } from "./heapTypes";
import { useI18n, type MessageKey } from "./i18n";
import ReportNav from "./ReportNav";
import { heapReportSections, parseSectionId, readNavCollapsed, sectionDomId, storeNavCollapsed } from "./reportNav";

interface Props {
  summary: HeapSummary;
  name: string;
  /** Dominator analysis (feat-094); null while not run / not possible. */
  analysis?: HeapAnalysis | null;
  analysisError?: string | null;
  /** Re-run the dominator tree with another unreachable-objects setting. */
  onReanalyze?: (keepUnreachable: boolean) => void;
  busy?: boolean;
  /** Which analyzer build ran (feat-095). */
  engine?: "wasm32" | "wasm64";
  /** Offered when the 32-bit engine is too small but the 64-bit one fits. */
  onUseWasm64?: () => void;
  /** A CLI report (feat-102): its rows instead of the worker, and its generator. */
  report?: { backend: HeapBackend; generator: string } | null;
}

const PAGE_SIZE = 50;

/** Where the views get their rows: the worker, or a CLI report (feat-102). */
const HeapBackendContext = createContext<HeapBackend>(workerBackend);
const useHeapBackend = () => useContext(HeapBackendContext);
const VERSION_LABEL: Record<HeapSummary["version"], string> = { v101: "1.0.1", v102: "1.0.2", v103: "1.0.3 (Android)" };

function AnalysisBanner({ summary, name, analysis, analysisError, onReanalyze, busy, onUseWasm64, report }: Props) {
  const { t } = useI18n();
  if (analysis) {
    return (
      <div className="heap-analysis" data-testid="heap-analysis">
        {report && (
          <p className="heap-report-banner" data-testid="heap-report-banner">
            {t("heap.report.banner", { generator: report.generator })}
          </p>
        )}
        <p className="heap-analysis-line">
          {t("heap.analysis.summary", {
            reachable: formatCount(analysis.reachable_objects),
            heap: formatBytes(analysis.total_bytes - (analysis.keep_unreachable ? analysis.unreachable_bytes : 0)),
            unreachable: formatCount(analysis.unreachable_objects),
            unreachableBytes: formatBytes(analysis.unreachable_bytes),
            fate: t(analysis.keep_unreachable ? "heap.analysis.kept" : "heap.analysis.discarded"),
          })}
        </p>
        <label className="gc-toggle" title={t("heap.analysis.keepHint")}>
          <input
            type="checkbox"
            checked={analysis.keep_unreachable}
            disabled={busy || !onReanalyze}
            data-testid="heap-keep-unreachable"
            onChange={(e) => onReanalyze?.(e.target.checked)}
          />
          {t("heap.analysis.keep")}
        </label>
      </div>
    );
  }
  if (summary.estimate.peak_bytes > summary.budget) {
    return (
      <p className="heap-warning" data-testid="heap-too-large">
        {t("heap.analysis.tooLarge", { need: formatBytes(summary.estimate.peak_bytes), budget: formatBytes(summary.budget) })}{" "}
        {onUseWasm64 ? (
          <button type="button" className="btn heap-engine-btn" data-testid="heap-use-wasm64" disabled={busy} onClick={onUseWasm64}>
            {t("heap.engine.useWasm64")}
          </button>
        ) : (
          <a href={CLI_RELEASES_URL} target="_blank" rel="noreferrer" data-testid="heap-cli-link">
            {t("heap.analysis.cli")}
          </a>
        )}
        <br />
        <span data-testid="heap-report-hint">
          {t("heap.analysis.reportHint")} <code>{reportCommand(name)}</code>
        </span>
      </p>
    );
  }
  if (analysisError) {
    return (
      <p className="heap-warning" role="alert" data-testid="heap-analysis-failed">
        {t("heap.analysis.failed", { error: analysisError })}
        <br />
        <span data-testid="heap-report-hint">
          {t("heap.analysis.reportHint")} <code>{reportCommand(name)}</code>
        </span>
      </p>
    );
  }
  return null;
}

function Overview(props: Props) {
  const { summary, name } = props;
  const { t } = useI18n();
  const s = summary;
  const m = s.size_model;
  const facts: [MessageKey, string][] = [
    ["heap.facts.file", name],
    ["heap.facts.format", t("heap.facts.formatValue", { version: VERSION_LABEL[s.version], idSize: s.id_size })],
    ["heap.facts.dumped", formatWall(s.timestamp_ms)],
    ["heap.facts.size", formatBytes(s.file_bytes)],
  ];
  if (s.compressed) {
    const c = s.compressed;
    facts.push([
      "heap.facts.compressed",
      c.hotspot_block_size != null
        ? t("heap.facts.compressedHotspot", {
            size: formatBytes(c.compressed_bytes),
            block: formatBytes(c.hotspot_block_size),
            members: formatCount(c.members),
          })
        : t("heap.facts.compressedGzip", { size: formatBytes(c.compressed_bytes) }),
    ]);
  }
  facts.push([
    "heap.facts.engine",
    t(props.report ? "heap.engine.report" : props.engine === "wasm64" ? "heap.engine.wasm64" : "heap.engine.wasm32", { budget: formatBytes(s.budget) }),
  ]);
  facts.push([
    "heap.facts.layout",
    t("heap.facts.layoutValue", {
      oops: t(m.compressed_oops ? "heap.layout.compressed" : "heap.layout.wide"),
      how: t(m.inferred ? "heap.layout.inferred" : "heap.layout.forced"),
      header: m.object_header,
      ref: m.reference,
    }),
  ]);
  const tot = s.totals;
  const tiles: [MessageKey, string, string][] = [
    ["heap.kpi.objects", formatCount(tot.objects), "objects"],
    ["heap.kpi.shallow", formatBytes(tot.shallow_bytes), "shallow"],
    ["heap.kpi.classes", formatCount(tot.classes), "classes"],
    ["heap.kpi.instances", formatCount(tot.instances), "instances"],
    ["heap.kpi.arrays", formatCount(tot.object_arrays + tot.primitive_arrays), "arrays"],
    ["heap.kpi.roots", formatCount(tot.gc_roots), "roots"],
    ["heap.kpi.threads", formatCount(s.threads.length), "threads"],
  ];
  return (
    <section id={sectionDomId("heap-overview")} className="heap-section" data-testid="heap-overview">
      {s.error ? (
        <p className="heap-warning" role="alert" data-testid="heap-stopped">
          {t("heap.stoppedEarly", { error: s.error })}
        </p>
      ) : (
        s.truncated && (
          <p className="heap-warning" role="alert" data-testid="heap-truncated">
            {t("heap.truncated", { offset: formatCount(s.truncated.offset), context: s.truncated.context })}
          </p>
        )
      )}
      <AnalysisBanner {...props} />
      <section className="gc-kpis heap-kpis" aria-label={t("heap.nav.overview")} data-testid="heap-kpis">
        {tiles.map(([key, value, id]) => (
          <div key={key} className="stat" data-testid={`heap-kpi-${id}`}>
            <span className="stat-value">{value}</span>
            <span className="stat-label">{t(key)}</span>
          </div>
        ))}
      </section>
      <section className="panel">
        <dl className="gc-facts" data-testid="heap-facts">
          {facts.map(([k, v]) => (
            <div key={k} className="gc-fact">
              <dt>{t(k)}</dt>
              <dd className={k === "heap.facts.file" ? "mono" : undefined}>{v}</dd>
            </div>
          ))}
        </dl>
        <p className="heap-note">{t("heap.layout.note")}</p>
      </section>
    </section>
  );
}

function SortHeader({
  label,
  column,
  sort,
  descending,
  onSort,
  numeric,
}: {
  label: string;
  column: HistogramSort;
  sort: HistogramSort;
  descending: boolean;
  onSort: (c: HistogramSort) => void;
  numeric?: boolean;
}) {
  const active = sort === column;
  return (
    <th className={numeric ? "num" : undefined} aria-sort={active ? (descending ? "descending" : "ascending") : "none"}>
      <button type="button" className="gc-sort" data-testid={`heap-sort-${column}`} onClick={() => onSort(column)}>
        {label}
        {active ? (descending ? " ▾" : " ▴") : ""}
      </button>
    </th>
  );
}

function Histogram({ summary }: { summary: HeapSummary }) {
  const { t } = useI18n();
  const [sort, setSort] = useState<HistogramSort>("shallow");
  const [descending, setDescending] = useState(true);
  const [filter, setFilter] = useState("");
  const [query, setQueryFilter] = useState("");
  const [offset, setOffset] = useState(0);
  const [page, setPage] = useState<HistogramPage | null>(null);
  const backend = useHeapBackend();

  // Debounce typing; any change of filter or sort starts at the first page.
  useEffect(() => {
    const id = window.setTimeout(() => {
      setQueryFilter(filter);
      setOffset(0);
    }, 200);
    return () => window.clearTimeout(id);
  }, [filter]);

  useEffect(() => {
    let cancelled = false;
    void backend.histogram({ offset, limit: PAGE_SIZE, sort, descending, filter: query }).then((p) => {
      if (!cancelled) setPage(p);
    });
    return () => {
      cancelled = true;
    };
  }, [backend, offset, sort, descending, query, summary]);

  const onSort = (c: HistogramSort) => {
    if (c === sort) setDescending((d) => !d);
    else {
      setSort(c);
      setDescending(c !== "name");
    }
    setOffset(0);
  };

  const total = page?.total ?? 0;
  const heapBytes = summary.totals.shallow_bytes;
  return (
    <section className="panel" id={sectionDomId("heap-histogram")} data-testid="heap-histogram">
      <h2>{t("heap.histogram.title")}</h2>
      <div className="heap-toolbar">
        <label className="gc-field">
          {t("heap.histogram.filter")}
          <input
            type="search"
            className="heap-filter"
            value={filter}
            placeholder={t("heap.histogram.filterPlaceholder")}
            data-testid="heap-filter"
            onChange={(e) => setFilter(e.target.value)}
          />
        </label>
        {page && (
          <span className="gc-hint" data-testid="heap-histogram-summary">
            {t("heap.histogram.summary", {
              total: formatCount(page.total),
              count: formatCount(page.count),
              shallow: formatBytes(page.shallow_bytes),
            })}
          </span>
        )}
      </div>
      {page && page.rows.length === 0 ? (
        <p className="empty" data-testid="heap-histogram-empty">
          {t("heap.histogram.empty")}
        </p>
      ) : (
        <div className="table-scroll">
          <table className="heap-table" data-testid="heap-histogram-table">
            <thead>
              <tr>
                <th className="num">{t("heap.col.pct")}</th>
                <SortHeader label={t("heap.col.shallow")} column="shallow" sort={sort} descending={descending} onSort={onSort} numeric />
                <SortHeader label={t("heap.col.objects")} column="count" sort={sort} descending={descending} onSort={onSort} numeric />
                <SortHeader label={t("heap.col.class")} column="name" sort={sort} descending={descending} onSort={onSort} />
                <th>{t("heap.col.kind")}</th>
              </tr>
            </thead>
            <tbody>
              {page?.rows.map((r) => (
                <tr key={`${r.kind}:${r.class_id}:${r.class_name}`}>
                  <td className="num heap-share">{formatShare(r.shallow_bytes, heapBytes)}</td>
                  <td className="num">{formatBytes(r.shallow_bytes)}</td>
                  <td className="num">{formatCount(r.count)}</td>
                  <td className="mono heap-class">{r.class_name}</td>
                  <td className="heap-kind">{t(`heap.kind.${r.kind}` as MessageKey)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {total > PAGE_SIZE && (
        <div className="heap-pager" data-testid="heap-pager">
          <button type="button" className="btn" disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - PAGE_SIZE))}>
            {t("heap.page.prev")}
          </button>
          <span className="gc-hint" data-testid="heap-page-status">
            {t("heap.page.status", {
              from: formatCount(offset + 1),
              to: formatCount(Math.min(offset + PAGE_SIZE, total)),
              total: formatCount(total),
            })}
          </span>
          <button
            type="button"
            className="btn"
            data-testid="heap-page-next"
            disabled={offset + PAGE_SIZE >= total}
            onClick={() => setOffset(offset + PAGE_SIZE)}
          >
            {t("heap.page.next")}
          </button>
        </div>
      )}
    </section>
  );
}

function Arrays({ summary }: { summary: HeapSummary }) {
  const { t } = useI18n();
  return (
    <section className="panel" id={sectionDomId("heap-arrays")} data-testid="heap-arrays">
      <h2>{t("heap.arrays.title")}</h2>
      <div className="table-scroll">
        <table className="heap-table">
          <thead>
            <tr>
              <th className="num">{t("heap.col.pct")}</th>
              <th className="num">{t("heap.col.shallow")}</th>
              <th className="num">{t("heap.col.length")}</th>
              <th>{t("heap.col.class")}</th>
              <th>{t("heap.col.object")}</th>
            </tr>
          </thead>
          <tbody>
            {summary.largest_arrays.map((a) => (
              <tr key={a.object_id}>
                <td className="num heap-share">{formatShare(a.shallow_bytes, summary.totals.shallow_bytes)}</td>
                <td className="num">{formatBytes(a.shallow_bytes)}</td>
                <td className="num">{formatCount(a.length)}</td>
                <td className="mono heap-class">{a.class_name}</td>
                <td className="mono">{formatObjectId(a.object_id)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

function Roots({ summary }: { summary: HeapSummary }) {
  const { t } = useI18n();
  const rows = [...summary.roots].sort((a, b) => b.count - a.count);
  return (
    <section className="panel" id={sectionDomId("heap-roots")} data-testid="heap-roots">
      <h2>{t("heap.roots.title")}</h2>
      <table className="heap-table heap-roots-table">
        <thead>
          <tr>
            <th className="num">{t("heap.col.count")}</th>
            <th>{t("heap.col.root")}</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((r) => (
            <tr key={r.kind}>
              <td className="num">{formatCount(r.count)}</td>
              <td className="mono">{r.kind}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </section>
  );
}

function objectLabel(r: ObjectRow): string {
  if (r.kind === "class" && r.label) return `class ${r.label}`;
  if (r.label != null) return `${r.class_name} "${r.label}"`;
  return r.class_name;
}

function RetainedTable({ analysis }: { analysis: HeapAnalysis }) {
  const { t } = useI18n();
  const [sort, setSort] = useState<RetainedSort>("retained");
  const [descending, setDescending] = useState(true);
  const [filter, setFilter] = useState("");
  const [query, setQueryFilter] = useState("");
  const [offset, setOffset] = useState(0);
  const [page, setPage] = useState<RetainedPage | null>(null);
  const backend = useHeapBackend();
  useEffect(() => {
    const id = window.setTimeout(() => {
      setQueryFilter(filter);
      setOffset(0);
    }, 200);
    return () => window.clearTimeout(id);
  }, [filter]);
  useEffect(() => {
    let cancelled = false;
    void backend.retained({ offset, limit: PAGE_SIZE, sort, descending, filter: query }).then((p) => {
      if (!cancelled) setPage(p);
    });
    return () => {
      cancelled = true;
    };
  }, [backend, offset, sort, descending, query, analysis]);
  const onSort = (c: RetainedSort) => {
    if (c === sort) setDescending((d) => !d);
    else {
      setSort(c);
      setDescending(c !== "name");
    }
    setOffset(0);
  };
  const header = (label: string, column: RetainedSort, numeric = false) => {
    const active = sort === column;
    return (
      <th className={numeric ? "num" : undefined} aria-sort={active ? (descending ? "descending" : "ascending") : "none"}>
        <button type="button" className="gc-sort" data-testid={`heap-retained-sort-${column}`} onClick={() => onSort(column)}>
          {label}
          {active ? (descending ? " ▾" : " ▴") : ""}
        </button>
      </th>
    );
  };
  const total = page?.total ?? 0;
  return (
    <section className="panel" id={sectionDomId("heap-retained")} data-testid="heap-retained">
      <h2>{t("heap.retained.title")}</h2>
      <p className="heap-note heap-note-top">{t("heap.retained.note")}</p>
      <div className="heap-toolbar">
        <label className="gc-field">
          {t("heap.histogram.filter")}
          <input
            type="search"
            className="heap-filter"
            value={filter}
            placeholder={t("heap.histogram.filterPlaceholder")}
            data-testid="heap-retained-filter"
            onChange={(e) => setFilter(e.target.value)}
          />
        </label>
      </div>
      <div className="table-scroll">
        <table className="heap-table" data-testid="heap-retained-table">
          <thead>
            <tr>
              <th className="num">{t("heap.col.pct")}</th>
              {header(t("heap.col.retained"), "retained", true)}
              {header(t("heap.col.shallow"), "shallow", true)}
              {header(t("heap.col.objects"), "count", true)}
              {header(t("heap.col.class"), "name")}
              <th>{t("heap.col.kind")}</th>
            </tr>
          </thead>
          <tbody>
            {page?.rows.map((r) => (
              <tr key={`${r.kind}:${r.class_name}`}>
                <td className="num heap-share">{formatShare(r.retained_bytes, analysis.total_bytes)}</td>
                <td className="num">{formatBytes(r.retained_bytes)}</td>
                <td className="num">{formatBytes(r.shallow_bytes)}</td>
                <td className="num">{formatCount(r.count)}</td>
                <td className="mono heap-class">{r.class_name}</td>
                <td className="heap-kind">{t(`heap.kind.${r.kind}` as MessageKey)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {total > PAGE_SIZE && (
        <div className="heap-pager">
          <button type="button" className="btn" disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - PAGE_SIZE))}>
            {t("heap.page.prev")}
          </button>
          <span className="gc-hint">
            {t("heap.page.status", {
              from: formatCount(offset + 1),
              to: formatCount(Math.min(offset + PAGE_SIZE, total)),
              total: formatCount(total),
            })}
          </span>
          <button type="button" className="btn" disabled={offset + PAGE_SIZE >= total} onClick={() => setOffset(offset + PAGE_SIZE)}>
            {t("heap.page.next")}
          </button>
        </div>
      )}
    </section>
  );
}

/** Loaded children of one dominator-tree node. */
type Loaded = Record<string, ObjectPage>;
const ROOT_KEY = "root";

function DominatorTree({ analysis, onPath }: { analysis: HeapAnalysis; onPath: (row: ObjectRow) => void }) {
  const { t } = useI18n();
  const [loaded, setLoaded] = useState<Loaded>({});
  const [open, setOpen] = useState<Record<number, boolean>>({});
  const backend = useHeapBackend();

  const load = useCallback(async (parent: number | null, more: boolean) => {
    const key = parent == null ? ROOT_KEY : String(parent);
    let offset = 0;
    setLoaded((prev) => {
      offset = more ? (prev[key]?.rows.length ?? 0) : 0;
      return prev;
    });
    const page = await backend.dominators(parent, offset, PAGE_SIZE);
    setLoaded((prev) => {
      const rows = more && prev[key] ? [...prev[key].rows, ...page.rows] : page.rows;
      return { ...prev, [key]: { total: page.total, rows } };
    });
  }, [backend]);

  useEffect(() => {
    setLoaded({});
    setOpen({});
    void load(null, false);
  }, [analysis, load]);

  const toggle = (row: ObjectRow) => {
    const isOpen = !open[row.index];
    setOpen((o) => ({ ...o, [row.index]: isOpen }));
    if (isOpen && !loaded[String(row.index)]) void load(row.index, false);
  };

  const renderLevel = (parent: number | null, depth: number): React.ReactNode[] => {
    const page = loaded[parent == null ? ROOT_KEY : String(parent)];
    if (!page) return [];
    const out: React.ReactNode[] = [];
    for (const r of page.rows) {
      out.push(
        <tr key={`n${r.index}`} data-testid={`heap-dom-row-${r.index}`}>
          <td className="num heap-share">{formatShare(r.retained_bytes, analysis.total_bytes)}</td>
          <td className="num">{formatBytes(r.retained_bytes)}</td>
          <td className="num">{formatBytes(r.shallow_bytes)}</td>
          <td className="num">{r.children > 0 ? formatCount(r.children) : ""}</td>
          <td className="heap-dom-object" style={{ paddingLeft: `${0.6 + depth * 1.1}rem` }}>
            <div className="heap-dom-object-line">
              {r.children > 0 && !backend.report ? (
                <button
                  type="button"
                  className="heap-expander"
                  aria-expanded={!!open[r.index]}
                  aria-label={t(open[r.index] ? "heap.dominators.collapse" : "heap.dominators.expand")}
                  data-testid={`heap-dom-expand-${r.index}`}
                  onClick={() => toggle(r)}
                >
                  {open[r.index] ? "▾" : "▸"}
                </button>
              ) : (
                <span className="heap-expander-spacer" />
              )}
              <span className="mono heap-class">{objectLabel(r)}</span>
              <span className="mono heap-object-id">{formatObjectId(r.object_id)}</span>
            </div>
          </td>
          <td>
            <button type="button" className="btn heap-path-btn" data-testid={`heap-path-${r.index}`} onClick={() => onPath(r)}>
              {t("heap.path.button")}
            </button>
          </td>
        </tr>,
      );
      if (open[r.index]) out.push(...renderLevel(r.index, depth + 1));
    }
    if (page.rows.length < page.total) {
      out.push(
        <tr key={`more${parent ?? "root"}`}>
          <td colSpan={4} />
          <td colSpan={2} style={{ paddingLeft: `${0.6 + depth * 1.1}rem` }}>
            <button type="button" className="btn heap-more" data-testid={`heap-dom-more-${parent ?? "root"}`} onClick={() => void load(parent, true)}>
              {t("heap.dominators.more", { count: formatCount(Math.min(PAGE_SIZE, page.total - page.rows.length)) })}
            </button>
          </td>
        </tr>,
      );
    }
    return out;
  };

  return (
    <section className="panel" id={sectionDomId("heap-dominators")} data-testid="heap-dominators">
      <h2>{t("heap.dominators.title")}</h2>
      <p className="heap-note heap-note-top">{t("heap.dominators.note")}</p>
      {backend.report && <p className="heap-note heap-note-top">{t("heap.report.dominators")}</p>}
      <div className="table-scroll">
        <table className="heap-table heap-dom-table" data-testid="heap-dom-table">
          <thead>
            <tr>
              <th className="num">{t("heap.col.pct")}</th>
              <th className="num">{t("heap.col.retained")}</th>
              <th className="num">{t("heap.col.shallow")}</th>
              <th className="num">#</th>
              <th>{t("heap.col.object")}</th>
              <th />
            </tr>
          </thead>
          <tbody>{renderLevel(null, 0)}</tbody>
        </table>
      </div>
    </section>
  );
}

/** Share of the heap and retained size: the leading columns of list rows. */
function Metrics({ bytes, total }: { bytes: number; total: number }) {
  return (
    <span className="heap-metrics">
      <span className="heap-metric-share">{formatShare(bytes, total)}</span>
      <span className="heap-metric-bytes">{formatBytes(bytes)}</span>
    </span>
  );
}

/** A path from a GC root, one indented line per reference; metrics on the left. */
function PathSteps({ steps, total, testId }: { steps: PathStep[]; total: number; testId?: string }) {
  const { t } = useI18n();
  return (
    <ol className="heap-path" data-testid={testId}>
      {steps.map((st, i) => (
        <li key={st.object.index}>
          <Metrics bytes={st.object.retained_bytes} total={total} />
          <span className="heap-path-hop" style={{ paddingLeft: `${Math.min(i, 14) * 0.9}rem` }}>
            {i === 0 ? (
              <span className="heap-root-tag">{t("heap.path.root", { kinds: st.root_kinds.join(", ") })}</span>
            ) : (
              <span className="mono heap-via">{st.via ?? "?"} →</span>
            )}{" "}
            <span className="mono heap-class">{objectLabel(st.object)}</span> <span className="mono heap-object-id">{formatObjectId(st.object.object_id)}</span>
          </span>
        </li>
      ))}
    </ol>
  );
}

function PathPanel({ target, analysis }: { target: ObjectRow | null; analysis: HeapAnalysis }) {
  const { t } = useI18n();
  const [steps, setSteps] = useState<PathStep[] | null | undefined>(undefined);
  const backend = useHeapBackend();
  useEffect(() => {
    if (!target) return;
    let cancelled = false;
    setSteps(undefined);
    void backend.path(target.index).then((s) => {
      if (!cancelled) setSteps(s);
    });
    return () => {
      cancelled = true;
    };
  }, [backend, target]);
  return (
    <section className="panel" id={sectionDomId("heap-path")} data-testid="heap-path-panel">
      <h2>{t("heap.path.title")}</h2>
      {!target ? (
        <p className="empty">{t("heap.path.empty")}</p>
      ) : steps === null ? (
        backend.report ? (
          <p className="empty" data-testid="heap-path-report">
            {t("heap.report.noPath")} <code>{`jblock <dump> --path ${formatObjectId(target.object_id)}`}</code>
          </p>
        ) : (
          <p className="empty" data-testid="heap-path-unreachable">
            {t("heap.path.unreachable")}
          </p>
        )
      ) : (
        <>
          {!analysis.random_access && <p className="heap-note heap-note-top">{t("heap.path.noNames")}</p>}
          {steps && <PathSteps steps={steps} total={analysis.total_bytes} testId="heap-path-steps" />}
        </>
      )}
    </section>
  );
}

function loaderLabel(loader: ObjectRef | null, bootstrap: string): string {
  return loader ? `${loader.class_name} ${formatObjectId(loader.object_id)}` : bootstrap;
}

/** A stack local: share and retained size first. */
function LocalItem({ local: l, total, onPath, held }: { local: LocalRow; total: number; onPath?: (row: ObjectRow) => void; held?: boolean }) {
  const { t } = useI18n();
  return (
    <li className={`heap-local${held ? " is-held" : ""}`} data-testid={`heap-local-${l.object.index}`} data-held={held || undefined}>
      <Metrics bytes={l.object.retained_bytes} total={total} />
      <span className="heap-kind">&lt;{t(`heap.local.${l.kind}` as MessageKey)}&gt;</span>{" "}
      <span className="mono heap-class">{objectLabel(l.object)}</span> <span className="mono heap-object-id">{formatObjectId(l.object.object_id)}</span>
      {held && <span className="heap-held-tag"> ◀ {t("heap.suspects.heldLocal")}</span>}
      {onPath && (
        <>
          {" "}
          <button type="button" className="btn heap-path-btn" onClick={() => onPath(l.object)}>
            {t("heap.path.button")}
          </button>
        </>
      )}
    </li>
  );
}

/** A thread's complete stack under a suspect; ▶ marks the frames holding it. */
function SuspectStackView({ stack: st, total, testId }: { stack: SuspectStack; total: number; testId: string }) {
  const { t } = useI18n();
  const labels = { native: t("heap.frame.native"), unknown: t("heap.frame.unknown") };
  const marked = new Set(st.marked);
  const held = new Set(st.held ?? []);
  return (
    <div className="heap-suspect-stack" data-testid={testId}>
      <p className="heap-suspect-stack-head">
        <strong>{t("heap.suspects.stack", { name: st.thread.name ?? "?" })}</strong>{" "}
        <span className="mono heap-object-id">{formatObjectId(st.thread.object_id)}</span>{" "}
        <span className="heap-kind">
          {t(`heap.suspects.stackReason.${st.reason}` as MessageKey)} · {t("heap.suspects.stackFrames", { count: st.frames.length })}
          {st.marked.length > 0 && <> · {t("heap.suspects.stackMarked", { count: st.marked.length })}</>}
        </span>
      </p>
      {st.frames.length === 0 ? (
        <p className="empty">{t("heap.threads.noFrames")}</p>
      ) : (
        <ol className="heap-frames heap-frames-full mono">
          {st.frames.map((f) => (
            <li key={f.depth} className={marked.has(f.depth) ? "is-marked" : undefined} data-marked={marked.has(f.depth) || undefined}>
              <span className="heap-frame-mark" aria-hidden="true">
                {marked.has(f.depth) ? "▶" : ""}
              </span>
              {f.frame ? `at ${f.frame.class_name}.${f.frame.method}(${frameLocation(f.frame, labels)})` : "?"}
              {f.locals.length > 0 && (
                <ul className="heap-locals">
                  {f.locals.map((l) => (
                    <LocalItem key={l.object.index} local={l} total={total} held={held.has(l.object.index)} />
                  ))}
                </ul>
              )}
            </li>
          ))}
        </ol>
      )}
      {st.other_locals.length > 0 && (
        <ul className="heap-locals">
          {st.other_locals.map((l) => (
            <LocalItem key={l.object.index} local={l} total={total} held />
          ))}
        </ul>
      )}
    </div>
  );
}

function SuspectCard({ suspect: s, number, total, onPath }: { suspect: LeakSuspect; number: number; total: number; onPath: (row: ObjectRow) => void }) {
  const { t } = useI18n();
  const labels = { native: t("heap.frame.native"), unknown: t("heap.frame.unknown") };
  const vars = {
    subject: objectLabel(s.subject),
    id: formatObjectId(s.subject.object_id),
    className: s.class_name,
    count: formatCount(s.count),
    loader: loaderLabel(s.loader, t("heap.suspects.bootstrap")),
    size: formatBytes(s.retained_bytes),
    share: formatShare(s.retained_bytes, total),
    name: s.thread?.thread.name ?? "?",
  };
  const acc = s.accumulation;
  const top = number <= FULL_STACK_SUSPECTS;
  return (
    <article className="heap-suspect" data-testid={`heap-suspect-${number}`}>
      <div className="heap-suspect-head">
        <div className="heap-suspect-metric" data-testid={`heap-suspect-${number}-share`}>
          <span className="heap-suspect-share">{formatShare(s.retained_bytes, total)}</span>
          <span className="heap-suspect-size">{formatBytes(s.retained_bytes)}</span>
        </div>
        <div className="heap-suspect-main">
          <h3>
            {t("heap.suspects.problem", { n: number })} <span className={`heap-suspect-kind is-${s.kind}`}>{t(`heap.suspects.kind.${s.kind}` as MessageKey)}</span>
          </h3>
          <p className="heap-suspect-text" data-testid={`heap-suspect-${number}-text`}>
            {t(`heap.suspects.desc.${s.kind}` as MessageKey, vars)}
            {acc &&
              " " +
                t(s.kind === "class" ? "heap.suspects.referencedFrom" : "heap.suspects.accumulated", {
                  object: objectLabel(acc),
                  id: formatObjectId(acc.object_id),
                  size: formatBytes(acc.retained_bytes),
                  share: formatShare(acc.retained_bytes, total),
                })}{" "}
            <button type="button" className="btn heap-path-btn" onClick={() => onPath(acc ?? s.subject)}>
              {t("heap.path.button")}
            </button>
          </p>
        </div>
      </div>
      {s.consumers.length > 0 && (
        <p className="heap-suspect-consumers">
          <span className="heap-kind">{t("heap.suspects.consumers")}</span>{" "}
          {s.consumers.map((c, i) => (
            <Fragment key={c.class_name}>
              {i > 0 && " · "}
              <strong>{formatBytes(c.shallow_bytes)}</strong> <span className="mono">{c.class_name}</span> ×{formatCount(c.objects)}
            </Fragment>
          ))}
        </p>
      )}
      {s.stacks.length > 0 ? (
        s.stacks.map((st, i) => <SuspectStackView key={st.thread.index} stack={st} total={total} testId={`heap-suspect-${number}-stack-${i}`} />)
      ) : s.thread && s.thread.frames.length > 0 ? (
        <>
          <p className="heap-note heap-note-top">{t("heap.suspects.frames")}</p>
          <ol className="heap-frames mono" data-testid={`heap-suspect-${number}-frames`}>
            {s.thread.frames.map((f) => (
              <li key={f.depth}>
                {f.frame ? `at ${f.frame.class_name}.${f.frame.method}(${frameLocation(f.frame, labels)})` : "?"}
                <ul className="heap-locals">
                  {f.locals.map((l) => (
                    <LocalItem key={l.object.index} local={l} total={total} />
                  ))}
                </ul>
              </li>
            ))}
          </ol>
        </>
      ) : (
        top && (
          <p className="heap-note heap-note-top" data-testid={`heap-suspect-${number}-nostack`}>
            {t("heap.suspects.noStack")}
          </p>
        )
      )}
      {s.members.length > 0 && (
        <details className="heap-suspect-members">
          <summary>{t("heap.suspects.members", { shown: s.members.length, count: formatCount(s.count) })}</summary>
          <ul className="heap-locals">
            {s.members.map((m) => (
              <li key={m.index} className="heap-local">
                <Metrics bytes={m.retained_bytes} total={total} />
                <span className="mono heap-class">{objectLabel(m)}</span> <span className="mono heap-object-id">{formatObjectId(m.object_id)}</span>{" "}
                <button type="button" className="btn heap-path-btn" onClick={() => onPath(m)}>
                  {t("heap.path.button")}
                </button>
              </li>
            ))}
          </ul>
        </details>
      )}
      {s.path.length > 0 && (
        <details className="heap-suspect-path" open={top}>
          <summary>{t(acc ? "heap.suspects.pathToAccumulation" : "heap.suspects.pathToSubject")}</summary>
          <PathSteps steps={s.path} total={total} testId={`heap-suspect-${number}-path`} />
        </details>
      )}
    </article>
  );
}

/** Leak Suspects (feat-099, MAT's FindLeaks): the first report block after the overview. */
function SuspectsPanel({ analysis, onPath }: { analysis: HeapAnalysis; onPath: (row: ObjectRow) => void }) {
  const { t } = useI18n();
  const [threshold, setThreshold] = useState(10);
  const [input, setInput] = useState("10");
  const [report, setReport] = useState<SuspectsReport | null>(null);
  const backend = useHeapBackend();
  useEffect(() => {
    let cancelled = false;
    setReport(null);
    void backend.suspects(threshold).then((r) => {
      if (!cancelled) setReport(r);
    });
    return () => {
      cancelled = true;
    };
  }, [backend, analysis, threshold]);
  const apply = (raw: string) => {
    const v = Math.round(Number(raw));
    if (Number.isFinite(v) && v >= 1 && v <= 100) setThreshold(v);
  };
  return (
    <section className="panel" id={sectionDomId("heap-suspects")} data-testid="heap-suspects">
      <div className="heap-suspects-head">
        <h2>{t("heap.suspects.title")}</h2>
        <label className="heap-suspects-threshold">
          {t("heap.suspects.threshold")}{" "}
          <input
            type="number"
            min={1}
            max={100}
            value={backend.report ? (report?.threshold_percent ?? input) : input}
            disabled={backend.report}
            data-testid="heap-suspects-threshold"
            onChange={(e) => setInput(e.target.value)}
            onBlur={(e) => apply(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") apply(input);
            }}
          />{" "}
          %
        </label>
      </div>
      {!report ? (
        <p className="empty">…</p>
      ) : report.suspects.length === 0 ? (
        <p className="empty" data-testid="heap-suspects-none">
          {t("heap.suspects.none", { p: report.threshold_percent, size: formatBytes(report.threshold_bytes) })}
        </p>
      ) : (
        <>
          <p className="heap-note heap-note-top">
            {t("heap.suspects.intro", { count: report.suspects.length, p: report.threshold_percent, size: formatBytes(report.threshold_bytes) })}{" "}
            {t("heap.suspects.fullStacks", { n: FULL_STACK_SUSPECTS })}
          </p>
          {report.suspects.map((s, i) => (
            <SuspectCard key={s.subject.index} suspect={s} number={i + 1} total={report.total_bytes} onPath={onPath} />
          ))}
        </>
      )}
    </section>
  );
}

const SEV_MARK: Record<string, string> = { critical: "⛔", warning: "⚠️", info: "ℹ️" };

/** `java.util.concurrent.ThreadPoolExecutor` → `ThreadPoolExecutor`. */
function simpleName(className: string): string {
  return className.slice(className.lastIndexOf(".") + 1);
}
const LIST_LIMIT = 20;

/** Thread leaks (feat-100): HT findings, name templates, executors, ThreadLocals. */
function ThreadLeaksPanel({ analysis, onPath }: { analysis: HeapAnalysis; onPath: (row: ObjectRow) => void }) {
  const { t } = useI18n();
  const [report, setReport] = useState<ThreadLeakReport | null>(null);
  const backend = useHeapBackend();
  const [orphanedOnly, setOrphanedOnly] = useState(false);
  const [allExecutors, setAllExecutors] = useState(false);
  useEffect(() => {
    let cancelled = false;
    setReport(null);
    void backend.threadLeaks().then((r) => {
      if (!cancelled) setReport(r);
    });
    return () => {
      cancelled = true;
    };
  }, [analysis, backend]);
  const executors = useMemo(() => (report ? report.executors.filter((e) => !orphanedOnly || e.orphaned) : []), [report, orphanedOnly]);
  const pathBtn = (row: ObjectRow) => (
    <button type="button" className="btn heap-path-btn" onClick={() => onPath(row)}>
      {t("heap.path.button")}
    </button>
  );
  if (!report) {
    return (
      <section className="panel" id={sectionDomId("heap-thread-leaks")} data-testid="heap-thread-leaks">
        <h2>{t("heap.leaks.title")}</h2>
        <p className="empty">…</p>
      </section>
    );
  }
  const tl = report.thread_locals;
  const orphaned = report.executors.filter((e) => e.orphaned).length;
  return (
    <section className="panel findings" id={sectionDomId("heap-thread-leaks")} data-testid="heap-thread-leaks">
      <h2>{t("heap.leaks.title")}</h2>
      <p className="heap-note heap-note-top">{t("heap.leaks.note")}</p>
      {!report.fields_read && <p className="heap-warning">{t("heap.leaks.noFields")}</p>}
      {report.findings.length === 0 ? (
        <div className="finding finding-ok" data-testid="heap-leaks-ok">
          <div className="finding-row">
            <strong>
              <span className="finding-ok-mark" aria-hidden="true">
                ✅
              </span>
              {t("heap.leaks.ok")}
            </strong>
          </div>
        </div>
      ) : (
        <ul className="findings-list">
          {report.findings.map((f, i) => {
            const text = threadLeakText(f, t as Translate);
            return (
              <li key={`${f.rule}-${i}`} className={`finding finding-${f.severity}`} data-testid={`heap-finding-${f.rule}`} data-severity={f.severity}>
                <div className="finding-row">
                  <strong>
                    <span className="gc-sev" aria-hidden="true">
                      {SEV_MARK[f.severity]}
                    </span>
                    <span className={`gc-sev-label gc-sev-${f.severity}`}>{t(`gc.sev.${f.severity}` as MessageKey)}</span>
                    {text.title}
                  </strong>
                  <span className="gc-finding-actions">
                    <span className="mono gc-rule-id">{f.rule}</span>
                  </span>
                </div>
                <p className="gc-finding-body">{text.body}</p>
                {f.threads.length > 0 && (
                  <p className="heap-leak-threads">
                    <span className="heap-kind">{t("heap.leaks.threadsLabel")}</span>
                    <span className="mono">{f.threads.join(", ")}</span>
                  </p>
                )}
                <p className="gc-finding-fix">
                  <span className="gc-finding-fix-label">{t("gc.findings.fixLabel")}</span>
                  {text.fix}
                </p>
              </li>
            );
          })}
        </ul>
      )}

      {report.templates.length > 0 && (
        <>
          <h3>{t("heap.leaks.templates")}</h3>
          <div className="table-scroll">
            <table className="heap-table" data-testid="heap-leak-templates">
              <thead>
                <tr>
                  <th className="num">{t("heap.col.pct")}</th>
                  <th className="num">{t("heap.col.retained")}</th>
                  <th className="num">{t("heap.leaks.colThreads")}</th>
                  <th className="num">{t("heap.leaks.colIdle")}</th>
                  <th className="num">{t("heap.leaks.colPools")}</th>
                  <th className="num">{t("heap.leaks.colExecutors")}</th>
                  <th className="num">{t("heap.leaks.colOrphaned")}</th>
                  <th>{t("heap.leaks.colTemplate")}</th>
                </tr>
              </thead>
              <tbody>
                {report.templates.slice(0, LIST_LIMIT).map((g) => (
                  <tr key={g.template} title={g.samples.join(", ")}>
                    <td className="num heap-share">{formatShare(g.retained_bytes, analysis.total_bytes)}</td>
                    <td className="num">{formatBytes(g.retained_bytes)}</td>
                    <td className="num">{formatCount(g.threads)}</td>
                    <td className="num">{formatCount(g.idle)}</td>
                    <td className="num">{formatCount(g.first_numbers)}</td>
                    <td className="num">{formatCount(g.executors)}</td>
                    <td className="num">{g.orphaned_executors > 0 ? <strong>{formatCount(g.orphaned_executors)}</strong> : 0}</td>
                    <td className="mono heap-class">{g.template}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}

      {report.executors.length > 0 && (
        <>
          <div className="heap-suspects-head">
            <h3>{t("heap.leaks.executors", { count: formatCount(report.executors.length), orphaned: formatCount(orphaned) })}</h3>
            <label className="gc-toggle">
              <input type="checkbox" checked={orphanedOnly} data-testid="heap-leak-orphaned-only" onChange={(e) => setOrphanedOnly(e.target.checked)} />
              {t("heap.leaks.orphanedOnly")}
            </label>
          </div>
          <div className="table-scroll">
            <table className="heap-table" data-testid="heap-leak-executors">
              <thead>
                <tr>
                  <th className="num">{t("heap.col.retained")}</th>
                  <th>{t("heap.leaks.colKind")}</th>
                  <th>{t("heap.leaks.colExecutor")}</th>
                  <th>{t("heap.leaks.colWorkers")}</th>
                  <th>{t("heap.leaks.colFactory")}</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {(allExecutors ? executors : executors.slice(0, LIST_LIMIT)).map((e) => (
                  <tr key={e.executor.index} data-testid={`heap-leak-executor-${e.executor.index}`} data-orphaned={e.orphaned}>
                    <td className="num">{formatBytes(e.workers_retained_bytes)}</td>
                    <td>
                      {t(`heap.leaks.kind.${e.kind}` as MessageKey)}
                      {e.orphaned && <span className="heap-suspect-kind"> {t("heap.leaks.orphaned")}</span>}
                    </td>
                    <td className="mono heap-class" title={e.executor.class_name}>
                      {simpleName(e.executor.class_name)} <span className="heap-object-id">{formatObjectId(e.executor.object_id)}</span>
                    </td>
                    <td className="mono">
                      {e.worker_names.join(", ")}
                      {e.workers > e.worker_names.length && ` … (${formatCount(e.workers)})`}
                    </td>
                    <td className="mono heap-class" title={e.thread_factory ?? undefined}>
                      {e.thread_factory ? simpleName(e.thread_factory) : "—"}
                    </td>
                    <td>{pathBtn(e.executor)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {!allExecutors && executors.length > LIST_LIMIT && (
            <button type="button" className="btn heap-more" onClick={() => setAllExecutors(true)}>
              {t("heap.leaks.showAll", { count: formatCount(executors.length) })}
            </button>
          )}
        </>
      )}

      {tl.entries > 0 && (
        <>
          <h3>
            {t("heap.leaks.threadLocals", {
              entries: formatCount(tl.entries),
              bytes: formatBytes(tl.retained_bytes),
              threads: formatCount(tl.threads.length),
              stale: formatCount(tl.stale_entries),
              staleBytes: formatBytes(tl.stale_bytes),
            })}
          </h3>
          <div className="table-scroll">
            <table className="heap-table" data-testid="heap-leak-threadlocals">
              <thead>
                <tr>
                  <th className="num">{t("heap.col.retained")}</th>
                  <th className="num">{t("heap.leaks.colValues")}</th>
                  <th className="num">{t("heap.leaks.colThreads")}</th>
                  <th>{t("heap.leaks.colKey")}</th>
                  <th>{t("heap.leaks.colValueClass")}</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {tl.keys.slice(0, LIST_LIMIT).map((k, i) => (
                  <tr key={k.key?.index ?? `stale-${i}`} className={k.key ? undefined : "heap-leak-stale"}>
                    <td className="num">{formatBytes(k.retained_bytes)}</td>
                    <td className="num">{formatCount(k.entries)}</td>
                    <td className="num">{formatCount(k.threads)}</td>
                    <td className="mono heap-class">
                      {k.key ? (
                        <>
                          {k.key.class_name} <span className="heap-object-id">{formatObjectId(k.key.object_id)}</span>
                        </>
                      ) : (
                        <strong>{t("heap.leaks.staleKey")}</strong>
                      )}
                    </td>
                    <td className="mono heap-class">{k.value_class ?? "—"}</td>
                    <td>{k.key && pathBtn(k.key)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
    </section>
  );
}

type ThreadSort = "retained" | "name" | "state" | "max-local";

function stateLabel(s: ThreadRow["state"]): string {
  return s ? s.replace("-", "_").toUpperCase() : "—";
}

function ThreadDetailsView({ index, total, onPath }: { index: number; total: number; onPath: (row: ObjectRow) => void }) {
  const { t } = useI18n();
  const [details, setDetails] = useState<ThreadDetails | null | undefined>(undefined);
  const backend = useHeapBackend();
  useEffect(() => {
    let cancelled = false;
    void backend.threadDetails(index).then((d) => {
      if (!cancelled) setDetails(d);
    });
    return () => {
      cancelled = true;
    };
  }, [backend, index]);
  if (details === undefined) return <p className="empty">…</p>;
  if (details === null) return <p className="empty">{t("heap.report.noFrames")}</p>;
  const labels = { native: t("heap.frame.native"), unknown: t("heap.frame.unknown") };
  const local = (l: LocalRow, i: number) => <LocalItem key={`${l.object.index}-${i}`} local={l} total={total} onPath={onPath} />;
  return (
    <div className="heap-thread-details" data-testid={`heap-thread-details-${index}`}>
      {details.frames.length === 0 && <p className="empty">{t("heap.threads.noFrames")}</p>}
      <ol className="heap-frames mono">
        {details.frames.map((f) => (
          <li key={f.depth}>
            {f.frame ? `at ${f.frame.class_name}.${f.frame.method}(${frameLocation(f.frame, labels)})` : "?"}
            {f.locals.length > 0 && <ul className="heap-locals">{f.locals.map(local)}</ul>}
          </li>
        ))}
      </ol>
      {details.other_locals.length > 0 && (
        <>
          <p className="heap-note heap-note-top">{t("heap.threads.otherLocals")}</p>
          <ul className="heap-locals">{details.other_locals.map(local)}</ul>
        </>
      )}
    </div>
  );
}

/** Thread overview (feat-098, MAT's Thread Overview); rows expand into frames with locals. */
function ThreadTable({ analysis, onPath }: { analysis: HeapAnalysis; onPath: (row: ObjectRow) => void }) {
  const { t } = useI18n();
  const [rows, setRows] = useState<ThreadRow[] | null>(null);
  const [sort, setSort] = useState<ThreadSort>("retained");
  const [descending, setDescending] = useState(true);
  const [filter, setFilter] = useState("");
  const [offset, setOffset] = useState(0);
  const [open, setOpen] = useState<Record<number, boolean>>({});
  const backend = useHeapBackend();
  useEffect(() => {
    let cancelled = false;
    setRows(null);
    setOpen({});
    void backend.threads().then((r) => {
      if (!cancelled) setRows(r);
    });
    return () => {
      cancelled = true;
    };
  }, [analysis, backend]);
  const shown = useMemo(() => {
    const needle = filter.trim().toLowerCase();
    const list = (rows ?? []).filter((r) => !needle || (r.name ?? "").toLowerCase().includes(needle));
    const key = (r: ThreadRow): number | string =>
      sort === "retained" ? r.retained_bytes : sort === "max-local" ? r.max_local_retained : sort === "state" ? stateLabel(r.state) : (r.name ?? "");
    list.sort((a, b) => {
      const ka = key(a);
      const kb = key(b);
      const c = ka < kb ? -1 : ka > kb ? 1 : 0;
      return descending ? -c : c;
    });
    return list;
  }, [rows, sort, descending, filter]);
  useEffect(() => setOffset(0), [filter, sort, descending]);
  const header = (label: string, column: ThreadSort, numeric = false) => {
    const active = sort === column;
    return (
      <th className={numeric ? "num" : undefined} aria-sort={active ? (descending ? "descending" : "ascending") : "none"}>
        <button
          type="button"
          className="gc-sort"
          data-testid={`heap-threads-sort-${column}`}
          onClick={() => {
            if (active) setDescending((d) => !d);
            else {
              setSort(column);
              setDescending(column === "retained" || column === "max-local");
            }
          }}
        >
          {label}
          {active ? (descending ? " ▾" : " ▴") : ""}
        </button>
      </th>
    );
  };
  const page = shown.slice(offset, offset + PAGE_SIZE);
  return (
    <>
      <div className="heap-toolbar">
        <label className="gc-field">
          {t("heap.histogram.filter")}
          <input
            type="search"
            className="heap-filter"
            value={filter}
            placeholder={t("heap.threads.filterPlaceholder")}
            data-testid="heap-threads-filter"
            onChange={(e) => setFilter(e.target.value)}
          />
        </label>
        {rows && <span className="gc-hint">{t("heap.threads.summaryLine", { count: formatCount(shown.length) })}</span>}
      </div>
      <div className="table-scroll">
        <table className="heap-table heap-thread-table" data-testid="heap-thread-table">
          <thead>
            <tr>
              <th className="num">{t("heap.col.pct")}</th>
              {header(t("heap.col.retained"), "retained", true)}
              {header(t("heap.threads.colMaxLocal"), "max-local", true)}
              <th className="num">{t("heap.col.shallow")}</th>
              {header(t("heap.threads.colName"), "name")}
              {header(t("heap.threads.colState"), "state")}
              <th className="num">{t("heap.threads.colFrames")}</th>
              <th>{t("heap.threads.colLoader")}</th>
            </tr>
          </thead>
          <tbody>
            {page.map((r) => (
              <Fragment key={r.index}>
                <tr data-testid={`heap-thread-row-${r.index}`}>
                  <td className="num heap-share">{formatShare(r.retained_bytes, analysis.total_bytes)}</td>
                  <td className="num">{formatBytes(r.retained_bytes)}</td>
                  <td className="num">{r.max_local_retained > 0 ? formatBytes(r.max_local_retained) : "—"}</td>
                  <td className="num">{formatBytes(r.shallow_bytes)}</td>
                  <td className="heap-dom-object">
                    <div className="heap-dom-object-line">
                      <button
                        type="button"
                        className="heap-expander"
                        aria-expanded={!!open[r.index]}
                        aria-label={t(open[r.index] ? "heap.dominators.collapse" : "heap.dominators.expand")}
                        data-testid={`heap-thread-expand-${r.index}`}
                        onClick={() => setOpen((o) => ({ ...o, [r.index]: !o[r.index] }))}
                      >
                        {open[r.index] ? "▾" : "▸"}
                      </button>
                      <span className="heap-class">{r.name ?? "?"}</span>
                      {r.daemon && <span className="heap-kind">{t("heap.threads.daemon")}</span>}
                      {r.serial == null && (
                        <span className="heap-kind" title={t("heap.threads.noRoot")}>
                          ⓘ
                        </span>
                      )}
                    </div>
                  </td>
                  <td className="mono">{stateLabel(r.state)}</td>
                  <td className="num">{r.frames}</td>
                  <td className="mono heap-class">{r.context_loader?.class_name ?? "—"}</td>
                </tr>
                {open[r.index] && (
                  <tr>
                    <td colSpan={8}>
                      <ThreadDetailsView index={r.index} total={analysis.total_bytes} onPath={onPath} />
                    </td>
                  </tr>
                )}
              </Fragment>
            ))}
          </tbody>
        </table>
      </div>
      {shown.length > PAGE_SIZE && (
        <div className="heap-pager">
          <button type="button" className="btn" disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - PAGE_SIZE))}>
            {t("heap.page.prev")}
          </button>
          <span className="gc-hint">
            {t("heap.page.status", {
              from: formatCount(offset + 1),
              to: formatCount(Math.min(offset + PAGE_SIZE, shown.length)),
              total: formatCount(shown.length),
            })}
          </span>
          <button type="button" className="btn" disabled={offset + PAGE_SIZE >= shown.length} onClick={() => setOffset(offset + PAGE_SIZE)}>
            {t("heap.page.next")}
          </button>
        </div>
      )}
    </>
  );
}

function ThreadItem({ thread, name }: { thread: HeapThread; name?: string }) {
  const { t } = useI18n();
  const labels = { native: t("heap.frame.native"), unknown: t("heap.frame.unknown") };
  const top = thread.frames[0];
  return (
    <details className="heap-thread" data-testid={`heap-thread-${thread.serial}`}>
      <summary>
        <strong>
          {name ? t("heap.threads.named", { name, serial: thread.serial }) : t("heap.threads.thread", { serial: thread.serial })}
        </strong>
        <span className="heap-thread-meta">
          {t("heap.threads.meta", {
            id: formatObjectId(thread.object_id),
            frames: thread.frames.length,
            locals: thread.local_roots,
          })}
        </span>
        {top && (
          <span className="mono heap-thread-top">
            {top.class_name}.{top.method}
          </span>
        )}
      </summary>
      {thread.frames.length === 0 ? (
        <p className="empty">{t("heap.threads.noStack")}</p>
      ) : (
        <ol className="heap-frames mono">
          {thread.frames.map((f, i) => (
            <li key={i}>
              at {f.class_name}.{f.method}({frameLocation(f, labels)})
            </li>
          ))}
        </ol>
      )}
    </details>
  );
}

export default function HeapResults(props: Props) {
  const { summary, analysis } = props;
  const { t } = useI18n();
  const [navCollapsed, setNavCollapsed] = useState(() => readNavCollapsed());
  const sections = useMemo(() => heapReportSections({ analyzed: !!analysis }), [analysis]);
  const [activeSection, setActiveSection] = useActiveSection(sections, summary);
  const [pathTarget, setPathTarget] = useState<ObjectRow | null>(null);
  useEffect(() => setPathTarget(null), [analysis]);
  const onPath = (row: ObjectRow) => {
    setPathTarget(row);
    window.setTimeout(() => document.getElementById(sectionDomId("heap-path"))?.scrollIntoView({ behavior: "smooth", block: "start" }), 0);
  };

  const jumpToSection = (domId: string) => {
    const parsed = parseSectionId(domId);
    if (parsed) setActiveSection(parsed);
    document.getElementById(domId)?.scrollIntoView({ behavior: "smooth", block: "start" });
    if (typeof history !== "undefined" && history.replaceState) history.replaceState(null, "", `#${domId}`);
  };

  const toggleNav = () =>
    setNavCollapsed((prev) => {
      storeNavCollapsed(!prev);
      return !prev;
    });

  return (
    <HeapBackendContext.Provider value={props.report?.backend ?? workerBackend}>
    <div className="heap-results" data-testid="heap-results">
      <div className={`results-shell${navCollapsed ? " is-nav-collapsed" : ""}`}>
        <ReportNav
          sections={sections}
          collapsed={navCollapsed}
          onToggle={toggleNav}
          activeId={activeSection}
          onNavigate={jumpToSection}
        />
        <main className="results">
          <Overview {...props} />
          {analysis && <SuspectsPanel analysis={analysis} onPath={onPath} />}
          <Histogram summary={summary} />
          {analysis && (
            <>
              <RetainedTable analysis={analysis} />
              <DominatorTree analysis={analysis} onPath={onPath} />
              <PathPanel target={pathTarget} analysis={analysis} />
            </>
          )}
          <Arrays summary={summary} />
          <Roots summary={summary} />
          <section className="panel" id={sectionDomId("heap-threads")} data-testid="heap-threads">
            <h2>
              {t("heap.threads.title")} · {summary.threads.length}
            </h2>
            {analysis ? (
              <ThreadTable analysis={analysis} onPath={onPath} />
            ) : (
              <div className="heap-thread-list">
                {summary.threads.map((th) => (
                  <ThreadItem key={th.serial} thread={th} />
                ))}
              </div>
            )}
          </section>
          {analysis && <ThreadLeaksPanel analysis={analysis} onPath={onPath} />}
        </main>
      </div>
    </div>
    </HeapBackendContext.Provider>
  );
}

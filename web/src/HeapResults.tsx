import { useEffect, useMemo, useState } from "react";
import { useActiveSection } from "./activeSection";
import { formatWall } from "./gcFormat";
import { heapHistogram } from "./heapAnalyzer";
import { formatBytes, formatCount, formatObjectId, formatShare, frameLocation } from "./heapFormat";
import type { HeapSummary, HeapThread, HistogramPage, HistogramSort } from "./heapTypes";
import { useI18n, type MessageKey } from "./i18n";
import ReportNav from "./ReportNav";
import { heapReportSections, parseSectionId, readNavCollapsed, sectionDomId, storeNavCollapsed } from "./reportNav";

interface Props {
  summary: HeapSummary;
  name: string;
}

const PAGE_SIZE = 50;
const VERSION_LABEL: Record<HeapSummary["version"], string> = { v101: "1.0.1", v102: "1.0.2", v103: "1.0.3 (Android)" };

function Overview({ summary, name }: Props) {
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
    void heapHistogram({ offset, limit: PAGE_SIZE, sort, descending, filter: query }).then((p) => {
      if (!cancelled) setPage(p);
    });
    return () => {
      cancelled = true;
    };
  }, [offset, sort, descending, query, summary]);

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
                <SortHeader label={t("heap.col.class")} column="name" sort={sort} descending={descending} onSort={onSort} />
                <th>{t("heap.col.kind")}</th>
                <SortHeader label={t("heap.col.objects")} column="count" sort={sort} descending={descending} onSort={onSort} numeric />
                <SortHeader label={t("heap.col.shallow")} column="shallow" sort={sort} descending={descending} onSort={onSort} numeric />
                <th className="num">{t("heap.col.pct")}</th>
              </tr>
            </thead>
            <tbody>
              {page?.rows.map((r) => (
                <tr key={`${r.kind}:${r.class_id}:${r.class_name}`}>
                  <td className="mono heap-class">{r.class_name}</td>
                  <td className="heap-kind">{t(`heap.kind.${r.kind}` as MessageKey)}</td>
                  <td className="num">{formatCount(r.count)}</td>
                  <td className="num">{formatBytes(r.shallow_bytes)}</td>
                  <td className="num">{formatShare(r.shallow_bytes, heapBytes)}</td>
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
              <th>{t("heap.col.class")}</th>
              <th className="num">{t("heap.col.length")}</th>
              <th className="num">{t("heap.col.shallow")}</th>
              <th className="num">{t("heap.col.pct")}</th>
              <th>{t("heap.col.object")}</th>
            </tr>
          </thead>
          <tbody>
            {summary.largest_arrays.map((a) => (
              <tr key={a.object_id}>
                <td className="mono heap-class">{a.class_name}</td>
                <td className="num">{formatCount(a.length)}</td>
                <td className="num">{formatBytes(a.shallow_bytes)}</td>
                <td className="num">{formatShare(a.shallow_bytes, summary.totals.shallow_bytes)}</td>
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
            <th>{t("heap.col.root")}</th>
            <th className="num">{t("heap.col.count")}</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((r) => (
            <tr key={r.kind}>
              <td className="mono">{r.kind}</td>
              <td className="num">{formatCount(r.count)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </section>
  );
}

function ThreadItem({ thread }: { thread: HeapThread }) {
  const { t } = useI18n();
  const labels = { native: t("heap.frame.native"), unknown: t("heap.frame.unknown") };
  const top = thread.frames[0];
  return (
    <details className="heap-thread" data-testid={`heap-thread-${thread.serial}`}>
      <summary>
        <strong>{t("heap.threads.thread", { serial: thread.serial })}</strong>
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

export default function HeapResults({ summary, name }: Props) {
  const { t } = useI18n();
  const [navCollapsed, setNavCollapsed] = useState(() => readNavCollapsed());
  const sections = useMemo(() => heapReportSections(), []);
  const [activeSection, setActiveSection] = useActiveSection(sections, summary);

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
          <Overview summary={summary} name={name} />
          <Histogram summary={summary} />
          <Arrays summary={summary} />
          <Roots summary={summary} />
          <section className="panel" id={sectionDomId("heap-threads")} data-testid="heap-threads">
            <h2>
              {t("heap.threads.title")} · {summary.threads.length}
            </h2>
            <div className="heap-thread-list">
              {summary.threads.map((th) => (
                <ThreadItem key={th.serial} thread={th} />
              ))}
            </div>
          </section>
        </main>
      </div>
    </div>
  );
}

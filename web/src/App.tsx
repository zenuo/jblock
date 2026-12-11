import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { gcRegroup, importTexts, isWasmReady, preloadWasm } from "./analyzer";
import {
  CLIPBOARD_DUMP_NAME,
  clipboardTextIsEmpty,
  isEditablePasteTarget,
  queryClipboardReadState,
  readSystemClipboard,
  shouldAutoReadClipboard,
  stripBom,
  textFromClipboardData,
} from "./clipboardImport";
import { exportHtml } from "./export";
import GcResults from "./GcResults";
import type { GcReport, GroupingMode } from "./gcTypes";
import GitHubLink from "./GitHubLink";
import {
  analyzeHeap,
  canUseWasm64,
  cancelHeap,
  HEAP_WASM64_AVAILABLE,
  HeapCancelled,
  HeapWorkerCrashed,
  openHeapDump,
  type HeapPhase,
} from "./heapAnalyzer";
import { chooseHeapEngine, suggestWasm64, supportsMemory64, wasm64Budget, type HeapEngine } from "./heapEngine";
import { formatBytes } from "./heapFormat";
import HeapResults from "./HeapResults";
import { parseHeapReport, reportCommand, type HeapBackend } from "./heapReport";
import type { HeapAnalysis, HeapSummary } from "./heapTypes";
import HelpModal, { HelpButton } from "./HelpModal";
import { useI18n } from "./i18n";
import {
  appendItems,
  asFile,
  displayName,
  filesFromEntries,
  readImportBatch,
  splitHeapFiles,
  type EntryLike,
  type FileLike,
  type ImportItem,
} from "./importFiles";
import LanguageMenu from "./LanguageMenu";
import PasteDumpModal from "./PasteDumpModal";
import Results from "./Results";
import { SAMPLE_DUMP } from "./sampleDump";
import sampleHeapUrl from "./sampleHeap.hprof.gz?url";
import SampleMenu, { type SampleKind } from "./SampleMenu";
import { sha256Hex } from "./sha256";
import type { Analysis, MultiDumpAnalysis, PatternHit } from "./types";

type BusyPhase = "wasm" | "analyzing" | "heap";
type View = "thread" | "gc" | "heap";

/** Folder picker attribute that React does not type. */
const FOLDER_INPUT_PROPS = { webkitdirectory: "", directory: "" } as Record<string, string>;

function mergeCrossPatterns(dump: Analysis, cross: PatternHit[]): Analysis {
  if (cross.length === 0) return dump;
  return { ...dump, patterns: [...cross, ...dump.patterns] };
}

export default function App() {
  const { t, locale } = useI18n();
  const [series, setSeries] = useState<MultiDumpAnalysis | null>(null);
  const [dumpNames, setDumpNames] = useState<string[]>([]);
  const [dumpDigests, setDumpDigests] = useState<string[]>([]);
  const [selectedDump, setSelectedDump] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [busyPhase, setBusyPhase] = useState<BusyPhase | null>(null);
  const [wasmReady, setWasmReady] = useState(() => isWasmReady());
  const fileInputRef = useRef<HTMLInputElement>(null);
  const busy = busyPhase !== null;

  // feat-074: the current import batch (kept for "Add files"), GC session report and view.
  const [items, setItems] = useState<ImportItem[]>([]);
  const [gcReport, setGcReport] = useState<GcReport | null>(null);
  const [gcNames, setGcNames] = useState<string[]>([]);
  const [gcRegrouping, setGcRegrouping] = useState(false);
  const [unknownNames, setUnknownNames] = useState<string[]>([]);
  const [skippedNames, setSkippedNames] = useState<string[]>([]);
  const [view, setView] = useState<View>("thread");

  // feat-090: one heap dump at a time, analyzed in its own worker.
  const [heapSummary, setHeapSummary] = useState<HeapSummary | null>(null);
  const [heapName, setHeapName] = useState("");
  const [heapProgress, setHeapProgress] = useState<{ done: number; total: number; phase: HeapPhase } | null>(null);
  const [heapAnalysis, setHeapAnalysis] = useState<HeapAnalysis | null>(null);
  // feat-095: the file stays around so it can be re-read with the 64-bit engine.
  const [heapFile, setHeapFile] = useState<FileLike | null>(null);
  const [heapEngine, setHeapEngine] = useState<HeapEngine>("wasm32");
  const [heapAnalysisError, setHeapAnalysisError] = useState<string | null>(null);
  const [heapNotOpened, setHeapNotOpened] = useState<string[]>([]);
  // feat-102: a heap report of the jblock CLI instead of a dump analyzed here.
  const [heapReport, setHeapReport] = useState<{ backend: HeapBackend; generator: string } | null>(null);
  /** Name of the dump being read, for the CLI command offered when the worker dies. */
  const heapNameRef = useRef("heap.hprof");

  const [helpOpen, setHelpOpen] = useState(false);
  const [pasteOpen, setPasteOpen] = useState(false);
  const pasteOpenRef = useRef(false);
  const helpOpenRef = useRef(false);
  const busyRef = useRef(false);

  const analysis = useMemo(() => {
    if (!series || series.dumps.length === 0) return null;
    const idx = Math.min(selectedDump, series.dumps.length - 1);
    return mergeCrossPatterns(series.dumps[idx], series.cross_patterns);
  }, [series, selectedDump]);

  const hasResults = analysis !== null || gcReport !== null || heapSummary !== null;
  const views = useMemo(() => {
    const v: View[] = [];
    if (analysis) v.push("thread");
    if (gcReport) v.push("gc");
    if (heapSummary) v.push("heap");
    return v;
  }, [analysis, gcReport, heapSummary]);
  const currentView: View | null = views.includes(view) ? view : (views[0] ?? null);
  const showGc = currentView === "gc";
  const showHeap = currentView === "heap";
  const showThread = currentView === "thread";

  const sourceName = useMemo(() => {
    if (dumpNames.length === 0) return "";
    if (dumpNames.length === 1) return dumpNames[0];
    const idx = Math.min(selectedDump, dumpNames.length - 1);
    return `${dumpNames[idx]} (+${dumpNames.length - 1})`;
  }, [dumpNames, selectedDump]);

  const selectedDumpName = useMemo(() => {
    if (dumpNames.length === 0) return "";
    return dumpNames[Math.min(selectedDump, dumpNames.length - 1)] ?? "";
  }, [dumpNames, selectedDump]);

  const selectedDigest = useMemo(() => {
    if (dumpDigests.length === 0) return "";
    return dumpDigests[Math.min(selectedDump, dumpDigests.length - 1)] ?? "";
  }, [dumpDigests, selectedDump]);

  useEffect(() => {
    let cancelled = false;
    void preloadWasm()
      .then(() => {
        if (!cancelled) setWasmReady(true);
      })
      .catch((e) => {
        if (!cancelled) {
          const msg = e instanceof Error ? e.message : String(e);
          setError(t("app.wasmLoadFailed", { error: msg }));
        }
      });
    return () => {
      cancelled = true;
    };
  }, [t]);

  const closeHelp = useCallback(() => setHelpOpen(false), []);
  const openHelp = useCallback(() => setHelpOpen(true), []);
  const closePaste = useCallback(() => setPasteOpen(false), []);

  const clearHeap = useCallback(() => {
    setHeapSummary(null);
    setHeapReport(null);
    setHeapName("");
    setHeapNotOpened([]);
    setHeapAnalysis(null);
    setHeapAnalysisError(null);
  }, []);

  const onHeapProgress = useCallback((done: number, total: number, phase: HeapPhase) => setHeapProgress({ done, total, phase }), []);

  /** Errors of the heap worker: a dead worker takes the session (and summary) with it. */
  const heapFailure = useCallback(
    (e: unknown): boolean => {
      if (e instanceof HeapCancelled) {
        clearHeap();
        return true;
      }
      if (e instanceof HeapWorkerCrashed) {
        clearHeap();
        setError(`${t("heap.crashed")} ${t("heap.analysis.reportHint")} ${reportCommand(heapNameRef.current)}`);
        return true;
      }
      return false;
    },
    [clearHeap, t],
  );

  const runImport = useCallback(
    async (batch: ImportItem[], skipped: string[] = [], opts: { keepHeap?: boolean } = {}) => {
      if (!opts.keepHeap) clearHeap();
      if (batch.length === 0) {
        if (skipped.length > 0) setSkippedNames(skipped);
        return;
      }
      setError(null);
      setBusyPhase(isWasmReady() || wasmReady ? "analyzing" : "wasm");
      try {
        if (!isWasmReady()) {
          setBusyPhase("wasm");
          await preloadWasm();
          setWasmReady(true);
        }
        setBusyPhase("analyzing");
        // Yield so the overlay paints before posting work to the analyze worker.
        await new Promise<void>((resolve) => {
          window.setTimeout(resolve, 0);
        });
        const result = await importTexts(batch, "auto");
        const threadBatch = result.threadItems.map((i) => batch[i]);
        const digests = await Promise.all(threadBatch.map((i) => sha256Hex(i.text)));
        setItems(batch);
        setSeries(result.thread);
        setDumpNames(threadBatch.map((i) => i.name));
        setDumpDigests(digests);
        setSelectedDump(result.thread ? result.thread.dumps.length - 1 : 0);
        setGcReport(result.gc);
        setGcNames(result.gcItems.map((i) => batch[i].name));
        setUnknownNames(
          result.kinds.flatMap((k, i) =>
            !k.thread_dump && !k.gc_log && !result.threadItems.includes(i) ? [batch[i].name] : [],
          ),
        );
        setSkippedNames(skipped);
        setView(result.thread ? "thread" : "gc");
      } catch (e) {
        setError(e instanceof Error ? e.message : String(e));
        setSeries(null);
        setDumpNames([]);
        setDumpDigests([]);
        setGcReport(null);
        setGcNames([]);
      } finally {
        setBusyPhase(null);
      }
    },
    [wasmReady, clearHeap],
  );

  const clearTextResults = useCallback(() => {
    setItems([]);
    setSeries(null);
    setDumpNames([]);
    setDumpDigests([]);
    setGcReport(null);
    setGcNames([]);
    setUnknownNames([]);
    setSkippedNames([]);
  }, []);

  /** Stream one heap dump through the heap worker (feat-090), then analyze it (feat-094). */
  const runHeap = useCallback(
    async (file: FileLike, notOpened: string[], force: HeapEngine | null = null) => {
      const real = asFile(file);
      if (!real) return;
      setError(null);
      heapNameRef.current = displayName(file);
      // Opening replaces the worker's session, so the old summary goes too.
      clearHeap();
      // `?heapEngine=wasm32|wasm64` forces an engine (tests); else pick by size (feat-095).
      const param = new URLSearchParams(window.location.search).get("heapEngine");
      const head = new Uint8Array(await real.slice(0, 2).arrayBuffer());
      const engine = chooseHeapEngine({
        fileSize: real.size,
        gzip: head[0] === 0x1f && head[1] === 0x8b,
        memory64: supportsMemory64(),
        available64: HEAP_WASM64_AVAILABLE,
        force: force ?? (param === "wasm32" || param === "wasm64" ? param : null),
      });
      setHeapFile(file);
      setHeapEngine(engine);
      setHeapProgress({ done: 0, total: real.size, phase: "summary" });
      setBusyPhase("heap");
      try {
        let summary: HeapSummary;
        try {
          summary = await openHeapDump(real, engine, onHeapProgress);
        } catch (e) {
          if (!heapFailure(e)) setError(t("heap.failed", { error: e instanceof Error ? e.message : String(e) }));
          return;
        }
        // `?heapBudget=<bytes>` lowers the 32-bit budget (tests of the degrade / 64-bit paths).
        const override = Number(new URLSearchParams(window.location.search).get("heapBudget"));
        if (engine === "wasm32" && override > 0 && override < summary.budget) summary = { ...summary, budget: override };
        // The wasm64 limit depends on the browser (Chromium 15 GiB, others 12 GiB).
        if (engine === "wasm64") summary = { ...summary, budget: wasm64Budget(navigator.userAgent) };
        setHeapSummary(summary);
        setHeapName(displayName(file));
        setHeapNotOpened(notOpened);
        setView("heap");
        // Dominator analysis only when the estimate fits this build (D21).
        if (summary.totals.objects > 0 && summary.estimate.peak_bytes <= summary.budget) {
          try {
            setHeapAnalysis(await analyzeHeap(false, onHeapProgress));
          } catch (e) {
            if (!heapFailure(e)) setHeapAnalysisError(e instanceof Error ? e.message : String(e));
          }
        }
      } finally {
        setHeapProgress(null);
        setBusyPhase(null);
      }
    },
    [clearHeap, heapFailure, onHeapProgress, t],
  );

  /** Open a heap report of the jblock CLI (feat-102): no worker, the report's rows. */
  const openHeapReport = useCallback(
    async (file: FileLike, notOpened: string[]) => {
      setError(null);
      cancelHeap();
      clearHeap();
      const report = parseHeapReport(await file.text());
      if (!report) {
        setError(t("heap.report.invalid", { name: displayName(file) }));
        return;
      }
      setHeapSummary(report.summary);
      setHeapAnalysis(report.analysis);
      setHeapName(displayName(file));
      setHeapNotOpened(notOpened);
      setHeapFile(null);
      setHeapReport({ backend: report.backend, generator: report.generator });
      setView("heap");
    },
    [clearHeap, t],
  );

  /** Re-run the dominator tree with another unreachable-objects setting (U3). */
  const reanalyzeHeap = useCallback(
    async (keepUnreachable: boolean) => {
      setBusyPhase("heap");
      setHeapProgress({ done: 0, total: 1, phase: "dominators" });
      try {
        setHeapAnalysis(await analyzeHeap(keepUnreachable, onHeapProgress));
        setHeapAnalysisError(null);
      } catch (e) {
        if (!heapFailure(e)) setHeapAnalysisError(e instanceof Error ? e.message : String(e));
      } finally {
        setHeapProgress(null);
        setBusyPhase(null);
      }
    },
    [heapFailure, onHeapProgress],
  );

  const onRegroup = useCallback(async (mode: GroupingMode) => {
    setGcRegrouping(true);
    try {
      setGcReport(await gcRegroup(mode));
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setGcRegrouping(false);
    }
  }, []);

  const onFiles = useCallback(
    async (fileList: FileList | FileLike[], opts: { append?: boolean } = {}) => {
      const files = Array.from(fileList as ArrayLike<FileLike>);
      if (files.length === 0) return;
      setError(null);
      // Show loading before reading large files (file.text() can stall the UI).
      setBusyPhase(isWasmReady() || wasmReady ? "analyzing" : "wasm");
      await new Promise<void>((resolve) => {
        requestAnimationFrame(() => resolve());
      });
      try {
        // Heap dumps are binary and huge: detect them first and stream them in
        // the heap worker; never read them as text (feat-090).
        const { heap, reports, rest } = await splitHeapFiles(files);
        if (rest.length > 0) {
          const batch = await readImportBatch(rest);
          const next = opts.append ? appendItems(items, batch.items) : batch.items;
          await runImport(next, batch.skipped, { keepHeap: opts.append || heap.length + reports.length > 0 });
          // After runImport, which clears errors when it starts.
          if (batch.gzipFailed.length > 0) {
            setError(t("app.gzipUnsupported", { names: batch.gzipFailed.join(", ") }));
          }
        } else if (!opts.append) {
          clearTextResults();
        }
        // One heap view at a time: a dump wins over a report.
        const notOpened = [...heap, ...reports].slice(1).map(displayName);
        if (heap.length > 0) {
          await runHeap(heap[0], notOpened);
        } else if (reports.length > 0) {
          await openHeapReport(reports[0], notOpened);
        }
      } catch (e) {
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        setBusyPhase(null);
      }
    },
    [items, runImport, runHeap, openHeapReport, clearTextResults, wasmReady, t],
  );

  const analyzeClipboardText = useCallback(
    (raw: string) => {
      const text = stripBom(raw);
      if (clipboardTextIsEmpty(text)) {
        setError(t("app.clipboardEmpty"));
        return;
      }
      setPasteOpen(false);
      void runImport([{ text, name: CLIPBOARD_DUMP_NAME }]);
    },
    [runImport, t],
  );

  const onPasteClipboard = useCallback(async () => {
    if (busy) return;
    setError(null);
    // Do not call readText() while clipboard-read is "prompt": Chrome then
    // shows a tiny native "Paste" chip, and our dialog only appears next click.
    const state = await queryClipboardReadState(navigator.permissions);
    if (shouldAutoReadClipboard(state)) {
      const result = await readSystemClipboard(navigator.clipboard);
      if (result.ok) {
        analyzeClipboardText(result.text);
        return;
      }
    }
    setPasteOpen(true);
  }, [analyzeClipboardText, busy]);

  useEffect(() => {
    pasteOpenRef.current = pasteOpen;
  }, [pasteOpen]);

  useEffect(() => {
    helpOpenRef.current = helpOpen;
  }, [helpOpen]);

  useEffect(() => {
    busyRef.current = busy;
  }, [busy]);

  useEffect(() => {
    const onPaste = (e: ClipboardEvent) => {
      if (busyRef.current || helpOpenRef.current || pasteOpenRef.current) return;
      if (isEditablePasteTarget(e.target as Element | null)) return;
      const files = e.clipboardData?.files;
      if (files && files.length > 0) {
        e.preventDefault();
        void onFiles(files);
        return;
      }
      const data = e.clipboardData;
      const text = textFromClipboardData(
        data ? (type) => data.getData(type) : null,
      );
      if (clipboardTextIsEmpty(text)) return;
      e.preventDefault();
      analyzeClipboardText(text);
    };
    window.addEventListener("paste", onPaste);
    return () => window.removeEventListener("paste", onPaste);
  }, [analyzeClipboardText, onFiles]);

  const [dragging, setDragging] = useState(false);

  const onDrop = useCallback(
    (e: React.DragEvent) => {
      e.preventDefault();
      setDragging(false);
      // Dropped folders are only reachable through the entries API.
      const entries = Array.from(e.dataTransfer.items ?? [])
        .map((item) => item.webkitGetAsEntry?.() as EntryLike | null)
        .filter((entry): entry is EntryLike => entry != null);
      if (entries.some((entry) => entry.isDirectory)) {
        void filesFromEntries(entries).then((files) => onFiles(files));
        return;
      }
      const list = e.dataTransfer.files;
      if (list && list.length > 0) {
        void onFiles(list);
        return;
      }
      const text = e.dataTransfer.getData("text/plain");
      if (!clipboardTextIsEmpty(text)) analyzeClipboardText(text);
    },
    [analyzeClipboardText, onFiles],
  );

  const onDragOver = useCallback((e: React.DragEvent) => {
    e.preventDefault();
    setDragging(true);
  }, []);

  const onDragLeave = useCallback((e: React.DragEvent) => {
    if (e.currentTarget === e.target) setDragging(false);
  }, []);

  const chooseDumpControl = (
    <label
      className={`btn primary${busy ? " disabled" : ""}`}
      data-testid="choose-dump"
    >
      {t("app.chooseDump")}
      <input
        ref={fileInputRef}
        type="file"
        multiple
        accept=".txt,.log,.tdump,.dump,.hprof,.gz,text/plain"
        hidden
        disabled={busy}
        onChange={(e) => {
          const list = e.target.files;
          if (list && list.length > 0) void onFiles(list);
          e.target.value = "";
        }}
      />
    </label>
  );

  const loadSample = useCallback(
    async (kind: SampleKind) => {
      if (kind === "thread") {
        await runImport([{ text: SAMPLE_DUMP, name: "sample.txt" }]);
      } else if (kind === "gc") {
        const m = await import("./sampleGc.log?raw");
        await runImport([{ text: m.default, name: "sample-g1-gc.log" }]);
      } else {
        try {
          const res = await fetch(sampleHeapUrl);
          if (!res.ok) throw new Error(`${res.status} ${res.statusText}`);
          await onFiles([new File([await res.blob()], "sample-heap.hprof.gz")]);
        } catch (e) {
          setError(e instanceof Error ? e.message : String(e));
        }
      }
    },
    [runImport, onFiles],
  );

  const sampleControl = <SampleMenu disabled={busy} onPick={(kind) => void loadSample(kind)} />;

  const chooseFolderControl = (
    <label
      className={`btn${busy ? " disabled" : ""}`}
      data-testid="choose-folder"
    >
      {t("app.chooseFolder")}
      <input
        type="file"
        multiple
        hidden
        disabled={busy}
        {...FOLDER_INPUT_PROPS}
        onChange={(e) => {
          const list = e.target.files;
          if (list && list.length > 0) void onFiles(list);
          e.target.value = "";
        }}
      />
    </label>
  );

  const addFilesControl = (
    <label
      className={`btn${busy ? " disabled" : ""}`}
      data-testid="add-files"
      title={t("app.addFilesHint")}
    >
      {t("app.addFiles")}
      <input
        type="file"
        multiple
        hidden
        disabled={busy}
        onChange={(e) => {
          const list = e.target.files;
          if (list && list.length > 0) void onFiles(list, { append: true });
          e.target.value = "";
        }}
      />
    </label>
  );

  const pasteClipboardControl = (
    <button
      type="button"
      className="btn"
      data-testid="paste-clipboard"
      title={t("app.pasteClipboardHint")}
      onClick={() => void onPasteClipboard()}
      disabled={busy}
    >
      {t("app.pasteClipboard")}
    </button>
  );

  return (
    <div
      className={`app${dragging ? " dragging" : ""}${hasResults ? " has-results" : ""}`}
      onDrop={onDrop}
      onDragOver={onDragOver}
      onDragLeave={onDragLeave}
    >
      {dragging && <div className="drop-overlay">{t("app.dropOverlay")}</div>}
      {busyPhase && (
        <div
          className="loading-overlay"
          role="status"
          aria-live="polite"
          data-testid="loading-overlay"
        >
          <div className={`loading-card${busyPhase === "heap" ? " has-progress" : ""}`}>
            <div className="loading-card-row">
              <div className="spinner" aria-hidden="true" />
              <p data-testid="loading-text">
                {busyPhase === "heap" && heapProgress
                  ? heapProgress.phase === "dominators"
                    ? t("heap.phase.dominators")
                    : t(
                        heapProgress.phase === "index"
                          ? "heap.phase.index"
                          : heapProgress.phase === "link"
                            ? "heap.phase.link"
                            : "heap.progress",
                        { done: formatBytes(heapProgress.done), total: formatBytes(heapProgress.total) },
                      )
                  : busyPhase === "wasm"
                    ? t("app.loadingWasm")
                    : t("app.analyzing")}
              </p>
            </div>
            {busyPhase === "heap" && heapProgress && (
              <>
                <div
                  hidden={heapProgress.phase === "dominators"}
                  className="loading-progress"
                  role="progressbar"
                  aria-valuemin={0}
                  aria-valuemax={100}
                  aria-valuenow={Math.round((100 * heapProgress.done) / Math.max(heapProgress.total, 1))}
                  data-testid="heap-progress"
                >
                  <span style={{ width: `${(100 * heapProgress.done) / Math.max(heapProgress.total, 1)}%` }} />
                </div>
                <button type="button" className="btn" data-testid="heap-cancel" onClick={() => cancelHeap()}>
                  {t("heap.cancel")}
                </button>
              </>
            )}
          </div>
        </div>
      )}

      <header className="app-header">
        <div className="app-header-row">
          <a className="brand" href="#top" onClick={(e) => e.preventDefault()}>
            <img
              className="brand-mark"
              src={`${import.meta.env.BASE_URL}favicon.svg`}
              width={18}
              height={18}
              alt=""
              aria-hidden="true"
            />
            <span className="brand-name">jblock</span>
          </a>
          {hasResults && (
            <section
              className="workspace-toolbar controls"
              data-testid="workspace-toolbar"
              aria-label={t("home.toolbarLabel")}
            >
              {chooseDumpControl}
              {addFilesControl}
              {chooseFolderControl}
              {pasteClipboardControl}
              {showThread && analysis && (
                <button
                  type="button"
                  className="btn"
                  onClick={() =>
                    exportHtml(analysis, sourceName, t, locale, selectedDigest)
                  }
                  disabled={busy}
                >
                  {t("app.exportHtml")}
                </button>
              )}
              {showThread && selectedDumpName && (
                <span
                  className="dump-filename"
                  data-testid="dump-filename"
                  title={
                    selectedDigest
                      ? t("app.sha256", { hash: selectedDigest })
                      : undefined
                  }
                >
                  <span>{selectedDumpName}</span>
                </span>
              )}
            </section>
          )}
          <div className="header-actions">
            <LanguageMenu />
            <HelpButton onClick={openHelp} />
            <GitHubLink />
          </div>
        </div>
      </header>

      <section
        className={`home-intro${hasResults ? " is-collapsed" : ""}`}
        data-testid="home-intro"
        aria-hidden={hasResults}
      >
        <div className="home-intro-inner">
          <p className="home-kicker">{t("home.kicker")}</p>
          <h1 className="home-title">
            <span className="home-title-brand">jblock</span>
            <span className="home-title-rest">{t("home.title")}</span>
          </h1>
          <p className="home-lead">{t("home.lead")}</p>
          <p className="home-privacy">{t("home.privacy")}</p>

          {!hasResults && (
            <div className="home-cta controls" data-testid="home-cta">
              {chooseDumpControl}
              {chooseFolderControl}
              {pasteClipboardControl}
              {sampleControl}
            </div>
          )}

          <ul className="home-points" aria-label={t("home.pointsLabel")}>
            <li>{t("home.pointLocal")}</li>
            <li>{t("home.pointFormats")}</li>
          </ul>
        </div>
      </section>


      {views.length > 1 && (
        <div
          className="segmented view-switch"
          role="radiogroup"
          aria-label={t("app.viewSwitch")}
          data-testid="view-switch"
        >
          {views.map((v) => (
            <button
              key={v}
              type="button"
              role="radio"
              aria-checked={currentView === v}
              className={`segmented-option${currentView === v ? " active" : ""}`}
              data-testid={`view-${v}`}
              onClick={() => setView(v)}
            >
              {v === "thread"
                ? t("app.viewThreads", { count: series?.dumps.length ?? 0 })
                : v === "gc"
                  ? t("app.viewGc", { count: gcNames.length })
                  : t("app.viewHeap")}
            </button>
          ))}
        </div>
      )}

      {(unknownNames.length > 0 || skippedNames.length > 0 || heapNotOpened.length > 0) && (
        <div className="import-warnings" data-testid="import-warnings">
          {heapNotOpened.length > 0 && (
            <p className="import-warning" data-testid="import-heap-not-opened">
              {t("app.heapOnlyOne", { names: heapNotOpened.join(", ") })}
            </p>
          )}
          {unknownNames.length > 0 && (
            <p className="import-warning" data-testid="import-unrecognized">
              {t("app.unrecognized", {
                count: unknownNames.length,
                names: unknownNames.join(", "),
              })}
            </p>
          )}
          {skippedNames.length > 0 && (
            <p className="import-warning" data-testid="import-skipped">
              {t("app.skippedBinary", {
                count: skippedNames.length,
                names: skippedNames.join(", "),
              })}
            </p>
          )}
        </div>
      )}

      {showThread && series && series.dumps.length > 1 && (
        <section
          className="dump-series"
          data-testid="dump-series"
          aria-label={t("app.dumpSeries")}
        >
          <span className="dump-series-label">{t("app.dumpSeries")}</span>
          <div className="dump-series-chips">
            {series.dumps.map((d, i) => (
              <button
                key={`${dumpNames[i] ?? i}-${i}`}
                type="button"
                className={`dump-chip${selectedDump === i ? " active" : ""}`}
                data-testid={`dump-chip-${i}`}
                onClick={() => setSelectedDump(i)}
              >
                {t("app.dumpChip", {
                  name: dumpNames[i] ?? `dump-${i + 1}`,
                  count: d.total_threads,
                })}
              </button>
            ))}
          </div>
        </section>
      )}

      {error && (
        <p className="error" role="alert">
          {t("app.errorPrefix")}: {error}
        </p>
      )}

      {showGc && gcReport && (
        <GcResults
          key={gcNames.join("\n")}
          report={gcReport}
          names={gcNames}
          onRegroup={(mode) => void onRegroup(mode)}
          busy={busy || gcRegrouping}
        />
      )}

      {showHeap && heapSummary && (
        <HeapResults
          key={heapName}
          summary={heapSummary}
          name={heapName}
          analysis={heapAnalysis}
          analysisError={heapAnalysisError}
          onReanalyze={heapReport ? undefined : (keep) => void reanalyzeHeap(keep)}
          busy={busy}
          engine={heapEngine}
          report={heapReport}
          onUseWasm64={
            heapFile &&
            suggestWasm64({
              engine: heapEngine,
              peak: heapSummary.estimate.peak_bytes,
              budget: heapSummary.budget,
              budget64: wasm64Budget(navigator.userAgent),
              can64: canUseWasm64(),
            })
              ? () => void runHeap(heapFile, heapNotOpened, "wasm64")
              : undefined
          }
        />
      )}

      {showThread && analysis && (
        <Results
          key={`${selectedDumpName}:${selectedDigest || selectedDump}`}
          analysis={analysis}
        />
      )}

      {helpOpen && <HelpModal onClose={closeHelp} />}
      {pasteOpen && (
        <PasteDumpModal
          onClose={closePaste}
          onAnalyze={analyzeClipboardText}
        />
      )}
    </div>
  );
}

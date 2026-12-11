#!/usr/bin/env node
/**
 * End-to-end verification for every entry in feature_list.json.
 *
 * Runs cargo tests (filtered by feature), static source/fixture checks, and
 * optional web gates. Writes machine-readable results to harness/e2e-results.json.
 *
 * Usage:
 *   node scripts/e2e-features.mjs
 *   node scripts/e2e-features.mjs --skip-web
 *   node scripts/e2e-features.mjs --cargo-only
 */
import { spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  readFileSync,
  writeFileSync,
  readdirSync,
  statSync,
} from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, "..");
const OUT_DIR = path.join(ROOT, "harness");
const OUT_FILE = path.join(OUT_DIR, "e2e-results.json");

const args = new Set(process.argv.slice(2));
const SKIP_WEB = args.has("--skip-web");
const CARGO_ONLY = args.has("--cargo-only");

function readText(rel) {
  return readFileSync(path.join(ROOT, rel), "utf8");
}

function fileExists(rel) {
  return existsSync(path.join(ROOT, rel));
}

function fileNonEmpty(rel, minBytes = 32) {
  const p = path.join(ROOT, rel);
  if (!existsSync(p)) return false;
  try {
    return statSync(p).size >= minBytes;
  } catch {
    return false;
  }
}

function dirHasFiles(rel, min = 1) {
  const p = path.join(ROOT, rel);
  if (!existsSync(p)) return false;
  try {
    return readdirSync(p).filter((n) => !n.startsWith(".")).length >= min;
  } catch {
    return false;
  }
}

function contains(rel, needle) {
  if (!fileExists(rel)) return false;
  return readText(rel).includes(needle);
}

function containsAll(rel, needles) {
  if (!fileExists(rel)) return false;
  const text = readText(rel);
  return needles.every((n) => text.includes(n));
}

function anyContains(rels, needle) {
  return rels.some((rel) => contains(rel, needle));
}

/** @type {Record<string, { cargo?: string[], static?: (() => {ok:boolean, detail:string})[] }>} */
const FEATURE_CHECKS = {
  "feat-001": {
    cargo: [],
    static: [
      () => ({
        ok: fileExists("init.sh") && fileExists("Cargo.toml") && fileExists("web/package.json"),
        detail: "init.sh + Cargo.toml + web/package.json",
      }),
      () => ({
        ok: contains("init.sh", "cargo test") && contains("init.sh", "typecheck"),
        detail: "init.sh runs cargo test and web typecheck",
      }),
    ],
  },
  "feat-002": {
    cargo: ["detects_jstack_format", "detects_mxbean_format", "counts_stack_depth"],
    static: [
      () => ({
        ok: contains("src/parser.rs", "fn analyze("),
        detail: "parser analyze() exists",
      }),
    ],
  },
  "feat-003": {
    cargo: ["groups_states", "detects_lock_contention"],
    static: [
      () => ({
        ok: contains("src/parser.rs", "blocked_edges"),
        detail: "blocked_edges in Analysis",
      }),
    ],
  },
  "feat-004": {
    cargo: [],
    static: [
      () => ({
        ok:
          (contains("web/src/analyzer.ts", "analyzeDump") ||
            contains("web/src/analyze.worker.ts", "analyzeDump")) &&
          contains("web/src/App.tsx", "analyze"),
        detail: "web analyzer + App wire analyzeDump (worker or main)",
      }),
      () => ({
        ok: contains("web/src/Results.tsx", "state") || contains("web/src/App.tsx", "Results"),
        detail: "Results rendering present",
      }),
    ],
  },
  "feat-005": {
    cargo: [
      "detects_two_thread_deadlock",
      "no_false_deadlock_on_simple_contention",
      "parses_real_world_deadlock_dump",
    ],
    static: [
      () => ({
        ok: contains("web/src/App.tsx", "onDrop") && contains("src/parser.rs", "detect_deadlocks"),
        detail: "drag-drop + detect_deadlocks",
      }),
      () => ({
        ok: fileNonEmpty("tests/fixtures/deadlock_real_jstack.txt", 200),
        detail: "real-world deadlock fixture",
      }),
    ],
  },
  "feat-006": {
    cargo: [],
    static: [
      () => ({
        ok: contains("web/src/export.ts", "exportHtml") && !contains("web/src/export.ts", "exportPdf"),
        detail: "exportHtml only (PDF removed)",
      }),
      () => ({
        ok: !contains("web/package.json", "pdf-lib") && !contains("web/src/export.ts", "pdf-lib"),
        detail: "pdf-lib dependency removed",
      }),
      () => ({
        ok: contains("web/src/export.ts", 'class="app report"') && contains("web/src/index.css", ".app.report .app-header"),
        detail: "HTML export header not sticky",
      }),
    ],
  },
  "feat-007": {
    cargo: ["parses_scenario_aliases"],
    static: [
      () => ({
        ok: fileExists("src/codegen.rs") && fileExists("examples/gen_java.rs"),
        detail: "codegen.rs + gen_java example",
      }),
      () => ({
        ok: contains("web/src/codegen.ts", "generateJava") || contains("web/src/codegen.ts", "Scenario"),
        detail: "frontend codegen present",
      }),
    ],
  },
  "feat-008": {
    cargo: ["detects_java_version_support"],
    static: [
      () => ({
        ok: dirHasFiles("tests/fixtures/java-versions", 8),
        detail: "java-versions fixtures present",
      }),
      () => ({
        ok: fileExists("tests/fixtures/java-versions/FORMAT_DIFFS.md"),
        detail: "FORMAT_DIFFS.md",
      }),
    ],
  },
  "feat-009": {
    cargo: [
      "detects_mxbean_format_lock_contentions",
      "detects_mxbean_format_lock_contentions_real_world",
    ],
    static: [
      () => ({
        ok: fileNonEmpty("tests/fixtures/mxbean_real_contention.txt", 200),
        detail: "mxbean real contention fixture",
      }),
    ],
  },
  "feat-010": {
    cargo: ["detects_two_thread_deadlock"],
    static: [
      () => ({
        ok: contains("src/parser.rs", "deadlocks") && anyContains(["web/src/Results.tsx", "web/src/App.tsx", "web/src/export.ts"], "deadlock"),
        detail: "deadlocks in parser + UI/export",
      }),
    ],
  },
  "feat-011": {
    cargo: [],
    static: [
      () => ({
        ok: contains("web/src/codegen.ts", "generateJava") || contains("web/src/codegen.ts", "classNameFor"),
        detail: "TS codegen module",
      }),
      () => ({
        ok: contains("src/lib.rs", 'cfg(not(target_arch = "wasm32"))') || contains("src/lib.rs", "cfg(not(target_arch"),
        detail: "Rust codegen gated out of WASM",
      }),
      () => ({
        ok: !contains("web/src/analyzer.ts", "generateJava") || contains("web/src/analyzer.ts", 'from "./codegen"'),
        detail: "analyzer does not pull wasm generateJava",
      }),
    ],
  },
  "feat-012": {
    cargo: [],
    static: [
      () => ({
        ok:
          contains("web/src/App.tsx", "HelpButton") ||
          contains("web/src/App.tsx", "open-help") ||
          contains("web/src/HelpModal.tsx", "help-modal"),
        detail: "help modal entry in App (replaces codegen modal)",
      }),
    ],
  },
  "feat-013": {
    cargo: [],
    static: [
      () => ({
        ok: contains("web/src/analysisUi.ts", "buildFindings"),
        detail: "buildFindings",
      }),
      () => ({
        ok: contains("web/src/Results.tsx", "buildFindings") || contains("web/src/Results.tsx", "findings"),
        detail: "findings panel in Results",
      }),
    ],
  },
  "feat-014": {
    cargo: [],
    static: [
      () => ({
        ok: contains("web/src/analysisUi.ts", "aggregateContention"),
        detail: "aggregateContention",
      }),
    ],
  },
  "feat-015": {
    cargo: [],
    static: [
      () => ({
        ok: contains("web/src/Results.tsx", "filter") || contains("web/src/Results.tsx", "sort"),
        detail: "thread filter/sort UI",
      }),
      () => ({
        ok:
          contains("web/src/analysisUi.ts", "applySortClick") &&
          contains("web/src/Results.tsx", "e.shiftKey") &&
          contains("web/src/Results.tsx", "threads.sortHint"),
        detail: "thread table multi-column sort via Shift-click",
      }),
      () => ({
        ok:
          contains("web/src/Results.tsx", 'useState<StateFilter>("ALL")') &&
          !contains("web/src/Results.tsx", 'hasBlocked ? "BLOCKED"'),
        detail: "thread state filter defaults to ALL (not auto-BLOCKED)",
      }),
      () => {
        const r = run("node", [
          "--experimental-strip-types",
          "--no-warnings",
          "scripts/test-sort-threads.mjs",
        ]);
        return {
          ok: r.status === 0,
          detail:
            r.status === 0
              ? "sortThreads id + multi-column order"
              : `sortThreads tests failed: ${(r.stderr || r.stdout).slice(0, 400)}`,
        };
      },
    ],
  },
  "feat-016": {
    cargo: ["captures_top_stack_frames"],
    static: [
      () => ({
        ok: contains("src/parser.rs", "stack") && contains("web/src/Results.tsx", "waiting"),
        detail: "stack frames + waiting_on UI",
      }),
      () => ({
        ok:
          contains("web/src/Results.tsx", "showWaitingOn") &&
          contains("web/src/export.ts", "showWaitingOn") &&
          contains("web/src/analysisUi.ts", "threadHasWaitingOn"),
        detail: "hide waiting_on column when every visible row is blank",
      }),
    ],
  },
  "feat-017": {
    cargo: [],
    static: [
      () => ({
        ok: contains("web/src/Results.tsx", "scroll") || contains("web/src/Results.tsx", "highlight") || contains("web/src/Results.tsx", "jump"),
        detail: "jump/highlight thread row",
      }),
    ],
  },
  "feat-018": {
    cargo: [],
    static: [
      () => ({
        ok: contains("web/src/analysisUi.ts", "isJvmNoise"),
        detail: "isJvmNoise helper",
      }),
      () => ({
        ok: contains("web/src/Results.tsx", "hideNoise") || contains("web/src/Results.tsx", "JVM"),
        detail: "hide JVM noise toggle",
      }),
    ],
  },
  "feat-019": {
    cargo: [],
    static: [
      () => ({
        ok: contains("web/src/analysisUi.ts", "clusterByStack"),
        detail: "clusterByStack",
      }),
      () => ({
        ok:
          contains("web/src/index.css", ".stack-preview") &&
          contains("web/src/index.css", "overflow-wrap: anywhere") &&
          contains("web/src/index.css", ".cluster-item"),
        detail: "stack/cluster frames wrap (no horizontal overflow)",
      }),
    ],
  },
  "feat-020": {
    cargo: [],
    static: [
      () => ({
        ok: fileExists(".github/workflows/ci.yml"),
        detail: "ci.yml present",
      }),
      () => ({
        ok: contains(".github/workflows/ci.yml", "cargo test") && contains(".github/workflows/ci.yml", "pages"),
        detail: "CI runs cargo test + Pages deploy",
      }),
    ],
  },
  "feat-021": {
    cargo: [],
    static: [
      () => ({
        ok: contains("web/src/analyzer.ts", "preloadWasm") && contains("web/src/analyzer.ts", "isWasmReady"),
        detail: "preloadWasm + isWasmReady",
      }),
      () => ({
        ok: contains("web/src/App.tsx", "loading") || contains("web/src/App.tsx", "preloadWasm"),
        detail: "loading UI / preload on mount",
      }),
    ],
  },
  "feat-050": {
    cargo: [],
    static: [
      () => ({
        ok:
          fileExists("web/src/analyze.worker.ts") &&
          contains("web/src/analyze.worker.ts", "analyzeDump") &&
          contains("web/src/analyze.worker.ts", "analyzeDumps"),
        detail: "analyze.worker.ts owns WASM analyzeDump/analyzeDumps",
      }),
      () => ({
        ok:
          contains("web/src/analyzer.ts", "new Worker") &&
          contains("web/src/analyzer.ts", "analyze.worker") &&
          contains("web/src/analyzer.ts", "postMessage"),
        detail: "main-thread analyzer RPC via Worker",
      }),
      () => ({
        ok:
          !contains("web/src/analyzer.ts", 'from "./wasm/jblock"') &&
          contains("web/src/analyze.worker.ts", 'from "./wasm/jblock"'),
        detail: "WASM imported only inside the worker",
      }),
      () => ({
        ok:
          contains("web/src/App.tsx", "setBusyPhase") &&
          contains("web/src/App.tsx", "requestAnimationFrame"),
        detail: "loading overlay before file.text() for large dumps",
      }),
    ],
  },
  "feat-022": {
    cargo: [],
    static: [
      () => ({
        ok: fileExists("web/src/i18n/locales/en.ts") && fileExists("web/src/i18n/locales/zh.ts"),
        detail: "en + zh locales",
      }),
      () => ({
        ok: contains("web/src/i18n/index.ts", "detectBrowserLocale"),
        detail: "detectBrowserLocale in i18n/index.ts",
      }),
    ],
  },
  "feat-023": {
    cargo: [],
    static: [
      () => ({
        ok: fileExists("web/src/PatternLegendModal.tsx"),
        detail: "PatternLegendModal.tsx",
      }),
      () => ({
        ok: contains("web/src/analysisUi.ts", "actors") || contains("web/src/Results.tsx", "PatternLegendModal"),
        detail: "legend wired from findings",
      }),
      () => ({
        ok: !contains('web/src/PatternLegendModal.tsx', 'thread: "W1"') &&
          !contains('web/src/PatternLegendModal.tsx', 'thread: "W2"'),
        detail: "no synthetic W1/W2 legend placeholders",
      }),
      () => ({
        ok: contains("web/src/PatternLegendModal.tsx", 'stroke="#ef4444"') &&
          contains("web/src/index.css", "swatch-waiter"),
        detail: "waiter diagram color matches legend swatch",
      }),
    ],
  },
  "feat-024": {
    cargo: [],
    static: [
      () => ({
        ok: fileNonEmpty("web/public/favicon.svg", 20),
        detail: "favicon.svg",
      }),
      () => ({
        ok: contains("web/index.html", "favicon"),
        detail: "favicon linked in index.html",
      }),
    ],
  },
  "feat-025": {
    cargo: ["parses_web_sample_dump"],
    static: [
      () => ({
        ok: fileNonEmpty("web/src/sample.tdump", 500),
        detail: "rich sample.tdump",
      }),
      () => ({
        ok: fileExists("web/src/sampleDump.ts"),
        detail: "sampleDump.ts import",
      }),
    ],
  },
  "feat-026": {
    cargo: [],
    static: [
      () => ({
        ok: fileExists("web/src/LanguageMenu.tsx"),
        detail: "LanguageMenu.tsx",
      }),
      () => ({
        ok: ["en", "zh", "pt", "es", "nl", "fr", "ja", "ko"].every((l) =>
          fileExists(`web/src/i18n/locales/${l}.ts`),
        ),
        detail: "8 locale catalogs",
      }),
    ],
  },
  "feat-027": {
    cargo: [],
    static: [
      () => ({
        ok: fileExists("src/capture.rs") && contains("src/capture.rs", "compile_run_jstack"),
        detail: "capture.rs compile_run_jstack",
      }),
      () => ({
        ok: contains("src/codegen.rs", "ThreadPoolExhaustion"),
        detail: "Scenario::ThreadPoolExhaustion",
      }),
      () => ({
        ok: contains(".github/workflows/ci.yml", "setup-java") || contains(".github/workflows/ci.yml", "java-version"),
        detail: "CI Java setup for live capture",
      }),
    ],
  },
};

/** Pattern features that share fixture + detect + Scenario + TS PatternKind shape. */
const PATTERN_FEATURES = [
  {
    id: "feat-028",
    kindRs: "ThreadPoolExhaustion",
    kindTs: "thread-pool-exhaustion",
    scenario: "ThreadPoolExhaustion",
    fixture: "tests/fixtures/patterns/thread_pool_exhaustion_jstack.txt",
    cargo: [
      "detects_thread_pool_exhaustion_pattern",
      "detects_thread_pool_exhaustion_from_live_fixture",
    ],
  },
  {
    id: "feat-029",
    kindRs: "SyncIoHotspot",
    kindTs: "sync-io-hotspot",
    scenario: "SyncIoHotspot",
    fixture: "tests/fixtures/patterns/sync_io_hotspot_jstack.txt",
    cargo: ["detects_sync_io_hotspot_pattern", "detects_sync_io_hotspot_from_live_fixture"],
  },
  {
    id: "feat-030",
    kindRs: "DangerousHotLockOwner",
    kindTs: "dangerous-hot-lock-owner",
    scenario: "DangerousHotLock",
    fixture: "tests/fixtures/patterns/dangerous_hot_lock_jstack.txt",
    cargo: [
      "detects_dangerous_hot_lock_owner_pattern",
      "detects_dangerous_hot_lock_from_live_fixture",
    ],
  },
  {
    id: "feat-031",
    kindRs: "ConnectionPoolBorrow",
    kindTs: "connection-pool-borrow",
    scenario: "ConnectionPoolStarve",
    fixture: "tests/fixtures/patterns/connection_pool_starve_jstack.txt",
    cargo: [
      "detects_connection_pool_borrow_pattern",
      "detects_connection_pool_borrow_from_live_fixture",
    ],
  },
  {
    id: "feat-032",
    kindRs: "FutureLatchWaitTree",
    kindTs: "future-latch-wait-tree",
    scenario: "FutureLatchDeadlock",
    fixture: "tests/fixtures/patterns/future_latch_deadlock_jstack.txt",
    cargo: [
      "detects_future_latch_wait_tree_pattern",
      "detects_future_latch_wait_tree_from_live_fixture",
    ],
  },
  {
    id: "feat-033",
    kindRs: "LoggingAppenderContention",
    kindTs: "logging-appender-contention",
    scenario: "LoggingAppenderContention",
    fixture: "tests/fixtures/patterns/logging_appender_contention_jstack.txt",
    cargo: [
      "detects_logging_appender_contention_pattern",
      "detects_logging_appender_contention_from_live_fixture",
    ],
  },
  {
    id: "feat-034",
    kindRs: "BusyWaitSpinHotspot",
    kindTs: "busy-wait-spin-hotspot",
    scenario: "BusyWaitSpin",
    fixture: "tests/fixtures/patterns/busy_wait_spin_jstack.txt",
    cargo: [
      "detects_busy_wait_spin_hotspot_pattern",
      "detects_busy_wait_spin_from_live_fixture",
    ],
  },
  {
    id: "feat-035",
    kindRs: "ConditionParkStarvation",
    kindTs: "condition-park-starvation",
    scenario: "ConditionStarvation",
    fixture: "tests/fixtures/patterns/condition_starvation_jstack.txt",
    cargo: [
      "detects_condition_park_starvation_pattern",
      "detects_condition_park_starvation_from_live_fixture",
    ],
  },
  {
    id: "feat-036",
    kindRs: "LockOrderInconsistency",
    kindTs: "lock-order-inconsistency",
    scenario: "LockOrderRisk",
    fixture: "tests/fixtures/patterns/lock_order_risk_jstack.txt",
    cargo: [
      "detects_lock_order_inconsistency_pattern",
      "detects_lock_order_inconsistency_from_live_fixture",
    ],
  },
  {
    id: "feat-037",
    kindRs: "FinalizerPressure",
    kindTs: "finalizer-pressure",
    scenario: "FinalizerPressure",
    fixture: "tests/fixtures/patterns/finalizer_pressure_jstack.txt",
    cargo: [
      "detects_finalizer_pressure_pattern",
      "detects_finalizer_pressure_from_live_fixture",
    ],
  },
  {
    id: "feat-038",
    kindRs: "SleepAsScheduler",
    kindTs: "sleep-as-scheduler",
    scenario: "SleepAsScheduler",
    fixture: "tests/fixtures/patterns/sleep_as_scheduler_jstack.txt",
    cargo: [
      "detects_sleep_as_scheduler_pattern",
      "detects_sleep_as_scheduler_from_live_fixture",
    ],
  },
  {
    id: "feat-039",
    kindRs: "FrameworkPoolSaturation",
    kindTs: "framework-pool-saturation",
    scenario: "FrameworkPoolSaturation",
    fixture: "tests/fixtures/patterns/framework_pool_saturation_jstack.txt",
    cargo: [
      "detects_framework_pool_saturation_pattern",
      "detects_framework_pool_saturation_from_live_fixture",
      "detects_jetty_and_netty_framework_names",
    ],
  },
  {
    id: "feat-040",
    kindRs: "DnsResolutionStall",
    kindTs: "dns-resolution-stall",
    scenario: "DnsResolutionStall",
    fixture: "tests/fixtures/patterns/dns_resolution_stall_jstack.txt",
    cargo: [
      "detects_dns_resolution_stall_pattern",
      "detects_dns_resolution_stall_from_live_fixture",
    ],
  },
];

for (const p of PATTERN_FEATURES) {
  FEATURE_CHECKS[p.id] = {
    cargo: [...p.cargo, "e2e_all_pattern_fixtures_detect_expected_kinds"],
    static: [
      () => ({
        ok: fileNonEmpty(p.fixture, 100),
        detail: `fixture ${p.fixture}`,
      }),
      () => ({
        ok: contains("src/parser.rs", `PatternKind::${p.kindRs}`),
        detail: `PatternKind::${p.kindRs}`,
      }),
      () => ({
        ok: contains("src/codegen.rs", `Scenario::${p.scenario}`) || contains("src/codegen.rs", p.scenario),
        detail: `Scenario ${p.scenario}`,
      }),
      () => ({
        ok: contains("web/src/types.ts", `"${p.kindTs}"`),
        detail: `TS PatternKind ${p.kindTs}`,
      }),
      () => ({
        ok: contains("web/src/codegen.ts", p.scenario) || contains("web/src/codegen.ts", p.kindTs),
        detail: `web codegen covers ${p.scenario}`,
      }),
      () => ({
        ok:
          contains("web/src/analysisUi.ts", p.kindTs) ||
          contains("web/src/PatternLegendModal.tsx", p.kindTs),
        detail: `UI/legend knows ${p.kindTs}`,
      }),
    ],
  };
}

FEATURE_CHECKS["feat-041"] = {
  cargo: [
    "detects_thread_leak_across_dumps",
    "detects_livelock_across_dumps",
    "e2e_all_pattern_fixtures_detect_expected_kinds",
  ],
  static: [
    () => ({
      ok: contains("src/parser.rs", "fn analyze_series") && contains("src/parser.rs", "PatternKind::ThreadLeak"),
      detail: "analyze_series + ThreadLeak/Livelock",
    }),
    () => ({
      ok: contains("src/lib.rs", "analyze_dumps") || contains("src/lib.rs", "analyzeDumps"),
      detail: "WASM analyzeDumps",
    }),
    () => ({
      ok: contains("web/src/analyzer.ts", "analyzeMany"),
      detail: "web analyzeMany",
    }),
    () => ({
      ok: contains("web/src/App.tsx", "multiple") && contains("web/src/App.tsx", "cross_patterns"),
      detail: "multi-file UI + cross_patterns merge",
    }),
    () => ({
      ok:
        fileNonEmpty("tests/fixtures/patterns/cross_dump/thread_leak_t0.txt", 50) &&
        fileNonEmpty("tests/fixtures/patterns/cross_dump/livelock_t0.txt", 50),
      detail: "cross_dump fixtures",
    }),
    () => ({
      ok: contains("web/src/types.ts", '"thread-leak"') && contains("web/src/types.ts", '"livelock"'),
      detail: "TS PatternKind thread-leak + livelock",
    }),
  ],
};

FEATURE_CHECKS["feat-042"] = {
  cargo: [],
  static: [
    () => ({
      ok: fileExists("web/src/HelpModal.tsx") && contains("web/src/App.tsx", "HelpButton"),
      detail: "HelpModal + HelpButton wired in App",
    }),
    () => ({
      ok: contains("web/src/HelpModal.tsx", "help-security"),
      detail: "security section in help modal",
    }),
    () => ({
      ok: contains("web/src/HelpModal.tsx", "help-howto") && contains("web/src/index.css", "help-anim"),
      detail: "animated how-to walkthrough",
    }),
    () => ({
      ok: contains("web/src/HelpModal.tsx", '"21"'),
      detail: "Java version badges 8/11/17/21",
    }),
    () => ({
      ok: contains("web/src/i18n/locales/en.ts", "help.title") && contains("web/src/i18n/locales/zh.ts", "help.title"),
      detail: "help i18n en+zh",
    }),
    () => ({
      ok: !contains("web/src/App.tsx", "open-codegen") && !contains("web/src/App.tsx", "generateJava"),
      detail: "codegen UI removed from App header",
    }),
  ],
};

FEATURE_CHECKS["feat-043"] = {
  cargo: [],
  static: [
    () => ({
      ok: fileExists(".cursor/skills/ui-design-brain/SKILL.md"),
      detail: "ui-design-brain skill installed",
    }),
    () => ({
      ok: contains("web/src/App.tsx", "home-intro") && contains("web/src/App.tsx", "is-collapsed"),
      detail: "home intro collapses when results exist",
    }),
    () => ({
      ok: contains("web/src/App.tsx", "workspace-toolbar") && contains("web/src/App.tsx", "hasResults"),
      detail: "workspace toolbar when has results",
    }),
    () => ({
      ok: contains("web/index.html", "Instrument Sans") || contains("web/src/index.css", "Instrument Sans"),
      detail: "Instrument Sans typography (Apple-level Minimal)",
    }),
    () => ({
      ok: contains("web/src/index.css", "--accent: #0071e3") || contains("web/src/index.css", "#0071e3"),
      detail: "near-monochrome Apple accent palette",
    }),
    () => ({
      ok: contains("web/src/i18n/locales/en.ts", "home.lead") && contains("web/src/i18n/locales/zh.ts", "home.lead"),
      detail: "home intro i18n",
    }),
    () => {
      const css = readText("web/src/index.css");
      const m = css.match(/^\.home-points\s*\{([^}]*)\}/m);
      const body = m ? m[1] : "";
      return {
        ok: Boolean(m) && !/border-top\s*:/i.test(body),
        detail: "home points use spacing, not a hairline rule",
      };
    },
    () => ({
      ok:
        !contains("web/src/App.tsx", "home.pointVersions") &&
        !contains("web/src/i18n/types.ts", "home.pointVersions") &&
        !contains("web/src/i18n/locales/en.ts", "home.pointVersions"),
      detail: "home intro omits Java version highlight",
    }),
  ],
};

FEATURE_CHECKS["feat-044"] = {
  cargo: [],
  static: [
    () => ({
      ok: fileExists("web/src/sha256.ts") && contains("web/src/sha256.ts", "crypto.subtle.digest"),
      detail: "sha256 via Web Crypto",
    }),
    () => ({
      ok: contains("web/src/App.tsx", "dump-filename") && contains("web/src/App.tsx", "sha256Hex"),
      detail: "toolbar dump filename + digest",
    }),
    () => {
      const css = readText("web/src/index.css");
      const toolbar = css.match(/^\.workspace-toolbar\s*\{([^}]*)\}/m);
      const filename = css.match(/^\.dump-filename\s*\{([^}]*)\}/m);
      const toolbarCentered = toolbar && /align-items\s*:\s*center/i.test(toolbar[1]);
      const filenameCentered =
        filename &&
        /align-items\s*:\s*center/i.test(filename[1]) &&
        /align-self\s*:\s*center/i.test(filename[1]);
      return {
        ok: Boolean(toolbarCentered && filenameCentered),
        detail: "toolbar dump filename is vertically centered",
      };
    },
    () => ({
      ok: contains("web/src/export.ts", "contentSha256") && contains("web/src/export.ts", "report-source-name"),
      detail: "HTML export source hover digest",
    }),
    () => ({
      ok: contains("web/src/i18n/locales/en.ts", "app.sha256") && contains("web/src/i18n/locales/zh.ts", "app.sha256"),
      detail: "sha256 i18n",
    }),
  ],
};

FEATURE_CHECKS["feat-045"] = {
  cargo: [],
  static: [
    () => ({
      ok: contains("web/src/App.tsx", 'className="app-header"') || contains("web/src/App.tsx", "app-header"),
      detail: "App renders app-header",
    }),
    () => {
      const css = readText("web/src/index.css");
      const m = css.match(/^\.app-header\s*\{([^}]*)\}/m);
      const body = m ? m[1] : "";
      const stuck = /position\s*:\s*(sticky|fixed)\b/i.test(body);
      return {
        ok: Boolean(m) && !stuck,
        detail: "`.app-header` rule is not position sticky/fixed",
      };
    },
    () => {
      const css = readText("web/src/index.css");
      // No other selector may pin the live app header (exclude .app.report overrides).
      const pinned = /(?:^|\n)(?!\s*\.app\.report)[^\n]*\.app-header[^\n\{]*\{[^}]*position\s*:\s*(sticky|fixed)\b/i.test(
        css,
      );
      return {
        ok: !pinned,
        detail: "no sticky/fixed pin on live .app-header selectors",
      };
    },
  ],
};

FEATURE_CHECKS["feat-046"] = {
  cargo: ["captures_full_stack_frames"],
  static: [
    () => ({
      ok: !contains("src/parser.rs", "MAX_STACK_FRAMES"),
      detail: "parser no longer caps stack with MAX_STACK_FRAMES",
    }),
    () => ({
      ok:
        !contains("web/src/Results.tsx", "STACK_PREVIEW_FRAMES") &&
        !contains("web/src/Results.tsx", "stack-show-all") &&
        contains("web/src/Results.tsx", "th.stack.map") &&
        contains("web/src/Results.tsx", "StackFrameView"),
      detail: "expanded stack shows every frame with highlighting",
    }),
    () => ({
      ok:
        contains("web/src/stackFrame.ts", "tokenizeStackFrame") &&
        contains("web/src/index.css", ".sf-method"),
      detail: "stack frame tokenizer + token colors",
    }),
    () => {
      const r = run("node", [
        "--experimental-strip-types",
        "--no-warnings",
        "scripts/test-stack-frame.mjs",
      ]);
      return {
        ok: r.status === 0,
        detail:
          r.status === 0
            ? "stackFrame tokenizer tests"
            : `stackFrame tests failed: ${(r.stderr || r.stdout).slice(0, 400)}`,
      };
    },
    () => ({
      ok: contains("web/src/types.ts", "feat-046") || contains("web/src/types.ts", "Full stack"),
      detail: "ThreadInfo.stack typed as full stack",
    }),
  ],
};

FEATURE_CHECKS["feat-047"] = {
  cargo: [],
  static: [
    () => ({
      ok:
        contains("web/src/PatternLegendModal.tsx", "PEER_SHOW") &&
        contains("web/src/PatternLegendModal.tsx", "peerSample") &&
        contains("web/src/PatternLegendModal.tsx", "legend-peer-total"),
      detail: "peer legends capped + total caption",
    }),
    () => {
      const text = readText("web/src/PatternLegendModal.tsx");
      const fan = text.match(/const FAN = \{[\s\S]*?nodes:\s*\[([\s\S]*?)\]\s*as const/);
      const coords = fan ? fan[1] : "";
      const points = (coords.match(/\[[0-9]+,\s*[0-9]+\]/g) || []).length;
      return {
        ok: points === 3,
        detail: `FAN peer layout has ${points} slots (want 3)`,
      };
    },
    () => ({
      ok:
        contains("web/src/PatternLegendModal.tsx", "legend-thread-fullname") &&
        contains("web/src/PatternLegendModal.tsx", "legend-hover-tip") &&
        contains("web/src/PatternLegendModal.tsx", "LegendTipContext") &&
        contains("web/src/index.css", "user-select: all") &&
        !contains("web/src/PatternLegendModal.tsx", "legend-actor-tip") &&
        !contains("web/src/PatternLegendModal.tsx", "onMouseLeave={() => setTip(null)}") &&
        !contains("web/src/PatternLegendModal.tsx", "onMouseLeave={() => setHoverThread(null)}"),
      detail: "Sticky HTML tip outside foreignObject (copyable full name)",
    }),
    () => ({
      ok:
        contains("web/src/analysisUi.ts", "peerTotal") &&
        contains("web/src/i18n/locales/en.ts", "legend.peerSample") &&
        contains("web/src/i18n/locales/zh.ts", "legend.peerSample"),
      detail: "peerTotal + peerSample i18n",
    }),
  ],
};

FEATURE_CHECKS["feat-048"] = {
  cargo: [
    "detects_jstack_format",
    "detects_mxbean_format",
    "detects_mxbean_format_lock_contentions",
    "detects_mxbean_format_lock_contentions_real_world",
    "detects_java_version_support",
    "parses_real_world_deadlock_dump",
  ],
  static: [
    () => ({
      ok:
        contains("src/parser.rs", "fn parse_jstack_block") &&
        contains("src/parser.rs", "fn parse_mxbean_block") &&
        contains("src/parser.rs", "fn parse_unknown_block"),
      detail: "format-specific parse_jstack_block / parse_mxbean_block / parse_unknown_block",
    }),
    () => ({
      ok: !contains("src/parser.rs", "fn extract_id") && !contains("src/parser.rs", "fn parse_block("),
      detail: "dual-try extract_id / parse_block removed",
    }),
    () => ({
      ok:
        contains("src/parser.rs", "fn extract_jstack_id") &&
        contains("src/parser.rs", "fn extract_mxbean_id") &&
        contains("src/parser.rs", "fn harvest_mxbean_owned_by"),
      detail: "per-format id extractors + MXBean-only owned-by harvest",
    }),
  ],
};

FEATURE_CHECKS["feat-049"] = {
  cargo: [
    "detects_thread_dump_json_format",
    "links_jstack_carrying_virtual_threads",
    "live_capture_virtual_thread_block_dump_to_file",
    "virtual_thread_block_uses_of_virtual",
  ],
  static: [
    () => ({
      ok:
        contains("src/parser.rs", "ThreadDumpJson") &&
        contains("web/src/types.ts", "thread-dump-json"),
      detail: "DumpFormat ThreadDumpJson / thread-dump-json synced",
    }),
    () => ({
      ok:
        contains("src/parser.rs", "enum ThreadKind") &&
        contains("src/parser.rs", "carrier_id") &&
        contains("src/parser.rs", "mounted_id") &&
        contains("web/src/types.ts", 'ThreadKind = "platform" | "virtual" | "carrier"') &&
        contains("web/src/types.ts", "carrier_id") &&
        contains("web/src/types.ts", "mounted_id"),
      detail: "ThreadKind + carrier/mounted id fields on Rust + TS",
    }),
    () => ({
      ok:
        contains("src/codegen.rs", "VirtualThreadBlock") &&
        contains("src/codegen.rs", "generate_virtual_thread_block") &&
        contains("src/capture.rs", "compile_run_dump_to_file_json"),
      detail: "Scenario VirtualThreadBlock + jcmd dump_to_file capture helper",
    }),
    () => ({
      ok:
        fileExists("tests/fixtures/virtual-threads/dump_to_file.json") &&
        fileNonEmpty("tests/fixtures/virtual-threads/dump_to_file.json", 100) &&
        fileExists("tests/fixtures/virtual-threads/carrying_jstack.txt"),
      detail: "offline VT fixtures under tests/fixtures/virtual-threads/",
    }),
  ],
};

FEATURE_CHECKS["feat-051"] = {
  cargo: [],
  static: [
    () => ({
      ok:
        contains("web/src/index.css", ".app.has-results") &&
        /\.app\.has-results,\s*\.app\.report\s*\{[^}]*max-width:\s*none/.test(readText("web/src/index.css")) &&
        contains("web/src/index.css", "max-width: 980px"),
      detail: "home shell 980px; results workspace spans the viewport (feat-103)",
    }),
    () => ({
      ok:
        contains("web/src/index.css", ".app.has-results .results") &&
        contains("web/src/index.css", ".app.has-results .panel"),
      detail: "tighter results stack + panel padding under has-results",
    }),
  ],
};

FEATURE_CHECKS["feat-052"] = {
  cargo: [],
  static: [
    () => ({
      ok:
        contains("web/src/analysisUi.ts", "id: string | null") &&
        contains("web/src/analysisUi.ts", "used.has") &&
        contains("web/src/analysisUi.ts", "th.id"),
      detail: "FindingActor.id + actorsForNames avoids reusing same ThreadInfo",
    }),
    () => ({
      ok:
        contains("web/src/PatternLegendModal.tsx", "legend-actor-id") &&
        contains("web/src/PatternLegendModal.tsx", "legend-thread-id") &&
        contains("web/src/PatternLegendModal.tsx", "Id=") &&
        contains("web/src/index.css", ".legend-actor-id"),
      detail: "legend hover tip shows Id={id}",
    }),
  ],
};

FEATURE_CHECKS["feat-053"] = {
  cargo: [],
  static: [
    () => ({
      ok:
        contains("web/src/index.css", ".app.has-results,") &&
        contains("web/src/index.css", ".app.report") &&
        /\.app\.has-results,\s*\.app\.report\s*\{[^}]*max-width:\s*none/.test(readText("web/src/index.css")) &&
        contains("web/src/export.ts", 'class="app report"'),
      detail: "export .app.report shares the wide denser shell with has-results",
    }),
    () => ({
      ok:
        contains("web/src/index.css", ".app.report .panel") &&
        contains("web/src/index.css", "max-width: 980px"),
      detail: "report panels denser; home shell stays 980px",
    }),
  ],
};

FEATURE_CHECKS["feat-054"] = {
  cargo: [],
  static: [
    () => ({
      ok:
        !contains("web/src/analysisUi.ts", 'kind: "clean"') &&
        !contains("web/src/analysisUi.ts", "findings.cleanTitle"),
      detail: "buildFindings no longer emits clean finding",
    }),
    () => ({
      ok:
        contains("web/src/analysisUi.ts", "feat-054") &&
        contains("web/src/Results.tsx", "findings-list"),
      detail: "feat-054 note + Findings list still rendered",
    }),
  ],
};

FEATURE_CHECKS["feat-055"] = {
  cargo: [],
  static: [
    () => ({
      ok:
        contains("web/src/Results.tsx", "findings-ok") &&
        contains("web/src/Results.tsx", "finding-ok") &&
        contains("web/src/Results.tsx", "✅") &&
        contains("web/src/Results.tsx", "findings.okTitle") &&
        contains("web/src/index.css", ".finding-ok"),
      detail: "green ✅ empty state when no problem findings",
    }),
    () => ({
      ok:
        contains("web/src/export.ts", "finding-ok") &&
        contains("web/src/i18n/locales/en.ts", "findings.okTitle") &&
        contains("web/src/i18n/locales/zh.ts", "findings.okTitle"),
      detail: "HTML export + i18n for OK empty state",
    }),
  ],
};

FEATURE_CHECKS["feat-056"] = {
  cargo: [
    "text_output_includes_findings_and_summary",
    "json_roundtrip_via_run",
    "bad_dump_exit_code",
    "section_threads_lists_names",
    "clipboard_with_files_is_usage_error",
    "deadlock_fixture_emits_deadlock_finding",
    "aggregate_groups_by_lock",
    "jvm_noise_detects_finalizer",
    "read_file_loads_fixture",
    "parse_section_and_severity",
    "ok_empty_findings_when_clean",
  ],
  static: [
    () => ({
      ok:
        contains("Cargo.toml", 'name = "jblock"') &&
        contains("Cargo.toml", "required-features") &&
        contains("Cargo.toml", 'cli = ["dep:clap"') &&
        contains("src/bin/jblock.rs", "clipboard") &&
        contains("src/cli/mod.rs", "feat-056"),
      detail: "optional cli feature + bin jblock",
    }),
    () => ({
      ok:
        contains("src/cli/input.rs", "read_clipboard") &&
        contains("src/cli/input.rs", "is_terminal") &&
        contains("src/cli/render.rs", "FINDINGS") &&
        contains("src/cli/render.rs", "OutputFormat") &&
        contains("src/cli/findings.rs", "build_cli_findings"),
      detail: "file/stdin/clipboard input + Findings-first render",
    }),
    () => ({
      ok:
        contains("init.sh", "cargo test --workspace --features cli") &&
        contains(".github/workflows/ci.yml", "cargo test --workspace --features cli") &&
        contains("scripts/e2e-features.mjs", '--features", "cli"'),
      detail: "init/CI/e2e enable cli feature for cargo tests",
    }),
  ],
};

FEATURE_CHECKS["feat-057"] = {
  cargo: [],
  static: [
    () => ({
      ok:
        contains(".github/workflows/ci.yml", "feat-057") &&
        contains(".github/workflows/ci.yml", "ubuntu-latest") &&
        contains(".github/workflows/ci.yml", "windows-latest") &&
        contains(".github/workflows/ci.yml", "macos-latest"),
      detail: "cli job matrix covers linux/windows/macos runners",
    }),
    () => ({
      ok:
        contains(".github/workflows/ci.yml", "cargo build --release --features cli --bin jblock") &&
        contains(".github/workflows/ci.yml", "jblock-cli-linux-x86_64") &&
        contains(".github/workflows/ci.yml", "jblock-cli-windows-x86_64") &&
        contains(".github/workflows/ci.yml", "jblock-cli-macos-aarch64"),
      detail: "release CLI build + three platform artifact names",
    }),
    () => ({
      ok:
        contains(".github/workflows/ci.yml", "upload-artifact") &&
        contains(".github/workflows/ci.yml", "actions/upload-artifact@v4"),
      detail: "CLI binaries uploaded via upload-artifact",
    }),
  ],
};

FEATURE_CHECKS["feat-058"] = {
  cargo: ["does_not_identify_hotspot_vm_token_as_java_product_version"],
  static: [
    () => ({
      ok:
        !contains("src/parser.rs", "fn detect_java_version") &&
        !contains("src/parser.rs", "pub java_version") &&
        !contains("web/src/types.ts", "java_version"),
      detail: "detect_java_version and Analysis.java_version removed",
    }),
    () => ({
      ok:
        !contains("web/src/Results.tsx", "java-version-badge") &&
        !contains("web/src/Results.tsx", "findings-java-version") &&
        !contains("web/src/export.ts", "java-version-badge") &&
        !contains("web/src/index.css", ".java-version-badge") &&
        !contains("src/cli/render.rs", "java_version"),
      detail: "Findings/export/CLI Java version badge gone",
    }),
    () => ({
      ok:
        !contains("web/src/i18n/locales/en.ts", "findings.javaVersion") &&
        !contains("web/src/i18n/locales/en.ts", "okDetailWithJava") &&
        !contains("web/src/i18n/types.ts", "findings.javaVersion") &&
        !contains("web/src/i18n/types.ts", "okDetailWithJava"),
      detail: "i18n version keys removed",
    }),
  ],
};

FEATURE_CHECKS["feat-059"] = {
  cargo: [
    "mxbean_dedupes_reentrant_held_locks",
    "jstack_dedupes_reentrant_held_locks",
  ],
  static: [
    () => ({
      ok:
        contains("src/parser.rs", "fn push_unique_held_lock") &&
        contains("src/parser.rs", "push_unique_held_lock(&mut held_locks"),
      detail: "push_unique_held_lock used when collecting held locks",
    }),
  ],
};

FEATURE_CHECKS["feat-060"] = {
  cargo: [
    "lock_contention_has_expected_structure",
    "live_capture_lock_contention_detects_edges",
    "live_capture_lock_contention_mxbean_detects_edges",
    "detects_lock_contention_from_live_fixture",
    "detects_mxbean_lock_contention_from_live_fixture",
  ],
  static: [
    () => ({
      ok:
        fileNonEmpty("tests/fixtures/patterns/lock_contention_jstack.txt", 200) &&
        fileNonEmpty("tests/fixtures/patterns/lock_contention_mxbean.txt", 200),
      detail: "jstack + MXBean lock contention fixtures",
    }),
    () => ({
      ok:
        contains("src/codegen.rs", "\"holder\"") &&
        contains("src/codegen.rs", "jblock.mxbean.dump") &&
        contains("web/src/codegen.ts", "jblock.mxbean.dump") &&
        contains("src/capture.rs", "fn compile_run_mxbean_dump"),
      detail: "LockContention holder/waiters + MXBean dump capture",
    }),
    () => ({
      ok:
        contains("tests/fixtures/patterns/lock_contention_jstack.txt", "waiting to lock") &&
        contains("tests/fixtures/patterns/lock_contention_mxbean.txt", "blocked on") &&
        contains("tests/fixtures/patterns/lock_contention_jstack.txt", "\"holder\"") &&
        contains("tests/fixtures/patterns/lock_contention_mxbean.txt", "\"holder\""),
      detail: "fixtures contain holder plus waiting-to-lock / blocked-on",
    }),
  ],
};

FEATURE_CHECKS["feat-061"] = {
  cargo: [],
  static: [
    () => {
      const r = run("node", [
        "--experimental-strip-types",
        "--no-warnings",
        "scripts/test-flamegraph.mjs",
      ]);
      return {
        ok: r.status === 0,
        detail:
          r.status === 0
            ? "flamegraph unit tests"
            : `flamegraph unit tests failed: ${(r.stderr || r.stdout).slice(0, 400)}`,
      };
    },
    () => {
      const results = readText("web/src/Results.tsx");
      const threads = results.indexOf('data-testid="threads"');
      const flame = results.indexOf('data-testid="flamegraph"');
      return {
        ok: threads >= 0 && flame > threads,
        detail: "flamegraph section is last in Results",
      };
    },
    () => {
      const exp = readText("web/src/export.ts");
      const threadsSection = exp.indexOf('id="${sectionDomId("threads")}"');
      const flameInsert = exp.indexOf("${flameHtml}");
      return {
        ok:
          contains("web/src/export.ts", "renderFlameSvg") &&
          contains("web/src/export.ts", 'sectionDomId("flamegraph")') &&
          threadsSection >= 0 &&
          flameInsert > threadsSection,
        detail: "HTML export renders flame graph after threads",
      };
    },
    () => ({
      ok:
        contains("web/src/flamegraph.ts", "export function buildFlameTree") &&
        contains("web/src/FlameGraph.tsx", 'data-testid="flamegraph-svg"'),
      detail: "buildFlameTree + interactive FlameGraph SVG",
    }),
  ],
};

FEATURE_CHECKS["feat-062"] = {
  cargo: [],
  static: [
    () => ({
      ok:
        contains("web/src/ReportNav.tsx", 'data-testid="report-nav"') &&
        contains("web/src/ReportNav.tsx", 'data-testid="report-nav-toggle"') &&
        contains("web/src/Results.tsx", "is-nav-collapsed") &&
        contains("web/src/Results.tsx", 'sectionDomId("findings")'),
      detail: "live results sidebar + section ids + collapse class",
    }),
    () => ({
      ok:
        contains("web/src/export.ts", 'data-testid="report-nav"') &&
        contains("web/src/export.ts", "report-nav-toggle") &&
        contains("web/src/export.ts", 'id="report-nav-collapsed"') &&
        contains("web/src/index.css", ".report-nav-toggle"),
      detail: "HTML export sidebar with checkbox collapse",
    }),
    () => ({
      ok:
        contains("web/src/reportNav.ts", "export function reportSections") &&
        contains("web/src/ReportNav.tsx", "nav.expand") &&
        contains("web/src/index.css", ".results-shell.is-nav-collapsed"),
      detail: "shared reportSections + collapse styles",
    }),
  ],
};

FEATURE_CHECKS["feat-063"] = {
  cargo: [],
  static: [
    () => ({
      ok:
        contains("web/src/FlameGraph.tsx", 'data-testid="flame-fullscreen"') &&
        contains("web/src/FlameGraph.tsx", 'data-testid="flame-shell"') &&
        contains("web/src/FlameGraph.tsx", "lockBodyScroll") &&
        contains("web/src/FlameGraph.tsx", 'e.key !== "Escape"'),
      detail: "fullscreen toggle, shell, Escape, body-scroll lock",
    }),
    () => ({
      ok:
        contains("web/src/index.css", ".flame-shell.is-fullscreen") &&
        contains("web/src/index.css", ".flame-shell.is-fullscreen .flame-panel-body") &&
        contains("web/src/i18n/locales/en.ts", '"flame.fullscreen"') &&
        contains("web/src/i18n/locales/zh.ts", '"flame.exitFullscreen"'),
      detail: "viewport overlay CSS + fullscreen i18n keys",
    }),
    () => ({
      ok: !contains("web/src/export.ts", "flame-fullscreen"),
      detail: "HTML export stays static (no fullscreen control)",
    }),
  ],
};

FEATURE_CHECKS["feat-064"] = {
  cargo: [],
  static: [
    () => {
      const r = run("node", [
        "--experimental-strip-types",
        "--no-warnings",
        "scripts/test-flamegraph.mjs",
      ]);
      return {
        ok: r.status === 0,
        detail:
          r.status === 0
            ? "flamegraph unit tests cover frames + state grouping"
            : `flamegraph unit tests failed: ${(r.stderr || r.stdout).slice(0, 400)}`,
      };
    },
    () => ({
      ok:
        contains("web/src/flamegraph.ts", 'groupBy: FlameGroupBy = "frames"') &&
        contains("web/src/flamegraph.ts", 'groupBy === "state"') &&
        contains("web/src/FlameGraph.tsx", 'data-testid="flame-group-frames"') &&
        contains("web/src/FlameGraph.tsx", 'data-testid="flame-group-state"'),
      detail: "default frames grouping + toolbar toggle",
    }),
    () => ({
      ok: !contains(
        "web/src/export.ts",
        'buildFlameTree(analysis.threads, t("flame.noStack"), "state")',
      ),
      detail: "HTML export keeps default stack grouping",
    }),
  ],
};

FEATURE_CHECKS["feat-065"] = {
  cargo: [],
  static: [
    () => ({
      ok:
        !contains("web/src/FlameGraph.tsx", "<title>") &&
        contains("web/src/FlameGraph.tsx", "flame-tip"),
      detail: "live flame SVG has no native title; custom .flame-tip only",
    }),
    () => ({
      ok: contains("web/src/flamegraph.ts", "<title>${title}</title>"),
      detail: "HTML export SVG still uses <title> for hover",
    }),
  ],
};

FEATURE_CHECKS["feat-066"] = {
  cargo: [
    "clipboard_tools_include_windows_powershell",
    "clipboard_missing_tool_is_error",
    "clipboard_strips_utf8_bom",
    "clipboard_skips_failing_tool_then_reads_next",
    "read_inputs_clipboard_loads_real_fixture_via_pbpaste",
    "read_inputs_empty_clipboard_is_error",
    "clipboard_flag_analyzes_deadlock_fixture",
    "clipboard_with_files_is_usage_error",
  ],
  static: [
    () => ({
      ok:
        contains("src/cli/input.rs", "Get-Clipboard") &&
        contains("src/cli/input.rs", "powershell.exe") &&
        contains("src/bin/jblock.rs", "clipboard") &&
        contains("src/cli/input.rs", "read_clipboard_from_tools"),
      detail: "CLI clipboard tools include PowerShell Get-Clipboard",
    }),
    () => ({
      ok:
        contains("web/src/App.tsx", "paste-clipboard") &&
        contains("web/src/App.tsx", "queryClipboardReadState") &&
        contains("web/src/App.tsx", "shouldAutoReadClipboard") &&
        contains("web/src/App.tsx", "readSystemClipboard") &&
        contains("web/src/App.tsx", "addEventListener(\"paste\"") &&
        contains("web/src/PasteDumpModal.tsx", "paste-modal") &&
        contains("web/src/clipboardImport.ts", "CLIPBOARD_DUMP_NAME"),
      detail: "web paste button skips native Paste chip unless clipboard-read already granted",
    }),
    () => ({
      ok:
        contains("web/src/i18n/locales/en.ts", "app.pasteClipboard") &&
        contains("web/src/i18n/locales/zh.ts", "app.pasteClipboard") &&
        contains("web/src/i18n/locales/pt.ts", "app.pasteClipboard") &&
        contains("web/src/i18n/locales/es.ts", "app.pasteClipboard") &&
        contains("web/src/i18n/locales/nl.ts", "app.pasteClipboard") &&
        contains("web/src/i18n/locales/fr.ts", "app.pasteClipboard") &&
        contains("web/src/i18n/locales/ja.ts", "app.pasteClipboard") &&
        contains("web/src/i18n/locales/ko.ts", "app.pasteClipboard"),
      detail: "8-locale paste/clipboard strings",
    }),
    () => {
      const r = run("node", [
        "--experimental-strip-types",
        "--no-warnings",
        "scripts/test-clipboard-import.mjs",
      ]);
      return {
        ok: r.status === 0,
        detail:
          r.status === 0
            ? "clipboardImport unit tests"
            : `clipboardImport tests failed: ${(r.stderr || r.stdout).slice(0, 400)}`,
      };
    },
  ],
};

FEATURE_CHECKS["feat-067"] = {
  cargo: [],
  static: [
    () => ({
      ok:
        contains("web/src/Results.tsx", 'useState<StateFilter>("ALL")') &&
        contains("web/src/Results.tsx", 'setStateFilter("ALL")') &&
        !contains("web/src/Results.tsx", "hasBlocked"),
      detail: "state filter starts at ALL and is not auto-BLOCKED",
    }),
    () => ({
      ok:
        contains("web/src/App.tsx", "key={`${selectedDumpName}:${selectedDigest") &&
        contains("web/src/Results.tsx", 'data-testid={`state-row-${s.state}`}'),
      detail: "Results remounts per dump; state rows are testable",
    }),
  ],
};

FEATURE_CHECKS["feat-068"] = {
  cargo: [
    "gc_unified_detects_format_on_all_fixtures",
    "gc_unified_g1_stress_events_and_flags",
    "gc_unified_g1_init_facts",
    "gc_unified_default_decorators",
    "gc_unified_utctime_pid_tid_decorators",
    "gc_unified_gc_tag_only_uptimemillis",
    "gc_unified_parallel_generations",
    "gc_unified_serial_generations",
    "gc_unified_noise_lines_are_counted_not_fatal",
    "gc_unified_collector_inferred_without_using_line",
    "gc_unified_truncated_and_garbage_input_does_not_panic",
    "decorators_recognized_by_content",
    "iso_timestamps_with_offsets",
  ],
  static: [
    () => ({
      ok:
        fileNonEmpty("scripts/capture-gc-logs.sh") &&
        fileNonEmpty("scripts/gc-capture/GcWorkload.java") &&
        fileNonEmpty("tests/fixtures/gc/FORMAT_DIFFS.md"),
      detail: "real-JVM GC log capture script, workload and format notes exist",
    }),
    () => {
      const dir = path.join(ROOT, "tests/fixtures/gc");
      const logs = existsSync(dir) ? readdirSync(dir).filter((n) => /\.log(\.\d+)?$/.test(n)) : [];
      const oversized = logs.filter((n) => statSync(path.join(dir, n)).size >= 200 * 1024);
      return {
        ok: logs.length >= 6 && oversized.length === 0,
        detail: `${logs.length} GC fixtures, all < 200KB${oversized.length ? ` (too big: ${oversized.join(", ")})` : ""}`,
      };
    },
  ],
};

FEATURE_CHECKS["feat-071"] = {
  cargo: [
    "stats_whole_log_kpis",
    "stats_rates_hand_computed",
    "stats_range_is_clipped_and_filtered",
    "stats_histogram_buckets",
    "stats_empty_input",
    "stats_real_g1_stress_fixture_is_consistent",
  ],
  static: [
    () => ({
      ok: containsAll("src/gc/stats.rs", ["pub fn compute(", "range: Option<(f64, f64)>", "nearest_rank", "HISTOGRAM_EDGES_MS"]),
      detail: "single Rust stats implementation accepts an optional range",
    }),
  ],
};

FEATURE_CHECKS["feat-073"] = {
  cargo: [
    "stitch_rotated_segments_in_any_order",
    "stitch_detects_jvm_start_identity_and_separates_jvms",
    "stitch_gap_missing_start_and_duplicate_notes",
    "stitch_overlap_is_deduplicated",
    "stitch_split_and_merge_modes",
    "stitch_ignores_non_gc_files",
  ],
  static: [
    () => ({
      ok:
        fileNonEmpty("tests/fixtures/gc/g1-rotated-jdk21.log.0") &&
        fileNonEmpty("tests/fixtures/gc/g1-rotated-wall-jdk21.log.0") &&
        containsAll("src/gc/stitch.rs", ["JVM_START_TOLERANCE_MS", "pub fn same_jvm(", "GroupingMode::Merge", "NoteKind::Gap"]),
      detail: "real rotated fixtures + same-JVM rules + auto/merge/split + gap notes",
    }),
  ],
};

function nodeScriptCheck(script, label) {
  return () => {
    const r = run("node", ["--experimental-strip-types", "--no-warnings", script]);
    return {
      ok: r.status === 0,
      detail: r.status === 0 ? label : `${label} failed: ${(r.stderr || r.stdout).slice(0, 400)}`,
    };
  };
}

FEATURE_CHECKS["feat-074"] = {
  cargo: [
    "input_kinds_over_fixtures",
    "input_kinds_stdout_with_both",
    "report_groups_have_stats_and_axes",
    "report_series_columns",
    "report_event_query_filters_sorts_and_pages",
  ],
  static: [
    nodeScriptCheck("scripts/test-import-files.mjs", "import-files unit tests"),
    nodeScriptCheck("scripts/test-gc-format.mjs", "gc-format unit tests"),
    () => ({
      ok:
        containsAll("src/lib.rs", ["pub struct GcSession", "js_name = detectInputKinds", "pub fn column(", "pub fn regroup("]) &&
        containsAll("web/src/analyze.worker.ts", ["importTexts", "gcSeries", "gcStats", "gcEvents", "gcRegroup"]) &&
        containsAll("web/src/App.tsx", ['data-testid="view-switch"', 'data-testid="choose-folder"', 'data-testid="add-files"', "filesFromEntries"]),
      detail: "GcSession wasm API, worker protocol, folder/drag-directory/append import and view switch wired",
    }),
    () => ({
      ok: fileNonEmpty("web/src/gcTypes.ts") && containsAll("web/src/gcTypes.ts", ["export interface GcReport", "export interface GcEvent", "GC_KINDS"]),
      detail: "web/src/gcTypes.ts mirrors the Rust GC report",
    }),
  ],
};

FEATURE_CHECKS["feat-075"] = {
  cargo: [],
  static: [
    nodeScriptCheck("scripts/test-gc-charts.mjs", "gc-charts unit tests"),
    () => ({
      ok:
        contains("web/package.json", '"uplot"') &&
        containsAll("web/src/GcChart.tsx", ["new uPlot(", "setSelect", "dblclick", "textContent"]) &&
        containsAll("web/src/GcTimeCharts.tsx", ["PauseTimeline", "HeapChart", "sync: { key: syncKey", "drawBands"]),
      detail: "uPlot charts with synced cursor, drag-select range, dblclick reset, textContent tooltips",
    }),
    () => ({
      ok:
        containsAll("web/src/GcResults.tsx", ["gcStats(groupIndex, range[0], range[1])", 'data-testid="gc-range-chip"', "gc-axis-", "ReportNav"]) &&
        containsAll("web/src/gcCharts.ts", ['young: "#2a78d6"', 'full: "#eb6834"', 'mixed: "#1baf7a"']),
      detail: "range KPIs from Rust stats, range chip, uptime/wall axis, nav; validated palette slots",
    }),
  ],
};

FEATURE_CHECKS["feat-072"] = {
  cargo: [
    "findings_clean_log_has_none",
    "findings_gc01_full_gc_only_on_g1_cms",
    "findings_gc02_consecutive_full_warning_and_critical",
    "findings_gc03_system_gc_ratio_and_hourly",
    "findings_gc04_gc05_failures_are_critical",
    "findings_gc07_long_pause_levels",
    "findings_gc08_window_ratio",
    "findings_gc09_leak_trend",
    "findings_gc10_heap_after_levels",
    "findings_gc11_gc12_gc13_gc14",
    "findings_linear_fit_r2",
    "findings_real_g1_stress_fixture",
  ],
  static: [
    nodeScriptCheck("scripts/test-gc-findings.mjs", "gc-findings render tests (14 rules x 8 locales)"),
    () => ({
      ok:
        containsAll("src/gc/findings.rs", ["pub struct GcThresholds", "window_critical_pct: 98.0", "heap_free_limit_pct: 2.0", "leak_min_r2: 0.7"]) &&
        containsAll("web/src/GcResults.tsx", ["GcFindingsPanel", "gc-locate-", "locateRange"]),
      detail: "sourced thresholds in GcThresholds::default(); findings panel with Locate",
    }),
  ],
};

FEATURE_CHECKS["feat-076"] = {
  cargo: ["stats_short_intervals_are_merged_into_rates", "report_series_columns"],
  static: [
    nodeScriptCheck("scripts/test-gc-charts.mjs", "gc-charts unit tests incl. rate/metaspace/bucket labels"),
    () => ({
      ok:
        containsAll("web/src/GcDistCharts.tsx", ["PauseHistogram", "CauseBars", "RateChart", "MetaspaceChart", "sync: { key: syncKey"]) &&
        containsAll("web/src/GcResults.tsx", ["<PauseHistogram stats={shownStats}", "<CauseBars causes={shownStats.causes}"]),
      detail: "histogram + causes recompute for the range; rate + metaspace charts share the time-axis sync",
    }),
  ],
};

FEATURE_CHECKS["feat-077"] = {
  cargo: ["report_event_query_filters_sorts_and_pages"],
  static: [
    () => ({
      ok:
        containsAll("web/src/GcEventTable.tsx", ["ROW_H", "translateY", "gcEvents(group, toEventQuery(", "gc-filter-kind-", "gc-sort-duration", "pendingScroll"]) &&
        containsAll("web/src/GcChart.tsx", ["markRef", "onPick"]) &&
        containsAll("web/src/GcResults.tsx", ["<GcEventTable", "onPickRow", "markRow={selectedRow}", "DiagnosticsPanel"]),
      detail: "virtualized, worker-paged event table with filters/sort, row ↔ chart linkage, range-aware; diagnostics panel",
    }),
  ],
};

FEATURE_CHECKS["feat-069"] = {
  cargo: [
    "gc_legacy_detects_format",
    "gc_legacy_parallel_events_and_header",
    "gc_legacy_parallel_reference_gc_and_tenuring_multiline",
    "gc_legacy_without_stamps_uses_order",
    "gc_legacy_g1_pauses_concurrent_and_failures",
    "gc_legacy_cms_phases_concurrent_and_promotion_failure",
    "gc_legacy_serial",
    "gc_legacy_truncated_and_garbage_input_does_not_panic",
    "stitch_jdk8_rotation_markers",
    "paren_groups_nested",
  ],
  static: [
    () => {
      const need = ["jdk8-parallel.log", "jdk8-parallel-refgc.log", "jdk8-g1.log", "jdk8-cms.log", "jdk8-serial.log", "jdk8-parallel-rotated.log.0", "jdk8-parallel-rotated.log.1"];
      const missing = need.filter((n) => !fileNonEmpty(`tests/fixtures/gc/${n}`));
      return { ok: missing.length === 0 && contains("scripts/capture-gc-logs.sh", "LEGACY_SCENARIOS"), detail: missing.length ? `missing ${missing.join(", ")}` : "real temurin-8 fixtures + capture scenarios" };
    },
  ],
};

FEATURE_CHECKS["feat-070"] = {
  cargo: ["gc_zgc_pauses_cycles_and_stalls", "gc_zgc_generational_minor_major", "gc_shenandoah_pauses_concurrent_and_degenerated"],
  static: [
    () => {
      const need = ["zgc-jdk21.log", "zgc-generational-jdk21.log", "shenandoah-jdk21.log", "shenandoah-passive-jdk21.log"];
      const missing = need.filter((n) => !fileNonEmpty(`tests/fixtures/gc/${n}`));
      return { ok: missing.length === 0, detail: missing.length ? `missing ${missing.join(", ")}` : "real JDK 21 ZGC / Shenandoah fixtures" };
    },
    () => ({
      ok: contains("web/src/gcTypes.ts", '"stall"') && contains("src/gc/model.rs", "Stall,"),
      detail: "allocation stall event kind mirrored in TS",
    }),
  ],
};

FEATURE_CHECKS["feat-080"] = {
  cargo: [
    "cli_gc_text_report_and_exit_codes",
    "cli_gc_rotated_segments_and_grouping",
    "cli_gc_json_shapes",
    "cli_gc_mixed_text_kind_override_and_unknown_inputs",
    "cli_gc_formatting_helpers",
  ],
  static: [
    () => ({
      ok: containsAll("src/bin/jblock.rs", ['long = "kind"', 'long = "grouping"', 'long = "events"', "GC SECTIONS"]) && containsAll("src/cli/render.rs", ["Causes", "Pauses", "Events"]),
      detail: "--kind / --grouping / --events flags and GC sections",
    }),
  ],
};

FEATURE_CHECKS["feat-078"] = {
  cargo: [],
  static: [
    nodeScriptCheck("scripts/test-gc-charts.mjs", "gc-charts unit tests incl. worstRow"),
    () => ({
      ok:
        containsAll("web/src/GcCompare.tsx", ["MAX_COMPARE = 8", "worstRow(", "gc-compare-picker", 'syncKey="gc-compare"', "gcStats(g.index"]) &&
        contains("web/src/GcResults.tsx", 'data-testid="gc-compare-chip"'),
      detail: "comparison: KPI table with worst markers, cause table, synced small multiples, range KPIs, 8-group cap",
    }),
  ],
};

FEATURE_CHECKS["feat-079"] = {
  cargo: [],
  static: [
    nodeScriptCheck("scripts/test-gc-svg.mjs", "gc-svg downsampling + SVG output tests"),
    () => ({
      ok:
        containsAll("web/src/gcExport.ts", ["index.css?inline", "pauseSvg(", "heapSvg(", "histogramSvg(", "rateSvg(", "metaspaceSvg(", "gc.kpiRange", "worstRow("]) &&
        contains("web/src/gcSvg.ts", "MAX_POINTS = 2000") &&
        contains("web/src/GcResults.tsx", 'data-testid="gc-export"') &&
        contains("web/src/GcCompare.tsx", 'data-testid="gc-export"'),
      detail: "standalone HTML export with ≤2000-point SVG charts for one JVM or the comparison",
    }),
  ],
};

FEATURE_CHECKS["feat-081"] = {
  cargo: [],
  static: [
    () => ({
      ok: readText("web/src/sampleGc.log") === readText("tests/fixtures/gc/g1-stress-jdk21.log"),
      detail: "GC sample is a verbatim copy of the real g1-stress fixture",
    }),
    () => ({
      ok:
        contains("web/src/SampleMenu.tsx", '"load-gc-sample"') &&
        contains("web/src/HelpModal.tsx", 'data-testid="help-gc"') &&
        ["en", "zh", "pt", "es", "nl", "fr", "ja", "ko"].every((l) => /GC/.test(readText(`web/src/i18n/locales/${l}.ts`).match(/"home.pointFormats": "([^"]*)"/)[1])) &&
        containsAll("README.md", ["GC 日志分析", "docs/design/gc-log-analysis.md", "--grouping", "GC01–GC14"]),
      detail: "GC sample button, help rule list, home copy in 8 locales, README",
    }),
  ],
};

FEATURE_CHECKS["feat-082"] = {
  cargo: ["cli_gzip_inputs"],
  static: [
    nodeScriptCheck("scripts/test-import-files.mjs", "import-files tests incl. gzip"),
    () => ({
      ok:
        fileNonEmpty("tests/fixtures/gc/g1-rotated-jdk21.log.1.gz", 100) &&
        containsAll("web/src/importFiles.ts", ["isGzip", "DecompressionStream", "gzipFailed"]) &&
        contains("Cargo.toml", '"dep:flate2"'),
      detail: "gzip by magic bytes in web (DecompressionStream) and CLI (flate2, cli feature only)",
    }),
  ],
};

// --- HPROF heap dump analysis (docs/design/hprof-large-file-performance.md) ---

const HEAP_FIXTURES = [
  "jdk21-all.hprof.gz",
  "jdk21-live.hprof.gz",
  "jdk21-hotspot-gz.hprof.gz",
  "jdk8-live.hprof.gz",
];

FEATURE_CHECKS["feat-083"] = {
  cargo: [],
  static: [
    () => {
      const bad = HEAP_FIXTURES.filter((n) => {
        const rel = `tests/fixtures/heap/${n}`;
        return !fileNonEmpty(rel, 100_000) || statSync(path.join(ROOT, rel)).size >= 2 * 1024 * 1024;
      });
      return { ok: bad.length === 0, detail: bad.length ? `missing or ≥ 2 MB: ${bad.join(", ")}` : "4 real HotSpot dump fixtures, each < 2 MB" };
    },
    () => ({
      ok:
        ["jdk21", "jdk8"].every((v) => /^\s*\d+:\s+10000\s+\d+\s+HeapWorkload\$Node\b/m.test(readText(`tests/fixtures/heap/${v}-live.histo.txt`))) &&
        containsAll("scripts/capture-heap-dumps.sh", ["GC.heap_dump -all", "GC.heap_dump -gz=1", "GC.class_histogram", "corpus)"]) &&
        contains("scripts/heap-capture/HeapWorkload.java", "jblock.scaleMB"),
      detail: "capture script (fixtures / corpus) + reference class histograms",
    }),
  ],
};

FEATURE_CHECKS["feat-085"] = {
  cargo: ["heap_crate_version_is_set"],
  static: [
    () => ({
      ok:
        containsAll("Cargo.toml", ['members = [".", "crates/jblock-heap"]', 'default-members = ["."]', "[profile.release.package.jblock-heap]"]) &&
        containsAll("crates/jblock-heap/Cargo.toml", ['name = "jblock-heap"', "cfg(target_family = \"wasm\")"]),
      detail: "workspace member crates/jblock-heap, root-only default member, heap-only release profile",
    }),
    () => ({
      ok:
        containsAll("web/package.json", ['"wasm:core"', '"wasm:heap"', "web/src/wasm-heap"]) &&
        contains("web/.gitignore", "src/wasm-heap") &&
        contains("init.sh", "cargo test --workspace") &&
        contains(".github/workflows/ci.yml", "cargo test --workspace") &&
        contains("scripts/e2e-features.mjs", '"test", "--workspace", "--lib"'),
      detail: "separate heap wasm build; init.sh / CI / e2e test the whole workspace",
    }),
  ],
};

FEATURE_CHECKS["feat-086"] = {
  cargo: [
    "scanner_matches_reference_jdk21_all",
    "scanner_matches_reference_jdk21_live",
    "scanner_matches_reference_jdk8_live",
    "scanner_app_counts_match_workload",
    "scanner_events_independent_of_chunk_boundaries",
    "scanner_reads_v101_single_heap_dump_record",
    "scanner_android_v103_extra_records",
    "scanner_four_byte_ids_and_class_details",
    "scanner_reports_truncation_without_error",
    "scanner_truncated_inside_primitive_array_data",
    "scanner_rejects_non_hprof_and_bad_records",
    "scanner_skips_unknown_top_level_records",
    "block_cache_reads_across_blocks_and_evicts_lru",
    "read_batch_returns_request_order",
  ],
  static: [
    () => ({
      ok:
        ["jdk21-all", "jdk21-live", "jdk8-live"].every((s) => fileNonEmpty(`tests/fixtures/heap/${s}.counts.json`)) &&
        contains("scripts/hprof-ref.py", "Independent reference counts"),
      detail: "independent Python reference counts committed for the fixtures",
    }),
    () => ({
      ok: containsAll("crates/jblock-heap/src/source.rs", ["pub trait ReadAt", "fn read_batch", "pub struct BlockCache"]),
      detail: "synchronous ReadAt + batch reads + LRU block cache (D01, U1)",
    }),
  ],
};

FEATURE_CHECKS["feat-087"] = {
  cargo: [],
  static: [
    () => ({
      ok:
        containsAll("scripts/bench-heap-scan.mjs", ["FileReaderSync", "arrayBuffer()", "opt-3-simd", "harness/bench-heap-scan.json"]) &&
        contains("crates/jblock-heap/src/wasm.rs", "pub struct ScanBench") &&
        contains("crates/jblock-heap/Cargo.toml", "bench = []"),
      detail: "benchmark script + bench-only ScanBench export",
    }),
    () => ({
      ok:
        contains("docs/design/hprof-large-file-performance.md", "### 5.5 S2 扫描吞吐实测") &&
        contains("Cargo.toml", "opt-level = 3") &&
        fileNonEmpty("harness/bench-heap-scan.json"),
      detail: "S2 results recorded; opt-level 3 applied",
    }),
  ],
};

FEATURE_CHECKS["feat-088"] = {
  cargo: [
    "summary_matches_jvm_histogram_jdk21",
    "summary_matches_jvm_histogram_jdk8",
    "summary_class_row_includes_primitive_mirrors",
    "summary_largest_arrays_and_roots",
    "summary_threads_have_stacks",
    "summary_size_model_inference",
    "summary_forced_wide_model_changes_array_sizes",
    "summary_of_truncated_dump_is_partial",
    "cli_heap_text_report",
    "cli_heap_json_and_truncation",
    "cli_heap_rejects_mixed_inputs",
    "heap_cli_formatting_helpers",
  ],
  static: [
    () => ({
      ok:
        containsAll("src/bin/jblock.rs", ["HEAP DUMP SECTIONS", "FILE.hprof"]) &&
        contains("Cargo.toml", '"dep:jblock-heap"') &&
        contains("README.md", "HPROF 堆转储"),
      detail: "CLI help, cli-only heap dependency, README",
    }),
  ],
};

FEATURE_CHECKS["feat-089"] = {
  cargo: [
    "gz_hotspot_block_layout",
    "gz_scan_matches_reference",
    "gz_random_access_on_block_compressed_dump",
    "gz_trailing_garbage_and_non_gzip",
    "cli_heap_gzip_inputs",
  ],
  static: [
    () => ({
      ok:
        contains("docs/design/hprof-large-file-performance.md", "HPROF BLOCKSIZE=1048576") &&
        containsAll("crates/jblock-heap/src/gz.rs", ["pub struct MemberReader", "pub struct GzReadAt", "MAX_MEMBER_BYTES"]),
      detail: "S3 recorded; multi-member decoder with member table + block random access",
    }),
  ],
};

FEATURE_CHECKS["feat-084"] = {
  cargo: [],
  static: [
    () => ({
      ok:
        containsAll("spikes/wasm64/README.md", ["**Pass.**", "16,128 MiB", "Firefox"]) &&
        containsAll("spikes/wasm64/build.sh", ["wasm64-unknown-unknown", "-Zbuild-std"]) &&
        contains("Cargo.toml", 'exclude = ["spikes"]'),
      detail: "S1 spike (outside the workspace) with recorded Chrome + Firefox results",
    }),
    () => ({
      ok: contains("docs/design/hprof-large-file-performance.md", "**S1 通过**"),
      detail: "D14 / D21 / M0 updated with the S1 result",
    }),
  ],
};

FEATURE_CHECKS["feat-090"] = {
  cargo: ["summary_histogram_query_sorts_filters_and_pages"],
  static: [
    nodeScriptCheck("scripts/test-import-files.mjs", "import-files tests incl. HPROF sniffing (plain, HotSpot -gz, gzip)"),
    () => ({
      ok:
        containsAll("web/src/heap.worker.ts", ["FileReaderSync", "HeapSession.open", "readInto"]) &&
        containsAll("web/src/heapAnalyzer.ts", ["terminate()", "HeapWorkerCrashed", "HeapCancelled"]) &&
        containsAll("crates/jblock-heap/src/wasm.rs", ["pub struct HeapSession", "serialize_maps_as_objects(true)", "MemberReader"]),
      detail: "lazy heap worker: synchronous FileReaderSync slices, Rust gzip, cancel = terminate, crash reported",
    }),
    () => ({
      ok:
        containsAll("web/src/App.tsx", ["splitHeapFiles(files)", 'data-testid="heap-cancel"', 'data-testid="heap-progress"', "t(\"heap.crashed\")"]) &&
        containsAll("web/src/HeapResults.tsx", ['data-testid="heap-histogram"', 'data-testid="heap-arrays"', 'data-testid="heap-roots"', 'data-testid="heap-threads"', "backend.histogram("]) &&
        // feat-102: the views query a backend; the worker's routes heapHistogram().
        contains("web/src/heapAnalyzer.ts", "histogram: heapHistogram,") &&
        ["en", "zh", "pt", "es", "nl", "fr", "ja", "ko"].every((l) => contains("web/src/i18n/heapMessages.ts", `const heap${l[0].toUpperCase()}${l[1]}: HeapCatalog`) || l === "en") &&
        contains("README.md", "HPROF 堆转储分析"),
      detail: "heap detected before the binary skip, progress + cancel overlay, heap report page, 8 locales, README",
    }),
  ],
};

FEATURE_CHECKS["feat-091"] = {
  cargo: [
    "idmap_compact_and_full_variants",
    "idmap_skewed_distribution",
    "index_synthetic_graph_is_exact",
    "index_matches_reference_counts",
    "index_presized_and_grown_columns_agree",
    "index_shallow_sizes_match_summary",
    "index_rejects_duplicate_ids_and_survives_truncation",
  ],
  static: [
    () => ({
      ok:
        containsAll("crates/jblock-heap/src/index.rs", ["try_reserve_exact", "IndexError::OutOfMemory", "pub fn build_index"]) &&
        contains("crates/jblock-heap/src/idmap.rs", "pub type ObjIdx = u32;") &&
        ["jdk21-all", "jdk21-live", "jdk8-live"].every((s) => contains(`tests/fixtures/heap/${s}.counts.json`, '"edges"')),
      detail: "explicit-width columns with fallible allocation; edge counts from the independent Python reference",
    }),
  ],
};

FEATURE_CHECKS["feat-092"] = {
  cargo: [
    "dominators_match_reference_on_random_graphs",
    "dominators_deep_chain_does_not_recurse",
    "dominators_fixture_workload_retained_sizes",
    "dominators_unreachable_discarded_or_kept",
    "summary_field_layout_follows_the_jdk",
    "dominators_match_eclipse_mat",
  ],
  static: [
    () => ({
      ok:
        containsAll("crates/jblock-heap/src/dominator.rs", ["pub keep_unreachable: bool", "pub fn path_to_root", "Semi-NCA", "iterative path compression"]) &&
        !/fn \w+\([^)]*\)[^{]*\{[^}]*\b(dfs|compress)\(/.test(readText("crates/jblock-heap/src/dominator.rs")),
      detail: "iterative LT/Semi-NCA dominators, retained sizes, BFS root paths, keep_unreachable option (U3)",
    }),
    () => ({
      ok:
        contains("docs/design/hprof-large-file-performance.md", "### 5.6 与 Eclipse MAT 1.17 逐对象对照") &&
        contains("scripts/compare-with-mat.py", "retained equal after removing the class-mirror convention") &&
        contains("crates/jblock-heap/src/index.rs", "pub fn dominator_roots"),
      detail: "Eclipse MAT per-object comparison recorded; thread locals attached to threads as in MAT",
    }),
  ],
};

FEATURE_CHECKS["feat-093"] = {
  cargo: ["estimate_reference_counts_are_exact_on_fixtures", "estimate_tracks_index_and_result_sizes"],
  static: [
    () => ({
      ok:
        containsAll("crates/jblock-heap/src/estimate.rs", ["WASM32_BUDGET", "WASM64_BUDGET", "pub fn estimate"]) &&
        contains("crates/jblock-heap/src/summary.rs", "pub struct ReferenceStats") &&
        contains("docs/design/hprof-large-file-performance.md", "### 5.3 容量模型（M2 实测"),
      detail: "estimate from the summary pass, budgets, measured capacity model in the design doc",
    }),
  ],
};

FEATURE_CHECKS["feat-094"] = {
  cargo: [
    "inspect_fields_strings_and_thread_names",
    "inspect_reference_names",
    "report_retained_by_class_and_pages",
    "report_path_to_root_names_references",
    "cli_heap_dominators_retained_and_path",
    "cli_heap_keep_unreachable_and_gzip_paths",
  ],
  static: [
    () => ({
      ok:
        containsAll("crates/jblock-heap/src/wasm.rs", ["pub fn analyze(", "pub fn dominators(", "pub fn retained(", "pub fn path("]) &&
        containsAll("web/src/HeapResults.tsx", ['data-testid="heap-dominators"', 'data-testid="heap-retained"', 'data-testid="heap-path-panel"', 'data-testid="heap-keep-unreachable"', 'data-testid="heap-too-large"']) &&
        containsAll("web/src/App.tsx", ["analyzeHeap(", "summary.estimate.peak_bytes <= summary.budget"]),
      detail: "web: analysis after the summary when the estimate fits, retained table, dominator tree, path panel, degrade message",
    }),
    () => ({
      ok:
        containsAll("src/bin/jblock.rs", ['long = "keep-unreachable"', 'long = "path"']) &&
        containsAll("src/cli/render.rs", ['"dominators" => Some(Self::Dominators)', '"retained" => Some(Self::Retained)']) &&
        contains("README.md", "GC Root 路径"),
      detail: "CLI sections / flags and README",
    }),
  ],
};

FEATURE_CHECKS["feat-095"] = {
  cargo: [],
  static: [
    nodeScriptCheck("scripts/test-heap-engine.mjs", "engine choice + Memory64 probe tests"),
    () => ({
      ok:
        containsAll("scripts/build-heap-wasm64.sh", ["wasm64-unknown-unknown", "-Zbuild-std", "web/src/wasm-heap64"]) &&
        contains("web/src/heap.worker.ts", 'import.meta.glob<HeapModule>("./wasm-heap64/jblock_heap.js")') &&
        containsAll("web/src/App.tsx", ["chooseHeapEngine(", "suggestWasm64("]) &&
        contains("web/vite.config.ts", 'format: "es"') &&
        contains(".github/workflows/ci.yml", "Build wasm64 heap analyzer (optional)"),
      detail: "optional wasm64 artifact, runtime choice by size + Memory64, 64-bit switch, CI optional step",
    }),
  ],
};

FEATURE_CHECKS["feat-096"] = {
  cargo: [],
  static: [
    () => ({
      ok:
        containsAll(".github/workflows/ci.yml", ['tags: ["v*"]', "name: Release CLI", "startsWith(github.ref, 'refs/tags/v')", "gh release create", "SHA256SUMS", "contents: write"]),
      detail: "tag-triggered release job attaching the three CLI binaries + checksums",
    }),
    () => ({
      ok:
        contains("web/src/cliRelease.ts", "https://github.com/zenuo/jblock/releases") &&
        containsAll("web/src/HelpModal.tsx", ['data-testid="help-heap"', "CLI_RELEASES_URL"]) &&
        contains("web/src/HeapResults.tsx", 'data-testid="heap-cli-link"') &&
        contains("README.md", "CLI Release"),
      detail: "help modal + too-large banner link to the releases page; README",
    }),
  ],
};

FEATURE_CHECKS["feat-097"] = {
  cargo: [],
  static: [
    () => {
      const files = ["jdk21-threads.hprof.gz", "jdk8-threads.hprof.gz"];
      const bad = files.filter((n) => !fileNonEmpty(`tests/fixtures/heap/${n}`, 100_000) || statSync(path.join(ROOT, `tests/fixtures/heap/${n}`)).size >= 2 * 1024 * 1024);
      return { ok: bad.length === 0, detail: bad.length ? `missing or ≥ 2 MB: ${bad.join(", ")}` : "thread / leak fixtures for JDK 21 and 8, each < 2 MB" };
    },
    () => {
      const ok = ["jdk21", "jdk8"].every((v) => {
        const j = JSON.parse(readText(`tests/fixtures/heap/${v}-threads.mat-suspects.json`));
        return j.suspects.length === 3 && j.suspects.some((s) => s.kind === "thread" && s.thread === "jblock-holder") &&
          contains(`tests/fixtures/heap/${v}-threads.mat-threads.csv`, "jblock-tl-owner");
      });
      return {
        ok: ok && containsAll("scripts/capture-heap-dumps.sh", ["threads)", "ThreadLeakWorkload"]) && contains("scripts/mat-suspects.py", "Leak Suspects"),
        detail: "MAT Leak Suspects (3 suspects incl. the jblock-holder thread) and thread overview expectations",
      };
    },
  ],
};

FEATURE_CHECKS["feat-098"] = {
  cargo: [
    "thread_state_follows_jvmti_bits",
    "threads_match_eclipse_mat_overview",
    "thread_details_attribute_locals_to_frames",
    "cli_heap_thread_overview_and_locals",
  ],
  static: [
    () => ({
      ok:
        containsAll("crates/jblock-heap/src/threads.rs", ["pub fn thread_overview(", "pub fn thread_details(", "max_local_retained"]) &&
        containsAll("crates/jblock-heap/src/wasm.rs", ["pub fn threads(", "js_name = threadDetails"]) &&
        containsAll("src/cli/heap.rs", ["fn render_thread_overview(", "fn local_kind("]),
      detail: "heap crate thread overview / details, wasm bindings, CLI THREADS table with locals",
    }),
    () => ({
      ok:
        containsAll("web/src/HeapResults.tsx", ['data-testid="heap-thread-table"', "heap-thread-details-", 'data-testid="heap-threads-filter"']) &&
        containsAll("web/src/heapAnalyzer.ts", ["heapThreads(", "heapThreadDetails("]) &&
        contains("web/src/i18n/heapMessages.ts", '"heap.local.java-frame"'),
      detail: "web: sortable / filterable thread table, expandable frames with locals, 8-locale strings",
    }),
  ],
};

FEATURE_CHECKS["feat-099"] = {
  cargo: [
    "suspects_match_eclipse_mat",
    "suspect_consumers_match_eclipse_mat",
    "suspects_follow_the_threshold",
    "common_path_ends_at_the_shared_container",
    "cli_heap_leak_suspects",
  ],
  static: [
    () => ({
      ok:
        containsAll("crates/jblock-heap/src/suspects.rs", ["pub fn leak_suspects(", "pub fn accumulation_chain(", "pub fn common_path(", "DEFAULT_THRESHOLD_PERCENT: u32 = 10", "BIG_DROP_RATIO: f64 = 0.7"]) &&
        contains("crates/jblock-heap/src/wasm.rs", "pub fn suspects(") &&
        containsAll("src/cli/heap.rs", ["fn render_suspects(", "Section::Suspects"]) &&
        contains("src/bin/jblock.rs", 'long = "suspect-threshold"'),
      detail: "heap crate Leak Suspects (p = 10%, r = 0.7, common path for groups), wasm binding, CLI section + threshold flag",
    }),
    () => ({
      ok:
        containsAll("web/src/HeapResults.tsx", ['data-testid="heap-suspects"', 'data-testid="heap-suspects-threshold"', "<SuspectsPanel"]) &&
        contains("web/src/reportNav.ts", '"heap-suspects"') &&
        contains("web/src/i18n/heapMessages.ts", '"heap.suspects.desc.thread"') &&
        contains("docs/design/heap-thread-leak-analysis.md", "对照结论（feat-099"),
      detail: "web: first report block after the overview with threshold input (8 locales); design doc records the MAT comparison",
    }),
  ],
};

FEATURE_CHECKS["feat-100"] = {
  cargo: [
    "name_templates_replace_numbers",
    "orphaned_executors_match_the_scenario",
    "thread_locals_and_stale_entries_counted_exactly",
    "findings_on_the_scenario",
    "rule_thresholds",
    "references_mark_their_referent",
    "cli_heap_thread_leaks",
    "detects_pool_per_call_in_one_dump",
    "thread_leak_series_names_growing_templates",
  ],
  static: [
    nodeScriptCheck("scripts/test-heap-findings.mjs", "heap thread-leak findings render tests (5 rules x 8 locales)"),
    () => ({
      ok:
        containsAll("crates/jblock-heap/src/threadleaks.rs", ["pub fn thread_leaks(", "fn reachable_without(", "RootKind::MonitorUsed", "strong_outbound"]) &&
        containsAll("crates/jblock-heap/src/index.rs", ["REFERENT_LAST", "pub fn referent("]) &&
        contains("crates/jblock-heap/src/wasm.rs", "js_name = threadLeaks") &&
        containsAll("src/cli/heap.rs", ["fn render_thread_leaks(", "Section::ThreadLeaks"]),
      detail: "heap crate thread leaks (templates, executors, orphan BFS without referents / phantom refs / monitor roots, ThreadLocals, HT01–HT05), wasm, CLI section",
    }),
    () => ({
      ok:
        containsAll("web/src/HeapResults.tsx", ['data-testid="heap-thread-leaks"', 'data-testid="heap-leak-executors"', 'data-testid="heap-leak-threadlocals"']) &&
        contains("web/src/reportNav.ts", '"heap-thread-leaks"') &&
        containsAll("src/parser.rs", ["fn detect_pool_per_call(", "pub struct TemplateCount"]) &&
        contains("web/src/analysisUi.ts", "findings.poolPerCallTitle") &&
        contains("docs/design/heap-thread-leak-analysis.md", "实现结论（feat-100"),
      detail: "web thread-leaks block (8 locales); thread-dump pool-per-call + series template growth; design doc conclusions",
    }),
  ],
};

FEATURE_CHECKS["feat-101"] = {
  cargo: [],
  static: [
    () => ({
      ok: readFileSync(path.join(ROOT, "web/src/sampleHeap.hprof.gz")).equals(
        readFileSync(path.join(ROOT, "tests/fixtures/heap/jdk8-threads.hprof.gz")),
      ),
      detail: "heap sample is a byte copy of the jdk8-threads fixture",
    }),
    () => ({
      ok:
        containsAll("web/src/SampleMenu.tsx", ['data-testid="load-sample"', '"load-thread-sample"', '"load-gc-sample"', '"load-heap-sample"']) &&
        containsAll("web/src/App.tsx", ["<SampleMenu", "sampleHeap.hprof.gz?url"]) &&
        !contains("web/src/App.tsx", "gcSampleControl") &&
        ["en", "zh", "pt", "es", "nl", "fr", "ja", "ko"].every((l) =>
          containsAll(`web/src/i18n/locales/${l}.ts`, ['"app.sampleThread"', '"app.sampleGc"', '"app.sampleHeap"', '"app.sampleHeapHint"']),
        ),
      detail: "one Load sample menu (thread dump / GC log / heap dump) in 8 locales",
    }),
  ],
};

FEATURE_CHECKS["feat-102"] = {
  cargo: ["top_suspects_carry_complete_stacks", "suspects_match_eclipse_mat", "cli_heap_leak_suspects", "cli_heap_gzip_inputs", "cli_heap_text_report"],
  static: [
    nodeScriptCheck("scripts/test-heap-report.mjs", "CLI heap reports: sniffing, parsing, report backend (fixture jdk8-threads.report.json.gz)"),
    nodeScriptCheck("scripts/test-import-files.mjs", "import-files tests (heap dumps still split first)"),
    () => ({
      ok:
        containsAll("crates/jblock-heap/src/suspects.rs", ["pub const FULL_STACK_SUSPECTS: usize = 4;", "pub struct SuspectStack", "fn suspect_stacks("]) &&
        containsAll("src/cli/heap.rs", ["fn render_suspect_stack(", "struct HeapJson<'a>", "generator: &'a str"]) &&
        containsAll("web/src/heapTypes.ts", ["export const FULL_STACK_SUSPECTS = 4;", "stacks: SuspectStack[];", "held: number[];"]) &&
        contains("src/cli/heap.rs", "◀ suspect") &&
        containsAll("scripts/capture-heap-dumps.sh", ["  stacks)", "WORKLOAD=StackLeakWorkload"]) &&
        fileExists("scripts/heap-capture/StackLeakWorkload.java"),
      detail: "complete stacks of the largest 4 suspects, holding frame ▶ and local ◀ (Rust, CLI text + JSON, TS types); JSON leads with generator / version; multi-GB stack-held corpus workload",
    }),
    () => ({
      ok:
        containsAll("web/src/HeapResults.tsx", ["function SuspectStackView(", "HeapBackendContext", 'data-testid="heap-report-hint"', 'data-testid="heap-report-banner"', "heap-suspect-share"]) &&
        containsAll("web/src/App.tsx", ["openHeapReport", "parseHeapReport", "report={heapReport}"]) &&
        contains("web/src/importFiles.ts", "export async function isHeapReportFile(") &&
        contains("web/src/heapAnalyzer.ts", "export const workerBackend: HeapBackend") &&
        ["en", "zh", "pt", "es", "nl", "fr", "ja", "ko"].length === 8 &&
        (readText("web/src/i18n/heapMessages.ts").match(/"heap\.report\.banner"/g) ?? []).length === 8 &&
        (readText("web/src/i18n/heapMessages.ts").match(/"heap\.suspects\.stackMarked"/g) ?? []).length === 8,
      detail: "web: suspect stacks, metrics-first cards, CLI report import (any dump size), hints, 8 locales",
    }),
    () => ({
      ok:
        containsAll("web/src/Results.tsx", ['className="state-share"', "formatStateShare("]) &&
        contains("web/src/GcDistCharts.tsx", "formatPct((100 * c.total_pause_ms) / all)") &&
        contains("src/cli/gc.rs", '"%", "Total", "Count", "Max"') &&
        contains("src/cli/render.rs", "Share and count first, one state per line."),
      detail: "metrics on the left: thread states and GC causes (web, HTML export, CLI)",
    }),
  ],
};

FEATURE_CHECKS["feat-103"] = {
  cargo: [],
  static: [
    () => {
      const app = readText("web/src/App.tsx");
      const header = app.indexOf('className="app-header-row"');
      const toolbar = app.indexOf('className="workspace-toolbar controls"');
      const actions = app.indexOf('className="header-actions"');
      return {
        ok: header >= 0 && header < toolbar && toolbar < actions && app.indexOf("</header>") > actions,
        detail: "results toolbar (choose / add / folder / paste) sits in the logo row, before the header icons",
      };
    },
    () => {
      const css = readText("web/src/index.css");
      const toolbar = css.match(/^\.workspace-toolbar\s*\{([^}]*)\}/m);
      const filename = css.match(/^\.dump-filename\s*\{([^}]*)\}/m);
      return {
        ok:
          Boolean(toolbar) &&
          !/background\s*:|box-shadow\s*:|border\s*:/i.test(toolbar[1]) &&
          Boolean(filename) &&
          /min-width\s*:\s*4rem/.test(filename[1]) &&
          /\.app-header-row > \.workspace-toolbar\s*\{[^}]*order\s*:\s*3/.test(css),
        detail: "flat inline toolbar; filename shrinks first; own row on narrow screens",
      };
    },
    () => {
      const css = readText("web/src/index.css");
      const shell = css.match(/^\.app\.has-results,\s*\.app\.report\s*\{([^}]*)\}/m);
      const table = css.match(/^\.table-scroll > table\s*\{([^}]*)\}/m);
      return {
        ok:
          Boolean(shell) &&
          /max-width\s*:\s*none/.test(shell[1]) &&
          /padding\s*:\s*0\.75rem 0 2\.25rem/.test(shell[1]) &&
          Boolean(table) &&
          /width\s*:\s*max-content/.test(table[1]) &&
          contains("web/src/index.css", ".heap-dom-object-line") &&
          !/^\.heap-dom-object\s*\{/m.test(css),
        detail: "results shell spans the viewport with no side gutter; table cells stay on one line; heap object cells stay table cells",
      };
    },
    () => ({
      ok:
        contains("web/src/GcEventTable.tsx", "function columnTemplate") &&
        contains("web/src/GcEventTable.tsx", '"--gc-cols"') &&
        contains("web/src/index.css", "var(\n    --gc-cols") &&
        contains("web/src/index.css", "--gc-min: 51.5rem") &&
        !contains("web/src/index.css", "min-width: 1100px"),
      detail: "GC event columns sized by content above small minimums (all 9 fit a ~900px panel)",
    }),
  ],
};

function run(cmd, cmdArgs, opts = {}) {
  const res = spawnSync(cmd, cmdArgs, {
    cwd: ROOT,
    encoding: "utf8",
    maxBuffer: 32 * 1024 * 1024,
    ...opts,
  });
  return {
    status: res.status ?? 1,
    stdout: res.stdout || "",
    stderr: res.stderr || "",
  };
}

function collectCargoTestNames() {
  // List tests without running (fast discovery).
  const listed = run("cargo", ["test", "--workspace", "--lib", "--features", "cli", "--", "--list"]);
  const names = new Set();
  for (const line of `${listed.stdout}\n${listed.stderr}`.split("\n")) {
    // e.g. "parser::tests::detects_jstack_format: test"
    const m = line.match(/^(\S+):\s*test\s*$/);
    if (m) names.add(m[1].trim());
  }
  return { listed, names };
}

function runCargoTests(testNames) {
  if (testNames.length === 0) {
    return { status: 0, stdout: "", stderr: "", passed: new Set(), failed: [] };
  }
  // Run selected tests in one cargo invocation via multiple --exact filters is awkward;
  // run the whole lib suite once and parse results — more reliable for e2e recording.
  const res = run("cargo", ["test", "--workspace", "--lib", "--features", "cli", "--", "--test-threads=8"]);
  const passed = new Set();
  const failed = [];
  for (const line of `${res.stdout}\n${res.stderr}`.split("\n")) {
    const ok = line.match(/^test\s+(\S+)\s+\.\.\.\s+ok\b/);
    if (ok) passed.add(ok[1]);
    const bad = line.match(/^test\s+(\S+)\s+\.\.\.\s+FAILED\b/);
    if (bad) failed.push(bad[1]);
  }
  return { ...res, passed, failed };
}

function resolveTestName(available, shortName) {
  if (available.has(shortName)) return shortName;
  // cargo --list uses module::name; match by suffix
  for (const n of available) {
    if (n === shortName || n.endsWith(`::${shortName}`)) return n;
  }
  return null;
}

function runWebGates() {
  const steps = [];
  const install = run("pnpm", ["-C", "web", "install"]);
  steps.push({
    name: "pnpm install",
    ok: install.status === 0,
    detail: install.status === 0 ? "ok" : (install.stderr || install.stdout).slice(-400),
  });
  if (install.status !== 0) return steps;

  for (const script of ["wasm", "lint", "typecheck", "build"]) {
    const r = run("pnpm", ["-C", "web", "run", script]);
    steps.push({
      name: `pnpm ${script}`,
      ok: r.status === 0,
      detail: r.status === 0 ? "ok" : (r.stderr || r.stdout).slice(-500),
    });
    if (r.status !== 0) break;
  }
  return steps;
}

function main() {
  const featureList = JSON.parse(readText("feature_list.json"));
  const features = featureList.features || featureList;
  if (!Array.isArray(features)) {
    console.error("feature_list.json missing features[]");
    process.exit(2);
  }

  console.log("=== e2e feature matrix ===");
  console.log(`features in list: ${features.length}`);

  const { names: availableTests, listed } = collectCargoTestNames();
  if (listed.status !== 0 && availableTests.size === 0) {
    console.error("cargo test --list failed");
    console.error(listed.stderr || listed.stdout);
    process.exit(1);
  }
  console.log(`cargo lib tests discovered: ${availableTests.size}`);

  const cargoRun = runCargoTests([...availableTests]);
  console.log(
    `cargo lib result: status=${cargoRun.status} passed=${cargoRun.passed.size} failed=${cargoRun.failed.length}`,
  );

  let webSteps = [];
  if (!SKIP_WEB && !CARGO_ONLY) {
    console.log("=== web gates ===");
    webSteps = runWebGates();
    for (const s of webSteps) {
      console.log(`  ${s.ok ? "PASS" : "FAIL"} ${s.name}`);
    }
  }

  const webOk = webSteps.length === 0 || webSteps.every((s) => s.ok);
  const results = [];
  let passCount = 0;
  let failCount = 0;

  for (const feat of features) {
    const id = feat.id;
    const spec = FEATURE_CHECKS[id];
    const checks = [];

    // Pending/planned features may only document acceptance criteria; do not fail the matrix.
    if (feat.status !== "done") {
      const acceptance = Array.isArray(feat.acceptance) ? feat.acceptance : [];
      checks.push({
        name: "pending",
        ok: acceptance.length > 0,
        detail:
          acceptance.length > 0
            ? `skipped (status=${feat.status}); ${acceptance.length} acceptance criteria recorded`
            : `status=${feat.status} but acceptance[] is missing — add criteria before implementing`,
      });
      const okPending = checks.every((c) => c.ok);
      if (okPending) passCount += 1;
      else failCount += 1;
      results.push({
        id,
        name: feat.name,
        status_in_list: feat.status,
        ok: okPending,
        checks,
      });
      console.log(`${okPending ? "PASS" : "FAIL"} ${id} — ${feat.name}`);
      for (const c of checks.filter((x) => !x.ok)) {
        console.log(`       ✗ ${c.name}: ${c.detail}`);
      }
      continue;
    }

    if (!spec) {
      checks.push({
        name: "mapping",
        ok: false,
        detail: "no e2e check mapping defined for this feature",
      });
    } else {
      for (const short of spec.cargo || []) {
        const full = resolveTestName(availableTests, short);
        if (!full) {
          checks.push({
            name: `cargo:${short}`,
            ok: false,
            detail: "test not found in cargo --list",
          });
          continue;
        }
        const ok = cargoRun.passed.has(full) && !cargoRun.failed.includes(full);
        checks.push({
          name: `cargo:${short}`,
          ok,
          detail: ok ? `passed as ${full}` : `did not pass (${full})`,
        });
      }
      for (const fn of spec.static || []) {
        const r = fn();
        checks.push({ name: `static:${r.detail}`, ok: r.ok, detail: r.detail });
      }
    }

    // Shared web gate attachment for UI-heavy features when web ran.
    if (!SKIP_WEB && !CARGO_ONLY && webSteps.length && ["feat-001", "feat-004", "feat-020"].includes(id)) {
      checks.push({
        name: "web-gates",
        ok: webOk,
        detail: webOk ? "wasm/lint/typecheck/build ok" : "web gate failed",
      });
    }

    const ok = checks.every((c) => c.ok);
    if (ok) passCount += 1;
    else failCount += 1;

    results.push({
      id,
      name: feat.name,
      status_in_list: feat.status,
      ok,
      checks,
    });

    console.log(`${ok ? "PASS" : "FAIL"} ${id} — ${feat.name}`);
    for (const c of checks.filter((x) => !x.ok)) {
      console.log(`       ✗ ${c.name}: ${c.detail}`);
    }
  }

  const unmapped = [...Object.keys(FEATURE_CHECKS)].filter(
    (id) => !features.some((f) => f.id === id),
  );

  const report = {
    generated_at: new Date().toISOString(),
    root: ROOT,
    summary: {
      total: features.length,
      pass: passCount,
      fail: failCount,
      cargo_status: cargoRun.status,
      cargo_passed: cargoRun.passed.size,
      cargo_failed: cargoRun.failed,
      web_ok: SKIP_WEB || CARGO_ONLY ? null : webOk,
      unmapped_checks: unmapped,
    },
    web_steps: webSteps,
    features: results,
  };

  mkdirSync(OUT_DIR, { recursive: true });
  writeFileSync(OUT_FILE, JSON.stringify(report, null, 2) + "\n");
  console.log(`\nWrote ${path.relative(ROOT, OUT_FILE)}`);
  console.log(`Summary: ${passCount}/${features.length} features PASS`);

  if (failCount > 0 || cargoRun.status !== 0 || (webOk === false)) {
    process.exit(1);
  }
}

main();

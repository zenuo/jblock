# Session Progress Log

## Current State

**Last Updated:** 2026-12-11
**Active Feature:** feat-103 results toolbar in the logo row; results width sized for full tables — done

### What's Done

- [x] Results page: Choose files / Add files / Choose folder / Paste (+ Export HTML, file name) moved from the separate toolbar card into the logo row (`App.tsx` `.app-header-row`); flat compact buttons, file name takes the spare width and ellipsizes first, own row at ≤ 960px. Content now starts at 75px instead of 150px.
- [x] Width: `.app.has-results` / `.app.report` span the whole viewport — max-width none (was 1440px), side padding 0 (header keeps 0.75rem); table cells stay on one line (`.table-scroll > table` max-content; a first try with width 100% + wrapping was rejected by the user: no two-line cells); heap object cells (`.heap-dom-object`) no longer `display: flex` on the `<td>` (inner `.heap-dom-object-line`, min 12rem instead of 22rem); GC event grid columns sized by content (`columnTemplate` → `--gc-cols`) above small minimums, titles on cause / old / CPU.

### What's In Progress

- [ ] (none)

### What's Next

1. Publish: push `main` — outward-facing, ask first.
2. Firefox / Safari not checked for the header + grid changes (Chrome only).

### Decisions Made

- GC rows are separate absolutely-positioned grids (virtualized), so columns cannot use auto / max-content; widths come from the first page of the current query (stable while scrolling) as `minmax(min, chars × em)`, and grid's equal growth completes short columns first. Spare width goes between columns (`justify-content: space-between`).
- User preference: no wrapped (two-line) table cells and no side gutters — width comes from using the full viewport, a table wider than its panel scrolls.

### Unresolved Risks

- The 700px thread view is wider than the viewport (803px; 815px before this work) — pre-existing.
- At 1280px the longest GC columns (heap / old / CPU / source) ellipsize; full text is in the cell title. At 961–1023px, ja / fr / pt / nl headers wrap the file name (74–78px tall).

## Evidence of Completion

```text
$ ./init.sh   # exit=0
cargo test --workspace --features cli: 199 + 63 passed; 0 failed
pnpm wasm / lint / typecheck / build: ok
node scripts/e2e-features.mjs --skip-web: 103/103 features PASS
Headless Chrome (vite preview :4317, /tmp/jblock-browser/measure2.mjs, header-locales.mjs, gc-shot.mjs):
  before: content top 150px (GC 219), toolbar card at 75px; GC events 1416px in 976/1134px panels; app 1440px at 1920
  after:  content top 75px (GC 143), toolbar in header (51px, all 8 locales at >= 1280, no overflow at 700-1440);
          no horizontal table scroll at 1280/1440/1920 (threads, GC, heap: sample + corpus-100m.hprof), cells on one line;
          panel 1014/1174/1654px at 1280/1440/1920 (was 976/1134/1134), nav at x=0, no page overflow at 1280/1920
```

## Previous Session (2026-12-11, feat-102 heap leak suspects)

**Last Updated:** 2026-12-11
**Active Feature:** feat-102 heap leak suspects for any dump size on the web; complete stacks of the top 4 suspects; metrics (share / size) on the left — done

### What's Done

- [x] Leak suspects: the largest 4 (`FULL_STACK_SUSPECTS`) carry up to 3 complete thread stacks each (holding frame ▶ and the holding local ◀ marked) (suspect thread / thread on the GC-root path / threads whose locals belong to, retain or sit below the suspect), frames holding the suspect marked ▶ — Rust (`suspects.rs`), CLI text + JSON, web cards
- [x] > 3 GB dumps on the web: wasm64 (already on Pages) analyzes the 4.0 GB / 73 M-object corpus dump in Chrome (suspects after 27 s); when the browser cannot (wasm32 only, Safari, > 12 GiB, worker OOM) the page offers `jblock <dump> -j > <dump>.json`, and that JSON opens in the page as a heap report (`heapReport.ts`: report backend for every heap view; suspects with stacks, thread leaks, threads with frames, tables)
- [x] CLI JSON: `generator` / `version` first (struct serialization keeps order; the page sniffs the head, tail too for re-saved JSON), `compressed`, every thread's frames, 200 rows by default
- [x] Metrics on the left: CLI suspects / path / locals / all heap tables / HT findings / thread templates / executors, thread-dump SUMMARY (share, count, state per line), GC causes table; web suspect cards (large share + size left), path / local / member rows, histogram / retained / dominators / arrays / roots / threads / templates / executors / ThreadLocals tables, thread states, GC causes (page + HTML export); suspect sentences rewritten share-first in 8 locales

### What's In Progress

- [ ] (none)

### What's Next

1. Publish: push `main` / tag — outward-facing, ask first.
2. Verify in Firefox 134+ / Edge 133+ by hand (only Chrome was automated).
3. Local browser scripts under /tmp/jblock-browser (check-094 / check-099) assert the old column order / sentences; `check-102.mjs` is the current one.

### Decisions Made

- Stacks only for the largest 4 suspects (as asked) and at most 3 threads each; a thread group's member threads do not mark their own locals; the "below the accumulation point" rule is skipped when that point is a thread. Dominator walks from locals are memoized per suspect (bounded at 4096 steps).
- A CLI report replaces the worker in the page through a `HeapBackend` context rather than a second results component: same views, report limits shown inline (no subtrees, suspect paths only, fixed threshold).

### Unresolved Risks

- Report mode cannot expand dominator subtrees or show paths of arbitrary objects (the page shows the `--path` command instead).
- wasm64 is still built with `continue-on-error` in CI; if nightly breaks, Pages falls back to wasm32 + the CLI report path.

## Evidence of Completion

```text
$ mise exec -- ./init.sh   # exit=0
cargo test --workspace --features cli: 199 + 63 passed; 0 failed
pnpm wasm / lint / typecheck / build: ok
node scripts/e2e-features.mjs --skip-web: Summary: 102/102 features PASS
node scripts/test-heap-report.mjs: all assertions passed
browser (local Chrome, /tmp/jblock-browser/check-102.mjs, vite preview of the production build):
  jdk21-threads: suspect 1 "39.5% / 4.51 MB" first, no-stack note; suspect 3 stack of jblock-holder 12 frames, ▶ level3 with 17.5% 2.00 MB byte[]; main stack; zh; tables start with "% of heap"
  CLI report of the same dump: banner, threshold fixed, 12-frame stack, thread frames, HT01, --path hint
  4.0 GB corpus (3,986,937,168 B, 73.3 M objects): ?heapEngine=wasm32 → too large + "jblock corpus-3072m.hprof -j > corpus-3072m.json";
  its CLI report → suspect 99.2% / 2.83 GB; wasm64 in the page → suspects after 27.1 s; no page errors
CLI on the 4.0 GB dump: 15.2 s, peak RSS 4.4 GiB
> 3 GB with thread-held suspects: ./scripts/capture-heap-dumps.sh stacks 3584 → stacks-3584m.hprof (3,807,920,201 B, 1.4 M objects)
  CLI -s suspects: 4 suspects, each with complete stacks; ▶ loadBatch / buildReport / main, ◀ the holding local
    (#3 jblock-session-worker held through a ThreadLocal: 10-frame stack, no marked frame, path via threadLocals)
  Chrome 157 (/tmp/jblock-browser/check-102-big-stacks.mjs chrome): in-page (wasm64) and its CLI JSON report —
    suspects 1–4: 13 / 12 / 10 / 3 frames, marked frame + held local as in the CLI; no page errors
  Follow-up: wasm64 budget per browser (Chromium 15 GiB, Firefox 12 GiB). Chrome 157: 8.45 GB / 156 M objects → suspects 60 s;
    11.5 GB / 217 M objects, estimate 13.54 GiB (> old 12 GiB) → suspects 85 s, peak renderer RSS 12.76 GiB
  Firefox / Edge: NOT verified (the snap Firefox hangs under puppeteer; running a downloaded Firefox build was not permitted; no Edge here)
```

---

## Previous Session (2026-12-10, sample menu)

**Last Updated:** 2026-12-10 (sample menu)
**Active Feature:** feat-101 unified Load sample menu done; before it, heap thread & leak analysis after Eclipse MAT — feat-097 … feat-100 all done (design `docs/design/heap-thread-leak-analysis.md`)

### What's Done

- [x] feat-097 ThreadLeakWorkload fixtures (JDK 21 / 8) + committed MAT Leak Suspects / thread overview expectations
- [x] feat-098 thread overview + stack-frame locals (MAT Thread Overview / Details): same thread set as MAT, retained equal 41/41 (JDK 8), 53/55 (JDK 21, 2 = JDK 15+ field packing)
- [x] feat-099 Leak Suspects identical to MAT's report on both fixtures (3 suspects, bytes, shares, accumulation addresses, thread frame/local, top consumers); defaults p = 10%, r = 0.7 decided from the comparison (design §4.4)
- [x] feat-101 one "Load sample" dropdown on the home page (thread dump / GC log / new heap dump sample = jdk8-threads fixture, 629 KB asset fetched on demand)
- [x] feat-100 thread leaks beyond MAT: name templates, executor ownership, orphaned executors (exactly the 20 dropped pools + 3 Timers), ThreadLocal values + stale entries (exactly 5), HT01–HT05 (web 8 locales + CLI); thread dumps: single-dump "new pool per call" + series growth per template

### What's In Progress

- [ ] (none)

### What's Next

1. Publish: push `main` (7 local commits after 9bcd329, the user's last push), tag `v0.1.0` for the release job — both outward-facing, ask first.
2. Optional: thread-leak legend modal still describes the cross-dump case only (single-dump pool-per-call hits reuse it).
3. M4 items from the HPROF plan only if real dumps need them.

### Decisions Made

- Orphan check = one BFS from GC roots that skips worker threads, `Reference.referent`, PhantomReferences (Cleaner actions) and MonitorUsed roots; the index keeps a Reference's referent as its last edge and flags it in the kind byte (no memory cost, MAT parity unchanged).
- Dropped `java.util.Timer` objects are absent from dumps; a Timer is identified by its `TaskQueue`.
- HT02 needs a pool and a thread number in the template (or ≥ 20 real executors) — fixed a false positive on `worker-#` found on the 2.6 GB corpus. HT05 counts only locals the thread dominates.
- Leak suspects: class groups only over the remaining top-level dominators; group accumulation via MAT's common path (> 80% of members).

### Unresolved Risks

- Thread-leak rules are verified on the scenario fixtures and synthetic inputs, not yet on real production dumps (no MAT equivalent to compare against).
- Local wasm64 artifacts (`web/src/wasm-heap64/`, gitignored) go stale after Rust changes; rebuild with `scripts/build-heap-wasm64.sh` before browser checks with `?heapEngine=wasm64` (CI builds it fresh).
- Browser timings: on this machine today the 2.6 GB corpus takes 16.85 s to the analysis in Chrome 157 wasm64 vs 16.7 s for the feat-099 build (same script); earlier 12.5 s figure was measured under different conditions.

### Evidence

- `./init.sh` exit 0 (see feat-097…100 evidence in feature_list.json; e2e per-feature results in harness/e2e-results.json).
- Browser (/tmp/jblock-browser, Chrome): check-098, check-099, check-100, check-100-td, plus regressions check-094 / check-095 — all ✓, no page errors.

---

## Previous Session (2026-12-10, HPROF large-file work)

**Last Updated:** 2026-12-10 (MAT comparison + alignment)
**Active Feature:** HPROF heap dump analysis — feat-083 … feat-096 all done (plan `docs/design/hprof-large-file-performance.md`)

### What's Done

- [x] Plan + review decisions (§8), task split §6.1
- [x] M0: feat-083 corpus / fixtures, feat-084 S1 wasm64 (Chrome + Firefox), feat-087 S2 scan throughput (~2.1 GB/s wasm), S3 HotSpot -gz layout (feat-089)
- [x] M1: feat-085 workspace + heap crate, feat-086 push scanner, feat-088 streaming summary + CLI, feat-089 gzip (Rust inflate everywhere), feat-090 web heap page
- [x] M2: feat-091 object index (29.8 B/object), feat-092 dominators / retained / root paths, feat-093 memory estimate (within 1%), feat-094 dominator UI (web + CLI)
- [x] M3: feat-095 optional wasm64 engine + runtime choice; feat-096 CLI GitHub Release + web links
- Headline: 2.6 GB / 49.4 M-object dump → summary 1.8 s, full dominator analysis 12.0 s (Chrome wasm32) / 12.5 s (wasm64), Firefox wasm64 20.1 s; CLI summary 0.43 s, index + dominators ~8 s natively.

### What's In Progress

- [ ] (none)

### What's Next

0. Thread / leak analysis after Eclipse MAT: design `docs/design/heap-thread-leak-analysis.md` (draft, review questions in §8), tasks feat-097 … feat-100 registered as planned.
1. Publish: push `main`, then tag `v0.1.0` to exercise the new release job (both outward-facing; not done).
2. M4 only if real dumps need it: OPFS index cache, `.jbidx`, dominators in a separate worker, multi-worker scanning; OQL / object inspector / OOM correlation belong to a separate feature-layer design.

### Decisions Made

- Heap analyzer is its own crate / wasm module; `default-members = ["."]` because wasm-pack at the root otherwise bindgens the heap artifact; all gates use `cargo test --workspace`.
- Gzip is inflated in Rust everywhere (browser DecompressionStream rejects multi-member gzip); HotSpot -gz gets random access through its member table.
- Shallow sizes share MAT's blind spots (VM-injected fields, @Contended padding, Class mirrors) — documented, not patched.
- keep_unreachable seeds each unreachable component at its entry points (a garbage chain head retains the chain).
- Engine choice happens before the summary (session lives in one module's memory): estimated dump > 2 GiB + Memory64 → wasm64; otherwise a "64-bit engine" button when the wasm32 estimate does not fit.
- Vite workers build as ES modules (dynamic import of the optional wasm64 build).

### Unresolved Risks

- Eclipse MAT 1.17 comparison (2026-12-10, design doc §5.6): JDK 8 identical for every object, JDK 21 identical except 9 objects where jblock follows the JVM's JDK 15+ field layout; class objects now follow MAT (static fields only). MAT's exports are committed fixtures checked by `dominators_match_eclipse_mat`.
- The release job has only been dry-run locally; the first real tag will be its first run. The CI wasm64 step needs nightly (continue-on-error).
- Browser verification scripts live in /tmp/jblock-browser (puppeteer-core), not in the repo gates; large-corpus numbers come from local runs (~/.cache/jblock-heap-corpus, never committed).
- Main JS bundle +68 kB vs before the heap work (heap UI + 8-locale catalog are not lazy-loaded).

### Evidence

- `./init.sh` exit 0: cargo 193 root + 47 heap tests; lint / typecheck / build ok; e2e 96/96 PASS (harness/e2e-results.json).
- Browser: /tmp/jblock-browser/check-090.mjs, check-094.mjs, check-095.mjs (Chrome 157 + Firefox 158), check-096.mjs — all ✓, no page errors.

---

## Previous Session (2026-11-13)

**Last Updated:** 2026-11-13
**Active Feature:** GC log analysis — feat-068 … feat-082 all done (recommended order completed)

## Status

### What's Done

- [x] Design `docs/design/gc-log-analysis.md` (now marked implemented, deviations recorded)
- [x] feat-068 unified-logging parser + real JDK 21 fixtures (`scripts/capture-gc-logs.sh`)
- [x] feat-071 stats engine (whole log / range; rate intervals < 50 ms merged for KPIs and charts)
- [x] feat-073 multi-file fingerprint / grouping / stitching (JVM start, pid, GC ids, JDK 8 rotation markers)
- [x] feat-074 input-kind detection, wasm `GcSession`, worker protocol, folder / drag-directory / append import, view switch
- [x] feat-075 GC page: uPlot pause timeline + heap chart, brush range → Rust range KPIs, uptime/wall axis
- [x] feat-072 findings GC01–GC14 (sourced thresholds) + findings panel with Locate
- [x] feat-076 histogram, causes, allocation/promotion rate, metaspace charts
- [x] feat-077 virtualized event table linked to charts + diagnostics
- [x] feat-069 JDK 8 PrintGCDetails parser (Parallel / G1 / CMS / Serial) + temurin-8 fixtures
- [x] feat-070 ZGC (incl. generational) / Shenandoah; heap KPIs from memory-reporting events; WASM size pass
- [x] feat-080 CLI GC support (`--kind`, `--grouping`, `--events`, causes/pauses/events sections)
- [x] feat-078 multi-JVM comparison (small multiples, worst badges, 8-group cap)
- [x] feat-079 standalone HTML export with ≤2000-point SVG charts
- [x] feat-081 GC log sample, home copy, help GC section, README
- [x] feat-082 `.gz` import (web DecompressionStream, CLI flate2)
- [x] CI fix: `web/.gitignore` 的 `*.log` 忽略了 `web/src/sampleGc.log`，Pages 构建报 `Could not resolve "./sampleGc.log?raw"`；加 `!src/sampleGc.log` 例外并提交。验证：干净 clone 中 `pnpm run build` 通过；`./init.sh` 82/82 PASS

### What's In Progress

- [ ] (none)

### What's Next

1. Commit the work in reviewable slices once git user.name / user.email are configured on this machine.
2. Optional: per-rule threshold tuning against more real production logs; safepoint / TTSP logs (out of scope v1).

### Decisions Made

- 2026-11-13 user confirmed: unified + JDK 8 formats; auto multi-file grouping with override; uPlot; one import entry; all four analysis areas; CLI + HTML export; design doc first; then "implement in the recommended order".
- Findings thresholds aligned to JMC; critical only for consecutive Full GC with <2% old-gen free (GCHeapFreeLimit semantics), heap free <2%, evacuation failure, CMS failures. Metadata GC Threshold counted after warm-up only (startup noise on the user's production logs).
- A file can be both thread dump and GC log; without any GC log in a batch, unknown texts still go to the thread analyzer (pre-074 behavior), in web and CLI.
- Chart colors: pause kinds use the 3 all-pairs-validated slots + neutral; heap/rates use violet (used/allocation) and green (old/promotion) by concept; magnitude bars use secondary ink.
- Comparison uses small multiples instead of an overlay (palette all-pairs limit, one meaning per color).
- WASM size: `opt-level = "z"` with regex-automata / aho-corasick / memchr at `"s"` (1366 → 1239 KiB; thread-dump analysis speed unchanged, GC parse ~60% slower).

### Unresolved Risks

- Nothing is committed: git user.name / user.email are not configured on this machine.
- Production build, synthetic 68 MB / 100k GCs: report 1.51 s, range 123 ms end-to-end (incl. redraw of ~300k points); the 50 ms stats-only budget was not measured in isolation.
- Browser verification scripts live in /tmp/jblock-browser (puppeteer-core + local Chrome), not in the repo gates.
- User-provided JDK 8 production logs at ~/Downloads/gc.log.0*.current are for local verification only (never commit).

## Evidence of Completion

```text
$ mise exec -- ./init.sh   # exit=0
cargo test --features cli: 186 passed; 0 failed
pnpm wasm / lint / typecheck / build: ok (dist wasm 1,269.71 kB = 1239 KiB; index js 584.65 kB / gzip 184.29 kB)
node scripts/e2e-features.mjs --skip-web: Summary: 82/82 features PASS
browser regression (local): check-069/070/072/074/075/076/077/078/079/081/082 all passed
local-only: user's two JDK 8u45 Parallel production logs → 8567 events = grep, 2 JVMs, GC02/GC08/GC10 critical + GC07 (web and CLI)
```

### Environment Notes

- Toolchain via mise global config (`~/.config/mise/config.toml`): rust stable (targets wasm32-unknown-unknown), `github:rustwasm/wasm-pack`, pnpm 10 (matches CI), java temurin-21 (+ temurin-8 installed for fixtures). Non-interactive shells need `mise exec -- ./init.sh`.

---

## Previous Session (2026-09-16)

**Last Updated:** 2026-09-16
**Active Feature:** feat-067 thread-state filter does not carry to a new analysis

## Status

### What's Done

- [x] Results 状态筛选默认 ALL，不再在有 BLOCKED 时自动筛 BLOCKED
- [x] 新 dump / 换分析时重置筛选；Results 按 dump digest remount
- [x] 点击 Thread states 仍只筛选当前这次分析

### What's In Progress

- [ ] (none)

### What's Next

1. Optional: click a held-lock id in the threads table to jump to that lock's contention group
2. Optional: show reentrancy count (`×2`) next to a unique lock

### Unresolved Risks

- 浏览器 Clipboard API 在非安全上下文 / 未授权时会失败，已用粘贴模态框与 `paste` 事件兜底。
- CLI 剪贴板依赖本机工具；无 `pbpaste`/`wl-paste`/`xclip`/`xsel`/PowerShell 时 `-c` 会报错。

## Decisions Made

- Stayed on `main` per AGENTS.md.
- feat-015 “default emphasis on BLOCKED” 视为会串到新分析的 bug，改为每次分析从 All 开始。

## Evidence of Completion

```text
$ pnpm -C web run lint && pnpm -C web run typecheck
$ node scripts/e2e-features.mjs --skip-web
Summary: 67/67 features PASS
```

Browser: 当前页点 WAITING → Threads (1/17) 且 State=WAITING；新标签 Load sample → State ALL、Threads (12/17)，BLOCKED 未自动选中。

# jblock

> 基于 React + Rust/WebAssembly 的单页面 Java 线程转储（thread dump）与 GC 日志分析工具。

`jblock` 在浏览器本地解析并分析 Java 线程转储和 GC 日志：导入本地文件后，由 Rust 编译成的
WASM 库完成解析与问题识别，结果直接在浏览器渲染，并可导出为 HTML。所有解析都在
本地完成，内容不会上传到任何服务器。

## 功能特性

- **统一导入入口**：选择多个文件或整个文件夹、拖入文件或目录、追加文件，或从剪贴板粘贴（按钮 / Ctrl+V / ⌘V）。每个输入按内容自动识别为线程转储和/或 GC 日志（标准输出日志可以两者都是），`.gz` 压缩文件自动解压，其他二进制文件会被跳过。
- **多格式适配**：
  - `jstack` 工具输出（状态位于独立的 `java.lang.Thread.State:` 行）。
  - `ThreadMXBean#dumpAllThreads` / `ThreadInfo#toString()` 输出（状态在线程头行）。
  - 已用 Temurin **Java 8 / 11 / 17 / 21** 实机 dump 回归（见 `tests/fixtures/java-versions/`）。
- **Rust/WASM 解析**：核心解析器用 Rust 编写，编译为 WebAssembly，兼顾性能与安全。
- **分析结果**：
  - 线程状态分组计数（RUNNABLE / BLOCKED / WAITING / TIMED_WAITING / …）。
  - 锁阻塞问题模式识别：找出被阻塞线程、其等待的锁，以及持有该锁的线程。
  - **死锁环检测**：基于 wait-for 图检测线程间的循环等待并可视化。
  - 每个线程的持有锁、栈深度等信息。
- **结果渲染**：问题优先 Findings、按锁聚合的竞争视图、可筛选/排序线程表、栈帧展开、JVM 噪音过滤、同栈聚类；死锁/竞争边可跳转到对应线程。
- **火焰图**：报告页与 HTML 导出末尾展示线程转储火焰图（宽度 = 线程数）；结果页支持全屏，并可在「按栈 / 按状态」之间切换分组。
- **报告目录**：结果页左侧可折叠索引，点击跳转到对应章节。
- **问题模式**：死锁环、热锁竞争、**线程池耗尽**、**同步 I/O / RPC 热点簇**、**危险热锁持有者（owner 阻塞调用）**、**连接池借出阻塞** 等 Findings。
- **Java reproducer**：右上角 **Generate Java…** 打开模态框，生成可运行的死锁 / 锁竞争 / 线程池耗尽 / 同步 I/O 热点 / 危险热锁 / 连接池借出阻塞样例代码（不经过 WASM）；测试可用 JDK 实机 `jstack` 捕获 dump。
- **导出**：
  - HTML 报告：复用 web app 自身的 CSS（`?inline`）与结构，样式与页面一致。
- **HPROF 堆转储分析**（设计：[`docs/design/hprof-large-file-performance.md`](docs/design/hprof-large-file-performance.md)）：网页和 CLI 都按文件头识别 HPROF（HotSpot 1.0.1 / 1.0.2，可识别并跳过 Android 1.0.3 的额外记录；`.gz` 含 HotSpot `-gz` 多块格式），在独立 Worker 中分块流式读取，不整读文件。输出摘要、类直方图（可筛选、排序、分页，浅大小按压缩指针推断）、最大数组、GC Root 统计和线程栈；带进度条，可随时取消。在此基础上建立对象索引并计算**支配树**：按类统计的 retained size（同类不重复计算）、可逐层展开的支配树、带字段名的 **GC Root 路径**、线程名；**泄漏嫌疑**（参照 Eclipse MAT Leak Suspects：单个大对象、同类大量实例、线程局部变量，给出累积点与 GC Root 路径，阈值可调）；线程概览（状态、retained、栈帧上的局部变量）；**线程泄漏**（MAT 没有：按名字模板分组、识别被丢弃却未关闭的线程池 / Timer、stale ThreadLocal，规则 HT01–HT05）；默认与 Eclipse MAT 一样丢弃不可达对象，可勾选保留。最大的 4 个泄漏嫌疑附带相关线程的**完整栈**（嫌疑线程本身、GC Root 路径上的线程、栈局部变量引用了嫌疑对象的线程），▶ 标出持有嫌疑对象的栈帧，网页与 CLI 一致；占比、大小等指标统一放在左侧。分析前先按摘要估算内存：超过 3 GB 的转储在支持 Memory64 的浏览器（Chrome / Edge 133+、Firefox 134+）中自动改用 64 位引擎（分析上限：Chrome / Edge 15 GiB，Firefox 12 GiB；实测 Chrome 中 11.5 GB / 2.17 亿对象 85 s 出泄漏嫌疑，峰值 12.8 GiB）；仍放不下（或 Safari 等不支持 Memory64）时，提示用 CLI 生成 JSON 报告 `jblock heap.hprof -j > heap.json`，把它拖进网页即可查看泄漏嫌疑、线程泄漏、线程与各表格（**任意大小**）。实测浏览器中 2.6 GB / 4900 万对象：摘要约 1.8 s，加上支配树共 12 s；4.0 GB / 7300 万对象（64 位引擎）26 s 出泄漏嫌疑；3.8 GB 的线程栈持有型转储（`./scripts/capture-heap-dumps.sh stacks`）在 Chrome 中 4 个嫌疑全部给出完整栈，▶ 标出 `loadBatch` / `buildReport` / `main` 帧，◀ 标出持有嫌疑的局部变量。
- **GC 日志分析**（设计：[`docs/design/gc-log-analysis.md`](docs/design/gc-log-analysis.md)）：
  - 格式：JDK 9+ 统一日志（`-Xlog:gc*`，任意 decorator 组合）——G1 / Parallel / Serial / ZGC（含分代）/ Shenandoah；JDK 8 `-XX:+PrintGCDetails`——G1 / Parallel / CMS / Serial（含 `PrintReferenceGC`、tenuring 等多行输出）。
  - 多文件：同一 JVM 的滚动分片按 JVM 启动时刻 / pid / GC id 连续性 / JDK 8 滚动标记自动拼成一条时间线，不同 JVM 分开；可切换「自动 / 合并 / 独立」。
  - KPI：吞吐率、停顿 P50/P95/P99/Max、总停顿、Full GC、分配 / 晋升速率、GC 后堆峰值、Metaspace。
  - 图表（uPlot）：停顿时间线、堆使用（GC 前后锯齿 + 老年代 + 容量 + Full GC 标记）、停顿直方图、GC 原因、分配 / 晋升速率、Metaspace；共享十字光标，框选时间范围后 KPI / 直方图 / 原因 / 事件表按范围重算。
  - 问题诊断 GC01–GC14：Full GC、连续 Full GC、System.gc()、evacuation failure、CMS 失败、humongous、长停顿、GC 时间占比、疑似内存泄漏、GC 后堆接近上限、Metaspace 增长、GC 线程等待系统、Young GC 过频、ZGC 分配停顿 / Shenandoah 退化；阈值参照 JDK Mission Control、JVM 默认参数和 Oracle 调优指南，每条可一键定位到图上。
  - GC 事件明细表（虚拟滚动、筛选排序、与图表互相定位）、解析诊断、多 JVM 对比视图、HTML 导出（静态 SVG 图表）。

## 技术栈

| 层 | 技术 |
| --- | --- |
| 解析核心 | Rust（`wasm-bindgen` + `serde` + `regex`），编译为 `wasm32-unknown-unknown` |
| 打包 | `wasm-pack`（`--target web`） |
| 前端 | React 18 + TypeScript + Vite |
| 图表 | uPlot（GC 时间序列，Canvas）；HTML 导出为静态 SVG |

## 目录结构

```
jblock/
├── Cargo.toml           # Rust WASM crate + optional `cli` feature / bin
├── src/
│   ├── lib.rs           # wasm-bindgen 绑定层（analyzeDump 导出）
│   ├── parser.rs        # 纯 Rust 线程转储解析/分析逻辑（含单元测试）
│   ├── gc/              # 纯 Rust GC 日志解析（unified / legacy）、拼接、统计、诊断、报告
│   ├── input_kind.rs    # 输入类型识别（线程转储 / GC 日志）
│   ├── cli/             # 主机 CLI（feat-056，`--features cli`）
│   └── bin/jblock.rs    # `jblock` 二进制入口
├── crates/jblock-heap/  # HPROF 堆转储解析（独立 wasm 模块，设计见 docs/design/hprof-large-file-performance.md）
└── web/                 # React + Vite 前端
```

## 环境要求

- Rust 工具链（`rustc` / `cargo`）与 `wasm32-unknown-unknown` target
- [`wasm-pack`](https://rustwasm.github.io/wasm-pack/)
- Node.js 18+ 与 `pnpm`

一次性安装：

```bash
rustup target add wasm32-unknown-unknown
curl https://rustwasm.github.io/wasm-pack/installer/init.sh -sSf | sh
cd web && pnpm install
```

## 开发

```bash
cd web
pnpm run dev        # 先用 wasm-pack 构建 WASM（dev 模式），再启动 Vite
```

打开 http://localhost:5173/ ，点击 **Load sample** 选择示例：线程转储（死锁 / 热锁竞争 / JVM 噪音线程）、GC 日志（真实 JDK 21 G1 日志）或堆转储（JDK 8 HPROF，含泄漏嫌疑与孤立线程池），**Choose files…** / **Choose folder…** 选择本地文件，或 **Paste** / Ctrl+V 从剪贴板导入。

> 说明：WASM 不会随前端热更新自动重建。修改了 `src/*.rs` 后，需要重新运行
> `pnpm run wasm`（或重启 `pnpm run dev`）以重建 `web/src/wasm/`。

## 常用命令（在 `web/` 目录下）

| 命令 | 作用 |
| --- | --- |
| `pnpm run wasm` | release 模式构建 WASM 到 `web/src/wasm/`（`wasm:core`）与 `web/src/wasm-heap/`（`wasm:heap`） |
| `pnpm run wasm:heap64` | 可选：64 位堆分析引擎（Memory64，需要 nightly：`rustup toolchain install nightly --profile minimal --component rust-src`）到 `web/src/wasm-heap64/`；大 dump 在支持的浏览器中自动使用，分析内存上限从 3 GB 提到 12 GB |
| `pnpm run wasm:dev` | dev 模式构建 WASM（更快，未优化） |
| `pnpm run dev` | 构建 WASM 并启动 Vite 开发服务器 |
| `pnpm run build` | 构建 WASM + 类型检查 + 生产打包到 `web/dist/` |
| `pnpm run preview` | 预览生产构建 |
| `pnpm run typecheck` | TypeScript 类型检查 |
| `pnpm run lint` | ESLint 检查 |

Rust 侧：

```bash
cargo test --features cli   # 解析单元测试 + CLI（feat-056）
cargo run --features cli --bin jblock -- --help
cargo run --features cli --bin jblock -- tests/fixtures/deadlock_real_jstack.txt
jstack <pid> | cargo run --features cli --bin jblock
```

## CLI（feat-056）

主机端二进制包装同一套 `parser::analyze` / `analyze_series`：

| 输入 | 示例 |
| --- | --- |
| 文件 | `jblock dump.txt` |
| 管道 | `jstack $PID \| jblock` |
| 剪贴板 | `jblock -c` / `jblock --clipboard` |
| 多文件（跨 dump） | `jblock t1.txt t2.txt` |
| GC 日志（含滚动分片） | `jblock gc.log gc.log.0 gc.log.1` |
| 混合（线程转储 + GC 日志） | `jblock catalina.out gc.log` |
| HPROF 堆转储 | `jblock heap.hprof` |

常用参数：`-j` / `--output json`、`-s/--section`、`--state`、`--severity`、`--hide-jvm`、`-v`、`-n/--limit`、`-q`、`--color`。

GC 日志相关（文件和 stdin 均可直接读取 gzip 压缩内容）：`--kind auto|thread|gc`（默认按内容识别）、`--grouping auto|merge|split`、`--events`（JSON 附带逐事件数据）；`-s` 另有 `causes`、`pauses`（最长停顿）、`events`。

HPROF 堆转储（feat-088，按文件头 `JAVA PROFILE` 识别，从磁盘流式读取，内存占用与对象数无关；实测 2.6 GB / 4900 万对象 0.43 s、峰值 RSS 23 MB）：输出摘要、泄漏嫌疑（`--suspect-threshold` 调整阈值，默认 10%）、类直方图（数量与浅大小估算）、按类 retained size、支配树顶层对象、最大数组、GC Root 统计和带线程名的线程栈；`-s` 另有 `suspects`、`histogram`、`retained`、`dominators`、`arrays`、`thread-leaks`，`-n` 限制行数，`-v` 显示完整栈；`--path 0x…` 输出某个对象到 GC Root 的最短引用链（含字段名），`--keep-unreachable` 保留不可达对象。最大的 4 个嫌疑输出相关线程的全部栈帧（▶ 标出持有嫌疑对象的帧及其局部变量）；各表与路径行把占比 / 大小放在最左列。`-j` 的 JSON 以 `generator` / `version` 开头、含所有线程的栈帧，可直接拖进网页作为堆报告查看（浏览器分析不了的大转储用这个办法）。只选 `summary` / `histogram` / `arrays` 时不建对象索引，速度最快。不能与文本输入混用。浅大小按对象头 / 压缩指针推断（规则见 `docs/design/hprof-large-file-performance.md`）。

退出码：`0` 干净或仅 info；`1` 有 warning/critical/死锁（含 GC 诊断），或堆转储被截断 / 部分无法读取；`2` 用法/读入错误；`3` 无法识别为 dump、GC 日志或堆转储。

> CLI 依赖可选 feature `cli`（`clap`；剪贴板通过 `pbpaste` / `wl-paste` / `xclip` / `xsel` / Windows PowerShell `Get-Clipboard`），默认不编进 WASM。

## 本地部署

jblock 是纯静态单页应用（HTML / JS / CSS + WASM），解析在浏览器本地完成，**无需后端**。把 `web/dist/` 用任意静态文件服务器托管即可。

### 从源码构建并预览

先完成上方「环境要求」中的一次性安装，然后：

```bash
pnpm -C web install
pnpm -C web run build          # 默认 VITE_BASE=/ ，产物在 web/dist/
pnpm -C web run preview        # 本地预览生产构建，默认 http://localhost:4173/
```

也可用其它静态服务器，例如：

```bash
npx --yes serve web/dist
# 或将 web/dist/ 挂到 Nginx / Caddy / 内网对象存储的站点根目录
```

### 子路径部署

若站点不在域名根路径（例如 `https://example.com/jblock/`），构建时设置 `VITE_BASE`（须以 `/` 开头和结尾）：

```bash
VITE_BASE=/jblock/ pnpm -C web run build
```

> **注意**：GitHub Actions 发布到 GitHub Pages 的产物使用 `VITE_BASE=/jblock/`。该包适合挂在 `/jblock/` 子路径；若你要挂在站点根路径（`/`），请本地按默认 `VITE_BASE=/` 重新构建，不要直接复用 Pages 产物，否则静态资源会 404。

### 从 CI 产物部署（免本地编译）

每次 PR / push 的 Verify job 会上传 `web-dist` artifact（Pages 用的 `/jblock/` 包）。在 Actions 运行页下载解压后，用静态服务器托管即可；若需要根路径访问，仍建议按上一节在本地构建一份 `VITE_BASE=/` 的包。

## CI / CD

GitHub Actions workflow [`.github/workflows/ci.yml`](.github/workflows/ci.yml)：

- **CI**（`pull_request` + `push`）：`cargo test --workspace --features cli`，以及 `pnpm` 的 `wasm` / `lint` / `typecheck` / `build`（与 `./init.sh` 对齐）。
- **CLI artifacts**（feat-057）：并行 `cli` job 在 Linux x86_64 / Windows x86_64 / macOS aarch64 上 `cargo build --release --features cli --bin jblock`，并上传：
  - `jblock-cli-linux-x86_64`
  - `jblock-cli-windows-x86_64`
  - `jblock-cli-macos-aarch64`
- **CD**（仅 `main` push）：将 `web/dist` 部署到 GitHub Pages（仓库需在 Settings → Pages 选择 **GitHub Actions** 作为源；`VITE_BASE=/jblock/`）。

在 Actions 运行页的 Artifacts 中可下载对应平台的 `jblock` / `jblock.exe`。

- **CLI Release**（feat-096，仅 `v*` tag）：`release` job 把三个平台的二进制改名为 `jblock-linux-x86_64`、`jblock-macos-aarch64`、`jblock-windows-x86_64.exe`，附 `SHA256SUMS`，发布到 [GitHub Releases](https://github.com/zenuo/jblock/releases)（tag 与 `Cargo.toml` 版本不一致时给出警告）。发布方式：`git tag v0.1.0 && git push origin v0.1.0`。网页的帮助弹窗和"超出浏览器预算"提示都链接到该页面。

本地验证仍推荐：

```bash
./init.sh
```

## 工作原理

1. 前端读取本地文件、文件夹、拖拽内容，或剪贴板 / 粘贴框中的纯文本，并在 Web Worker 中按内容分流：线程转储 → `analyzeDumps`，GC 日志 → `GcSession`（会话常驻 worker，图表列以 Float64Array 传回，范围统计与事件分页按需计算）。
2. 调用 WASM 导出的 `analyzeDump(text)`（对应 Rust `src/lib.rs`）。
3. Rust 侧 `parser::analyze` 检测格式、按线程切块、提取名称/ID/状态/锁信息，
   统计状态分组，并根据"持锁-等锁"关系构建锁竞争边。
4. 结果以 JS 对象返回前端并渲染；可导出为 HTML。

## License

MIT

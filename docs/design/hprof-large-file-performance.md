# HPROF 堆转储分析 — 大文件 / 高性能技术方案

> 状态：**M0–M3 已实现**（2026-12-09，`feat-083` – `feat-096` 全部完成，证据见 `feature_list.json`）。M4（索引缓存、`.jbidx`、独立支配树 Worker、多 Worker 扫描）未做，按 §5.3 实测暂无必要。与 Eclipse MAT 1.17 的逐对象对照见 §5.6。（评审：2026-12-09 确认 §8 决策。）任务拆分见 §6.1 与 `feature_list.json` 的 `feat-083` – `feat-096`。本文只覆盖与大文件和性能相关的架构：I/O、索引、内存、构建产物、并行、缓存。功能层的内容（Leak Suspects 规则、OQL、对象浏览 UI、与 GC 日志 / 线程转储联动）另写设计文档，本文只为它们预留接口。
>
> 本文中的数值（每对象字节数、吞吐、容量分级）都是**估算**，由 §6 的 M0 原型和 M2 实测校准后再回填。

## 1. 目标与边界

在浏览器本地解析 `.hprof`，不上传任何数据，并尽可能支持大文件。超出浏览器能力时，给出明确的降级路径，而不是在跑了几分钟之后 OOM 崩溃。

| 档位 | dump 规模（估算） | 路径 |
| --- | --- | --- |
| A | 约 3 GB 以下（约 4000–5000 万对象） | wasm32 构建，所有现代浏览器 |
| B | 约 3–12 GB | wasm64 构建，仅在运行时检测到 Memory64 且预估峰值超过 wasm32 预算时加载 |
| C | 约 12 GB 以上，或 dump 位于服务器上 | CLI 原生建索引（mmap），浏览器只加载索引文件 |

背景：Memory64 已在 Chrome/Edge 133、Firefox 134 发布；Safari 稳定版尚不支持，27.3 beta 已加入。浏览器 JS API 把 WASM 内存上限限制在 16 GB。wasm64 有边界检查开销，同样的代码比 wasm32 慢，所以只在确有需要时使用。

**本方案不做**：OQL 语法与求值、Leak Suspects 规则细节、UI 设计、IBM PHD / OpenJ9 格式、移动端、服务端上传。Android hprof 变体列为开放问题（§8）。

## 2. 决策原则：尽量做成双向门

让决策可逆的四种手段：

1. **藏在接口后面**：算法只依赖 trait，或字段私有、只暴露方法的结构体。更换实现时不动调用方。
2. **格式带版本号，缓存可丢弃**：任何落盘或跨进程的格式都写入版本号，不匹配就重建。在对外承诺兼容之前，一律标记为实验性。
3. **先用数据验证，再定下来**：不确定的选项先做限时原型（M0），并写明通过 / 放弃的标准。
4. **能推迟就推迟**：本期用不到的能力（多线程、外存算法、公开索引格式）只保留结构上的可切分性，不实现。

做不成双向门的决策单独列在 §4，作为评审重点。

## 3. 决策登记表（双向门）

| ID | 决策点 | 本期选择 | 为什么可逆 | 复审触发条件 |
| --- | --- | --- | --- | --- |
| D01 | I/O 来源 | 顺序读取由调用方分块 `feed(&[u8])` 推给扫描器；随机读取通过同步的 `trait ReadAt { fn read_at(&mut self, off: u64, buf: &mut [u8]) }` 加块 LRU 缓存。Web 用 `File.slice` + `FileReaderSync`（**S2：16 MiB 块**，异步预读在 16 MiB 时无收益），CLI 用定位读 | 核心代码不接触 `File`。新增来源（OPFS、gz 块、HTTP Range）只需新写一个适配器 | 出现没有 `FileReaderSync` 的运行环境 |
| D02 | 扫描器结构 | push 状态机，向外发出 visitor 事件。直方图、id 收集、引用收集各是一个 visitor | 增删分析只需增删 visitor，不改扫描器 | — |
| D03 | 对象下标类型 | `ObjIdx(u32)` newtype，上限 42.9 亿个对象，远超 16 GB 内存能容纳的数量 | 只需改一处定义 | — |
| D04 | id → 下标映射 | `enum IdMap { Shifted32, Full64 }`。对象下标取 id 排序后的名次，所以排序后的数组同时充当下标 → id 的反查表。`Shifted32` 存 `(id - min_id) >> 3` 的 u32，前提是所有 id 都按 8 字节对齐且跨度小于 32 GiB；不满足时自动用 `Full64` | 新增一个枚举分支即可；调用方只用 `lookup` / `id_of` | profiling 显示二分查找是热点时，加一层高位桶索引 |
| D05 | 索引存储 | `HeapIndex` 采用列式存储（SoA），字段私有，只通过方法访问。Pass 1 结束后按精确计数用 `try_reserve_exact` 一次分配。**S1：wasm32 单次分配上限 2 GiB（`isize::MAX`），总量约 3.75 GiB**，所以每列都必须小于 2 GiB（最宽的 `u64` 列可容纳约 2.6 亿对象，超过 wasm32 总容量，不构成额外限制），且分配失败要走错误路径 | 每列的物理表示（`Vec`、OPFS、wasm 外的 JS ArrayBuffer）可以单独替换 | 实测峰值超出 §5.3 的预算 |
| D06 | 大小列 | `enum SizeColumn { Units8(Vec<u32>), Bytes(Vec<u64>) }`。默认以 8 字节为单位存 u32，可覆盖 32 GiB；总堆超过 32 GiB 时（只会出现在 C 档 / CLI）自动改用 u64 | 枚举分支 | — |
| D07 | 文件偏移列 | **实现**：每个对象存 `u32` 低位 + `u8` 高位（5 B/对象，支持 1 TiB 文件）。原计划的"分区基址表 + u32"要求偏移按下标单调，而下标是按 id 排序的，与文件顺序不一致 | 藏在访问方法后面 | — |
| D08 | 支配树算法 | `fn immediate_dominators(fwd: &Csr, rev: &Csr, roots) -> Vec<ObjIdx>`。先实现**迭代版** Semi-NCA 或 Lengauer-Tarjan（任选其一） | 函数签名固定，可以替换算法，也可以拿另一个算法做交叉校验 | M2 实测耗时超出预算 |
| D09 | 支配树在哪里算 | 先和索引放在同一个 Worker 里 | 改成独立 Worker 只是消息协议的变化：把 CSR 拷贝出去，算完返回 idom，然后 terminate，峰值随实例一起释放 | M2 实测峰值超出 wasm32 预算 |
| D10 | Path to GC Roots | 从 GC Roots 做一次 BFS，记录父指针（4 B/对象），给出最短的一条路径。多条路径时按需扫描 | 以后要做全量反向图或"合并最短路径"，可以在现有结构上叠加 | 需要对标 MAT 的 *Merge Shortest Paths* |
| D11 | 前驱边 | 反向 CSR 只在支配树计算期间临时存在，算完就释放 | 改为常驻只需删掉释放逻辑 | D10 升级为全量反向图时 |
| D12 | 构建产物 | heap 拆成独立 crate `crates/jblock-heap`，编译成独立的 wasm 模块，配合独立的 `heap.worker.ts`，按需懒加载。现有的线程转储 / GC 产物不变 | 合并回去只需改构建配置。注意：拆分**越早越便宜**，因此放在 M1 第一步 | — |
| D13 | 优化级别 | 根 `Cargo.toml` 中加 `[profile.release.package.jblock-heap] opt-level = 3`（**S2：比 `"z"` 快约 50%，体积几乎相同**）。**不开启 `+simd128`**（S2：+1–5%，在噪声范围内）。线程转储 / GC 保持 `"z"` | 一行配置 | S2 的吞吐数据 |
| D14 | wasm64 | 作为可选的第二个产物；运行时检测，且预估峰值超过 wasm32 预算时才加载。代码里不为此写 `cfg` 分支（遵守 D03–D07 的显式整数宽度）。**S1 通过**（`spikes/wasm64/README.md`）：同一份源码 + nightly `-Zbuild-std` + 现有 wasm-bindgen 0.2.126 CLI 即可，Chrome 157 中单个 12 GiB 分配可用、总计 16,128 MiB；Firefox 158 总计 13 GiB 可用，但申请到 15 GiB 时 Worker 直接被终止（不是分配失败）；与 wasm32 相比 Chrome 慢约 1%、Firefox 线性扫描慢约 15%（预想中的明显开销没有出现） | 放弃时 B 档并入 C 档（改走 CLI），A 档不受影响 | Safari 27.3 稳定版发布；若 wasm64 性能持平的结论在其他浏览器也成立，可考虑支持 Memory64 时默认用 wasm64 |
| D15 | 并发 | 单线程，但扫描器可以按 `HEAP_DUMP_SEGMENT` 切分，visitor 的结果可合并（直方图相加，id 列表归并） | 以后加多 Worker 分段扫描，不需要改数据结构。SharedArrayBuffer（需要 COOP/COEP）不在本期 | M1/M2 基准显示 Pass 1 受 CPU 限制而非 I/O |
| D16 | Worker 协议 | `HeapSession` 的状态留在 wasm 内（沿用 `GcSession` 的模式），UI 分页拉取。消息带协议版本，进度事件间隔不超过 250 ms，取消直接 terminate | 内部协议，随时可以调整 | — |
| D17 | `.gz` 输入 | **S3 结论**：HotSpot `-gz` 写的是多个独立 gzip member，每个最多 1 MiB 未压缩数据（并不总是满 1 MiB），首个头部带注释 `HPROF BLOCKSIZE=1048576`；普通 `gzip` 是单个 member。**Chrome 的 `DecompressionStream` 读到第二个 member 就报错**（"Junk found after end of compressed data"），因此统一在 Rust 中解压（flate2 纯 Rust 后端，CLI 与 wasm 共用）：`MemberReader` 逐 member 解压并记录各 member 的压缩 / 未压缩偏移；`GzReadAt` 基于该表只解压目标 member，实现块压缩 dump 的随机访问；单个 member 超过 64 MiB（大文件的普通 gzip）时拒绝随机访问，只能顺序读或解压到 OPFS | 两种方式都只是 D01 的适配器 | M2 需要对普通 gzip 做随机访问时（OPFS 落盘） |
| D18 | 索引缓存 | 存在 OPFS 中，**可以随时丢弃**。缓存键 = 文件名 + 大小 + mtime + 前 1 MiB 的 SHA-256（复用 `web/src/sha256.ts`），并带格式版本号，版本不匹配就重建 | 缓存失效的唯一代价是重新解析 | — |
| D19 | CLI 导出索引 `.jbidx` | 与 D18 使用同一格式，标记为**实验性**：不承诺兼容，版本不符时拒绝打开并提示重新生成 | 不承诺兼容就仍是双向门 | 用户开始跨版本保存或分享 `.jbidx` 时，再决定是否承诺兼容（届时变为单向门，需要单独评审） |
| D20 | 基本类型数组 | Pass 1 只记录偏移和长度，不读内容。需要时（字符串值、OQL）通过 `ReadAt` 读取 | 以后要缓存某些内容（比如字符串去重分析）时，再加一个 visitor | — |
| D21 | 预估与降级 | **实现**：摘要扫描结束后由 `estimate.rs` 按 §5.3 公式估算（摘要阶段已统计对象数和非空引用数），超出预算（wasm32 3 GiB / wasm64 12 GiB，Chromium 内核浏览器 15 GiB）时不开始建索引。Chromium 的 15 GiB 依据 S1 的 16,128 MiB 实测上限，并于 2026-12-11 实测校准：11.5 GB / 2.17 亿对象的转储预估 13.54 GiB，Chrome 157 中实际进程峰值 12.76 GiB，85 s 完成（页面按 `navigator.userAgent` 选择预算，`heapEngine.ts` `wasm64Budget`）。原计划是读完文件头和第一个段后估算对象数和峰值内存，超出预算时提示改用 wasm64 或 CLI。所有大块分配都用 `try_reserve`，失败时返回错误，不 trap。**S1**：Firefox 接近 16 GiB 时直接终止 Worker 而不是让分配失败，所以 wasm64 预算按预估值留余量（≤ 12 GiB），Worker 意外终止也要报告为内存不足 | 阈值是常量，跟着 §5.3 的实测结果调整 | M2 实测 |
| D22 | 截断 / 损坏文件 | 扫描器在最后一条完整记录处停下，输出诊断信息，并基于已读部分继续分析（OOM 时生成的 dump 经常不完整） | 策略可调整（比如改为严格模式） | — |

## 4. 无法完全做成双向门的决策（评审重点）

| ID | 决策 | 为什么难以回头 | 选择与依据 | 缓解措施 |
| --- | --- | --- | --- | --- |
| U1 | **随机读是同步的**（D01 的 `ReadAt`） | 索引构建、对象浏览、未来的 OQL 求值都会假设读取是同步的。改成 async 等于改遍整个调用栈 | `FileReaderSync` 和 OPFS `SyncAccessHandle` 都是 Worker 内的同步 API，主流浏览器都支持；CLI 的 mmap 本身就是同步的 | 核心代码只运行在 Worker 中。提供批量接口 `read_many(sorted_offsets)`，以后如果真要换成 async 实现，只需在批量边界上 await |
| U2 | **内存内算法** | 支配树等算法按"随机访问内存"设计，外存版本是另一套算法 | 接受这一点。超大规模的出路是 wasm64（B 档）和 CLI 原生（C 档），不做外存算法 | D05 把存储藏在接口后面，冷数据列可以移出 wasm 内存，降低峰值 |
| U3 | **用户可见的数值口径**：浅大小的启发式（对象头、压缩指针）、不可达对象是否计入、weak/soft/phantom 引用在 retained size 和路径中的处理 | 用户会拿这些数字和 MAT 比对，默认口径一旦发布就很难再改 | 默认对齐 Eclipse MAT，有差异的地方在 UI 上标注 | 口径参数化（`AnalysisOptions`），结果中记录所用的口径，以后可以新增选项而不改默认值 |
| U4 | 公开的索引格式 | 一旦承诺兼容就必须长期维护 | 本期不承诺（见 D19） | — |

OQL 语法属于单向门（应为 MAT OQL 的严格子集），放到功能设计文档中评审。

## 5. 架构

```
File / Blob ─► Source 适配器 (D01/D17) ─► Scanner（push, D02）─► Visitors
                   │ ReadAt + 块缓存                                    │
                   │                                                    ▼
                   └─────────────────────────────► HeapIndex（列式, D03–D07）
                                                            │
                                     Graph：正向 CSR / 临时反向 CSR (D11)
                                                            │
                                 Dominators (D08/D09) · RootPaths (D10)
                                                            │
                                       HeapSession（wasm 导出, D16）
                                                            │
                                      heap.worker.ts ─► UI（分页）
```

### 5.1 crate 布局

根 `Cargo.toml` 升级为 workspace 根，同时保留现有的 `jblock` package。`jblock-heap` 在 wasm 侧单独构建。CLI 通过 `cli` feature 引入可选依赖 `jblock-heap`，因此现有的线程转储 / GC wasm 产物不包含 heap 代码。

```
crates/jblock-heap/
  src/
    lib.rs          # 纯 Rust 入口，可在主机上 cargo test
    source.rs       # ReadAt、块 LRU 缓存、mmap 适配器（仅 host）
    hprof/          # 记录格式、push 扫描器、visitor trait
    idmap.rs        # D04
    index.rs        # HeapIndex 列式存储（D05–D07）
    csr.rs
    dominator.rs    # D08，迭代实现
    roots.rs        # D10
    histogram.rs
    estimate.rs     # D21
    wasm.rs         # HeapSession 绑定（cfg(target_arch = "wasm32"/"wasm64")）
```

构建：在 `web/package.json` 中增加 `wasm:heap`（wasm-pack → `web/src/wasm-heap/`）。如果 S1 通过，再增加 `wasm:heap64`（nightly + `-Zbuild-std`，然后用 wasm-bindgen CLI 生成 `web/src/wasm-heap64/`）。

### 5.2 Pass 流程

1. **Pass 1（顺序扫描整个文件）**：读文件头，以及 UTF8 / LOAD CLASS / STACK TRACE / STACK FRAME 记录；在 HEAP_DUMP(_SEGMENT) 中收集 CLASS_DUMP（字段布局）和 GC root。每个对象记录 id、类、偏移，数组额外记录长度；基本类型数组跳过内容（D20）。同时统计各类计数，用于精确预分配。
2. **排序**：对 id 做基数排序得到名次，构建 `IdMap`，并按名次重排各列。排序用的临时空间在 Pass 2 之前释放。
3. **Pass 2（只读实例和对象数组所在的区间）**：解析出边。每个对象出度的上界（实例取类布局中对象类型字段的数量，对象数组取长度）在 Pass 1 之后就已知，所以 CSR 按上界预分配，填充完再原地压缩掉 null 引用。
4. **Pass 3（纯内存计算）**：从 GC root 出发做 BFS，得到父指针和可达性；构建临时反向 CSR，计算 idom；按支配树后序累加得到 retained size；最后释放反向 CSR（D11）。

所有图遍历都必须是**迭代实现**：wasm 下 Rust 默认的栈约 1 MB，百万节点的链表用递归会栈溢出。

### 5.3 容量模型（M2 实测，2026-12-09）

按列宽计算，并用计数分配器在 2.6 GB / 4936 万对象 / 8775 万引用的语料上实测（`crates/jblock-heap/examples/index.rs`）。`n` = 对象数，`E` = 引用数（该语料 1.78/对象）。

| 阶段 | 公式（B） | 预估 | 实测峰值 |
| --- | --- | --- | --- |
| 摘要扫描 | 与对象数无关 | — | 18 MiB |
| 建索引 · 收集与排名 | 38.5·n（原始行 22 + 排列 4 + 排序后 id 8 + id 键 4） | 1,812 MiB | 1,808 MiB |
| 索引常驻 | (4 + 18.5)·n + 4·E（id 4 或 8，kind 1，类 4，偏移 5，浅大小 4，CSR 偏移 4，桶表约 0.5） | 1,393 MiB | 1,405 MiB（29.8 B/对象） |
| 支配树 · 半支配步骤 | 索引 + 24·n + 4·E（vertex、parent、前驱偏移、semi、label、ancestor + 前驱边） | 2,858 MiB | 2,883 MiB |
| 结果常驻 | 索引 + 20·n（idom、retained、子节点 CSR、Root 路径） | 2,335 MiB | 2,346 MiB |

- 估算由摘要扫描得出（`estimate.rs`）：摘要阶段按类布局统计非空引用数，HotSpot JDK 8 夹具与索引完全一致，JDK 21 多出约 0.8%（指向未写入 dump 的对象的悬空引用，摘要阶段无法识别），因此只会高估。整体峰值再乘 1.05 作为分配器余量。
- 为降低峰值做的两处调整：前驱 CSR 的偏移列兼作填充游标（省 4·n）；`pre` 列在半支配步骤前释放（省 4·n）；GC Root 路径的 BFS 放到最后。
- 结论：峰值约 **58 B/对象 + 8 B/引用**，按 wasm32 预算 3 GiB 估算，约 4900 万对象（本语料，2.6 GB dump）恰好可以在浏览器 wasm32 中完成；更大的 dump 需要 wasm64（预算 12 GiB，约 2 亿对象）或 CLI。
- 原生耗时（同一语料）：摘要 0.59 s、索引 3.1 s、支配树 4.4 s。
- 因为 WASM 内存只增不减，峰值就是之后的常驻占用；D09（支配树放到独立 Worker）留到 M4，视浏览器实测再定。

### 5.4 性能预算（S2 已校准扫描吞吐）

| 指标 | 目标 |
| --- | --- |
| Pass 1 吞吐（wasm32，开发机 NVMe） | ≥ 300 MB/s；**S2 实测约 2.1 GB/s**（Chrome 157，页缓存命中，直方图型 visitor，见 §5.5） |
| 1 GB dump：摘要 + 直方图首屏 | < 5 s |
| 1 GB dump：完整索引 + 支配树 | < 30 s |
| 进度事件间隔 | ≤ 250 ms |
| 取消 | < 100 ms（terminate） |
| UI 分页往返 | < 50 ms |
| 主线程 | 没有超过 50 ms 的长任务 |
| 包体积 | heap wasm 不计入首屏，懒加载；现有 wasm 体积不变 |

### 5.5 S2 扫描吞吐实测（feat-087，2026-12-09）

`scripts/bench-heap-scan.mjs`：heap wasm（`--features bench`，直方图型 visitor）在 Chrome 157 headless 的 Worker 中扫描本地语料，每项跑 2 次取最好成绩；文件已在页缓存中，因此测的是 CPU 上限，冷读时受磁盘限制。原始数据写入 `harness/bench-heap-scan.json`。

| 变体（0.7 GB / 13 M 对象） | 1 MiB 同步 | 4 MiB 同步 | 16 MiB 同步 | 16 MiB 异步预读 |
| --- | --- | --- | --- | --- |
| 只读不扫描（I/O 基线） | 2202 | 3318 | 5422 | — |
| `opt-level = "z"` | 1061 | 1252 | 1357 | 1397 |
| `opt-level = "s"` | 1341 | 1727 | 1920 | 2012 |
| `opt-level = 3` | 1432 | 1863 | 2058 | 2119 |
| `opt-level = 3` + simd128 | 1387 | 1859 | 2126 | 2144 |

单位 MB/s。2.6 GB / 49 M 对象的语料：`opt-level = 3` + 16 MiB 同步读 2136 MB/s（1.23 s），`"z"` 1394 MB/s。4 个变体的 wasm 体积都在 50–51 KB 之间。原生（`examples/scan`）同一文件约 6.4 GB/s。

结论：opt-level 3；不开 simd；Web 端 16 MiB 块配 `FileReaderSync`。

### 5.6 与 Eclipse MAT 1.17 逐对象对照（2026-12-10）

方法（本地，MAT 不进仓库门禁）：MAT headless `org.eclipse.mat.api:query` 用 OQL 导出每个对象的地址、shallow、retained（`SELECT toHex(o.@objectAddress), o.@usedHeapSize, o.@retainedHeapSize FROM INSTANCEOF java.lang.Object o`，`-limit` 放开 500 行限制），jblock 用 `examples/retained_csv.rs` 导出同样的列，`scripts/compare-with-mat.py` 按地址逐个比较。两份夹具：JDK 21（46,173 个对象）、JDK 8（29,352 个）。

第一轮发现三处与 MAT 不同，其中两处改为与 MAT 一致：

| 差异 | 处理 |
| --- | --- |
| MAT 把线程的栈上局部变量（Java / JNI local、native stack、thread block 类 GC root）挂在线程对象下面，线程的 retained 包含只被它的栈引用的对象；jblock 原先把它们当独立 GC root | **改为与 MAT 一致**：这类 root 在线程对象存在时作为"线程 → 局部变量"的引用边，不再作为支配树的根；引用名显示为 `<java local>` 等 |
| 基本类型数组在 HPROF 中没有类引用，jblock 原先没有 `int[]` → 类 `[I` 的边，8 个基本类型数组类因此被判为不可达 | **改为与 MAT 一致**：基本类型数组指向对应的数组类对象 |
| 字段布局：MAT 按"每个父类的字段块按引用宽度对齐后再放子类字段"计算（JDK ≤ 14 的布局），jblock 原先一律按 JDK 15+ 的紧凑布局 | 改为**按 JDK 判断**：dump 中存在 JDK 15 引入的 `java.lang.invoke.MethodHandles$Lookup$ClassOption` 时用紧凑布局，否则用旧布局。JVM 自带直方图证实：JDK 8 的 `Permissions` 为 32 B（MAT 对），JDK 21 为 24 B（jblock 对，MAT 仍按 32 B） |

最后一处差异是**类对象的 shallow size**：MAT 只计静态字段（按 8 字节对齐，没有静态字段的类为 0 B），jblock 原先另加 `java.lang.Class` 镜像实例本身（JDK 21 约 72 B，JDK 8 约 64 B，更接近 JVM 实际的约 124 B/个）。**评审决定（2026-12-10）：改为与 MAT 一致**。基本类型的镜像（`int.class` 等）在 HPROF 中是普通实例，按实例大小计，与 MAT 相同。

最终结果：

| | JDK 21（46,173 个对象） | JDK 8（29,352 个对象） |
| --- | --- | --- |
| 对象集合 | 完全相同（MAT 只多一个地址为 0x0 的伪对象 `<system class loader>`） | 同左 |
| shallow | 除 5 个实例外全部相同：3 个 jblock 与 JVM 一致而 MAT 不一致（JDK 15+ 紧凑布局），2 个（`FinalizerThread`、`InnocuousThread`）两边都偏小（JVM 注入字段） | **全部相同** |
| retained | 46,164 相同；其余 9 个全部由上述 5 个实例及支配它们的对象解释 | **全部相同** |

结论：支配树与 MAT 一致；与 MAT 的数值差异只剩 JDK 15+ 字段布局一处，而这一处 jblock 与 JVM 实测一致。MAT 导出的逐对象数据已作为夹具入库（`tests/fixtures/heap/*.mat.csv.gz`），`dominators_match_eclipse_mat` 测试在 CI 中逐对象比对，不需要安装 MAT。

## 6. 里程碑

### M0：限时原型（每项限时 1–2 天，带通过 / 放弃标准）

| 原型 | 内容 | 产出 / 决策 |
| --- | --- | --- |
| S1 wasm64 可行性 | nightly + `-Zbuild-std` + wasm-bindgen 导出一个函数，分配并写满 5 GiB，在 Chrome / Firefox 中跑通；同一份代码分别测 wasm32 / wasm64 的速度 | **已通过（2026-12-09，Chrome 157 / Firefox 158）**：两者都能在 Worker 中分配 5 GiB 以上，速度差 1–15%，D14 进入 M3。Firefox 在接近 16 GiB 上限时会终止 Worker，因此 wasm64 预算取 ≤ 12 GiB，并把 Worker 异常终止报告为内存不足（D21） |
| S2 扫描吞吐 | 一个最小的记录遍历器，对比 `opt-level` z / s / 3、块大小 1 / 4 / 16 MiB，以及 `FileReaderSync` 与异步 `slice` 预读 | MB/s 对比表，据此确定 D13、D01 的参数和 §5.4 的预算 |
| S3 gz 随机访问 | 用 `jcmd <pid> GC.heap_dump -gz=1` 实测 gzip 头部 | 确定 D17 采用哪种方式 |
| S4 语料 | `scripts/capture-heap-dumps.sh` + `HeapWorkload.java`：静态 Map 泄漏、大量重复字符串、10⁶ 节点的深链表、大数组、类加载器泄漏、大量线程。在本地生成 100 MB / 1 GB / 4 GB 三档（**不入库**），另外入库一个小于 2 MB 的小 fixture；用 MAT headless 跑出的结果作为本地对照 | 后续所有基准和正确性验证的数据基础 |

### M1：流式摘要（P0）

- 第一步做 crate 拆分（D12）、workspace 和构建脚本，并更新 `init.sh` 和 CI。
- Source / Scanner / visitor（D01、D02、D20、D22）。
- 产出：摘要、类直方图（数量和浅大小）、线程栈、大数组 Top N、GC root 统计。
- `HeapSession` v1 + `heap.worker.ts`；导入时在二进制嗅探**之前**识别 `JAVA PROFILE 1.0.x` 魔数。
- CLI：`jblock heap <file>` 输出摘要。
- **完成标准**：4 GB dump 在 wasm 内存小于 256 MB 的条件下跑完；吞吐达到 §5.4 的预算。

### M2：索引与支配树（P1 的性能底座）

- IdMap、HeapIndex、CSR、BFS、支配树、retained size（D03–D11），预估与降级（D21）。
- **完成标准**：1 GB dump 小于 30 s；各阶段的峰值内存实测并回填 §5.3；10⁶ 节点深链表不会栈溢出；直方图与 MAT 完全一致，Top 支配者的 retained size 与 MAT 的偏差在约定范围内（U3）。

### M3：wasm64 产物（S1 通过时才做）

- 第二个构建产物、运行时检测、按预估峰值选择加载哪个包；所有手写操作 `memory.buffer` 的代码统一用 `Number()` 转换指针（memory64 下指针是 BigInt）。
- **实现（feat-095）**：`scripts/build-heap-wasm64.sh`（nightly + `-Zbuild-std`，复用 wasm-pack 缓存的同版本 wasm-bindgen CLI）→ `web/src/wasm-heap64/`，CI 中为可选步骤（失败不阻塞）。没有手写的 `memory.buffer` 代码：wasm-bindgen 生成的胶水在 memory64 下自行处理指针，Node 26 与 Chrome / Firefox 实测结果与 wasm32 一致。由于会话状态在某个模块的内存里，引擎在摘要扫描**之前**按文件大小选择（解压后估算超过 2 GiB 且浏览器支持 Memory64 → wasm64）；若选了 wasm32 但摘要后的预估超出 3 GiB 预算而 64 位能放下，页面提供"改用 64 位引擎分析"（重新读取文件）。Worker 输出格式改为 ES（动态 import 需要代码分割）。实测 2.6 GB / 4900 万对象全流程：Chrome wasm32 12.0 s、wasm64 12.5 s，Firefox wasm64 20.1 s。

### M4：按需优化（只有 M2 数据显示有需要才做）

- OPFS 索引缓存（D18）、CLI 导出 `.jbidx`（D19）、独立的支配树 Worker（D09）、多 Worker 分段扫描（D15）。

### 6.1 任务拆分（`feature_list.json`）

按执行顺序编号；每条都附带 `scripts/e2e-features.mjs` 检查。

| id | 内容 | 里程碑 | 依赖 |
| --- | --- | --- | --- |
| feat-083 | 堆转储语料采集脚本 + 入库小 fixture（S4） | M0 | — |
| feat-084 | wasm64 可行性原型（S1） | M0 | — |
| feat-085 | `crates/jblock-heap` workspace 拆分 + 构建 / 门禁接入（D12、D13） | M1 | — |
| feat-086 | HPROF push 扫描器、记录模型、visitor、`ReadAt` 与块缓存、截断容错（D01、D02、D20、D22） | M1 | 083, 085 |
| feat-087 | 扫描吞吐基准（S2），确定优化级别与块大小 | M0/M1 | 086 |
| feat-088 | 流式摘要：直方图、线程栈、大数组、GC root 统计 + CLI 输出 | M1 | 086 |
| feat-089 | `.gz` hprof（S3 + D17），Web 与 CLI | M1 | 086 |
| feat-090 | Web：`HeapSession`、`heap.worker.ts`、导入识别、摘要页、进度与取消 | M1 | 088 |
| feat-091 | IdMap、HeapIndex、CSR（D03–D07、D11） | M2 | 086 |
| feat-092 | GC root 路径、支配树、retained size、`AnalysisOptions`（D08、D10、U3） | M2 | 091 |
| feat-093 | 峰值预估与降级、实测回填容量模型（D21） | M2 | 092 |
| feat-094 | Web 与 CLI：支配树、retained 直方图、Path to GC Roots | M2 | 090, 092 |
| feat-095 | wasm64 产物 + 运行时选择（仅在 S1 通过时） | M3 | 084, 093 |
| feat-096 | CLI GitHub Release 发布 + 网页下载入口 | — | 088 |

M4（索引缓存、`.jbidx`、独立支配树 Worker、多 Worker 扫描）不预先登记，等 M2 数据表明需要时再加。

## 7. 测试与基准

- **单元测试**：在 `jblock-heap` 中用 `cargo test`。主机是 64 位，等于已经覆盖了 wasm64 的指针宽度；wasm32 的 32 位溢出边界另外用 `wasm-bindgen-test` 补测。
- **构造型用例**：写一个测试用的 hprof 生成器，覆盖截断文件、id 不对齐（强制走 `Full64`）、深链表、环、不可达对象、超长数组、多个段。
- **健壮性**：可选用 `cargo-fuzz` 测试扫描器，目标是任意输入都不 panic。
- **对照**：本地用 MAT headless（`ParseHeapDump.sh`）的直方图和 Top 支配者结果做对照。
- **基准**：每个阶段记录耗时、MB/s、峰值 `memory.buffer.byteLength`，写入 `progress.md`。e2e 对入库的小 fixture 断言结果，并设一个宽松的时间上限。
- **验证门禁**：`init.sh` 和 CI 增加 heap crate 的测试与 wasm 构建；wasm64 构建作为 CI 的可选任务，失败不阻塞。

## 8. 评审结论（2026-12-09）

1. §1 的容量分级阈值先按估算值接受，由 S2 和 M2 的实测结果校准。
2. **接受**：在 Safari 27.3 稳定版普及之前，Safari 用户打开超过 3 GB 的 dump 只能走 CLI。
3. **需要**"包含不可达对象"开关：默认对齐 MAT（丢弃不可达对象），`AnalysisOptions` 提供 `keep_unreachable`，结果里记录所用口径（U3）。
4. **CLI 分发**：通过 GitHub Release 发布各平台二进制，网页上的降级提示和帮助里给出下载链接（feat-096）。
5. **格式范围（hprof 解析器第一版）**：

| 格式 | 第一版 |
| --- | --- |
| HotSpot `JAVA PROFILE 1.0.2`（分段） | 支持（核心） |
| HotSpot `JAVA PROFILE 1.0.1`（单个 `HEAP_DUMP` 记录） | 支持；不可按段并行 |
| HotSpot `-gz` 压缩 | 支持（feat-089，方式由 S3 决定） |
| GraalVM Native Image hprof | 容错解析，实测可用即视为支持 |
| Android `JAVA PROFILE 1.0.3` | 扫描器识别其额外子记录并正确跳过（子记录没有长度前缀，不认识就无法继续解析），不做 Android 专项分析（堆区过滤、Bitmap 等） |
| OpenJ9 PHD、OS core dump、YourKit / JProfiler 快照 | 不支持；识别后给出转换建议（core dump → `jhsdb jmap --binaryheap`） |

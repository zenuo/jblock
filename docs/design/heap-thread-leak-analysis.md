# 堆转储：线程与内存泄漏分析（参照 Eclipse MAT）— 设计

> 状态：**已评审**（2026-12-10，§8 已定）。任务拆分见 §7 与 `feature_list.json` 的 `feat-097` – `feat-100`（登记为 planned）。
>
> 前置：`docs/design/hprof-large-file-performance.md` 中已完成的对象索引、支配树、retained size、GC Root 路径、对象字段读取、线程名，以及 §5.6 与 MAT 的逐对象对齐（线程栈上局部变量已挂在线程对象下）。

## 1. 目标与边界

参照 Eclipse MAT 的 **Thread Overview / Thread Details** 和 **Leak Suspects** 报告，在网页和 CLI 中回答三个问题：

1. 哪些线程占着内存，占在哪一帧的哪个局部变量或 ThreadLocal 上；
2. 堆里最可疑的泄漏是什么，东西堆积在哪个容器里（累积点），为什么还活着；
3. 线程本身是否在泄漏（线程池创建后没有关闭、线程越来越多），是谁创建的。

前两项以 MAT 为参照并用本地 MAT 对照验证（与 §5.6 相同的方法）；第三项是 MAT 没有的规则，属于 jblock 的增量。

**本期不做**：JFR `jdk.ThreadStart`（线程创建现场的调用栈）、NMT / `/proc` 等原生线程信息、虚拟线程（JDK 21 `VirtualThread` 的栈不在 HPROF 帧里，也不在传统线程转储里）、OQL。

## 2. 用户场景

- **线上 OOM 后拿到 dump**：首页直接给出 Leak Suspects，例如"`com.acme.Cache` 的一个实例占堆 63%，东西堆积在其中的 `ConcurrentHashMap$Node[]`，路径：`static INSTANCE` → …"。
- **线程持有大对象**：某个工作线程在处理大请求时 OOM，报告指出"线程 `http-nio-8080-exec-7` 的局部变量共占 1.2 GB，主要在 `ReportExporter.export(ReportExporter.java:88)` 这一帧的 `byte[]`"。
- **ThreadLocal 泄漏**：应用服务器线程池中的线程通过 ThreadLocal 持有已卸载 webapp 的对象，或 ThreadLocal 键已被回收但值仍被持有（stale entry）。
- **线程泄漏**：每次请求 `Executors.newFixedThreadPool(...)` 却不 `shutdown()`，dump 里有几百个 `pool-#-thread-#`，并且其中绝大多数线程池已经没有任何应用代码引用。

## 3. 与 MAT 的功能对照

| MAT 功能 | 本设计 | 依赖的已有能力 | 新增 |
| --- | --- | --- | --- |
| Thread Overview（名字、retained、shallow、上下文类加载器、daemon、优先级、状态） | §4.2 线程概览 | 线程名、retained（含栈上局部变量）、字段读取 | 线程状态解析、汇总函数、视图 |
| Thread Details / Thread Stacks（按帧列出局部变量） | §4.3 栈帧与局部变量 | 栈帧（STACK TRACE）、局部变量挂在线程下 | **保留 Java-frame root 的帧号**（建索引时目前丢弃） |
| Leak Suspects：单个大对象 | §4.4 | 支配树顶层（已按 retained 排序） | 阈值、报告 |
| Leak Suspects：同一个类的大量实例 | §4.4 | 支配树顶层 | 按类与类加载器分组 |
| 累积点（accumulation point） | §4.4 | 支配树子节点（已按 retained 排序） | 下降规则 |
| 线程类嫌疑（"线程的局部变量共占 …"） | §4.4 + §4.3 | 同上 | 文案 |
| 到 GC Root 的最短路径 | 已有（带字段名） | — | — |
| —（MAT 无） | §4.5 线程泄漏专项：名字模板分组、**孤立线程池**、ThreadLocal 占用与 stale entry | 可达性计算、字段读取 | 规则与 Findings |

## 4. 设计

### 4.1 需要补的数据

- **帧号**：`ROOT_JAVA_FRAME` / `ROOT_JNI_LOCAL` 记录里带有帧号（栈迹中的下标，`-1` 表示未知）。`index.rs` 收集 GC Root 时目前只保留 `(id, kind, thread serial)`；改为同时保留帧号，并把"线程 → 局部变量"列表改为 `(local, frame)`。内存增加可忽略（root 记录数通常只有几千）。
- **线程字段**（实测）：

| JDK | 名字 | 状态 / daemon / 优先级 / 任务 | 其他 |
| --- | --- | --- | --- |
| 8 – 18 | `Thread.name` | `Thread.threadStatus`、`daemon`、`priority`、`target` | `contextClassLoader`、`threadLocals`、`inheritableThreadLocals`、`group` |
| 19+（含 21） | `Thread.name` | `Thread.holder` → `FieldHolder.threadStatus`、`daemon`、`priority`、`task`、`group` | 同上 |

- **线程状态**：`threadStatus` 是 JVMTI 位标志，按 `jdk.internal.misc.VM.toThreadState` 的规则映射：`0` → NEW，`TERMINATED (0x2)` → TERMINATED，`RUNNABLE (0x4)`，`BLOCKED_ON_MONITOR_ENTER (0x400)` → BLOCKED，`WAITING_INDEFINITELY (0x10)` → WAITING，`WAITING_WITH_TIMEOUT (0x20)` → TIMED_WAITING。

### 4.2 线程概览

`threads.rs` 中的 `thread_overview(ix, dt, src) -> Vec<ThreadRow>`，每个 `ROOT_THREAD_OBJECT` 一行，另外加上堆中仍存在但已结束的 Thread 对象（无 thread root，状态为 TERMINATED 或 NEW），它们本身可能就是泄漏：

```
ThreadRow { serial?, object, name, state, daemon, priority,
            context_loader: Option<ObjectRow>,   // 类加载器对象及其类名
            shallow, retained,                    // retained 已含栈上局部变量
            frames, locals, thread_locals_retained, name_template }
```

默认按 retained 降序。网页表格可排序、可筛选；CLI 的 `threads` 段改为输出这张表（`-v` 时附栈和局部变量）。

### 4.3 栈帧与局部变量（Thread Details）

`thread_details(ix, dt, src, thread) -> Vec<FrameLocals>`：按栈迹顺序列出每一帧（类、方法、源文件:行号），帧下列出该帧引用的局部变量（`ObjectRow`：类、标签、shallow、retained）。帧号未知的局部变量归入"未知帧"。网页中在线程概览行内展开；局部变量行上可以跳转到支配树或 GC Root 路径。

### 4.4 Leak Suspects（参照 MAT FindLeaksQuery）

输入：支配树、分析后的堆大小 `H`、阈值 `p`（默认 10%，可调整）。

1. **单个大对象嫌疑**：retained ≥ p·H 的顶层支配者。
2. **同类大量实例嫌疑**：把顶层支配者按（类，类加载器）分组，组内 retained 之和 ≥ p·H，且组内没有成员已经是单个大对象嫌疑。
3. **累积点**：从嫌疑对象（同类嫌疑取组内最大的成员）出发，沿支配树走向 retained 最大的子节点，只要子节点 retained ≥ r·当前节点（`r` 默认 0.7），就继续下降；在出现明显落差的节点停下，这个节点就是累积点（通常是集合、Map、数组这类容器）。下降过程中经过的对象构成"嫌疑对象 → 累积点"的支配链。
4. **线程类嫌疑**：嫌疑对象是 Thread（或支配链经过 Thread）时，用 §4.3 的数据指出占用最大的帧和局部变量。
5. **每个嫌疑的报告**：一句话描述（谁、多少、占比、由哪个类加载器加载、累积点在哪）、支配链、累积点到 GC Root 的最短路径（带字段名）、关键词（类名、类加载器）。

`p` 与 `r` 的默认值来自对 MAT 的了解，**需用本地 MAT 的 Leak Suspects 报告确认**（§6）。目标是嫌疑对象集合与累积点与 MAT 一致，措辞不必相同。

**对照结论（feat-099，2026-12-10）**：取 **p = 10%、r = 0.7**（与 MAT 1.17 的默认值相同），在 `jdk21-threads` / `jdk8-threads` 上与 MAT 报告逐项一致：嫌疑个数（3）、类型、retained 字节数与占比（两位小数）、累积点的类与地址、线程嫌疑的帧与局部变量地址、"top consumers" 的类/个数/字节数。对照中确认的 MAT 细节，已按此实现：

- 同类分组只针对**剩余的**顶层支配者（已是单个大对象嫌疑的不参与），按类对象分组（即类 + 类加载器）；比较用严格大于（`> p·H`）。夹具中 `java.lang.Thread` 组为 47（JDK 8 为 34）个实例，不含已单独成为嫌疑的 jblock-holder。
- 同类嫌疑的累积点不是"最大成员向下走"，而是 MAT 的**公共路径**：从 GC Root 出发、超过 80% 成员共享的最短路径的末端（成员 > 10,000 时取最大的 10,000 个）。线程组没有公共路径（每个线程本身就是 GC Root），与 MAT 一样不给累积点。
- 线程嫌疑的"显著帧"：retained ≥ 堆 1% 的局部变量（不含线程自身），最多 10 帧。
- 敏感度：在这两个夹具上，p 在 (9.3%, 17.5%) 之间、r 在 (0.0001, 0.9997) 之间都得到同样结果；9.3% 是 jblock-tl-owner 线程的占比（p = 5% 时它成为第 4 个嫌疑，测试覆盖）。
- 性能：2.6 GB / 4900 万对象的语料上，嫌疑计算（含 1.9 GB 嫌疑的 retained 集合按类统计）对总耗时（10.3 s）和峰值内存无可测影响。

```
LeakSuspect { kind: object | class | thread,
              subject: ObjectRow | ClassGroup { class_name, loader, count },
              retained, share,
              chain: Vec<ObjectRow>, accumulation: ObjectRow,
              path: Vec<PathStep>,
              thread: Option<ThreadLocalsSummary> }
```

网页上作为堆分析的第一个报告区块（与 MAT 一样放在最前面），CLI 增加 `suspects` 段并放进默认输出。

### 4.5 线程泄漏专项（MAT 没有的规则）

1. **名字模板分组**：把线程名中的数字串替换成 `#`（`pool-#-thread-#`、`Timer-#`、`http-nio-#-exec-#`）。每组统计线程数、状态分布、空闲比例、retained 之和，以及模板中第一个数字段的不同取值个数（对 `pool-#-thread-#` 来说就是不同线程池的个数）。
2. **线程所属的执行器**：
   - `ThreadPoolExecutor` / `ScheduledThreadPoolExecutor`：Thread 的任务字段（JDK ≤ 18 为 `target`，19+ 为 `holder.task`）指向 `ThreadPoolExecutor$Worker`，其 `this$0` 即线程池；
   - `ForkJoinWorkerThread` → `pool`；
   - `java.util.TimerThread` → `queue`（`Timer` 本身通过 `threadReaper` 等关联，按实测确定）。
3. **孤立线程池**：线程池除了它自己的工作线程之外，没有任何 GC Root 能到达它，说明应用代码已经丢掉了对它的引用，再也没有机会调用 `shutdown()`。判定方法：做**一次** BFS，起点是所有 GC Root，但排除属于线程池工作线程的线程对象 root（它们的栈上局部变量也随之排除）；BFS 能到达的线程池是"仍被应用引用"，到达不了的就是孤立线程池。复杂度 O(N + E)，额外内存为一个 N 位的位图加队列。
4. **ThreadLocal**：`Thread.threadLocals` / `inheritableThreadLocals` → `ThreadLocalMap.table`（`Entry[]`）→ `Entry`（继承 `WeakReference`：`referent` 为 ThreadLocal 键，`value` 为值）。按线程汇总值的 retained，按 ThreadLocal 键的类汇总，并单独统计 **stale entry**（`referent` 为 null，即键已被回收但值仍被线程持有）。
5. **Findings**（命名沿用 GC 日志的风格，用 `HT` 前缀）：

| 规则 | 条件（默认阈值，评审时确认） | 严重级别 |
| --- | --- | --- |
| HT01 孤立线程池 | 存在孤立的线程池 | ≥ 1 个为 warning，≥ 10 个为 critical |
| HT02 每次调用新建线程池 | 同一模板下不同线程池编号 ≥ 20，且每个池线程数 ≤ 2 | warning |
| HT03 大量空闲同模板线程 | 同一模板 ≥ 100 个线程且 ≥ 90% 空闲 | info / warning |
| HT04 stale ThreadLocal | stale entry 的值合计 ≥ 1% 堆或 ≥ 10 MB | warning |
| HT05 线程局部变量占用大 | 单个线程的局部变量合计 ≥ 10% 堆 | warning（与 Leak Suspects 中的线程类嫌疑联动） |

每条给出证据（模板、数量、示例线程名、线程池对象、创建者线索：`threadFactory` 类、`contextClassLoader`）和修复建议（复用共享线程池、用 try-with-resources 管理 `ExecutorService`（JDK 19+）、在 finally 中 `shutdown()`、`ThreadLocal.remove()`）。

线程转储一侧（`parser.rs`）复用名字模板分组，增强现有的跨转储 `ThreadLeak`：按模板统计增长，识别"线程池编号离散"。这部分不依赖堆转储，纳入 feat-100（评审结论 §8）。

**实现结论（feat-100，2026-12-10）**——夹具上实测后确定的细节：

- **孤立判定的 BFS 不走这些边**（否则夹具上判定全错）：`Reference.referent`（JDK 8 的 `ThreadPoolExecutor` 有 `finalize()`，每个线程池都挂在 `Finalizer.unfinalized` 链上）；`PhantomReference` 及其子类（JDK 9+ 的 Cleaner：`PhantomCleanableRef.action → Timer$ThreadReaper.queue`，正是为被丢弃的 Timer 准备的回收动作）；`MonitorUsed` 根（JDK 8 的 Timer 线程在自己的队列上 `wait()`）。为了不在 BFS 中逐个回读 Reference 对象，建索引时把 Reference 的 `referent` 放在该对象出边的**最后一条**，并在 kind 字节的高位做标记（无额外内存；`HeapIndex::referent` / `strong_outbound`）。支配树、retained 与 MAT 对照结果不变。
- **Timer 的身份**：被丢弃的 `java.util.Timer` 对象在转储中已不存在（两个 JDK 都是），只剩 `TimerThread` 与 `TaskQueue`，因此以 `TimerThread.queue`（`TaskQueue`）代表 Timer。
- **结果**：JDK 21 / 8 夹具上，孤立的恰好是未放入 `POOLS` 的 20 个线程池 + 3 个 Timer，保留的 10 个线程池不孤立；stale ThreadLocal 恰为 jblock-tl-owner 的 5 个（5 × 65,552 B），`POOL_LOCAL` 在 30 个线程中各 98,320 B。
- **HT02** 增加条件：模板至少含两个数字段（`pool-#-thread-#`），或这些线程实际属于 ≥ 20 个执行器；否则 `worker-0…worker-31` 这类普通编号线程会误报（2.6 GB 语料上实测发现）。线程转储侧用同一规则（单个转储即可判定）。
- **HT03**：≥ 100 个线程且 ≥ 90% 空闲为 info，空闲线程 ≥ 500 为 warning。
- **HT05** 只计线程**支配**的栈上局部变量（线程独自保活的部分）；否则 main 线程栈上持有的其他 Thread 对象（它们自己就是 GC Root）会被算进去。
- 性能：孤立判定 BFS 只在存在执行器时执行；2.6 GB 语料上 CLI 总耗时不变（10.3 s），浏览器（Chrome，wasm64）从加载到分析完成 16.85 s，对照 feat-099 构建 16.7 s。

### 4.6 模块与接口

- `crates/jblock-heap/src/threads.rs`：线程字段与状态解析、线程概览、栈帧与局部变量、名字模板、执行器归属、孤立线程池、ThreadLocal。
- `crates/jblock-heap/src/suspects.rs`：Leak Suspects（阈值、分组、累积点、线程类嫌疑）。
- wasm `HeapSession`：`threads()`、`threadDetails(object)`、`suspects(options)`、`threadLeaks()`，都在 `analyze()` 之后可用，结果按需计算并缓存在会话中。
- CLI：`suspects` 段（默认开启）、增强后的 `threads` 段、`thread-leaks` 段。
- 网页：报告顺序为 概览 → **Leak Suspects** → 类直方图 → 按类 retained → 支配树 → **线程**（概览 + 展开详情）→ **线程泄漏** → GC Root 路径 → 最大数组 → GC Root；8 种语言。

### 4.7 性能与内存

所有新计算都在支配树之后，最多是 O(N + E) 的一次遍历（孤立线程池 BFS、累积点下降只走少数路径），额外内存是位图和队列，远小于支配树阶段的峰值，不改变 `estimate.rs` 的预算。字段读取只针对线程、线程池和 ThreadLocal 相关的少量对象，走现有的随机读与块缓存。

## 5. 决策（双向门）

| 决策 | 选择 | 可逆性 |
| --- | --- | --- |
| Leak Suspects 默认阈值 | 对照 MAT 后另定（评审结论 §8）；对照前的起点为 p = 10%、r = 0.7 | 常量，可调；网页提供阈值输入 |
| 线程状态 | 按 JVMTI 位映射 | 函数内实现 |
| 孤立线程池的判定 | 一次排除式 BFS | 判定函数可替换为逐个精确判定 |
| Findings 阈值 | 见 §4.5 表 | 常量，评审后可改 |

## 6. 测试与对照

- **新的采集场景**：给 `HeapWorkload` 增加开关，采集**独立的** `jdk21-threads` / `jdk8-threads` 夹具（不改动现有夹具，避免已有断言变化，单个 < 2 MB）：
  - 一个线程的深层栈帧持有大数组（线程类嫌疑、帧号）；
  - ThreadLocal 持有大对象，另造若干 stale entry；
  - 循环创建线程池并不关闭，其中一部分仍放在静态列表里（用于区分孤立和未孤立）；
  - 一个静态集合持续累积对象（单个大对象嫌疑和累积点），以及大量同类实例（同类嫌疑）。
- **MAT 对照**：本地运行 MAT 的 `org.eclipse.mat.api:suspects` 报告和 `thread_overview` 查询，把嫌疑对象、累积点、线程 retained 整理为入库的期望数据（与 §5.6 的 `*.mat.csv.gz` 做法相同），由 cargo 测试比对；CI 不需要安装 MAT。
- **单元测试**：累积点下降（合成支配树）、线程状态映射、名字模板、孤立线程池（合成引用图）、ThreadLocal stale 判定。
- **浏览器验证**：与此前相同的 `/tmp/jblock-browser` 脚本方式，并把证据记入 `progress.md`。

## 7. 任务拆分（`feature_list.json`）

| id | 内容 | 依赖 |
| --- | --- | --- |
| feat-097 | 采集场景与夹具：栈帧大对象、ThreadLocal（含 stale）、线程池泄漏（部分孤立）、累积与同类大量实例；JDK 21 / 8；MAT Leak Suspects 与线程概览的期望数据 | feat-083 |
| feat-098 | 线程概览与栈帧局部变量：保留帧号、线程字段与状态解析、`ThreadRow` / `FrameLocals`、网页与 CLI 视图，与 MAT 线程 retained 对照 | feat-094, feat-097 |
| feat-099 | Leak Suspects：单个大对象、同类大量实例、累积点、线程类嫌疑、GC Root 路径；网页首个报告区块、CLI `suspects` 段；与 MAT 报告对照 | feat-098 |
| feat-100 | 线程泄漏专项：名字模板分组、执行器归属、孤立线程池、ThreadLocal 占用与 stale entry、HT01–HT05；线程转储侧的模板分组增强 | feat-098 |

建议顺序：097 → 098 → 099 → 100。

## 8. 评审结论（2026-12-10）

1. **Leak Suspects 默认阈值**：不直接沿用 MAT 的值，先用本地 MAT 对照（§6），再根据对照结果另定 p 与 r，结论记入本文 §4.4（feat-099）。
2. **HT01–HT05 的阈值与严重级别**：按 §4.5 的表执行。
3. **线程转储侧的名字模板分组**：纳入 feat-100（不再是可选项）。
4. **本地运行 Eclipse MAT** 生成期望数据：同意，feat-097 / feat-099 按需多次运行。

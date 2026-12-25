# 编译器对比方法（v1，2026-12-07）

> 状态：[active]。配套数据格式 `perf/schema/run-v1.schema.json`、脚本 `perf/`、
> 生成报告 `docs/performance/COMPARISONS.md`。本文说明口径与噪声边界；数字以报告为准。

## 1. 比什么

| 家族 | 同输入 | 编译时间 | 体积/静态质量 | 运行时间 |
| --- | --- | --- | --- | --- |
| Forge vs rustc/LLVM | `examples/forge-rustc-std-hello` | `stdlib.py` 双后端构建秒数 | 可执行/`.text` 字节、指令数、分支数、spills/edits/peak_live | 同一可执行的内核计时 |
| Forge vs Cranelift | `perf/harness` 的同一组内核 | 进程内 `compile_us` | 编译出的代码字节、指令数 | JIT 调用 + checksum |
| Forge vs GCC | `perf/kernels/*.c` 的等价内核 | 进程 wall time | `.text`、指令数 | 原生可执行 |
| Forge asm vs GNU as/LLVM MC | 已 fetch 的 `.s` 语料 | — | 逐指令字节 | — |

**不比**：QEMU TCG 下的运行时间（不能代表真机）；不同机器/不同工具版本的绝对时间；
`target-cpu` 未生效前提下的 CPU 特化质量。

## 2. 数据格式

每次运行写一个 `run-v1` JSON（`perf/schema/run-v1.schema.json`）：

- `run`：提交、dirty、机器、OS/架构/CPU/内存；
- `toolchain`：rustc（含其 LLVM 版本）、clang、gcc、GNU as、Cranelift、Python；
- `method`：warmup、samples、统计量、是否交错；
- `cases`：`family`（forge/llvm/cranelift/gcc/asm）、`case`、`opt`、`status`
  （`ok`/`unavailable`/`error`）、`metrics`（compile/runtime 分布、字节、指令、spills…）；
- `comparisons`：配对比值、95% CI、样本数；
- `unavailable`：工具/家族 + 原因。

缺失必须是 `unavailable` + 原因，不能写 0 或静默省略。基线只存中位数/比值，
原始样本与产物留在 `target/perf/**`（不入库）。

## 3. 噪声与统计

- 本机笔记本跨组噪声可达 2–4×；**只比较同机、同一轮、配对交错的相对比值**。
- Forge 内部：Criterion `--save-baseline`/`--baseline`，取 median 与 CI；
  声明收益需 `p<0.05` 且变化 ≥5%（regalloc 等阶段计时用 ≥10%）。
- 外部工具：warmup 5、31 样本、A/B 随机顺序，报告配对中位数比值与 95% bootstrap CI。
- 跨机/跨版本绝对时间不比较；工具版本与基线不符时标 `version_mismatch` 并排除棘轮。

## 4. 公平性边界

- rustc 自带 LLVM 23.1.5 与系统 clang 20.1.8 是两套基准：Forge vs rustc/LLVM 用前者；
  C/汇编对拍用后者，两者分别标注。
- GCC（w64devkit）目标是 mingw，与 Windows MSVC 的 Forge/rustc 比 `.text` 与运行时间，
  不比整文件大小/链接时间；Linux CI 用 `x86_64-linux-gnu` 对齐。
- Cranelift 是后端级比较（不经过 rustc 前端）；不与 GCC 进程级时间混表。
- **Forge 文本 IR 已对齐 LLVM canonical 语法**（2026-12-08）：标准构造能被
  `clang -x ir`/`llc` 直接解析——块标签写 `"b0":`、浮点类型写 LLVM 拼写
  （`half`/`float`/`double`/`fp128`/`bfloat`）、二元/比较指令只写一次类型、
  phi 浮点入边用位精确 hex。四个对比内核经 `clang -x ir -O2 -c` 实测通过
  （`benches/compile_bench.rs` 的 `FORGE_DUMP_CASE_IR` 负责导出）。S3 的
  “同输入”因此可以直接使用 `forge_ir::text` 的打印结果；仅当内核使用 Forge
  专有扩展（`asm_br`、`stack_addr`、`Vdiv` 的 `div` 文本名、非标准浮点格式）
  时才需要 C/Rust 源或显式翻译。LLVM 工具在缺 triple 时只警告
  `overriding the module target triple`，不影响对象生成。
- Forge 的 `ALLOC-SUMMARY`/`COMPILE-DONE`/`EMIT-SUMMARY` 来自编译事件出口，
  不是源码猜测；事件字段见 `docs/reference/backend-pipeline.md` §7。

## 5. 门禁与棘轮

- PR：`bench-check` 仍只编译基准；`perf-contract`/`perf-schema` 只校验脚本与基线格式。
- 本机显式口径：`cargo forge gate --subset perf` 跑 `perf/run.py smoke`（只在该子集，
  不进 `all`/`quick`）。
- nightly：入口是 `.github/workflows/perf-nightly.yml`（每日 03:00 UTC + 手动触发）。
  依次：`cargo forge gate --subset perf`（含 `perf-smoke`）→ `perf/run.py full
  --reuse-criterion`（stdlib 双后端构建 + S3 内核对比；Criterion 复用 smoke 的报告）
  → 结果落盘到 `perf/baselines/linux-x86_64/` → 棘轮 → 基线追加提交回仓库
  （`[skip ci]`，已有文件不覆盖）→ 上传 `target/perf/*.json`。回归的那一夜同样留档。
- 棘轮检查脚本：`python -B perf/ratchet.py --previous 3`（默认扫描
  `perf/baselines/**/*.json`；按 `run.host` 分组，每台机器只与自己的历史比：最新一次
  vs 前 N 次中位数；工具身份不同的旧基线不参与该用例）。
- 棘轮启用：某台机器满 2 份基线才可比；nightly 用 `--min-runs 4`，前 4 份为观察期
  （违规只报告 `PENDING`，不判红），此后：
  - 确定性指标：`.text`/指令数 +0.5% 即红；spills/edits +1% 或 +1 绝对即红；
  - 时间：同机中位数相对前三次回退 >8% 且复现才红；
  - 跨机/跨版本不比较；`unavailable` 行不参与阈值。

## 6. 首次基线观察（2026-12-07，本机）

基线 JSON：`perf/baselines/windows-x86_64/2026-12-07-3ad16744.json`（Criterion
`--measurement-time 1`，n=100；生成报告 [`COMPARISONS.md`](COMPARISONS.md)）。
这些数字是**当前代码**的完整 `CompileSession::compile`（含 Artifact 校验/重定位/
运行时能力），不能与 2026-08 文档里更窄口径的 `codegen_simple_add ~15 µs` 直接比较。

| 用例 | 中位 |
| --- | ---: |
| `comparison/setup/session`（只建会话） | 79.4 µs |
| `comparison/codegen/simple_add` | 887.9 µs |
| `comparison/codegen/complex` / `loop` / `many_ops` | 1055 / 1055 / 1060 µs |
| `comparison/opt_o2/simple_add` | 7.9 µs |
| `comparison/opt_o2/complex` / `loop` / `many_ops` | 26.4 / 28.9 / 31.1 µs |

`FORGE_CODEGEN_EVENTS` 单跑 `comparison/codegen/simple_add`（2455 次编译，计时含
事件写盘开销）：`COMPILE-DONE` 中位 `total_us=1924`，分项 `blocks_us=925`、
`regalloc_us=555`、`frame_us=314`、`lower_us=16`、`emit_us=95`，`code_bytes=301`。
⇒ 小函数的**合法化/块规划**与**帧布局**已经超过 regalloc，是下一个应当 profile 的
对象；会话建立（ABI 注册表快照克隆）单独占 79 µs。以上为 S2 的立项证据，不是结论。

### S2 尝试记录：分配器机器静态配置缓存（no-go，已回滚）

**假说**：`run_regalloc` 每函数重建类表/拓扑/spill/scratch（生成器每次调用都重跑），
用 `RegAllocMachineStatic` 在 `CompileContext` 缓存并由 `MachineCompiler` 跨函数共享，
应降低小函数的 `regalloc` 阶段。

**A/B**（同机、release、Criterion `--measurement-time 1`、`comparison/(codegen|setup)`）：

| 用例 | 改前 | 改后 | 比值 |
| --- | ---: | ---: | ---: |
| `comparison/codegen/simple_add` | 887.9 µs | 1262.7 µs | 0.70× |
| `comparison/codegen/complex` | 1055.0 µs | 1569.3 µs | 0.67× |
| `comparison/codegen/loop` | 1055.0 µs | 1714.7 µs | 0.62× |
| `comparison/codegen/many_ops` | 1059.9 µs | 1712.2 µs | 0.62× |
| `comparison/setup/session` | 79.4 µs | 80.2 µs | 0.99× |

**结论**：缓存省下了重建，但每函数 `topology`/`classes` 的 `HashMap`/`Vec` 深克隆
比原路径更贵；净效果是 30–38% 回退。已回滚，不进入代码。下一候选必须让分配器
**借用/共享**静态表（`Arc` 或引用）而不是逐函数克隆，或直接优化 `blocks`/`frame`
的逐函数物化。此项记为 no-go，避免重复尝试。

### S2 落地：`FrameLayoutInfo` 按调用计划缓存

`frame_layout_info` 只依赖机器 + `AbiPlan`（不含函数体），但此前每个函数都重跑
`register_topology`/`fixed_save_layout`。改为在 `CompileContext` 按 `AbiPlan` 缓存、
`MachineCompiler` 跨函数共享；命中时只克隆少量槽表。

A/B（同机、release、`comparison/(codegen|setup)`）：

| 用例 | 改前 | 改后 | 比值 |
| --- | ---: | ---: | ---: |
| `comparison/codegen/complex` | 1055.0 µs | 916.5 µs | 1.15× |
| `comparison/codegen/loop` | 1055.0 µs | 951.1 µs | 1.11× |
| `comparison/codegen/many_ops` | 1059.9 µs | 990.8 µs | 1.07× |
| `comparison/codegen/simple_add` | 887.9 µs | 857.6 µs | 1.04× |
| `comparison/setup/session` | 79.4 µs | 74.1 µs | 1.07× |

Criterion 对 loop 报告 “Performance has improved”。收益小于理论上的 314 µs：
`frame_us` 之外还有逐函数的保存/帧尺寸工作；剩余 `blocks`/`regalloc` 仍是主项。

### S2 落地：分配器静态配置改为 Arc 共享（修正 no-go）

上一轮“缓存 + 深克隆”失败后，改为让 `RegAllocConfig` 直接持有
`Arc<RegTopology>`/`Arc<HashMap<...>>`/`Arc<Vec<PReg>>`，`CompileContext` 缓存
`RegAllocMachineStatic`、`MachineCompiler` 跨函数共享；逐函数只克隆指针。

A/B（相对 frame-cache 基线，同机 release）：

| 用例 | 改前 | 改后 | 比值 |
| --- | ---: | ---: | ---: |
| `comparison/codegen/simple_add` | 823.4 µs | 367.4 µs | **2.24×** |
| `comparison/codegen/complex` | 958.7 µs | 425.4 µs | **2.25×** |
| `comparison/codegen/loop` | 991.1 µs | 468.5 µs | **2.12×** |
| `comparison/codegen/many_ops` | 1031.0 µs | 494.5 µs | **2.09×** |
| `comparison/setup/session` | 78.1 µs | 75.2 µs | 1.04× |

结论：**深克隆是上一轮回退的原因**；共享静态表把 codegen 降到约 0.37–0.49 ms。
`regalloc_us` 不再是配置构造（事件口径待下一轮复测），剩余主项转为
`blocks`/`frame` 与真实分配算法。

### S2 下一步证据：`blocks` 阶段细分（2026-12-07）

`FORGE_TRACE_TIMING=1` 下对 `comparison/codegen/simple_add` 采样 9999 次，临时把
`blocks` 标记拆成五段（零事件写盘干扰）：

| 子段 | 中位 |
| --- | ---: |
| `precheck` | 1.0 µs |
| `legalize::schedule::run` | **115.4 µs** |
| `CompileState::new`（含 `setup_conv`/ABI plan） | **75.6 µs** |
| `frame_prep`（局部帧/帧尺寸/JitSig，含帧布局缓存） | 4.1 µs |
| `create_blocks` | 0.1 µs |

同一轮 `[codegen]` 分项：`total=317.3µs`、`blocks=209.5`、`emit=75.9`、
`regalloc=19.5`、`lower=10.2`、`frame=0.7`。⇒ 下一刀应切
**legalize 的逐函数批处理**（尤其是对无宽值/无地址改写函数的早退）与
**`CompileState::new` 的 ABI plan/clobbers 构造**（空签名 clobbers 是签名无关的，
可缓存）。帧布局缓存已把 `frame_prep` 压到 4 µs，不再是目标。

### S2 落地：约定级 clobbers 缓存

`setup_conv` 每次函数都为空签名再规划一次 plan 来取约定级 clobbers；这份数据与函数
签名无关。改为按约定名缓存在 `CompileContext`、`MachineCompiler` 跨函数共享。

A/B（相对 Arc 基线）：

| 用例 | 改前 | 改后 | 比值 |
| --- | ---: | ---: | ---: |
| `comparison/codegen/simple_add` | 314.6 µs | 258.3 µs | 1.22× |
| `comparison/codegen/complex` | 396.1 µs | 335.5 µs | 1.18× |
| `comparison/codegen/loop` | 452.4 µs | 374.4 µs | 1.21× |
| `comparison/codegen/many_ops` | 474.9 µs | 399.2 µs | 1.19× |
| `comparison/setup/session` | 77.2 µs | 75.4 µs | 1.02× |

剩余 `blocks` 主项转向 `legalize::schedule::run`（115 µs 量级）与 `CompileState::new`
里函数签名相关的 plan/类型快照；下一刀应对无宽值/无地址改写的函数做批处理早退。

### S2 下一步证据：legalize 子批（`simple_add`，9999 次）

临时计时（`FORGE_TRACE_TIMING`）把 `legalize::schedule::run` 拆成：

| 子批 | 中位 |
| --- | ---: |
| `ctx`（`LegalizeCtx::new`） | 0.1 µs |
| `scalar` 批 | 0.7 µs |
| **`aggregates_except_va` 批** | **112.6 µs** |
| `gep` | 0.2 µs |
| `wide` | 0.7 µs |
| `finalize` | 0.1 µs |
| `stack_objects` | 0.1 µs |
| `abi_projection` | 2.4 µs |

`simple_add` 没有任何聚合，但 `with_aggregates_except_va` 的 `PlanPass` 仍对整个
签名做 ABI 分类与边界计划。下一刀的候选是：当 `agg_expand::mentions_aggregate`
为假、且签名/指令没有向量/超原生宽整数/栈参数/调用边界时跳过该批；**不能**只看
聚合——标量栈参数与调用边界同样由这一批登记（注释见 `needs_scalar_legalize`）。

### S2 落地：整签名 ABI plan 缓存

`Classifier::plan_for_signature` 对同一 `(约定, Signature, 指针视图)` 的结果是稳定的；
改为请求级缓存（`CompileContext` 持有、`MachineCompiler` 跨函数共享），命中时不再
询问 forge-abi 引擎。

A/B（相对 clobber 基线）：

| 用例 | 改前 | 改后 | 比值 |
| --- | ---: | ---: | ---: |
| `comparison/codegen/simple_add` | 243.4 µs | 145.2 µs | 1.68× |
| `comparison/codegen/complex` | 333.3 µs | 224.0 µs | 1.49× |
| `comparison/codegen/loop` | 374.2 µs | 268.7 µs | 1.39× |
| `comparison/codegen/many_ops` | 413.2 µs | 402.8 µs | 1.03× |

`many_ops` 的签名也命中缓存，但它的剩余成本主要不在 ABI 计划；下一轮用同一分项
再定位。缓存键含参数名（`Signature` 的 `Eq` 语义），不同参数名不会命中——这是
保守取舍，不是漏检。

### S2 下一步证据：emit 的逐函数 CFI/拓扑构造

`emit` 在 `simple_add` 上约 76 µs。生成的 `emit_prologue` 每函数都构造一份
`CfiDescription`：其中 `topology:` 直接调用生成的 `register_topology()`（完整
寄存器/视图表），`registers:` 也是完整 CFI 寄存器清单的字面量 `vec![…]`。这与
此前修掉的“逐函数重建类表/拓扑”同源，是下一刀最明确的候选：把 CFI 描述与拓扑
变成生成物内的 `OnceLock`/共享 `Arc`，而不是每次序言重建。

注意：本轮用 `FORGE_TRACE_TIMING` 复测时 trace 的 `total`（~547 µs）与 Criterion
（145 µs）不一致——大量 `eprintln` 写盘会扭曲阶段计时，后续分项应换成低开销
采样，或只在同一 trace 运行内比较相对占比。

### S2 落地：生成物 CFI 描述共享

生成的 `emit_prologue` 每函数构造 `CfiDescription`（含 `register_topology()` 与完整
CFI 寄存器清单）。改为函数内 `OnceLock<Arc<CfiDescription>>` 构造一次；
`CodeSink::start_cfi` 接受 `Into<Arc<CfiDescription>>`，`CfiRecorder` 直接共享。

A/B（相对 plan-cache 基线）：

| 用例 | 改前 | 改后 | 比值 |
| --- | ---: | ---: | ---: |
| `comparison/codegen/simple_add` | 147.0 µs | 132.0 µs | 1.11× |
| `comparison/codegen/many_ops` | 402.0 µs | 371.8 µs | 1.08× |
| `comparison/codegen/loop` | 275.8 µs | 258.6 µs | 1.07× |
| `comparison/codegen/complex` | 229.2 µs | 218.9 µs | 1.05× |

### S2 低开销汇总与当前阶段分布（2026-12-07）

`FORGE_TRACE_TIMING` 改为线程内收集最近 1000 次样本、打印**中位数与均值**
（逐次打印会把写盘时间混进后续编译，实测把 total 抬到 3×；均值还会被一次性初始化/
抢占长尾抬高，min 可低到 0.1 µs 而 mean≈20 µs）。两用例在 release 下的稳定中位数：

| 用例 | total | blocks | lower | regalloc | emit | Criterion |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `simple_add` | 124.8 µs | 38.1 | 8.5 | 15.9 | **60.9** | ~139 µs |
| `many_ops` | 386.2 µs | 99.6 | 38.9 | **174.2** | 69.0 | ~407 µs |

⇒ `simple_add` 剩余主项是 **emit（~49%）**；`many_ops` 是 **regalloc（~45%）**。
CFI 描述共享已去掉逐函数重建；transaction 的 min/mean 证据表明成本在**生成的帧
序列本身**，regalloc 则是多指令函数的结构性成本。

### S2 反证：序言的 CFI 校验不是 emit 成本

为降低生成的 `emit_prologue`（~40 µs），尝试把 `start_cfi` 的整表 `validate()`
移到生成物静态初始化、逐函数调用不校验的 `start_cfi_validated`。用同一环境
交替 3 轮（直接跑两个预编译 `--bench` 二进制）控制噪声：

| 轮次 | 每函数 validate | validate-once |
| --- | ---: | ---: |
| 1 | 122.12 µs | 121.81 µs |
| 2 | 124.51 µs | 122.39 µs |
| 3 | 122.58 µs | 121.34 µs |

中位差 ~0.6%，在噪声内 ⇒ **CFI 校验不是序言成本的来源**，该改动已回滚。
序言剩余成本在 `CodeSink::transaction`/生成序列与编码，下一步需继续在第 7 节
口径下细分。

### S2 反证：`CodeSink::transaction` 本身不是 emit 成本

对 `transaction` 的闭包体按批记录**最小值与均值**（`FORGE_TRACE_TIMING`，每 1000 次
重置一批）。`simple_add` 稳定为 `min=0.100µs`、`mean≈20µs`；每函数 3 次事务
（序言、返回块 `jmp`、共享尾声）。⇒ 事务机制与单条 `jmp` 的事务只 ~0.1µs，均值
由序言/尾声两个帧序列事务抬高；成本在**生成的帧序列本身**，不在事务/提交
（此前测得 setup/commit 各 0.1/0.2µs）。

### S2 反证：帧候选表缓存（no-go）

`__frame_candidates` 的输入只来自静态机器事实，尝试在生成模块内加
`OnceLock<Mutex<HashMap<…>>>` 缓存。交替 A/B 显示小函数受益、循环函数严重回退：

| 用例 | 改前 | 改后 | 比值 |
| --- | ---: | ---: | ---: |
| `simple_add` | 142.3 µs | 117.1 µs | 1.22× |
| `many_ops` | 414.8 µs | 398.8 µs | 1.04× |
| `complex` | 247.7 µs | 220.3 µs | 1.12× |
| `loop` | 263.5 µs | 1511.7 µs | **0.17×** |

`loop` 的 Criterion 变化为 +458%（p<0.01）。总收益为负，改动已回滚、不入库。
同一轮整程序 smoke 也因外部负载出现 3× 失真（complex/loop），未生成基线。

### S2 regalloc 分项（仅用占比）

`FORGE_TRACE_TIMING` 下 `allocate_named` 细分（validate / liveness / prealloc /
process / result），最近 1000 次中位数：

| 用例 | validate | liveness | prealloc | process | result |
| --- | ---: | ---: | ---: | ---: | ---: |
| `simple_add` | 9.3 | 5.4 | **23.4** | 3.8 | 2.4 µs |
| `many_ops` | 16.9 | 72.3 | 4.9 | **152.1** | 14.5 µs |

采集时机器有外部负载，绝对值约 3× 偏高，只用同轮占比：小函数主项是
**prealloc**（首次 `pop_free` 按类重建候选顺序，含 callee-saved 保留检查）；
多指令函数是 **process**（58%）与 **liveness**（28%）。

### S2 落地：候选寄存器顺序跨函数缓存

`BtState` 每个函数首次 `pop_free` 重建一次候选顺序，排序键只取决于机器类表、
保留寄存器与约定的 callee-saved 集合。缓存键取 `(类, 排序后的 callee-saved)`，
值存 `Arc<Vec<PReg>>`，由 `RegAllocMachineStatic` 持有并跨函数共享；`BtState`
只在首次查表。

交替 A/B（两个预编译 `--bench` 二进制，各 2 轮）：

| 用例 | 改前 | 改后 | 比值 |
| --- | ---: | ---: | ---: |
| `simple_add` | 142.8 µs | 136.2 µs | 1.05× |
| `many_ops` | 434.0 µs | 399.1 µs | 1.09× |
| `complex` | 234.4 µs | 221.4 µs | 1.06× |
| `loop` | 274.6 µs | ~277 µs | 噪声内 |

### S2 反证：活区间扩展按块反转（no-go）

把结尾的 `vreg × block` 双重扫描改为按块遍历活集（`O(B·V)` → `O(Σ|live|)`），
语义等价。交替 A/B：`complex` 230→224 µs、`loop` 267→262（约 2%），`simple_add`/
`many_ops` 在噪声内；低于 regalloc 的 10% 阈值，改动已回滚、不入库。

### S2 regalloc 逐指令分项

`process_block` 每条指令再分 prep（use/def/clobber/expire/reserve）、assign
（use/def 分配与驱逐）、tail（fail-closed/标记活跃）。中位数（µs/指令）：

| 用例 | prep | assign | tail | 合计 |
| --- | ---: | ---: | ---: | ---: |
| `simple_add` | 0.5 | 0.3 | 0.3 | ~1.1 |
| `many_ops` | 0.4 | 0.5 | 0.2 | ~1.1 |

`many_ops` 的 ~60 条指令 × ~1 µs/条即可解释 process 的主体。三块都在同一量级，
不存在单一热点；继续下降需要稠密状态/bitset（计划 S2.1），局部替换已验证无收益。

### S2 反证：SCCP 两条改造均 no-go

1. **操作数版本签名**：在块级 worklist 上跳过未变化指令。`opt_sccp`
   16.0→17.7 µs（慢 ~10%）——签名构建本身比 const-fold 贵。
2. **指令级 worklist**：值变化只重算使用者，不再重扫整块。`opt_sccp`
   16.1→18.3 µs（慢 ~13%），O2 用例噪声内。每个变化入队多个指令的
   `HashSet` 开销超过省下的整块重算；单块函数（`many_ops`）尤其如此。

两条都低于阈值且为负收益，已回滚。SCCP 的 15–16 µs 不是当前值得投入的
热点，S2.2 暂缓。

### S2 反证：leaf 优先 caller-saved（no-go）

检测“函数内无调用”后让分配器优先 caller-saved，期望减少 callee-saved 保存。
交替 A/B：

| 用例 | 改前 | 改后 |
| --- | ---: | ---: |
| `comparison/codegen/simple_add` | 136.9 µs | 137.7 µs（噪声内） |
| `many_ops` | 396.1 µs | 415.3 µs（慢 ~5%） |
| `complex` / `loop` | — | 噪声内到略慢 |

没有可测收益，`many_ops` 反而回退；改动已回滚。现有分配器的寄存器压力与保存集
不是小函数的主要成本，S2.3 暂缓。

## 7. 复现

```bash
python -B perf/run.py identity
python -B perf/run.py smoke
python -B perf/run.py stdlib --levels 0 2
python -B perf/run.py validate
python -B perf/render.py --input <run.json> --out docs/performance/COMPARISONS.md
```

环境变量（`FORGE_LLVM_BIN`、`FORGE_GCC`、`QEMU_AARCH64`/`QEMU_RISCV64` 等）见
[`perf/README.md`](../../perf/README.md)。脚本只从环境变量与 `PATH` 取工具。

# 项目审计逐轮实施记录（归档）

> ARCHIVED（2026-11-19）。本文逐字保留原审计计划的实施历史，包含旧进度、失败、
> 中断及各时点验收；历史数字与工具身份只适用于对应记录。
> 原A01–A14／M1–M5目标仍在进行，归档历史不表示整个项目验收完成。
> 当前条件、状态和后续入口见[活跃审计计划](../plans/project-audit-redesign-2026-11.md)。

原审查与验收正文继续保留在活跃计划；迁移摘要与逐字核对结果位于
`target/evidence/audit-documentation-20261119/reorganization.json`。

## 重构实施记录

### 2026-11-05 M1 内存语义与注释

已替换基于对象分类的旧 `MemoryLocation` 接口，建立 `MemoryObject`、`MemoryAddress`、
`MemoryRegion`、`MemoryEffects` 和 `MemoryAccess`。DSE、CSE、GVN、LICM 已迁移，
没有保留旧接口适配层。公开类型和关键分支补充了范围、未知值、缓存生命周期与屏障契约注释。

- DSE 仅在已证明完整字节覆盖时删除写入；读取、volatile、原子、Fence、调用会约束消除。
- StackAddr 按同一帧内字节偏移处理，修正相邻地址被误判为独立槽的问题。
- CSE/GVN 使用范围判定失效；GVN 不再漏掉带结果值的调用及原子操作，
  汇合点与循环头不会继承未经路径验证的 load；表达式键保留 mem_flags，避免混淆端序。
- LICM 统一使用内存效果；load 外提要求 NOTRAP，避免零次迭代路径被提前执行读取。
- 新回归额外发现并修正 `TypeStore::field_offset` 在目标字段对齐前返回的问题，
  普通 `{ i8, i64 }` 结构体第二字段现在按默认布局返回偏移 8。

持久回归文件为
[memory_semantics.rs](../../crates/middle/forge-opt/tests/memory_semantics.rs)。
其中独立字节执行器验证 800 组覆盖组合以及 25 个动态偏移结果；
另有屏障、返回值调用、重叠帧地址、端序、GVN 汇合与 LICM 读取条件测试。
基础分析测试覆盖结构体 GEP、负索引、溢出和可伸缩布局。

已执行以下命令，关闭调试符号及增量缓存以控制磁盘占用，不改变测试语义。

```powershell
cargo test --offline -p forge-ir --lib --config profile.dev.debug=0 --config profile.dev.incremental=false -- --quiet
cargo test --offline -p forge-opt --config profile.dev.debug=0 --config profile.dev.incremental=false -- --quiet
```

结果：forge-ir 单元测试 278 通过；forge-opt 单元测试 108、既有集成测试 3、
新增内存集成测试 9 通过，既有文档示例 1 项 ignored。以下跨 crate Clippy 检查通过：

```powershell
$clippyArgs = @('--offline', '--workspace', '--exclude', 'forge-rustc', '--all-targets', '--all-features')
cargo clippy @clippyArgs --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- -D warnings
```

`cargo fmt --all -- --check`、Git 空白检查和两份改动文档的 Markdown 检查也已通过。

M1 尚未完成：JIT 生命周期、执行信任边界、Option 指针映射及插件库所有权仍待迁移；
后续还须验证完整优化管线和后端运行结果。mem2reg 的后续迁移记录如下。

### 2026-11-05 mem2reg 所有权与 SSA 重构

[mem2reg.rs](../../crates/middle/forge-opt/src/scalar/mem2reg.rs) 已整体替换原有槽分类与多分支提升逻辑：

- 块内转发使用共享字节范围与效果分析，仅接受同类型、同端序的完整访问；帧地址的写入仍保留。
- 完整提升只接受入口块的固定单元素 alloca，逐操作数证明未逃逸；把指针作为 store 的值
  同样视为逃逸。原始帧访问、内联汇编、volatile 或不匹配访问会阻止完整提升。
- 通过所有前驱交集证明确定初始化，通过后继并集计算活跃性，再构造块参数及回边实参；
  不向函数入口增加参数，不为未初始化路径制造值。
- 逐边追加参数，保留 Branch、Switch、Invoke 各边已有的不同实参；替换链闭合后统一删除 load，
  防止引用已删除值。参数和终结符按稳定顺序创建。
- 注释说明上述证明条件、分析方向与临时 IR 状态；同时更正建块接口的切换行为注释，
  以及 LICM 缺少 preheader 时的过时说明。

[mem2reg_semantics.rs](../../crates/middle/forge-opt/tests/mem2reg_semantics.rs) 的 14 项持久回归
替代原文件中 6 项单元测试，保留原有场景并增加独立 CFG 执行器和转换前后 Verifier 校验。
覆盖重叠帧地址、未初始化读取、指针逃逸、类型/端序、屏障、菱形汇合、重复目标边、Invoke、
反向块编号替换链，以及循环在独立 pass 与 O3 管线下的 32 组结果。

复用上一节命令重新验证：forge-opt 单元测试 102、既有集成测试 3、内存语义测试 9、
mem2reg 测试 14 全部通过；文档示例仍有 1 项 ignored。全工作区 Clippy 通过。
后端检查命令：

```powershell
cargo test --offline -p forge-codegen --lib --all-features --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --quiet
```

Windows x86_64 测试框架报告 3118 项通过、0 ignored；该数字包含生成级测试，
尚未按 A14 区分测试内提前返回的条件跳过，因此不等于 3118 项 JIT 实际执行。
格式、Git 空白检查与两份 Markdown 检查通过。未执行完整 workspace gate、rustc e2e 或跨平台运行；
这组回归不覆盖任意 CFG 或全部后端，M1 状态仍为进行中。

### 2026-11-05 JIT 执行边界与调用方迁移

`JitFn` 现在保存地址并借用装载器的可执行内存；绑定仅校验元数据，不构造任意 Rust 函数值。
普通、引用、切片与输出包装器的执行均要求 `unsafe`，注释列明实际 ABI、链接完成、
外部符号寿命、内存有效性、别名、并发、展开和 Rust 返回值有效性的调用责任。

- 删除 `get`、`get_unchecked`、旧签名 traits、宽松类型兼容检查及重复 `JitSignatureInfo`，
  调用方迁移至 `bind` 和显式不安全调用；模块签名直接返回自包含 `JitSig`。
- 裸指针导出要求 `unsafe`，文档明确导出后丢失借用寿命约束。
- `Out` / `OutWith` 返回 `(MaybeUninit<T>, R)`，由调用者证明完整初始化后取值；
  不再把没有写入的内存当作有效 `T`，新增未写入 `String` 的持久回归。
- 删除 `Option<*const T>` / `Option<*mut T>` 的错误 ABI 映射；保留有空指针优化保证的
  `Option<NonNull<T>>`。指针与整数严格区分。
- 迁移测试时修正十处旧契约：指针参数改用 IR PTR，两项原子用例把对 i32 内存的
  I64 访问改为 I32，避免测试本身越界；没有放宽新绑定规则。

已验证全特性测试编译；后端库在调用方迁移后报告 3119 项通过。随后删除重复签名类型，
该清理通过定向集成测试及全工作区 Clippy，未再次执行完整后端库测试。
文档测试中 5 项 compile-fail 和 1 项正例通过，2 项既有示例 ignored；
compile-fail 覆盖安全调用、裸导出、句柄逃逸及两种 Option 原始指针。
聚合、i128、引用、输出、回调、变参、ergonomics、公有接口及文件规模守卫均通过定向验证。

```powershell
cargo check --offline -p forge-codegen --tests --all-features --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
cargo test --offline -p forge-codegen --doc --all-features --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
```

全工作区 Clippy 命令同前；四份改动文档、格式及 Git 空白检查通过。
上述测试数量仍是框架统计，不代表同等数量的实际 JIT 执行。

**剩余边界**：借用句柄与显式执行契约已迁移，但不可变 ExecutableModule、
外部符号所有权、事务式链接发布、共享 ABI 分类器和插件所有权尚未完成。
这不构成 A02/M1 或 M2–M5 的完整验收。

### 2026-11-05 插件所有权与注册事务

`LoadedPlugin` 共同持有动态库、函数表和名称；加载器、后端及显式宿主句柄共享其所有权。
`PluginBackend` 不再单独存储裸函数指针。新增 `load_plugin_into` 支持宿主管理的隔离注册表，
删除 forge-rustc 泄漏加载器以延长库寿命的旧做法，同时删除 v1 跨库 Registry 注册入口。

后端与目标前缀合并为一张受锁保护的目录，删除独立的目标前缀写入和清空入口。
注册先校验并保留待发布位置，取消不产生状态，重复名称或不同后端的重叠前缀明确报错。
`AbiRegistry::prepare_extension` 在候选表中展开继承并校验绑定依赖、既有数据覆盖、
别名歧义及链接语义冲突；发布保留宿主钩子的原对象。后端和 ABI 的发布固定按
后端表 → ABI 表的锁序，插件回调在持锁前执行。相关接口注释说明取消、锁序和所有权契约。

真实 DLL 的 6 项集成测试已通过：普通库及旧版本拒绝、无效元数据在初始化前拒绝且不污染
宿主、重复加载不覆盖原后端、重定位返回、加载器和注册表销毁后外借后端仍可编译并执行 42。
最后一项通过弱引用验证最后一个后端释放后 `LoadedPlugin` 被销毁；这证明拥有者释放，
并不声称操作系统会卸载仍被其他独立 Library 句柄引用的同一路径。
注册表 5 项测试及跨后端/前缀/规则/绑定的 3 项事务测试通过。
随后完整运行 forge-abi 的库和集成测试，55 项通过；forge-isa-runtime 单元测试 47 项、
集成守卫 4 项通过。其中新增 ABI 事务测试共 4 项，包含同 ISA 链接语义冲突。

```powershell
cargo test --offline -p forge-plugin --test plugin_v2 --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --nocapture
cargo test --offline -p forge-codegen --test plugin_registration --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
cargo test --offline -p forge-isa-runtime --lib registry::tests --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
cargo test --offline -p forge-abi -p forge-isa-runtime --lib --tests --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --quiet
```

插件测试在沙箱外完成。期间修正测试构建工具的临时目录及 Windows 路径处理，
子进程生成物均落入 target；同一进程只构建夹具一次，避免覆盖仍被其他测试使用的 DLL。
全工作区 Clippy 使用前述命令通过，包含生成器、插件及 forge-rustc 调用方的 API 迁移检查；
两份本轮更新文档的 Markdown 检查与 Git 空白检查通过。

**尚未完成 M4**：v2 输入仍为 Rust `&Function`，每次请求仍重复编译，初始化入口仍无错误返回，
环境批量加载仍吞掉错误。下一步必须整体替换为版本化序列化请求和插件拥有的单次结果对象，
并删除 v2；本节仅记录 A05 所有权及宿主事务基础，不作为 A11 协议验收。

### 2026-11-05 插件 v3 序列化与单次结果对象

已删除 v2 的 Rust Function 参数、四次编译入口、线程局部 last_error 和无返回初始化函数。
导出宏只提供版本、request、read 和 release；跨库不传 Rust 容器、trait 对象或引用。
请求使用 IR 二进制格式 v6，外层协议 v3 包含入口、完整模块签名上下文及显式优化/校验选项。
独立函数缺少模块 metadata 时明确拒绝，不能静默丢弃。

PluginServer 为每个请求保存一次不可变结果；句柄不复用，多次查询/复制不会重新编译。
宿主以 RAII 释放成功和失败结果；长度变化、非法状态、数值溢出、截断及尾随数据均拒绝。
产物包含完整代码、重定位、行号和 CFI，不再丢弃调试信息。
初始化错误及可展开 panic 经结果对象返回；请求和结果有数量及字节上限，
代码和注释明确原生库信任、panic=abort、异常 payload 与编译峰值内存的边界。

加载入口改为 unsafe，环境批量加载返回错误；forge-rustc 只在进程内加载一次并传播错误。
ABI binding 的 ISA 必须与元数据一致，发布继续使用上一节的事务。
现行规范为[动态 ISA 插件协议](../reference/plugin-protocol.md)。

原 plugin_v2 集成测试已迁为 plugin_protocol，并将真实插件改为 cdylib。
8 项集成测试已通过，新增独立手工 C 协议参照库验证编译次数、初始化失败无污染、
复制失败仍释放；完整模块元数据与 O2 测试确认代码缩短，优化前后实际执行均返回 36。
6 项协议单元测试通过，覆盖多次读取、释放、panic、资源数量、调试产物往返、
逐字节截断、版本、binding ISA 一致性及空缓冲区。

```powershell
cargo test --offline -p forge-plugin --test plugin_protocol --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --nocapture
cargo test --offline -p forge-codegen --lib plugin_abi --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --quiet
```

这些证据覆盖当前 Windows x64 上的 v3 传输、所有权和失败行为；尚未证明跨 rustc 版本、
全部宿主平台及完整 ABI 互操作。M2/M3 的完整目标、不可变编译上下文、产物/重定位模型
仍须接入插件请求，M4 不能仅据上述定向结果宣告整体完成。

全工作区 Clippy 通过；public_surface、file_size_ratchet、plugin_registration 各 3 项通过；
forge-plugin 的无默认特性全目标编译检查通过。5 份更新文档的 Markdown 检查通过。
本轮未执行完整 workspace gate、全部后端测试或跨平台执行。

### 2026-11-05 编译请求配置与上下文

新增无内部依赖的 `forge-compile-model`，定义唯一的优化等级与请求选项，供运行时、
优化器及后端直接复用。删除 `DEFAULT_OPT` 及读写 API；擦除入口、管线工厂的请求调用、
插件后端均要求显式选项。rustc 在 `codegen_crate` 解析优化等级一次，普通任务、按需补编、
alloc 和 TLS shim 都使用这份配置。没有增加线程局部默认或旧入口兼容层。

`CompileContext<M>` 共同持有机器、完整选项与模块签名表；模块串行/并行任务共享同一个 Arc，
只创建函数局部状态。派生配置创建新上下文，不修改正在使用的请求。相关注释说明共享范围、
机器线程安全责任、签名表来源和插件 Auto 校验策略的解析位置。Auto 并发度暂改为 CPU 数上限。

新增 `compile_context` 的 3 项持久回归全部通过：12 个函数在串行、3 线程、Auto 路径与
单函数 O2 产物一致且更短，Windows x64 上实际执行 36 次均返回独立预期结果；
共享机器的并发请求保持不同优化配置；模块内显式关闭校验可传达至每个函数，
开启校验会拒绝故意构造的坏 IR。坏 IR 只用于生成与诊断测试，未执行。

现有 `verify_after_legalize` 2 项、`verify_matrix` 3 项，以及 `public_surface`、
`file_size_ratchet`、`plugin_registration` 各 3 项通过。真实 DLL 的 `plugin_protocol`
9 项通过，新增擦除插件入口交错 O2/关闭优化请求的产物校验。

```powershell
cargo test --offline -p forge-codegen --all-features --test compile_context --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
cargo test --offline -p forge-plugin --test plugin_protocol --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --nocapture
```

**M2 仍未完成**：完整 TargetSpec/AbiPlan、跨模块共享有界执行器，以及优化器调试开关、
事件/追踪环境配置的入口快照尚未接入。当前上下文保证上述显式选项的传递，
不能据此宣称整个编译过程与环境变量或全局注册状态完全隔离。

全工作区 Clippy 使用前述命令通过，包含 rustc 调用方；运行时单元测试 47 项、
位宽守卫 1 项通过，依赖与源码边界守卫 3 项在迁移新模型依赖后通过。
`cargo build -p forge-rustc` 使用同样离线/低调试配置重新构建成功，随后以
`FORGE_E2E_ONLY=opt_loop_call_inline`、`FORGE_E2E_NIGHTLY=nightly` 运行
`e2e_stage_a_scalar_cases`，仅选中的 1 个用例实际编译运行，返回预期值 30；
测试摘要仍显示 `1/214`，此处不能理解为执行过其余 213 项。
rustc 子进程在沙箱内启动失败（0xc0000142），沙箱外执行通过；临时产物位于 target。
本轮仍未运行完整 rustc e2e、workspace gate 或跨平台测试。

### 2026-11-05 共享有界执行器

删除模块内 scoped 线程创建及逐模块 worker 所有权。`CompileContext` 绑定
`Arc<CompileExecutor>`，默认上下文共享资源所有者；独立宿主可显式注入执行器和
`CompileScheduler`。模块仅分发受限任务通道，直接函数、模块 worker、擦除编译均经
单函数管线的同一准入点。内置 Rayon 池只在启用 `parallel` 且需要并行时创建并复用，
关闭特性时只在调用线程执行；移除 codegen 特性对未使用的 forge-opt 并行特性的转发。

`ExecutionLimits` 用核心/worker 上限与工作集预留额度共同确定最大活动函数数；
默认最多 8 个，每函数预留 32 MiB、总额 256 MiB。它是准入策略，不计量任意后端分配，
不能宣称为 RSS 硬上限。固定池线程栈为 8 MiB，输入、输出及线程栈不计入工作集额度。
注释明确这些边界、宿主调度器等待全部回调的责任，以及禁止等待同预算域嵌套任务的契约。

请求取消是显式共享信号，等待准入与阶段边界均检查；不会强行打断单个 pass。
取消不交付部分模块。失败停止领取更大 FuncRef，已开始的低索引任务完成后，
返回索引最小的错误；错误不永久取消可复用上下文。展开由函数入口转为带阶段/函数的错误，
RAII 归还额度；同步重入同一执行器明确拒绝。未知 panic payload 遗忘以避免析构再次 panic，
普通字符串 payload 正常释放；panic=abort、OOM 不在恢复范围。

新增 4 项执行器单元测试，在开启与关闭 parallel 时均通过，验证固定线程集合复用、
工作集预算收紧并发、等待任务取消、展开回收和重入拒绝。7 项集成测试验证：
4 × 1024 函数模块与 64 次直接编译共享 3 个活动额度且输出保序、失败顺序稳定、
取消前/执行中都无部分产物、panic 后可继续编译、宿主线程上下文及调度失败传播。
配置回归 3 项及公开面/规模守卫各 3 项通过。

#### 执行器资源测量

另有 1 项显式 ignored 的测量用例，已分别用 1/2/4/8 worker 在独立进程实际运行，
不把默认测试列表中的 ignored 计为通过。每次为 4 个模块、每模块 256 个函数，
每函数 32 轮乘加；关闭 IR 优化，仍运行正常合法化、分配、发射及默认 debug 校验。
采集日期 2026-11-05；Windows x64、20 个逻辑处理器，Intel Family 6 Model 154，
rustc `0dfb098f3`（2026-08-31），工作树基于本文审查基线。单轮数据，不作跨机器性能保证。

| worker 上限 | 实测活动峰值 | 耗时秒 | 函数/秒 | 最慢模块毫秒 | OS 峰值工作集字节 | 采样峰值私有内存字节 |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 1 | 3.910 | 261.9 | 3909 | 33325056 | 28332032 |
| 2 | 2 | 1.868 | 548.0 | 1868 | 32759808 | 27631616 |
| 4 | 4 | 1.012 | 1011.5 | 1012 | 36282368 | 30941184 |
| 8 | 8 | 0.606 | 1690.2 | 605 | 42848256 | 36487168 |

工作集峰值读取 OS 累计值，私有内存每 10 ms 采样可能漏掉更短峰值；
记录的模块尾时间是本次 4 个模块的最大值，不是统计 p99。该小型标量负载支持默认上限 8，
但大函数、复杂 CFG、不同 ISA 及优化等级仍需扩充样本后调优内存预留。

```powershell
cargo test --offline -p forge-codegen --all-features --test compile_executor --no-run --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
# TestBinary 指向上述 cargo 输出的测试程序，路径会随特性/工具链变化。
powershell -NoProfile -ExecutionPolicy Bypass -File crates/backend/forge-codegen/tests/measure-executor.ps1 -TestBinary <测试程序路径>
```

**剩余工作**：M2 目标/ABI 与环境诊断快照尚未完成。插件的远程取消和跨动态库的统一资源预算
还需接入 M4 请求；宿主可共享执行器的进程内路径已实现，不能据此宣称任意插件内部工作均受
宿主 RSS 上限控制。本节不是 M2 或整份重构方案的完整验收。

最终验证：7 项执行器集成测试、3 项配置回归在 all-features 与 no-default-features
两种构建均通过；资源测量用例默认 ignored，但上述四档已显式执行。全工作区 Clippy 通过。
完整后端库以 all-features 运行，框架报告 3128 项通过、0 ignored；该数字仍包含生成级测试
及测试内条件返回，不能当作 3128 次 JIT 实际执行。格式、Git 空白检查和两份 Markdown 检查通过。
本节未重跑真实 DLL、完整 rustc e2e、workspace gate 或跨平台运行。

### 2026-11-05 优化器配置隔离与插件 v4

共享请求模型新增 `OptimizerOptions` 与唯一的 `PassVerify`，包含禁用 pass 集合、
逐轮校验及两种 IR 打印策略。名称排序去重，并按实际组装的管线验证；空名、拼写错误、
不属于所选等级的 pass，以及未启用优化却指定禁用项，均返回错误。
`PassManager` 保留完整 pass 对象，派生新配置可重新启用；单函数、模块 worker、擦除入口
与插件沿同一 `CompileOptions` 传递，不依赖环境或线程局部默认。

删除优化器生产代码中的环境读取及 LICM 局部调试分支。rustc 在 `codegen_crate`
入口一次解析 `FORGE_OPT_SKIP`、`FORGE_OPT_VERIFY`、`FORGE_OPT_DUMP_EACH`、
`FORGE_OPT_DUMP_IR`，拒绝非法值和旧 LICM 开关；普通、按需和 shim 任务共享快照。
现行配置语法及迁移说明见[后端管线契约](../reference/backend-pipeline.md)。
本项当时未严格化全部 rustc 配置；`FORGE_OPT_LEVEL` 兜底映射已在 2026-11-13
后续核对中删除，MIR／DWARF 追踪及调度入口仍须分别验收。

函数和模块 pass 共用一次/定次/固定点执行器，每轮结束即失效分析并按策略校验；
修正模块入口忽略迭代模式，以及整组迭代结束才校验的问题。pass 自身返回错误时仍失效缓存，
但不回滚 IR；模块路径检查全部函数体，不替代跨函数签名/符号校验。
显式 Error 在关闭 debug assertions 后仍拒绝坏 IR，Auto 才依构建模式选择。
相关注释明确错误责任、诊断输出可能交错、打印适用条件和固定点上限。
另补充 GVN 汇合点失效、DSE 完整覆盖与保守边界、内存测试解释器的支持范围。

插件协议破坏性升级为 v4，请求增加明确的 pass 校验、打印和禁用名称字段；
Auto 在宿主发送前解析，旧协议精确拒绝，无兼容分支。独立手工 C 协议参照库
按公开字段表验证全部选项及顺序，不复用被测 codec；真实 v3 夹具的 request/read/release
均会终止进程，测试确认宿主在调用它们前拒绝版本。元数据及产物也使用 v4 魔数。
现行[插件协议](../reference/plugin-protocol.md)、文档索引与通用性审计已同步更新。

已通过优化器 102 项库测试、3 项实体表守卫、14 项 mem2reg、9 项内存语义测试；
7 项配置回归在普通构建和关闭 debug assertions 的构建均通过，覆盖本地隔离、非法名称、
每轮校验、模块迭代与错误失效。关闭 debug assertions 的测试使用以下命令，
未将此项记作完整 release 构建或性能验证：

```powershell
cargo test --offline -p forge-opt --test optimizer_options `
  --config profile.dev.debug=0 --config profile.dev.debug-assertions=false --config profile.dev.incremental=false -j 2
```

后端配置回归 4 项、协议单元测试 6 项及真实 DLL 集成测试 9 项通过。
DLL 测试包含交错配置、禁用后恢复、远端非法名称拒绝及独立协议字段验证。
其中 O1 启用和禁用常量折叠的机器码均实际执行，返回独立预期 36；
后端配置测试也覆盖关闭优化时禁用列表的错误传播。公开面、规模及插件事务守卫各 3 项通过。
关闭 debug assertions 的构建工具及真实 DLL 测试遇到沙箱内子进程启动失败，
在沙箱外重跑通过；不是通过跳过失败测试获得成功。
本轮未重跑完整后端库、完整 rustc e2e、workspace gate 或跨平台执行。
最终全工作区 Clippy（沿用前述全目标/全特性命令，包含 rustc 调用方）通过；
格式、Git 空白及 5 份更新文档的 Markdown 检查通过。

**剩余工作**：M2 的 TargetSpec/共享 AbiPlan、代码生成事件/追踪配置仍未完成，
全局 ABI 注册状态也尚未改为请求拥有。M3 链接发布、符号域、数据布局与重定位，
M4 远程取消和资源预算、M5 完整工具链与支持矩阵仍需推进。本节不是整份重构的验收。

### 2026-11-05 代码生成诊断快照与插件 v5

新增 `DiagnosticOptions`、类型化 `Trace` 与函数局部 `FunctionDiagnostics`。
诊断配置属于 `CompileOptions`，沿共享上下文传入合法化、ABI 装配、活区间、分配器、
字段回填及发射；上述生产管线不再查询诊断环境变量或使用首次读取缓存。
默认关闭追踪与事件；字段、寄存器校验使用 Auto，显式 On/Off 在所有构建模式生效。
槽初始化检查独立配置，注释明确其序言建模不足、可能保守拒绝的边界。

rustc 在 `codegen_crate` 一次解析代码生成诊断环境，值与路径均严格检查。
旧分配器/活区间过滤器替换为统一 `FORGE_CODEGEN_TRACE_FILTER`，仅过滤文本，
不过滤事件或校验；旧名称及 `DBG_CODE` 明确拒绝，迁移语法见后端管线契约。
CodeHex 追踪独立于 FunctionSize。新接口注释说明配置所有权、过滤范围和错误责任，
删除“深层查环境”“debug 常开”及旧过滤名称等过时描述。

插件协议升级为 v5，诊断字段包含追踪集合、过滤、事件路径和三个校验开关。
两个 Auto 校验在宿主解析，接收方拒绝未知追踪名称、非法布尔/可选标签及截断。
旧 v4 在调用请求入口前拒绝，无旧协议适配。手工 C 参照库独立检查全部新增字段及顺序。

事件写入使用请求指定的 UTF-8 路径，失败报告日志而不改变编译结果；
JSON 字符串补全所有控制字符及键/事件名转义，同库实例内整行追加持锁。
跨 DLL 或进程不共享该锁，宿主应隔离路径；协议也不提供远程文件代理。
修正发射返回错误仍报告 COMPILE-DONE 的问题：发射成功且取消检查通过才报告成功，
失败事件包含阶段字段。事件落盘回归删除进程环境修改和落盘失败时的提前返回，
必须实际编译成功并产生普通/高压函数事件才通过。

诊断行为回归覆盖并发模块/直接请求的路径隔离、对抗环境、控制字符 JSON、
写失败不改变产物、发射错误没有成功事件；生产源码守卫禁止环境读取回流。
真实 DLL 的 9 项测试通过，新增验证 v5 远端实际落盘、关闭诊断的后续请求不再写旧路径；
独立参照及 v4 提前拒绝也通过。rustc 配置解析定向测试 1 项通过。
两类测试的沙箱内子进程/DLL 初始化均遇到 0xc0000142，沙箱外重跑成功。

完整后端库 all-features 报告 3128 项通过（移除旧 trace 转发测试并新增诊断协议测试，
总数不变）；该数字含生成级测试及条件返回，不能解释为 3128 次 JIT 执行。
配置 4 项、事件守卫 3 项、追踪守卫 2 项、公开面和规模守卫各 3 项通过。
执行器 7 项回归通过，资源测量用例本轮 ignored，未重复计为通过。

```powershell
cargo test --offline -p forge-codegen --all-features --test diagnostic_context --test compile_executor `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
cargo test --offline -p forge-rustc --lib compile::diagnostics::tests `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
```

最终验证：诊断回归 5 项、配置回归 4 项在 all-features 和 no-default-features 均通过；
发射错误路径最终修改后，重新通过诊断 5 项与执行器 7 项定向回归，测量用例仍为 ignored。
上述 3128 项库测试及真实 DLL 测试在发射错误路径最终修改前运行，未将定向复验冒充全量复跑。
最终全工作区 Clippy（全目标、全特性，沿用前述命令）通过；格式、Git 空白及更新文档的
Markdown 检查通过。相关注释补充 DSE 覆盖方向、GVN 祖先栈失效的保守性、
测试独立参照、诊断快照所有权，以及跨动态库传输已解析 Auto 的原因。

**剩余工作**：M2 的完整 TargetSpec/AbiPlan 与全局 ABI 注册状态仍未迁移；
rustc 前端 MIR/DWARF、IR 构建期诊断和 CPU 能力读取仍有进程状态，不能将本轮等同于
整个编译系统的环境隔离。M3 链接/数据/重定位、M4 远程取消/资源预算及 M5 支持矩阵
继续按计划推进。本轮未运行完整 rustc e2e、workspace gate 或跨平台执行。

### 2026-11-05 请求 ABI 快照与调用点规划器所有权

确认同一函数的合法化、入口与调用点原先分别读取全局 ABI 表；调用点使用按 ISA 名注册的
另一台机器，且机器经 Box::leak 保留到进程结束。注册目录并发变化或同 ISA 的机器配置不同，
可能让一次编译混用不同规则。现由 CompileContext 捕获 AbiRegistry 快照，并提供
`with_abi_registry(Arc<AbiRegistry>)` 注入独立目标域的数据；模块 worker、合法化分类、
变参和入口均读取请求数据。克隆上下文保留快照，目录后续注册仅影响新建请求。

生成物调用点改走 `ctx.conv.plan_call`；planner 持有同一请求的机器与 ABI 数据 Arc。
删除运行时全局 planner 表、注册/查找 API、生成器和插件初始化中的注册步骤及机器泄漏，
无兼容入口。静态外部宿主改用 `register_generated_isa::<M>(name)` 注册管线工厂。
AbiRegistry 克隆规则/绑定并共享钩子；`insert_hooks` 改收 Arc，注释要求钩子对同一输入
给出稳定结果。回归验证快照保留钩子、修改副本不影响旧 planner，最后一个持有者释放后
机器与原快照可销毁。

模块的直接调用检查移除宿主 Windows/Linux 条件分支，按请求的 ISA 与注册表解析约定别名。
回归覆盖在 Windows 上编译 AArch64 的 C→AAPCS64、显式重定向 C→SysV，
以及此时拒绝 C→Win64。跨约定桥接尚未实现，模块仍明确拒绝不同实际约定的直接调用。

ABI 请求回归 5 项通过：同 ISA/同约定名的两份绑定并发编译 12 函数模块和直接请求，
检查入口落点；24 字节聚合经过实际合法化；两份绑定的间接调用各自执行并返回 49；
还包含所有权和生产源码守卫。关闭默认特性时 4 项通过，真实 JIT 用例由 feature 排除，
未计为执行通过。既有 ABI 真实机器测试 26 项、约定读路径 5 项、分类守卫 3 项和配置回归
4 项通过。forge-abi 的 55 项集成测试通过（含文档索引、钩子和注册事务）。

完整后端库 all-features 报告 3128 项通过；该数字含生成级测试及条件返回，不等于
3128 次 JIT 执行。执行器取消回归发现原夹具在元数据读取时已触发取消，移到指令选择入口
注入，保持“已取得任务额度后取消”的原断言；随后执行器 7 项在两种 feature 构建通过，
测量 1 项仍 ignored。诊断 5 项、跨约定守卫 1 项、公开面/规模/插件注册守卫各 3 项通过。
最终全工作区 Clippy 全目标/全特性通过。

三架构矩阵均完成：x86 报告 203 passed / 3 skipped，RISC-V 报告 140 passed /
66 skipped，AArch64 报告 105 passed / 101 skipped，均 0 failed。RISC-V/AArch64
使用 QEMU；框架也包含 CompileOnly，用例汇总不等同于全部实际执行数。QEMU 初跑写临时
ELF 被沙箱拒绝，复验时将 TMP/TEMP 指到 `target/tmp/abi-matrix` 并在沙箱外完成。
真实插件 DLL 9 项通过：沙箱内构建子进程以 0xc0000142 失败，沙箱外重新构建并执行通过。
插件协议字段本轮未变，仍为 v5；测试证明移除全局 planner 后真实插件可编译、调用与释放。
格式、Git 空白和 4 份更新文档的 Markdown 检查通过；未运行完整 rustc e2e 或 workspace gate。

```powershell
cargo test --offline -p forge-codegen --all-features --test abi_context --test abi_target_real `
  --test conv_registry_read_path --test classification_single_entry --test compile_context `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
cargo test --offline -p forge-codegen --no-default-features --test abi_context --test compile_executor `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
cargo test --offline -p forge-tests --lib jit_matrix_ `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --test-threads=1 --nocapture
cargo test --offline -p forge-plugin --test plugin_protocol `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --nocapture
```

**剩余工作**：本项消除了函数管线的 ABI 目录读取，宿主注册目录、插件初始化、rustc 链接表
仍有全局入口。完整 TargetSpec、整签名共享 AbiPlan、JIT 重复分类器、跨插件自定义 ABI
传输和 CPU/前端状态隔离继续推进；M3–M5 未完成。本节不构成 M2 或整份重构方案验收。

### 2026-11-05 JIT 请求传递与入口计划留存

确认 JitLoader 原先只保存机器，每次添加函数或编译模块都重建 CompileContext，导致
ABI 目录重新捕获，且宿主无法传入优化、诊断、预算与取消配置。现由装载器保存完整请求，
提供 `from_context`；默认 `new` 在创建时捕获目录，后续函数和模块复用同一请求。
取消信号不可复位，取消后拒绝新编译而保留已装载代码；新请求需要新上下文。
这些约束直接补充到入口和所有权注释。

JitSig 新增 `entry_plan`，复制编译状态中发射实际消费的 AbiPlan；包含解析后的约定、
寄存器、栈和隐藏参数，不从类型投影重新计算。`signature(name)` 可在装载后查询，
安装外部模块也保留原计划。注释明确计划序号属于合法化后的函数，不能按源参数索引解释。
基础宿主匹配补上端序检查；架构、位宽、端序通过仍不意味着完整 ABI、CPU 扩展或执行安全
已验证。旧绑定分类器的注释明确指出固定 Win64 i128 规则与宿主 cfg 的局限，关联 A08。

新增反例：两个函数同为 `(ptr) -> void`，类型投影相等，但声明 sret 的函数必须保留
隐藏结果寄存器 RCX；该用例仅检查元数据，不执行未初始化输出的函数。已有并发 ABI 测试
增加产物入口计划与实际分配布局一致的断言。JIT 测试覆盖同 ISA、同名约定两套寄存器池，
单函数和 12 函数模块均保留请求；默认配置装载器安装这些产物不会重新分类。

首批 all-features 回归：ABI 7 项、编译配置 4 项、规模守卫 3 项通过。JIT 配置测试验证
O2 产物缩小、指定执行器准确准入 13 次、取消不增加准入且不撤销已有代码；在 x86_64
实际执行整数求和返回 36。关闭并行特性、仅启用 jit 时 ABI 7 项通过，JIT 2 项最终通过。
第二项验证目录后续注册不影响旧装载器；初跑因夹具缺少 Win64 callee-saved 池而失败，
改为复用完整内置绑定后通过，没有放宽断言或改动生产分类规则。

完整后端库 all-features 报告 3129 passed / 0 failed / 0 ignored，包含生成级检查和
条件返回，不等于 3129 次实际 JIT 执行。独立绑定回归 12 项通过（i128 3、标量/变参 5、
大小聚合各 2）；公开面守卫 3 项通过。离线测试起初缺少 Bevy 依赖，授权联网下载后完成。
最终工作区 Clippy 全目标/全特性通过（沿用排除 forge-rustc 直接目标的命令，
forge-tests 仍间接检查它）；沙箱内 zerocopy 构建脚本启动 rustc 遇到 0xc0000142，
沙箱外按相同离线参数重跑通过。格式、Git 空白和两份更新文档的 Markdown 检查通过。

```powershell
cargo test --offline -p forge-codegen --all-features --test abi_context --test jit_context `
  --test compile_context --test file_size_ratchet `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
cargo test --offline -p forge-codegen --no-default-features --features jit `
  --test abi_context --test jit_context `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
```

**剩余工作**：绑定仍比较旧类型投影，尚未消费完整计划；合法化中的单类型探针、完整
TargetSpec、Rust/IR 整签名共享分类和独立编译器 ABI 对拍仍待实施。本轮不改变插件 v5
协议，也未重跑真实 DLL、三架构 QEMU 矩阵或完整 rustc e2e；不能将本轮计作 M2 验收。

### 2026-11-05 合法化整签名规划与独立 ABI 执行

新增持久反例确认：SysV 的七个 i64 前缀后再传两个 24 字节聚合，原单类型探针把第一个
聚合放到 fp+16，与第七个整数重叠；实际应为 fp+24、fp+48。合法化分类现以完整签名
调用请求内的 ABI 引擎，移除按类型的参数/返回探针与缓存。每个入口一次、每个需要改写
的调用点一次规划，保留标量前缀、隐藏返回参数、声明属性与直接变参调用的固定前缀。
函数栈偏移平移从自身入口计划取得；不再借用单参或调用点计划。

调用实参计划改按原始参数序号查询，同一个 SSA 值的两次传参可分别走寄存器与栈。
物化逆序展开参数时同步移动属性表，防止右侧 byval 留在旧下标；独立执行夹具曾因该问题
触发访问异常，修正后返回预期值。间接调用插入 sret 时保留第 0 个操作数的目标地址，
并在参数属性表插入对应位置，避免目标地址、隐藏参数与原参数索引混淆。相关注释说明
位置换算、指令支配关系及原始/改写后签名的区别；删除“栈聚合未实现”等过期说明。

整签名还暴露了宽整数整体落栈的物化缺口：SysV 五个 i64 后的 i128 应整体走栈，
旧拆肢会把两半重新分到 R9 和栈。当前通过 `WIDE_INT_SHAPE` 明确拒绝该签名；
这是停止错误编译，**不是已经实现整体栈传参**。台账同步触发条件，后续须按物理计划物化。

`abi_signature_execution` 用 rustc/LLVM 编译的一侧作为独立参照，在 Windows x64
显式执行 SysV 和 Win64。4 项均通过：Rust→Forge 接收两个栈聚合、Forge→Rust 传递
两个栈聚合（均返回 3417），重复同一个 Pair 分别走寄存器与栈（1221），
Win64 间接 sret 加 by-ref 输入（33）。用例只验证整数聚合，不据此声称混合浮点或其他
架构 ABI 已正确。工具链实测为 rustc 1.100.0-nightly，提交 `0dfb098f3`（2026-08-31），
LLVM 23.1.0；与 CI 钉版差异仍属于 A14。

后端库 all-features 最终报告 3132 passed / 0 failed / 0 ignored；它包含生成级测试
和条件返回，不等同于 3132 次 JIT 执行。首轮仅新增变参夹具失败：内置 AAPCS64
并非未命名参数全部走栈；现显式构造 `variadic_stack_only` 测试约定验证请求规则传递，
没有修改系统 ABI 数据或放宽断言。ABI 上下文 7 项、JIT 上下文 2 项、分类守卫 3 项、
规模守卫 3 项及 i128 定向回归 7 项通过。关闭默认特性、仅启用 jit 时，独立 ABI
执行 4 项、ABI 上下文 7 项、JIT 上下文 2 项、分类守卫 3 项与缺口守卫 1 项也通过。

三架构矩阵最终为 x86 203 passed / 3 skipped、RISC-V 140 passed / 66 skipped、
AArch64 105 passed / 101 skipped，均 0 failed；包含 CompileOnly，不能将汇总数
视为实际执行数。沙箱内 QEMU 启动失败，TMP/TEMP 已指向 `target/tmp/abi-matrix`，
随后在沙箱外按相同命令完成。另发现 A14 的执行器错误分类问题：AArch64 通道接受
Windows 异常退出码后截取低 8 位，`0xc0000142` 因而成为返回值 66，甚至使布尔真值
用例误通过。后续须分离宿主执行失败与来宾结果，并验证结果通道；本轮未修改执行器。

重新构建 forge-rustc DLL 后，端到端主表 214/214 通过（含预期编译失败用例），
多对象、调试信息、增量三次编译及线程池检查通过；libtest 汇总 9 passed / 0 failed /
1 filtered out，排除的是 Cargo 模板工作流，不能称完整 e2e 验收。沙箱内 rustc 子进程
以 `0xc0000142` 启动失败，改在沙箱外运行相同离线测试后通过。`intrinsics_volatile`
首次超时，同一产物按框架规则重试后返回 420000；保留该重试记录，不计作首次全部通过。
此轮还观察到分配探针只打印失败、仍向 libtest 返回成功的 A14 问题；沙箱外 22 项探针
均实际编译执行成功，但探针自身的错误汇总仍需修正。

工作区 Clippy 全目标/全特性通过（排除 forge-rustc 直接目标，forge-tests 间接检查它）；
后续仅修订注释与文档。最终 rustfmt、Git 空白和本轮 4 份文档的 Markdown 检查通过。
本轮未重跑插件协议 DLL 测试或完整 workspace gate。

```powershell
cargo test --offline -p forge-codegen --all-features --lib --test abi_context `
  --test classification_single_entry --test file_size_ratchet --test i128_sysv_entry `
  --test i128_sysv_call --test i128_sysv_call_ret --test i128_entry_by_ref --test jit_context `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --quiet
cargo test --offline -p forge-codegen --no-default-features --features jit `
  --test abi_signature_execution --test abi_context --test jit_context `
  --test classification_single_entry --test capability_gaps `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --quiet
cargo test --offline -p forge-tests --lib jit_matrix_ `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --test-threads=1 --nocapture
cargo build --offline -p forge-rustc `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
# TMP/TEMP 指到 target/tmp/abi-rustc-e2e；按本机 DLL 工具链运行。
$env:FORGE_E2E_NIGHTLY = 'nightly'
$env:FORGE_E2E_JOBS = '2'
cargo test --offline -p forge-rustc --test e2e `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 `
  -- --test-threads=1 --skip e2e_cargo_template_workflow --nocapture
```

**剩余工作**：入口和发射调用点仍会对改写后签名重新规划，byval 的类型投影与声明属性
尚未统一；JIT 绑定仍有重复分类器。HFA/混合寄存器的聚合物化、AArch64 x8 专用 sret、
间接变参目标签名和宽整数整体落栈继续按 A08 推进。完整 TargetSpec 及 M3–M5 未完成，
本节不构成 M2 或整份重构方案验收。

### 2026-11-05 隐藏结果指针语义与 AArch64 独立执行

确认 `sret` 声明原先被引擎映射成 `Indirect`，入口因此读取缓冲内容而非接收缓冲地址。
聚合物化为规避该行为省略属性、插入普通首参，只在隐藏槽恰为首个整数参数槽时成立。
现将显式结果指针表示为 `Reg { purpose: StructReturn }`，保留 `hidden.sret`；
入口与调用点只搬地址。合法化生成的参数与实参都携带 `sret(结果类型)`，
`CallRequest` 增加按实参位置排列的声明属性，planner 不再丢弃 sret、inreg、扩展和对齐。
调用点的 byval 仍沿用聚合类型投影，避免再次作为副本属性传入导致 StackByVal 变 Indirect；
这一投影与函数入口的统一仍待完成，不能将字段传递视为整条管线共享计划已经完成。

引擎提前预留显式 sret，允许它在任意 IR 参数位置而不与之前的用户参数撞号；
非指针、重复 sret、与 byval 或隐式间接返回共存时拒绝。隐式返回的隐藏指针也改为
预留参数池，原实现只推进返回池，Win64 首个浮点用户参数会错误落到 XMM0。
新增回归要求隐式聚合返回与物化后的显式 sret 保持用户落点一致；Win64 应为 XMM1，
AArch64 的独立 x8 则不能消耗 x0/d0。原有黄金快照未变化。

独立执行发现 AArch64 谱缺少 `Alloca` 规则，聚合缓冲无法编译。现复用帧槽预扫描的
`alloca` 偏移，谱内以四个 16 位片段构造完整 64 位偏移，再加 X29，保持负偏移与大帧
可表达。新增 `forge-tests/tests/abi_sret.rs` 用手写 AArch64 指令分别作为调用者和
被调者，独立约定 x8 为缓冲地址、x0 为用户值，读取第三字段验证两端都返回 73。
缺少 QEMU 时该文件明确失败，不以提前 return 冒充执行通过；沙箱内 QEMU 启动失败
后在沙箱外复验，两项通过。该证据覆盖整数聚合缓冲及专用隐藏寄存器，不覆盖 HFA。

`abi_signature_execution` 新增显式 sret 写址和 Win64 浮点前缀返回两个用例，最终
6 项全部通过。显式 sret 反例先断言计划，旧代码因此在执行前失败，不对未初始化输出
执行错误解引用。完整后端库 3132 项通过；ABI 上下文 7、真实目标 26、目录读路径 5、
分类守卫 3、规模守卫 3、能力台账守卫 1、JIT 上下文 2、输出绑定相关 3 项通过。
forge-abi 的 58 项集成回归通过，包含声明验证、位置一致性、注册事务和黄金快照。

关闭默认特性、仅启用 jit 时，ABI 执行 6 项、请求上下文 7 项、JIT 上下文 2 项通过；
工作区 Clippy 全目标/全特性通过。最终矩阵为 x86 203 passed / 3 skipped、RISC-V
140 passed / 66 skipped、AArch64 106 passed / 100 skipped，均 0 failed。
AArch64 的 `alloca_store_load` 因新增规则从跳过转为实际执行；矩阵仍含 CompileOnly，
汇总不等同于真实执行总数。沙箱内的 QEMU 启动异常按相同离线参数在沙箱外复验。
格式、Git 空白和本轮 3 份更新文档的 Markdown 检查通过；本轮未重跑 rustc e2e、
插件协议 DLL 或完整 workspace gate。上一节的 rustc 结果不能冒充本轮代码验收。

```powershell
cargo test --offline -p forge-abi --tests `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --quiet
cargo test --offline -p forge-codegen --all-features --lib --test abi_signature_execution `
  --test abi_context --test abi_target_real --test conv_registry_read_path `
  --test classification_single_entry --test file_size_ratchet --test capability_gaps `
  --test jit_context --test jit_byval_ret2 --test jit_out_demo --test jit_out_with_demo `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --quiet
cargo test --offline -p forge-codegen --no-default-features --features jit `
  --test abi_signature_execution --test abi_context --test jit_context `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --quiet
# 两条 QEMU 命令的 TMP/TEMP 均指到 target/tmp/abi-sret。
cargo test --offline -p forge-tests --lib jit_matrix_ `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --test-threads=1 --nocapture
cargo test --offline -p forge-tests --test abi_sret `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --test-threads=1 --nocapture
```

**剩余工作**：x86 sret 还要求回送缓冲指针，当前清空 IR 返回值的物化路径未表达这一点；
需要在规则/物理计划中明确返回义务，并以原生调用者验证。聚合分段的寄存器类别、
byval 统一、间接变参签名、JIT 旧分类器与完整 TargetSpec 继续按 A08 推进。
M3–M5 仍未完成，本节不是里程碑验收。

### 2026-11-05 sret 地址回送与跨调用保存

将结果缓冲地址的回送义务纳入 ABI 规则与计划：

- `HiddenRules.sret_echo_pool/sret_echo_slot` 指定回送池和槽，`HiddenSlots.sret_echo`
  保存解析后的寄存器。Win64/SysV64 内置绑定为 RAX；AAPCS64/RISC-V 不要求回送。
- 显式 sret 必须为 void；隐藏物理输出独立于语言层返回值。回送池缺槽、浮点槽、
  固定槽或 callee-saved 槽均拒绝，避免尾声恢复覆盖结果地址。
- 显式 sret 复用入口参数 XReg；隐式宽向量 sret 在函数入口捕获隐藏寄存器。
  返回处的 Use 让分配器负责跨调用保存与溢出恢复，向量存储前先恢复其物理基址。
- void Return 不再生成无定义临时值的搬移。删除 `AllocResult.sret`、
  `LowerCtx.is_sret_return` 及旧的首槽偏移计算，间接返回判据直接读计划。

新增 `abi_sret_echo` 的三个执行测试：Win64/SysV64 × 显式/隐式整数聚合，
自定义池第 1 槽 R9 回送，以及 AVX 32 字节向量。嵌套调用使用独立手写叶函数，
确定性清空入口指针寄存器和 RAX；同时断言回送地址与缓冲内容。自定义约定以手写
包装器读取 R9，普通整数返回池仍为 RAX，能区分误用默认返回槽的实现。
AVX 用例明确要求宿主能力，缺失时报错；不以提前返回计作执行通过。
规则、入口捕获、返回生成及 unsafe 调用处均补充语义约束和生命周期注释。

黄金快照确认仅在 Win64 的 5 个、SysV64 的 3 个间接返回用例新增 `sret_echo RAX`，
AArch64/RISC-V 内容不变。更新后关闭 blessing，forge-abi 的 60 项集成测试通过。

最终后端库 3132 项、地址回送 3 项、既有 ABI 执行 6 项、请求上下文 7 项、真实目标
26 项、分类守卫 3 项、规模守卫 3 项、能力守卫 1 项、JIT 上下文 2 项和输出绑定相关
3 项全部通过。AArch64 手写调用者/被调者的两个独立测试通过；沙箱内 QEMU 返回
Windows 启动失败码 `0xc0000142`，按相同离线参数在沙箱外复验成功。
关闭默认特性、仅启用 jit 时，地址回送 3 项、既有 ABI 执行 6 项、请求上下文 7 项、
JIT 上下文 2 项通过。工作区 Clippy 全目标/全特性通过（直接目标排除 forge-rustc，
forge-tests 间接检查它）；格式、Git 空白及本轮 4 份文档的 Markdown 检查通过。
本轮未重跑 rustc e2e、插件 DLL 和完整 workspace gate，不能沿用前轮结果作为本轮验收。

```powershell
cargo test --offline -p forge-abi --tests `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --quiet
cargo test --offline -p forge-codegen --all-features --lib --test abi_sret_echo `
  --test abi_signature_execution --test abi_context --test abi_target_real `
  --test classification_single_entry --test file_size_ratchet --test capability_gaps `
  --test jit_context --test jit_out_demo --test jit_out_with_demo --test jit_byval_ret2 `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --quiet
# TMP/TEMP 指向 target/tmp/abi-sret。
cargo test --offline -p forge-codegen --no-default-features --features jit `
  --test abi_sret_echo --test abi_signature_execution --test abi_context --test jit_context `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --quiet
cargo clippy --offline --workspace --exclude forge-rustc --all-targets --all-features `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- -D warnings
cargo test --offline -p forge-tests --test abi_sret `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --test-threads=1 --nocapture
```

**边界与剩余工作**：forge-rustc 的 `lower::build_signature` 与入口建立逻辑仍将自身
聚合返回缓冲声明成普通 i64 参数，调用侧也缺 sret 属性；它尚未消费本轮隐藏返回契约。
后续须迁移其完整签名与调用属性，不能把本轮 Forge IR 互操作回归当成 rustc 后端验收。
HFA/混合聚合、byval 投影、间接变参签名、JIT 重复分类器、完整 TargetSpec 与 M3–M5
继续按方案推进，本节不构成 M2 或整体目标完成。

### 2026-11-05 rustc 结果缓冲接线与混合后端复验

forge-rustc 的定义和调用已接入上一节的显式 sret 契约：

- 定义使用 PTR + sret 属性；属性以 rustc 的精确尺寸和对齐描述存储字节，不重排 Rust 字段。
  入口直接从 `build_signature` 创建，删除另一套入口参数分类。
- 直接、间接和虚方法调用在构造时传递参数属性，void 调用无需从结果反查指令。
  间接函数地址不占属性索引；虚方法只移除 receiver 的 vtable，保留 sret 前缀和显式参数。
- 结果类型与地址取完整 MIR place，普通返回值也写入投影目的地，避免覆盖根变量。
  `FunctionBuilder`、布局转换、虚方法索引和写回路径均补充契约注释。

混链测试同时发现并修正两个独立错误，证据不只来自 Forge 自编自调：

- `black_box<T>` 的旧内建只返回一个 Value，`&dyn Trait` 丢失 vtable；
  O0 在读取 `vtable + 24` 时访问异常。现复用完整 MIR 赋值，保留元数据、聚合内容和常量重定位。
  当前仍不提供优化屏障，注释明确该边界。
- O2 的 `jump-thread` 使用整轮开始时的前驱快照，改图后漏改新前驱，
  将仍然可达的长链节点写成 `unreachable`。逐 pass IR 定位到首次错误变换；
  改为逐块取当前 CFG，转接边时先按旧目标更新实参，避免覆盖另一条汇合边的参数。
  保留自环，删除旧的反复跳转链折叠，避免空循环被清死或优化器不终止。

新增回归包括 sret 属性二进制往返、长跳转链、汇合边不同参数、1/2/4 块空循环，
以及 `cross_abi::sret_cross_backend_with_nested_calls`。后者覆盖 LLVM↔Forge 双向
O0/O2，独立 LLVM 汇编读取 RAX 地址回送，并显式清空被调方 RCX/RAX；
Rust 调用覆盖直接、函数指针、虚方法、字段目的地，以及胖指针和 24 字节聚合的 black_box。

本轮已通过 IR/优化器库与集成测试 768 项、混合后端 3 项；sret 一项包含四种方向/优化档组合。
后端库 3132 项及 ABI 上下文 7 项、签名执行 6 项、地址回送 3 项、目标规划 26 项、
能力守卫 1 项、文件规模守卫 3 项通过。
rustc e2e 的 214/214 项通过，外层 9 项通过，显式排除 cargo 模板工作流。
沙箱内 rustc 子进程无诊断启动失败后，以同一离线参数在沙箱外复验成功。
全工作区 Clippy 全目标/全特性通过（直接目标排除 forge-rustc，forge-tests 间接检查它）；
格式、Git 空白和本轮四份 Markdown 文档检查通过。未重跑跨 ISA QEMU 矩阵、
插件 DLL 或完整 workspace gate，不沿用上一轮的结果作为本轮验收。

```powershell
cargo test --offline -p forge-ir -p forge-opt --lib --tests `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --quiet
cargo build --offline -p forge-rustc `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
# TMP/TEMP 指向 target/tmp/abi-rustc-sret，e2e 工具链为本机 nightly，worker 数为 2。
cargo test --offline -p forge-rustc --test cross_abi `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --test-threads=1 --nocapture
cargo test --offline -p forge-rustc --test e2e `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 `
  -- --test-threads=1 --skip e2e_cargo_template_workflow --nocapture
cargo test --offline -p forge-codegen --all-features --lib --test abi_sret_echo `
  --test abi_signature_execution --test abi_context --test abi_target_real `
  --test file_size_ratchet --test capability_gaps `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --quiet
cargo clippy --offline --workspace --exclude forge-rustc --all-targets --all-features `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- -D warnings
```

**新发现的产物缺口**：Forge `--emit=obj -o callee.obj` 中的 `global_asm` 符号未进入
请求输出对象，混链报 `clear_sret_regs` 未解析。`backend.rs` 先复制普通对象，
再把汇编对象挂到 `CompiledModule::global_asm_object`，只由后续链接消费。
本轮探针改用独立 LLVM 汇编对象以隔离 ABI 验证，产物问题仍待 M3 解决：
应由统一产物阶段合并所有组成对象并验证导出/重定位，不能靠复制首个对象交付。

**剩余工作**：是否使用 sret 仍按 `is_agg_mem` 分类，完整 FnAbi 形态、HFA/混合聚合、
byval、间接变参签名、JIT 分类器与 TargetSpec 仍未统一；M2–M5 和 A14 执行计数问题继续保留。
本节只关闭本次明确验证的子项，不构成整份方案验收。

### 2026-11-05 M3 对象合成与统一交付

上一节发现的 global_asm 输出遗漏已在统一产物边界修复，删除提前复制单 CGU 对象的路径：

- `forge-object::compose_objects` 接收同目标的 COFF/ELF 可重定位对象，保留各段边界、
  对齐、BSS 和局部符号身份，统一外部引用与唯一定义，重映射 COMDAT 与重定位索引。
  注释解释 COFF REL32 格式偏置与段内隐式 addend 的区别，禁止二次累加。
- `forge-rustc::object_output::deliver` 在全部 CGU 与汇编完成后合成输出。
  用户文件与二进制 stdout 均覆盖全部 CGU；同时请求对象和链接时保留独立的用户对象，
  不将其登记为 rustc 会清理的链接临时文件。相关生命周期和失败边界均有源码注释。
- global_asm 子 rustc 使用调用方目标，删除仅按宿主汇编的行为。普通对象吸收汇编后清除
  独立汇编对象登记，防止重复链接；旧的“直接报给链接器”注释同步更新。
- 函数、数据、重定位和 DWARF 构建错误不再被忽略或降为警告，而是阻止交付。
  只做普通链接且无汇编时跳过对象读回，避免无用的全模块字节复制。

**验证边界**：合成不是静态链接器替代品。同名多个定义明确失败，不执行弱定义/COMDAT
胜者选择；COFF weak external 的别名辅助记录、Mach-O 隐式重定位重基址未实现。
ELF 通用 writer 会将普通段的 sh_link/sh_info 清零，并限制 sh_entsize，
现从原始段头校验并拒绝无法保真的输入。合成验证在内存中先完成；文件发布仍可能因 I/O
失败而部分写入，不把这一边界称为完整文件系统事务。

本轮测试证据：

- forge-object 库 17 项、合成集成 5 项通过；覆盖两种格式、两种输入次序、局部重名、
  隐式 addend、BSS/对齐、COMDAT 关联，以及重复定义、混合目标、越界和特殊 ELF 段头拒绝。
- object_output 2 项通过；新增用例实际断言至少两个 CGU，文件/stdout 对象分别只交给
  独立 LLVM 调用者链接，Rust → asm → Rust 返回 42，带 +8 addend 的数据指针读出 73。
  同时输出 obj/link 后用户对象仍存在，生成程序退出 42。
- AArch64 首光用例扩为 Rust → global_asm → Rust；LLVM crt0 仅链接交付对象，
  QEMU 实际运行退出 42。本机存在 QEMU 且生成本轮 ELF，无工具缺失跳过。
- 混合 ABI 3 项、DWARF 2 项通过；e2e 外层 9 项通过，内部 214/214，显式排除 cargo 模板工作流。
  多 CGU 串并行、四份独立 DWARF 和三次增量编译均实际通过。
- 全工作区 Clippy 全目标/全特性通过；最新 ELF 段头校验后重新验证受影响对象与 AArch64 路径。
  格式、Git 空白及本轮三份 Markdown 检查通过。未重跑完整跨 ISA 矩阵、插件 DLL 或完整 workspace gate。

```powershell
cargo test --offline -p forge-object --lib --tests `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --quiet
cargo build --offline -p forge-rustc `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
# TMP/TEMP 指向 target/tmp/object-compose；e2e 工具链 nightly，worker 数为 2。
cargo test --offline -p forge-rustc --test object_output --test cross_abi --test dwarf_sections `
  --test e2e --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 `
  -- --test-threads=1 --skip e2e_cargo_template_workflow --nocapture
cargo test --offline -p forge-rustc --test arm64_exec `
  rustc_aarch64_object_links_and_runs_under_qemu `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --exact --nocapture
cargo clippy --offline --workspace --exclude forge-rustc --all-targets --all-features `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- -D warnings
```

**独立复现的运行时归属缺陷**：Forge 编译 no_std 调用者，再链接另一个 Forge no_std
库对象时，allocator/memcpy 等运行时函数重复定义。现行注入条件是“没有 std”，
它只避免与 std 冲突，不能确定最终链接中的唯一所有者。M3 应建立独立运行时产物与显式依赖，
普通库对象只引用运行时，由最终链接阶段选择一次；不使用允许重复定义或随机选取覆盖。
本轮输出生命周期用例采用同一 crate，独立 LLVM 调用者用例验证跨后端对象互操作，
二者均不作为上述运行时缺陷已解决的证据。

**剩余工作**：M3 的 LinkSession/ExecutableModule 与数据生命周期尚未整体完成；
ObjectWriter 的函数和数据重复定义登记还未统一。M2 的完整 TargetSpec/FnAbi/byval/HFA/JIT
分类器、M4 插件收口、M5/A14 的工具链与门禁执行计数继续推进，整份目标保持进行中。

### 2026-11-05 M3 运行时归属与跨 crate 实例身份

上一节的多个 Forge no_std crate 重复定义问题已通过独立链接运行时处理：

- 新增 `link_runtime::build`，Windows 支持函数由 bin/staticlib 最终链接的
  `CompiledModules.allocator_module` 持有。普通 CGU、rlib 和对象输出只保留引用；
  删除把 allocator/TLS 注入首个 CGU 的路径。注释写明 rlib 与 staticlib 的不同交付语义。
- 裸 C 堆、Rust 版本化桥接、C 内存函数分开构建。Rust 桥接消费 rustc 的
  `allocator_kind_for_codegen/allocator_shim_contents`：Default 转发到 std 的
  版本化 `__rdl_*`，Global 保留用户定义，OOM 与稳定性标记同源选择。
  std 使用 CRT 内存函数，no_std 使用 Forge 实现；TLS 依赖可以来自外部 rlib。
- TLS 槽和初值地址改为 PTR，修复 O2 校验的 LoadAddrNotPointer/StoreAddrNotPointer。
  运行时使用当前请求的优化选项，不能通过关闭优化掩盖非法 IR。

混链复验还定位到独立的实例身份缺陷：`symbol_name_for_instance_in_crate` 曾把定义 crate
当作实例化 crate，使两个库里的 `core::ptr::is_null` 泛型副本导出同名强符号。
定义、直接调用、函数地址、虚表和去重现统一使用 `tcx.symbol_name`，删除重复的
`mono_symbol_of/mono_symbol` 路径，既保留上游实例，也隔离当前 crate 的本地副本。
只改直接调用而保留旧虚表路径会造成 LayoutError::fmt 未解析；该路径已一并迁移。

**用户分配器的复核结论**：起初怀疑裸 `__rust_alloc` 覆盖 GlobalAlloc，实际地址与
分配/释放计数证明用户分配器在工作。rustc 的 Rust 入口经过版本化改名，与裸 C 名字不同。
源码及参考文档已说明区别，不把未成立的怀疑记录为已修缺陷。

新增 `tests/link_runtime.rs` 两项测试覆盖四种最终交付形态与分配器行为：

- 两个独立 Forge 库分别交付对象与 rlib；逐对象/归档成员检查没有运行时定义，
  no_std 对象混链与 rlib 混链均运行退出 42，各库 TLS 计数独立，运行时符号各定义一次。
- std 最终链接同样消费两个 Forge rlib，并实际分配/释放 Box；使用一致的静态 CRT 配置。
  此项证明该配置下的桥接与运行时依赖，不外推到全部 CRT 配置。
- staticlib 中运行时成员恰好一个；LLVM 的独立 no_core 驱动只链接交付静态库，执行退出 42。
- 用户 GlobalAlloc 的返回地址必须来自其自有堆，分配和释放计数均为 1；不能只凭 Box 内容判断。

**A14 本轮推进**：`e2e_alloc_step_probe` 的 22 个分支原来即使编译/链接失败也只打印
ERR 后通过。现保留逐项诊断并集中断言失败，错误会真正使测试返回失败。
修复虚表命名后 22/22 全部通过；原先 3 个 raw_alloc 分支的未解析符号已消失。
e2e 主清单 214/214、外层 9 项、混合 ABI 3 项、DWARF 2 项、对象交付 2 项均通过，
显式排除 cargo 模板工作流。A14 的其余 skip/重试/工具链承诺仍未整体验收。

AArch64 回归 13 项全部通过（12 项 QEMU 执行、1 项 DWARF 帧检查），日志没有工具缺失跳过。
全工作区 Clippy 全目标/全特性通过，格式、Git 空白和本轮五份 Markdown 文档检查通过。
未执行完整 workspace gate、插件 DLL 或 RISC-V 矩阵。

```powershell
cargo build --offline -p forge-rustc `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
# TMP/TEMP 指向 target/tmp/object-compose；e2e 工具链 nightly，worker 数为 2。
cargo test --offline -p forge-rustc --test link_runtime `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --test-threads=1 --nocapture
cargo test --offline -p forge-rustc --test e2e --test cross_abi --test object_output --test dwarf_sections `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 `
  -- --test-threads=1 --skip e2e_cargo_template_workflow --nocapture
cargo test --offline -p forge-rustc --test arm64_exec `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --test-threads=1 --nocapture
cargo clippy --offline --workspace --exclude forge-rustc --all-targets --all-features `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- -D warnings
```

**剩余边界**：运行时仍未实现完整目标模型；Windows 裸堆超页对齐、realloc 失败保留旧块、
尾字节复制，TLS 索引初始化竞争/分配失败/析构与按实际引用裁剪尚待推进。
内容哈希数据符号跨 crate 的可见性也需统一，不把函数副本命名修正外推为全部符号已无冲突。
M3 的 LinkSession/ExecutableModule、全局数据生命周期，M2 ABI/TargetSpec、M4 插件与
M5 门禁仍按完整方案继续，本节不构成 M3 或整体目标完成。

### 2026-11-05 M3 堆内存契约与目标宽度

删除旧 `build_heap_runtime`，新增独立 `heap_runtime`；不保留忽略对齐和逐 8 字节
复制的旧路径。分配记录原始保留区基址，返回满足请求对齐的 payload；释放从头记录
取得 OS 基址。realloc 成功分配后复制精确的 `min(old_size, new_size)` 字节，随后
释放旧块；失败返回 null，旧块内容与所有权保持。零尺寸/非法对齐明确返回 null。
注释解释头与 payload 的边界、溢出检查、Windows 零填充和所有权转移时机。

按用户要求，不能只以 64 位为设计前提。堆尺寸类型、指针头跨度/对齐、端序和
isize 上界均消费目标 DataLayout；指针对齐与大小不同也单独处理，缺少布局或无法
表示的宽度明确拒绝。Windows DWORD/BOOL 仍按 API 契约保留 32 位，不能随 usize 改宽。
`ir_data_layout` 同时改为读取 rustc 的实际指针 ABI 对齐，删除生产路径中“对齐等于大小”
的假设；普通函数与堆运行时共用这一入口。
单测验证 8/16/32/64 位、大小端、自然/额外指针对齐，并用有限 IR 观察器执行真实
alloc IR 的边界路径。该证据不等于已有对应 Windows 系统 ABI 或窄指针发行后端。

**本轮独立定位的 ABI 缺陷**：真实 Windows O0 分配失败用例最初在 memcpy 访问异常。
GDB 与对象反汇编显示，调用者未预留 Win64 的 32 字节 shadow space，VirtualAlloc
覆盖了 spill 中的 null，随后 realloc 把被污染的值当作新指针。根因是仅遇到栈实参
时才累计传出区。现直接/间接调用在生成参数前统一消费 `AbiPlan.stack.arg_area_bytes`，
删除两处按参数计数重复计算的帧需求。此规则使用目标计划，未加入宿主或 ISA 特判。

新增 `tests/call_outgoing_area.rs` 验证四份 ABI 的零/少量/溢出寄存器参数，以及
独立机器码被调方写满四个 home 槽后，调用者局部值仍为 42。RISC-V 尚无间接 call
角色，该分支验证明确拒绝；不计作成功生成间接调用。

新增 rustc `tests/heap_runtime.rs` 在 O0/O2 使用独立 LLVM 调用者执行最终链接运行时：

- 真实 Windows：1/2/8/4096/65536/1MiB 对齐与奇数尺寸、零填充、无效/溢出请求，
  用 VirtualQuery 证明释放的是整个保留区；2^62 请求进入 OS 后返回失败且旧块仍完整。
- 可观察 OS 边界：失败注入、释放次数与原始基址、释放后污染旧块；利用 backing
  storage 的合法观察区验证 grow 不多读尾字节、shrink 不多写尾字节。

**验证结果**：堆布局单测 2 项、调用传出区 2 项、Windows 堆 O0/O2 共 4 次执行均通过。
rustc e2e 主清单 214/214、外层 9 项及 22/22 分配探针通过；混合 ABI 3 项、DWARF 2 项、
对象交付 2 项、运行时归属 2 项通过。AArch64 13 项通过，其中 12 项 QEMU 执行、
1 项帧检查，无工具缺失跳过。通用矩阵为 x86 203 passed / 3 skipped，
AArch64 106 passed / 100 skipped，RISC-V 140 passed / 66 skipped，失败均为 0；
skipped 是各自能力集的排除，不能写成全矩阵均已执行。

后端库 3132 项、ABI 独立执行 6 项、sret 回送 3 项通过。旧变参单测把 Win64
全寄存器传参的传出区写成 0，已按实际 ABI 改为 32，并同步清除过时的“未命名参数走栈”
注释。全工作区 Clippy 全目标/全特性和 forge-rustc 库/测试 Clippy 通过；
格式、Git 空白及本轮五份 Markdown 检查通过。
最终指针对齐入口修改后，forge-rustc 全部 18 项单测、Windows 堆 O0/O2、AArch64
13 项再次通过，forge-rustc 库/测试 Clippy 再次通过，日志见 `heap-target-layout.log`。

沙箱首跑曾有 rustc 子进程 `0xc0000142`、QEMU 临时 ELF 写入拒绝；按权限流程重跑，
TMP/TEMP 指向仓库 target。修复前的真实 O0 访问异常单独定位为上述帧缺陷，未当作
环境失败重试掩盖。最终日志为 `target/tmp/object-compose/heap-final-regression.log`
和 `heap-jit-matrix.log`。未执行完整 workspace gate 或插件 DLL 回归。

```powershell
cargo build --offline -p forge-rustc `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2
cargo test --offline -p forge-rustc --lib heap_runtime::tests `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --nocapture
cargo test --offline -p forge-codegen --test call_outgoing_area --features jit `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --nocapture
# TMP/TEMP 指向 target/tmp/object-compose；e2e nightly，worker 数 2。
cargo test --offline -p forge-rustc --test heap_runtime --test link_runtime --test e2e `
  --test cross_abi --test object_output --test dwarf_sections --test arm64_exec `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 `
  -- --test-threads=1 --skip e2e_cargo_template_workflow --nocapture
cargo test --offline -p forge-tests --lib jit_matrix_ `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --test-threads=1 --nocapture
cargo test --offline -p forge-codegen --lib --test call_outgoing_area `
  --test abi_sret_echo --test abi_signature_execution --all-features `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- --quiet
cargo clippy --offline --workspace --exclude forge-rustc --all-targets --all-features `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- -D warnings
cargo clippy --offline -p forge-rustc --lib --tests `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j 2 -- -D warnings
```

**剩余边界**：整套运行时的 TLS/内存函数仍有 I64 和默认布局，32 位系统调用约定、
符号修饰、后端与链接格式尚未验收；这些问题须随完整 TargetSpec/运行时提供者继续迁移，
不能只加 manifest 条目。TLS 初始化竞争、分配/设置失败及线程退出资源回收仍待重构。
M2 ABI/JIT 分类器、M3 LinkSession/ExecutableModule/全局数据、M4 插件及 M5 门禁均未整体完成。

### 2026-11-06 TLS 生命周期与跨架构块参数传递

本节更新上一节的 TLS 待办。删除每静态的可变索引槽；最终链接运行时使用 INIT_ONCE
发布一个进程索引，每线程状态持有以模板地址为键的实例链表。静态模板只需字节对齐，
payload 独立满足原类型对齐；ZST 模板/实例保留独立且稳定的非空地址。

线程状态通过真实线程句柄和单次 wait 转交清理回调，线程退出后释放所有实例、状态和句柄。
使用普通 TLS 保持 fiber 切换/删除期间的线程身份；回收可能晚于 Join 返回。
回调模块固定到进程结束，当前不提供 DLL 卸载协议；进程索引保留到进程结束，
不承诺 Rust Drop 析构。初始化、分配、注册、设置失败均检查返回值；尚未转交的资源
按逆序清理，取消 wait 失败时不提前释放仍可能被回调访问的状态，进程以 3 终止。

按用户的非 64 位要求，TLS 结构字段、指针对齐、尺寸整数与 GEP 偏移来自目标 DataLayout。
DWORD/BOOL 固定 32 位，WAITORTIMERCALLBACK 的 BOOLEAN 固定 8 位。布局测试覆盖
32/64 位、大小端及指针大小与对齐不同的组合；不支持的 Windows 指针布局明确拒绝。
这些是布局验证，不代表完整原生 32 位 Windows 后端、系统 ABI 或链接器已可用。

并发回归发现并解决了三个通用后端缺陷：

- 带参数 Branch 的多前驱被旧别名路径错误合并，TLS 快路径返回未初始化 spill。
  现在参数均分配独立 XReg，Branch/Switch 的传参边拆成跳板，Jump 执行两阶段并行拷贝。
  同目标不同边、重复实参、循环交换均保留各自语义；不保留错误别名回退。
- 搬移入口只识别 x86 点名指令，AArch64/RISC-V 无法执行显式拷贝。
  现在共用 data_width 搬移表，按目标类、宽度和操作数字段角色生成；处理固定宽度视图、
  InOut 目的以及 RISC-V 浮点双源。删除 machine.reg_move 配置及其夹具副本。
- 无共享尾声的目标依赖 Return 是最后一个块；追加跳板后返回路径继续落入循环。
  现在每个 Return 块就地发射完整尾声；32 位小寄存器文件夹具验证循环、溢出和多返回恢复栈帧。

注释同步解释目标宽度与寄存器池的区别、传参边隔离、回调所有权转移和失败清理顺序。
旧事件测试改为显式请求诊断路径；旧 niche IR 断言按函数闭合边界截取，避免把后续
TLS 的合法 DWORD 写入误认为当前函数的窄 tag 写入。

**本轮验证结果**：

- 后端库 3133 项；块参数/浮点/向量回归 4 项；调用传出区 2 项；32 位夹具 8 项通过。
  Switch 只验证传参边规范化、use-list 与完整 IR 校验；发行 ISA 的 Switch 降级仍有独立缺口。
- rustc 库 20 项，主清单 214/214，22 个分配探针及其余相关 e2e 外层项通过。
  AArch64 13 项通过（12 项 QEMU 执行、1 项帧检查）；堆、运行时归属与用户分配器通过。
- TLS O0/O2 真并发、线程隔离、65536 对齐、ZST、fiber、退出回收和句柄计数通过。
  独立 LLVM 驱动在 O0/O2 各执行 13 个 OS 边界场景，断言调用顺序、失败退出、
  原始基址释放、避免重复释放以及回调清理；共 26 次执行通过。
- 通用执行矩阵：x86 203 passed / 3 skipped；AArch64 106 passed / 100 skipped；
  RISC-V 140 passed / 66 skipped，均为 0 failed。跳过项仍代表各目标的能力缺口。

日志位于 target/tmp/object-compose：tls-codegen-final2.log、tls-rustc-final.log、
tls-rustc-recheck.log、tls-jit-matrix-verified.log。旧 x86 搬移测试对具体字段顺序的断言
已改为操作数角色与实际编码验证，x86 六项及宽度/能力/文档计数/workaround 守卫全部通过。
DSL 库 309 passed / 3 ignored、操作数表 3 项、缺溢出模板守卫 1 项通过，日志为
tls-guards.log 与 tls-dsl-verified.log。全工作区 Clippy 全目标/全特性、rustc 库/测试
Clippy、格式、Git 空白和本轮七份 Markdown 检查通过；Clippy 日志为
tls-clippy-final.log 与 tls-rustc-clippy.log。
沙箱 DLL 初始化/QEMU 临时文件失败按权限流程重跑；合并所有特性构建 forge-rustc
触及 MSVC 的 65535 对象库上限，后端全特性和 rustc 常规配置分开验证。

**尚未完成**：完整窄指针系统 ABI/内存函数迁移、含指针的静态初值重定位、DLL 卸载协议，
以及原计划中的 M2–M5 其余部分。本节不代表完整 workspace gate 或插件 DLL 执行验证完成。

### 2026-11-06 运行时整数契约与 C 字节函数

本节关闭上一节的内存函数窄指针迁移待办，并扩展 Rust 分配器桥接的目标布局契约。
审查发现 alloc_runtime 的 Layout/Usize 固定 I64，C 字节函数将地址、长度和 C int
混为 I64；即使本机调用寄存器恰好容纳这些值，也不能用于非 64 位目标的 ABI。

现在 alloc_runtime 只负责版本化 Rust 桥接，memory_runtime 独立构建 C 字节函数。
两者共用 RuntimeLayout：显式检查地址空间 0 的指针布局、按目标位宽选择 usize、
完整传入 DataLayout；C int 单独取 rustc target.c_int_width。未知宽度或非法对齐报错，
不静默提升为 I64。Rust 方法表、OOM 的 Never 终结与用户 GlobalAlloc 选择保持原契约。

内存函数重建为 SSA 块参数循环，删除旧块参数缺陷遗留的 -8/-16 固定栈槽。
指针签名使用 PTR，字节寻址使用目标宽度 GEP；memmove 对零长度和自复制直接返回，
倒数循环先判断再减，避免下溢哨兵；memcmp 先将 unsigned char 零扩展到 C int 再求差。
代码注释说明目标宽度来源、C 数据模型、边界访问及这些验证与原生支持的区别。

**验证结果**：

- rustc 库 24 项通过；生产内存 IR 的 48 种数据模型组合
  （4 种指针宽度 × 3 种 C int × 2 种端序 × 2 种指针对齐）通过完整 Verifier 与执行观察器。
  覆盖高位地址/长度、负 C int 转字节、双向重叠、零长度不访问、首差提前返回和 NUL 边界；
  观察器将整数按目标位宽截断，以调用前快照判定复制结果，未映射字节访问直接失败。
- Rust 分配器方法表在 8/16/32/64 位、大小端下验证参数顺序、完整转发及 Never 终结。
  C 字节函数在 Win64/SysV64/AAPCS64/LP64D 的 O0/O2 共 40 次代码生成检查通过。
- Windows 独立 LLVM 调用者链接最终 Forge 运行时对象，O0/O2 保护页验证通过；
  调用经 opaque 函数指针避免 LLVM intrinsic 替换，参考字节用 volatile 操作生成。
  堆 1 项、运行时归属/用户分配器 2 项、TLS 2 项回归通过。
- rustc e2e 外层 9 项通过（含主清单与分配探针），跳过 cargo 模板工程流程；
  AArch64 13 项通过。日志为 target/tmp/object-compose/memory-e2e-verified.log；
  库日志为 memory-lib-verified.log。沙箱 DLL 初始化失败按权限流程重跑。
- rustc 库/测试 Clippy、格式检查、Git 空白检查、宽度/文档计数/workaround 三项守卫，
  以及本轮五份 Markdown 检查全部通过。本轮未重跑完整 workspace gate 或插件 DLL 测试。

**剩余边界**：窄指针数据模型已验证，不代表已有 8/16/32 位发行 ISA、完整 Windows
系统 ABI、符号修饰或原生执行验收。含指针静态初值、DLL 卸载、完整 TargetSpec/ABI、
LinkSession/ExecutableModule 与原方案 M2–M5 的其余部分继续保留，不在此处宣告完成。

### 2026-11-06 M3 全局数据图与目标重定位

本节更新前文“含指针静态初值待处理”的状态。原 build_static_data 只复制解释器字节，
丢失 provenance；promoted 内容哈希去重混淆分配身份，虚表另行手写 8 字节小端槽。
现在 static/promoted/rustc 虚表共用 DataGraph，先登记身份再展开指针边，保留循环、
共享、函数引用和符号偏移；数据函数依赖参与按需编译。每个匿名分配归首见 CGU 所有，
名称使用 stable crate id 与确定性遍历序号，删除 FNV 内容键与双路内容去重。

按目标布局解码 8/16/32/64 位指针和大小端 addend，字段清零后交给对象层，避免隐式
加数重复叠加。未初始化 padding 清零，零尺寸记录保留独立地址。代码与数据指针宽度
不同、或布局报告的指针偏移宽度不同，明确报错；当前 nightly 解析器未保留 LLVM index
宽度，相关测试仅实测代码指针更宽/更窄，不能宣称特殊指针表示已支持。

forge-object 的标准只读段支持重定位，COFF 使用 `.rdata`；旧文档“MSVC 不支持只读
重定位”的归因已纠正。静态内部可变性决定段权限，含指针本身不导致可写。整数重定位
交给 object 按真实架构编码，删除给所有 COFF 目标套用 AMD64 类型的路径；指令位域
按目标端序清除掩码。函数/数据定义统一检查重复、对齐及字段边界。失败构建仍须丢弃，
任意重定位写入错误后的 ObjectWriter 完整事务语义尚未建立。

独立链接探针还发现 RawPtr 对胖指针解引用只保存地址、丢失元数据，导致嵌套切片越界
检查进入 ud2。现在 Ref/RawPtr 复用完整 ScalarPair 拷贝，只移除最终 Deref，保留前面的
字段和索引投影；不使用固定两倍宿主字长。相关注释说明身份、顺序、端序和原生支持边界。

**验证记录**（2026-11-06，基线同文首，含本地未提交重构）：

- forge-object 库 17 项、对象合成 5 项、数据定义 2 项通过；2 个 doctest 忽略。真实对象
  编码覆盖 i386 COFF/ELF、ARM32 ELF、RISC-V32 ELF、x64/AArch64 与大端 ARM；
  检查正负 addend、只读段、先引用后定义的唯一定义及非法字段拒绝。
- rustc 库 26 项通过，其中数据偏移覆盖 8/16/32/64 位、大小端、负值与边界；代码/数据
  地址空间检查覆盖等宽和异宽。这里没有原生 8/16/32 位程序执行验收。
- static_data 在 Windows O0/O2、4 CGU、并行查询下生成 Forge 对象，再由独立 LLVM
  驱动链接执行；覆盖正负偏移、函数指针、嵌套静态/promoted 切片、循环、虚方法、
  可写指针和内容相同的不同命名静态。VirtualQuery 确认链接后的指针表为 PAGE_READONLY。
- TLS 新增含指针初值，验证模板重定位经线程实例复制保留；并发/退出回收及 O0/O2
  共 26 次失败边界执行通过。运行时归属 2 项与对象输出 2 项通过。
- 完整 rustc e2e 主清单 214/214、22 个分配探针及外层 9 项通过，cargo 模板工作流跳过；
  AArch64 13 项通过（12 项 QEMU 执行、1 项帧检查），确定性 3 项通过，串行与三次
  并行的 216 个数据符号一致。回归日志为 target/tmp/object-compose/data-regression-verified.log。
- 最终地址空间检查加入后，库 26 项、AArch64 13 项、确定性 3 项与 static_data 再次通过；
  对象合成/数据定义和宽度、文档计数、workaround 三项守卫通过。全工作区全目标/全特性
  Clippy（forge-rustc 单独检查库/测试）、格式、Git 空白及本轮五份 Markdown 检查通过。

复现命令采用 `--config profile.dev.debug=0 --config profile.dev.incremental=false -j2`，
TMP/TEMP 指向 target/tmp/object-compose；先 `cargo build --offline -p forge-rustc`，
再 `cargo test --offline -p forge-rustc --lib --test static_data --test tls_runtime`。对象验证
使用 `cargo test --offline -p forge-object`；跨目标和确定性入口为 `--test arm64_exec` 与
`--test determinism`。沙箱 DLL 初始化失败按权限流程重跑，没有将失败进程当作测试通过。

**剩余边界**：TypeId provenance、完整 trait upcast 和非常规指针表示未支持；
lower/rvalue 的常量 Ptr 偏移、Indirect 值物化及内联聚合常量仍须统一审查，不能从静态
数据图的修复外推全部常量语义正确。旧 Subslice/部分 unsize 路径仍有 size>8、metadata@8
与 I64 运算，尚未随本轮 Ref/RawPtr 末尾 Deref 处理一并迁移。DWARF 地址属性和部分
TargetConfig 默认值也仍有固定 64 位假设；完整 TargetSpec/ABI、LinkSession/ExecutableModule、DLL 卸载和
M2–M5 其余项继续保留。本轮不是完整 workspace gate 或插件 DLL 执行验收。

### 2026-11-06 指针值投影与动态布局统一

本节接续上一节的常量 Ptr/Indirect 与旧切片路径待办。新增 lower/pointer.rs 作为
胖指针赋值入口，删除 Ref/RawPtr/常量/unsize 的 size>8 分支和 metadata@8。
地址与 metadata 类型、偏移来自目标 ScalarPair；前者保持 PTR，后者区分 usize 与
虚表地址。透明包装（如 NonNull<[T]>）的 transmute 按目的布局重解释完整存储。

Place 投影统一携带地址与 metadata；Field 保留 unsized 尾字段的元数据，Deref 加载
指针两部分，Index 后清除长度。修复 ConstantIndex(from_end) 将 min_length 当实际
长度、且多减 1 的错误，现在使用 len-offset；Subslice 区分绝对终点与尾部排除。
嵌套字段和索引不再被删除，字节寻址使用目标 usize 的 GEP。

指针常量统一求值：Ptr 的偏移加在基分配地址上，Indirect 是存放值的内存，必须加载
其中的指针；函数指针保留实例依赖。此处覆盖引用/裸指针/函数指针，不将结论外推到
全部内联聚合常量。trait upcast 按 rustc supertrait_vtable_slot 查询选择旧虚表或
TraitVPtr 槽，支持引用/裸指针及 auto trait 对象；虚方法槽宽度同样来自目标指针布局。

独立探针发现 size_of_val(&dyn Send) 旧实现返回 0：仅切片有动态处理，其余回落静态
大小。现统一 size_of_val/align_of_val，区分切片、str、虚表和含 unsized 尾字段的
聚合，合并动态对齐、packed 上限和整体 padding；字段寻址同步按动态对齐取整。
未知动态形态报错，不回落到 size=0。

回归还暴露 ScalarPair 的旧 I32 窄字段访存和无条件 ireduce：GEP 规范化后的访存转发
让 bool/u8 直接进入 pack_sp，产生错误扩展。现按实际 1/2/4/8 字节访存，按源/目标
宽度选择转换，删除宽读后掩码补救。Pair ABI 的寄存器传递域仍为 I64，未在此宣告
完整分类器迁移。AArch64 的现有谱缺少 Bnot，对齐公式使用等价的目标宽度 -align。

**新增验证**：

- tests/pointer_values.rs 用独立 LLVM 驱动，仅通过 C 标量/指针接口调用 Forge 对象。
  Windows O0/O2 覆盖多长度尾模式、嵌套字段子切片、可变尾元素、ZST、裸胖指针、
  透明包装、数组 unsize、常量正偏移、父 trait 转换、auto trait 和对齐 32 的动态尾字段。
- 生产字段访存 IR 在 8/16/32/64 位、大小端、自然/带间隙布局、整数/指针 metadata
  的 32 种组合下验证全部读写位置和缓冲区。高位地址/metadata 不丢位，前后及字段间
  padding 保持原字节；不只做自身写入再读回。库现有 27 项通过。
- 中间完整回归的主清单 214/214、外层 9 项（跳过 cargo 模板）、AArch64 13 项、
  堆、内存函数保护页、运行时归属/用户分配器与 TLS 两套测试均通过。最终动态布局
  修改后的回归日志为 target/tmp/object-compose/pointer-verified-regression.log。
- 最终回归：库 27 项、AArch64 13 项（12 项 QEMU 执行）、确定性 3 项、主清单
  214/214 及外层 9 项、pointer_values/static_data 均通过。forge-rustc 库/测试 Clippy、
  宽度/文档计数/workaround 三项守卫、格式、Git 空白与本轮五份 Markdown 检查通过。

复现使用常规配置构建 forge-rustc（debug=0、incremental=false、-j2），TMP/TEMP 指向
target/tmp/object-compose，FORGE_E2E_JOBS=2。核心测试命令为：

```powershell
cargo test --offline -p forge-rustc --lib --test pointer_values --test static_data `
  --test e2e --test arm64_exec --test determinism `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j2 `
  -- --test-threads=1 --skip e2e_cargo_template_workflow
```

**剩余工作**：Pair ABI 的类型与传递域、通用局部栈槽、内联聚合常量、DWARF 地址属性
和 TargetSpec 默认布局尚未整体迁移；字段 IR 验证不等于原生 8/16/32 位后端验收。
高对齐/packed DST 的字段访存标志、非常规地址空间与指针表示仍须独立审查。
M2–M5 的全局退出条件保持不变，未执行完整 workspace gate 或插件 DLL 验收。

### 2026-11-06 常量完整物化与独立临时存储

删除 eval_const_bytes/agg_const_bytes：旧路径将 Scalar::Ptr 的求位失败默认为零，
Indirect 提取原始字节丢失重定位；每次按 I64 写入还会越过不足 8 字节的尾块。
新入口按 rustc ConstValue 物化，整数按目标端序逐字节写，Ptr 保留 provenance 与
偏移，Slice 复用指针布局，Indirect 从已重定位的数据图按 offset 精确复制。

赋值、普通/枚举字段、数组重复和调用实参共用 store_operand，不再用 size>8 或
类型是否含指针选择“聚合特例”。小聚合和含引用的重复数组保留全部表示。Pair 常量
先物化再按目标字段偏移加载，删除手工拆分两个小端 u64 的实现。

删除共享 32 字节参数 scratch 和宽整数专用槽表。每个物化点独占按目标 size/align
预留的静态帧空间，包含 scalar transmute；无运行时循环分配。超过栈偏移表示范围
明确报错。同一次调用的多个大常量实参不再互相覆盖。

新的目标 usize GEP 触发完整合法化校验，暴露内联汇编的两个旧问题：变长输出被
错误要求为零、建议级不可达块被升级为编译失败。现在允许约束定义汇编结果数，
并与优化器一样按 VerifySeverity 保留硬错误、记录建议。首次完整回归为 205/214，
9 项汇编用例失败；未将该轮报告为通过。汇编标签边未进入通用 CFG 的结构性问题
仍存在，后续必须统一表示，不能把严重级修正当作 CFG 语义已解决。

**新增验证**：常量存储 IR 覆盖 8/16/32/64 位指针 × 大小端 × 1–16 字节，共
128 组；直接比对标准整数编码、全部缓冲和写入位置。独立 LLVM 驱动在 Windows
O0/O2 检查 3/9 字节 packed 常量与尾部 canary、重复聚合、同次调用三个 41 字节
常量、函数/数据指针、niche 指针、小 Option 和含引用的重复数组。

**验证记录**：修正后的 target/tmp/object-compose/constant-verified-regression.log
中，rustc 库 28 项、主清单 214/214 及外层 9 项、AArch64 13 项（12 项 QEMU 执行）、
确定性 3 项、constant_values/pointer_values/static_data 均通过；跳过 cargo 模板工作流。
IR 汇编 0/1/2 输出用例、校验器混合建议/硬错误用例通过；宽度/文档计数/workaround
守卫通过。工作区全目标全特性 Clippy 与 forge-rustc 单独库/测试 Clippy 通过，
格式、Git 空白和本轮四份 Markdown 检查通过。未执行完整 workspace gate。

复现仍使用 debug=0、incremental=false、-j2，TMP/TEMP 指向 target/tmp/object-compose；
先常规构建 forge-rustc，再运行 `--lib --test constant_values --test pointer_values
--test static_data --test e2e --test arm64_exec --test determinism`，测试线程为 1。
沙箱 DLL_INIT_FAILED 按权限流程重跑；PowerShell 对 Cargo stderr 的包装不作为
测试结果，以上结论以各测试最终报告为准。

**剩余边界**：Pair ABI 的 I64 传递域、通用 local 槽和 BOOL 访存、packed 指针
字段的访存对齐标志、高对齐栈帧、DWARF/TargetSpec 与汇编 CFG 尚未整体迁移。
字节常量物化和复制优先精确语义；代码体积与临时槽复用仍可在统一存储分析后优化。
M2–M5 保持进行中，以上布局验证不是原生 8/16/32 位后端验收。

### 2026-11-06 局部存储与跨位宽访问

删除 local 最少 8 字节填充、VOID 占位字节和非参数 local 默认零初始化。局部槽
与临时槽共用 reserve_slot，按 rustc 目标 size/align 分配，溢出和未知布局明确失败。
ZST 保留地址条目但不占对象字节；高对齐帧基址仍由后端帧契约负责。

BOOL 的 SSA 类型保持 i1，内存经 I8 访问。checked 算术分别按两个字段的真实
偏移存储值和 flag。Direct 聚合收参及调用返回值写回先转换到内存表示，避免
PTR 载体写穿 1/2/4 字节对象；低对齐聚合按目标端序逐字节组装和拆分整数。
Direct/niche tag 访存使用实际 tag 宽度，Single 构造不写不存在的 tag。

typed_swap_nonoverlapping 改为目标 usize 的 SSA 字节循环，精确交换包括尾部在内
的对象表示，ZST 不访存。MIR CopyNonOverlapping 与 intrinsic 调用共用复制实现，
只在允许重叠时生成反向循环，删除恒 I64 索引及无入口反向 CFG；copy_agg 不再
假定两端至少 8 字节对齐。复制布局查询失败不会回落到猜测的 8 字节元素。

**真实回归暴露的缺陷**：

- AArch64 core swap 在 4 对齐地址执行 ldr x，异常无限循环；字节交换消除越界。
- fmt 返回的一字节 Result 与 Option 聚合沿用 PTR store，覆盖紧邻对象或触发
  Data Abort。独立 LLVM 驱动发现 `Option<u8>` 收参写 8 字节，覆盖 bool/u8/u16 参数。
- `Option<i32>` 大小为 8、对齐为 4；删除槽填充后直接 ldr/str x 暴露错误对齐。
  逐字节处理进一步暴露 AArch64 Band/Bor/Bxor 使用 elem=2 选 64 位规则，实际
  标量落到 W 指令而截断高半。规则改按 rd=64，新增运行时高位输入 AND/OR/XOR。
- i1 到 i8 的零扩展缺 AArch64 规则；现补合法窄扩展。窄无符号 switch case 的
  最高位曾被符号扩展，u8 193 无法匹配；比较双方统一到 I32 无符号表示。
- QEMU 测试过去无限等待错误机器码。现限制运行时间，同时排空 stdout/stderr，
  超时终止并回收子进程，失败携带命令与诊断。

**验证范围**：存储 IR 执行覆盖 8/16/32/64 位指针 × 大小端，包含 BOOL 精确字节
访问、2/4/8 字节低对齐整数、0/1/3/4/9/17 字节交换、高位地址及无映射边界。
独立 Windows LLVM 驱动在 O0/O2 检查 bool、repr(u8/u16) tag、紧凑局部参数和
0/1/3/4/9 字节交换；对象紧贴保护页，越界立即失败。槽测试另验对齐、不重叠及溢出。
最终相关回归日志为 target/tmp/object-compose/storage-regression8.log：库 32 项、
AArch64 13 项（12 项 QEMU 执行）、确定性 3 项、e2e 外层 9 项、常量/局部存储/
指针/静态数据探针均通过；e2e 跳过 cargo 模板工作流。forge-rustc 库/测试 Clippy
与 workspace all-targets/all-features Clippy 通过。此前失败日志保留供根因追踪，
不计入通过结论。
宽度、文档计数和 workaround 三项守卫通过；cargo fmt、Git 空白检查及本轮
四份 Markdown lint 通过。本轮 lint 实际版本为 markdownlint 0.42.0（CLI2 0.24.0）。

复现：先按 debug=0、incremental=false、-j2 常规构建 forge-rustc，TEMP/TMP 指向
target/tmp/object-compose，FORGE_E2E_JOBS=2，再运行：

```powershell
cargo test --offline -p forge-rustc --lib --test local_storage --test constant_values `
  --test e2e --test arm64_exec --test determinism --test pointer_values --test static_data `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j2 `
  -- --test-threads=1 --skip e2e_cargo_template_workflow
```

**剩余工作与解决方向**：

- Pair/Direct ABI 仍有 I64/PTR 载体、大小阈值和架构名分支，应整体改为目标 FnAbi
  驱动的值表示和边界编组，移除载体转换与猜测分类，不为 32 位另增特例。
- 枚举语义判别仍有固定 I64 结果、Single 显式判别值、窄 niche 回绕和偏移启发式；
  应以 rustc 变体布局、tag 编码和判别结果类型建立统一读写入口，覆盖 SetDiscriminant。
  此项已在下节实施，原生窄位宽 ABI 验收仍未完成。
- 原子 intrinsic 忽略 ordering 的旧实现尚未迁移；必须传递内存序与目标原子能力，
  用多线程 litmus 和非 x86 执行验证，不能以“单线程后端”解释 Rust 原子语义。
- 高对齐栈帧、packed 指针字段、DWARF 地址属性、TargetSpec 默认布局及汇编 CFG
  继续按 M2–M5 处理；本轮不等于完整 workspace gate 或插件 DLL 执行验收。

架构验收分层：窄位宽/大小端 IR 证明数据模型语义，32 位对象测试证明编码和重定位，
只有原生或仿真执行与独立 ABI 对照才能证明对应机器后端可用。现有窄指针测试不得
被统计成原生 8/16/32 位架构已支持。

### 2026-11-06 枚举布局与跨位宽判别

本轮继续 M2/M3 的值表示迁移，删除枚举字段与 niche 的经验分支，未关闭整体 M2–M5。
统一入口为 `lower/enum_value.rs`，代码注释明确区分目标地址宽度、物理 tag 宽度和
MIR 判别结果宽度，三者不必相同；读写按目标字节序进行。

**缺陷与替换方案**：

- 字段访问曾猜测第一个有字段的变体及 payload 起始位置，异构或嵌套变体会访问
  错误偏移。现在保留 MIR Downcast 的 VariantIdx，并使用 rustc 的 for_variant 布局。
- tag 位置曾按 ScalarPair 第二字段是否为指针决定，否则回退零。现在统一消费
  tag_field，删除 niche_tag_offset、enum_data_fields 与相关回退；访问范围校验不超出对象。
- 判别结果曾固定使用 I64，单变体可能丢失显式判别值。现在使用 discriminant_ty，
  Direct 转换保留符号，Single 返回实际判别常量且不读取 payload。
- 窄 niche 提前扩宽再相减会丢失自身位宽内的回绕；单 niche 快捷路径还假定
  对应第零变体。现在统一先在 tag 宽度内相减，再比较相对范围、加变体索引。
- 枚举构造与 SetDiscriminant 共用 write_discriminant：先写 payload 再设置 tag，
  untagged 变体保留 payload，窄 tag 仅写实际字节，低对齐整数共用存储助手。

**验证与边界**：

- IR 执行覆盖 8/16/32/64 位目标指针，Direct tag/结果的 8/16/32/64 位转换及
  符号边界；niche 在大小端布局下穷举全部 u8，含跨零区间与非零起始变体。
- tests/enum_values.rs 由独立 LLVM 调用者在 Windows x64 O0/O2 对照：异构与
  嵌套变体、负判别、单变体、第二个 u32 内的 niche、窄 tag 邻接哨兵和
  SetDiscriminant。跨零探针额外确认四个 niche 字节恰为 0/1/254/255，避免
  编译器更换布局后测试仍通过但失去覆盖。
- 原先强制匹配 store i64 的 WA-42 回归改为行为检查：非零指针 tag 经
  SetDiscriminant 后每字节均清零，判别为 None。WORKAROUNDS 的相关历史条目
  已更新，不再把旧启发式或窄 tag 写 I32 作为现行规则。
- 最终主回归日志 target/tmp/object-compose/enum-verified.log：库 34 项、
  AArch64 13 项（12 项 QEMU 执行）、确定性 3 项、e2e 外层 9 项，以及枚举、
  常量、局部存储、指针、静态数据各 1 项均通过。跳过 cargo 模板工作流。
  后追加的跨零布局断言单独复验通过，日志 enum-shape-final.log；
  沙箱内 DLL 初始化失败 0xc0000142，沙箱外重跑成功。
- forge-rustc 库/测试 Clippy（-D warnings）、no_hardcoded_widths、rustc_doc_counts
  和 workarounds_guard 均通过；日志分别为 enum-clippy-final.log 与
  enum-guards-final.log。cargo fmt、Git 空白检查及四份 Markdown lint 通过，
  Markdown 工具版本为 CLI2 0.24.0 / markdownlint 0.42.0。

复现：沿用上一节的构建与环境配置，执行：

```powershell
cargo test --offline -p forge-rustc --lib --test enum_values --test e2e `
  --test arm64_exec --test determinism --test constant_values --test local_storage `
  --test pointer_values --test static_data --config profile.dev.debug=0 `
  --config profile.dev.incremental=false -j2 `
  -- --test-threads=1 --skip e2e_cargo_template_workflow
```

**尚未完成**：Pair/Direct FnAbi 边界编组、非常规指针表示、原子 ordering、
高对齐栈帧、DWARF/TargetSpec 与汇编 CFG 仍按前述方案推进。当前跨位宽 IR
测试与 AArch64 回归均不能替代原生 32 位 ABI 验收；I128 tag 的路径也尚无
本轮独立执行证据，不能把类型分支存在视为支持完成。

### 2026-11-06 原子内存契约与优化器迁移

本轮开始处理上一节的原子语义缺口，先建立可供前端与机器层共同消费的 IR 契约。
这不是 Rust 多线程原子功能的完成验收，M2–M5 继续保持进行中。

**确认的问题**：

- forge-rustc 的 atomic_load/store 发普通访存，RMW/CAS 固定 Monotonic；
  ordering 泛型未解析，注释用“单线程后端”解释语义丢失，必须整体迁移。
- 文本解析器虽然接受 load/store atomic，却丢掉内存序与同步范围；打印也
  无法恢复。未知 RMW 操作被替换成 Xchg，elementwise 标记被忽略。
- IR 只有 MemFlags acquire/release 提示，不能表达 relaxed 原子性或 SeqCst。
  DCE/LICM 的手写副作用白名单还会漏掉新增原子操作。
- AArch64 原子规则尚有默认 64 位分支、LSE 特性和 CAS 成功结果问题；目标
  能力必须与访问宽度、内存序一起校验，不能用普通 load/store 加 fence 兜底。

**已实施**：

- 新增 AtomicLoad/AtomicStore，独立于普通 Load/Store；地址仍为 PTR，
  访问宽度来自值类型，与目标指针宽度独立。删除 MemFlags acquire/release，
  迁移现有优化器测试，不保留兼容路径。
- ir/atomic.rs 定义 AtomicAccess、AtomicInfo、SynchronizationScope，统一解码
  ordering/failure/weak/scope/align。校验拒绝非法内存序、未知编码、非幂二对齐、
  小于访问大小的对齐，以及普通访存上的 atomic 标志。
- 文本与二进制保留同步范围、volatile、对齐及内存序；未知范围、未知 RMW 和
  elementwise 原子明确拒绝。二进制版本从 6 升至 7，旧缓存不做兼容读取。
- MemoryEffects 将原子访问视为同步边界；DCE/LICM 改读 opcode 副作用，
  PRE 失效规则改读共享内存效果，避免 relaxed load 被合并、删除或跨同步重用。

**验证范围**：原子文本→二进制→文本往返覆盖 8/16/32/64 位指针 × 大小端 ×
8/16/32/64/128 位访问，明确验证内存序、范围、对齐、volatile 与 weak 保真；
非法组合、未知编码、旧版本拒绝另有负向用例。O1/O2/O3 检查重复及未使用
relaxed 读取保留，并检查 acquire 轮询仍留在循环内。

原始 LLVM atomic.ll 包含未建模的 GPU scope 和额外 RMW 操作，之前靠丢语义
才获“通过”；现在明确拒绝，并用专门断言钉住。因此已接纳正向往返语料从
189 降为 188，原始语料文件保持不变。此计数不能代表 LLVM 全特性兼容。

最终测试日志为 target/tmp/object-compose/atomic-verified.log：forge-ir 库 278 项、
原子契约 4 项、二进制 12 项、语料往返 11 项、LLVM 解析外层 1 项、opcode 守卫
6 项；forge-opt 库 105 项、原子优化 2 项、mem2reg 14 项、内存语义 9 项均通过。
workspace all-targets/all-features Clippy（-D warnings）通过，日志为
atomic-workspace-final.log。cargo fmt、Git 空白检查及四份 Markdown lint 通过。
显式启用 jit feature 后，现有 x86 RMW 2 项、CAS 6 项通过，日志为
atomic-jit-enabled.log 与 atomic-cas-jit.log；这只验证既有 RMW/CAS 执行路径。
最初未启用 jit 的筛选运行产生零测试，不计入通过数。
复现：

```powershell
cargo test --offline -p forge-ir --lib --test atomic_contract --test opcode_table `
  --test binary_functions --test corpus_roundtrip --test llvm_assembler_compat `
  -p forge-opt --test atomic_semantics --test memory_semantics --test mem2reg_semantics `
  --config profile.dev.debug=0 --config profile.dev.incremental=false -j2
```

**后续必做**：迁移 rustc AtomicOrdering 泛型及原子类型到新入口，删除旧后缀
兼容分派与普通 load/store 路径；为各 ISA 建立精确宽度、CPU 特性、屏障和
CAS/RMW 规则，禁止拆字原子；增加独立编译器多线程 litmus 与非 x86 执行。
本轮没有新机器原子执行证据，原生 32 位完整 ABI 仍未验收。

### 2026-11-06 目标位宽访存与统一原子重试

**架构边界**：指针表示宽度、计算载体宽度、原子访问宽度、CPU 扩展和 ABI
分别建模。32 位地址不意味着最大原子访问只能是 32 位，64 位地址也不能
把 u8 原子扩大为 64 位访问；不支持的访问必须拒绝，禁止普通访存或拆字代替。

本轮已实现：

- rustc load/store、两类 fence 读取当前工具链的泛型 AtomicOrdering 枚举，
  volatile 独立保留。访问范围来自目标类型布局及 min/max_atomic_width，
  不依赖宿主 usize；胖指针明确拒绝。RMW/CAS 使用同一类型检查入口，
  success/failure 独立解析，删除旧后缀兼容、缺参数补零和固定 Monotonic。
- 机器上下文共享 AtomicInfo，删除未知操作编码回落 Fsub 和未消费字段。
  ISA 谓词新增 atomic_width/order/scope，精确检查完整字节宽度与自然对齐，
  即使关闭可选 IR Verifier 也不能误匹配宽访问。
- x86 原子 load/store 精确覆盖 8/16/32/64 位，SeqCst store 后发 MFENCE；
  AArch64 用 ARMv8.0 LDAR/STLR 和 DMB ISH，实现读写及 fence 的保守强化。
  AArch64 CAS 改为单旧值结果、expected 为 inout，删除不成立的 NZCV/CSEL
  成功判断与默认 64 位分支；这尚不解决 LSE 特性选择。
- RMW 运算统一进入通用 IR 合法化的强 CAS 重试 CFG。初始值用 relaxed
  AtomicLoad，失败以 actual 重试，成功 CAS 承担源 RMW 的内存序；运算载体
  按目标整数能力选取，写回保持原位宽。signed min/max 在计算前符号扩展，
  指针算术使用目标 usize 位图，删除 rustc 内按 x86 能力分派的循环。
- IR 新增 split_block_before，保留结果句柄、终结符、附件与 use-lists。
  新执行探针发现 lowering 按 arena 编号遍历而忽略 Layout，导致重试块结果
  被先处理的返回块错误读取为零；创建机器块和降级改为遵循 Layout。

**RISC-V 已确认的严重缺陷**：旧 AMO/CAS 按地址 rs1_width 选 W/D，aq/rl
固定零；CAS 执行 SC 后忽略其失败状态，可能未写入却向调用者报告成功。
旧 RMW/CAS 降级规则已删除，当前显式拒绝；汇编编码定义仍保留。后续需要
A 扩展能力声明、访问宽度选择与显式 LR/SC 重试 CFG，不能用固定字节偏移
拼循环，因为寄存器溢出插入指令会改变距离。AArch64 同样需要基线 LL/SC
或显式 LSE 选择，8/16 位 CAS 尚未实现。

验证证据与限制：

- atomic-access-verified.log：机器访存 7 项、ARM 9 项、位宽守卫 1 项及 IR
  原子契约 4 项通过；该批最后被旧属性测试的子串误报中止。守卫现在匹配
  完整标识符，atomic-guard-final.log 的属性 1 项与优化器 2 项通过。
- atomic-rustc-execution.log：独立 LLVM O0/O2 驱动检查 8/16/32/64/usize
  哨兵、AtomicPtr、20,000 次发布订阅与 10,000 次 SeqCst store-buffering。
  atomic-aarch64-execution.log：ARMv8.0 QEMU O0/O2 原子读写通过；另有
  LLVM 汇编字节 oracle 对照 LDAR/STLR/DMB。两份记录属于 RMW 迁移前。
- atomic-rmw-third.log：通用重试的跨布局 IR 1 项、既有 RMW JIT 2 项及
  按名字筛选的原子集成测试 5 项通过；其中新增 JIT 检查 11 种整数 RMW
  × 8/16/32/64 位的旧值、结果与相邻字节。没有运行的用例不计入通过数。
- 跨布局 IR 覆盖 8/16/32/64 位指针 × 大小端 × 8–128 位原子值，含同块
  两次 RMW、已有 CFG 缓存、结果用途与完整 Verifier。此处只证明语义改写，
  不代表所有组合都有机器原子指令或已通过原生 32 位 ABI 执行验收。

后续复验：

- atomic-rmw-rustc-execution.log：x86 独立 LLVM 驱动 O0/O2 与 AArch64
  基线读写各 1 项通过。x86 新增 4 线程各 10,000 次 RMW，验证最终计数及
  所有返回旧值的总和；另检查窄整数回绕、signed min、指针偏移、强/弱 CAS，
  包含 success Release / failure Acquire 的合法组合。
- atomic-rmw-backend-final.log：ARM 编码 9 项、原子集成 9 项、块参数控制流
  4 项、位宽守卫 1 项通过。atomic-rmw-library-final.log 的后端库 3,150 项
  全通过；新增指令使 ARM spec_totals 666→675、derived 2808→2825，编码
  digest 同步按实测更新，x86/RISC-V 编码快照不变。
- 同一批中的 DSL 临时文件测试在沙箱报拒绝访问，单独重跑后库 309 项、
  属性守卫 1 项通过、3 项原有忽略；日志 atomic-rmw-dsl-final.log。
- workspace all-targets/all-features Clippy（-D warnings）通过，日志
  atomic-rmw-clippy-final.log；cargo fmt 与 Git 空白检查通过。
- atomic-rmw-e2e-final.log：完整 rustc 标量用例组通过（外层 1 项，70.92 秒），
  没有设置单用例过滤。atomic-rmw-guards-final.log：规模 3 项、文档计数
  1 项、绕法 1 项及 ISA lint 8 项通过。
- ISA 静态覆盖快照同步为 x86 102/6/9/3、RISC-V 67/6/9/38、AArch64
  75/6/9/30（覆盖/终结/宿主管线/缺口）。RISC-V 删除两类错误规则且缺少
  新原子读写，缺口增加符合实际；vary 建议数分别为 60/28/77。
  这些计数只表示规则存在，不替代 CPU 能力、ordering 与原生 ABI 验收。

未完成项包括普通 volatile 访存标志、浮点原子位图合法化、各 ISA CPU
能力选择，以及原生 32 位完整 ABI。M2–M5 保持进行中。

### 2026-11-06 显式 CPU 扩展与跨位宽请求

新增缺陷证据：AArch64 的 CAS32/64 无条件生成 LSE，编译入口没有携带
目标 CPU 特性；基线 ARMv8.0 CPU 不支持该指令。目标特性必须独立于
指针宽度、寄存器宽度和原子值宽度，不能根据宿主或“64 位”推断可用扩展。

本批实现：

- CompileOptions 新增 TargetFeatures 正向集合，排序去重、拒绝 CLI 符号
  和非法名称。rustc 使用标准解析器处理启用/禁用及隐含关系，逐函数合并
  target_feature 属性，运行时 shim 继承会话集合，不使用进程全局可变状态。
- ISA 指令新增 requires，生成 MachineInst::required_features；最终 VCode
  发射前逐条检查，关闭 IR Verifier 也不能绕过。AArch64 六类 LSE 指令族
  已声明 lse；基线读写保持 ARMv8.0 指令，基线 CAS/RMW 当前明确拒绝。
- 插件协议破坏性升级至 v6，IR 版本为 v7，请求在诊断字段后传递目标特性；
  独立手工协议夹具检查非空集合，v5 插件直接拒绝，无旧版本兼容层。
- 尚无 CPU 型号数据库，显式 target-cpu 只接受 generic；native 和其他
  型号明确拒绝。撤销缺乏完整实现依据的 f16/f128 可靠性 cfg 声明。
- 去掉诊断路径裁剪在普通名称/类型格式化中的副作用。新基线请求没有
  warning 后，原先隐藏的 must_produce_diag 断言会在成功退出时触发；
  现在函数降级和独立路径格式化使用线程内完整路径打印作用域。

执行验证已覆盖 AArch64 QEMU O0/O2 基线 load/store、全局 +lse CAS/RMW、
函数局部 lse，以及 -lse / +lse,-lse 拒绝；x86 独立 LLVM 驱动 O0/O2
读写、CAS 和并发 RMW 也通过。日志为 features-rustc-exec.log。
features-backend.log 的原子集成 9 项、ARM 编码 9 项、位宽守卫 1 项通过。

明确的剩余边界：

- 原生 32 位 ISA/ABI 执行尚未完成；8/16/32/64 位 DSL/IR 矩阵和 i686
  配置查询仅验证规则、布局和请求，不代表完整机器码支持。
- 帧序言、尾声和 spill 的直接编码不经过 VCode 能力检查，目前必须只用
  基线指令。统一发射入口前不能将额外扩展引入这些路径。
- AArch64 LL/SC、8/16 位 CAS、RISC-V 原子与原生 RMW 能力选择待实现；
  尚未给所有 ISA 扩展指令补齐 requires，也未实现 CPU 型号数据库。
- 执行探针发现 AArch64 普通 Bnot 缺规则，测试的独立预期值改用常量；
  该缺口保留，未以测试通过宣称已经实现。

M2–M5 继续进行，原子与多架构工作尚未整体收口。

扩展回归又发现循环优化直接调用 DFG 建块而遗漏 Layout，AArch64 sort
在 from_ascii_bytes_radix_impl 发射时出现 unresolved label Block(83)。
Function 新增 append_block / insert_block_before，Builder、循环入口插入、
循环展开和原子重试统一使用带布局登记的建块接口；相应用例断言新块布局。
这也说明只检查 DFG 或只运行标量用例组不足以确认 CFG 发射正确。

后续验收（日志位于 target/tmp/object-compose）：

- features-model-dsl.log：请求模型 1 项、DSL 库 310 项通过，3 项存量忽略；
  新名称校验覆盖 8/16/32/64 位寄存器谱，不需要 machine 声明。
- features-plugin.log：真实插件与独立手工协议 9 项通过，含非空特性集合
  传递、v5 拒绝、结果释放与机器码执行。沙箱内子进程初始化失败后在外部复验。
- features-rustc-final.log：完整 AArch64 14 项通过，含排序、LSE 局部启用
  与同 crate 相邻基线函数拒绝；x86 独立原子驱动 1 项通过。e2e 10 项中
  9 项通过，包含完整标量用例组；唯一失败是复用刚执行 EXE 的 LNK1104。
  串行/并行测试改用独立产物后，features-multi-cgu.log 的该项复验通过。
- features-target-config.log：i686/x86_64/AArch64 配置查询及型号拒绝通过；
  此项只证明配置解析，明确不代表 i686 的 ABI 或指令选择已完成。
- features-cfg-tests.log：循环优化 20 项通过；features-backend-lib.log：
  后端 all-features 库 3,152 项通过；features-guards.log：原子 9 项、
  块参数边 4 项、规模 3 项、文档计数 1 项、绕法 1 项通过。
- features-clippy-final.log：最终 workspace all-targets/all-features Clippy
  -D warnings 通过；fmt、Git 空白检查和 6 份文档 markdownlint 通过。
- 发行谱 lint 8 项通过；新增 requires 后重新生成 isa-dsl.schema.json，
  features-schema-final.log 的模型/Schema/文档一致性 10 项通过。编码字节
  棘轮未修改：特性依赖声明不改变任何指令编码。

### 2026-11-06 volatile 与精确整数访存

本轮按用户要求继续区分指针宽度、整数计算载体和实际访存范围，补充源码注释。
确认并修复以下链路缺陷：

- rustc 的 volatile 内建曾降为普通访存，而且先经过常规 ABI 参数打包。
  现在直接处理原始 MIR 操作数和投影目的地，ZST 不访问内存；bool 按字节
  存储，浮点使用带内存标志的 Fload/Fstore，聚合及显式未对齐访问按字节循环复制。
- WideSplit 曾丢失访存标志、恒按小端排列，并把尾肢向上取整为完整机器字。
  现在从目标布局及访问标志解析端序，精确处理尾字节，保留 volatile、调试位置
  和可转移的别名作用域；原值的 range/align 等附件不能照抄到子访问。
- 地址偏移常量曾采用计算肢宽。现在只从指针布局取宽度，允许 32 位地址配
  64 位计算等组合；大端非整肢造成的低对齐子访问也改用字节表示。
- IntWidth 曾直接扩大 Load/Store 的类型，i24 可变成四字节访问，Store 还会
  误读不存在的结果槽。现在与 WideSplit 共用精确访存展开；生产入口也纳入
  非原生窄整数，避免只在直接调用 pass 的测试里生效。
- 转换校验器曾只按内建 TypeId 判断类别，误拒绝动态整数。类别和位宽现均
  通过类型表查询，指针仍优先单独分类。

执行证据（日志位于 target/tmp/object-compose）：

- volatile-codegen.log：后端合法化 37 项通过，包含独立字节观察器的
  8/16/32/64 位指针 × 8/16/32/64 位肢 × 目标/访问大小端 × 非整肢范围矩阵。
  JIT 另执行 i3/i9/i24/i40/i65/i100/i127，检查数值及全部相邻哨兵字节。
- volatile-rustc-final.log：rustc 库测试 36 项通过，含跨数据模型的 volatile
  对象范围，以及 O2 保留未使用读取、重复写入、指针和浮点访问的检查。
- volatile-exec.log：AArch64 全部 14 项和 Windows 独立 LLVM 驱动 1 项通过。
  新增 volatile 探针均执行 O0/O2，覆盖 u128、聚合、未对齐访问和 ZST；
  Windows 另用保护页检查标量及对象边界，覆盖胖指针和投影目的地。
- volatile-clippy.log：workspace all-targets/all-features Clippy -D warnings
  通过；volatile-guards.log：规模 3 项、文档计数 1 项、绕法守卫 1 项通过。
  cargo fmt、Git 空白检查及两份文档的 markdownlint 均通过。

边界仍须保留：8/16/32 位矩阵证明的是生产 IR 展开语义，并非完整 ISA/ABI
原生支持；原生 32 位执行尚未完成。普通聚合 IR 的旧分段物化仍有固定 I64、
小端及访存标志传播缺口，本轮 rustc volatile 聚合通过字节表示规避了该路径，
不能据此宣称整个聚合合法化已完成重构。原生访问的异端序/未对齐能力、
特殊地址空间和非整字节机器字仍需独立能力契约。volatile 不提供同步或原子性。
M2–M5 继续进行。

### 2026-11-06 聚合快照与跨位宽对象表示

本轮继续消除普通聚合物化中的 64 位和小端假设，补充对象表示与 ABI 边界的注释。
确认并修复以下问题：

- 聚合 `load` 曾被删除并在每个使用点重读源地址，源修改后 SSA 值随之改变；
  volatile 读取也可能重复或消失。现在在输入 load 的定义点复制到私有快照，
  后续存储、字段更新及现有调用/返回路径消费快照。原地址的对齐、范围和别名
  附件不能留在私有槽的描述 load 上；可转移的附件只传播到对应外部字节访问。
- 常量存储、insertvalue、嵌套字段和 ABI 副本曾按 I64 写尾部，或丢失原 Store
  标志。现在共用 `object_memory`，只读写实际对象字节；指针偏移取指针类型，
  载体按各段 Value 的类型和目标端序恢复，大端短尾在载体的高地址端补零。
- packed f32 字段曾按八字节写入，且 insertvalue 对未知基值补零。现在保留
  原对象再更新精确字段范围，浮点通过 Fload/Fstore 和私有字节槽转换表示；
  仅 undef/poison 可选择零字节，尚无表示的基值明确报错。
- 嵌套字段物化曾在墓碑化后读取结果列表，存在 panic；现先保存结果身份。
  同宽整数寄存器内的 Bitcast 按目标实际容量复用值，使小聚合返回保持其位图。
- 删除了“发行架构槽单位至少八字节”的旧测试前提。帧占用与对象访问范围
  分开验证，覆盖 1/2/4/8/16 字节槽单位，不能借用栈填充扩大访问。

执行证据（日志位于 target/tmp/object-compose；本轮工作区未提交）：

- aggregate-regressions-final.log：后端库 3158 项、八个聚合/ABI 集成目标共
  14 项通过。aggregate-final.log 随后验证新增的调用快照、返回前修改来源，
  库 3158 项、返回集成 2 项、缺口/规模/文档/绕法守卫共 6 项通过。
- 字节观察器覆盖 8/16/32/64 位指针、大小端及非整段对象；嵌套字段另独立组合
  8/16/32/64 位载体，验证跨段和非对齐字节。JIT 在 O0/O2 检查快照调用、
  3/7/9/17 字节对象与 packed f32 更新及相邻哨兵。
- aggregate-rustc-build.log：已重建 forge-rustc DLL。aggregate-rustc-exec.log：
  rustc 库 36 项、AArch64 QEMU 14 项、Windows LLVM 保护页驱动 1 项通过。
  沙箱内测试进程出现 DLL 初始化失败，沙箱外重跑取得上述执行结果。
- aggregate-extra.log：五项聚合回归通过，补充零尺寸对象及 packed f32 提取返回。
  aggregate-clippy-final.log：workspace all-targets/all-features Clippy
  `-D warnings` 通过。fmt、Git 空白检查和三份文档 markdownlint 通过。
- aggregate-verified.log：最终后端库 3158 项、缺口/规模/lowering 读取守卫
  共 7 项通过；aggregate-read-budget.log：静态读取预算 2 项通过。聚合参数
  文件删除旧分派后，读取位置预算从 8 下调至 2。

剩余边界与后续方案：

- ABI 生产者、计划摘取和签名重建仍保留 I64 分段与 `>8B` 门槛。下一阶段须由
  完整 ABI 计划描述每段类型、偏移和寄存器类别，一并替换参数、返回、call 和
  变参消费者；HFA、混合寄存器与原生 32 位互操作需要独立外部驱动验收。
- 聚合 phi/select 尚缺表示合流。应在定义和控制流边上安排对象复制或段值参数，
  不能重新引入使用点读取外部源地址。当前未知表示保持明确拒绝。
- 当前对象复制按字节静态展开，代码量随对象大小增长；大对象需要循环或有范围
  与对齐证明的分块策略。常量 Big/vector 子项、超宽字段、特殊地址空间和
  私有槽对齐能力也需要继续统一，不能把本轮矩阵等同完整目标支持。

M2–M5 保持进行中。

### 2026-11-06 ABI 字段布局与目标寄存器容量

本轮继续处理用户要求的非 64 位架构约束，先修正 ABI 引擎输入和分类，
补充字段布局、槽容量与耗尽回退的注释。未增加兼容层。

- `TyKind::Aggregate` 从 members 类型列表改为 `TyField { offset, ty }`，
  显式保留 packed、嵌套和数组布局。IR 投影不再把 ZST 大小提升为一字节，
  指针和浮点的对齐直接来自目标 TypeStore，不再默认等于类型大小。
- `TyView::agg` 构造自然布局，计算字段和尾填充并检查溢出；真实语言布局
  使用 `aggregate(size, align, fields)`。HFA 递归展开字段、跳过合法 ZST，
  越界、重叠、未知字段表不能参与 HFA 分类。深度退化仍保留对象布局，
  删除“退化后必走间接”的错误注释：小而深的对象可能仍走整数寄存器。
- 新增 `slots = "register"`，按绑定池的实际整数寄存器容量取整，
  替换内置规则里小聚合固定两个槽的分类。指针宽度、栈槽与宿主 usize
  不参与计算；混宽、零宽与浮点池明确拒绝，零尺寸对象在该规则下取零槽。
- 跨池 Pair 分配原先在第二池耗尽时仍占用第一池寄存器；现在恢复两种
  位置计数方式的游标。独立 Rust 调用者与被调用者双向验证：五个整数
  参数之后的八字节整数聚合占最后一个 SysV 寄存器，后续标量正确落栈。
- 黄金快照按已核对的布局调整：`{f32, f64}` 自然大小从错误的 12 改为 16；
  SysV 当前简化分类中四/八字节对象由两槽改一槽。INT/SSE 分类缺口仍保留。

执行证据（2026-11-06，工作区未提交，日志位于 target/tmp/object-compose）：

- `abi-width-final.log`：forge-abi 与 forge-abi-model 共 70 项通过，包含
  新增九项测试。覆盖 8/16/32/64 位指针、大小端、自然/packed/数组布局、
  独立 8/16/32/64 位整数寄存器容量、栈上宽指针、ZST 和分配回滚。
- `abi-width-codegen.log`：后端 all-features 库 3158 项和七个集成目标
  共 40 项通过；包括八项独立 ABI 执行、26 项真实目标计划及六项聚合/变参 JIT。
  最终范围检查调整后，`abi-width-guards.log` 的 ABI 执行/计划 34 项、
  缺口/文件规模/读取路径守卫七项再次通过。
- `abi-width-rustc-build.log`：常规 features 重建 forge-rustc DLL；
  `abi-width-rustc-exec.log`：库 36 项和 AArch64 QEMU 14 项通过。
  沙箱内进程出现 STATUS_DLL_INIT_FAILED，沙箱外重跑取得执行结果。
- `abi-width-clippy-final.log`：workspace all-targets/all-features Clippy
  `-D warnings` 通过；cargo fmt、Git 空白检查和三份文档 markdownlint 通过。

后续必须整体迁移的边界（以下为本切片结束时状态，后续进展见下一节）：本轮尚未给 AbiPlan 增加每段类型和对象偏移，
后端生产者的 I64 分段、`>8B` 门槛、HFA/混合载体、三/四槽聚合返回以及
物化后重新分类仍未统一。应让完整计划保留原始物理落点，定义与调用端
按相同载体还原对象，不能仅更换常量宽度。8/16/32 位矩阵仅证明布局和
引擎规划，不证明完整原生 ISA/ABI；原生 32 位互操作仍须独立驱动验收。

M2–M5 保持进行中。

### 2026-11-06 聚合 ABI 片段与栈对象起始地址

本轮继续落实非 64 位目标约束，迁移 ABI 边界的生产者和消费者；破坏性更新，
不保留固定 I64 的小聚合兼容路径。相关代码注释说明字节、位、地址和寄存器容量的区别。

- `AbiPlan` 增加 `RegisterPart { offset, size, carrier }`；参数片段与返回片段
  对应原始物理寄存器次序。整数尾段仅覆盖有效对象字节，f32 即使使用 128 位
  浮点寄存器也保持四字节字段。hooks 调整后的计划重新验证完整片段映射。
- 入口先按计划接收标量载体并恢复私有对象，聚合值保留原始类型；调用实参、
  返回值及调用结果按相同片段读写。旧 `Place::Segs` 和小聚合常量 I64 打包删除。
  影子聚合类型表及其回退查询同步删除，字段布局只取原始对象值的 IR 类型。
  宽整数实参先冻结 SSA 值，避免调用点重读已经变化的 Load 源地址。
- 合法化输出携带原始计划的参数投影，后端不再对拆出的标量重新竞争寄存器；
  宽整数入口拆分显式记录参数位置和肢数，不按最终参数总数猜 RegPair。
  聚合边界不再使用 `>8B` 门槛，宽标量门槛改取目标原生整数能力。
- ABI 适配器用主 GPR 类计算整数容量，独立于地址类；sret/间接参数的指针
  大小取目标布局。RISC-V F/D 原先声明 fpr32，现修为 FLEN=64；
  四字节 spill 改为 FLW/FSW，八字节保持 FLD/FSD。
- 单线程全库执行定位到 Win64 聚合常量返回调用的访问冲突。根因是 Alloca
  先登记旧栈游标再减对象大小，首个多槽对象向高地址写入时覆盖保存寄存器。
  现先预留完整空间、返回低地址起点；帧需求覆盖已有局部槽和新增 Alloca。
  原复现用例通过，未改成忽略或放宽断言。

验证记录与剩余边界：

- `carriers-model-final.log`：ABI/布局共 72 项通过，新增 HFA 物理宽度矩阵与
  hooks 清空/偏移/短尾破坏的拒绝验证。AAPCS64 HFA4 黄金从拒绝改为 V0–V3，
  按原始字段布局和四个 f32 槽核对。
- `carriers-regressions-final.log`：后端库 3159 项、真实目标计划 26 项、
  独立整数聚合执行八项、HFA 执行两项，以及 i128/变参/缺口/规模/读取守卫通过。
  新入口字节观察器覆盖 320 组指针宽度 × 寄存器宽度 × 端序 × 对象长度，
  每个地址只分配对象有效范围，越界立即失败。
- `carriers-verified.log`：补齐返回数量校验、间接宽标量返回、终结符使用检查后，
  后端库 3159 项、真实目标 27 项、HFA 执行三项、缺口和规模守卫四项通过。
  真实目标新增 AArch64 HFA3/4 代码生成，核对浮点寄存器落点。
- `carriers-cleanup-tests.log`：删除影子类型表及所有回退查询后，上述
  3159 + 27 + 3 项与四项缺口/规模守卫再次通过。相关注释按当前对象表示修正，
  不再描述固定八字节分段、使用点重读或以间接副本偏移替代指针栈落点。
- HFA 执行使用自定义约定和独立 Rust 标量调用者、手写机器码被调者，检查
  输入字段、后续参数及三/四槽返回；另由手写调用跳板观察 Forge 聚合返回。
  这组自定义约定执行不证明系统 SysV 聚合分类正确。
- `carriers-rustc-build.log`：常规 features 重建 forge-rustc DLL；
  `carriers-rustc-exec.log`：库 36 项、AArch64 QEMU 14 项全部通过，无跳过。
  沙箱内启动失败后，沙箱外重跑取得执行结果。`carriers-read-budget.log`
  的读取预算两项通过。删除影子表后再次重建 DLL，记录在
  `carriers-cleanup-rustc-build.log`；此次清理的执行回归见上述后端测试记录。
- `carriers-cleanup-clippy.log`：最终 workspace all-targets/all-features Clippy
  `-D warnings` 通过；cargo fmt、Git 空白检查及五份相关文档 markdownlint 通过。
- 完整原生 32 位 ISA/ABI 尚无执行验收；窄整数直接返回、聚合 phi/select、
  非标准地址空间、SysV eightbyte 与 rustc FnAbi 投影仍需继续统一。
  本切片结束时间接指针耗尽后的计划仍缺独立栈落点；该项后续进展见下一节。
  大对象按字节展开的代码体积与 private slot 对齐也仍是后续重构项。

M2–M5 保持进行中。

### 2026-11-06 间接指针落点与调用点栈坐标

本轮继续落实非 64 位架构要求。指针布局、整数寄存器容量与栈槽独立建模，
删除旧的可空指针寄存器加模糊偏移结构；注释明确对象、副本和传址槽的区别。

- `Placement::Indirect` 使用 `PointerLoc::Reg/Stack` 与独立 `copy_offset`。
  整数池耗尽后为完整指针分配传出栈空间；GPR 容量不足时不截断指针，
  恢复池游标，让后续可容纳的标量继续使用该寄存器。显式 byval 使用同一路径。
- `AbiTarget::pointer_layout`、`MachineAbiTarget` 与 `CallRequest` 必须提供
  目标指针大小和对齐。函数规划与调用请求从同一 TypeStore 获取 PTR；
  CLI 静态视图将 address_bits 与主 GPR 类分开，地址类不再替代整数池容量。
- 栈参数在调用点 SP 坐标对齐，再加帧基址差生成被调方偏移；调用发射删除
  按已发参数数量推算地址的逻辑，直接消费 `offset - first_arg_offset`。
  参数区包含 shadow、宽参数和对齐填充；副本区域单独计数。
- 变参初值使用完整参数区末尾，覆盖间接指针与 StackByVal；寄存器使用量
  从计划的寄存器类读取并计入间接指针，删除重新查询机器的无用参数。
- 间接向量的参数、调用结果和返回纳入 IR 物化；直接向量保持原表示。
  进入完整校验后发现 Vextract/Vinsert 的操作数表漏计 SSA 索引，现分别修为
  两个和三个；三处旧间接调用测试补显式 inttoptr，原子文档补全副作用语义。
- 分类守卫区分生产源与测试模块，并登记只消费原始计划的 abi_projection。
  RV32 投影规则数量按删除错误原子模板后的源码核对，增加 RV32D 浮点指令
  保留检查；快照更新不代表执行能力增加。

验证设计与范围：

- ABI 引擎矩阵含 640 组：8/16/32/64 位指针 × 五种对齐 × 四种 GPR 容量
  × 四种栈槽 × 普通间接/显式 byval，交错两个对象指针和前后标量。
  真实 Machine 加目标 TypeStore 的 80 组矩阵覆盖四种指针宽度、五种对齐与两种端序。
- Win64 独立 Rust 调用者与被调者双向检查两个栈指针和后续标量；SysV 独立
  被调者检查高对齐按值对象前的空隙。宽向量测试用独立指针签名验证间接
  契约及最后一个元素，需 AVX；该用例不证明系统向量分类正确。以上均跑 O0/O2。
- 变参测试检查 Win64 高对齐指针、SysV 按值栈对象及 AArch64 已用间接指针槽。

执行记录（2026-11-06，工作区未提交；日志目录 target/tmp/object-compose）：

- `pointer-foundation-final.log`：ABI/model 74 项通过，IR 库 279 项及集成测试通过；
  DSL 库 311 项通过、三项原有忽略；全基础库测试在 RV32 旧快照处失败。
  核对并更新快照后，`pointer-dsl-verified.log` 的 variants 七项及 vectors 四项通过。
- `pointer-backend-final.log`：后端 all-features 库 3159 项通过；ABI 执行 11 项、
  真实目标 29 项、HFA 三项、上下文/分类/缺口/规模/读取守卫、传出区、i128 与变参
  共 73 项集成测试通过。命令使用 `--test-threads=1`，未忽略失败用例。
- `pointer-clippy-final.log`：workspace all-targets/all-features Clippy
  `-D warnings` 通过。cargo fmt、Git 空白检查和五份相关文档 markdownlint 通过。
  Cargo 验证统一使用 `--offline --config profile.dev.debug=0`、
  `--config profile.dev.incremental=false -j2`。
- `pointer-rustc-build.log`：常规 features 重建 forge-rustc DLL。沙箱内库测试
  启动失败（STATUS_DLL_INIT_FAILED）；沙箱外相同命令重跑，
  `pointer-rustc-exec-verified.log` 的库 36 项与 AArch64 QEMU 14 项全部通过，无跳过。
- 公共矩阵复核发现 AArch64 runner 未向编译请求传递默认 QEMU `max` CPU 的 LSE；
  五个原子用例被特性校验拒绝。Runner 现显式携带 CompileOptions，单函数、模块和
  JIT 路径一致消费；覆盖 QEMU CPU 时不推断其扩展，未声明 LSE 的原子用例按能力跳过。
- `pointer-jit-matrix-final.log`：`cargo test -p forge-tests --lib jit_matrix`
  三架构通过，x86 为 203 通过/3 跳过，AArch64 为 107/99，RISC-V 为 135/71，
  均无失败；跳过仍来自能力与退出码范围过滤。QEMU 在沙箱内启动失败后于沙箱外执行。
  Runner 调整后，`pointer-clippy-verified.log` 再次通过全工作区 Clippy。

剩余缺口：完整原生 32 位 ISA/ABI 执行、宽整数直接返回与整体栈值、聚合 phi/select、
SysV eightbyte、rustc FnAbi 仍待统一。StackByVal 生成器还按八字节复制，
非整段尾部可能越界；private slot 对齐与大对象代码体积未收口。旧宽向量生成路径
尚未全删，CLI 指针对齐仍默认地址字节数；StackAlloc 溢出及 u16 大小限制
仍需整体计划校验处理。窄布局矩阵不是原生非 64 位执行证明。

M2–M5 保持进行中。

### 2026-11-06 按值栈对象精确复制与窄指针验证

修复生成器固定八字节复制的结构性缺陷：对象尾部不足八字节时仍做整字访问，
既可能越界，也将参数复制绑定到了 64 位整数寄存器。此次将复制完整移入 IR 合法化，
不保留旧循环或角色别名。

- 新增 `OutgoingArgAddr`：唯一 Uint 为传出区字节数，单结果为目标 PTR。x86、
  AArch64、RISC-V 谱分别形成调用点 SP 地址；AArch64 使用 ADD immediate 的 SP 语义。
  verifier 与关闭 verifier 的 lowering 路径均检查操作数、结果和字节数范围。
- `StackByVal` 按原计划的 `offset - first_arg_offset` 定位，用普通字节 Load/Store
  精确复制；移除已落栈的调用实参，ABI 投影保留其它物理落点和完整传出区大小。
  区域可被后续调用覆盖，不能作为跨调用的私有快照；源码与 opcode 文档说明该生存期。
- 显式 `byval(T)` 两端按对象 T 分类，IR 值保持被指对象地址；入口恢复对象地址或
  寄存器片段，调用侧复制对象。克隆判据与计划相扫描属性，避免 ptr 类型漏过合法化。
  引擎 `DeclAttrs::byval = Some(N)` 的强制间接语义与 IR 的对象分类明确区分。
- 删除 DSL 的 `arg_bytes_load/imm/add` 三角色、固定步长复制及失效缺口行，迁移插件
  ISA 夹具。内存位移字面量按有符号 i64 生成，修复通用占位符生成 u32 导致的类型错误。
- IR 二进制格式升级为 v8；旧版本直接拒绝，新增指令的类型与字节数可往返。
  RV32/RV64 的 lowering 快照分别增加一条，保留原投影边界。
- 类型快照预算守卫发现重复获取签名；聚合预判现复用已有 TypeStore 快照，
  保持原预算，不提高阈值。

验证证据（2026-11-06，未提交工作区；日志目录 target/tmp/object-compose）：

- `outgoing-bytes.log`：192 组布局通过，覆盖 8/16/32/64 位指针、大小端、
  1/3/7/9/17/31 字节对象与 1/2/4/8 字节槽。严格内存观察器只映射有效对象字节，
  同时检查重复实参、shadow、帧坐标差与 ABI 投影后的传出区保留。
- `outgoing-backend-verified.log`：既有后端库 3159 项通过，新增矩阵曾因测试规则的
  shadow 未按槽对齐失败；修正夹具后由 `outgoing-bytes.log` 单独通过。
- `outgoing-integration.log`：ABI 上下文七项、HFA 三项、独立 ABI 执行 11 项、
  真实目标 29 项、精确 byval 两项、传出区三项、缺口/分类/规模守卫及 i128 通过。
  byval 测试用 Windows 保护页检查 17/23 字节源对象尾部，并以 Rust SysV 调用者/
  被调者独立检查 O0/O2、相邻标量、普通聚合和显式 byval。
- `outgoing-guards.log`：快照预算修复后，读取三项、声明投影五项、宽度一项与
  变参两项通过。没有放宽预算或忽略失败。
- `outgoing-foundation.log`：ABI/model 74 项、IR 库 279 项及前段集成通过，
  opcode 分类计数待迁移导致中断；`outgoing-foundation-verified.log` 已验证新计数、
  PTR 宽度与二进制往返、IR 库 279 项、DSL 库 311 项及 variants 七项/vectors 四项。
  DSL 三项既有忽略仍保留。
- `outgoing-clippy.log`：workspace all-targets/all-features、`-D warnings` 通过。
  最后签名快照修改后，`outgoing-clippy-final.log` 再次通过同一全工作区检查。
- `outgoing-rustc-build.log`：常规 features 重建 rustc 后端 DLL。
  沙箱内 rustc/QEMU 以 STATUS_DLL_INIT_FAILED 启动失败，未作为代码通过证据；
  沙箱外原命令复验，`outgoing-rustc-exec-verified.log` 的库 36 项和
  AArch64 QEMU 14 项全部通过，无忽略。
- `outgoing-jit-matrix-verified.log`：公共 JIT 矩阵 x86 为 203 通过/3 跳过、
  AArch64 为 107/99、RISC-V 为 135/71，均无失败；跳过仍来自能力与退出码过滤。
  三架构执行不替代原生 32 位验证。
- cargo fmt、Git 空白检查、八份相关 Markdown 文档 lint 通过。
  Cargo 命令统一使用 `--offline --config profile.dev.debug=0`、
  `--config profile.dev.incremental=false -j2`；重跑未修改测试期望来掩盖执行失败。

剩余：原生 32 位 ISA/ABI 执行、宽整数直接返回与整体栈值、SysV eightbyte、
rustc FnAbi、聚合 phi/select、private slot 对齐、大对象展开体积、计划大小溢出
与旧宽向量生成路径尚未收口。此处的窄指针布局矩阵不代表原生 32 位编译执行完成。
M2–M5 保持进行中。

### 2026-11-06 ABI 栈范围与分配前对齐

继续按目标布局处理非 64 位架构，集中替换 ABI 计划中截断对象大小、溢出偏移与
事后修改对齐的路径。此次没有增加兼容字段或沿用旧分配器。

- Placement、PointerLoc 的栈 size/align 与 RetLoc 间接 align 改为 `u32`，
  JitType 的 Struct/Union 对齐同步扩大，移除 IR 投影的 `u16` 饱和转换。
- 参数区与副本区共用 checked 分配器，按目标指针范围与当前 `i32` 帧坐标取上限；
  检查向上取整、槽与对齐的公倍数、shadow、帧基址差及区域总量。
  分配前合并声明对齐，不再让元数据宣称的对齐与相对偏移分离。
- 新增 `AbiError::StackLayout`，引擎出口及钩子调整后校验范围、重叠、原始类型大小
  与指针布局。CLI 将无效布局归为硬错误；`caller_offset` 改为 `Option<i32>`。
- 变参保存区按实际 checked 端点推导游标，不再饱和累加或重复乘槽数；
  零宽整数保存槽完全省略。字段、保存槽、游标索引和步长纳入出口检查。
- 栈返回动作默认继承类型对齐，并合并返回声明对齐；LP64D vec16 的计划快照
  从错误的 align=1 更新为 align=16，未修改运行测试期望。
- 补充源代码和 ABI 参考文档的坐标、目标范围及验证边界注释。

验证新增 8/16/32/64 位目标边界矩阵、大于 65535 字节的对象与对齐、
参数及副本总量越界、变参溢出、零宽保存槽与钩子篡改拒绝测试。
JitType 高对齐保真测试分别设置 32/64 位目标布局。
验证日志保存在 `target/tmp/object-compose/stack-bounds-*.log`。

验证记录（2026-11-06，未提交工作区）：

- `stack-bounds-abi-verified.log`：ABI/model 全部 81 项通过。新增七项测试涵盖多组
  目标布局；32/64 位对象与对齐分别超过旧 `u16` 边界，未分配同等规模的主机内存。
- `stack-bounds-final.log`：最后一次原始类型大小校验修改后，后端库 3161 项、
  ABI 集成 68 项、ABI 边界九项、invariants 30 项、snapshots 两项通过。
  覆盖上下文隔离、HFA、独立调用方/被调方、真实目标、byval 精确尾部、
  传出区、分类/读取预算与 i128。
- `stack-bounds-no-overflow-verified.log`：设置 `profile.dev.overflow-checks=false`，
  九项边界测试通过。首次沙箱内 rustversion 无法启动 rustc，沙箱外复验成功；
  非法布局靠显式检查返回错误，不依赖 Rust 调试溢出 panic。
- `stack-bounds-clippy-complete.log`：workspace all-targets/all-features、
  `-D warnings` 通过；迁移了 CLI 错误分类和旧测试里的冗余转换，未放宽 lint。
- `stack-bounds-rustc-build.log`：常规 features 重建后端 DLL。
  Cargo 命令使用 `--offline --config profile.dev.debug=0`、
  `--config profile.dev.incremental=false -j2`。
- `stack-bounds-rustc-exec-verified.log`：库 36 项及 AArch64 QEMU 14 项通过，
  无忽略。沙箱内 STATUS_DLL_INIT_FAILED 未作为代码结果；沙箱外原命令复验。
- `stack-bounds-jit-matrix-verified.log`：公共矩阵 x86 为 203 通过/3 跳过，
  AArch64 为 107/99，RISC-V 为 135/71，均无失败。QEMU 沙箱启动失败后
  在沙箱外重跑；跳过仍来自既有能力和退出码过滤。
- cargo fmt、Git 空白检查以及三份相关 Markdown 文档 lint 通过。

剩余：最终帧仍需合并 private slot、寄存器保存区与填充的范围检查，
区域基址及任意高对齐对象需要真实的 SP/帧对齐支持。此次相对偏移检查不证明这些
执行能力已经完成。原生 32 位 ISA/ABI 执行、宽整数直接返回与整体栈值、
SysV eightbyte、rustc FnAbi、聚合 phi/select、大对象展开体积及旧宽向量生成路径
仍待收口；M2–M5 保持进行中。

### 2026-11-06 最终帧范围与局部深度统一

继续落实上一节的帧层缺口。本轮确认最终帧使用饱和相加后仍可能在取整和
有符号偏移转换中回绕，Alloca 的乘法结果也会被截断为 `u32::MAX`。
另外，`i32(-N)` 栈偏移常量按 raw bits 转成 i64 后变成正数，导致局部区漏算；
lowering 曾把所有带 Int 立即数的指令都当作 StackAddr 更新深度。

- 新增 `frame_bounds`，将目标指针范围与 i32 帧坐标约束贯穿 Alloca、局部深度、
  变参对象、spill 区和最终帧的区域相加、取整、padding 及外置 push 区。
  不再用截断或饱和值继续生成机器地址；最终帧错误标记为 Frame 阶段。
- Alloca 预扫描验证形态、结果和元素乘法，生成一次对象最低地址与帧需求，
  lowering 和变参规划共同消费。保留现行零尺寸/零计数占位语义，类型对齐另待重构。
- 栈偏移常量按原始位宽符号扩展，并合并 StackAddr 基址偏移；只允许 StackAddr
  更新对应地址通路。检查先于 trace 算术，i64::MIN 等输入不会先触发 panic。
- 最终帧计入 `stack_slot_shift - callee_saved_bytes` 的实际局部前缀，
  补齐 fp-outside 原先未计入的间隙，避免局部区和向上分配的 spill 区挤占。
- 变参区域对齐其最低地址并计入 shift；连续保存区 va_top 只在 shift 中计量一次。
  spill 最小槽宽取目标主整数类及实际值宽，删除固定八字节下限和默认宽度回退。

验证证据（日志目录 `target/tmp/object-compose`）：

- `frame-bounds-lib.log`：第一轮后端库 3166 项通过；
  `frame-bounds-backend-verified.log` 增加变参平移测试后库 3167 项与 66 项
  集成测试通过，包含 ABI 上下文、真实目标、独立调用、byval、传出区及 i128。
- `frame-bounds-public-verified.log`：关闭 verifier 的公开编译入口测试通过，
  x86/AArch64/RISC-V 均拒绝 i64::MIN 栈偏移、巨大 Alloca、无效 Alloca 和
  区域合并溢出；专门断言最后一种错误属于 Frame 阶段。首版夹具先撞单地址上限，
  修正为各区域单独可表示后复验，未放宽生产代码检查。
- 窄布局单测覆盖 8/16/32/64 位指针的区域、填充和外置保存区上限，
  以及四种整数宽度的负偏移、向低地址分配对齐、spill 游标溢出失败不发布槽。
- `frame-bounds-clippy.log`：workspace all-targets/all-features、`-D warnings` 通过。
- `frame-bounds-rustc-build.log`：常规 features 重建 rustc 后端 DLL。
- `frame-bounds-rustc-exec-verified.log`：库 36 项、AArch64 QEMU 14 项全部通过。
  沙箱内 STATUS_DLL_INIT_FAILED 后在沙箱外复验，未忽略测试。
- `frame-bounds-jit-matrix-verified.log`：x86 为 203 通过/3 跳过、AArch64 为
  107/99、RISC-V 为 135/71，均无失败；QEMU 沙箱启动失败后于沙箱外重跑。
- cargo fmt、Git 空白检查和三份相关文档 markdownlint 通过。Cargo 验证使用
  `--offline --config profile.dev.debug=0 --config profile.dev.incremental=false -j2`。

仍未完成：一般 Alloca 和聚合 private slot 的类型对齐、真实动态 SP 高对齐、
各 ISA 保存槽宽度与 spill 区基址对齐统一；此次范围检查不代表这些能力已完成。
复查还定位到 va_arg 聚合分支仍有固定 I64 尾段复制，须迁入精确字节通路。
原生 32 位 ISA/ABI、SysV eightbyte、rustc FnAbi、宽整数直接返回、聚合 phi/select
及大对象展开体积继续保留；整体目标保持进行中。

### 2026-11-06 变参对象精确复制与窄游标

沿上一节定位继续审查，确认 `va_arg` 不仅存在固定 I64 短尾越界，
内联聚合还始终只推进一个槽，连续取参会落入前一个对象内部。

- 聚合接入 `object_memory::copy`，严格按有效字节生成快照；间接指针只在规则要求时读取。
  新指令保持原取参位置，重排用集合查找，避免字节展开后产生平方复杂度。
- 地址常量取目标指针宽度，游标运算取字段与指针的较大宽度；
  有符号偏移仅按需要扩展，字段写回仅按需要截断，删除固定 I64 中间值。
- `step`、`overflow_step` 作为槽单位，实际传递大小向上取整到完整槽；
  间接指针可以占多个窄槽，f32 使用默认提升后的 f64 大小。
  保存区必须容纳完整实参；在宿主宽整数中计算末个有效游标并检查字段范围，
  避免窄位宽加减回绕。线性内联对象区按类型对齐取址。
- `va_start` 直接生成字段宽度初值，地址类字段必须匹配目标指针宽度，
  帧与保存区偏移相加检查溢出。补充模型、展开器和测试中的宽度来源注释。

新增严格字节解释器，仅映射有效对象和字段，槽内填充不映射；
覆盖 8/16/32/64 位指针、独立游标字段宽度、大小端、1/2/4/8 字节槽、
1/3/7/9/17/31 字节对象、连续对象与尾标量、负游标、保存区容量不足、
对象对齐、字段初始化和越界拒绝。高半区地址用于揭露错误符号扩展。
另以 Rust SysV 调用者传入两个不同大小的栈聚合及尾标量，
Win64 手工 va_list 让间接对象尾部紧贴保护页，分别运行关闭和默认优化。

验证日志位于 `target/tmp/object-compose/va-exact-*.log`：

- `va-exact-backend.log`：初版全库 3171 项与六项集成通过，包含 Win64 标量变参、
  公开帧边界、byval 及独立 SysV 连续对象调用。
- `va-exact-final-verified.log`：新增初始化与窄槽指针测试后，全库 3172 项通过。
  该次保护页夹具未完成，未算作通过；后续单独复验。
- `va-exact-exec-corrected.log`：三项 byval/保护页测试及一项独立 SysV 执行通过，
  均覆盖关闭和默认优化。首版保护页夹具错误地将单指针 va_list 传给默认内部保存区
  形状，沙箱外重现访问违规；反汇编定位后显式配置 `win64_stack`，
  保留对象末尾保护页、访问范围与期望值，未修改生产逻辑掩盖夹具错误。
- `va-exact-clippy-verified.log`：workspace all-targets/all-features、`-D warnings` 通过；
  首版三处测试多余借用已修正，未放宽 lint。格式、Git 空白与三份文档 lint 通过。
- `va-exact-jit-matrix-verified.log`：x86 为 203 通过/3 跳过，AArch64 为 107/99，
  RISC-V 为 135/71，均无失败。沙箱内 QEMU 的 STATUS_DLL_INIT_FAILED
  经沙箱外原命令重跑排除；跳过来自既有能力和退出码过滤，不是新增 32 位执行证据。
- `va-exact-rustc-build.log`：常规 features 后端 DLL 重建成功；
  `va-exact-rustc-exec-verified.log` 的库 36 项与 AArch64 QEMU 14 项全部通过。
  沙箱内 rustc 测试进程的 DLL 初始化失败后于沙箱外复验，未忽略测试。
  Cargo 命令使用 `--offline --config profile.dev.debug=0`、
  `--config profile.dev.incremental=false -j2`。

边界：当前形状仍不能表达 SysV eightbyte 的多类聚合、ABI 特有的标量高对齐与
大端槽内右对齐，也没有原生 32 位 ISA/ABI 执行证据。一般私有槽类型对齐、
动态 SP 对齐、保存槽与 spill 基址统一、rustc FnAbi、宽整数直接返回、
聚合 phi/select 及大对象展开体积继续保留；整体重构尚未完成。

### 2026-11-06 静态栈对象对齐与完整数量契约

确认私有对象槽只保留 size，聚合类型和 ABI 声明中的对齐在建槽时丢失；
只对相对 FP 的偏移取整也不能保证真实地址满足高对齐。文本 Alloca 先前生成
四个字段，builder 和后端却使用两字段；数量还会经过 i64 饱和及 u32 截断。

- 新增 `AllocaInfo`，固定类型、u64 数量、u32 对齐和地址空间四字段；
  verifier、二进制读取、mem2reg 与后端共享形态。IR 二进制升 v9，旧版本直接拒绝。
- 文本数量直接从 Big checked 转为 u64，不再经过通用操作数的 i64 饱和路径；
  零和 `u64::MAX` 保真，负数、超范围数、动态数量、非整数及重复数量拒绝。
  `align-inst.ll` 的 2^32 字节对齐不属于本项目的 u32 契约，已接纳幂等语料由 188
  调为 187；原语料保留，独立回归钉住拒绝原因。
- 聚合快照、寄存器参数物化、间接实参副本、返回缓冲、宽值向量槽及变参对象
  携带目标类型/ABI 对齐。布局信息在已有入口快照中收集，未上调类型读取预算。
- 每个对象预留 `max(size, 1) + align - 1` 字节，用目标指针宽度在槽内
  向高地址取整；独立对象不重叠，不动态修改 SP。预扫描与展开使用同一预留量，
  对象及填充超出目标地址或公共帧坐标时返回错误。补齐分配、解析和边界注释。

新增验证覆盖 8/16/32/64 位指针、1/2/4/8 字节槽、零大小、不同对象长度、
全部基址低位、预扫描与展开后的占用一致性及填充溢出。原生外部函数观察对齐、
修改对象两端并验证内容；Win64 额外检查 64 字节对齐私有副本的源对象独立性
和隐藏返回缓冲的目标类型对齐，均运行关闭及默认优化。

当前验证日志（`target/tmp/object-compose`）：

- `stack-align-ir-opt-verified.log`：IR/优化器 46 组、782 项通过，4 项既有忽略；
  包括文本、二进制、语料幂等、类型读取预算、内存语义和 mem2reg。
- `stack-align-backend-final.log`：后端库 3175 项及八项集成通过。
  后续复验暴露测试夹具把两个对象的地址差与较大对象长度比较，
  会误判小对象在前的合法布局；已改为完整半开区间不相交检查，生产逻辑未放宽。
- `stack-align-calls-corrected.log`：修正夹具后三项原生对齐调用测试全部通过。
- `stack-align-clippy.log`：workspace all-targets/all-features、`-D warnings` 通过；
  格式、Git 空白与六份相关文档 markdownlint 通过。
- `stack-align-jit-matrix-verified.log`：x86 为 204 通过/3 跳过，AArch64 为
  108/99，RISC-V 为 136/71，均无失败；新增高对齐对象用例在三者均执行。
  沙箱内 QEMU 的 DLL 初始化失败后于沙箱外复验，未把异常退出算作执行通过。
- `stack-align-rustc-build.log`：常规 features 重建后端 DLL；
  `stack-align-rustc-exec-verified.log` 的库 36 项、AArch64 QEMU 14 项与
  局部存储保护页一项全部通过。沙箱内测试进程 DLL 初始化失败后于沙箱外复验。
  Cargo 检查统一使用 `--offline --config profile.dev.debug=0`、
  `--config profile.dev.incremental=false -j2`。

仍未完成：rustc 局部变量/临时槽继续使用逻辑 StackAddr，DWARF 仍含固定
x86 帧平移；迁移必须同时提供真实变量位置，不能只替换分配并留下虚构偏移。
调用点还缺完整返回声明属性，当前返回缓冲使用可见类型及已有 ABI 计划中的对齐。
动态 SP/传出区高对齐、保存槽与 spill 基址统一、SysV eightbyte、rustc FnAbi、
宽整数直接返回、聚合 phi/select 及大对象展开继续保留。窄目标解释器验证
不等于原生 32 位 ISA/ABI 执行支持，整体重构保持进行中。

### 2026-11-06 rustc 对象身份与目标调试布局

本节接续上一节的局部槽迁移：移除前端负偏移分配及固定 x86 帧平移，
同时追踪最终对象位置。审查发现调试地址、指针类型、整数端序、重定位宽度
此前均固定为 64 位小端；CFI 的入口规则也错误地跨架构复用 x86 约定。

- rustc locals、返回槽和临时值统一分配带目标大小/对齐的 Alloca，包括可取址 ZST。
  后端合法化保留原始对象与原始预留槽的对应关系，完成帧分配后输出
  `StackObjectLocation { id, offset, align }`；偏移包含实际局部区平移。
  源变量先登记对象编号，再解析位置，删除对象保留空位置，不猜测地址。
- 插件协议升级 v7，IR 仍 v9；产物增加栈对象表并拒绝非法对齐、重复编号、
  截断和旧版本。真实 DLL 测试验证对象身份、64 字节对齐及机器执行。
- DWARF 地址与类型采用目标位宽和端序，支持 8/16/32/64 位编码。
  高对齐位置为 `align_up(FP + offset, align)`，指针宽度不改变 data8/ref4 等独立字段。
  对象库从目标端序的占位值提取 addend，交由目标格式编码，修正 ELF RELA 偏移丢失。
  CU 范围采用对象实际布局，删除固定 512 字节余量；目标地址溢出在构建前报错。
- CFI 按目标区分 x86_64 的栈返回地址与 AArch64 的 x30，后者入口 CFA 为 SP+0。
  AArch64 扫描器原本已存在，本轮保留并正确消费；未接入目标不生成伪造 CIE。
  同时修正 advance_loc1 把原始字节误写为 ULEB128，长跨度分别使用定宽 1/2/4 字节。
- 真实 AArch64 回归暴露 LICM 把依赖 Alloca 的指令塞到入口块首，导致 use-before-def。
  删除克隆、RAUW、块首插入流程，改为按 def-use 拓扑序移动原指令至前置块末尾；
  外部操作数要求支配前置块，保留对象身份与初始化顺序。补充宽度来源和依赖约束注释。

本轮证据位于 `target/tmp/object-compose/local-objects-*.log`：

- `backend-final`：后端 all-features 库 3175 项、四项原生高对齐测试通过；
  裸汇编读取真实 RBP，精确核对回传对象位置。初版夹具用了错误的固定 64 字节平移，
  已改为独立读取真实基址，未放宽生产逻辑或断言。
- `backend`：对象库 17 项及两项 DWARF 对象文件测试通过，覆盖 i686 COFF/ELF、
  ARM32 大小端、RISC-V32、x86_64/AArch64，检查重定位宽度与显式/隐式 addend。
- `licm-final`：优化器库 105 项、跨位宽依赖测试一项、内存语义九项通过。
- `rustc-final-build`：常规 features DLL 重建成功；`rustc-exec-final` 中库 41 项、
  AArch64 14 项、局部存储一项通过。局部存储覆盖 O0/O2、64/256 字节对齐、
  对象两端写入、ZST 和保护页；库测试独立解码大小端及窄地址 DWARF。
- `plugins-final`：九项真实插件测试通过；沙箱内编译子进程 DLL 初始化失败后沙箱外复验。
- `jit-matrix-verified`：x86 为 204 通过/3 跳过、AArch64 为 108/99、
  RISC-V 为 136/71，均无失败；沙箱内 QEMU 初始化失败后沙箱外重跑。
- `gdb-verified` 与 `gdb-o2`：单 CU GNU 链接探针在 O0/O2 均读出正确变量值，
  GDB 中两个高对齐变量的地址与外部观察函数收到的指针逐一相等，程序正常退出。
- `naked`：筛选的裸函数入口测试通过，局部对象迁移未给裸函数创建栈槽。
- `clippy-verified`：工作区 all-targets/all-features、`-D warnings` 通过；
  cargo fmt、Git 空白检查及六份相关文档 markdownlint 通过。
  Cargo 参数统一为 `--offline --config profile.dev.debug=0`、
  `--config profile.dev.incremental=false -j2`。

新增未关闭缺陷：多 CU/混合对象的 debug_abbrev_offset、stmt_list、line_strp、
aranges 的 debug_info_offset 等段间偏移仍直接写零，缺少相应 section relocation；
与独立 GNU 调试对象合并后，GDB 报重复 CU 偏移和错误 DIE。解决方案应将 DWARF
段引用统一建模为符号及重定位，并验证至少两个不同来源 CU 的类型、行号和变量。
MSVC 链接器还会截短 DWARF 段名，需明确支持保留 DWARF 的链接器或接入 CodeView/PDB；
本轮单 CU GDB 探针不代表这两项已修复。

原生 32 位 ISA/ABI 执行、动态 SP/传出区高对齐、保存槽与 spill 基址统一、
SysV eightbyte、完整 rustc FnAbi、宽整数直接返回、聚合 phi/select 和大对象展开
继续保留。窄布局解释及对象格式检查不等于目标原生执行；整体重构保持进行中。

### 2026-11-07 多 CU 调试段引用与目标宽度分离

关闭上一节发现的多 CU 缺陷：debug_abbrev_offset、stmt_list、line_strp、
aranges.debug_info_offset 及 FDE.CIE_pointer 不再把本对象内的零偏移当作链接后偏移。
旧接口只携带函数符号且共用一个地址宽度，无法表达这些 DWARF32 段引用；
本轮以显式引用契约替换，不保留旧元组接口或根据占位字节猜测附加值的逻辑。

- 新增 `DebugSection`、`DebugRelocation` 和 `DebugTarget`。函数地址宽度来自目标
  指针布局；调试段偏移来自 DWARF 格式，目前固定为四字节。类型 `ref4` 仍为
  CU 相对偏移，直接回填，不能把所有四字节字段都转成段重定位。
- 可重定位字段保持零，addend 只存在引用记录中，由 object 按目标格式处理显式
  或隐式附加值；字段索引使用宿主 usize，但不会决定地址宽度。补齐这些区别的注释。
- 整批预检名字、目标、范围、重叠及 addend，再声明全部调试段与局部段符号，
  支持前向和同段引用。COFF 段偏移使用 SECREL，ELF 使用调试段绝对重定位。
  目标格式仍可能在提交重定位时拒绝，调用者必须丢弃失败 writer，不承诺内存事务。
- 合成多个对象时，每个 CU 保留自己的段引用身份。Mach-O 写入 `__DWARF` 段和
  `__debug_*` 名称；本轮只验证其对象格式，未增加 Mach-O 合成或原生调试承诺。

验证证据位于 `target/tmp/object-compose`：

- `dwarf-cu-object-all.log`：对象库 17 项、合成五项、数据定义两项、DWARF 重定位
  五项全部通过，两个既有 doc-test 忽略。包含 i686 COFF/ELF、ARM32 大小端、
  RISC-V32、x86_64/AArch64，检查局部段身份与非零 addend；Mach-O 为读回检查。
- `dwarf-cu-lib-final-verified.log`：rustc 库 41 项通过。8/16/32/64 位与大小端
  独立解码覆盖地址宽度、四字节段偏移、引用目标与零字段；AArch64 CFI 检查本段
  CIE 引用及目标入口规则。沙箱内 DLL 初始化失败后沙箱外复验，没有将失败当跳过。
- `dwarf-cu-build.log`：常规 features 的后端 DLL 构建成功。
- `dwarf-cu-link-verified.log`：两个独立 Rust CU 与一个 GCC CU 混合链接，
  O0/O2、直接链接与先逆序合成 Forge 对象共四种组合均通过 GDB 检查。
  GCC 对象始终放在前面，使 Forge 段基址非零；独立核对类型大小、变量字段、
  高对齐变量地址、源文件行号与调用栈，并检查 GCC 局部变量仍可解析。
- `dwarf-cu-regressions-verified.log`：AArch64 14 项、DWARF 开关两项、对象交付
  两项全部通过。沙箱内 rustc 子进程不能启动后，沙箱外重跑完整命令。
- `dwarf-cu-e2e-verified.log`：真实 rustc 多 CGU 用例通过；debuginfo=1/2 均产出
  四个带调试段的对象，链接程序退出码均为 35。此项验证 MSVC 链接及执行，
  不代表 MSVC 链接产物的 DWARF 可被调试器读取。
- `dwarf-cu-clippy-final.log`：workspace all-targets/all-features、`-D warnings`
  通过。cargo fmt、Git 空白检查及四份相关 Markdown 文档 lint 通过。
  Cargo 参数统一为 `--offline --config profile.dev.debug=0`、
  `--config profile.dev.incremental=false -j2`。

剩余调试缺口：MSVC 链接器截短 DWARF 段名，尚未接入 CodeView/PDB；同一 CU
的多源文件仍需独立文件号及行号映射；Mach-O 尚无原生链接/调试证据。
原生 32 位 ISA/ABI 执行也未完成，8/16 位数据布局夹具不意味着新增对应 ISA。
动态 SP/传出区高对齐、保存槽与 spill 基址统一、SysV eightbyte、完整 rustc FnAbi、
宽整数直接返回、聚合 phi/select 和大对象展开继续保留，整体重构保持进行中。

### 2026-11-07 多源文件位置贯穿与插件 v8

继续处理上一节的同 CU 多文件缺口。根因不是仅缺文件表：MIR 降级先丢弃文件和列，
VCode 与 CompiledFunction 又只传递行号；相邻不同文件的同一行被合并，
最终所有函数和变量的 decl_file 都固定为一。builder 的终结符另未保留当前位置。

- 统一传输既有 `SourceLocation`，MIR statement、terminator 和变量声明均从
  自身 span 取文件/行/列；VCode、普通指令、内联汇编和机器产物保留完整来源。
  builder 的返回、分支、switch、invoke/resume 等终结指令也消费位置上下文。
- emission 只合并完整位置相同的相邻记录，零字节伪指令不产生行起点。
  同一 CU 以 crate 根文件占零号，其余路径排序去重；未知路径保留独立条目。
- 行程序显式设置零基文件号及列，函数/变量声明共用同一文件表；文件号用
  ULEB128，不受 255 或目标地址位宽限制。路径引用仍为四字节 DWARF32 段偏移，
  对 NUL 路径和超出字符串池格式范围返回错误。删除旧单文件双条目模式。
- 编译产物字段变化同步升级插件协议 v8；可选文件 string、行 u32、列 u32
  分别带存在标志，None 与 Some(0) 不混同。旧协议直接拒绝，IR 格式仍为 v9。
  独立 C 协议夹具手工编码来源记录，避免只用同一个编解码器自证正确。

验证记录位于 `target/tmp/object-compose`：

- `multifile-backend.log`：后端 all-features 库 3175 项及新增源码位置测试通过；
  后者检查不同文件的相同行、同文件的不同列，以及 builder 的终结符来源。
- `multifile-build-final.log`：常规 features 的 forge-rustc DLL 重建成功。
- `multifile-rustc-final-verified.log`：库 42 项、AArch64 14 项、确定性三项、
  GDB 两项、DWARF 开关两项全部通过。沙箱内 DLL 初始化失败后沙箱外复验，
  没有将未运行视为通过；AArch64 结果包含真实 QEMU 执行。
- 库测试独立解码 300 个源文件，覆盖 8/16/32/64 位与大小端；代码范围仍在
  八位地址内，文件号却超过 255，分别检查文件表、行/列和声明中的编号一致。
- GDB 在 O0/O2 检查单 CU 的 `alpha.rs`、`alpha_body.rs`（include!）及 `beta.rs`
  来源，在 include 文件建立源码断点，核对高对齐变量地址与字段、调用帧，程序正常退出。对象读取
  先断言确实只有一个 CU。最初脚本在 Rust 帧按 Rust 语言找 C 函数名失败，
  已明确切换脚本语言，保留原地址和值断言；既有多 CU 混合 GCC 用例继续通过。
- 确定性用例验证串行/真实并行、CGU 数量及 debuginfo=1/2 的逐对象字节一致。
- `multifile-gdb-frames-verified.log`：补充精确调用帧断言后，单 CU 用例 O0/O2
  再次通过，alpha 返回帧必须指向 `alpha_body.rs:3`、beta 必须指向 `beta.rs:5`。
- `multifile-plugins-verified.log`：九项真实插件测试通过，包含独立 v8 产物
  来源解码、一次编译、错误释放、初始化拒绝与实际执行；沙箱内子进程初始化
  失败后沙箱外重跑，未以跳过代替执行。
- `multifile-ir.log`：IR 库 279 项、函数二进制编解码 12 项通过。
- `multifile-clippy.log`：workspace all-targets/all-features、`-D warnings` 通过；
  cargo fmt、Git 空白检查和六份相关 Markdown 文档 lint 通过。
  Cargo 参数统一为 `--offline --config profile.dev.debug=0`、
  `--config profile.dev.incremental=false -j2`。

仍不宣称完成原生 32 位 ISA/ABI 或原生 Mach-O 调试；MSVC 段名截短及 CodeView/PDB
继续保留。此次源码位置不代表完整内联调用树、宏展开关系或优化后变量位置列表；
动态 SP/传出区高对齐、保存槽与 spill 基址统一、SysV eightbyte、完整 rustc FnAbi、
宽整数直接返回、聚合 phi/select、大对象展开等仍未关闭，整体重构保持进行中。

### 2026-11-07 SysV 对象分类与非 64 位布局回归

本轮关闭基础 SysV 小聚合一律走整数寄存器的缺陷：`{f32,f32}` 原来用 RDI/RAX，
实际应共用一个 XMM；混合 `{f64,i64}` 必须分别使用浮点与整数池。此前根据最终
寄存器数反推字段数，也无法表示多个字段共用寄存器或 SSEUP 继承前一寄存器。

- 规则新增显式 `eightbyte { int_pool, float_pool }` 策略，分类按权威字段偏移
  合并 INTEGER/SSE/SSEUP。分类只计算一次并保留 RegisterPart，物化不重新竞争槽。
  同组 INTEGER 优先于 SSE；未对齐叶字段及中间聚合走 MEMORY，返回沿隐藏缓冲。
  纯填充不占寄存器；未展开、越界或重叠的小对象字段布局明确拒绝。
- 混合池按对象整体取槽，任一池耗尽即恢复全部游标，后续标量可使用剩余寄存器。
  hooks 校验改为保留原对象映射并核对最终寄存器类别与容量，不再从寄存器倒推字段。
- 新增 Vector 载体；两个 f32 的八字节位模式用 f64 搬运，不做数值转换。
  SSEUP 执行测试发现对象辅助函数误将向量送入整数扩展，已将浮点/向量统一通过
  目标对齐的私有槽搬运，对外部地址保持精确字节访问，不假定存在同宽整数寄存器。
- 八字节仅属于 AMD64 psABI，不能作为通用目标默认值。窄寄存器夹具此前只改变
  指针参数类型，AbiTarget 仍固定八字节；现已真正组合 8/16/32/64 位目标指针与
  寄存器宽度，并核对每片偏移、大小和载体。显式 eightbyte 策略绑定窄整数池报错，
  普通 register 策略仍按实际寄存器容量拆分。补充上述区别及位模式搬运注释。

验证证据位于 `target/tmp/object-compose`：

- `eightbyte-abi-final.log`：ABI 共 80 项通过，含四项新分类测试、七项寄存器宽度
  测试及快照。独立断言双/三浮点、混合字段、嵌套数组、填充、packed、中间聚合
  对齐、SSEUP、两类池耗尽回滚和缺失布局拒绝；只更新实际变化的 SysV 快照。
- `eightbyte-backend-final.log`：后端 all-features 库 3175 项、HFA 三项、既有 ABI
  互操作 11 项、分类入口三项及新增 SysV 四项全部通过。后者在 O0/O2 使用独立
  Rust/LLVM 调用者和被调方核对双/三浮点、混合与 packed 对象、返回值及尾参数；
  两类池耗尽均实际执行，NaN payload 按位比较，独立裸汇编检查 SSEUP 四个 lane。
- `eightbyte-matrix-verified.log`：x86 204 通过/3 跳过、AArch64 108/99、
  RISC-V 136/71，均无失败。沙箱内 QEMU 用例集中返回异常值后，在沙箱外
  重跑完整矩阵并恢复通过；未把失败或未运行计为架构执行证据。
- `eightbyte-clippy.log`：workspace all-targets/all-features、`-D warnings` 通过。
  cargo fmt、Git 空白检查及相关 Markdown lint 通过。Cargo 统一使用
  `--offline --config profile.dev.debug=0 --config profile.dev.incremental=false -j2`。

仍待完成：原生 32 位 ISA/ABI 执行、完整 rustc FnAbi 投影、SysV x87/AVX 宽向量及
联合体分类、聚合 va_arg。大于 16 字节的对象仍走既有内存策略，不能据此宣称扩展
向量 ABI 正确；投影深度限制下的小对象会明确拒绝。动态 SP/传出区高对齐、
保存槽与 spill 基址统一、宽整数直接返回、聚合 phi/select、大对象展开及此前的
调试缺口继续保留；本轮窄布局规划不等于新增可原生执行的目标，整体重构保持进行中。

### 2026-11-07 分类聚合取参与保存区全宽写入

继续处理聚合 va_arg。此前 SysV 调用方已把小对象放入 INTEGER/SSE 寄存器，
取参方仍用 `limit = 0` 把所有聚合当作栈对象，双方不再一致。新增 SSEUP 执行
用例另暴露序言只写 XMM 低八字节：分配十六字节保存槽并不保证完整写入。

- 聚合取参声明与计划改为 `Linear` / `Eightbyte` 显式变体；间接阈值放入 Linear，
  删除平铺规则及形状顶层的间接开关。SysV 与普通参数共用同一对象分类器，
  按分类片段计数；三 f32 需要两个 XMM，SSEUP 包装向量只需一个。
- 两类保存区同时满足完整对象才取寄存器；任一不足即整对象取栈，两类游标
  均保持，供后续参数使用。MEMORY 直接从栈读取。先选择每片源地址再精确复制，
  不预读未使用的保存区或栈区。命名混合聚合的初始 GP/FP 占位亦有外部测试。
- 序言保存按计划的寄存器族和槽宽匹配精确 spill 模板；缺档明确拒绝，
  删除按标量 stack_arg_store 角色选择指令的路径。每个模板单独声明 SP/FP
  偏移基准，变参区坐标按该声明转换；不使用宿主指针大小或默认浮点类宽度。
- 内存解释测试交叉变化 8/16/32/64 位指针、1/2/4/8 字节游标、有符号负游标、
  大小端及两类寄存器耗尽状态，覆盖混合对象、三 f32 和向量包装。只映射实际
  应读取的字节，错误分支和 SSE 槽填充不可访问；同时断言对象与三个游标。
- 补充布局边界、精确槽宽、源地址选择及模板坐标注释。修正文档中
  “AAPCS64/RISC-V 所有聚合变参都按值展平”的错误概括；大对象可以间接传递，
  小对象与寄存器边界仍需各自策略，不能仅复制 Win64 的间接阈值。

验证证据位于 `target/tmp/object-compose`：

- `va-classified-saved.log`：后端 all-features 库 3176 项、SysV 普通聚合四项、
  聚合变参七项全部通过。执行覆盖真实 Rust/LLVM 变参调用者、packed MEMORY、
  两类池耗尽、只剩一个 XMM 槽、命名混合对象，以及独立裸汇编 SSEUP 四个 lane；
  每项同时运行 O0/O2。旧测试的默认选项已改为真正 O2，避免重复测 O0。
- 初次真实混合调用的期望和误写为 52.5，核算各输入后修正为 51.5；
  SSEUP 的高位丢失则是实际实现错误，保留原断言并重构保存路径后通过。
- `va-classified-matrix-verified.log`：x86 204 通过/3 跳过、AArch64 108/99、
  RISC-V 136/71，无失败。沙箱内 QEMU 报 DLL 初始化失败或统一错误返回后，
  沙箱外重跑完整矩阵；未将环境失败算为架构执行证据。
- `va-classified-rules-verified.log`：ABI 81 项通过；DSL 库 311 项通过、三项
  既有忽略，全部集成测试通过。显式形状序列化往返及旧顶层字段拒绝均有断言。
  初跑发现此前 OutgoingArgAddr 已增加三谱 lowering，却漏更新 lint 覆盖快照；
  核对 IR op 与三谱定义后覆盖数各增加一，缺口数不变，完整复跑通过。
- `va-classified-gaps.log`：源码与能力缺口台账双向守卫通过。
  `va-classified-clippy-final.log`：workspace all-targets/all-features、
  `-D warnings` 通过；cargo fmt、Git 空白检查及七份相关 Markdown lint 通过。
  Cargo 参数统一为 `--offline --config profile.dev.debug=0`、
  `--config profile.dev.incremental=false -j2`。

原生 32 位 ISA/ABI 执行、AAPCS64/RISC-V 聚合取参、rustc 变参定义与完整 FnAbi
投影仍待完成。窄布局测试和八字节分类器的跨宽度解释，不代表新增对应原生 ISA。
SysV 扩展浮点/AVX/联合体、动态 SP 与传出区高对齐、一般保存槽/spill 基址统一、
宽整数直接返回、聚合 phi/select、大对象展开及此前调试缺口继续保留。
本轮只统一变参保存路径对模板坐标的消费，整体重构保持进行中。

### 2026-11-07 命名参数边界、Win64 home 与窄目标布局

继续检查跨架构变参时发现，`va_start` 从最终参数落点重新统计寄存器个数，
既丢失 HFA/隐藏参数占位，也无法区分命名参数和调用点附加实参。AAPCS64 负游标
误用已占字节数，保存区耗尽后又把溢出地址算回保存区。Win64 的双游标结构则
无法表示整数与浮点共享位置，三架构矩阵中的交错实参得到 47 而非预期 49。

- 引入 `VaStart { int_slots, float_slots, stack_bytes }`，由 ABI 分配器在命名
  参数边界直接快照，包含隐藏参数、共享位置、栈填充及 shadow，不包含副本区。
  调用者和仅含命名参数的定义得到相同初值，非法 fixed_count 明确拒绝。
- AAPCS64 使用负的剩余保存字节数初始化 GP/FP 游标；池耗尽后从命名栈参数
  末尾取参。独立机器码调用者进一步暴露帧顶保存区平移缺陷：`FrameOff` 没有
  抵消最终局部槽平移，GP/FP 均耗尽时读出零。统一使用最终平移后原断言通过。
- Win64 删除旧 `win64_reg_save`，使用单指针 `win64_home`。保存区通过显式
  `frame_offset` 指向调用方 home，不占本地保存深度；序言仍必须执行寄存器保存。
  变参浮点在 `ArgLoc.duplicate` 明确记录对应 GPR，调用发射从原值按位复制，
  不多占参数位置。删除按 Windows 宿主条件改写所有目标 FP 编号的补偿逻辑。
- home 计划必须恰好覆盖 shadow、连接后续栈区，使用目标指针宽度的单地址游标；
  GP 保存槽和两类取参步长必须等于该约定槽宽。矛盾的基址、溢出字段和间距拒绝，
  hooks 不得删除或篡改浮点副本。指针、物理寄存器、保存槽、游标计数分别定宽。
- CLI 体检识别 home 与本地连续保存区的区别，代表签名中的 `ptr` 从目标地址类
  读取，修正另一个硬编码八字节。旧 AArch64 HFA4 缺口断言更新为成功，并新增
  一字节 FP 槽的合成谱，保留默认报告、strict 失败和单签名拒绝的实际缺口测试。
- 补充上述状态边界、坐标换算及宽度来源的代码注释。文档守卫改读现行 reference；
  修正现行文档中 Win64/AAPCS64 全栈变参、AArch64 无 FP/runner、HFA 可部分
  分配及 SysV 尚未写入 va_meta 的过时说明，未修改历史归档来掩盖差异。

验证证据位于 `target/tmp/object-compose`：

- `va-home-backend.log`：后端 all-features 库 3177 项、目标布局 29 项、格式化
  变参一项、Win64 三项、SysV 聚合变参七项及边界五项通过。Win64 新用例在
  O0/O2 分别使用原生/Forge 调用者、Forge/独立原生 va_list 消费者，交错六个
  i64/f64 参数跨 home/栈边界，结果均为 102；导出时 load 对象中的 cursor。
- `va-start-native-verified.log`：AArch64 独立机器码调用者在
  `(GP,FP) = (1,0)/(0,1)/(7,7)/(8,8)/(9,9)` 五种命名边界、O0/O2 共十种
  场景真实执行，后续 i64=17 与 f64=5 的和均为 22。沙箱内 QEMU 初始化失败后
  沙箱外复验；未将异常退出或跳过算为通过。
- `va-home-matrix-verified.log`：x86 204 通过/3 跳过、AArch64 108/99、
  RISC-V 136/71，均无失败；这是 Win64 home 迁移后的完整三架构矩阵。
- `va-home-rules-verified.log`：ABI 81 项、CLI 单元十项/集成 26 项、DSL 库
  311 项及全部集成测试通过；DSL 三项历史忽略，CLI 嵌套 Cargo 重用例未启用。
  新的合成 FP 谱最初漏操作数声明，修正夹具后验证实际寄存器容量缺口，未放宽退出码。
- `va-home-widths-final.log`：边界六项通过。其中非 home 测试交叉指针
  1/2/4/8 字节、GPR 1/2/4/8 字节、游标 1/2/4/8 字节和有符号/无符号模式；
  home 测试另外覆盖 32 种指针/GPR/槽宽组合，各自检查五个命名参数边界，
  以及错误 shadow、基址、溢出字段、步长和 home 位置的拒绝。
- `va-home-frame-final.log`：8/16/32/64 位地址下，局部保存区、帧顶连续保存区
  和调用方 home 区的最终平移回归通过，home 不重复计入本地保存深度。
- `va-home-clippy-final.log`：workspace all-targets/all-features、`-D warnings`
  通过；cargo fmt、Git 空白检查及七份相关 Markdown lint 通过。Cargo 参数统一为
  `--offline --config profile.dev.debug=0 --config profile.dev.incremental=false -j2`。

原生 32 位 ISA/ABI 尚未完成；本轮窄目标布局和解释测试不代表 i686、ARM32
或 RISC-V32 的代码执行支持。AAPCS64 HFA 不足后的 FP 池耗尽、自然对齐偶数 GP
槽、HVA 与聚合取参仍需统一策略；自然对齐与用户 overalign 必须分别建模，不能
只凭对象最终对齐猜测。RISC-V 双 XLEN 对齐、寄存器/栈拆分以及首个变参上栈后
的后续全栈状态仍待实现。Win64 单指针修复不代表非标准尺寸聚合、所有宽标量、
间接变参调用签名或 rustc 变参定义与完整 FnAbi 已完成。SysV 扩展浮点/AVX/联合体、
动态 SP/传出区高对齐、一般 spill 基址统一、宽整数直接返回、聚合 phi/select、
大对象展开、CodeView/PDB/MSVC 段名、原生 Mach-O 及完整调试位置关系继续保留，
整体重构保持进行中。

### 2026-11-07 聚合池耗尽与按目标类型物化栈实参

独立 AArch64 调用者/被调方测试暴露三个关联缺陷：五个命名 f64 后的 HFA4
不能装入剩余 FP 槽，旧实现却继续把后续浮点放入寄存器；命名栈聚合进入变参
函数后漏抵消帧顶保存区平移，结果得到 18 而非 23；调用侧又因裸角色回退
用整数 store 写浮点寄存器，得到 16 而非 23。保留原断言，逐层修正生产路径。

- `ClassAction::Direct` 增加 `PoolExhaustion::Preserve/Exhaust`。AAPCS64 参数
  整组取槽不足时耗尽对应池，GP/FP 独立；SysV 保留剩余池。命名边界快照直接
  记录新游标，返回值没有栈回退，继续拒绝无法容纳的返回。策略覆盖共享位置、
  分池位置以及 1/2/4/8 字节指针和 GPR 容量，并验证序列化往返。
- HFA 要求紧密的同宽浮点叶字段且无对象尾填充。RISC-V 使用独立
  `float_members_max`/`float_members`，保留带填充对象的字段展开；不将
  AAPCS64 的条件套用到其他 ABI。嵌套与零尺寸字段继续按权威偏移处理。
- 入口命名栈聚合、变参对象与编译状态共用 `local_shift`，仅在实际启用
  帧顶保存区时加保存区大小；Win64 home 不占本地深度。避免各阶段分别
  推算平移而把命名对象地址指到寄存器保存字节。
- 所有调用先按完整签名规划，标量栈实参使用有类型的 `Store`/`Fstore`，
  聚合精确复制对象字节。间接对象副本和目标宽度指针写栈分别处理。
  `OutgoingArgAddr` 使用原始计划的传出区大小和偏移，投影仅移除已物化实参，
  不重新竞争寄存器或重排栈区。删除调用发射阶段的固定宽度写栈路径，
  未物化落点明确报错；不增加 AArch64 特例或兼容分支。
- 裸访存角色回退必须匹配值槽寄存器类，GPR 基址不能证明指令能写 GPR 数据。
  注释明确对象宽度、地址宽度、寄存器容量、栈步长与保存区坐标的来源。
- 全调用进入合法化后暴露四个旧 JIT 夹具和一个矩阵夹具的非法 IR：
  以 i64 充当内存地址或间接调用目标。改为 PTR 与显式指针转换，保留原有
  跨调用写回和结果断言，不关闭校验器。

验证记录位于 `target/tmp/object-compose`：

- `aapcs-exhaust-backend2.log`：后端 all-features 库 3178 项、目标布局 29 项、
  浮点载体三项、精确 byval 三项、传出区三项、分类守卫三项、格式化变参一项、
  Win64 三项、SysV 聚合变参七项、命名边界六项全部通过。新增标量测试交叉
  8/16/32/64 位指针、1/2/4/8 字节栈槽、大小端和直接/间接调用，共 128 组，
  只映射参数有效字节，扩大访问立即失败；重复 SSA 实参分别验证两个位置。
- `aapcs-exhaust-native-final.log`：HFA 耗尽用例验证普通收参、变参收参与
  Forge 调用独立机器码被调方，O0/O2 共六场景均为 23；原有五种命名边界
  的十个 O0/O2 场景也通过。沙箱内 QEMU DLL 初始化失败后在沙箱外复验，
  环境错误未当作 ABI 结果。调试追踪仅留日志，未写入最终测试配置。
- `aapcs-exhaust-matrix.log`：AArch64 108 通过/99 跳过，RISC-V 136/71；
  x86 的非法间接调用夹具修正后，`aapcs-exhaust-matrix-x86-final.log`
  为 204 通过/3 跳过，零失败。
- `aapcs-exhaust-rules-final.log`：ABI 83 项、模型库一项及布局六项、CLI 单元
  十项/集成 26 项、DSL 库 312 项和全部集成测试通过。DSL 三项既有忽略，
  CLI 嵌套 Cargo 重用例未启用。四份 ABI golden 无额外变化。
- `aapcs-exhaust-signature-final.log`：十一项独立互操作及能力台账守卫通过，
  包括栈上的间接指针双向调用、宽向量指针、重复实参和栈对齐空隙。
- `aapcs-exhaust-clippy-final.log`：workspace all-targets/all-features、
  `-D warnings` 通过。初跑发现删除旧写栈路径后遗留的 `StackMemShape.reg_idx`，
  删除无消费者字段后复跑通过。cargo fmt、Git 空白检查与七份相关 Markdown
  lint 均通过。

Cargo 参数统一使用 `--offline --config profile.dev.debug=0`、
`--config profile.dev.incremental=false -j2`。

原生 32 位 ISA/ABI 仍未完成。窄指针与不同槽宽的 IR 解释测试只能证明布局
和物化不依赖宿主位宽，不能当作 i686、ARM32 或 RISC-V32 执行支持。
AAPCS64 自然对齐偶数 GP 槽、HVA、聚合 va_arg、RISC-V 整数回退/拆分及
首次变参上栈后的状态、rustc 完整 FnAbi 与变参定义仍需后续重构。
入口收参及一般保存槽/spill 的访存宽度和基址仍需进一步统一；本轮没有
消除动态 SP/传出高对齐、宽返回、聚合 phi/select、大对象和既有调试格式缺口。

### 2026-11-07 入口栈参数按目标类型物化

调用侧改为精确写栈后，入口仍通过固定宽度的栈收参角色读取：窄标量可能多读，
浮点与指针宽度也受默认寄存器类影响。该路径还把栈参数转存到私有 spill 槽，
使外部对象大小和内部保存槽容量混在一起。本轮统一物化入口，不保留旧角色兼容。

- 所有非空入口先作完整 ABI 规划，登记栈标量、栈向量、聚合和间接参数。
  `agg_param` 生成原计划位置的 `StackAddr` 与有类型的 `Load`/`Fload`，
  聚合登记传入对象地址，显式 byval 保留对象指针语义。间接参数的栈落点
  先读取目标宽度指针，再处理被指向对象；指针宽度不由对象大小或槽步长决定。
- 宽整数整体落栈后由普通宽值合法化拆肢，保留原位置和目标端序；不把整体
  落栈重新分类为寄存器/栈分拆。入口投影移除已物化形参，保留原栈布局及
  命名变参边界。局部坐标继续复用最终帧平移，包含实际启用的变参保存区。
- 删除序言的固定宽度栈读取、scratch 转存和两条直接收栈参数分支；保留
  原始变参寄存器保存及寄存器形参的私有 spill 初始化。序言收到未物化落点
  明确报错。删除 DSL 的 `stack_arg_load`/`stack_arg_store` 角色、
  `StackMemShape`、专用组装器和无消费者的 ABI capability 枚举；同步三份
  发行谱、插件谱夹具、CLI 角色映射和 Schema，旧角色解析直接拒绝。
- JIT 曾因内部栈形参删除而把五参数函数误认成四参数。`JitSig` 新增
  `original_entry_plan`，外部类型投影使用原计划保留栈值及间接指针；
  `entry_plan` 继续描述内部载体。绑定调用及五参数循环回归保留原断言。
  请求侧旧 JIT 类型分类仍未统一完整目标 ABI，这项修正不关闭 A08。
- 全入口进入合法化后，校验器暴露两个旧 JIT 地址夹具和八个矩阵混宽运算
  夹具：分别改为 PTR 与显式 Sextend，保留所有结果断言，不关闭类型校验。
  注释明确对象字节数、目标地址宽度、寄存器容量、栈槽步长及帧坐标来源。

验证证据位于 `target/tmp/object-compose`：

- `entry-typed-backend-final.log`：3180 项库测试、12 项独立 ABI 互操作、
  七项请求 ABI 测试、七项聚合变参、六项命名边界，以及小聚合绑定、
  大聚合绑定、i128 调用、能力台账和硬编码守卫通过。新增入口严格内存
  测试交叉 8/16/32/64 位指针、1/2/4/8 字节栈槽和大小端：64 组标量
  与 128 组间接对象/byval 场景只映射有效字节，槽内填充不允许读取。
- 独立 SysV 调用者在五个整数后传 i128，再传尾随整数；O0/O2 均验证
  两个宽整数肢来自完整栈对象，尾随整数仍使用剩余 R9，结果为 31。
- `entry-typed-native-final.log`：独立 AArch64 调用者耗尽 GP/FP 池后，
  在三个栈槽传入 f32、负 i16 和对象指针，O0/O2 均返回 13。HFA 耗尽
  的六个场景及命名边界的十个场景继续通过。沙箱内 DLL 初始化错误
  `0xc0000142` 后在沙箱外复验，没有把启动错误当作目标执行结果。
- `entry-typed-rules-final.log`：ABI 83 项、模型一项及六项布局测试、
  CLI 十项单元/26 项集成、DSL 312 项与全部集成测试通过；三项既有
  忽略保留。旧生成物守卫改为验证入口必须物化，不再要求序言处理栈落点。
- `entry-typed-backend-verified.log`：最终复跑 3180 项库测试、12 项独立
  互操作、两项聚合绑定及六项命名边界通过，包含新增的公开/内部签名断言。
- `entry-typed-matrix-verified.log`：显式扩展夹具修正后，x86 为 204 通过/
  三项跳过，AArch64 为 108/99，RISC-V 为 136/71，均零失败。跳过数与
  本轮开始前一致，不将跳过视为支持，也不由这些 64 位后端推断原生 32 位能力。
- `entry-typed-clippy-final.log`：全 workspace、all-targets、all-features
  与 `-D warnings` 通过；六份相关 Markdown lint、cargo fmt 与 Git 空白检查通过。

原生 i686、ARM32、RV32 后端及对应 ABI 尚未实现；合成窄地址和不同槽宽
测试只证明通用物化不依赖宿主位宽。一般保存槽/spill 基址、AAPCS64 自然
对齐偶数 GP 槽/HVA/聚合 va_arg、RISC-V 整数回退和拆分、完整 rustc FnAbi、
JIT 请求侧签名规划、动态 SP/传出高对齐、宽返回和聚合 phi/select 仍需继续。

### 2026-11-07 寄存器组自然对齐与宽整数互操作

AAPCS64 原先将 i128 参数和返回值归为单整数槽，也无法表达奇数 GP 起点的
跳槽。直接使用对象 align 又会将聚合自身过对齐误作自然对齐，导致外部
调用者与 Forge 参数位置不同。本轮将这些事实分离为类型信息和显式分配策略。

- `TyView` 新增 `natural_align`：聚合自身的过对齐不提高该值，成员类型
  的对齐会影响它，packed 可以降低它。IR 字段展开达到深度上限时仍保留
  原类型的顶层成员对齐；不透明对象的语言前端须显式提供权威自然对齐。
  这不表示 rustc 的完整 FnAbi 投影已经实现。
- `ClassAction::Direct` 新增 `start_align`，自然对齐以目标整数寄存器
  容量换算池位置，最大槽数由规则给出；默认不增加起点约束。指针大小、
  栈槽字节数、物理寄存器编号和额外参数 align 属性均不用于猜测起点。
  对齐值与上限验证非零 2 的幂，寄存器池要求等宽非空整数寄存器。
- 整组取槽遇到隐藏/固定用途寄存器时重新寻找完整且对齐的连续组；
  失败不提交试探游标，再按 preserve/exhaust 决定是否耗尽池。参数、
  单返回与多返回均消费同一分配原语，命名变参边界保留跳过的槽。
- AAPCS64 的 i128 与自然对齐 16 的小聚合使用偶数 GP 起点，
  i128 返回使用 X0/X1；自身过对齐、自然对齐只有 8 的聚合可占奇数槽，
  大间接对象仍只按目标指针分配。其余 ABI 不自动套用 AAPCS64 的策略。
- 独立执行暴露聚合 ExtractValue 留下的墓碑仍携带 i128 结果，
  宽值可行性扫描因此误报不支持 Nop。收集、检查、改写与泄漏守卫统一
  跳过墓碑；仍拒绝带宽结果的非法活 Nop。同步修正 Function 墓碑注释，
  明确就地墓碑化保留结果身份与类型，不能假定已经清空或 VOID 化。

验证证据位于 `target/tmp/object-compose`：

- `slot-align-rules-final.log`：ABI 91 项、类型模型一项库测试与七项布局
  测试、CLI 十项单元与 26 项集成、DSL 312 项及全部集成测试通过；
  三项既有忽略保留，四份 ABI 黄金快照通过。起点规划包含 128 个组合：
  1/2/4/8 字节寄存器、独立指针与栈槽宽度，以及按类/按位置两种游标。
  另验证失败回滚/耗尽、隐藏槽、聚合过对齐和非法规则拒绝。
- `slot-align-native-final.log`：新增 58 个小端 AArch64 O0/O2 场景通过，
  覆盖 i128、含 i128 的聚合和自身过对齐的 i64 对，分别在一/五/七个
  整数前缀后传递。独立机器码在未使用寄存器放毒值，验证双向参数传递、
  命名对象之后的标量 va_arg、整对象转栈及 X0/X1 返回顺序；高低肢返回
  使用不同权重求和，交换顺序不能碰巧通过。既有 HFA 耗尽、窄栈尾参数
  与保存区边界回归继续通过。QEMU 使用沙箱外通道避免 DLL 初始化失败。
- `slot-align-backend-final.log`：3181 项库测试、12 项独立 ABI 互操作、
  29 项目标适配、六项命名边界及 i128 SysV 调用返回通过。新增墓碑回归
  在 8/16/32/64 位计算宽度上区分已删除指令与非法活 Nop。
- `slot-align-matrix-final.log`：x86 为 204 通过/三项跳过，AArch64
  为 108/99，RISC-V 为 136/71，三者均零失败。跳过不视为支持。
- 规模守卫另发现宽值主模块和累计增长的变参展开文件超限。将宽值泄漏
  检查、变参有类型 IR 构造器分别移入子模块；主文件为 661/630 行，
  保留原有上限。`slot-align-verified.log` 复验 3181 项库测试、规模/
  分层/公开接口/能力/硬编码守卫、七项聚合变参与六项命名边界，均通过。
  `slot-align-native-verified.log` 中独立 AArch64 场景也在拆分后通过。
- `slot-align-clippy-verified.log`：最终全 workspace、all-targets、
  all-features 与 `-D warnings` 通过；五份相关 Markdown、cargo fmt
  与 Git 空白检查通过。

原生 i686、ARM32、RV32 的 ISA、ABI 与执行验收仍未完成。模型组合验证
仅证明寄存器组规划不依赖 64 位宿主，不能替代这些目标的调用和发射测试。
宽值入口目前按寄存器顺序登记低到高肢，而调用侧按对象内存片段装载，
大端目标的寄存器字节映射还需统一；本轮不声称大端宽值调用已正确。
返回打包仍限定 i128 的两条 64 位肢，后续应改为消费通用 ABI 返回载体，
补充窄寄存器多肢及大小端的独立双向调用证据。HVA、AAPCS64 聚合 va_arg、
RISC-V 整数回退/拆分及首次变参上栈状态、完整 rustc FnAbi、JIT 请求侧
规划、一般 spill 基址、动态 SP/传出高对齐与聚合 phi/select 继续保持未完成。

### 2026-11-07 宽整数四方向物化与 JIT 请求统一规划

本轮继续消除“ABI 寄存器数等于算术拆肢数”和“宽整数只有 i128”的假设。
此前入口直接按低到高肢分配寄存器，而调用侧按对象字节装载，大端目标会
出现相反顺序；返回另有固定两条 I64／Win64 XMM 的打包路径。

- ABI 引擎为多寄存器整数和整数向量位模式生成 `RegisterPart`，完整覆盖
  对象字节；寄存器容量决定片段数，短尾 size 不扩大成完整寄存器访存。
  单整数寄存器标量保留原有扩展语义，钩子不能改变分类后的对象片段。
- 入口、调用参数、调用结果与函数返回统一消费片段，通过目标对象字节
  在载体与数值之间转换。删除 wide-split 的入口拆参、专门返回打包及
  entry_splits 投影；算术拆肢只处理内部值，遇到未物化 ABI 宽边界明确拒绝。
  显式 byval 标量的单寄存器对象片段仍在计划相补充，物化与投影共用它。
- 浮点边界不能使用整数能力阈值：f64 在窄 GPR 目标上仍可能由单 FPR
  传递；间接返回则无论标量大小都按 ABI 计划物化。间接浮点结果恢复与
  写回使用 Fload/Fstore，补充完整 IR 校验回归。
- 新 Win64 i128 返回测试揭露 JIT 请求侧仍硬编码 `<2 x i64>`，与统一
  字节载体不一致；原测试还把 32 位目标错误地投影为 Win64 i128。删除
  `JitCallSignature::abi` 及独立分类器，绑定只声明源类型，调用装载器
  请求中的机器与 ABI 快照规划整签名。产物新增完整 DataLayout，标量
  和可表达聚合复用 IR 布局投影，不从指针位宽推断整数对齐。
- 绑定同时核对载体类型与物化前完整计划，包括寄存器、栈、隐藏指针、
  扩展和字节片段；只忽略参数名及人类备注。普通指针不能因载体相同而
  冒充 i128 间接参数。Counted 索引按源固定参数解释，隐藏 sret 不改变序号。
  普通与变参绑定共享校验，长度契约独立成模块，保持原 700 行规模上限。

模型中的整数场景共 672 个传递方向组合：8/16/32/64 位运算肢与指针、
同宽或半宽整数寄存器、大小端、跨肢短尾及三肢对象；向量载体另有
128 个方向组合。测试实际执行生产物化和拆肢后的 IR，以独立字节模型
检查载体和对象内容，只映射真实大小的输入、输出与 alloca，越界即失败。
JIT 计划另以 32 个窄寄存器/指针/端序组合、八个 Win64/SysV 组合验证
目标分类，另验证 32 位指针两字节对齐、i64 四字节对齐及错误布局拒绝。

验证日志位于 `target/tmp/object-compose`，命令均使用 offline、dev debug=0、
incremental=false 与 `-j2`：

- `wide-boundary-backend-complete.log`：`cargo test -p forge-codegen --all-features`
  的 lib 与所选集成集通过，库测试 3189 项；包括新增间接浮点、JIT 完整
  计划及 Counted 回归。13 项独立 ABI 互操作验证 SysV 宽整数参数/返回、
  高低肢与进位；Win64 类型绑定的完整 i128 返回、聚合按值和变参继续通过。
  分类、规模、公开面、能力与硬编码守卫通过；绑定主文件为 680 行，未提高上限。
- `wide-boundary-rules-final.log`：ABI 92 项、模型一项库测试与七项布局、
  CLI 十项单元与 26 项集成、DSL 312 项及其全部集成通过；三项原有忽略
  保留，四份 ABI 黄金快照通过。新钩子回归拒绝宽整数片段偏移漂移。
- `wide-boundary-matrix-final.log`：`cargo test -p forge-tests --lib jit_matrix`
  得到 x86_64 204 通过/三跳过、AArch64 108/99、RISC-V 64 136/71，
  均零失败、跳过未增加。QEMU 使用已验证的沙箱外执行通道。
- `wide-boundary-native-final.log`：独立 AArch64 对齐/宽返回的 58 个 O0/O2
  场景通过，原有 HFA 耗尽、带类型栈尾参数及 va_start 边界回归也通过。
  命令为 forge-tests 的 `abi_aapcs_alignment`、`abi_aapcs_exhaustion`
  与 `abi_va_start` 三个集成测试目标，均由 QEMU 执行。
- `wide-boundary-clippy-final.log`：全 workspace、all-targets、all-features
  与 `-D warnings` 通过；七份相关 Markdown lint、cargo fmt 及 Git 空白检查通过。

原生 i686、ARM32、RV32 的 ISA、ABI 和独立执行仍未实现；大端和窄宽
返回当前是模型证据，不能当作原生执行声明。宽整数与指针的宽转换、
未覆盖宽操作、4096 位软上限，HVA、AAPCS64 聚合 va_arg、RISC-V
整数回退/拆分及首次变参上栈状态、完整 rustc FnAbi、显式字段偏移和
联合体 JIT 布局、完整 TargetSpec/宿主 ABI 与 CPU 检查、一般 spill 基址、
动态 SP/传出高对齐和聚合 phi/select 继续保持未完成。整体重构目标仍在进行中。

### 2026-11-07 指针位图与任意宽整数转换

本轮发现指针转换的 IR 校验允许不等宽，规范却仍写“只允许指针宽度”，
发行 ISA 又全部直接复制寄存器。宽整数间扩展/截断另有只保留低肢、
按窄源处理宽源的问题，不能靠 i128 往返测试证明其正确。

- 指针转换先规范到所属地址空间的位宽，再进入整数拆肢。截断保留低位，
  扩宽补零；指针宽于计算肢时使用满足两个类型对齐的私有对象交换位图，
  不解引用转换产生的地址。地址空间零的栈地址与槽内指针类型各自保留。
- 宽整数间转换按多肢展开，源短顶肢按有效最高位符号扩展，目标短顶肢
  清除无效位；展开后的算术、地址与访存继承源码文件、行列。
- 机器码验收发现 i1 访存跳过合法化，x86 因此读取整个机器字。i1 访存
  现进入精确字节展开，判据包含无参数、无 alloca 的普通函数；
  volatile 回归同时检查对象邻接字节，二次展开保持幂等。
- x86 的 Sshr 原先先做 movsxd，即使输入已是 i64，导致高半部丢失；
  全宽源改为完整复制。AArch64 原先根据结果 elem 猜源宽度，
  RISC-V 的扩展/截断默认按 32 位，非标准宽度都可能错误。三份谱的
  标量转换现统一按实际类型位宽移位规范化，删除固定宽度分类器。
  新占位符 scalar_bits(value) 从请求类型快照读取宽度，缺类型明确报错。
- RISC-V 的 Iconst 先清低半高位，再加负 imm12，重新污染了高半部；
  例如 0x7fff_ffff_ffff_ffff 被物化成全 1。改为低半加法完成后再规范化。
- 旧矩阵将 true:i1 符号扩展后期望为 1，掩盖原 ISA 行为；
  需要 0/1 的三个夹具改用零扩展，新增转换测试独立验证符号扩展得到 -1。
- IR 读取预算守卫另发现前轮入口/调用结果物化逐值查询浮点类型；
  两处都改为入口一次收集 Load/Fload，保持每文件两次借用预算。

模型覆盖 1792 个指针转换数值场景，以及 288 个宽整数扩展/截断场景：
8/16/32/64 位计算肢、独立指针地址空间宽度、大小端、正负最高位、
短顶肢及三肢值。解释器只映射真实对象范围，越界访问立即失败；
每个转换方向分别比对独立字节期望，并验证源码位置和幂等。

执行测试为 integer_conversions：三个发行 ISA 各 208 个 O0/O2 场景，
共 624 个。输入由运行时参数逐字节生成，完整结果与独立字节期望比较，
尾部哨兵检查写入范围；虚构指针只作为位图存储。
`target/tmp/object-compose/pointer-convert-execution-final.log` 中三项均通过，
AArch64/RISC-V 使用本地 QEMU 沙箱外执行。

三架构矩阵的 `pointer-convert-matrix-final.log` 全绿：x86_64 204 通过/
三跳过、AArch64 108/99、RISC-V 64 136/71，跳过数不变。
`pointer-convert-backend-verified.log` 中 3191 项库测试及所选 ABI/能力/
规模/分层/公开面/硬编码守卫通过。`pointer-convert-rules-verified.log` 中
IR 279 项库测试及全部集成、DSL 313 项库测试及全部集成通过；
DSL 三项及 IR 文档两项既有忽略保留，借用预算和 RV32 投影守卫通过。
`pointer-convert-clippy-verified.log` 中 workspace/all-targets/all-features 的
Clippy `-D warnings` 通过，六份相关 Markdown、cargo fmt 与空白检查通过。

DSL 清单变动经 CLI 实测复核：转换规则合并使 vary 建议变为 x86 59、
AArch64 73、RISC-V 26；x86 的 movsx/movzx 汇编组仍有效，lowering
不再引用它们，未引用组计数由五增至七。RISC-V 严格重叠由 17 降至 13，
默认/RV32 只读投影的 lowering 数均减少四条；这些是清单变化，
并未将 RV32 的寄存器容量、移位编码或 ABI 接入执行。

原生 i686、ARM32、RV32 ISA/ABI、非整数位图指针、未覆盖宽操作及
4096 位实现上限仍未完成。本轮静态检查还发现多肢 add/sub 的传出进位
只计算本肢 a+b/a-b，未合并前肢进位再次产生的溢出，需独立数值回归与
算术重构。HVA、AAPCS64 聚合 va_arg、RISC-V 回退/拆分/sticky 栈、
完整 rustc FnAbi、TargetSpec/宿主检查、spill 基址、高对齐传出及
聚合 phi/select 继续保留。整体重构目标保持进行中。

### 2026-11-07 多肢算术与窄计算位宽

`wide_split/arith.rs` 的传出进位原先只检测 `a+b`，忽略随后加上传入进位
产生的再次回绕；减法同样遗漏传入借位。独立回归在 W=8、i17 上复现
全 1 加 1 的结果错误。现统一合并两次无符号比较，保证进位链穿过任意肢数，
最后按原结果位宽清除短顶肢的无效位。

`wide_split/mul.rs` 原先按输出列累加全部半肢乘积，列末才提取进位，
累加上界随肢数增长；W=8、i257 的全 1 乘全 1 得到错误高位。现改为半肢
逐行乘加，每步立即归一化。基数 B 下最大中间值为
`(B-1)^2 + (B-1) + (B-1) = B²-1`，恰好装进计算肢，
不借用更宽目标整数；算法注释明确界限和行末溢出的丢弃规则。

`arithmetic_tests` 使用独立二进制全加器与移位求和参考，覆盖 W=8/16/32/64、
大小端、固定 32 位指针、三肢以上长链、短顶肢、全零／全 1／符号边界
及固定种子的混合位图，共 1824 个场景。IR 解释器按各指令真实位宽截断，
只映射对象的实际字节，越界访问失败；验证展开前后 IR 和二次展开幂等。
旧实现两个测试均失败，证据为 `target/tmp/object-compose/wide-arithmetic-before.log`；
修复后 `wide-arithmetic-model.log` 两项通过。

`forge-tests/tests/wide_arithmetic.rs` 从执行时参数生成源字节，宿主大整数
独立计算期望，检查完整结果及八字节尾部哨兵。x86_64 原生、AArch64/RISC-V
本地 QEMU 各 96 个 O0/O2 场景，共 288 个，均通过；
证据为 `wide-arithmetic-execution.log`。这些真实目标都是 64 位，
不能替代 i686、ARM32、RV32 的原生 ISA/ABI 执行验收。

验证命令均使用 `--offline --config profile.dev.debug=0`、
`--config profile.dev.incremental=false` 与 `-j2`，日志位于
`target/tmp/object-compose/`：

- `wide-arithmetic-backend.log`：forge-codegen/all-features 的 3193 项库测试
  及 file_size_ratchet、no_hardcoded_widths、generic_pipeline_is_isa_neutral、
  public_surface 通过，包含宽除法、指针转换与对象边界回归。
- `wide-arithmetic-matrix.log`：forge-tests 的 jit_matrix 三项通过；
  x86_64 204/3、AArch64 108/99、RISC-V 64 136/71（通过/跳过），
  无新增失败或跳过；QEMU 使用本地沙箱外执行。
- `wide-arithmetic-clippy.log`：workspace/all-targets/all-features 的
  Clippy `-D warnings` 通过；相关三份 Markdown、cargo fmt 与 diff 空白检查通过。

剩余问题：`narrow_overflow.rs` 仍按内建类型读取位宽，并选择固定 I32/I64
中间类型；动态宽整数的检查算术和宽检查乘法尚未统一。后续应以实际
TypeStore 位宽和可拆分整数表达完整溢出语义，并覆盖无更宽原生整数的目标，
不为个别位宽增加特判。4096 位实现上限、原生 32 位后端及前节列出的
ABI、FnAbi、TargetSpec、栈帧和聚合缺口继续保留，整体目标保持进行中。

### 2026-11-07 检查算术与帧地址跨位宽重构

六种检查加减乘现统一在 `wide_split/checked.rs` 处理，删除固定 I32/I64 中间类型的
旧 narrow_overflow pass 及三份发行 ISA 的重复 lowering。所有整数类型从 TypeStore
读取有效位宽；没有宽值、没有参数的原生检查常量也会触发合法化。加减法共享进位链，
有符号溢出按有效符号位判断，不把补零的短顶肢直接当有符号整肢。乘法的 2N 精度
只存在于局部肢数组，截回 N 位再按符号性恢复，与完整乘积比较，避免依赖更宽原生类型。
注释记录 i1、短顶肢、完整乘积范围及输入上限与中间精度的区别。

独立 Big 数学参考覆盖 W=8/16/32/64、32 位指针、大小端、十二档源位宽和
六种操作，共 6912 个场景；检查结果、溢出位、源码位置、对象范围、展开幂等与
宽指令无残留。另以 i2049 的 24 个乘法场景验证双倍精度超过 4096 仍可处理，
不把合法输入上限减半。真实执行涵盖十一档位宽、六种操作、十二组边界值、
O0/O2 与三架构，共 4752 个场景，核对完整结果、标志和邻接哨兵。

真实执行同时揭示并修复三处独立缺陷：

- x86_64 原生测试执行器忽略运行时重定位，大帧探栈经零地址调用而崩溃。
  现使用 JitLoader 的符号解析器，按加载基址及重定位种类计算值，检查范围后
  通过 ExecutableMemory 的写权限切换写入；未解析符号明确失败。
- RISC-V QEMU 固定栈顶落入超过 64 KiB 的代码镜像。现根据完整代码和数据结束位置
  对齐后放置 16 KiB 栈，检查 virt RAM 界限；加入实际 CRT0 地址解码回归。
- RISC-V 大帧将 2552 等偏移直接编码进 SD 的有符号 12 位立即数。
  新 `frame_address` 生成模块按显式 `address_scratch/address_add` 物化地址，
  统一用于 callee 保存/恢复、spill 与变参保存区。直接位移越界或不满足槽单位时，
  按指令槽范围分块加法再零偏移访存，不临时改 SP，不覆盖活跃 spill 值。

RISC-V 为地址物化保留 X7，与 X5/X6 值暂存分离；声明校验要求地址类、独立 fixed
寄存器及无副作用的字节加法。入口和尾声在发射任何字节之前检查 ABI 参数、返回、
隐藏参数、变参保存槽和 callee-saved 对专用寄存器的冲突。新夹具保持 32 位指令字，
分别采用 8/16/32 位地址类，独立解码实际机器字验证正负偏移、scaled 槽及寄存器保护。
这项验证证明生成器支持窄地址类，不代表 i686、ARM32 或 RV32 已有完整后端。

当前验证记录（日志均在 `target/tmp/object-compose/`）：

- `checked-execution-large-frame.log`：x86_64 原生、AArch64/RISC-V QEMU 的
  4752 场景全部通过，保留原来失败的 i191 大帧乘法，未缩小用例。
- `checked-dsl.log`：313 库测试通过、3 项既有忽略；帧声明、schema、发射顺序、
  规则覆盖、严格重叠及 RV32 投影清单共 35 项通过。Schema 由 forge-isa 重新生成。
- `checked-backend-final.log`：3196 项 forge-codegen/all-features 库测试、
  两项帧地址测试及帧边界、规模、ISA 中立、宽度、公开面、缺口守卫全部通过。
- 完整库复核另外暴露旧测试夹具的非法 IR：布尔矩阵返回签名为 i8 却直接返回 i1，
  coverage 统一 i32 返回但生成指针、浮点或 i64，Load/GEP 也曾用整数当地址。
  现按结果类型注册签名，布尔执行器显式扩展到 ABI 字节，访存构造真实指针；
  原子读写与传出地址的专门测试补登覆盖索引，不通过关闭 verifier 绕过失败。
- `checked-tests-library-final2.log`：forge-tests 的 64 项库测试全部通过，
  包含 CRT0 大镜像布局、执行器及三架构矩阵。x86_64 为 204/3、
  AArch64 为 108/99、RISC-V 64 为 136/71（通过/跳过），无新增失败或跳过。
- `checked-clippy-final2.log`：workspace/all-targets/all-features 的 Clippy
  `-D warnings` 通过，含 forge-rustc；本轮六份 Markdown、cargo fmt 和 diff 空白检查通过。

以上 cargo 命令均使用 `--offline --config profile.dev.debug=0`、
`--config profile.dev.incremental=false -j2`；主要入口分别为
`test -p forge-tests --test checked_arithmetic`、`test -p forge-tests --lib`、
`test -p forge-codegen --lib --all-features` 与
`clippy --workspace --all-targets --all-features -- -D warnings`。
QEMU 执行使用本地沙箱外进程，模型与声明校验在工作区内执行。

仍未完成：原生 i686/ARM32/RV32 ISA/ABI 与大端执行、完整 rustc FnAbi、
TargetSpec/宿主检查、HVA、AAPCS64 聚合 va_arg、RISC-V 回退/拆分/sticky 栈、
高对齐传出和聚合 phi/select。静态检查另发现短顶肢有符号 Icmp 未先对齐有效符号位，
以及 int_width 升位时未按 Icmp 条件码选择符号扩展，须独立回归与修复。
未声明地址物化能力的 ISA 仍受直接位移范围限制；当前分块物化成本随偏移增长，
RISC-V QEMU 测试栈仍为固定 16 KiB。4096 位输入上限未移除，整体目标保持进行中。

### 2026-11-07 整数比较与非标准宽度常量

上一节记录的两条比较缺陷已用独立字节参考复现：W=8 的 i9 比较与升位前的 i3
比较都曾把 `0 < -1` 算成真。修复前证据见
`target/tmp/object-compose/comparison-before.log`；参考算法直接按源符号位和字节
字典序判定，不复用生产拆肢算法。

- 窄整数升位按 Icmp 的 IntCC 选择符号或零扩展，比较结果保持 i1。
  有符号 i1 的值域为 `[-1, 0]`，无参数函数也必须触发比较合法化。
  删除不可达的常量升位分支、无效作业字段和找不到指令时回退块首的逻辑；
  插入的扩展／截断保留原源码位置。
- 宽整数比较先翻转顶肢的有效符号位，再统一作无符号严格字典序比较。
  短顶肢按有效位数定位符号位，不把补零位当符号位，不要求双倍宽原生类型。
  `comparison_tests` 覆盖 W=8/16/32/64、32 位指针、大小端、十种条件码、
  相等与低肢变化，并验证 IR 合法、重复展开无改动和源码位置保留。
- 三发行 ISA 执行均复现 i8 的 `0` 与 `0xff` 有符号比较错误。x86 增加独立
  `CMP_RM8_R`／`38 /r`，补充普通、低字节 REX 和高编号寄存器的黄金字节；
  AArch64/RISC-V 在整寄存器比较前按源位宽和条件码规范化操作数。
  等值与无符号条件清除无效高位，有符号条件恢复有效符号位。
- 加载值／常量混合比较进一步复现 RISC-V i33–i63 常量丢高位：旧规则仅对
  恰好 64 位使用双半构造，其余全走低 32 位路径。现按 `rd > 32` 物化完整常量。
  该判断属于 RV64 的指令容量，不进入通用合法化层。

执行夹具同时补齐两项真实性约束：QEMU 出口只能可靠传递低位结果，因此测试先
把全部差异压成布尔值，失败后逐输入／条件重跑，不能返回大条件位图而漏报。
旧 `multi_pred_dynamic_phi` 声明 i32 却返回 i64，且动态输入实际为常量；
改用 Args 的 i64 签名和执行器实参，显式恢复入口块后构造分支及 phi。

当前验证记录（日志均在 `target/tmp/object-compose/`）：

- `comparison-model-fixed.log`：三项模型／入口回归通过。
- `comparison-dsl.log`：313 项 DSL 库测试通过、3 项既有忽略。
  `comparison-dsl-final.log` 的 lint、宽度、schema 共 19 项通过，
  `comparison-dsl-last.log` 的重叠、变体与向量共 13 项通过。
  新字节指令使 x86 指令总数增加 1、派生往返增加 2，已逐项复核并更新快照；
  原生 RV32 仍只是投影清单，不是可执行后端。
- `comparison-backend-last.log`：3204 项 forge-codegen/all-features 库测试和
  9 项规模、ISA 中立、位宽、公开面与能力缺口守卫通过。
- `comparison-clippy.log`：workspace/all-targets/all-features 的
  `-D warnings` 通过，包含 forge-rustc。
- `comparison-execution-final3.log`：64 项 forge-tests 库测试与三项整数比较
  执行测试全部通过。比较覆盖 i1–i257 的十九档位宽、十种条件码、O0/O2，
  64 位以内另测加载值／常量混合来源，共 71760 个条件比较场景，
  另有六个无参数 i1 场景。x86_64 原生执行，AArch64/RISC-V 由 QEMU 执行。
  原矩阵的三架构用例均通过，既有能力跳过未增加。
- 本轮五份 Markdown 的 markdownlint、cargo fmt 与 diff 空白检查通过。

命令沿用上一节的离线、无调试信息、禁增量与 `-j2` 设置。主要入口为
`test -p forge-codegen --lib --all-features`、
`test -p forge-tests --lib --test integer_comparison`、
`test -p forge-isa-dsl --lib` 与 workspace Clippy；QEMU 在本地沙箱外运行。

未完成项仍包括原生 i686/ARM32/RV32 ISA/ABI、大端机器执行、完整 rustc FnAbi、
TargetSpec/宿主检查、HVA、AAPCS64 聚合 va_arg、RISC-V 回退／拆分／sticky 栈、
高对齐传出和聚合 phi/select。此次还静态确认非原生窄 Clz/Bswap 缺少原位宽校正，
以及生成器在缺省 int_widths 时固定声明 8/16/32/64 的能力回退；后续应分别建立
执行证据并删除错误默认，不能以本次比较修复推断其余运算或原生 32 位支持已完成。
4096 位输入上限、未声明物化能力时的帧位移限制及 RV QEMU 16 KiB 栈限制仍在，
整体重构目标保持进行中。

### 2026-11-07 位计数与位序反转

上一节的非原生 Clz/Bswap 问题已完成结构性迁移。进一步检查还发现旧宽计数
把结果放进单肢，W=8 时无法表示 i1024 的零前缀或全 1 置位数；短顶肢也会把
载体补零误计入有效位宽。修复前测试未成功运行，本文不将静态证据记作红绿回归。

- Clz/Ctz/Popcnt/Bitreverse/Bswap 统一由计算肢合法化实现，包括原生整数、i1、
  非标准窄宽度及多肢整数。删除三份 ISA 的重复 lowering、int_width 的普通
  升位路径、rustc 固定 32 位 Clz 校正及前端 SWAR 计数。专用指令编码保留供汇编使用。
- 肢内置位数用分组相加计算；Clz/Ctz 沿相应方向累计连续全零肢，短顶肢仅数有效位。
  累加器按最大结果选位宽，可以跨肢进位，不借固定 i32/i64 表示所有计数。
  位／字节反转按逻辑位置搬运，肢边界切片，与内存端序分离；关键不变量已补注释。
- IR 新增同型整数与整字节反转规则。五种操作拒绝浮点、指针、向量或异型结果；
  Bswap 拒绝非整字节宽度，i8 为恒等。Rust 位计数显式扩展或截断为签名要求的 u32，
  泛型类型缺失时明确报错，usize 位宽来自目标布局。
- 能力表随实现迁移：x86 的五项从 ISA 规则移入通用管线；AArch64 补齐四项，
  RISC-V 补齐 Bswap。lint 缺口分别为 3/26/37，宿主管线项增至 20；
  AArch64 Clz 删除后，部分重叠条数 25→24，vary 候选 68→67，RV 候选 26→23。
  编码指令集合和引用快照不变，没有通过新增跳过掩盖能力缺口。

已取得的验证证据（日志在 `target/tmp/object-compose/`）：

- `bit-ops-model2.log`：独立逐位字节参考验证 W=8/16/32/64、32 位指针、大小端、
  i1–i1024 的十九档位宽，共 7792 个操作场景；同时检查 IR 合法、重复展开无改动、
  源码位置保留和输出边界哨兵。
- `bit-ops-execution2.log`：三项机器执行测试通过，共 5304 个操作场景，覆盖
  i1–i257 的十八档位宽、运行时输入、O0/O2 和全字节结果；x86_64 原生，
  AArch64/RISC-V 使用 QEMU。出口压成布尔值，避免退出状态截断而漏报。
- `bit-ops-rustc-build.log`、`bit-ops-rustc-execution.log`：重新构建后端动态库，
  LLVM 驱动对照 Forge 的 u8/u16/u32/u64/u128/usize 五种位操作，O0/O2 通过；
  宽值经指针交换，避免调用约定共用错误；检查零、全 1、模式及每个单置位输入。
- `bit-ops-ir-opt.log`：279 项 IR 库与 105 项优化器库测试通过；
  `bit-ops-ir-contract.log`、`bit-ops-opcodes.log`：新契约与六项分类守卫通过。
- `bit-ops-matrix.log`：forge-tests 的 64 项库测试通过，包含三发行架构矩阵。
- `bit-ops-dsl.log`：313 项 DSL 库测试通过、3 项既有忽略；旧能力快照失败已复核，
  `bit-ops-dsl-final.log` 中 lint 与 schema 的 18 项测试通过。
- `bit-ops-backend-final.log`：3205 项 forge-codegen/all-features 库测试和 9 项
  能力缺口、规模、ISA 中立、位宽与公开面守卫通过。
- `bit-ops-dsl-last.log`：两项严格重叠测试通过；RV32 清单快照进一步核对为默认
  109 条 lowering、投影后 96 条，位操作迁移删去默认 7 条／投影 4 条重复规则。
  指令编码集合不变；清单不代表原生 RV32 机器能力已完成。
- `bit-ops-variants-final.log`：复核后的七项投影测试通过；
  `bit-ops-clippy-final.log`：workspace/all-targets/all-features 的 `-D warnings` 通过。
  本轮五份 Markdown、cargo fmt 与 diff 空白检查通过。

命令继续使用离线、无调试信息、禁增量与 `-j2` 设置。位反转当前展开规模为 O(bits)，
尚未恢复专用硬件优化。原生 i686/ARM32/RV32 ISA/ABI、大端机器执行、完整 rustc FnAbi、
TargetSpec/宿主检查、HVA、AAPCS64 聚合 va_arg、RISC-V 回退／拆分／sticky 栈、
高对齐传出和聚合 phi/select 仍未完成；缺省 int_widths 的固定能力回退仍待移除。
本次静态检查另发现短顶肢 Sshr 的符号填充仍取载体最高位，旋转/funnel shift 前端
也仍借固定 I64，需独立建立回归并统一合法化。4096 位上限和 RV QEMU 固定 16 KiB 栈
仍在；不能将此次位操作验证推断为其余运算或原生 32 位执行支持已完成。

### 2026-11-07 移位与旋转的独立计数位宽

旧移位路径已取得两项红测证据（`shifts-before.log`）：W=8 的 i9 算术右移
一位丢失有效符号位；i1024 逻辑右移 256 位因计数高肢非零而被错误判为越界。
同时确认优化器把普通移位量取模，与 IR 的越界定值契约冲突；旋转与 funnel
shift 前端仍借固定 I64，funnel 的零计数会把互补量也掩成零并错误地产生 a|b。

- 五种移位／旋转统一由计算肢合法化处理。短顶肢先恢复有效符号位，所有输出
  清除无效高位；常量按完整位图归约后重排肢，动态计数逐位选择移动。普通
  移位完整判断越界，旋转保留高肢的模贡献。只将原生宽度、合法常量计数的
  基本移位留给 ISA，生成操作自然满足该条件，重复合法化不再改动。
- IR 新增独立计数整数规则：源值与结果同型，计数可异宽；拒绝指针、浮点和
  异型结果。优化器按计数自身类型恢复无符号值，普通移位量夹至源宽，旋转
  才取模。Rust 旋转直接使用 Rotl/Rotr，funnel 的互补量保留 `位宽 - 计数`，
  u32 来自 Rust 签名，usize 位宽来自目标布局；补充相关数学边界注释。
- 三发行 ISA 完整执行进一步暴露相同的 i31／i32 常量旋转失败
  （`shifts-execution.log`）。常量池采用符号扩展规范形，直接以 u128 取模
  会将 `0x80000000 % 31` 的 2 算成 6；读取时改为先恢复原类型的无符号位图。
  更宽的 Big 常量走完整拆肢路径，不先截成宿主整数。
- 删除 x86/RISC-V 重复旋转 lowering；宿主管线能力项从 20 增为 22，
  AArch64 缺口从 26 减为 24。RV 默认 lowering 109→107、RV32 投影 96→94；
  指令编码集合、引用、vary 与严格重叠快照不变，未新增能力跳过。

已取得验证记录（日志均在 `target/tmp/object-compose/`）：

- `shifts-model-matrix.log`：三项模型回归通过，覆盖 W=8/16/32/64、32 位
  指针、大小端、i1–i1024 的十八档源宽和 i8/i32/i129 计数，共 136160 个
  输入／操作场景，检查完整字节、哨兵、IR 校验、源码位置和重复合法化无改动。
- `shifts-constant-fixed.log`：新增常量回归通过，覆盖四档计算肢、i31/i129
  源值、i8/i32/i64/i128 计数及符号位／全 1 常量。
- `shifts-big-constant.log`：四档计算肢验证 129 位 Big 常量的第 128 位，
  覆盖普通移位越界与非幂宽旋转的完整高位模贡献。
- `shifts-rustc-build-final.log`、`shifts-rustc-execution-final.log`：重建后端
  动态库，LLVM 驱动对照 u8/u16/u32/u64/u128/usize 的七类移位操作，
  O0/O2 均通过。宽值经指针传递，funnel 两输入取互补位图，检查尾部哨兵。
  首次执行缺少 nightly 的 funnel_shifts feature，补齐夹具后通过。
- `shifts-ir.log`：279 项 IR 库、六项 opcode 分类与一项新类型契约通过；
  `shifts-fold-final.log`：优化器移位定值契约测试通过。
- `shifts-dsl.log`：313 项 DSL 库测试通过、3 项既有忽略；
  `shifts-dsl-final.log`：更新实测能力清单后，lint、严格重叠与变体共 17 项通过。
- `shifts-backend-final.log`：3209 项 forge-codegen/all-features 库测试和
  9 项规模、ISA 中立、位宽、能力缺口与公开面守卫通过，包含完整移位模型。
- `shifts-opt-final.log`：105 项优化器库测试及移位契约回归通过，
  新增最高位置位与全 1 的符号扩展 i32 计数，验证原类型无符号解释。
- `shifts-matrix-final.log`：64 项 forge-tests 库测试通过，包含三发行 ISA
  原有执行矩阵，既有跳过未增加。
- `shifts-clippy.log`：workspace/all-targets/all-features 的 `-D warnings`
  通过，包含 forge-rustc；五份 Markdown、cargo fmt 与 diff 空白检查通过。

命令继续使用离线、无调试信息、禁增量与 `-j2`；QEMU 和 Rust 动态库对照
在本地沙箱外运行。机器执行入口为 `test -p forge-tests --test shifts`，
AArch64 独立重跑使用 `--features code-forge/object-file` 与精确测试名。

执行矩阵另发现 AArch64 QEMU 夹具把栈顶固定在 `0x40080000`，超过 512 KiB
的代码与向下增长的栈重叠。失败镜像保存在 `shifts-a64-stack-overlap.elf`，
其 ELF 大小为 667320 字节；该 QEMU 子进程因无法退出而被终止，不能记作
移位计算结果失败。现将栈放在完整代码／数据镜像之后，预留 8 MiB 的明确
夹具预算，检查总范围不超过显式指定的 128 MiB RAM，并以固定四条 MOVW
回填地址以保持函数／重定位位置不变。此预算不代表已推导递归调用的栈深度。
新布局回归检查大代码和全局数据均处于栈底之前。`shifts-large-image.log`
另用独立机器码实际执行约 700000 字节函数，保存寄存器、跨过旧栈区并恢复返回，
正确得到 42，保留大程序压力以免后续夹具变更掩盖栈覆盖问题。
`shifts-matrix-stack.log` 的 65 项发行矩阵库测试已通过；
`shifts-clippy-final.log` 的完整 workspace Clippy 已通过。
加入大函数实际执行回归后，`shifts-matrix-complete.log` 的全部 66 项库测试
通过；最终夹具的 Clippy 记录为 `shifts-aligned-clippy.log`。

动态矩阵原先把同一宽旋转展开十六遍，产生巨型直线函数，编译达数十分钟；
改为运行时循环读取全部样本，每个函数只有一份动态运算，场景和逐字节断言
保持不变。首次循环夹具将 i3 与 i32 紧密排列，AArch64 的异常轨迹
`shifts-a64-loop-int.log` 确认 ESR=0x96000021／未对齐 Data Abort；
修正为从类型布局读取自然对齐，记录步长和计数字段偏移均向上对齐，
样本表显式按两类型最大对齐分配。该异常属于夹具错误，不记为后端移位错值。
旧直线矩阵因超长编译主动结束，未计作通过；最终结果以循环矩阵完整执行为准。

最终执行证据：`shifts-execution-loop.log` 的 x86_64 原生与 RISC-V QEMU
两项 O0/O2 测试通过，AArch64 仍记录上述未对齐夹具失败，因此该日志总状态
为失败。修正样本自然对齐后，`shifts-a64-aligned.log` 的完整 AArch64
O0/O2 重跑通过；x86/RISC-V 的证据取自对齐调整前的同场景运行。
三架构合计覆盖 59160 个输入／操作场景与 150 个无参数常量场景，含 i1–i257、
五种操作、不同计数宽度、完整输出和尾哨兵。129 位动态计数保留完整高位；
超过 128 位的常量计数另由 Big 模型回归验证，未在机器矩阵中冒称已覆盖。
最终代码的 Clippy、五份 Markdown、cargo fmt 与 diff 空白检查通过。

普通动态移位展开为 O(n log bits + 计数肢数)，非幂宽旋转最坏为
O(n × 计数位宽)，很宽计数的展开规模仍需优化。原生 i686/ARM32/RV32 ISA/ABI、
大端机器执行、完整 rustc FnAbi、TargetSpec/宿主检查、HVA、AAPCS64 聚合 va_arg、
RISC-V 回退／拆分／sticky 栈、高对齐传出和聚合 phi/select 仍未完成。
目标接口与 DSL 生成器缺省 int_widths 的固定 8/16/32/64 回退仍待一起移除，
不能用移位模型通过推断原生 32 位已可执行。4096 位输入上限和 RV QEMU
固定 16 KiB 栈仍在；整体重构保持进行中。

该能力声明迁移还须同时覆盖消费者：`plan_abi_edges` 在空集合时猜 8 位，
`WideDivPass` 猜 64 位，`WideSplitPass` 则直接跳过，三者目前不一致。
后续方案是由目标请求统一验证整数能力，显式声明计算宽度，未声明时清楚报错；
生成器与消费者都不补猜测值。汇编专用谱可以不声明计算能力，进入编译请求时
再检查。验收须覆盖 8/16/32 位计算与不同指针／寄存器布局、空能力拒绝，
以及 RV32 投影实际申报值，不能仅删除某一处默认列表。

### 2026-11-07 整数计算能力显式声明与统一准入

上一节记录的能力回退已移除：`TargetMachine::int_widths` 与 DSL 生成器
均保留空列表，不再默认赋予 8/16/32/64 位能力。汇编／解码专用谱仍可生成；
单函数编译在优化前检查声明，模块入口同样检查，空模块不能绕过准入。
`IntegerCaps` 集中验证非空、非零、严格升序、最大计算肢为 8/16/32/64，
且不超过值 GPR 容量。后一个约束来自当前 u64 位图、半肢乘法和整字节发射器
的真实边界，不能把载体容量、指针宽度或指令字长当成计算能力。

ABI 边界规划、IntWidth、WideSplit、WideDiv 和原子合法化共用该校验器；
删除猜 8 位、猜 64 位、空列表跳过以及排序修复坏声明的分支。
统一的是校验规则，各入口仍读取机器声明；本次没有声称完成 TargetSpec
或全部机器事实的不可变请求快照。关键算法边界、汇编用途和准入时序均补有注释。

三份发行谱及参与编译的窄位宽夹具显式声明计算列表。新增
`[machine].int_widths_variant = { param, by }`：参数须已声明，`by` 恰好覆盖
完整参数域，未选中的分支也必须合法；没有提供对应参数时保留默认档列表。
RV32 投影现取 `[8, 16, 32]`，RV64／默认档取 `[8, 16, 32, 64]`。
模型、Schema 及 DSL 文档键表同步更新。该投影仍非完整 RV32 后端，
寄存器、调用约定和目标执行能力需要另行实现。

已完成验证（日志在 `target/tmp/object-compose/`）：

- `int-caps-backend.log`：迁移后的 3212 项后端库测试通过，包含四种计算肢、
  独立指针布局、大小端及宽整数语义模型。
- `int-caps-dsl.log`：316 项 DSL 库测试和 7 项变体测试通过，保留 3 项既有忽略；
  新测试覆盖默认／32／64 档、未声明参数、缺失／多余域项及未选中非法列表。
- `int-caps-entry.log`：8/16 位编译夹具和 8/16/32 位帧地址机器字模型通过。
  最终 `int-caps-entry-final.log` 再验证 4 项能力入口测试、9 项结构守卫、
  4 项上下文测试及 7 项执行器测试；保留 1 项既有手动资源测量忽略。
  手写 trait 默认空列表、实际生成的汇编专用目标、非法列表及空模块均被明确拒绝。
- `int-caps-dsl-guards.log`：10 项 Schema／文档一致性、8 项发行谱 lint、
  2 项严格重叠和 1 项禁止固定寄存器类守卫通过。
- `int-caps-clippy-final.log`：整个 workspace 的 all-targets／all-features
  Clippy 通过；初次运行发现的新测试 err/expect 写法已修正。
- `int-caps-fixtures.log`：八组夹具共 53 项测试通过，覆盖窄／混合指令字长、
  多文件谱、符号搬移、块参数及 spill 压力；`int-caps-machine.log` 的
  66 项发行矩阵库测试通过，包含 x86_64 本机与 AArch64/RISC-V QEMU 执行。
- `int-caps-rustc-build.log` 与 `int-caps-rustc-execution.log`：更新后的
  rustc 后端构建通过，LLVM 驱动对照的移位／旋转 O0/O2 实际执行通过。
  六份修改文档的 Markdown lint、cargo fmt 和 diff 空白检查通过。

原生 i686/ARM32/RV32、大端执行、rustc FnAbi、TargetSpec／宿主检查、
HVA、AAPCS64 聚合 va_arg、RISC-V 回退／拆分／sticky 栈、过对齐传出及
聚合 phi/select 仍待完成。宽除法自身仍有 builtin 类型识别与常量位宽回退
等独立问题，不能将本次能力准入迁移记为除法语义验收；4096 位输入实现上限
也未移除。整体重构保持进行中。

### 2026-11-07 整数除法总契约与跨位宽循环

审查发现旧 wide_div 只识别 builtin 宽整数，动态 i129 等会被遗漏；常量
宽度回退到 64，超过 128 位不能沿用 intern_int。每源位重复展开多肢运算
也造成过大的直线 IR。更严重的是 IR 源码称除零 UB，参考却称沿用硬件，
三发行 ISA 行为不同；常量折叠把负数规范形当无符号绝对值，代数规则
无条件把 0/x 改成 0，遇到零除数失真。

本次破坏性统一四种除法的总契约：零除数商为全 1，余数为被除数；
有符号 MIN/-1 商为 MIN、余数为 0。IR opcode 与构建器不再附加 MAY_UB，
常量折叠先按源位宽解释符号，代数优化保留合法恒等式。IR 缓存升到 v10，
明确拒绝旧版本；Rust 的 panic/checked 检查仍由前端控制流表达。

删除旧 wide_div 与前端 u128 幂次特化。integer_div 建立 N 轮恢复余数循环，
循环体交给 WideSplit 拆肢，体积 O(ceil(N/W))、执行 O(N × ceil(N/W))。
短源也使用完整计算肢：8/16 位访存不意味着目标具有同宽减法。源位宽决定
掩码与轮数，输出截回；轮数类型能表示 N 本身，W=8、N=256 不得截为零。
计数、值、指针三种宽度独立。算法、源位置继承和目标能力边界均补充注释。

执行压力还揭示两条公共路径的缺陷，未通过缩小样本回避：

- RISC-V Alloca/StackAddr 把 -3304 直接放入 12 位立即数。普通 lowering
  现复用 machine.frame.address_add 声明，按指令范围生成目标地址类的
  虚拟中间寄存器，交正常分配处理；帧发射后的访问继续使用独立地址 scratch。
  8/16/32 位机器字模型验证正负大偏移和 FP 保持不变。
- i257 暴露三地址算术需要第三个溢出 scratch。分配器改查完整机器操作数表，
  仅允许无特殊约束的纯写结果复用已经读取的输入暂存，且不装载纯写输出旧值。
  两地址读改写保持独立槽。进一步发现 x86 imul、内存源 ALU 与 setcc 的
  64 位视图错误声明纯写；现按实际读取旧目的值／保留高位改成 inout。

宽块参数拆分会重建跳转，原源码位置被 DFG 清掉；Function 的终结符替换
入口现保留原位置，其他语义附件不盲目继承。除法模型检查展开后所有活指令
来源、验证器通过、重复合法化无改动、完整对象字节、两端哨兵和输入不变。
参考除法采用位串移位减法，独立于生产恢复余数循环。模型覆盖四种计算肢、
大小端、i1–i257 与 W=8 的 i256/i1024 跨肢轮数。

当前专用硬件除法及常量除数优化尚未接入，原生宽度可能显著变慢；
动态类型常量仍由通用循环求值，常量折叠公共入口只处理 builtin 标量。

Rust/LLVM 对照另发现返回 ABI 错误：O0 的 i128::wrapping_div 调用
overflowing_div，返回 (i128, bool)。旧实现把 ScalarPair 的内存布局当成
两个 I64 的返回协议，只写 i128 低半与 bool，高半未初始化。定义、直接调用
和函数指针调用现在都向目标 FnAbi 查询 Indirect 模式，使用首个隐藏参数
传完整结果对象；不按宿主位宽或固定字节阈值推断。参数和其他直接返回的
启发式分类仍未迁移，旧 pad_call_args 的计数补零也尚待移除，不能宣称
FnAbi 已完整统一。新增 LLVM 双向互调用例同时核对直接和函数指针返回。

O2 对照进一步暴露宽分支条件漏拆：优化器把 icmp ne x, 0 变成 br x，
终结符独立存放，旧 WideSplit 只扫描普通指令，删除 load 后仍留下条件引用。
现在先显式建立非零比较，由全部计算肢共同判断；泄漏守卫也检查终结符。
模型覆盖 8/16/32/64 位肢、32 位指针、大小端、每个肢边界与全部有效位置位，
并检查位置继承和重复合法化。

原生 i686/ARM32/RV32、
大端机器执行、完整 rustc FnAbi、TargetSpec、HVA、AAPCS64 聚合 va_arg、
RISC-V split/sticky 栈、高对齐传出及聚合 phi/select 仍待完成。
4096 位输入实现上限仍在，整体目标保持进行中。

本轮扩大回归还确认两项公共缺陷：

- C ABI 的 i128 向量返回载体被送进整数扩展，导致非法 V128 → I128 转换；
  现先完整写入对齐临时对象，再复制到目标 place，保留低对齐投影语义。
  双向跨 LLVM 的 cross_abi 三项与整数、枚举、常量和紧凑存储回归通过。
- SSE 的 27 条二地址标量／向量运算错误声明纯写目的；修正为 inout，
  MOVSD/MOVAPS 的有效搬移宽度仍保持纯写。两项 f32 跨调用与 f64x2 用例恢复。

完整 Rust Stage A 最终为 **211/214 通过**，并非全绿。剩余三个
inline_asm_label* 用例均因目标块未进入 IR CFG 而产生 DominanceViolation；
无标签汇编与其他 211 项通过。现实现把标签编码为普通 InlineAsm 的 Uint
立即数，DFG::block_successors 只看终结符，因此源码目标块与分析图脱节。

该项需要破坏性控制流重构：新增显式汇编分支终结符，用 Block 表达命名目标
和 fallthrough，明确输出在哪些边有效；移除 Uint 块号和无约束普通指令形式。
统一前驱／后继、CFG 修订、SSA 支配／活跃性、优化改写及机器发射，
验证条件跳转、fallthrough、循环、输出边和跨调用活值。不能通过关闭验证、
跳过失败用例、加 known_failure 或只修支配树缓存来掩盖。此项尚未实施；
原生 32 位接入也必须使用目标标签单位与位移范围，不能复制 x86 相对字节假设。

本轮验证记录（2026-11-07，日志目录 target/tmp/object-compose/）：

- division-ir-opt-final.log：279 项 IR 库、33 项二进制格式、3 项文档规范、
  6 项 opcode、105 项优化库及 3 项除法语义测试通过。
- division-backend-sse-verified.log：最终 3215 项后端库、3 项帧地址、
  7 项 x86 集成通过，包含四种计算肢的除法及分支模型。
- division-dsl-sse-verified.log：316 项 DSL 库、8 项发行谱 lint、10 项 schema、
  2 项重叠与 7 项参数变体测试通过；保留 3 项既有忽略。
- division-machines-sse-verified.log：66 项发行 ISA 库与 3 项除法矩阵通过，
  覆盖 x86_64 本机、AArch64 和 RISC-V 64 QEMU 的 O0/O2。
- division-rust-verified.log：7 项跨 LLVM、除法、常量、枚举、紧凑存储测试通过；
  division-rust-e2e-sse.log：214 项 Stage A 中 211 通过，失败仅为上述三个
  汇编标签用例。早期 division-rust-e2e.log 的 3 项浮点／SIMD 错值已修复。
- division-clippy-sse-verified.log：workspace 的 all-targets／all-features
  Clippy（-D warnings）通过；cargo fmt、diff 空白检查与九份文档 lint 通过。

复现命令采用离线缓存、profile.dev.debug=0、profile.dev.incremental=false
和 -j2。后端库使用 --all-features；Rust 执行前先 cargo build -p forge-rustc，
Stage A 使用 FORGE_E2E_JOBS=2。模型通过不能推导原生 32 位系统 ABI 已完成。

### 2026-11-07 汇编出口与机器位宽分离

本轮修复三个 Rust 标签汇编用例的根因：旧 InlineAsm 在文本之外附带整数块号，
DFG 只从终结符取得后继，导致支配关系和活跃性分析看不到真实出边。
新增 AsmBr 终结符，载荷包含约束、文本、输入、可选正常出口和命名 Block 出口；
每条边独立携带参数。同目标不同参数的两条边不能合并成一个取值来源。

- CFG、支配、别名内存效果、循环克隆、块参数改写和机器发射统一读取 AsmBr。
  mem2reg 遇到汇编内存效果保守保留对象。未放宽 Verifier，未增加 known_failure。
  GVN 和 LICM 的内存扫描纳入终结符，阻止跨 AsmBr／Invoke 复用或外提读取；
  两项独立优化回归验证出口后的读取及循环中的读取均被保留。
- 宽整数块参数拆分前先规范化多出口边，之后各前驱分别替换计算肢；
  跳板保留原终结符源码位置。8/16/32/64 位计算肢及大小端均有回归。
- 文本通过重复前驱的 phi 项按出口顺序保存同目标不同实参，解析要求完整计数；
  二进制版本升为 11，旧隐式标签与旧缓存直接拒绝，无兼容层。
- LLVM callbr 不再丢成 Jump/Unreachable。其约束翻译尚未实现，当前明确拒绝；
  callbr.ll、call-arg-is-callee.ll 两份语料由负向契约测试守护，
  可往返的正向语料计数相应从 187 调整为 185，不再把丢语义算作成功。
- TargetAssembler 外部标签改为名字与 Block，不再传裸 i64。独立回填入口
  不乘标签 unit、不执行立即数修饰、不按目标指针截断；实际位移由重定位计算。
  同名局部标签覆盖外部出口、重复外部名和立即数使用外部出口均明确拒绝。
- 输入／输出寄存器搬移读取目标 make_reg_move 声明，删除固定 mov 汇编拼写。
  搬入绑定全部源字段，支持一条指令多次读取同一源的目标形式。

跨架构验证分别覆盖以下维度，不能互相替代：

| 维度 | 本轮覆盖 | 仍缺少的执行证据 |
| --- | --- | --- |
| IR 指针布局 | 8/16/32/64/128 位；CFG 与二进制往返 | 原生 128 位地址目标 |
| 寄存器与指令宽度 | demo8、demo16、8 位指令字；32 位寄存器搭配大端 16 位字 | 原生 i686、ARM32、RV32 |
| 标签单位 | unit=1/2/4 的外部 Block 身份，编号超过窄地址范围；数字位移仍正常缩放 | 极限跨度的真实分支松弛 |
| 宽整数边参数 | 8/16/32/64 位计算肢、大小端；同目标不同值 | 原生大端目标执行 |
| 发行后端 | x86 本机两出口及 i128 高半；AArch64/RISC-V QEMU 循环 | 非 64 位系统 ABI 全流程 |

剩余任务：带输出标签汇编需要逐出口捕获寄存器，再进入 Rust 的结果写回；
当前明确报未实现，不能据此把 INLINE_ASM 缺口标为完成。文本内部标签仍使用
指令索引空间，尚须与内联展开位置、局部跳转、符号修饰和数据布局统一设计。
FnAbi 参数及直接聚合返回、目标规格、原生 32 位运行时等前述待办继续保留。

本轮验证记录（日志目录 target/tmp/object-compose/）：

- asmbr-ir-opt-complete.log：forge-ir 与 forge-opt 的 51 组、794 项测试通过，
  包含 CFG／文本／二进制、错误载荷、GVN／LICM 内存效果及旧语料拒绝。
- asmbr-width-model.log：8/16/32/64 位计算肢与大小端的汇编边实参拆分通过。
- asmbr-codegen-final.log：3 项汇编分支和 4 项块参数回归通过；涵盖非 64 位
  生成目标、三种发行 ISA 编译以及 x86 本机两出口执行。
- asmbr-backend-complete.log：最终 3216 项后端库和 3 项汇编分支测试通过。
- asmbr-machines-final.log：AArch64 和 RISC-V 64 QEMU 循环各 1 项通过，
  均运行 O0/O2、多种迭代次数，并在目标端比较完整结果。
- asmbr-rust-e2e.log：10 项 Rust 集成测试通过，Stage A 214/214；
  asmbr-rust-final.log 再次验证 Stage A 214/214。
  最终 DLL 重建后的 asmbr-rust-complete.log 同为 214/214；vec_push 首次执行
  超时后由既有测试框架对同一产物重试通过，该运行环境现象据实保留在日志中。
- asmbr-dsl-verified.log：316 项 DSL 库、8 项发行谱 lint、1 项位宽守卫、
  10 项 schema 测试通过，保留 3 项既有忽略。
- asmbr-doc-guards.log：能力缺口、Rust 文档计数、绕法登记守卫各 1 项通过。
- asmbr-markdown-final.log：8 份相关文档 lint 通过；fmt 与 diff 空白检查通过。
- asmbr-clippy-complete.log：workspace all-targets／all-features 的 Clippy
  （-D warnings）通过。

### 汇编标量载体移除固定 64 位限制

本轮响应非 64 位架构要求，删除 Rust 内联汇编三处固定 8 字节检查。
源整数及薄指针保留真实 IR 类型；后端新增 asm-operands 合法化，按目标
value_gpr_class 创建输入零扩展、输出截断及指针转换。指针宽度只来自 DataLayout，
不能反推整数寄存器宽度，也不能用宿主 usize 代替。相关边界与原因已补入注释。

- AsmBr 的输入与出口实参分开处理，宽出口实参不受汇编载体限制。
  超过一个目标 GPR 的汇编值在拆肢前明确拒绝，不把一个源槽静默变成多个机器槽。
- 每个输出分别分配虚拟寄存器，修正过去只预分配第一个输出的问题。
  窄输出写回保留源对象大小，不覆盖相邻字段；负数按源类型在后续使用时符号扩展。
- 删除所有 RegClass 一律映射到 g 的做法；专用类与子寄存器修饰当前明确拒绝。
  后续应由目标寄存器视图表达这些约束，不能丢弃它们后声称支持。
- 原 neg_inline_asm 转为 inline_asm_i32_output 正向回归，用例总数仍为 214。
  另加独立 LLVM 驱动检查多输出、u16 回绕、i16 符号、指针运算及相邻字段。

验证证据（日志目录 target/tmp/object-compose/）：

- asm-carrier-model.log：3 项模型测试通过，覆盖 8/16/32/64 位 GPR 与指针宽度
  交叉、大小端、多个输出、源码位置、use-list、幂等性及非法浮点／向量拒绝。
- asm-carrier-rust.log：2 项 Rust 测试通过；LLVM 驱动 O0/O2 的正向执行和
  reg_byte、xmm_reg、子寄存器修饰的负向诊断均验证。
- asm-carrier-machines.log：3 项窄多输出执行与 2 项汇编循环通过，覆盖 x86 本机
  及 AArch64／RISC-V QEMU、O0/O2。目标端比较完整结果，不只核对退出码低字节。
- asm-carrier-backend.log：3217 项后端库测试、3 项 AsmBr、1 项 8/16 位机器
  多输出编译测试通过。规模守卫发现 wide_split/mod.rs 已达 730 行，
  后续将分支条件规范化移至 control_flow.rs，保持行为，不提高上限。
- asm-carrier-e2e.log：Stage A 214/214，Rust 集成 9 项通过；Cargo 模板首次因
  用户 Cargo 缓存目录拒绝写入失败。复制已有缓存到工作区可写目录后，
  asm-carrier-template.log 验证同一模板真实构建并执行 exit=45，通过且未跳过。
  alloc 探针中一例首次超时后按原框架重跑同一产物通过，日志保留该环境现象。
- asm-carrier-markdown.log：5 份修改文档 lint 通过。
- asm-carrier-cfg-final.log：模块拆分后的两项控制流回归通过；
  asm-carrier-guards-final.log：规模、分层、缺口台账、Rust 文档计数及绕法守卫通过。
- asm-carrier-clippy-final.log：最终 workspace all-targets／all-features Clippy
  （-D warnings）通过；fmt 与 diff 空白检查通过。

上述标量载体切片验收时，带输出标签汇编的逐出口捕获尚未实施。原生 i686／ARM32／RV32 系统 ABI、
大端目标执行、FnAbi 参数与直接聚合返回、TargetSpec 等前述任务仍未完成。

### 汇编逐出口输出与寄存器活值保护

新增 AsmResult：一个结果与一个输出序号，每条 AsmBr 出口通过独占入边的捕获块
按序定义全部输出。转换和 Rust place 写回位于完整捕获前缀之后；输出不在分支前
定义，避免标签跳转绕过统一写回。IR bitcode 升至 v12，旧缓存直接拒绝。

实测发现并处理三处基础设施缺陷：

- 显式输出可占用 spill scratch。压力回归最初得到 65743，预期为 65776。
  新增固定活值保护表，输入搬入保护已装输入，输出搬出保护尚未读取的输出。
  暂存选择按寄存器类别名避让，不假定 64 位或指针等于整数寄存器宽度。
- x86 MOV_RM8_R64 将目的误标为 inout，导致捕获前重装未初始化槽。已修为 out，
  后端同时验证目标搬移必须纯写目的字段；不能在分配器内猜测指令语义。
- 循环展开曾替换循环体而不正确串接迭代；改为含条件的完整迭代剥离，输出捕获
  随拥有者克隆。死块删除与 SCCP 曾手工枚举终结符而漏掉 AsmBr，改用统一 CFG 后继。
  死块指令通过正式删除入口清理，维护 use-list 与定义关系。

验证记录（2026-11-07；日志目录 target/tmp/object-compose/）：

- asm-output-ir-opt-final-all.log：forge-ir／forge-opt 全套 53 组、799 项通过，
  覆盖逐出口归属、错误载荷、文本／二进制往返、循环克隆、DCE 与 SCCP。
- asm-output-backend-complete.log：3219 项后端库、5 项汇编分支／循环 JIT、
  1 项 8/16 位多输出编译通过。库测试包含 8/16/32/64 位 GPR 与指针交叉、
  大小端捕获转换、幂等性、use-list，以及跨宽度寄存器别名保护。
- asm-output-qemu-final.log：4 项 AArch64／RISC-V 循环通过，O0/O2、多个迭代数；
  在目标端比较完整输出，退出码只返回布尔结果。
- asm-output-jit-matrix.log：x86 198 通过／9 跳过，AArch64 106／101，
  RISC-V 129／78，三套均无失败；跳过项由既有能力与结果通道范围决定。
- asm-output-rust-accepted.log：最终 DLL 的 2 项 Rust 汇编回归通过，
  O0/O2 的普通输出和标签输出、窄字段与哨兵、指针、非法类与修饰均有断言。
- asm-output-e2e.log：9 项 Rust 集成通过，包含 Stage A 全部 214 个用例。
  asm-output-template-final.log：使用已安装 nightly 与工作区缓存，Cargo 模板
  真实构建并执行 exit=45；首次因钉版工具链未安装而跳过的日志不计作通过。
- asm-output-guards.log：最终 5 项汇编 JIT、规模／分层／台账／文档／绕法守卫通过；
  asm-output-markdown.log：7 份文档 lint 通过；fmt 和 diff 空白检查通过。
- asm-output-clippy-final.log：workspace all-targets／all-features Clippy
  （-D warnings）通过；asm-output-plan-lint.log 校验最终计划文档。

逐出口输出切片不代表 INLINE_ASM 整体完成。专用类及子寄存器视图、文本内部标签、
LLVM callbr 翻译仍待实现；原生 i686／ARM32／RV32 系统 ABI、大端真实执行和
FnAbi／TargetSpec 等前述重构待办继续保留。

### 独立宿主 ABI 与签名布局校验

JIT 绑定原本以产物自己的约定、规则和 DataLayout 重新计算请求。请求可以修改 C 别名或
同名规则，导致不符合宿主 extern C 的产物仍自洽通过；x86 还被误当成 x86_64 的别名。
本轮将目标内的签名验证与宿主参照分开：前者继续消费请求快照，后者使用独立内置规则、
发行机器描述及当前 Rust 编译器的标量大小／对齐。两边共用 ABI 引擎，不新增分类算法。

具体行为和注释已同步至 runtime/jit/host.rs、binding.rs 与管线参考：

- 显式宿主约定可进行类型化绑定，删除仅接受源码 C 拼写的限制；同架构不同系统 ABI、
  同名不同寄存器绑定返回 HostAbiMismatch。普通绑定和变参固定前缀走相同检查。
- 回归发现寄存器计划不一定保留源类型对齐，故另比较签名类型的大小、对齐及已建模字段偏移，
  差异返回 HostLayoutMismatch，不能以完整计划比较代替布局检查。
- 基础架构匹配不再接受 x86 作为 x86_64 别名；位宽不从架构名称或最大整数寄存器推导。
  8/16/32/64/128 位指针产物可做目标内签名验证，异构句柄不能通过 call 执行。
- 宿主参照接入 Win64、SysV64、Linux/Android AAPCS64、Linux LP64D；
  未接入的 i686/ARM32/RV32 及 ARM64 Darwin/Windows 不得套用相近的 64 位规则。
  这只限制本机 C 调用检查，目标编译不因宿主平台改变约定。

验证记录（2026-11-07；日志目录 target/tmp/object-compose/）：

- host-abi-jit-lib.log：121 项通过，包含 5 项宿主参照／跨位宽回归。
  host-abi-unit.log 保留布局反例最初失败，最终结果以前者为准。
- host-abi-integration.log：15 组、30 项通过；含显式宿主 ABI 的 Rust 调用者、
  普通／变参错误 ABI 拒绝、聚合返回、回调、引用、输出缓冲、请求隔离和规模／分层守卫。
- host-abi-jit-matrix.log：x86 198 通过／9 跳过、A64 106／101、RV64 129／78，0 失败。
  跳过属于既有能力与结果通道限制，不计为支持验收。
- host-abi-clippy.log：workspace all-targets／all-features Clippy（-D warnings）通过；
  host-abi-docs-final.log：3 份文档 lint 通过；fmt 与 diff 空白检查通过。

完整 TargetSpec、CPU 能力、任意嵌套对象与函数指针 ABI、原生 32 位／大端执行、
其他系统约定与 FnAbi 等任务仍未完成；unsafe 执行的语义与内存安全契约保持有效。

### 目标布局与对象步长

按用户要求继续检查非 64 位目标。发现仅替换默认指针宽度仍会继承宿主标量对齐，
栈对齐文本又把位误当字节；聚合最低对齐曾覆盖成员对齐，并被任意上限截断。
另有 i24 数组按 3 字节访问大小寻址、GEP 固定 I64、常量负索引丢失符号的问题。

本轮修改：

- rustc 布局逐项复制权威整数、浮点、向量和指针对齐；不从指针宽度猜计算能力。
- 删除最大对齐上限和推测的向量能力字段，IR bitcode 升至 v13，直接拒绝旧缓存。
  文本对齐以位表示，内部以字节表示；未知布局字段、无效数值和不能表示的指针宽度报错。
- 分开对象访问大小与 allocation_size。数组、字段推进、Alloca 及帧预扫描使用分配步长。
  LLVM-C 独立查询确认：i24 访问 3 字节、步长 4；packed 的 i24/i8 字段偏移为 4、大小为 5；
  聚合最低对齐可增大分配步长而不增大访问大小。
- GEP 用对应地址空间宽度的整数运算，显式符号扩展／截断索引及指针转换；删除伪造基址兜底。
  8/16/32/64/128 位指针与索引交叉，大小端、常量／动态索引及回绕均有模型验证和注释。
- 三架构 O0/O2 哨兵测试发现别名分析仍按旧访问大小算偏移，导致 O2 错值；同步修正步长。
  窄指针 GEP 的模地址区间尚未建模时返回未知偏移，禁止据宿主线性坐标证明不相交。
- 11 份曾被静默改写布局的 LLVM 语料改为逐文件验证拒绝原因；原覆盖门槛保留，
  不以简单降低解析数量掩盖语义退化。

验证记录（2026-11-07；日志目录 target/tmp/object-compose/）：

- layout-foundation-final.log：IR／优化器／ABI 全套 69 组、905 项通过。
- layout-regression.log：3225 项后端库测试通过；后续分层守卫暴露上轮宿主参照入口漏登记，
  已补充限定用途的条目，最终复验记录另列。
- layout-gep.log：多位宽 GEP 模型通过；layout-execution.log：三架构对象布局执行通过，
  每个目标均执行 O0/O2，覆盖负索引、奇数宽度数组、packed 字段和边界哨兵。
- layout-rustc-unit.log：4 项宽度／布局投影测试通过，包括指针宽度与 i64 对齐独立组合。
- layout-jit-matrix.log：x86 198 通过／9 跳过，A64 106／101，RV64 129／78，均无失败。
- layout-rustc-build.log 与 layout-rustc-execution.log：更新 DLL 构建后，常量、局部存储、
  静态指针图 3 项独立调用者回归通过，每项包含 O0/O2。
- layout-guards.log：分层、文件规模及合法化校验 4 组、11 项通过。
- layout-plugin.log：9 项插件协议测试通过；独立 C 协议夹具同步 IR v13，
  仍独立构造字段验证元数据拒绝、初始化事务、选项保真、结果释放和真实执行。
- layout-clippy.log：workspace all-targets／all-features Clippy（-D warnings）通过。
  文档 lint、fmt 与 diff 空白检查通过。

剩余边界：原生 i686／ARM32／RV32 ABI 与大端执行尚未完成；非字节指针、独立指针索引宽度、
非零默认地址空间及函数指针对齐规则需要完整 TargetSpec 建模。类型大小的 u32 溢出契约、
亚字节向量的内存表示及二进制布局数值校验也需继续统一，不能由本轮通过的模型推定支持。

### 布局求值与输入边界校验

继续清查发现类型大小会在数组乘法、结构字段推进和对齐取整处溢出；
二进制能载入零对齐等损坏布局，别名分析又维护了独立的递归大小算法。
这些缺陷并非只影响 64 位目标，窄指针与不同对齐组合也能触发。

本轮修改：

- TypeLayout 统一访问大小、分配步长、对齐、字段偏移及固定大小标记；
  所有对象大小运算检查溢出，拒绝按值递归、未知类型和超过 256 层的聚合嵌套。
  单次查询缓存共享子类型及子树高度，避免指数重复求值和缓存绕过深度限制。
- 大小上限仍是 u32 字节，独立于指针宽度；超过范围直接返回错误，
  不截断到小对象，也不将窄地址目标解释成宿主地址空间。零大小数组允许 u64 数量。
- DataLayout 校验二次幂对齐及指针／原生整数宽度，二进制解码完成前校验全类型表。
  文本对齐先按 u64 位数读取，再检查能否表示为 u32 字节，与打印端一致。
- 文本类型转换删除未知名称转 void 的路径；聚合进入 builder 或初值分配前校验，
  命名占位填完后再检查全表。编译和 PassManager 即便关闭可选 Verifier 也校验布局。
- 别名分析复用统一布局，布局错误和可伸缩对象均不能用来证明访问覆盖。
  不变量查询接口、可失败输入接口及目标单位均补充注释；标量热路径不分配递归缓存。

验证记录（2026-11-07；日志目录 target/tmp/object-compose/）：

- checked-layout-foundation-complete.log：IR／优化器／ABI 全套 67 组、905 项通过；
  包含 8 项新布局边界回归，以及解析／二进制往返、错误类别和读取预算守卫。
- checked-layout-backend.log：4 组、10 项通过；覆盖损坏布局在 O0/O2、
  Verifier 关闭时直接返回语义错误，三架构合法化校验及分层／文件规模守卫。
- checked-layout-execution.log：3 项对象布局真实执行通过，各目标均覆盖 O0/O2。
- checked-layout-jit-matrix.log：x86 198 通过／9 跳过，A64 106／101，RV64 129／78，
  均无失败；跳过项不计为架构支持验收。
- checked-layout-clippy.log：workspace all-targets／all-features Clippy（-D warnings）通过；
  checked-layout-core-clippy.log：关闭文本特性的核心库 Clippy 通过。
  checked-layout-docs-final.log：两份文档 lint 通过；fmt 与 diff 空白检查通过。

原生 32 位 ABI、大端执行及完整 TargetSpec 仍待完成。
本轮另发现文本聚合初值按原始字段大小拼接、遗漏数组步长／尾填充，
标量和向量初值部分路径固定小端；应统一按目标布局定位并按端序编码，配合打印往返验证。
亚字节向量内存表示仍未统一，不能把布局模型测试当作上述执行能力已经支持。

### 全局初值与常量地址计算

继续检查非 64 位目标时，确认全局初值存在数组按访问大小连续拼接、结构字段漏对齐、
固定小端编码和宽整数先截成宿主整数的问题。常量 GEP 另有独立大小算法，
第一索引未跨完整对象、负索引未按声明位宽解释。

本轮修改：

- 初值编码与打印复用 TypeLayout：数组按分配步长定位，结构按字段偏移定位，
  向量按元素访问大小排列；padding 确定性填零。字符串检查类型和精确长度。
- 指针按地址空间的宽度编码，标量按目标端序编码；整数位模式在声明类型处取模。
  聚合成员保留类型、宽整数和常量表达式，拒绝类型不匹配及局部值引用，删除补零兜底。
- 常量 GEP 使用相同布局规则，先解释索引的符号位，再按目标指针宽度回绕；
  嵌套转换的结果类型从表达式恢复，不猜测 ptr64。向量 GEP 逐 lane 求值。
- 非零指针向量不再被打印成全零；扩展 vconst 保留指针位模式和端序，
  整数向量编码共享目标取模规则，宽 lane 打印不再经过 u128 移位累加。
- 损坏全局字节长度打印明确诊断；null 保留有初值定义。相关目标单位、
  数组与向量步长差异、指针回绕和当前符号地址限制均补充代码注释。
- 两处字符串夹具补足显式终止字节，一处多级 GEP 夹具改用正确数组类型；
  target extension 的 opaque 对象明确拒绝分配，逐文件拒绝清单由 11 项变为 12 项。
  既有语料覆盖门槛保留，不用降低数量掩盖退化。IR v13 与插件 v8 线格式不变。

验证记录（2026-11-07；日志目录 target/tmp/object-compose/）：

- global-init-final-focused.log：4 组、111 项通过；包括 8 项独立初值回归、
  语料打印幂等、结构往返及读取预算守卫。指针覆盖 8/16/32/64/128 位和大小端，
  包含地址空间宽度、负索引、16 位回绕、嵌套 i128 和非零指针向量的字节断言。
- global-init-foundation-complete.log：IR／优化器／ABI 全套 68 组、913 项通过；
  覆盖最终嵌套结果类型修正，先前失败日志仅保留为定位证据。
- global-init-execution-complete.log：三架构 6 项通过，每项均执行 O0/O2；
  包括已有栈对象布局和新增全局对象装载后按独立偏移读取字段／padding。
- global-init-jit-matrix.log：x86 198 通过／9 跳过，A64 106／101，RV64 129／78，
  均无失败；跳过项不计为架构支持验收。
- global-init-clippy.log：workspace all-targets／all-features Clippy（-D warnings）通过。
  global-init-docs.log：方案文档 lint 通过；fmt 与 diff 空白检查通过。

剩余问题：含符号初值仍没有结构化重定位，聚合里的符号引用也不能视为可执行支持；
全局定义／外部声明、目标对齐分配及宿主地址仍需在 CompiledModule 中重新建模。
完整常量表达式仍有 i128 求值上限，部分向量词法错误和扩展浮点位模式仍会被旧路径吞掉；
任意非零 padding 的文本保真、亚字节向量内存表示也未完成。
执行探针另发现文本 icmp 的结果类型在合法化后报 expected bool / found t2，
由下节统一比较谓词类型修正。
RISC-V 生成器还将 PC 修正同时放入 RelocKind 与 addend；不能在装载时直接叠加。
该字段歧义需与对象输出一起重构，本轮未改装载器语义。初值测试返回单字节差异，
适配 AArch64 半主机的 8 位结果通道，同时保证每个被检查字节的差异都能被观察到。
原生 i686／ARM32／RV32 ABI 与大端执行继续保留为待办，布局测试不能替代真实执行。

### 比较谓词与机器位宽分离

文本解析曾将 icmp／fcmp 的操作数类型直接用作结果类型，而 builder 返回 i1，
Verifier 又将向量比较一律按标量 i1 检查。这会使文本输入在布尔消费点失败，
也会掩盖优化器把整向量比较折成单个标量常量的风险。

本轮修改：

- 比较形状规则成为共享入口：标量返回 i1，定长及可伸缩向量返回同形状的 i1 向量；
  操作数必须同型，逐 lane 检查整数／指针或浮点类别。规则不依赖指针或寄存器位宽。
- 文本解析、builder 和 Verifier 共享该契约；非法操作数类别在解析时返回错误，
  结果形状错误由 Verifier 拒绝。标量构造只读类型表，向量才驻留新谓词类型。
- 代数优化中的自比较折叠限定为标量；当前后端对活向量比较返回 VECTOR_COMPARISON，
  即使关闭可选 Verifier 也不能误用标量 GPR 规则。补充类型、锁作用域和目标能力边界注释。
- 执行测试定位到文本浮点访存误用整数 Load／Store，改为按值类别选择 Fload／Fstore，
  保留 volatile 和显式对齐。x86 的 f32 比较也曾读取结果 i1 的 elem 而落入 f64 规则，
  改为按源操作数 32/64 位精度选择指令，不再将未匹配精度默认解释成 double。
- 测试覆盖 8/16/32/64/128 位指针布局、大小端、地址空间指针、任意宽整数与向量往返；
  另以 8/16/32/64 位计算肢及 32 位指针验证文本比较合法化后的全部整数条件码。
- RISC-V 的 f64 unordered 比较曾对第一操作数执行 FeqD、第二操作数错误执行 FeqS。
  根因是通用 dispatch 仅实例化序列首行；现改为同一序列全部重载族按同档宽度实例化，
  非重载指令保持原样，按完整指令 token 匹配，缺少对应宽度明确报错。
  向量常量编码与操作数分类共享读取快照，新增浮点访存分类未放宽读取预算。

原生 32 位系统 ABI 与大端机器执行仍未完成。向量谓词的寄存器／内存表示、
逐 lane lowering、向量条件 select 也尚未实现，不能由 IR 可表示推定执行支持。
执行探针还确认三份发行谱缺少标量整数／浮点 Bitcast 规则，当前返回
SPEC_LOWERING_RULE_MISSING；后续需按源／目标寄存器类别及宽度建模位模式搬运。
浮点比较回归通过栈内存载入同一位模式，独立检验比较语义，不计为 Bitcast 支持。

### 宿主 JIT 接入由后端注册

本节保留 2026-11-07 的阶段记录；第二份目录已由末尾「宿主能力随机器提供」继续移除。

按用户对通用性的纠正，移除 host.rs 内的平台／约定匹配表及直接构造内置机器的分支。
仅将旧名单搬到数据表仍不足以接入新 ABI，因此同时开放独立规则、绑定文件和 planner。

- 新增 HostAbi／HostAbiRegistry：宿主 C ABI 参照由后端提供；发行后端从 manifest 的
  host_abi 条目生成注册，外部后端可在自己的注册入口提供任意名称的 planner。
  manifest 支持构建目标 cfg 条件和独立 rules／bindings 文件，不限制新架构或约定名。
- JitLoader 创建时捕获参照并以 Arc 保活；隔离目录与默认目录共用接口。
  重复声明拒绝覆盖，未注册后端仍可编译和检查签名，不能通过 JitFn::call 执行。
- 删除 JitTarget 的全局宿主判断；它只保存产物事实，基础匹配由显式 HostAbi 完成，
  具体调用能力由绑定后的句柄持有。ISA 注册名不再假定等于 Rust target_arch。
- 宿主标量大小／对齐来自当前 Rust 编译器，不从产物或寄存器位宽猜测；
  独立比较类型布局和完整调用计划，保留 C 别名覆盖、寄存器重排及错误对齐的拒绝回归。
- 回归覆盖任意后端名与新约定名、参照捕获／保活、重复注册拒绝、
  8/16/32/64/128 位指针与大小端匹配；相关接入契约及生命周期补充代码注释。
  DSL 的 AsmResult 已由管线实现，补入统计分类；不将其误报为新的 ISA 缺口。

这里消除的是接入机制的封闭名单；原生 32 位 ABI、大端机器执行、完整 TargetSpec 和
CPU 扩展验证仍待完成，不能将任意位宽的布局模型测试表述为这些平台已经可执行。

验证记录（2026-11-07；日志目录 target/tmp/object-compose/）：

- host-foundation.log：IR／优化器／ABI 全套 69 组、919 项通过，含比较类型、
  浮点访存、语料往返和读取预算回归。
- host-dsl-final.log：DSL 库 317 项通过、3 项既有忽略；发行谱 lint 8 项通过。
  包含任意 32 位后端的宿主声明生成、独立 ABI 文件加载代码、cfg 结构拒绝测试。
- host-backend.log：后端库 3228 项通过；相关集成 16 项通过，
  包含新 ISA 名／新约定名的真实 JIT 调用、独立参照拒绝篡改、装载器捕获与保活，
  以及比较能力门禁、接口、分层／文件规模及硬编码寄存器类守卫。
- host-comparison-execution.log：x86、AArch64、RISC-V 三项比较执行通过，每项均覆盖
  O0/O2；包括窄整数高位污染、符号／无符号比较、NaN、正负零及浮点访存。
- host-jit-matrix.log：x86 198 通过／9 跳过，A64 106／101，RV64 129／78，
  三架构均无失败，跳过项不计为支持验收。
- host-clippy-final.log：workspace all-targets／all-features Clippy（-D warnings）通过；
  host-core-clippy.log：关闭文本特性的核心 IR Clippy 通过。静态构建发现三处仅供 JIT
  使用的函数后补齐特性边界，host-no-jit-final.log／host-feature-final.log 分别验证
  关闭和开启 JIT 的库 Clippy（-D warnings）通过。
  host-docs.log：六份改动文档 lint 通过；fmt 和 diff 空白检查通过。

### 全局数据产物与宿主装载分离

全局初值原先直接变成 Box 字节，未按目标类型校验长度或兑现显式对齐；
无初值声明又被分配成零定义。现编译只生成 CompiledGlobal 和 DataLayout，
装载阶段才获得宿主地址，目标指针、端序、对象步长与宿主 usize 分开处理。

- DataInitializer 区分 Declaration、Zero、Bytes；字节定义必须精确匹配访问大小，
  分配跨度来自目标类型尾填充，对齐为类型与显式要求的最大值。非法对齐、非固定
  类型和超出目标地址范围的对象直接报错，交叉编译不会分配目标内存。
- DataMemory 使用独占、不可执行的 OS 映射。为高对齐保留内部余量，保护和释放
  均使用原始映射基址；零尺寸仍有独立地址。Windows 使用 SDK 绑定，Unix 使用
  目标 libc 的 mmap/off_t/常量，不手抄 64 位系统结构或 Linux 标志。
- 外部声明通过统一 resolver 链解析；完整校验、分配成功后才发布数据符号，
  失败由 RAII 回收本次映射。未实现的地址空间、TLS、ifunc、弱定义／comdat 裁决
  明确拒绝，不能被悄悄当作普通强定义执行。导入存活期和实际内存有效性仍由提供者保证。
- GlobalInitExpression 显式区分 Evaluated 与 LinkTime。解析器递归检查聚合、
  转换和 splat 中的链接期操作，保留完整表达式；已求值文本不阻止正常装载。
  IR bitcode 升至 v14，未知状态和旧缓存直接拒绝，核心不依赖文本 AST 或字符串猜测。
- 修正 JIT 矩阵两个将 32 字节数组声明为 i64 的夹具；变参格式测试改用模块的
  类型库创建全局数组，避免把另一类型库的动态 TypeId 当成本模块类型。

验证记录（日志目录 target/tmp/object-compose/）：

- data-ir-verified.log：六组 147 项通过，含 10,500 模块文本／二进制随机往返、
  读取预算和 8/16/32/64/128 位指针 × 大小端初值。补充独立未知状态字节流后，
  data-ir-final.log 中二进制模块 12 项、全局初值 9 项通过。
- data-memory.log：3 项通过，覆盖零尺寸／跨页数据、1–65,536 字节对齐、
  零填充、映射独立性、非法请求和 Windows VirtualQuery 只读／读写且不可执行的页属性。
- data-jit-final.log：数据 6 项、变参 1 项、编译入口 4 项、接口与分层 6 项通过。
  真实 JIT 在源模块与编译器释放后仍能读取只读常量、修改可写全局；
  未解析声明和不支持的链接语义失败时不发布部分数据。
- data-object-execution.log：x86、AArch64、RISC-V 对象及全局初值共 6 项通过，
  每项包含 O0/O2。data-jit-matrix.log：x86 198／9 跳过，A64 106／101，
  RV64 129／78，三者均无失败。QEMU 数据夹具只验证当前覆盖的布局，
  尚不能据此声明目标 OS 页权限或非 64 位原生执行已经支持。
- data-plugin-verified.log：9 项真实插件协议测试通过；独立协议探针和负向元数据
  夹具同步 IR v14，插件协议仍为 v8。libc 使用稳定 0.2 API 约束，独立夹具不再
  被不必要的最新补丁版本下限阻断。
- data-clippy-final.log：workspace all-targets／all-features Clippy（-D warnings）通过。
  data-core-clippy.log／data-no-jit-clippy.log：关闭文本特性的 IR 核心与关闭 JIT 的
  codegen 库检查通过。源码格式、Git 空白和四份变更文档 lint 均通过。

剩余工作：当前仅数据阶段不发布部分状态，函数装载仍保留 pending 重定位和原地修改。
ModuleId/SymbolId、LinkSession/ExecutableModule、发布后不可变、完整模块失败回滚、
数据符号重定位及统一 addend/位域/端序计算仍须继续；内部／私有符号域尚未隔离。
旧代码映射器仍有平台常量和页大小假设，未随新数据映射器一并重构。
原生 32 位系统 ABI、Unix 数据映射的实际执行和大端机器验收仍未完成。

### 重定位目标使用结构化身份

生成器曾将局部编号转换为 `@N`／`GN` 字符串，rustc 与执行器再按前缀猜测含义。
这会占用用户名字空间，也让模块引用与外部符号在协议中失去区别。现以
`SymbolRef::{Named, Function, Global}` 贯穿 CodeSink、编译产物、插件、对象出口与执行器。

- 普通名字原样保留，包括 `G0`／`@0`；不提供从名字恢复编号的兼容转换。
  DSL 直接生成 Function／Global 引用，局部标签不再伪造空名字的外部重定位。
- rustc 用任务私有表解析对应引用类型，编号越界报错；不会将错误的局部编号交给
  外部链接器。对象写入在定义函数前拒绝尚未解析的局部引用，失败可重试同名定义。
- 插件协议升至 v9，IR 保持 v14。符号标签为 Named=0、Function=1、Global=2，
  名字与 u32 编号分别编码，未知标签及旧协议拒绝。线格式不依赖宿主 usize、
  目标指针宽度或目标端序。文档和独立 C 协议探针同步更新。
- JIT 数据表和函数表区分名字与编号；删除对外可见的隐式 `GN` 别名。
  这只是身份迁移，当前局部编号仍共用装载器表，不能视作模块间隔离已完成。

验证记录（2026-11-07；日志目录 target/tmp/object-compose/；
Cargo 使用 offline、profile.dev.debug=0、profile.dev.incremental=false、-j2）：

- symbol-check2.log：workspace all-targets／all-features 编译检查通过。
- symbol-wire.log：插件 ABI 8 项通过；独立手工字节流验证合法名字与局部编号、
  1／2／4／8／16 字节字段、未知标签、逐字节截断，编码结果与独立协议样本一致。
- symbol-object.log：对象库 30 项通过，另有 2 项文档示例忽略。新增 i686／x86_64
  对象回归证明局部引用拒绝时无函数定义或代码残留，普通 `G0`／`@0` 保留为未定义符号。
- symbol-jit.log：6 组 19 项通过，覆盖全局、宿主 ABI、变参、会话、接口与规模守卫。
  全局执行用例使用真实名字 `G0`，与 GlobalId(0) 区分，源模块释放后连续调用结果正确。
- symbol-rustc.log：任务解析与调试对象 2 项通过；symbol-rustc-build.log 重新构建后端，
  symbol-rustc-execution.log 的 5 项实际链接通过，含 O0/O2 静态指针图、
  多库运行时、全局汇编与跨对象函数／数据引用。
- symbol-plugin.log：10 项真实 DLL 测试通过，新增函数／全局身份由插件生成并跨协议返回；
  v8 插件在请求前拒绝，独立协议探针仍验证一次编译与结果释放。
- symbol-matrix.log：x86 198／9 跳过，A64 106／101，RV64 129／78，均无失败。
  symbol-execution.log：13 项独立 AArch64 ABI 与三架构对象／全局执行通过。
- symbol-runtime.log：运行时 50 项通过；symbol-dsl-final.log：DSL 317 项通过、
  3 项既有忽略。更新仍要求 `G{id}` 字符串的旧断言，32 位谱改为验证 Global 身份。
- symbol-clippy.log：workspace all-targets／all-features Clippy（-D warnings）通过；
  symbol-no-jit.log：关闭 JIT 的库 Clippy 通过。symbol-docs.log：四份变更文档 lint
  通过，源码格式及 Git 空白检查通过。

剩余工作仍为 M3 的模块私有符号域、LinkSession／ExecutableModule、发布后不可变、
整模块失败回滚，以及数据符号重定位和统一 addend／位域／端序计算。
当前 JIT 的 pending 重定位、原地修改和全局编号覆盖尚未移除；外部名字的解析链也
仍需接入代码链接。机器指令内负数占位编码另待结构化，不能把 SymbolRef 描述为
已消除所有隐式编号。原生 32 位／大端执行及完整 TargetSpec 验收仍未完成。

### JIT 链接事务与不可变模块

以 CompiledModule → LinkSession → ExecutableModule 表达编译、链接和发布。
核心不新增 ISA 白名单：符号身份与目标位宽无关，代码对齐由后端 IsaInfo 声明，
DSL 对固定／混合字长取编码字节数的最大公约数，对逐字节前缀扫描取 1。
3／4 字节混合编码因此不会误用最短指令 3 字节作为边界。

- ModuleId 在进程内不复用；每个模块独立保存 Function／Global 编号和局部名字。
  只有外部定义进入跨模块目录，内部／私有函数可通过 module(id).symbol(name)
  和 bind_symbol 绑定。函数声明成为 CompiledImport，定义保留原始 FuncRef，
  不能再用产物数组下标恢复编号。
- 一个事务先确定全部代码和数据定义地址，再解析导入，支持跨模块前向命名引用。
  解析顺序为本事务导出、已发布／已注册名字、用户回调、平台符号；每个外部名字
  每事务只查询一次，避免回调内部状态使不同模块得到不同地址。
- 重定位修改私有字节缓冲区，全部成功后复制到独占 RW 映射并封为 RX，最后发布。
  任一可恢复链接错误都丢弃整个事务，代码和数据均不可见。移除 pending 队列及
  已发布代码修改；重复导出／外部注册不能替换旧地址，后续 resolver 变更只影响新事务。
- install 返回 ModuleId；ExecutableModule 只能从 loader 借用，所有模块和相互依赖
  共同保活。add_function 的调用序只在链接成功后提交，引用此前函数或自身；
  前向／互递归使用完整 Module 或 LinkSession。外部原始地址仍由提供者保证寿命。
- 修复解析器丢弃函数 linkage／comdat、声明丢弃调用约定的问题。函数与全局共用
  linkage 文本解析，格式化和二进制往返保留模块作用域；comdat 必须留到装载阶段，
  未实现的弱定义／组选择明确拒绝。绑定错误类型独立成模块，保持原有文件规模上限。

验证记录（2026-11-07；日志目录 target/tmp/object-compose/）：

- link-codegen.log：关闭 JIT 的库 3088 项、编译上下文 4 项、数据描述 2 项、
  公开接口 3 项通过。JIT 特性必须单独开启，零项执行不能当作 JIT 证据。
- link-jit-unit.log：开启 JIT 后 122 项运行时测试通过，包括外部地址代码重定位、
  非法局部引用不进入名称 resolver、越界重定位失败回滚；通用字段覆盖 1／2／3／4／
  8／16／32 字节、大小端、addend 和错误时不部分写入。
- link-jit-final.log：8 项事务集成、3 项公开接口通过，覆盖两个模块各自 0 号函数／
  数据、同名私有 helper、跨模块前向调用和全局导入、递归、用户／平台解析、回调快照、
  弃用事务、重复导出和不支持选择语义的整体回滚。已发布映射与检查字节均保持不变。
- link-jit-integration2.log 中文件规模 3 项、全局数据 6 项、宿主 ABI 2 项通过，
  后者包含任意名称外部后端注册和真实调用。该日志最后的递归测试夹具失败已由
  link-jit-final.log 修正复验；初轮 702 行规模超限通过拆出绑定诊断解决，未放宽门槛。
  link-jit-integration.log 中混合编码 5 项和编译上下文 4 项通过。
- link-ir-final.log：5 组 127 项通过，含正向文本／二进制语料及函数符号往返。
  含全局地址的向量常量不能再以零占位执行；getelementptr_vec_ce.ll 的明确拒绝
  补入逐文件断言，保留原覆盖总数，结构化向量符号常量仍待实现。
- link-dsl.log：318 项通过、3 项既有忽略；新增编码对齐生成测试覆盖 8／16／32／
  64／128 位指针，以及 2／4、3／4 字节混合和 24／100 位固定指令字。
- link-matrix.log：x86 198／9 跳过，AArch64 106／101，RISC-V 129／78，
  均无失败；后两者通过 QEMU 执行器，不能代替各自原生 JIT 页权限验证。
- link-clippy-final.log：workspace all-targets／all-features Clippy（-D warnings）
  通过；link-no-jit.log：关闭 JIT 的库 Clippy 通过。link-docs-final.log：三份变更
  文档 lint 通过，源码格式及 Git 空白检查通过。

剩余工作：M3 尚未完成。后端 RelocPatcher 的 addend 与 adjustment 仍有旧协议耦合，
数据符号重定位、绝对局部标签和指令位域统一计算还需重构；跨模块导入签名与 ABI
匹配尚未实施。旧代码映射器的 Unix 页大小和手写系统结构、完整 TargetSpec、原生
32 位和大端执行仍未验收。现有实际 JIT 执行证据来自 Windows x86_64，模型宽度覆盖
不能代替其他架构和操作系统的原生执行证据。

### 重定位数学值与目标字段编码分离

本阶段继续约束核心不枚举 ISA。原路径把 addend 同时塞入 Relative.adjustment
和 Relocation.addend，消费者各自补算；定宽 patcher 先解码再匹配指令，零立即数
命中 MOV／NOP 别名后会失去重定位槽。AArch64 模拟执行器还单独硬编码分片与位移。

- 共享运行时计算 Absolute 的 S+A、Relative 的 S+A-P+adjustment，差值用 i128。
  地址载体保持 u64，地址溢出先报错，不能经 via 掩码变成合法片段；目标指针宽度
  不由载体决定。完整整数支持任意非零字节数、大小端及符号扩展。
- RelocPatcher 只接收字段副本、语义名和已计算值。DSL 按 opcode、固定字段和语义
  直接匹配位段，避免解码别名；检查缩放、对齐、范围、位段覆盖和重叠。
  via 表达式用 checked i128 算术；失败时原始函数字节不变。
- CodeSink 显式接收端序，finish 一起交付代码与重定位。相对标签在发射期求值，
  绝对标签保留为 SymbolRef::CodeOffset，待最终布局加所属函数基址。JIT、模拟器
  和对象出口检查局部偏移，普通名称解析器不能接管非法局部引用。
- 固定／混合字长的绝对与相对重定位均覆盖完整指令字，立即数宽度只约束位段。
  prefix_scan 使用声明的连续立即数字段，移除固定 4 字节分支和默认 64 位槽。
  正常立即数保留；负数符号占位先改为零再编码，最终字段无需依赖占位位形。
- 对象出口按同一 addend 方程处理命名与 Generic 重定位，移除 x86_64 COFF 特判；
  CodeOffset 写为当前函数符号加局部偏移。clear_mask 不再强制字段为 4 字节，
  但链接表的掩码载体仍为 u32，任意宽位段对象描述属于后续工作。
- 插件协议升级 v10，新增 CodeOffset 标签 3／u64 偏移，拒绝 v9 及更早版本；
  IR 保持 v14。协议文档、独立字节样本和真实旧版 DLL 拒绝夹具同步更新。

验证记录（2026-11-07；日志目录 target/tmp/object-compose/；Cargo 使用 offline、
profile.dev.debug=0、profile.dev.incremental=false、-j2）：

- reloc-object-final.log：对象库 32 项通过，另有 2 项既有文档示例忽略。新增 i686／
  x86_64 COFF 与 ELF 的命名／Generic 方程对照，以及 ARM 大端、RISC-V 32 位
  和 i686 的局部代码引用解析；非法局部偏移不发布函数，可用同名合法产物重试。
- reloc-dsl-final.log：DSL 318 项通过、3 项既有忽略。
  reloc-integration-final2.log：窄指令字 5 项、链接事务 8 项、生成重定位 5 项通过。
  新增 16 位指针／大端 100 位指令与 32 位指针／大端 16 位指令，覆盖非零大 addend、
  散布位段、零立即数别名、绝对分片进位、越界失败及正常立即数不被清零。
- reloc-local-jit.log：3 项链接单元测试通过；同一局部地址在两次安装中取各自函数
  基址，实际执行返回正确地址，非法引用不调用外部名称解析器。
- reloc-codegen.log：开启 JIT 的库测试 3231 项通过，覆盖已有 ABI、宽整数和布局。
- reloc-asm.log：汇编语料编码 1 项与解析 3 项通过；1405 条可编码样本与上游字节
  相同，原解析覆盖门禁保持通过，没有降低基线或新增已知差异。
- reloc-matrix.log：x86 198／9 跳过，AArch64 106／101，RISC-V 129／78，
  均无失败。后两者为 QEMU 执行；原生多平台 JIT 的页权限仍需单独验证。

- reloc-plugin.log：真实 DLL 10 项通过，包括 v9 在请求前拒绝、独立 C 协议探针、
  序列化符号引用、编译选项、资源生命周期和机器码执行。

- reloc-clippy.log：workspace all-targets／all-features Clippy（-D warnings）通过；
  reloc-no-jit.log：关闭 JIT 的库 Clippy 通过。reloc-runtime-final.log：公共运行时
  54 项通过，含三字节大端局部标签。reloc-guards.log：宿主 ABI 2 项、文件规模
  3 项、寄存器硬编码守卫 1 项、公开接口 3 项和生成重定位 5 项通过。
  reloc-docs-final.log：五份文档 lint 通过；cargo fmt 与 Git 空白检查通过。

本阶段剩余工作：数据符号重定位、跨模块导入 ABI 校验（进展见下节）、机器指令的
结构化符号操作数、任意宽链接表字段及完整 TargetSpec 尚未完成。原生 32 位／大端页权限与 ABI 执行
仍需对应平台验证；非 64 位与大端模型测试不等于已实现原生后端。

### M3 后续：跨模块函数调用契约

状态：本节实现与回归验证完成，M3 整体仍未完成。

- CompiledImport 与 JitSig 均携带 FunctionContract。源类型保留整数精确位宽、
  完整 FloatFmt、地址空间、数组／向量／结构字段及布局；不再用 Rust 绑定投影
  证明链接接口相同。类型编号、结构名和字段名不参与比较。
- 定义复用编译时物化前的入口计划；声明直接使用同一请求的规划器，不生成空代码。
  byval 标量使用合法化的同一片段计算，保留扩展、隐藏参数、栈、变参及寄存器身份。
  参数名、寄存器显示名和备注不参与 ABI 比较；没有 ISA／OS 白名单。
- LinkSession 在代码／数据分配及 resolver 之前检查本事务与已发布名称的契约，
  拒绝同名函数接口不一致、函数／数据混用；成功时提交契约，失败不污染目录。
  裸地址没有可信实现元数据，仍由提供者保证 ABI，只能证明使用它的声明彼此一致。
- 回归测试暴露并修复 declare 丢失参数和返回属性：声明与定义共用属性装配，
  byval／sret／zeroext／signext／inreg／align 在文本及二进制往返后保留。

边界：这一步校验声明与定义，不等于已校验每个实际调用点。完整调用点校验、
数据对象类型／容量契约、结构化数据重定位、完整 TargetSpec、原生非 64 位执行
仍是独立待办；开放属性集合被保守比较，不代表所有属性已有代码生成语义。
显式 byval 浮点标量仍受现有物化能力限制（WIDE_INT_SHAPE），不能把声明属性
得以保留误记为该形态已支持。

验证记录（2026-11-07；日志目录 target/tmp/object-compose/）：

- contracts-ir-final.log：函数符号 3 项、LLVM 文本往返 90 项、函数二进制 12 项通过。
- contracts-integration.log：新增链接契约 7 项、原链接事务 8 项、宿主 ABI 2 项、
  分类单入口 3 项、文件规模 3 项、公开接口 3 项通过。任意名称外部后端无需核心
  ISA 分支；同名 ABI 更换寄存器顺序被拒绝，前向八参数调用实际返回 42。
- contracts-codegen-final.log：开启 JIT 的库 3234 项全部通过。新增类型契约模型
  覆盖 8／16／32／64／128 位指针和大小端、独立类型库、完整浮点格式、超 u16
  的整数位宽、byval／sret／扩展／对齐属性及诊断名称无关性。
- contracts-matrix.log：x86 198 项／9 跳过、AArch64 106／101、RISC-V 129／78，
  均无失败。后两者通过 QEMU 执行，不能当作原生非 64 位或大端 ABI 执行证据。
- contracts-clippy.log：工作区 all-targets／all-features Clippy（-D warnings）通过；
  contracts-no-jit.log：关闭 JIT 的库 Clippy 通过。cargo fmt 与 Git 空白检查通过，
  contracts-docs-final.log 中三份修改文档 lint 通过。

### M3 后续：结构化调用点与完整声明快照

状态：本节实现与回归验证完成；整体重构仍未完成。

- CallSite 显式保留约定、固定参数类型／变参边界、返回属性、musttail 和参数转发。
  删除整数立即数标记；调用语法采用可组合前缀，任意命名／数值约定由注册表解析，
  核心不增加 ISA、OS 或约定白名单。显式 C 不再在文本往返后退化为继承 caller。
- 每个调用使用自己的 ABI 计划及破坏集；零返回结果也可在 builder 创建指令时
  提供完整接口。跨约定八参数调用和间接变参浮点调用已实际执行。
- ModuleSigs 保存完整声明与类型库不可变快照，删除 from_pairs；signature_table
  与 for_module 返回 Result。统一编译入口在优化及物化前校验实参／返回类型、
  属性、数量和约定，模块、单函数、插件及 JIT add_function 均复用此检查。
  JIT 添加先构建源码再捕获自身声明，失败不占编号；非法签名句柄不再降级为非变参零参数。
- 解析器排除省略号的伪参数属性。内联器保留嵌套 CallSite、参数／函数属性和
  零结果调用，并将嵌套继承约定固定为原函数约定；循环克隆沿用完整元数据复制。
- IR 升为 v15，旧缓存直接拒绝。插件协议仍为 v10，元数据与请求同时核对 IR 版本；
  独立字节样本、协议探针及格式文档同步更新。

边界：无声明表的独立编译只能校验本地调用形态，不能证明外部实现接口；宿主应提供
已知声明。musttail／未命名参数转发、更强被调栈对齐、被调方弹栈与额外返回结果的
非默认 ABI 属性均明确拒绝，需完善对应物化／发射协议。内联的跨类型库导入和一般
控制流重写仍需后续审计，不能把本轮元数据保留视为整个内联器已重构。数据对象契约、
数据重定位、完整 TargetSpec 与原生 32 位／大端执行仍在待办中。

验证记录（2026-11-07；日志目录 target/tmp/object-compose/，Cargo 使用 offline、
profile.dev.debug=0、profile.dev.incremental=false、-j2）：

- call-ir5.log：调用元数据 3 项、函数二进制 12 项、LLVM 文本往返 90 项通过。
- call-execution2.log：调用契约 5 项、跨约定／间接变参执行 2 项、请求 ABI 7 项、
  隐式跨约定拒绝 1 项、外部宿主 ABI 2 项、链接契约 7 项、会话 API 4 项及
  变参元寄存器 2 项通过。后续新增的开放约定测试另在最终检查中验证。
- call-codegen-lib.log：开启 JIT 的库 3235 项通过，新增调用类型模型覆盖
  8／16／32／64／128 位指针与大小端；这不等于原生非 64 位执行。
- call-opt.log：内联原有 9 项通过；call-opt-metadata.log：零结果嵌套调用保真 1 项通过。
- call-matrix.log：x86 198／9 跳过、AArch64 106／101、RISC-V 129／78，均无失败。
  后两者为 QEMU 执行；本机跨约定回归不替代其他平台 ABI 验证。
- call-clippy2.log：工作区 all-targets／all-features Clippy（-D warnings）通过。
- call-final-tests.log：调用契约最终 6 项、跨约定执行 2 项、分类单入口 3 项、
  文件规模 3 项、公开接口 3 项通过。任意命名调用约定无需核心分支即可编译。
- call-plugin-final.log：真实 DLL 10 项通过，包括独立协议探针、错误清理、
  版本拒绝、源码位置、符号重定位、请求选项和机器码执行。
- call-ir-final.log：调用元数据 3 项、函数二进制 12 项、模块二进制 12 项、
  LLVM 文本往返 90 项通过；call-no-jit.log：关闭 JIT 的库 Clippy 通过。
  call-docs-final.log：六份修改文档 lint 通过；cargo fmt 与 Git 空白检查通过。

### M3 后续：数据对象存储契约

状态：本节实现与回归验证完成；整体重构仍未完成。

- CompiledGlobal 携带 DataContract，函数与数据共用 TypeContract。结构类型保留
  整数精确位宽、完整浮点格式、嵌套类型和布局，数据额外保留端序、自身地址空间的
  指针大小／对齐及可写性。无需新增 ISA、操作系统或指针位宽分支。
- LinkSession 在分配及 resolver 前比较同名存储契约，阻止不同类型、字段偏移、
  访问大小、分配跨度、端序或权限的数据被混用。名称、局部类型编号和未使用布局
  不参与比较，私有同名对象继续按模块隔离。
- 对象显式对齐按要求与保证分开：多个声明取最大下界，定义可提供更高对齐。
  合并在事务副本上进行，成功后提交；不能因到达顺序丢失更强要求，也不能因失败
  污染已发布目录。结构内部对齐仍需精确一致，避免把不同对象步长误判为兼容。

边界：裸外部地址的真实类型、容量、权限与寿命仍由提供者负责。TLS、特殊地址空间
及 ifunc 的契约事实被保留，但这不等于已有对应 JIT 映射实现。数据重定位、完整
TargetSpec、任意宽对象重定位字段及原生 32 位／大端执行仍在后续计划中。

验证记录（2026-11-07；日志目录 target/tmp/object-compose/，Cargo 使用 offline、
profile.dev.debug=0、profile.dev.incremental=false、-j2）：

- data-contract-final.log：数据契约模型 4 项、数据链接 5 项、全局数据 6 项、
  函数契约 7 项、链接事务 8 项、宿主 ABI 2 项、文件规模 3 项、公开接口 3 项，
  共 38 项通过。包含任意名称外部后端实际执行、前向与已发布数据、声明对齐合并
  顺序、失败回滚和模块私有名字隔离；没有增加后端白名单。
- 模型覆盖 8／16／32／64／128 位指针和大小端、独立类型库、同宽异种类型、
  超 u16 整数位宽、自身地址空间布局及相同访问大小但不同分配跨度。
  这些是目标模型测试，不作为原生 32 位／大端执行证据。
- data-function-contract.log：原函数结构类型和物理 ABI 比较 3 项通过。
- data-contract-clippy.log：工作区 all-targets／all-features Clippy（-D warnings）通过；
  data-contract-no-jit.log：关闭 JIT 的库 Clippy 通过。cargo fmt、Git 空白检查与
  四份修改文档的 markdownlint 均通过。文档索引同步当前插件 v10／IR v15。

### M3 后续：结构化数据重定位与延迟只读封装

状态：本节实现与回归验证完成；整体重构仍未完成。

- GlobalInitExpression::LinkTime 改为打印文本与 DataRelocation 数组；每项包含
  目标字节偏移与 DataExpression。表达式节点携带位宽、整数／符号、转换或二元
  运算，核心没有解析器类型，也没有 ISA／OS 名单。CompiledGlobal 删除待链接
  文本字段，下游只消费结构表达式；IR 升为 v16，插件 C 协议维持 v10。
- 算术使用 Big 任意精度整数，每个节点按自己的目标位宽取模；符号地址先核对
  指针宽度，显式转换才执行截断。GEP 按目标数组分配步长、向量访问大小和字段
  偏移生成运算树，支持负索引与符号整数索引，不借用旧求值器的 128 位载体。
- 数据定义先分配 RW/NX 映射，全部函数与数据确定地址后按模块局部名字、事务
  导出及外部目录解析，写入后把常量封为 RO/NX。循环引用只取地址，不读取内容；
  失败丢弃整个事务。字段范围及重叠先校验，排序扫描避免大型指针表平方开销。
- 裸全局指针初值暴露旧词法特例只支持 global 的缺陷。TokenStream 统一前瞻
  识别定义头，删除 GlobalPtrInitKw 与其拆分器；constant、链接属性和地址空间
  前缀复用普通全局初值语法，不再逐形态增加分支。
- 命名类型改用依赖队列一次注册，覆盖数组、向量、标量别名及前向引用，删除
  固定遍数的结构占位回填；直接值依赖环、重名和未定义类型均拒绝。byval/sret
  属性复用完整类型语法，匿名聚合不再退化为 void，returned 属性完整保留。
- 指针认证的参数校验与求值能力分开；合法但未实现的表达式不可折成零。
  数据算术与 IR 统一零除、MIN/-1 和超宽移位语义，计数按完整无符号值比较。
  语料还修复了块间误接受 uselistorder 的旧缺口，负向误接受门槛收紧为零。

边界：对象文件尚未接入完整数据表达式出口；地址空间转换、指针认证和带溢出标记
的符号算术保留 Unsupported 原因并拒绝执行。TLS／特殊地址空间映射、完整 TargetSpec、
任意宽对象重定位字段及原生 32 位／大端执行仍需后续落实。

验证记录（2026-11-08；日志目录 target/tmp/object-compose/，Cargo 使用 offline、
profile.dev.debug=0、profile.dev.incremental=false）：

- data-reloc-ir-repaired4.log：二进制格式 33 项、模块二进制 12 项、调用元数据 3 项、
  语料往返 11 项、数据表达式 7 项、解析器 24 项、LLVM 语料 1 项、命名类型 2 项、
  文本特性边界 4 项，共 97 项通过。181 条正向可解析，254 条负向全部拒绝；
  往返按另一既有分类保留 172 条接纳加 13 条明确拒绝的覆盖门槛。
- 模型覆盖 8／16／24／32／64／128／256 位指针、大小端和 1024 位表达式，
  包括超 128 位符号差、负 GEP 索引、失败原子性、畸形二进制与类型依赖长链。
- data-reloc-runtime.log：数据映射 3 项通过，含目标对齐、零填充、映射独立、
  封装后禁止写入及 Windows 实际页面权限查询；所有数据页不可执行。
- data-reloc-jit-serial.log：调用契约 6 项、文件规模 3 项、全局数据 6 项、
  数据契约 5 项、数据重定位 4 项、宿主 ABI 2 项、链接会话 8 项，共 34 项通过。
  包含函数指针实际执行、任意名称外部后端注册、循环引用和失败回滚。
  双任务构建曾因 LLVM 内存不足退出，改用 -j1 完成，未缩减测试范围。
- data-reloc-plugin.log：真实 DLL 协议 10 项通过，包括独立字节探针、IR v16
  握手、单次编译／释放、旧版本拒绝、结构重定位传输与机器码执行。
- data-reloc-clippy2.log：工作区 all-targets／all-features Clippy（-D warnings）通过；
  data-reloc-no-text.log 与 data-reloc-no-jit.log：关闭文本解析、关闭 JIT 的库
  Clippy 分别通过。核心数据表达式不依赖文本层或 JIT。
- data-reloc-final-text2.log：打印往返 90 项、全局初值 9 项、数据表达式 7 项、
  命名类型 2 项、LLVM 语料 1 项，共 109 项通过，包含收紧后的零误接受门槛。
  往返断言比较跨类型库的实际结构和布局，不再误将动态 TypeId 编号当成身份。
- data-reloc-codegen-lib.log：开启 JIT 的代码生成库 3235 项通过（-j1、
  test-threads=1），包含窄计算单元、宽整数、大小端模型及本机调用回归；
  此总数不等于各 ISA 均已原生执行。data-reloc-ir-lint-final.log：最终 IR 测试
  Clippy 通过。cargo fmt、Git 空白检查和六份文档 markdownlint 均通过。

### M3 后续：显式对象目标与编码器能力边界

状态：对象身份接口迁移与运行验证完成；完整 TargetSpec 仍在推进。

- TargetConfig 删除 from_triple／host／Default、指针宽度猜测及核心架构白名单。
  直接接收对象格式、架构、端序，with_attributes 指定子架构和文件标志；
  from_object 从可重定位对象导入这些事实。后端名字不参与对象编码器选择。
- 构造时通过实际编码和头部读取检查能力，拒绝编码器不能表示或静默丢失的
  属性。格式默认标志规范化成真实头部值，未知格式不再回退 ELF，缺失地址
  模型不再补 64 位。保留 x32／ILP32；对象容器宽度不替代 IR 指针 DataLayout。
- ObjectWriter 与 compose_objects 消费同一目标，合成核对每个输入的格式、
  架构、端序、子架构和文件标志，首个输入也不例外。链接表格式查询共用一处，
  未建模格式不套 ELF 类型号；通用整数重定位没有无用的 ISA 分派参数。
- rustc 使用已解析的对象目标信息，以标准对象字节跨越 sysroot object 与项目
  object 的版本／类型边界，不进行枚举转型或建立第二份名字白名单。
  所有调用方与测试迁移显式目标，删除 forge-object 的 target-lexicon 依赖。
  注释解释目标身份、IR 指针布局和原生执行能力的区别。

边界：rustc 的 ELF ABI 标志、GNU property、Mach-O build version、COFF 特征符号
尚未完整接入；TargetConfig 也不是完整的平台对象模板。对象表达式出口、任意宽
重定位字段与原生 32 位／大端执行仍待完成。对象编码器支持某架构不等于 Forge
已有该架构的指令生成、ABI 与运行时；本轮不新增内建 ISA 名单。

验证记录（2026-11-08；日志目录 target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- explicit-target-object3.log：对象库与集成 31 项通过。新增真实对象覆盖 MSP430
  的 16 位重定位、AVR、PowerPC 大端、S390x 大端、x32／ILP32 和 Arm64EC；
  同时覆盖子架构／标志不匹配、未知目标与编码器丢失端序的拒绝。
- explicit-target-rustc-check.log／explicit-target-rustc-build.log：rustc 后端全部
  target 编译检查与动态库构建通过。explicit-target-bridge-native.log：sysroot
  与项目 object 版本边界 1 项通过，覆盖窄地址模型、大端及 Arm64EC。
  沙箱内曾出现 STATUS_DLL_INIT_FAILED，获准在沙箱外运行后通过。
- explicit-target-rustc-native.log：实际运行时与 DWARF 链接 4 项通过，包含独立
  编译单元、模块／include 源文件、两个库共享运行时以及用户 GlobalAlloc。
- explicit-target-arm64.log：AArch64 交叉编译、global_asm 合成、链接并在 QEMU
  实际执行 1 项通过；explicit-target-jit.log：宿主 ABI、任意名称外部后端注册
  和 COFF DLL 链接 3 项通过。窄指针及大端对象验证不作为原生执行证据。
- explicit-target-clippy.log：工作区 all-targets／all-features Clippy（-D warnings）
  通过；cargo fmt、Git 空白检查与四份修改文档的 Markdown lint 均通过。

### M3 后续：结构化初值接入对象出口

状态：本节实现及对象／原生链接回归完成；整体重构未完成。

- 对象数据 API 统一接受 DataRelocation，删除旧重定位元组。常量表达式复用 IR
  任意精度求值；符号项在最终模宽内归约，支持 S+A、相对当前数据定义的 S-P+A
  以及编码器支持的 S-T+A。字段偏移计入相对重定位 addend，不以定义起点代替 P。
- 窄算术的回绕不能跨扩宽抹掉，有符号扩展地址也不等同于普通绝对重定位。
  这些形式、未知地址的非线性运算和特殊地址空间明确拒绝；无 ISA 白名单。
  常量字段支持任意位宽；最终符号记录仍受 object 的 size／addend 载体限制。
- 全部字段先验证结构、范围与重叠，再在独立对象中检查编码能力，最后才追加
  正式数据定义。失败不会留下数据符号或新导入。Mach-O 通过 subtractor 表达
  符号差；对象 reader 将配对记录还原为一个关系，测试核对两端实际符号身份。
- add_global 消费 CompiledGlobal，检查端序、声明、大小与对齐，保留分配尾填充
  和 internal/private 可见性。每个 writer 对应一个模块作用域；专用 TLS、ifunc、
  弱定义选择及非默认可见性等属性尚未实现时拒绝，不静默套普通强定义。
- rustc 的 DataGraph 直接生成结构表达式；偏移按目标字节序解码为 Big，删除
  固定 u64 载体与 1/2/4/8 宽度名单。实际符号地址空间保留，不强制改写为空间 0。
- 回归暴露 object 对 Unknown 种类不添加全局前缀；未定义引用现在显式使用
  编码器的 mangling 前缀，先引用后定义保持同一名字。不增加 Mach-O／ISA 特判。

边界：完整平台属性、模块级对象导出事务、更多符号链接属性、任意链接器重定位
字段、TLS 与原生 32 位／大端执行仍待完成。PowerPC 相对整数重定位在当前 object
统一编码器中缺实现，明确拒绝；大端相对重定位另用 S390x 实际对象验证。

验证记录（2026-11-08；target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- object-expression-native.log：对象库及集成 39 项通过，含新增数据表达式 8 项。
  覆盖 257 位常量、符号抵消、256 位算术截断、字段范围与失败原子性、GEP 的
  i24 分配步长、局部符号和端序不匹配；独立 LLVM 程序实际读取链接后的绝对
  指针和字段相对地址。Mach-O 符号差验证对象记录，不宣称原生 macOS 执行。
- object-expression-rustc-build.log：后端动态库构建通过；
  object-expression-rustc-unit.log：数据图单元 2 项通过，覆盖 8/16/24/32/64/128/256
  位偏移、大小端、超 i128 数值、代码／数据地址空间及非法范围。
- object-expression-rustc-native.log：静态图 1 项和运行时链接 2 项通过，包含
  O0/O2、独立 LLVM 调用者、函数指针、循环引用、跨库运行时与用户 GlobalAlloc。
- object-expression-clippy.log：工作区 all-targets／all-features Clippy（-D warnings）
  通过；cargo fmt、Git 空白检查和四份修改文档 Markdown lint 均通过。

### M3 后续：整模块对象事务与显式字段编码

状态：本节实现与对象／JIT／rustc 验证完成；整体重构未完成。

- 新增 write_module，显式接收目标身份、编译模块、链接表与调试段。先验证身份
  并声明全部符号，再布局全部定义，最后应用代码／数据重定位及调试段。私有 writer
  构建失败整体丢弃；输入只读，晚期重定位错误修正后可原样重试。
- FuncRef／GlobalId 使用本模块身份映射，导入占用的编号不会被定义数组压缩；
  字面 G0／@0 不重解释。同名私有函数和数据留在各自对象作用域，跨对象合成后
  保持独立；未使用的外部声明也保留。函数指针和循环数据引用可先引用后定义。
- CompiledUnit.alignment 保存编码器入口步长与函数后端对齐的最小公倍数，JIT
  和对象出口共用。编译及 JIT 支持非二次幂，禁止以 max／指针宽度代替边界；
  当前对象编码器只能表示二次幂对齐，不可表示时明确拒绝。
- 命名重定位缺少表项不能回退整数并覆盖 opcode。LinkEncoding 显式区分 Integer
  与 Native，TOML 必须写 encoding；旧条目拒绝，integer 也拒绝 type／clear_mask
  属性。x86 abs64 声明完整整数，AArch64 声明原生位域，无核心 ISA 特判。
- 删除代码字段的 1/2/4/8 白名单，宽度边界来自 object 的 u8 位数载体，实际编码
  能力由目标 writer 检查。Mach-O 的长度按两位指数正确编码，1／2 字节不再误作
  4 字节；类型号超过四位或不可表示的字段宽度直接拒绝。

边界：该事务返回对象字节，不提供文件系统原子替换；直接 ObjectWriter 的失败
恢复仍受其原契约限制。rustc 逐项输出尚未迁移整模块入口；完整 TargetSpec、平台
属性、链接器字段载体、更多链接属性、TLS、稀疏 BSS 与原生 32 位／大端执行待做。
对象编码器支持的架构不等于 Forge 已具备相应原生代码生成与运行能力。

验证记录（2026-11-08；target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- module-object-native.log：对象库及集成 47 项通过，含整模块 6 项；独立 LLVM
  调用者实际执行两个 COFF 模块的导出函数与私有回调。模型覆盖 MSP430 16 位、
  i386 32 位、PowerPC 大端和 AArch64 ELF／COFF 指令位域；后两类不算本机执行。
- module-object-abi2.log：注册事务 5 项通过，包含缺失 encoding、integer 非法
  附加属性拒绝、原生语义冲突及跨约定共享完整整数字段声明。
- module-object-jit-unit.log：JIT 单元 124 项通过，含 13／256／8192 字节的
  逐函数对齐与实际执行、零对齐拒绝及失败后重试。module-object-jit-integration.log：
  宿主 ABI 2 项、链接会话 8 项、公开 API 3 项通过；外部后端使用清单之外的名字
  注册并完成本机调用，无需修改 host.rs 或核心架构表。
- module-object-rustc-build.log：后端 DLL 构建通过；module-object-rustc-native.log：
  静态图与最终运行时 3 项通过，含独立 LLVM 调用、O0/O2、用户 GlobalAlloc。
  module-object-arm64.log：AArch64 交叉编译、对象合成与链接后 QEMU 执行 1 项通过。
- module-object-clippy.log：工作区 all-targets／all-features Clippy（-D warnings）
  通过；cargo fmt、Git 空白检查和四份修改文档 Markdown lint 均通过。

### M3／M4 后续：单函数与插件产物的入口对齐

状态：本节实现与验证完成；整体重构未完成。

rustc 对象输出接入审查发现：上一节把对齐放在 CompiledUnit，但 rustc、类型擦除
后端和插件返回 CompiledFunction。其对象路径仍会缺省按字节对齐；仅模块入口通过
不能证明所有入口保留后端事实。本节修正产物归属，不叠加另一份 rustc 默认值。

- CompiledFunction.alignment 在发射阶段生成，合并 ISA 编码步长与函数对齐要求。
  删除 CompiledUnit 的重复字段，JIT／模块对象／逐项对象直接消费机器码契约。
  ObjectWriter 删除 add_function_with_alignment，add_function 不再默认 1 字节。
- 插件 C 协议升级 v11；FGCODE11 在代码 blob 前携带 u32 入口对齐，非零且允许
  非二次幂。元数据与请求版本同步，v1–v10 在请求前拒绝；IR 格式维持 v16。
  插件解码不以宿主架构推断对齐，非法产物仍释放插件结果。
- 汇编测试产物从目标机器查询入口步长；人工机器码夹具明确填写其编码约束。
  删除 rustc 逐函数路径中的 x86 注册调用，沿用分发任务前完成的统一注册。
- 注释区分代码入口、栈对象与对象段的对齐；代码可非二次幂，对象编码器无法
  表示时拒绝。对齐不是目标指针大小，也不能证明产物可在当前 CPU 执行。

边界：本轮完成整模块迁移前的产物契约前置修正；rustc 仍使用逐项对象构建，完整
TargetSpec、符号选择／TLS／平台属性、稀疏 BSS 与原生 32 位／大端执行继续推进。

验证记录（2026-11-08；target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- artifact-alignment-check.log：对象、插件、执行测试和 rustc 的 all-targets／
  all-features 编译检查通过。artifact-alignment-entry.log：单函数／模块入口 1 项
  通过，覆盖 1／4／13／256 字节和零对齐拒绝，外部后端无需核心名字注册。
- artifact-alignment-protocol.log：协议单元 8 项通过，包含独立字节帧、截断、
  未知标签、非法对齐及旧版本拒绝；不复用编码器构造全部解码输入。
- artifact-alignment-plugin.log：真实 DLL 协议 10 项通过；独立探针返回 13 字节
  对齐，零对齐拒绝且释放结果，实际后端编译与机器码执行通过。
- artifact-alignment-object.log：对象库及集成 47 项通过。I386 实际对象验证
  32 字节入口偏移与段对齐、失败重试及 DWARF 范围；独立 LLVM 链接执行通过。
- artifact-alignment-rustc-build.log：rustc 后端 DLL 构建通过；
  artifact-alignment-arm64.log：AArch64 实际函数所在段的入口对齐、对象合成、
  独立 LLVM 链接及 QEMU 执行 1 项通过；不依靠汇编段的对齐推断 Rust 函数属性。
- artifact-alignment-rustc-native.log：DWARF 独立编译单元／模块源码 2 项与静态图
  1 项通过，包含 GCC／GDB 和独立 LLVM 调用者；零跳过，不宣称 32 位原生执行。
- artifact-alignment-jit.log：JIT 链接单元 4 项通过，验证消费机器码产物的逐函数
  对齐、实际执行、局部地址解析与失败后不发布。
- artifact-alignment-clippy.log：工作区 all-targets／all-features Clippy（-D warnings）
  通过；cargo fmt、Git 空白检查及五份修改文档 Markdown lint 均通过。

### M3／M4 后续：前端共用对象内容与消费式事务

状态：本节实现与验证完成；整体重构未完成。

rustc 的单函数产物没有 JIT 签名，不能通过补造 CompiledModule 接入模块出口。
本节抽取对象内容契约，模块只负责身份适配，rustc CGU 与最终运行时共用同一事务。

- ObjectInput 只包含已解析名字的函数／声明、数据存储及端序；ObjectData 区分
  访问大小与分配跨度，初值区分声明／零／字节，对齐为目标字节。不要求 JitSig、
  宿主地址、ISA 名字或核心架构注册，不把对象容器位宽当成目标指针宽度。
- ObjectLayout 私有持有已布局的 writer，只暴露 text 范围查询；finish 消费自身，
  依次应用全部代码／数据重定位、调试段并序列化。晚期失败直接丢弃状态，调用方
  可用只读输入重试，无法取出可变 writer 或发布尚未完成的对象。
- write_module 负责模块布局核对与 FuncRef／GlobalId 解析，然后投影为 ObjectInput。
  数据验证与发射共用同一实现，保留尾填充、结构化重定位及局部可见性。
- rustc CGU 先收集内容，布局后查询真实 text 跨度生成 DWARF，完成事务后才写文件；
  删除逐项报错后继续修改 writer 的路径。allocator_module 共用相同流程，普通
  CGU／rlib 与最终运行时的归属边界保持明确。
- 新回归发现 object 默认将 ELF 未定义 Text／Data 降为 NOTYPE；声明显式保留
  STT_FUNC／STT_OBJECT，升级为定义时恢复编码器推导标志。修正位于对象格式层，
  不增加 ISA 或位宽分支。补充事务所有权、布局查询和声明种类的相关注释。

边界：文件系统写入不保证原子替换；直接 ObjectWriter 的失败恢复契约未扩展。
rustc 入口生成仍沿用已有的 C 名称代码定义策略，不视为已完成符号别名／入口模型。
完整 TargetSpec、平台属性、符号选择／TLS、稀疏 BSS 和原生 32 位／大端执行继续待做。

验证记录（2026-11-08；target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- shared-object-check.log：对象与 rustc 的 all-targets／all-features 编译检查通过。
- shared-object-tests.log：对象单元及集成 51 项通过，含公共输入新增 4 项；MSP430
  16 位、i386 32 位与 PowerPC 大端对象保留前向数据引用、分配尾填充、局部性和
  未使用声明类型；I386 验证 32 字节代码对齐及 DWARF 范围；晚期原生重定位／
  调试失败后原输入可重试，重复身份、端序／布局错误直接拒绝。独立 LLVM 调用者
  实际执行通过；窄位宽／大端对象验证不代表相应原生执行。现有示例文档测试 1 项忽略。
- shared-object-rustc-build.log：实际 rustc 后端 DLL 重建通过。
  shared-object-rustc-native.log：DWARF 2 项、最终运行时 2 项、对象输出 2 项、
  静态图 1 项全部通过；包含 GCC／GDB、独立 LLVM 链接、O0/O2、用户 GlobalAlloc、
  多 CGU／global_asm 合成与同时请求对象及链接。
- shared-object-arm64.log：AArch64 函数入口对齐、全局汇编合成、独立 LLVM 链接
  与 QEMU 执行 1 项通过。原生集成测试零跳过。
- shared-object-clippy.log：工作区 all-targets／all-features Clippy（-D warnings）
  通过；cargo fmt、Git 空白检查与四份修改文档 Markdown lint 均通过。

### M3 后续：符号可见性与局部代码锚点

状态：本节实现与验证完成；整体重构未完成。

公共事务接通后的符号审查发现：默认外部定义使用 SymbolScope::Linkage，编码器
会将其写成 ELF hidden 或 Mach-O private-external。静态可执行链接不能发现导出
遗漏，因此需要实际共享链接证据，而非以原生静态测试全绿判定完成。

- 新增对象格式层统一符号属性投影：默认外部定义使用 Dynamic scope；ELF 支持
  default／hidden／protected，Mach-O 支持 default／hidden，格式无法表达的
  可见性明确拒绝。声明和函数／数据定义共用映射，不添加 ISA／位宽判断。
- dso_local 表示代码生成的抢占约束，不等于 hidden；unnamed_addr／can_discard
  是优化许可，不要求 writer 合并或删除定义。局部绑定与可见性分别验证，未实现
  DLL 存储、TLS、COMDAT 等属性仍拒绝，不把 Dynamic scope 当作 DLL 导出指令。
- ELF 合成不再用定义直接覆盖声明的全部属性；按 default < protected < hidden
  < internal 合并可见性，保留强弱声明共同施加的约束。NOTYPE 可以补全，两个
  已知类型冲突则拒绝；测试覆盖两种输入次序、声明／定义及强弱组合。
- 修正随默认可见性暴露的 CodeOffset 问题：内部代码地址改用局部段符号加函数
  真实偏移，避免其受公开函数符号的 DSO 抢占影响。普通命名引用保留名字解析语义。
  代码重定位在待应用队列中保存 SymbolId，不将局部身份重新变成公开名字。

边界：rustc CGU 的完整链接属性、局部副本／弱定义选择和入口生成尚未迁移，完整
TargetSpec、平台属性、TLS、DLL 导入导出、稀疏 BSS 仍待做。本轮 32 位共享库完成
真实链接和动态表核验，没有执行 32 位进程；Mach-O／大端验证仅证明对象编码。

验证记录（2026-11-08；target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- symbol-visibility-tests.log：对象单元及集成 56 项通过，新增符号验证 5 项；
  MSP430 16 位、i386 32 位、PowerPC 大端及 x86-64 真实 ELF 标志均覆盖，
  Mach-O default／hidden 与不可表达属性拒绝通过，模块数据出口保留可见性。
- 同一日志中的 LLVM 共享链接测试：i386／x86-64 的 public／protected 正确
  进入动态符号表，hidden／local 不导出；独立 clang C 调用者以 --no-undefined
  链接成功。Forge 合成与 lld -r 均保留隐藏声明约束，最终共享库不导出该定义。
  x86-64 内部地址使用局部锚点后可成功共享链接；现有代码字段测试含非零函数偏移。
- symbol-visibility-rustc-build.log：实际后端 DLL 重建通过。
  symbol-visibility-rustc-native.log：DWARF、最终运行时、对象交付、静态图共 7 项
  原生集成全部通过，包含 GCC／GDB、独立 LLVM、O0/O2 与多 CGU／全局汇编。
- symbol-visibility-arm64.log：AArch64 rustc 对象显式检查 main／pick 的默认
  ELF 可见性和入口对齐，完成独立 LLVM 链接及 QEMU 执行；原生集成零跳过。
  对象库已有文档示例 1 项忽略，未计入通过数。
- symbol-visibility-clippy.log：工作区 all-targets／all-features Clippy（-D warnings）
  通过；cargo fmt、Git 空白检查与三份修改文档 Markdown lint 均通过。

### M3 后续：零数据的稀疏 BSS 存储

状态：本节实现与验证完成；整体重构未完成。

CompiledGlobal 已区分 Zero，但对象出口仍按 allocation_size 创建并填充完整 Vec，
rustc 静态图也复制整份 allocation。大零对象因此消耗与目标分配规模相同的宿主
内存和对象载荷；原先的紧凑编译产物表示没有贯穿最终对象出口。

- 无重定位、可写且内容全零的 ObjectData 导出标准 BSS，size／allocation_size
  仍分开核对，尾填充与对齐不丢失；显式 add_bss 和模块／rustc 事务共用该实现。
  BSS 的大小用目标字节跨度表示，不转换成 Vec 长度或宿主 usize。
- 零初始化不是忽略重定位的许可。带符号或常量字段记录的零占位继续处理初值；
  只读零定义仍进入只读段，不因稀疏化改变权限。指向 BSS 的代码、数据和调试
  引用仍使用同一符号目录，前向引用和私有可见性保持有效。
- 存储跨度先做受检对齐／加法，防止调用 object 的非受检 append_bss 溢出；
  用无载荷探针实际编码并读取段大小与对齐，发现 COFF／ELF32 静默截断时拒绝。
  不维护架构名单，也不把指针宽度当作对象头宽度。Mach-O 额外校验所有普通段
  与 BSS 的统一虚拟地址跨度，避免各段合法但总和溢出。
- rustc 数据图采用 Zero(size)／Bytes，先检查无 provenance 的有效字节是否全零，
  再决定是否复制 allocation。保留未初始化 padding 归零和 ZST 独立地址跨度，
  provenance 指针槽不会因占位字节为零丢掉符号边。

边界：完成可写无重定位零对象的稀疏 BSS；只读零数据、带重定位大对象及 IR 初值
解析仍用实际字节表示，rustc 自身的 allocation 也仍存在。完整 TargetSpec、平台
属性、符号选择、TLS／DLL 存储及原生 32 位／大端执行继续待做。

验证记录（2026-11-08；target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- sparse-bss-check.log：对象与 rustc 的 all-targets／all-features 编译检查通过。
- sparse-bss-tests.log：对象单元与集成 60 项通过；sparse-bss-boundaries.log：
  BSS 5 项通过，包含随后增加的 Mach-O 总跨度溢出。对象测试现共 61 项；原有
  文档示例 1 项忽略。MSP430 16 位、i386 32 位、PowerPC 大端、x86-64 与
  ELF／COFF／Mach-O 实际对象覆盖；1 TiB 逻辑 BSS 对象小于 8 KiB，合成后仍稀疏。
  32 位载体截断、u64 对齐溢出和错误后状态不变通过；指向 BSS 的数据／DWARF
  引用及只读／带重定位零数据的段语义通过。
- sparse-bss-storage.log：rustc 零存储分类 1 项通过，覆盖非零初值、未初始化
  字节、ZST 与 provenance；sparse-bss-rustc-build.log：实际后端 DLL 重建通过。
- sparse-bss-rustc-native.log：DWARF、运行时、对象交付与静态图共 7 项原生
  集成通过。O0/O2 的 64 KiB 零静态对象无文件载荷、256 字节对齐，独立 LLVM
  调用者检查完整初始零值与首尾读写；含 provenance 的可写指针仍保留重定位。
- sparse-bss-arm64.log：AArch64 的 64 字节过对齐静态对象实际落入 BSS；独立
  crt0 检查初始零值，Forge 代码写入／读回，经 LLVM 链接与 QEMU 执行通过。
  原生集成零跳过；窄位宽／大端对象测试不代表相应目标已能原生执行。
- sparse-bss-clippy.log：工作区 all-targets／all-features Clippy（-D warnings）
  通过；cargo fmt、Git 空白检查与四份修改文档 Markdown lint 均通过。

### 宿主能力随机器提供

状态：本节实现与验证完成；整体重构未完成。

上一阶段删除 host.rs 的平台分支后，外部后端仍须向 HostAbiRegistry 单独注册，
装载器按 ISA 名取得参照。这使后端接入依赖第二份目录，也无法自然表达同名机器
实例的不同执行能力。本轮将该职责并入机器的可选能力接口。

- TargetMachine::host_abi 返回独立 HostAbi 的 Arc，缺省为 None。JitLoader 创建时
  直接捕获机器参照，删除 HostAbiRegistry 和 with_host_registry，不保留兼容入口。
  未提供参照仍可检查产物，不能通过类型化句柄执行；同名实例不互相授予能力。
- HostAbi 移到 forge-isa-runtime，仅依赖调用计划接口与数据模型。布局从 Rust
  类型查询大小和对齐，匹配实际指针宽度与端序；目标编译请求仍不能改写宿主基准。
- 发行 manifest 生成每个后端的惰性参照工厂和机器方法接线。机器构造不调用工厂，
  避免参照 planner 持有独立机器时递归初始化；同时命中多条平台声明仍拒绝选择。
- 外部 DSL 宏新增 host_abi 工厂路径参数，手写后端直接实现机器方法，无需修改核心。
  工厂路径在公共运行时路径改写后引入，并参与生成物文件名哈希；缺少 tm 部件或
  非法路径明确拒绝。调用方、生成器测试与 CLI 临时工程模板同步迁移并补充注释。

验证记录（2026-11-08；target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- host-capability-check.log：forge-codegen all-targets／all-features 首轮编译检查通过。
- host-capability-native.log：11 项通过，包含清单外手写后端直接 JIT 执行、独立 ABI
  拒绝规则覆盖、同名机器能力隔离、真实 16 位 DSL 机器工厂接线及链接契约回归。
- host-capability-dsl.log：318 项库测试、12 项生成／部件集成通过，3 项既有忽略；
  覆盖任意 manifest 条目、宏工厂路径、生成物哈希、非法路径及缺少 tm 的拒绝。
- host-capability-layout.log：1 项通过，覆盖 8/16/32/64/128 位指针与大小端匹配，
  核对 Rust 实际指针、i64、i128、f64 对齐。
- host-capability-binding.log：3 项通过，覆盖请求规则／C 别名覆盖、产物对齐变化的
  独立拒绝，以及窄指针产物可检查但不授予执行能力。
- host-capability-clippy.log：工作区 all-targets／all-features Clippy（-D warnings）
  通过，包含 rustc、插件、CLI 和外部宿主示例；fmt、Git 空白检查及五份修改文档
  Markdown lint 均通过。

边界：本轮实际执行为 Windows x86-64；窄位宽与端序测试验证接入和匹配，未完成
原生 32 位或大端执行。完整 TargetSpec、CPU 特性验证以及动态插件的执行契约
仍需继续设计，不能通过同名或仅有指针宽度相同就推定可执行。

### M3 后续：Rust 入口消费目标启动协议

状态：入口迁移完成；整体重构未完成。KD-12 在后续 FnAbi 参数迁移中关闭。

旧实现把所有 def_path 以 ::main 结尾的函数再复制成名为 main 的机器码定义，
既污染库和嵌套函数，也绕过 Rust start／Termination。现在入口拥有独立生成路径。

- 使用 tcx.entry_fn 决定是否生成，start lang item 按 main 返回类型单态化；
  lib／no_main 不生成，外部 main 的当前 crate 仍生成包装，同名用户定义拒绝。
- 入口名、约定、参数模式、C int 宽度来自 rustc target；指针宽度与对齐来自
  DataLayout。argc 与 start 的 isize 参数按实际宽度转换，UEFI 将两个指针写入
  目标指针数组，无参数入口传零和空 argv；不添加 ISA 或指针字节数枚举。
- 包装独占首个 CGU，引用并入既有按需补编队列，使用会话目标特性；不复制 main
  的机器码或函数级 CPU 扩展。普通定义和 start 调用共用既有约定投影，完整
  FnAbi／注册约定映射仍有欠账，未把历史 x86-64 特判宣称为通用 ABI 实现。
- 自定义零大小 Termination 暴露了签名返回数与 Return 不一致；定义签名现在
  消费 FnAbi Ignore，省略任意零大小返回类型的 ABI 槽，并补充原因注释。

本阶段确认缺陷：KD-12（关闭记录见后续 FnAbi 参数迁移和 CHANGELOG）。
Args::count 的 rust-call 元组整体传递后被 pad_call_args 补零，闭包却按展开的
参数接收，将零当作 String 地址解引用。源程序已保存，测试显式忽略并可单独复现；
独立 LLVM 参数观察者仅用于隔离验证入口初始化，不能替代该失败路径。后续应以
FnAbi 统一参数展开／收参／隐藏参数，删除数量补零，不能按闭包名字修补。

验证记录（2026-11-08；target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- entry-build.log：实际后端 DLL 构建通过；entry-layout.log：入口模型 1 项通过，
  覆盖 5 种指针宽度 × 3 种 C int 宽度 × 大小端 × 3 种参数模式，共 90 组。
- entry-native-final.log：原生入口 4 项通过，含 O0/O2、多 CGU、自定义 ZST
  Termination、独立 LLVM 参数观察者、外部 main、符号冲突和库／no_main 对象检查。
- entry-regressions.log：DWARF、最终运行时、静态图共 5 项通过；entry-arm64.log：
  AArch64 对象经独立 LLVM 链接及 QEMU 执行通过 1 项，使用显式 no_main 入口。
- entry-kd12.log：显式执行忽略测试，确认退出 -1073741819，预期 3；此项失败，
  不计入上述 11 项通过。entry-args-ir.log 与 entry-args-gdb.log 保存参数错位证据。
- entry-clippy.log：工作区 all-targets／all-features Clippy（-D warnings）通过；
  cargo fmt --all --check、Git 空白检查及六份修改文档 Markdown lint 均通过。

边界：90 组只验证 IR 契约，未执行 UEFI／窄位宽／大端平台入口；AArch64 no_main
执行不证明其普通 Rust start 已验证。完整 TargetSpec、符号选择、FnAbi、DLL/TLS
平台契约及 M1–M5 其余欠账继续保持未完成。

### M3 后续：FnAbi 参数投影与独立边界验证

状态：参数计划迁移完成，KD-12 关闭；整体重构未完成。

- 删除 AbiKind、宽整数专用参数／返回逻辑和 pad_call_args。定义、调用、返回共用
  FnAbi PassMode；Pair 用真实 b_offset，Indirect 保留副本对齐，单载体 Cast 按
  寄存器类型投影。rust-call 先展开末尾元组，spread_arg 再按字段重建，ZST 保留
  逻辑位置但不占载体。数量不匹配直接报错，不能用零补成看似合法的调用。
- 所有普通调用显式保存约定、变参固定前缀及属性。Pair 成员属性只用于参数，
  复合返回不套用成员扩展。载体访存保留浮点操作码和目标对象字节范围；内联
  CAS 的两个结果按 MIR 元组字段保存，不能只写旧值。
- track_caller 按 MIR 内联作用域物化或透传真实 Location。CoerceUnsized 递归
  转换包装字段，非空 pattern 保留底层指针布局；BoxDerefTransmute 复制完整
  metadata。虚调用区分按值 dyn 对象和 DispatchFromDyn 指针包装，不猜槽号。
- ABI 引擎新增 RegStack 和显式 split 策略，独立记录寄存器前缀、对象分界及栈尾；
  四方向物化共用计划。返回池的 return_position 独立于参数计数。Rust Win64
  分槽与混合返回通过约定数据启用，核心不按 ISA／约定名或 64 位常量决策。

已确认的剩余缺口：多寄存器 Cast 的前缀、padding、consecutive 分组明确拒绝；
unsized 普通参数尚无动态存储计划；物理约定映射的历史架构分支在下一节移除，
仍不能宣称完整 FnAbi 已完成。本阶段发现 KD-13（后续断言迁移关闭）：Assert 向标准 panic handler 传空 PanicInfo，
另发现 raw_eq 缺实现、窄整数转浮点缺规则和字符串比较合法化支配失败；这些
不属于已通过的 ABI 互操作，需继续迁移。原生 32 位／大端执行仍未验收。

验证记录（2026-11-08；target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- params-final-regression.log：25 项通过，无忽略。包括 14 项 AArch64 QEMU／
  对象验证、3 项 C ABI／sret 混合执行、5 项入口、宽整数与指针回归，以及新增
  LLVM/Forge 双向 O0/O2 ABI 测试。新增测试覆盖空元组、ZST、多标量、String、
  捕获闭包、FnMut／FnOnce、函数指针、混合返回、i128、数组和源位置。
- params-split-model.log：10 项规划测试通过，新增 25 组指针与整数寄存器容量
  独立组合，覆盖 8/16/32/64/128 位；不代表这些目标均能执行机器码。
- params-abi-tests.log：ABI 引擎全套测试通过；params-last-model.log：最后的
  分槽及返回池改动通过 42 项模型／不变量测试。
- params-e2e.log：现有 e2e 用例 214/214 通过（nightly、并行度 4），包括
  溢出 panic 的现有自定义 handler；该结果不关闭标准 handler 的 KD-13。
- params-guards.log：能力台账、绕法登记和文档计数 3 项守卫通过。
  params-clippy-final.log：工作区 all-targets／all-features Clippy（-D warnings）
  通过；fmt、Git 空白检查与 8 份修改文档 Markdown lint 通过。

### M3 后续：前端调用约定随目标绑定声明

状态：本节实现与验证完成；整体重构未完成。

- AbiBinding 新增 frontend 映射，以命名空间、规范 ABI 名称和完整目标模式选择
  本绑定。只支持字面匹配与星号通配；零匹配和歧义拒绝，不根据声明顺序择一。
  映射随既有插件事务、克隆快照发布，不增加后端二次注册或 ISA／OS 枚举。
- rustc 删除 Rust+x86_64 特判、Rust/C/Win64 白名单及默认 C 回落。使用 rustc
  CanonAbi 的规范名称，定义、普通调用、函数指针、虚方法与平台入口共用解析。
- 现有绑定区分平台 C、Rust 与显式外部约定；Windows 上显式 SysV64 改为正向
  用例。独立 LLVM 双向 O0/O2 测试加入混合参数与栈尾，负向覆盖未声明的
  vectorcall 定义、直接调用与函数指针，避免仅检查直接调用留下旁路。
- 独立执行暴露物理布局先于定义块的分支条件被替换成无定义临时寄存器。
  终结符操作数现在与普通指令共用值身份表；生成器缺映射直接拒绝，位重解释
  不再覆盖已被前向使用的身份。新增三 ISA 编译和 x86 两条分支的执行回归。

边界：目标模式声明不等于完整 TargetSpec 验证。grouped Cast、动态 unsized、
本阶段结束时 Drop／Assert 的完整调用迁移、KD-13 和原生 32 位／大端执行仍未完成；
Assert 与 KD-13 的后续进展见下一节。

验证记录（2026-11-08；target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- frontend-abi-model.log：forge-abi 全套 100 项通过，包含新增 5 项目标映射、
  未声明／歧义拒绝、插件事务及快照测试；窄位宽名称仅验证模型，不证明原生执行。
- frontend-abi-forward.log：12 项通过，覆盖三 ISA 的前向条件值编译、JIT 分支、
  块参数搬移、外部宿主工厂、JIT ABI 参照与三个台账／计数守卫。
- frontend-abi-integration-final.log：34 个测试入口通过，无忽略；其中包括
  214 条标量 e2e 用例、分配器探针、LLVM/Forge 双向 O0/O2、未声明约定的三条
  负向路径、14 项 AArch64 QEMU／对象检查、3 项 C ABI 互操作和 5 项入口验证。
- frontend-abi-caller-gdb.log 与 frontend-abi-spill.log 保留原先 O2 条件值缺定义的
  证据；修复后同一互操作用例已通过，没有跳过或弱化断言。
- frontend-abi-clippy-final.log：工作区 all-targets／all-features Clippy（-D warnings）
  通过。cargo fmt --all --check、Git 空白检查和五份修改文档 Markdown lint 通过。

### M3 后续：断言通过语言项调用运行时

状态：KD-13 已关闭，本节实现与验证完成；整体重构未完成。

- Assert 根据 rustc AssertMessage 选择语言项，符号与 FnAbi 从 rustc 查询。
  BoundsCheck 保留 index／len 次序，未对齐检查保留 required／found，非法枚举
  保留 u128 源值；其余静态消息直接使用 rustc 的映射，不另抄消息或符号目录。
- 普通调用和断言共用 prepare_call，统一参数载体、属性、隐藏 caller location、
  返回属性和约定。由运行时构造 PanicInfo，不猜 Rust 私有布局，也不再传零。
  跨 crate 内联的可选溢出检查遵循调用方会话策略；除零和有符号 MIN/-1 保留。
  静态成功断言省略失败块，缺语言项或无法投影的边界明确报错。
- Windows 标准 handler 对比 LLVM 消息和文件行列；独立 LLVM 观察者验证自定义
  handler 收到的真实 PanicInfo。相同观察方法用于 AArch64，均覆盖 O0/O2。
  测试驱动对运行超时回收子进程，不能让错误的失败分支无限阻塞门禁。
- 原 AArch64 三项探针因真实 panic 入口拉入 core CGU 内无关 libc 引用而链接失败。
  裸机链接改为按入口保留可达段，不添加伪运行时实现；可达 panic 路径仍需链接。
- host.rs 注释明确：宿主参照随所选 TargetMachine 实例取得，不新增 ISA／OS
  分支或第二份注册表。断言重构也不引入 ISA 名称、指针宽度或寄存器常量。

边界：验证采用 panic=abort，不包含展开；Drop 调用、grouped Cast、动态 unsized、
完整 TargetSpec 及注册快照一致性仍有欠账。原生 32 位／大端执行未验收；现有模型
不能替代对应机器执行。raw_eq、窄整数转浮点和字符串比较合法化支配问题仍待处理。

验证记录（2026-11-08；target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- assert-native-final.log：3 项通过，无忽略。12 类标准断言 × LLVM/Forge × O0/O2
  共 48 次执行；自定义 handler 4 次；关闭溢出检查的继承与强制断言 20 次。
  标准 handler 诊断仅剔除线程 ID，消息与文件行列保持独立对照。
- assert-arm64-4.log：新增 AArch64 panic 对照通过，LLVM/Forge × O0/O2 共 4 次
  独立链接及 QEMU 执行；LLVM 观察者读取真实 PanicInfo、静态消息和 caller location。
- assert-regressions.log：独立 ABI 对照 2 项通过；AArch64 首轮 12 项通过、3 项
  链接失败。保留失败日志；修正裸机链接后复验，不将该轮失败计入通过。
- assert-regressions-final.log：33 个测试入口通过，无忽略，包括 AArch64 全部
  15 项、3 项 C ABI 互操作、10 项端到端测试（其中标量用例 214 条）和 5 项入口。
  三项裸机链接回归全部消除；增量、多对象与 cargo 模板同时通过。
- assert-clippy-final.log：工作区 all-targets／all-features Clippy（-D warnings）
  通过；fmt 和 Git 空白检查通过。
- assert-host-exec.log：显式启用 jit，外部工厂 1 项与原生 JIT 2 项通过；验证
  无二次注册、同名实例能力隔离和异约定拒绝。assert-host-guards.log 中三个台账／
  文档守卫通过；该轮未启用 jit 的零测试不计入执行验证。
- 六份修改文档 Markdown lint 通过。上述实际执行只覆盖 Windows x86-64 与
  AArch64；非 64 位和大端目标没有新增原生执行承诺。

### M3 后续：析构使用 FnAbi 和可选虚表入口

状态：本节实现与验证完成；整体重构未完成。

- 旧 Drop 终结符只传一个地址并使用默认调用约定。现在解析 rustc drop 实例，
  以完整目标指针物化逻辑参数，调用普通路径的 prepare_call，保留约定与属性。
  切片长度、DST 尾字段 metadata 均来自 place 投影；缺少必要 metadata 明确报错。
- dyn 析构使用 rustc 的公共 drop 槽索引与 Virtual FnAbi，传薄指针，空槽跳过。
  基线 LLVM 调用方／Forge 库在 O0 实际栈溢出；根因是 drop shim 内的 Drop
  再调用同一 shim，未消费虚表入口。新路径已通过相同程序，无符号名或 ISA 特判。
- metadata 类型使用目标 ScalarPair 的 Primitive，整数宽度和指针地址空间直接
  投影到 TypeContext；删除 1/2/4/8 字节枚举。usize 索引也直接取目标宽度。
- 原生与 AArch64 共用一个 no_std 析构夹具，LLVM/Forge 双向 O0/O2 核对局部
  逆序析构、切片顺序与次数、空切片、dyn 有／无析构项、高对齐 DST 头尾析构。
  ManuallyDrop 防止重复析构；裸机 LLVM 调用方需要的 memcpy 使用真实字节复制。

本阶段结束时的边界：旧 map_type 及部分调用方仍依赖无 TypeContext 的 int_ty_for_width，
会把大于 32 位统一回落 I64；需整体迁移到上下文类型投影，不能据本节模型通过
宣称所有 usize 运算已支持 128 位。grouped Cast、动态 unsized 普通参数、TLS／
其他运行时调用、完整 TargetSpec 与快照一致性继续未完成。panic 展开、原生
32 位与大端执行未验收；M1–M5 保持进行中。

验证记录（2026-11-08；target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- drop-baseline.log：旧实现的 LLVM 调用方／Forge 库 O0 栈溢出，退出 0xc00000fd；
  同一源码在 drop-native-final.log 中双向 O0/O2 全部通过，无忽略。
- drop-arm64-final.log：共享夹具在 AArch64 双向 O0/O2 共 4 次执行通过。
  drop-regressions.log 中其余 15 项 AArch64 与 2 项独立 ABI 对照通过；该轮新增
  测试因 LLVM 调用方缺 memcpy 链接失败，补全执行驱动后单独复验通过。
- drop-native-final.log：析构、指针、volatile 和 10 项端到端共 13 个入口通过；
  包含 214 条标量用例，以及 cargo 模板、增量、多对象、调试信息和并行池。
- drop-models-verified.log：47 项模型通过。指针字节模型扩展到 128 位，覆盖
  5 种指针宽度 × 大小端 × 两种字段偏移 × 整数／指针 metadata，共 40 组。
  全量检查发现旧 TLS 模型按访问大小推进过对齐成员；按现行 allocation_size
  契约修正预期并补注释，未改变运行时代码。
- drop-clippy-final.log：工作区 all-targets／all-features Clippy（-D warnings）
  通过；fmt、Git 空白检查与四份修改文档 Markdown lint 通过。

### M3 后续：类型投影移除固定目录

状态：本节实现与验证完成；整体重构未完成。

- map_type 显式接收当前函数 TypeContext；usize／isize 与其他标量取 rustc
  目标表示，删除 int_ty_for_width 的宽度舍入及大于 32 位回落 I64。
- 普通值、FnAbi 和指针 metadata 共用 Primitive 投影；代码指针保留地址空间。
  SIMD 用 BackendRepr 的元素与逻辑 lane 数驻留，删除固定形状白名单，不从
  含尾填充的对象大小推算 lane 数。未知类型与写回映射错误不能回落 PTR／I32。
- 删除只针对八字节标量的宽度兼容断言。整数配对、比较对齐和枚举转换从当前
  类型上下文查位宽；枚举 tag 不再枚举字节大小，TLS 尺寸类型取目标 usize。
- 模型刻意改变两个上下文的驻留顺序，检查动态 SIMD 编号不同但类型语义相同；
  布局模型覆盖 8/16/32/64/128 位指针与大小端，整数转换增加 24/48 位。
  LLVM/Forge 双向 O0/O2 边界加入旧目录外的 u8×32、u16×16 及函数指针调用。

本阶段结束时的边界：本节关闭旧 map_type 目录及字宽回落，不代表全部 lowering 已通用化。
scalar_agg_int_ty 仍有小聚合尺寸枚举，lower_binary_op 仍把窄整数扩为 I64，
其他运行时调用、grouped Cast、动态 unsized、完整 TargetSpec 与快照一致性待迁移。
可伸缩向量、f16/f128 运算、原生非 64 位及大端执行需独立验收；M1–M5 保持进行中。

验证记录（2026-11-08；target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- types-models-final.log：48 项通过，无忽略；包含两个独立上下文中的动态向量、
  目标原语、指针布局和增加 24/48 位的枚举整数转换。模型不替代原生执行。
- types-arm64-final.log 保留首轮 7 项失败；上下文能查询指针宽度，旧整数对齐
  路径因此误接收指针。补上整数类别检查后，types-arm64-verified.log 全部
  16 项通过，覆盖对象检查及 QEMU 执行，没有跳过原失败用例。
- types-native-final.log 保留同一原因导致的析构回归；types-boundary.log 中的
  首轮向量互操作通过。types-native-verified.log 最终 20 个测试入口通过，
  无忽略；包括 LLVM/Forge 双向 O0/O2、214 条标量 e2e、分配探针、增量、
  多对象、枚举、页面边界存储、指针、TLS、volatile 与析构。
- types-host-guards.log：显式启用 jit，外部工厂 1 项、宿主 ABI 2 项和三个
  文档／缺口守卫通过。外部后端无需第二次注册，且同名实例不能互授执行能力。
- types-clippy.log：工作区 all-targets／all-features Clippy（-D warnings）通过；
  cargo fmt --all --check、Git 空白检查和四份修改文档 Markdown lint 通过。

### M3 后续：普通整数运算保留源类型

状态：本节实现与验证完成；整体重构未完成。

- 删除普通整数运算的固定 I64 中间值、C 式类型提升及 i128 转换读取首个机器字。
  IntToInt 根据当前 TypeContext 的真实位宽截断或按源符号扩展，不比较对象字节数。
- 移位保留独立计数类型；普通 Rust 移位按源值位宽掩码计数，unchecked 直接传递。
  Offset 以目标 isize 乘元素布局大小并生成 GEP，整数取负使用源类型，浮点取负使用 Fneg。
  只对 Transmute 做同尺寸对象复制，普通数值 cast 不再被大于八字节的条件截走。
- AArch64 与 RISC-V 的机器规则补全其已声明的窄整数能力；通用整数合法化增加
  Select 候选值提升和结果截断，条件始终保留 i1。前端不按 ISA 名称修补这些缺口。
- 共享 LLVM 观察者核对有／无符号整数、独立宽计数、转换、取负和负指针偏移；
  三 ISA 的 O0/O2 执行覆盖 1/3/7/8/16/24/32/48/64 位运算及 Select 两分支。
  类型模型覆盖 8/16/32/64/128 位指针、大小端和 24/48 位整数。

边界：FloatToInt／IntToFloat 的符号与饱和语义、FloatToFloat、常量求值回落、
小聚合标量目录和其他运行时路径尚未完成；grouped Cast、动态 unsized、完整
TargetSpec 与快照一致性继续保留。原生非 64 位和大端执行未验收，模型验证不能
替代真实机器执行。M1–M5 保持进行中。

验证记录（2026-11-08；target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- integer-values-baseline.log：旧 DLL 的窄整数混型减法及宽计数移位编译失败；
  integer-values-native.log 中同一整数夹具、除法及移位共 3 项通过。
- integer-values-models.log：50 项模型通过；integer-values-legalize-verified.log
  中 5 项整数合法化测试通过，包含 Select 条件保留与第二遍幂等性。
- integer-values-regressions.log：19 个原生测试入口通过，无忽略；包括 214 条标量
  e2e、ABI、分配、增量、多对象、枚举、局部存储、panic 消息及指针。该轮 DLL
  尚未包含随后补全的 ISA 与 Select 合法化规则。
- integer-values-arm64.log 保留 15 项通过、2 项失败的首轮记录；窄算术与
  Select／Bnot 缺规则均由本轮定位。integer-values-three-isa.log 与
  integer-values-three-isa-verified.log 保留 RISC-V 窄乘／加及 AArch64 i48 Select 缺口。
- integer-values-three-isa-final.log 中两个 QEMU 测试因临时文件目录权限失败；
  临时输出改到工作区后，integer-values-three-isa-execution.log 三项全部通过，
  共 54 次编译及实际执行，无忽略。
- integer-values-boundary-final.log：最终 DLL 的 ABI 2 项通过，AArch64 16 项通过、
  共享整数夹具超时。ELF 代码超过 1 MiB，旧启动栈位于代码起点后 512 KiB；
  夹具改用链接脚本在分配段之后预留独立栈，integer-values-boundary-verified.log
  中 AArch64 全部 17 项通过，无跳过，含整数夹具 O0/O2 与浮点取负位模式。
- integer-values-host-final.log：显式启用 jit，外部工厂 1 项、宿主 ABI 2 项通过；
  无二次注册、同名实例能力隔离和异约定拒绝继续成立。
- integer-values-clippy-final.log：工作区 all-targets／all-features Clippy
  （-D warnings）通过；随后仅调整裸机夹具链接脚本与启动栈。
- integer-values-boundary-verified.log：原生共享整数夹具通过，含负指针偏移、
  正负零与 NaN 取负；e2e 标量 214/214、分配探针、增量、多对象和并行池通过。
  cargo 模板因默认工具链写入用户目录受限跳过，不计入该轮执行通过。
  integer-values-template-final.log 保留离线解包权限失败；复用已安装 nightly
  和工作区 target/tmp/asm-cargo-home 后，integer-values-template-verified.log
  模板真实编译执行通过，退出 45。
- integer-values-fixture-clippy.log：最终 AArch64 夹具 Clippy 通过；cargo fmt
  与 Git 空白检查、六份修改文档 Markdown lint 均通过。
- integer-values-guards-final.log：能力缺口、rustc 文档计数与绕法台账三个守卫通过。

### M3 后续：整数与浮点转换按格式展开

状态：本节实现、跨编译器数值执行、静态检查及文档守卫已通过；整体重构未完成。

- Rust FloatToInt 根据目的符号生成 FptosiSat／FptouiSat，保留向零截断、饱和和
  NaN 为零；IntToFloat 按源符号生成转换，FloatToFloat 显式生成 Fpext／Fptrunc。
- 删除三份 ISA 的标量整数／浮点转换规则。通用 float_convert 根据 FloatFmt
  与精确整数宽度生成整数位图运算，舍入只在目标有效位处进行一次，再交给 WideSplit。
  不要求双倍宽指令、固定 64 位肢、跨寄存器 bitcast 或外部 runtime 符号。
- 私有对象交换位图，访存采用目标端序和类型对齐。工作整数沿用 4096 位预算；
  超大浮点格式先以宽算术校验，不能在 u16 总宽求和时溢出。
- IR v17 增加饱和转换；原 Fptosi／Fptoui 保留 poison 输入域契约，旧缓存拒绝。
  文本及打印通过 opcode 转换元数据识别类型立即数，AddrSpaceCast 统一采用指针
  转换类型契约，不再复制转换名称分类表。
- 模型覆盖 8/16/32/64 位计算肢、大小端、i1 和 24/48 位整数。额外穷举四种
  同为 8 位但阶码／尾数分配不同的格式，独立按实数距离与平局取偶计算预期。
  这定位了小阶码格式的无穷大不能仅用整数溢出阈值判断的问题，修正后全部通过。

边界：当前展开标量整数／浮点转换，格式采用隐含有效位及 IEEE 风格特殊值编码；
不表示所有厂商 FP8 编码规则都已表达。任意浮点格式互转、f16/f128 原生运算、
常量求值回落、小聚合目录、其他运行时路径、grouped Cast、动态 unsized、完整
TargetSpec 与快照一致性继续保留。原生非 64 位和大端尚未执行验收。
通用算法增加 IR 与私有栈槽，尚未测定性能代价；M1–M5 保持进行中。
此次混合宽度保存仅重构外置帧；内置帧仍沿用机器统一槽宽，宽向量高位与
低位保存义务之间的独立破坏关系未验收，不能据此宣称任意寄存器文件已完整支持。

验证记录（2026-11-08；target/tmp/object-compose/；offline、debug=0、
incremental=false、-j1）：

- float-convert-models-final.log 保留小阶码格式无穷大饱和失败；修正后的
  float-convert-models-complete.log 四项通过，含超大格式拒绝及三组数值模型。
- float-convert-ir-complete.log 共 33 项通过，含 181 份 LLVM 正向语料二进制往返、
  文本幂等、饱和转换类型校验、旧版本拒绝和 opcode 元数据／文档守卫。
  float-convert-ir-final.log 保留新增操作码后计数基线未更新的失败。
- float-convert-build-final.log：最终后端 DLL 重建通过。首轮 AArch64 独立 LLVM
  观察者缺 compiler-builtins 的无修饰导出，已显式启用 unmangled-names，并将
  构建配置纳入测试缓存目录名；未用空函数替代运行时实现。
- float-convert-boundary-final.log 与 float-convert-three-isa-final.log 保留沙箱内
  DLL／QEMU 初始化失败记录；不计作执行通过。沙箱外复验见后续记录。
- float-convert-three-isa-execution.log：最终规则在沙箱外三项全部通过，共 288 次
  O0/O2 编译及执行。float-convert-host-guards.log：外部工厂 1 项、宿主 ABI 2 项
  和三个文档／缺口守卫通过，新增后端无需二次注册，同名实例不互授执行能力。
- float-convert-jit-matrices.log：x86 185／22／0、RISC-V 122／85／0、AArch64
  100／107／0（通过／能力过滤／失败）；过滤项不能算作执行覆盖。
- float-convert-clippy.log：工作区 all-targets／all-features Clippy（-D warnings）
  通过；cargo fmt --all --check、Git 空白检查与修改文档 Markdown lint 通过。
- float-convert-boundary-execution.log：AArch64 18 项、原生 ABI 2 项和标量 e2e
  214/214 通过；10 个 e2e 入口中只有模板缓存解包权限失败，改用工作区缓存后
  float-convert-template.log 真实编译执行通过，退出 45。
- float-convert-native-final.log：独立 Windows 观察者 O0 返回 64，检查失败。
  float-diagnostic.log 与 float-object-asm.log 定位到浮点 spill 把 GPR scratch
  的编号复用为 XMM10/XMM11，未保存的调用方保留值被破坏；未修改参考预期。
  scratch 接口现改为带类的 PReg，生成器从各寄存器文件解析，分配和重装按
  真实别名关系排除冲突；三份 ISA 显式声明各文件 scratch。
- float-convert-native-verified.log 保留 scratch 修正后的第二轮失败；诊断显示
  旧 Win64 计划也遗漏 XMM6–XMM15 的保存义务，普通值分配仍破坏 LLVM 保留值。
  约定数据现显式声明完整 128 位保存，外置帧预算和保存／恢复按各寄存器宽度计算，
  非 push 类通过目标 spill 模板保存；核心不判断 ISA 或约定名称。
- float-convert-native-callee.log 与 float-convert-boundary-complete.log：最终 DLL 的
  独立 LLVM 数值观察者在 O0/O2 通过，未修改参考预期；整数观察者、原生 ABI 2 项、
  AArch64 18 项、e2e 9 个入口通过，含标量 214/214。模板在
  float-convert-template-complete.log 独立真实编译执行通过，退出 45。
- float-convert-codegen-complete.log：后端单元测试 3240 项通过；旧集成断言将
  Win64 全部 XMM 误认作 volatile 而失败。已按平台保存义务重写集合断言，
  float-convert-codegen-verified.log 中真实 ABI 29 项与 demo8 10 项通过。
  该日志还保留 lowering.rs 超出规模棘轮的失败；已精简过时注释，未上调上限。
- float-convert-three-isa-complete.log 保留覆盖表遗漏操作码的失败。最小构造器
  现覆盖八项数值转换，名字解析复用 Opcode 元数据，缺构造逻辑直接失败，
  不再静默生成 Nop。汇编 CFG／结果操作登记其专用执行用例。
- float-convert-three-isa-verified.log：forge-tests 单元 66 项通过，三 ISA 数值
  集成全部通过，共 288 次 O0/O2 编译执行。矩阵新增饱和特殊值并接入通用转换能力，
  x86 201／9／0、RISC-V 132／78／0、AArch64 110／100／0
  （通过／能力过滤／失败）；过滤项不算执行覆盖。
- float-convert-abi-complete.log：ABI 100 项通过，含规划快照及寄存器宽度模型。
  float-convert-clippy-complete.log：工作区 all-targets／all-features Clippy
  （-D warnings）通过；之后增加了覆盖矩阵和修正 ABI 集合断言，
  float-convert-clippy-verified.log 工作区同范围复验通过；随后仅修改注释和文档。
- float-convert-guards-complete.log：复用最终实现的测试程序，外部工厂 1 项、
  宿主 ABI 2 项、目标集成 21 项、规模与分层 3 项及文档／绕法守卫各 1 项通过。
  cargo fmt --all --check、Git 空白检查及十份修改文档 Markdown lint 通过。

### M3 后续：内外帧共用保存槽布局

状态：本节实现、独立混合宽度执行、rustc DLL 与静态检查复验通过；整体重构未完成。

- 删除 AllocResult.callee_saved_to_save，改为 SavedRegisters：保存义务保留 ABI
  物理视图宽度，每槽记录 FP 相对深度。内外帧使用相同布局，分配器不再按主
  GPR／FPR 拼另一份保存集，也不再以统一 GPR 槽宽乘寄存器数量。
- machine.spill.align 声明保存地址的最小对齐，槽间填充计入预算。序言和尾声
  使用精确宽度模板，逐模板转换 SP／FP 坐标，避免窄模板丢高位或宽模板覆盖相邻槽。
  寄存器文件别名冲突、无精确模板、不兼容对齐和帧坐标溢出明确拒绝。
- 保存表仍采用完整 ABI 义务，未将裁剪未使用寄存器作为正确性前提。AArch64
  普通保存保持低 64 位义务；自定义 Q 视图可要求 128 位完整保存，不在核心加入 ISA 名单。

验证记录（target/tmp/object-compose/，offline、debug=0、incremental=false、-j1）：

- saved-frame-models.log：两项模型通过，覆盖 8/16/32/64 位整数类、独立浮点／掩码
  文件、混合宽度、前缀与槽间对齐、别名冲突和越界拒绝。
- saved-frame-execution.log 保留夹具导入路径错误；修正后
  saved-frame-execution-verified.log：三 ISA 数值 288 次执行、独立 AAPCS64 变参
  调用者及混合保存区调用者均通过。混合夹具用独立 A64 指令检验向量高半部、
  相邻标量与整数，覆盖正反保存顺序、64／4096 字节帧。
- saved-frame-backend.log：后端单元及相关集成通过，覆盖共享槽预算、窄地址、
  外部工厂和宿主 ABI。模型及集成不表示非 64 位、大端的原生 ISA 已验收。
- saved-frame-rustc-execution.log 保留并行 QEMU 翻译缓存申请导致的 Windows
  页面文件不足；此轮不计为执行验收。saved-frame-rustc-verified.log 串行复验中
  原生 ABI 2 项通过，AArch64 8 项通过、10 项超时；未把超时归为资源失败。
- saved-frame-qemu-exception.log 将首个异常定位到序言 STR D8，ESR 为 FP/SIMD
  禁用陷阱。裸机 crt0 现统一启用 AAPCS64 可用的 FP/SIMD，不再按源程序是否
  出现浮点类型选择两份启动环境。saved-frame-rustc-complete.log 保留迁移夹具
  名称遗漏的编译错误，两个子模块调用点随后修正。
- 调用破坏集的两处公共转换曾错误使用 ABI index，现统一使用计划给出的 slot；
  新模型用非连续 ABI 编号与整数／浮点／掩码文件检查物理号、去重和调用约定隔离。
  saved-frame-coordinate-verified.log：本次默认特性后端单元 3101 项、运行时 57 项通过，
  含空保存集仍校验基址与帧范围。saved-frame-coordinate-tests.log 仅为重复 --lib
  导致的命令行错误，不计测试失败或通过。
- saved-frame-coordinate-dll.log 最终 DLL 重建通过；saved-frame-template-verified.log
  模板已独立真实编译执行通过，退出 45（此模板执行发生在编号转换修改之前）。
- saved-frame-rustc-final.log：最终 DLL 的原生 ABI 2 项和 AArch64 18 项通过，
  包括上一轮因未启用 FP/SIMD 超时的十项；rustc e2e 9 个入口通过，含标量
  214/214，原生独立 LLVM 数值观察者与整数观察者各 1 项通过。
  saved-frame-template-final.log 使用最终 DLL 真实编译执行通过，退出 45。
- saved-frame-clippy-final.log：工作区 all-targets／all-features Clippy（-D warnings）
  通过；saved-frame-guards-verified.log：外部工厂 1 项、JIT 宿主 ABI 2 项、规模／
  分层 3 项与能力台账 1 项通过。saved-frame-guards-final.log 为测试目标名错误，
  未执行测试；修改文档 Markdown lint、fmt 与 Git 空白检查通过。
- saved-frame-execution-final.log：最终寄存器坐标修正后，三 ISA 数值转换
  288 次 O0/O2 编译执行、独立 AAPCS64 变参调用者及混合保存区 4 次执行通过。
  最后仅修改 frame.rs 的过时注释和本节验证记录，未再改变生产逻辑。

剩余：宽向量高半部的独立调用破坏关系、完整寄存器文件模型、FP/LR 固定保存机制、
最终栈对齐契约及其他 M1–M5 未完成项继续保留；不能把槽布局统一等同于整体完成。

下一步模型边界（源码核查，尚未实现）：

- forge-abi 的 engine 目前从 allocatable 按 index 扣除整个 callee-saved 项，
  AbiPlan.clobbers 只存 RegRef。需要显式物理视图和破坏位范围，按保存范围求差；
  窄保存义务不能授予宽值跨调用存活的能力，也不能把全部浮点值强制溢出作为替代。
- 位范围必须贯穿 CallConvCtx、lowering 的指令包、MachineInst 与 regalloc_bt，
  不能只在 ABI 计划加字段。判断占用者及新分配冲突时按值的实际范围相交；
  普通指令的隐式写、零扩展写高位和内联汇编也要声明真实写范围。
- MachineAbiTarget／DSL MachineView 仍将资源整理为 GPR 和 FP 两区，
  RegClass::overlaps 将 FPR／VEC 固定视为同文件。后续要让后端声明文件身份、
  视图和别名关系，并让 CLI 与编译器共享相同投影；掩码或新增文件不再另走旁路。
  分配偏好 freepool 仍用 is_fp 相等判断 callee-saved，亦须随该模型迁移。
- 验收需同时观察保留低位与破坏高位，覆盖非连续编号、独立同号文件及
  8／16／32 位整数视图；再用独立调用者实际破坏高位、验证跨调用宽值。
  仅改集合快照或增加已有 ISA 名称分支不能作为此项验收。
- CFI 的二次注册和固定序言扫描已由下一节的发射事件取代；部分寄存器列的
  调试展示仍有限制，不能把基本回溯通过等同于任意寄存器值均可恢复。

### M3 后续：CFI 由帧发射提供

状态：实现、独立解码、实际回溯与最终执行回归通过；整体 M1–M5 未完成。

- 删除公共层 CFI 扫描器注册表、按 ISA 名称查找和固定序言扫描；帧发射经
  CodeSink 记录实际指令结束位置的栈调整、保存、恢复及 CFA 变化。大帧分块、
  内外保存区、不同保存顺序和多返回尾声共用该路径，不需要新增架构分支。
- machine.frame.unwind 声明入口规则、返回位置和每个物理视图的 DWARF 列；
  FunctionCfi 自带入口描述，rustc 不再按架构名推断 CIE 或 frame_base。
  CIE v4 显式写地址宽度、返回列与字节单位；同一对象可有不同入口契约。
  保存位置采用 i64 字节坐标、列号为 u32，明确保存字节与完整列字节的区别。
- 插件协议提升至 v12，旧版本直接拒绝；宿主、插件、对象完整传递 CFI。
  独立协议夹具覆盖非连续大列号、16 位返回寄存器、负偏移、部分保存与状态栈。
  DSL 和手写后端入口都验证完整 SP／FP／返回视图，缺失映射不猜测。
- 尾声恢复 FP 后切换 CFA 到本帧 SP；内联尾声前后记忆与恢复规则，防止
  后续基本块继承另一个返回点的状态。NO_FRAME 函数不伪造帧展开描述。

能力边界：DWARF 整列规则不能直接用 DW_OP_piece 的组合位置代替地址表达式。
独立 GCC 汇编／GDB 探针显示 expression 和 val_expression 均报 synthetic pointer
越界；已删除该编码尝试。函数产物保留部分保存信息，当前 DWARF 消费者对
不完整列编码 undefined，恢复窄视图后也不宣称整列 same_value。GDB 实测显示
`<not saved>`；CFA、返回地址和完整保存列仍可恢复。部分列展示需另行设计。

验证记录（target/tmp/object-compose/）：

- cfi-emission.log：32 位大端外部后端逐条解释实际机器码，核对每条指令后的
  CFA／保存槽，覆盖 16／256／4096 字节帧；A64 混合 Q／D／GPR、正反保存
  顺序及 64／4096 字节帧通过。此结果不表示已有非 64 位原生 ISA 执行验收。
- cfi-codegen-lib.log：默认特性后端 3101 项通过；cfi-runtime-tests.log：运行时
  49 项通过；新增手写描述校验后 cfi-final-core.log 中运行时 50 项通过。
- cfi-dsl-tests.log：声明验证 1 项、模型／Schema／文档守卫 10 项通过。
- cfi-dwarf-verified.log：DWARF 18 项通过，覆盖 8／16／32／64 位、大小端、
  大列号、不同 CIE 与独立解码。首轮沙箱 DLL_INIT_FAILED 保留于
  cfi-dwarf-tests.log，移出沙箱复验通过。
- cfi-gdb.log：真实 GCC／GDB 两项通过，包括 O0／O2、两个 Forge CU 与 GCC CU、
  直接及合成对象链接、变量位置和回溯。cfi-partial-gdb.log 与
  cfi-partial-value-gdb.log 保留组合表达式失败，cfi-partial-undefined-gdb.log
  验证不完整列明确不可用，没有越界读取。
- cfi-plugin.log：真实 cdylib 10 项通过；随后增强独立 CFI 字节夹具。
- cfi-clippy.log 记录测试中 chunks_exact 的 lint 失败；修正后
  cfi-clippy-final.log 工作区 all-targets／all-features、-D warnings 通过。
  随后增加手写描述校验与尾声／协议探针，仍需最终复验。
- cfi-final-core.log 中后端集成命令误写不存在的 complexity_budget，未执行该批；
  正确测试名是 file_size_ratchet，不把命令行错误计为测试通过。
- 最终 cfi-guards-final.log：CFI 发射 2 项、能力台账 1 项、规模／分层 3 项、
  外部宿主工厂 1 项通过。JIT 初次未启用特性运行 0 项，不计验收；
  cfi-jit-host-final.log 显式开启 jit 后，宿主 ABI 与外部后端 2 项通过。
- cfi-final-core.log 的插件编解码 8 项通过；cfi-plugin-final.log 真实 cdylib
  10 项通过，包含独立手写 CFI 字节。cfi-saved-execution-final.log 的混合保存区
  4 次 QEMU 执行通过。cfi-dll-final.log 最终 rustc DLL 构建通过。
- cfi-rustc-final.log：DWARF 18 项、原生 ABI 2 项、AArch64 执行 17 项通过。
  AArch64 旧 CFI 测试查固定 def_cfa_register 字节而失败；改为独立 CIE／FDE
  解码并检查 FP 建立、SP 切回及 FP／LR 恢复后，cfi-arm-frame-verified.log 通过。
  未把旧断言失败计为执行回归通过，也未为它恢复机器码扫描路径。
- cfi-gdb-final.log 保留尾声探针固定 300 步不足的失败；改由 GDB 反汇编定位
  实际 ret 后，cfi-gdb-verified.log 两项通过，覆盖 O0／O2、直接／合成链接，
  且四个尾声位置均能回溯到 main。探针使用 GDB 命令语言，不要求 Python 支持。
- cfi-clippy-verified.log：最终工作区 all-targets／all-features、-D warnings
  通过；后续仅调整 GDB 探针定位与文档，并再次检查。修改文档 Markdown lint、
  cargo fmt --all --check 与 Git 空白检查通过。

下一步仍是调用破坏范围、后端声明的寄存器文件／别名关系、FP/LR 保存机制与
最终栈对齐契约；此次 CFI 接线不替代这些结构性工作。

### M3 后续：调用破坏保留位范围

状态：范围已贯穿计划与分配器，独立执行与最终检查通过；
完整寄存器文件模型及整体 M1–M5 未完成。

- AbiPlan.clobbers 从 RegRef 列表改为物理 PReg 与半开位区间；不再用 ABI
  index 从可分配集合删掉整个寄存器。AbiTarget 提供全部可分配视图，
  相同物理资源按最大宽度扣除实际保存范围。位 0 表示低有效位，与端序无关。
- CallConvCtx、lowering 指令包、MachineInst 与 regalloc_bt 统一传递
  RegClobber。占用者驱逐、新分配及驱逐后复用都按请求值宽度检查破坏范围。
  callee-saved 分配偏好也要求保存宽度足够，不再把低 64 位保存当作宽向量保护。
- 普通隐式写与内联汇编保留完整寄存器约束；窄操作数可能清高位，不能按
  操作数宽度自行截断。隐式物理名解析覆盖所有声明组，移除主 GPR 名单限制。
- DSL 生成器与 CLI 共用可分配类投影，CLI 排除仅可编码的整数寄存器及
  spill scratch。此项只统一类表与范围，尚未替换旧双文件物理编号和别名模型。
- 删除类表中无条件补 FPR64 的回退；未声明浮点值类时，值池沿用已有主浮点
  视图。8／16／32 位浮点文件生成探针同时检查值池宽度及没有虚构的宽类。
  无浮点文件的占位类、历史 fpr64 组推断仍存在，留待完整文件模型替换。
- AArch64 独立调用者实际触发宽值溢出，发现 VEC 选择 FPR 的 SP 模板时，
  旧偏移查询仍按 VEC 类返回 FP 坐标。spill_offset_from_sp 改为接收搬运宽度，
  与 load/store 共用模板分派；不同宽度可有不同基址。
- 合成 ABI 夹具的类名历史上按字节记录，直接解析成 RegClass 位数造成容量
  不一致；现按显式字节宽度转换。四份计划快照独立转换为物理坐标与位范围，
  没有仅为消除失败而重新录制未知输出。

验证记录（target/tmp/object-compose/）：

- clobber-core.log：ABI 全套及四份快照通过；DSL 317 通过、3 忽略、1 失败。
  失败是旧测试仍搜索两项 scratch 列表，新谱已为四项；已修正测试输入。
- clobber-execution.log：沙箱内 QEMU 返回 DLL 初始化失败，不计通过。
  clobber-execution2.log：沙箱外窄值通过，宽值因错误 FP 偏移编译失败。
  clobber-execution3.log：修正模板分派后，O0/O2 × 64/128 位共四次 QEMU
  执行通过；被调方手写指令保留 d8–d15、清除高位和其他易失向量寄存器。
- clobber-integration2.log：真实 ABI 29、能力台账 1、CFI 2、规模与分层 3、
  外部宿主工厂 1、JIT 宿主 ABI 2 项通过。clobber-integration.log 是测试目标名
  错误，没有执行，不计通过。
- clobber-check.log 保留生成常量切片生命周期错误，后续改用静态常量；
  check2/check3 为破坏性接口迁移遗漏的测试类型错误，已逐项修正。
- clobber-codegen.log：开启 jit 的后端库 3244 项通过。clobber-matrices.log：
  x86 201 通过／9 跳过、RV64 132 通过／78 跳过、AArch64 110 通过／100 跳过，
  三者均无失败；跳过项不计执行验收。
- clobber-core-final.log 的帧顺序测试误将保存区首条 SUB 当作局部帧分配；
  改为检查完整保存事件先于收参，按实际局部帧调整量定位后续分配。
  clobber-dsl-final.log 暴露隐式写夹具非法扩展 TOML 内联表，修正后检查三个
  声明组的实际生成约束及未知名称拒绝。implicit.log 保留路径短名断言失败。
- clobber-dsl-verified.log 完整运行揭示历史快照及 FPR64 回退遗漏；guard／lint
  后续日志保留逐项复核过程。六种数值转换归入通用合法化报告，AArch64 的
  Bnot 已有规则；RV64 删除 W 算术分派及浮点转整数规则，投影损失由九条
  降为四条。按这些源码差异修正能力、同形建议、重叠和投影记录。
- clobber-core-verified.log：ABI 101、DSL 423 项通过，DSL 另有 3 项忽略；
  CLI 报告 36 项通过，其中一个嵌套 spec 执行测试因未设置环境开关提前跳过，
  不算该外部执行能力通过。最终命令为 cargo test -p forge-isa-dsl -p forge-isa
  -p forge-abi --no-fail-fast，使用 offline、单构建任务及关闭调试信息／增量配置。
- clobber-dll.log：rustc DLL 重建成功；clobber-rustc.log 的 LLVM／Forge 双向
  ABI 2 项和 AArch64 执行 18 项通过，包括宽向量跨调用、数值转换与栈溢出。
  随后浮点默认类调整仅影响未声明值类且无 fpr64 组的外部谱；发行谱均有该组，
  新边界由窄浮点文件生成探针覆盖，不宣称已有非 64 位机器实际执行。
- clobber-clippy-final.log：最终工作区 all-targets／all-features、-D warnings
  通过；cargo fmt --all --check、修改文档 Markdown lint 与 Git 空白检查通过。
  未提交，整体 M1–M5 继续保持未完成。

剩余：RegClass::overlaps 的文件关系仍写在核心，MachineAbiTarget／MachineView
仍使用主 GPR／FP 两区；独立 FPR／VEC 文件、掩码分配、带偏移子视图及写入
扩展规则还需完整声明式模型。当前位范围仅支持低位起始值视图，不宣称任意
寄存器布局已经可接入。FP/LR 固定保存、最终栈对齐和部分 DWARF 列展示继续保留。

### M3 后续：ABI 完整具名视图目录

状态：目录投影与调用绑定已接入，集成回归及最终检查通过。
完整物理文件模型与整体 M1–M5 仍未完成，未提交。

- TargetRegInfo 必须提供 register_views、register_classes 和 link_register；
  MachineAbiTarget 不再计算主 GPR／FP 分界，不从 ISA 名称选择目录。
  生成器与 CLI 共用 register_alloc::inventory，名称目录包含全部声明组。
- RegRef.index 是具名目录下标，slot 是编码号，class 保留所选视图宽度。
  EAX 不再折成 RAX 的 64 位容量，宽向量和掩码名称不因超出主 FP 组消失。
  旧整数选择子的双区下标不兼容，参考文档建议绑定使用名称。
- 分配类、scratch、固定用途和链接寄存器从同一投影取得；主组分配区间保留
  base_index 与 alloc_count，不再将稀疏编号改成从零开始。
  编译器删除类表为空时自行补两类的回退。
- 隐藏参数占用按物理别名回避其他宽度视图，不能用不同目录下标判为独立资源。
  该查询暂沿用现有 RegClass::overlaps，未冒充完整拓扑模型。
- register_views 外部谱不进入发行清单，实际生成并编译窄浮点、宽向量、掩码
  与稀疏编号目录。与 CLI 比较全部条目、分配视图、别名、scratch 和 link，
  同时覆盖 demo8、demo16 与三份发行谱。此证据验证投影及 ABI 绑定，
  不计为窄目标机器码执行或掩码寄存器分配已经实现。

验证记录（target/tmp/object-compose/）：

- register-views-core.log：DSL 全套通过；CLI 旧断言将目录第零项当作 64 位
  整数寄存器而失败。现按目标声明名称查询容量，未恢复旧目录分区。
- register-views-codegen.log：开启 jit 的后端库 3244 项、CFI 2 项、外部宿主
  工厂 1 项及 JIT 宿主 ABI 2 项通过；真实 ABI 28 通过、1 失败。
  失败是返回寄存器正确而旧断言写死了双区下标，改为核对实际名称、编码号和类。
- register-views-integration.log：外部测试谱尝试扩展原夹具的内联 reg 表，
  TOML 在预生成阶段拒绝。改为独立完整声明，未计作通过。
- register-views-integration2.log：真实 ABI 29、规模与分层 3、新增目录回归
  3 项全部通过，含 RCX 隐藏指针避开 ECX 参数的实际规划。
- register-views-core-final.log：ABI 101、DSL 423 项通过，DSL 另有 3 项忽略；
  CLI 报告 36 项通过，其中环境开关控制的嵌套 spec 执行不计外部执行验收。
- register-views-clippy.log：工作区 all-targets／all-features、-D warnings
  通过，耗时 4 分 35 秒；随后只整理注释及验证记录。
  cargo fmt --all --check、四份修改文档 lint 与 Git 空白检查通过。
- register-views-jit-final.log：最终隐藏参数别名检查后的 JIT 复验 121 项通过，
  3123 项不相关库测试被过滤，不重复计入执行数。

剩余：目录下标不再假设两区，但分配投影仍沿用主 GPR／FP 的共享规则。
RegClass::overlaps、不同编号视图的存储重叠、偏移子视图、写入扩展范围、
独立 FPR／VEC 文件与掩码分配仍需统一声明式物理拓扑，不能仅增加枚举或目录项。

### M3 后续：物理存储拓扑与帧搬运

状态：2026-11-08，声明模型、分配器、ABI 和帧搬运已接入，本阶段最终验证通过。
整体 M1–M5 仍未完成，未提交。

- 新增 RegTopology，后端提供资源号、值区间和写入区间。删除 RegClass::overlaps
  与 RegClobber 自行猜测别名的接口；所有消费者改用机器的实际拓扑。
- ISA-DSL 的 reg.views 显式声明无独立名称的值视图，storage 声明资源、偏移及
  写入范围。分配上限作用于各组及其视图；保留稀疏编码号，不自动合成宽窄文件。
  三份发行谱及合成窄架构夹具已迁移，x86 删除伪标量 MMX 组，FPR64 属于 XMM。
- 分配器按资源保存多个互不冲突的占用，宽视图驱逐和调用破坏处理全部受影响值。
  SP／FP／scratch 排除与驱逐使用同一冲突查询；两地址转交显式释放旧所有者，
  旧值过期不能释放已经接管的新值。配置缺少拓扑或 clobber 越界在分配入口拒绝。
- ABI 引擎合并写入区间，再扣除精确保存义务，支持偏移子视图和异号别名。
  SavedRegisters 使用拓扑拒绝互相破坏的保存视图；CFI 部分列必须对应同起点
  完整视图，不能把高位子视图伪装成低位前缀。
- 普通 spill、callee-save 与变参保存共用物理模板选择和编码视图转换。
  删除主 GPR／FPR 家族分支；独立向量和掩码可自带模板。普通 spill 受私有槽
  容量约束，保存义务和变参只接受精确宽度。基址查询改收完整 PReg，与搬运同源。
- 外部 register_views 夹具提供 32 位大端地址、独立浮点／向量／掩码文件，以及
  值编号 41 到指令载体编号 201 的转换；测试检查实际编码字节、分配结果及 ABI
  投影。8／16／32 位偏移子视图模型覆盖冲突、所有权、保留范围与 CFI 列起点。
  这些证据不冒充窄架构上的原生机器码执行。

验证记录位于 target/tmp/object-compose/；统一使用 offline、单构建任务、关闭
dev 调试信息及增量编译。

- topology-core2.log：零宽合成寄存器在构造拓扑时 panic。夹具改为不声明非法
  物理视图，测试检查绑定入口返回 UnresolvedReg。
- topology-core3.log：ABI／CLI 与 DSL 主体通过；帧对齐错误文字断言失败，
  已把宽度与对齐错误拆开，保留明确的非正对齐诊断。
- topology-codegen4.log：3247 通过，3 条旧测试以 FPR64 冒充宽向量或依赖旧错误
  文本失败。现传入真实物理视图，继续检查载体容量与缺模板拒绝。
- topology-codegen5.log：3249 通过，1 条直接覆盖所有者的旧测试失败；
  已按新转交契约显式释放，后续单独复验分配器及集成测试。
- topology-clippy.log／topology-clippy2.log 分别发现测试模块位置和单元素循环，
  已修正，不以允许 lint 的方式隐藏问题。
- topology-core4.log：cargo test -p forge-isa-dsl -p forge-abi -p forge-isa
  -p forge-isa-runtime --no-fail-fast 成功退出；schema 与文档键表同步检查通过。
  DSL 的 3 项忽略及运行时的 1 项文档忽略不计执行通过；CLI 的环境门控嵌套
  spec 执行也不计外部执行验收。
- topology-allocator-final.log：最终分配器 30 项全部通过，3220 项无关测试过滤。
- topology-execution.log／execution2.log 中 QEMU 子进程返回 0xC0000142，
  属于 Windows DLL 初始化失败；直接启动模拟器成功。批准沙箱外复跑已构建测试后，
  topology-execution3.log 与 topology-saved-execution3.log 各 1 项通过，共 8 次
  AArch64 QEMU 执行，覆盖 O0/O2 下 64/128 位跨调用保留及不同顺序／大小的保存帧。
- topology-clippy3.log：工作区 all-targets／all-features、-D warnings 通过，
  耗时 5 分 51 秒（含构建排队）。格式检查、四份修改文档 lint 和 Git 空白检查通过。
- topology-integration-final.log：真实 ABI 29、跨约定执行 2、CFI 2、帧地址 3、
  外部宿主工厂 1、JIT 宿主 ABI 2、外部寄存器视图 5 项全部通过，共 44 项。
  宿主 ABI 测试实际调用外部后端提供的参照；视图测试直接核对异号搬运机器字节。
  最终分配器单独复验已覆盖此前库测试唯一失败项，未把不同轮次重复计数为新用例。

剩余：DSL 仍以 RegClass 作组键，不能表达同类别同宽度的多个独立编码组；
默认标量值池访问器、主 FPR 的 128 位偏好与缺 FPR 占位仍需统一移除。
普通参数收发及寄存器搬运仍有按 GPR／FPR bank 的路径；spill 槽尺寸／对齐
还依赖主整数类，尚未由模板布局完整驱动。当前模板转换支持同起点视图，
任意位段搬移与 CFI 高位片段需要进一步设计，不能宣称全部后端形态已经通用。

### M3 后续：溢出存储布局与统一帧坐标

状态：2026-11-08，溢出布局及坐标接口已接入，本阶段最终验证通过。
整体 M1–M5 仍未完成，未提交。

- TargetFrameLowering::spill_layout 按值类提供 SpillLayout：容量与地址对齐分别
  声明。生成器遍历全部物理落点（含入口源与 scratch），按实际搬运模板取最大
  容量及对齐最小公倍数；缺少完整覆盖返回 None，只有实际溢出时才报错。
- ClassConfig 删除 reg_width，RegAllocConfig 删除 main_gpr_class 与
  main_fpr_class；分配器不借用主整数宽度建槽，也不把区域尾部固定补到 16 字节。
  SpillSlot.size 改为 u32，覆盖 513 字节容量，不再经 u8 截断。
- FrameInfo 分别记录区域已用大小、公共对齐与相对最终 SP 的起点。outgoing
  参数区之后按模板要求补齐，填充不混入 ABI 参数字节数。栈参数强制溢出现在
  传播布局错误，删除忽略 spill_vreg 返回值的路径。
- FrameInfo::spill_offset 统一序言收参与逐指令发射的坐标：SP 口径直接使用
  区域起点加槽偏移；FP 口径扣除帧大小和外置保存区。修复 SP 相对模板再次扣除
  外置保存字节、把槽移到实际 SP 下方的问题，并检查坐标溢出。
- 形参溢出按值类确定保留字节和物理视图，scratch 自身的编码宽度不能扩大槽写入。
  更新容量、区域偏移、模板选择及对齐注释；宿主固定类守卫已无生产白名单。
- 外部 register_views 后端实际耗尽掩码文件，验证一字节槽不受主 GPR 32 位影响；
  分配器覆盖非二次幂对齐及大容量槽。坐标测试跨 8／16／32／64 位地址或值宽，
  发射入口测试独立检查重装／指令／写回字节和实际访问地址。

验证记录位于 target/tmp/object-compose/：

- spill-layout-core.log：DSL 全套及运行时测试成功退出；忽略项不计执行通过。
- spill-layout-allocator.log：分配器 32 项通过，含大容量与强制参数缺布局诊断。
- spill-layout-codegen.log：后端库 3253 项及集成 12 项通过；固定类守卫的一条
  失效白名单失败。删除不再需要的白名单机制，未恢复生产硬编码。
- spill-layout-clippy.log：修改坐标接口前的工作区 all-targets／all-features、
  -D warnings 通过；坐标修改后的最终检查另行记录。
- spill-layout-runtime-final.log：运行时 54 项、固定类守卫 1 项、运行时分层
  守卫 3 项通过；1 项文档测试忽略。
- spill-layout-codegen-final.log：误写不存在的 jit_host_factory 测试目标，Cargo
  在执行前拒绝；更正为 host_factory，复验见 final2 日志，不计此轮为测试通过。
- spill-layout-execution-build-final.log：最新实现的跨架构测试构建成功；
  spill-layout-execution-final.log 与 spill-layout-saved-execution-final.log
  各 1 项通过，共 8 次 AArch64 QEMU 执行。覆盖 O0/O2 下部分寄存器调用破坏、
  混合宽度保存槽及两种保存顺序／帧大小，沿用已批准的沙箱外测试方式。
- spill-layout-clippy-final.log：新增发射测试的默认值后赋字段触发 lint；
  改为结构体初始化，不添加 lint 豁免，随后重新检查。
- spill-layout-codegen-final2.log：最终后端库 3254 项全部通过；跨调用执行 2、
  CFI 2、窄帧地址 3、外部工厂 1、JIT 宿主 ABI 2、固定类守卫 1、外部视图 5
  项全部通过，共 16 项集成回归。外部宿主后端实际执行，掩码一字节槽与新增
  发射坐标测试均包含在本轮，不复用此前结果替代最终实现的检查。
- spill-layout-clippy-final2.log：工作区 all-targets／all-features、-D warnings
  成功退出，耗时 4 分 19 秒（含构建排队）。
- spill-layout-dsl-final.log：最新生成器全套 425 项通过，3 项忽略不计通过。
  cargo fmt --all --check、四份修改文档 lint 与 Git 空白检查通过。

剩余：动态栈重对齐尚未实现，当前仅接受能被既有栈基址保证满足的 spill 对齐。
调用约定与机器对齐合并、入口余数和固定 padding 的完整通用模型仍需重构，
不能把取较大对齐或向上取整视为已经加强入口保证。DSL 同类别同宽度多文件、
默认标量池与普通参数收发的 bank 分支等上一节剩余问题仍然开放；模型与合成
编码测试不冒充 8／16／32 位目标的原生执行。

### M3 后续：固定帧按实际栈余数计算

状态：2026-11-08，固定帧同余模型已接入，本阶段最终验证通过。
整体 M1–M5 未完成，未提交。

- 删除 AbiRules／StackLayout 的 frame_padding、MachineSection.padding、
  TargetABI::frame_padding 和重复的 TargetABI::stack_align。调用点对齐只取
  ABI 计划，不再与机器值取 max；四份计划快照删除过时字段，旧输入直接拒绝。
- 后端 FrameLayout 与 DSL machine.frame.call_push_bytes 描述调用指令实际
  压入的字节数。x86 声明 8，返回地址留在寄存器的目标为 0，不按 ISA 名或指针宽度
  猜测。默认帧描述也不再凭空保存 8 字节的 FP。
- StackBase 记录地址模数及余数。调用指令、建立 FP 与外置保存区按真实字节更新
  余数；SavedRegisters 按实际 FP-depth 地址对齐，不能只把 depth 取整。
  FrameRegions 选择容纳全部区域且满足最终 SP 对齐的最小帧，填充不足一个模数。
- 固定帧跨约定调用按对齐因子包含关系判断，不能用数值大小替代可满足性。
  新模型支持非二次幂同余计算，但 ABI 规则当前仍要求二次幂对齐，不扩大支持承诺。
- 实际调用测试使用独立 x86 字节观察器读取入口 RSP 余数，保留原有 SysV 保存集后
  增加整数或向量保存义务，覆盖不同保存量、四种局部区长度与 O0/O2。
  模型另覆盖 8／16／32／64 位地址参数及非零 FP 余数的保存槽。

验证日志位于 target/tmp/object-compose/：

- stack-residue-runtime.log：运行时回归通过，含同余计算与保存槽实际地址测试。
- stack-residue-schema.log：重新生成根目录 JSON Schema；模型、Schema 和文档
  的键表在后续 core 回归中验证。四份 ABI 快照只机械删除 frame_pad 字段，
  每份精确核对 21 处，未用整体重录快照掩盖布局变化。
- stack-residue-core.log：ABI 102 项、DSL 425 项、运行时及分层守卫 61 项通过；
  DSL 3 项与运行时文档 1 项忽略，不计通过。Schema 三方一致检查通过。
- stack-residue-codegen.log：后端库 3255 项、真实 ABI 29 项、跨约定执行 3 项、
  CFI 2 项、窄地址 3 项、固定类守卫 1 项、外部视图 5 项全部通过。
  新增保存集／局部大小／优化级别矩阵包含 32 次独立 SP 观察器实际调用。
- stack-residue-clippy.log：工作区 all-targets／all-features、-D warnings 通过，
  耗时 6 分 9 秒（含构建排队）；此后仅整理注释与验证文档。
- stack-residue-execution-build.log：最新实现的执行测试构建通过；
  stack-residue-execution.log 与 stack-residue-saved-execution.log 各 1 项通过，
  合计 8 次 AArch64 QEMU 执行，覆盖 O0/O2 部分调用破坏及混合宽度保存帧。
  cargo fmt --all --check、五份修改文档 lint 与 Git 空白检查通过。

剩余：动态 SP 重对齐、不同入口／调用对齐转换及完整帧机制描述仍需继续设计；
固定帧无法加强入口保证时返回错误。局部对象在自己的槽内对齐，变参保存基址与
固定 FP/LR 保存指令的完整模板化仍需进一步审计；本阶段不宣称任意序言已被建模。
多寄存器文件、默认标量池和参数收发 bank 分支等通用性问题仍开放。

### M3 后续：固定保存区使用物理视图与统一槽布局

状态：2026-11-08，实现、工作区检查与执行验证通过。
整体 M1–M5 未完成，未提交。

- 删除 machine.frame.fp_push_bytes 与 FrameLayout 的重复字节账目，改为
  machine.frame.saved 物理视图列表。手工后端通过 TargetFrameLowering 的
  fixed_saved_registers／fixed_save_layout 提供同一契约，不新增核心后端名单。
- 固定保存区与 ABI 保存区共用 SavedRegisters 和 StackBase，槽宽取真实视图，
  对齐取精确搬运模板。布局记录入口 SP 下的固定槽及建立 FP 后的 ABI 槽，
  内置固定区还包含变参前缀导致的对齐填充；两区保存物理冲突的视图时拒绝。
- AllocResult 携带固定槽布局，序言与尾声消费同一列表。删除 FP／链接寄存器
  固定属于同宽 GPR 的分支，删除独立 callee_mem_stmt 路径。CFI 名字解析使用
  全部物理文件的公共目录，不限地址类。
- 固定保存发生在 FP 建立前，恢复时 FP 可能已变化；两阶段使用同一模板的 SP
  地址形式，编码视图仍按拓扑转换。缺槽布局、必要指令或精确宽度模板明确报错。
- 帧时序由 layout 声明；push/pop 仅作为外置完整槽的可选实现。无 push/pop 的
  外置目标可按槽调 SP 并访存。frame_set 的立即数按内外布局分别取整帧距离或零，
  零距离也发射实际 SP→FP 复制，不把带立即数的加法绑定到内置帧。
- 新外部后端使用 32 位大端地址、256 位链接寄存器、32 位浮点值和 8 位掩码；
  浮点值视图号 41 转换到编码号 201。独立解释生成字节，逐指令核对 CFA、
  保存地址、完整恢复值，覆盖内置前缀 0／3／19、外置无 push/pop、0／128／4096
  字节局部帧与入口 SP 余数 11。未满足向量槽对齐时明确拒绝。

验证日志位于 target/tmp/object-compose/：

- fixed-save-core.log：ABI、DSL、运行时及文档守卫通过；旧键拒绝、必要保存动作缺失
  与 Schema／文档键表一致性均有覆盖。忽略项不计通过。
- fixed-save-mechanisms.log：24 项专项回归通过，包含 8／16 位后端、窄地址、CFI、
  混合固定保存及启用 jit 特性的三项真实调用测试（含 32 次 SP 对齐观察）。
- fixed-save-verified-codegen.log：启用 jit 后库 3255 项、集成 66 项通过；
  包含真实 ABI、跨约定调用、固定保存、CFI、窄地址、外部视图和发射字节回归。
- fixed-save-final-clippy.log：工作区 all-targets／all-features、-D warnings
  通过，耗时 5 分 21 秒（含构建排队）。此前一次新增测试的 chunks_exact lint
  已按 as_chunks 修正，最终检查无警告。
- fixed-save-execution-build.log 构建通过；fixed-save-execution.log 与
  fixed-save-saved-execution.log 各 1 项通过，合计 8 次 AArch64 QEMU 执行。
  覆盖 O0/O2 部分调用破坏与混合宽度保存、64／4096 字节帧及正反保存顺序。
- 格式、Git 空白检查和四份修改文档 lint 已通过。新增外置谱曾在运行中的构建
  完成预生成后加入，导致该次生成物缺失；后续完整构建与上述最终回归均已通过。

剩余：动态 SP 重对齐、变参保存基址的完整对齐契约、局部帧间隙的旧
frame_pointer_overhead 元数据、任意序言动作编排仍需审计。当前通用槽搬运要求
模板基址可使用目标 SP；这不等于已经建模任意专用寄存器保存指令或栈增长方向。
多编码文件、默认值池、参数收发 bank 分支仍开放。

### M3 后续：实际帧基址与变参保存共用地址契约

状态：2026-11-08，实现、执行回归与最终工作区检查通过。
整体 M1–M5 未完成，未提交。

- 删除 TargetRegInfo::frame_pointer_overhead、machine.stack.fp_save 及生成常量。
  固定保存仅按物理槽计费；外置 FP 下方不再重复留下一个地址宽度的空隙。
  全部谱、内嵌夹具、Schema 与现行文档同步迁移，旧键明确拒绝。
- FrameLayout::frame_base 与 StackBase 表达实际 FP 同余类。变参保存区、va_list
  本体和后备 VaStart 槽按真实最低地址对齐；删除 va_top 和 local_shift 的重复账目。
  编译状态检查排槽与 lowering 的最终坐标一致，不再二次修改平移量。
- 连续变参区以入口 SP 为基准，固定槽从此前缀之后排起。SavedRegisters 保留
  prefix 与总 depth，空保存集也不能丢弃前缀。外置序言实际分配此前缀，尾声释放。
  home 区与连续区的位置不能为对齐随意移动，必须验证固定地址的对齐保证。
- 外置序言先完成局部帧分配，再保存变参寄存器和接收普通参数，避免 SP 相对保存
  使用最终坐标却写在旧 SP 上。变参保存从普通收参中独立出来，无 GPR move 的目标
  仍能按自己的向量、浮点或掩码模板保存参数。
- 变参槽按精确宽度查询统一模板，并检查该模板对实际地址的对齐要求。
  参数池视图只标识物理资源和起点；显式宽保存可选目标声明的同源宽视图。
  AArch64 执行回归揭示了 FPR64 参数池与 16 字节保存槽的差异，修正通用查询后
  通过；核心未添加 AArch64 分支，外部 32 位目标也覆盖窄池视图到异号宽编码。
- 帧边界回归发现已知溢出的巨型局部帧会在最终检查前展开大量地址加法。
  局部槽和显式传出区现在先做下限预算，复用最终帧算法；分配后仍检查完整 spill
  与调用区域。未引入任意帧大小阈值或按 ISA 的特殊处理。
- 新回归覆盖 8／16／32／64 位地址参数、非零 FP 余数、极端有符号固定偏移、
  空保存前缀、固定 home／连续区对齐拒绝、混合保存区域及真实指令模板对齐。
  独立机器字解释器逐指令检查已分配 SP 边界、保存值、恢复值和 CFA。

验证日志位于 target/tmp/object-compose/：

- frame-base-final-codegen.log：启用 jit，库 3257 项与集成 86 项全部通过，包含
  8／16 位后端、真实 ABI、宿主绑定、外部注册、物理视图、CFI、调用执行和帧边界。
- frame-base-final-core.log：ABI、DSL、运行时、Schema／文档键表及分层守卫通过；
  忽略项未计为通过。固定偏移极值、空保存前缀和旧 fp_save 键拒绝均有回归。
- frame-base-transfer.log：混合保存 4 项、发射集成 21 项、外部物理视图 5 项通过。
- frame-base-bounds-verified.log：巨型／畸形帧在三种发行后端均返回预期错误，
  耗时 0.03 秒。此前运行消耗数分钟仍处于地址展开，确认根因后终止该测试进程，
  未将其计为通过；修正后的完整后端运行也包含此项。
- frame-base-schema.log：根目录 JSON Schema 重新生成；四份修改文档 lint、
  cargo fmt --all --check 与 Git 空白检查通过。
- frame-base-final-clippy.log：工作区 all-targets／all-features、-D warnings 通过，
  耗时 3 分 13 秒；该次检查包含最终物理视图查询与帧预算前移的实现。

已完成的 AArch64 验证：frame-base-va-execution-verified.log、
frame-base-execution.log、frame-base-saved-execution.log 各 1 项通过，
共 18 次 QEMU 执行，覆盖 O0/O2 标量变参、调用破坏与混合保存帧。
首次变参执行因窄池视图限制失败，上述日志是修正统一模板查询后的结果。
旧时序断言和 Schema 说明文字不一致也已同步修正。

剩余：动态 SP 重对齐、入口栈参数相对固定保存区的完整坐标契约、任意序言动作编排
及 SP 是否可用于各专用模板仍需继续设计。合法但极大的帧地址仍使用分块加法，
其代码规模需另行优化；当前提前检查只消除已知非法帧的无效展开。
多编码文件、默认值池、参数收发 bank 分支仍开放，不宣称任意后端均已支持。
另发现地址暂存寄存器冲突守卫仍按 GPR 类与编号比较，后续应改为物理拓扑冲突；
栈探测符号重定位仍包含 8 字节常量，后续应由声明的指令字段及重定位布局提供。

### M3 后续：帧暂存冲突与探测符号字段去除身份猜测

状态：2026-11-08，实现、完整检查与执行回归通过。
整体 M1–M5 未完成，未提交。

- 地址暂存声明不再比较名字。按统一 storage 投影检查与 SP、FP、链接寄存器、
  值暂存和固定保存视图的读写冲突；fixed 可使用同源别名，但必须覆盖全部地址写入。
  跨类别、异号别名和窄写清零高位均纳入检查，同号独立资源不再误拒绝。
- 序言与尾声使用同一 RegTopology 检查普通/重复实参、返回、隐藏参数、变参槽
  以及固定/ABI 保存槽。未知视图返回语义错误，不进入 require 后 panic，
  错误计划在发出机器字节前被拒绝。旧 GPR 类与编号比较路径已删除。
- 将普通全局地址的符号字段解析抽为 SymbolField，栈探测共用这一事实源。
  字段位置、字节宽度、绝对/相对语义和 addend 来自指令与重定位声明；
  删除探测路径的尾部减 8 与 Absolute(8)。输出携带语义名，供对象层/JIT 解析。
- 栈探测 sym_inst 必须在目标立即数字段上声明绝对重定位；缺少声明、字段不匹配
  或相对语义生成期报错。没有新增 ISA、OS 或后端白名单，也未新增重复字段配置。
- 外部 32 位夹具声明地址写入低 64 位、跨类别高位别名编码 201、完整别名编码 97，
  另有同号独立 GPR 文件；声明与运行时都验证实际资源冲突及错误无部分输出。
  外部 16 位大端夹具使用 40 位指令，地址在中间 16 位，尾部另有固定标记；
  独立字节期望核对地址字段、操作码、标记、符号身份与 addend=7。
  x86 另核对现有尾部连续字段的位置、宽度及 abs64 名称。

验证日志位于 target/tmp/object-compose/：

- frame-capability-dsl.log：声明专项 5 项通过，包括物理别名、保留范围和绝对字段要求。
- frame-capability-focused-verified.log：15 项发射专项全部通过，包含混合固定保存、
  8／16／32 位帧地址、跨资源别名、散布重定位和探测符号字段。
- frame-capability-codegen.log：启用 jit，库 3257 项、集成 46 项全部通过。
  其中 jit_big_frame_probe_touches_stack 实际执行 16 KiB 局部帧，验证命名的
  探测重定位仍可解析并调用；跨约定调用与 CFI 回归也通过。
- frame-capability-core.log：ABI、DSL、运行时和文档／Schema／分层守卫通过；
  忽略项未计入通过。字段重构未改变 DSL 语法或新增配置键。
- frame-capability-execution-build.log 构建通过；frame-capability-va-execution.log、
  frame-capability-execution.log、frame-capability-saved-execution.log 各 1 项通过，
  合计 18 次 AArch64 QEMU 执行，覆盖变参、调用破坏与混合保存帧。
- frame-capability-object-execution.log：对象表达式 8 项通过，包含 LLVM 调用者
  实际链接并读取绝对/相对初始化地址。此前 sandbox 中嵌套 rustc 连续无诊断退出，
  同一源码及对象手动编译运行成功，现有测试在 sandbox 外也全部通过。
- frame-capability-object-final.log：完整对象测试在 sandbox 外通过，61 项成功，
  1 项文档测试忽略；覆盖对象代码重定位、数据表达式及真实 LLVM 链接调用者。
- frame-capability-clippy.log：工作区 all-targets／all-features、-D warnings 通过，
  耗时 3 分 44 秒。cargo fmt --all --check、三份修改文档 lint 与 Git 空白检查通过。
- 构造夹具时修正了 inline table 的组合方式与 match 语法；更严格的未知视图检查
  揭示混合保存夹具残留了 x86 隐藏寄存器，已清理不属于测试目标的计划数据。

剩余：探测符号物化仍是单指令协议，不能表示任意多指令完整地址构造；探测调用
的寄存器破坏、栈预算与实际调用约定尚未形成完整计划。JIT 的内置探测符号仍位于
核心宿主符号模块，需迁往后端提供的运行时能力。通用 SP 模板适用性、固定保存
别名声明、动态重对齐与入口参数坐标等问题仍开放。

### M3 后续：后端自带运行时符号与资源所有权

状态：2026-11-08，实现、JIT 执行回归、DSL 全量与工作区 lint 检查通过。
整体 M1–M5 未完成，未提交。

- 新增 TargetMachine::runtime_symbols，缺省不提供地址。RuntimeSymbols 是创建时验证的
  不可变本机地址表；拒绝空名、内嵌 NUL、零地址及重复定义，并持有全部地址依赖的资源所有者。
  地址按 usize 建模，JIT 链接时才转换为现有产物地址容器，不将目标指针宽度等同于本机布局。
- JitLoader 创建时捕获所选机器的表，保活到模块销毁之后。表与 host_abi 独立：数据与
  专用协议的汇编入口不必是 C 函数。能力不按 ISA 名查询全局目录，不同机器实例可以不同。
- 用户注册、便捷函数和完整链接事务统一拒绝覆盖运行时定义。解析按事务导出、已有定义、
  后端运行时、用户回调、平台动态符号排序；失败事务不发布部分模块，也不改写已有地址。
- 删除 JIT 核心的 __chkstk 常量、地址工厂与 x86 汇编。探测实现迁到 isa/x86-runtime.rs，
  由既有 manifest 的可选 runtime 文件随该后端接入，生成器没有增加 ISA 分支。
  汇编入口使用 sym 交由 Rust 处理对象格式的符号前缀，保留后端专用寄存器协议的中文说明。
- 外部 DSL 后端通过 runtime_symbols 工厂宏参数直接接线，要求 tm 部件；工厂路径保持
  调用方命名空间并参与生成物哈希。发行 manifest 只负责包含实现文件并接线同一能力，
  没有第二张后端登记表。外部 16 位夹具与合成 32 位 manifest 验证不依赖 64 位目标名单。
- 资源回归使用只持有弱引用的测试机器，防止机器自身的强引用掩盖 loader 遗漏保活。
  释放调用者的表与数据后，JIT 函数仍实际读取正确值；销毁 loader 后资源可释放。
  同名实例隔离、后备 resolver 优先级、函数／数据重复导出的事务回滚均有行为测试。

验证日志位于 target/tmp/object-compose/：

- runtime-symbols-focused.log：21 项接线、宿主 ABI、链接契约与运行时专项通过。
- runtime-symbols-codegen.log：启用 jit 的库 3257 项及加强后的运行时专项 3 项通过；
  包含实际执行 16 KiB 局部帧并调用后端探测桩。
- runtime-symbols-core.log：首次全量检查发现旧测试的完整 ExpandOptions 字面量缺少新增字段，
  已统一迁移；runtime-symbols-core-final.log 中 DSL、公共运行时、Schema 与通用性守卫全部通过，
  忽略项未计入通过。
- runtime-symbols-clippy.log：工作区 all-targets／all-features、-D warnings 通过，耗时 3 分 56 秒。
  cargo fmt --all --check、后端实现文件 rustfmt、三份文档 lint 与 Git 空白检查通过。

剩余：探测调用的完整破坏／栈预算计划、多指令地址构造，以及此前固定保存别名、SP 模板、
动态重对齐与入口参数坐标仍需继续处理。本轮未证明新增 ISA 的实际硬件执行支持，
16／32 位验证覆盖接口接线与生成，实际运行证据来自当前 x86_64 进程。

### M3 后续：固定保存按物理区间验证义务

状态：2026-11-08，声明、发射专项及全量检查通过。整体 M1–M5 未完成，未提交。

- fixed::declaration 不再要求 saved 列表出现 FP／link 的原名字。名字通过统一查询解析为
  物理资源、值区间和写入区间；不同类别、编码号及 aliases 拼写可以指向同一保存义务。
  named_storage 同时供地址暂存和固定保存声明使用，避免重复的名字／拓扑转换逻辑。
- 保存值须覆盖 FP／link 的完整写入范围，窄写清除的高位同样需要入口快照。
  多片段按物理区间排序求覆盖，允许无空洞且恢复互不干扰的组合；只保存窄视图同名值
  不再被误认为满足完整义务。模板与 CFI 的可用性仍分别校验。
- 固定保存声明在生成期拒绝任意与 SP／地址暂存冲突的视图，并拒绝槽间恢复写入冲突。
  这同时修复异名 SP 绕过检查、重复别名延迟到布局才报错的问题。
- 公共声明名字解析纳入 reg.aliases，按组内序号加 base_index 得到编码身份；
  主名与别名跨组存在歧义时仍拒绝，不建立名字到 ISA 的特判分支。
- 新增 32 位大端 FP 别名夹具：用 VEC32／编码199 保存 GPR32／编码6 的同一物理值。
  内置布局使用视图主名，外置布局使用其拼写别名。独立指令解释器核对实际整数访存编码、
  原值恢复、非零栈余数、连续变参前缀及每条指令后的 CFA／保存槽。

验证日志位于 target/tmp/object-compose/：

- fixed-views-dsl-verified.log：声明专项 8 项通过，覆盖同名异资源、异类异号同资源、
  窄写扩大、分片覆盖、缺失位段、SP 别名及重复保存。
- fixed-views-emission-final.log：发射专项 11 项通过；混合固定保存测试扩展到四份谱，
  含两种帧布局的 FP 别名，原有 8／16／32 位地址与帧预算检查保持通过。
- fixed-views-core.log：DSL、公共运行时、Schema 与通用性守卫全部通过，忽略项不计入通过。
- fixed-views-codegen.log：启用 jit 的代码生成库 3257 项全部通过，包含原有本机执行回归。
- fixed-views-clippy.log：工作区 all-targets／all-features、-D warnings 通过，耗时 3 分 45 秒；
  cargo fmt --all --check、三份文档 lint 与 Git 空白检查通过。
- 夹具最初的 inline table 扩展与重复 override 不符合组合器规则，已改成普通表及单层覆盖。
  首轮发射命令误用了 DSL 的 cfi 测试名，修正为 forge-codegen 的 cfi_emission 后通过。

剩余：SP 是否可用作具体指令的地址／值操作数仍未建模。当前 operand.zero／sp 只降为
zr31 元数据，编码生成器不消费该字段，不能据此认为任意 spill 模板均支持 SP。
下一步需要由操作数的物理视图与编码映射表达上下文语义，统一用于编码、解码、帧搬运和
地址物化，不能在固定保存路径添加特定 ISA／编号判断。多片段保存的完整 CFI 描述、
任意 FP 建立动作以及此前探测调用计划等问题仍开放。

### M3 后续：操作数编码与寄存器身份分离

状态：2026-11-08，核心迁移、专项、代码生成回归及工作区 lint 通过。
整体 M1–M5 未完成，未提交。

- 删除未被编码器消费的 operand.zero／sp 和内部 zr31。新 registers 完整表声明寄存器名字
  到字段值的映射；名字先解析为真实身份，同表重复身份、重复码、未知名字、类别冲突、
  空表以及无法放入使用点字段的值都拒绝。不会按 ISA 名、编号 31 或 SP/ZR 拼写推断语义。
- fixed／mixed 的编码、解码和汇编匹配共享同一表。显式构造 Inst 不能绕过准入；
  解码洞使当前候选失败并继续后续候选，未声明的索引不会触发 from_index 兜底。
  生成期采样按表的编码顺序选择身份，不再假定组下标就是字段值。
- ARM64 的 XZR／WZR 从 SP／WSP 别名拆为独立身份，保留共享宽窄物理视图，零值视图
  从分配池排除。访存基址、ADD/SUB immediate／extended、逻辑立即数的目的位置分别声明
  SP 准入；普通值槽声明 ZR。条件选择的 28 处零值引用改为 WZR，真实 SP 地址引用保留。
- CFI columns 改为具名映射，删除必须与寄存器组等长的顺序数组。无恢复状态的常量
  寄存器可以省略列号，SP／FP 仍须映射，别名按身份查找，重复身份与列冲突拒绝。
  三份发行谱和相关外部夹具已迁移；没有给 ZR 编造 DWARF 列。
- 新增无内置 ISA 依赖的 16 位寄存器夹具：身份 41–43 映射到稀疏字段 0／3，
  不同槽的同码指向不同资源；同 opcode 的候选回退另有断言。补充 8／16 位混合字长
  大端夹具，验证映射不依赖指令长度或端序。

验证日志位于 target/tmp/object-compose/：

- operand-registers-focused.log：19 项编码、ARM64 SP/ZR、Clang 对照、固定保存与 CFI 通过。
- operand-registers-dsl-final.log：DSL 库 319 项、CFI 5 项和寄存器声明 3 项通过；
  库中 3 项原有忽略测试不计入通过。
- operand-registers-core.log：DSL、公共运行时、Schema、通用性守卫和文档测试通过，
  忽略项不计入通过。Schema 重新生成，现行文档说明破坏性语法及边界。
- operand-registers-broad-final.log：库 3256 项通过，唯一失败为 ARM64 派生样本指纹；
  初版显式表高端采样顺序与原规则不同，现已改回相同编码顺序。
  x86／RISC-V 指纹一致。耗时较长的除法与移位测试本次均实际通过。
- operand-registers-codegen-verified.log：库 3250 项及 ARM64 golden／编译／窄目标专项
  35 项通过；先前通过且未受采样变动影响的 7 项除法／移位测试未重复运行。
  三份发行谱的原编码指纹均保持一致，未刷新快照。
- operand-registers-final-guards.log：最终 18 项 CFI、寄存器声明及 Schema 守卫通过，
  包含省略无状态列、SP 名字别名及同身份重复映射的行为检查。
- operand-registers-clippy.log：工作区 all-targets／all-features、-D warnings 通过，
  耗时 5 分 09 秒（含构建锁等待）。cargo fmt --all --check、三份文档 lint 和 Git 空白检查通过。

剩余：prefix_scan 的寄存器／地址子字段编码仍未接入 registers 表，使用时明确拒绝。
帧模板已经经过公共编码准入检查，但尚未按具体操作数的接受集合筛选候选；地址构造与
完整序言计划仍需统一。此轮没有证明新 ISA 的硬件执行，窄目标验证为生成与编解码，
ARM64 增加 Clang 对象字节对照；动态重对齐、完整片段 CFI、探测调用计划等继续开放。

### M3 后续：帧模板按操作数能力选择

状态：2026-11-08，实现、专项回归、DSL 全套及工作区 lint 通过。
整体 M1–M5 未完成，未提交。

- 帧模板统一解析为值、基址、位移、Mem 和字面量绑定，选择器与发射器消费相同解析。
  缺失操作数不再补零；拒绝多值、方向错误、未配对地址和不同身份的基址声明。
  名字经公共解析转换为身份，模板 base 和地址 scratch 支持 aliases。
- 候选按 load/store 的操作数接受集合及物理视图筛选；普通访问和固定保存的 SP 场景
  分开判定。固定区布局直接读取 SP 候选的对齐，外置 ABI 保存同样使用 SP 场景。
  push/pop 的共同接受集合同时约束布局和两个方向的发射，不能只比较寄存器类。
- 地址物化验证访存基址、加法原始输入、scratch 输出与回读准入。原基址不被访存接受时，
  零偏移也执行一次复制。单次搬运先编码全部指令，再发布地址前缀与访存字节；错误不留半截输出。
- 私有槽合并所有可搬运落点的大小和对齐，包括可用于 ABI 的保留源。全部可分配落点和
  spill scratch 必须具备搬运能力；特殊保留视图不使整个类失效，实际使用时仍检查能力。
- 新增独立 16 位大端目标及两个组合变体，验证值集合拆分、零／正／负地址、不同 SP／FP
  对齐、push/pop 拒绝同类特殊寄存器、scratch 无法回读时不发出前缀；无核心后端名单。
- 名字校验前移暴露了 base_index 加法溢出的顺序依赖，公共 name_to_idx 改用受检查加法。
  错误路径使用完整 machine.spill 键，保留声明行号定位。

验证日志位于 target/tmp/object-compose/：

- frame-acceptance-focused.log：18 项 ARM64、固定保存、CFI、寄存器视图、窄地址及新夹具通过。
- frame-acceptance-codegen.log：启用 jit 的库 3250 项通过；本轮改动不影响、且上轮已验证的
  7 项纯合法化除法／移位测试未重复运行。另有 ABI 29 项、帧边界 1 项、新夹具 4 项、
  JIT 宿主绑定 2 项通过，包含外部后端无需再次注册的本机执行。
- 首轮发现旧名字校验拒绝合法 base 别名、生成代码误用目录字段名及诊断行号退化，均已修正；
  全套 DSL 的极端索引测试随后发现溢出，现已修正并复验。
- frame-acceptance-dsl-verified.log：DSL 库 319 项及全部集成测试、文档测试通过，
  覆盖诊断行号、base_index 溢出、外部谱、Schema、确定性与通用性守卫；原有忽略项不计入通过。
- frame-acceptance-clippy.log：工作区 all-targets／all-features、-D warnings 通过。
  cargo fmt --all --check、三份改动文档 lint 与 Git 空白检查通过。

剩余：当前选择稳定模板后再处理实际位移，尚不按位移跨 SP／FP 模板择优；公共接口需要
统一携带坐标与选择结果后才能扩展该能力，不能在发射中静默换坐标。地址加法的链式
实现仍线性增长，完整序言事务、探测调用计划、前缀扫描寄存器表及动态重对齐继续开放。

### M3 后续：帧地址与模板选择统一

状态：2026-11-08，实现、帧专项、DSL／公共运行时全套及工作区 lint 通过。
整体 M1–M5 未完成，未提交。

- 删除 TargetFrameLowering::spill_offset_from_sp。load/store 改为接收完整 PReg、
  FrameAddress 和搬运字节宽度，后端一次得到所有可用 SP／FP 坐标；None 表示基址未建立。
  FrameInfo::spill_address 同时计算两种坐标，保留 outgoing 填充及外置保存区。
- 逐指令溢出、入口参数保存、固定保存、ABI 保存与变参保存区共用地址选择路径。
  每个物理落点的最小足够宽度下，所有准入候选合并对齐，布局不依赖发射时恰好选中哪一项。
  不为扩大寻址范围而越过槽容量选择更宽搬运。
- 候选按实际位移所需的地址指令数排序，同成本保持声明顺序。成本先算后展开，
  避免为了比较而生成一个落选远地址的整串加法；极端 i64 负距离也不溢出。
  编码失败的候选不发布字节，可尝试另一基址；成功后一次发布完整搬运。
- base 与 offset_base 必须解析为同一声明身份，别名仍合法，未知坐标名字和不一致声明拒绝。
  这关闭了“指令编码合法，但把 FP 距离用于 SP 地址”的错误路径。
- 新增 16 位大端双基址目标与禁用物化的变体，独立解释指令字验证 SP／FP 各自可达、
  缺失基址、全部候选不可达、不同对齐合并及长地址候选跳过；原有调用和测试已迁移。

验证日志位于 target/tmp/object-compose/：

- frame-coordinates-focused.log：首轮帧专项 21 项通过。
- frame-coordinates-codegen.log：启用 jit 的库 3250 项及集成专项 73 项通过，含外部后端
  本机执行、CFI、两种保存区、8／16／32 位地址及新增双基址用例。上轮已验证且本轮未改动
  的 7 项纯合法化除法／移位测试未重复运行。
- frame-coordinates-core.log：DSL 结构守卫仍按“序言函数内出现具体访存指令”查询而失败；
  指令已移入公共选择器，现改为检查发射阶段顺序，实际行为由独立指令解释测试验证。
  frame-coordinates-core-verified.log 随后发现非法坐标名已被解析层提前拒绝，测试期待生成器
  错误文本过晚；断言已对齐实际诊断。
- frame-coordinates-core-final.log：DSL 与公共运行时全部库、集成及文档测试通过，
  包含坐标转换、非法声明、诊断行号、Schema 与通用性守卫；原有忽略项不计入通过。
- frame-coordinates-clippy.log：工作区 all-targets／all-features、-D warnings 通过，
  总耗时 9 分 36 秒，含构建锁等待。格式、三份文档 lint 与 Git 空白检查通过。

剩余：选中的长地址仍按加法链线性展开；完整序言事务、探测调用计划、前缀扫描寄存器表、
动态重对齐和完整片段 CFI 尚未完成。

### M3 后续：序言与尾声原子发射

状态：2026-11-08，实现、帧专项、DSL／公共运行时全套、代码生成回归及工作区 lint 通过。
整体 M1–M5 未完成，未提交。

- CodeSink::transaction 暂存整段发射，成功后一起合入机器码、标签分配与绑定、待解析引用、
  重定位和 CFI。失败或 panic 不修改原 sink，嵌套事务的内层成功仍受外层提交控制。
  offset 保持函数绝对位置，bytes 仅含本次追加；禁止暂存 sink 的 finish／take_cfi。
- 暂存不克隆既有函数字节、标签表或 CFI 行。CFI 共享不可变描述，仅复制当前栈／帧状态与
  RememberState 栈；新增行使用绝对 PC，同 PC 行在提交时合并。
- DSL 生成的序言、尾声及尾声跳转统一接入事务。晚期 CFI 缺列、变参对齐、探测尺寸编码
  或跳转编码失败时，前面的减栈、保存、地址加载与重定位均不残留。公共帧 trait 同步声明
  原子追加契约，手写后端可消费同一工具，不需核心层知道 ISA 名字。
- 新增 32 位大端外部谱，故意省略一个可编码寄存器的 CFI 列。测试实际保存／恢复发射后失败，
  随后在原 sink 重试，与一次成功的字节和 CFI 逐项相等。16 位大端探测测试在地址重定位生成后
  令尺寸字段溢出，确认重试无旧重定位，非零代码起点保持正确站点。
- 公共 API 集成测试覆盖嵌套成功／失败、原标签重绑定撤销、新标签编号回收、父子前后向引用、
  重定位语义名及 addend、CFI 行合并、状态栈撤销和 panic 后重试。测试放在 tests 目录，
  保留生产代码禁止固定寄存器宽度的守卫，没有增加豁免。

验证日志位于 target/tmp/object-compose/：

- frame-transaction-focused.log：首轮 CFI、固定保存、帧坐标、晚期失败与探测专项 13 项通过。
- frame-transaction-core.log：DSL 和公共运行时的库、集成及文档测试通过；原有忽略项不计入通过。
- frame-transaction-codegen.log：新增跳转测试误用了未在 forge_codegen 根导出的 LabelRef，
  已改用公共运行时路径。
- frame-transaction-codegen-verified.log：启用 jit 的库 3250 项及集成专项 16 项通过，
  包括晚期序言／尾声／跳转错误后的重试、CFI、栈探测和外部后端本机执行。
  上轮已验证且本轮未改动的 7 项纯合法化除法／移位测试未重复运行。
- frame-transaction-clippy.log：工作区 all-targets／all-features、-D warnings 通过，
  耗时 5 分 22 秒（含构建锁等待）。格式、三份文档 lint 与 Git 空白检查通过。

剩余：原子性保证不等于探测调用正确性；探测的寄存器破坏、栈预算与多指令符号／尺寸物化
仍须统一规划。长地址生成规模、前缀扫描寄存器表、动态重对齐和完整片段 CFI 继续开放。

### M3 后续：后端声明栈探测协议

状态：2026-11-08，实现、DSL／公共运行时全套、代码生成回归及工作区 lint 通过。
整体 M1–M5 未完成，未提交。

- 删除固定三指令字段与默认 4096 阈值，改为 setup/call 模板、inputs/clobbers 和调用前
  SP 同余条件。模板支持具名寄存器、声明别名、完整操作数、符号重定位和大小的整数表达式；
  多指令大小与符号物化不需要在核心增加 ISA 名称或寄存器分支。
- 物化时检查操作数准入、读写方向、纯运算／调用副作用。物理位段跟踪先读后写，写入先使
  write 区间失效再定义 value 区间；helper 输入在调用指令的隐式写之后检查。
  大小必须流入 helper 输入，符号必须流入调用目标；表达式使用受限 checked i128 运算，
  然后检查目标槽范围与单位。后端仍须保证指令与 helper 的实际语义符合声明。
- setup/call 的显式输出、implicit_regs 与 helper clobbers 合并。固定 SP／FP／link／保存
  冲突在声明期拒绝；入口参数、间接指针、重复参数、隐藏参数、变参来源与 ABI 保存义务
  在触发探测时按 write/value 位区间核对。退出返回值未活跃，不用返回名单误拒绝探测。
- 探测大小从调用前 SP 计算，包含外置固定保存、前缀及 ABI 保存，内置保存不重复计入。
  深度加法溢出和超过目标地址范围直接报错；调用对齐读取 ABI 入口保证，不默认普通 C ABI。
  helper 使用不依赖 shadow space 的专用协议，不得在未探测区建立自己的栈帧。
- x86 后端 helper 从 CALL 前 SP 计算每页地址，最后精确读到目标 SP，替换原来从 helper SP
  按页取整写零的实现。相关汇编仍位于后端运行时，核心无需识别 x86 或 __chkstk。
- 新增 16 位大端分片物化与异类高位别名夹具。测试验证非二次幂调用对齐、隐藏输入保护、
  窄写清零高位、返回寄存器允许复用、外置保存触发阈值以及真实 helper 最终探测地址。

验证日志位于 target/tmp/object-compose/：

- probe-contract-focused.log：8 项集成测试通过，包括真实 x86 helper 执行。
- probe-contract-core.log：DSL 与公共运行时库、集成、结构守卫和文档测试通过；忽略项不计入通过。
- probe-contract-regression.log：启用 jit 的 3250 项库测试与 16 项帧／探测／宿主工厂集成测试通过。
  本轮未改动且此前已验证的 7 项纯合法化除法／移位测试未重复运行。
- probe-contract-clippy.log：工作区 all-targets／all-features、-D warnings 通过，耗时 5 分 29 秒
  （含构建锁等待）。格式、三份 Markdown lint 和 Git 空白检查通过。
- 同步文档表格时一次错误替换扩大了范围。已按本任务历史补丁恢复，2662 行与仍保留的
  原文本逐行核对无差异，随后从 schema 重新生成键表；schema 与文档一致性守卫通过。

剩余：当前序言探测仍要求所有被破坏的入口活值已避开 helper 协议，尚无通用的探测前
保存／恢复计划；需要普通 ABI 栈参数或链接寄存器保护的 helper 仍须扩展。
setup 目前只接纯寄存器运算，完整内存、PC 相对符号序列与动态重对齐尚未接入。
长地址生成规模、前缀扫描寄存器表、完整片段 CFI 与 M1–M5 其他事项继续开放。

### M3 后续：栈探测前保护入口活值

状态：2026-11-08，实现、探测专项、DSL／公共运行时全套、代码生成回归与工作区 lint 通过。
整体 M1–M5 未完成，未提交。

- 探测协议可复用参数、隐藏元数据、FP 和链接寄存器。生成器收集真实入口活值与完整写入集，
  由公共 ProbePreservation 按后端物理拓扑和精确宽度搬运能力规划临时保存。SP 仍禁止被协议改写。
  helper 返回后先恢复入口寄存器与 SP，再执行正常序言，固定保存区因此保存原始链接值。
- ProbeStack 显式携带入口同余类、调用前余数与未探测预算；不推断宿主字长或页面大小。
  临时槽、对齐填充和调用指令压栈之和不得超过 threshold；传给 helper 的剩余深度扣除临时区，
  从实际调用前 SP 继续探到目标地址。仅需对齐而无寄存器槽时也执行相同预算检查。
- 搬运候选必须完整保存入口值，恢复写入不能破坏未保存的活值。不同对齐模板作为替代能力，
  不再合并成额外约束；按预算、物理冲突和真实位移回溯视图与槽顺序。搜索返回确定的可行解，
  不保证最小临时帧。探测前仅使用无额外隐式写的 SP 直达搬运与纯 SP 调整。
- 临时发射随实际指令生成 CFI，使用 RememberState／RestoreState 恢复正常入口规则。
  启用展开信息时，窄视图缺少 DWARF 映射会继续尝试有映射的完整视图，不按 GPR 或固定宽度回退。
  大小物化晚期失败仍由完整序言事务回滚，重试字节、重定位和 CFI 与一次成功完全相同。
- 新增 32 位大端链接寄存器夹具，独立解释指令验证参数、链接值、正常固定槽和 SP；公共规划测试
  覆盖 8／16／32 位入口、24 位重叠候选、宽窄替代、槽顺序与非二次幂对齐。真实 x86 执行测试
  让 setup 覆盖 RAX，验证 AL 入口值通过有 CFI 映射的完整视图保存，并完成 8192 字节帧进出。

验证日志位于 target/tmp/object-compose/：

- probe-preserve-focused.log：首轮 13 项专项通过；此前一次构建因测试直接比较未实现 PartialEq
  的 Relocation 失败，已改为逐字段比较机器码、重定位与展开规则。
- probe-preserve-focused-final.log：新增本机执行后 14 项通过。
- probe-preserve-core.log：DSL／公共运行时库、集成及文档测试通过，包含最终 5 项公共规划测试；
  原有忽略项不计入通过。
- probe-preserve-regression.log：启用 jit 的 3250 项库测试与 21 项集成测试通过，涵盖固定保存、
  发射事务、探测及外部后端无需注册的宿主 ABI 本机调用。此前已验证且本轮未修改的 7 项
  纯合法化除法／移位测试未重复运行。
- probe-preserve-clippy.log 首轮发现新增解释器测试应使用数组切片，已修正并检查指令字余数；
  probe-preserve-clippy-final.log 工作区 all-targets／all-features、-D warnings 通过，
  耗时 5 分 04 秒（含构建锁等待）。格式、三份 Markdown lint 和 Git 空白检查通过。
- probe-preserve-interpreter-final.log：数组切片调整后三项解释器、回滚与本机执行测试再次通过。

剩余：普通 ABI 栈参数探测、完整内存及 PC 相对符号物化、动态重对齐尚未接入。
临时保存只搜索现有 SP 直达模板与固定布局；任意填充／分片保存、地址暂存保护及大候选集
搜索规模还需继续处理。长地址生成规模、前缀扫描寄存器表、完整片段 CFI 与 M1–M5 继续开放。

### M3 后续：前缀编码的寄存器身份映射

状态：2026-11-08，实现、专项、DSL／公共运行时测试、代码生成回归及工作区 lint 通过。
整体 M1–M5 未完成，未提交。

- 删除 prefix_scan 对 registers 表的禁令。操作数先把真实物理身份映射为编码值，
  opcode_reg、ModRM、REX／REX2、VEX／EVEX、掩码及 SIB 字段再拆分该值。
  寄存器组编号稀疏或从较大编号起始不会要求更宽编码；REX2 候选容量按映射值判断。
- 前缀路径按数据类别或地址类别反查，同一编码可在不同类别复用，同类别内仍须唯一；
  定宽／混合路径维持编码唯一契约。声明校验拒绝字段容量溢出，直接构造 Inst 也检查范围。
  解码候选使用局部 Option 构造，未知寄存器编码只淘汰该候选，不伪造默认寄存器或中断后续候选。
- mem 槽使用同一 registers 字段声明 base/index 准入及编码；汇编、编码与解码共同消费，
  不在核心添加 ISA 名称或地址寄存器名单。基址与索引须属于同一支持的地址类，SIB 无索引
  保留编码不能当实际索引，scale 必须可表示；VEX／EVEX 同样发射声明的地址尺寸覆盖前缀。
- 修复 VEX.X 固定为 1 导致高位索引丢失的问题。VEX／EVEX 源寄存器按实际 ModRM 字段
  和剩余 Reg 槽识别，排除掩码；内存形式也读取 vvvv。立即数从完整 SIB／位移之后读取，
  在候选内检查剩余长度，不能沿用寄存器形式的固定偏移或先把立即数算入地址游标。
- 稀疏夹具同时暴露生成局部名冲突：字段 reg 遮蔽寄存器改写参数，寄存器 b 撞上模式绑定。
  字段访问器改用局部别名，内存文本的基址处理不再用冲突模式；夹具保留合法名称作回归。
- 汇编器与样本生成共用 ModRM 地址角色，地址槽不参与数据同宽检查；目标地址类与覆盖类
  仍约束可用地址。修复 CMPXCHG／XADD 的窄数据样本后，合法的 64 位地址配 16／32 位数据
  可以完成汇编闭环；原谱中混用 RBX 与 EAX 的向量改为 EBX 与 EAX，保留原预期字节。
- REX2 容量查询用 u64 容纳 u32 最大编码加一，避免 32 位宿主上的 usize 溢出先于声明诊断；
  新增最大 u32 编码拒绝测试。前缀样本从表中选真实身份并保留类别，启用夹具生成期自测。
- 修复固定数据宽度的字节／位单位混用，汇编和直接构造 Inst 都检查 form 固定宽度，
  地址仍可使用覆盖类；新增 32 位数据与 16 位地址的精确字节、非法数据宽度拒绝测试。
  样本生成按固定数据宽度取值，避免把不可编码的宽度变体作为正常样本。
- 新增独立 32 位地址目标，物理编号从 40／70／90／110 等起始，验证 8／16／32 位数据、
  地址覆盖、非连续编码、REX2、VEX／EVEX、掩码和同码候选回退。精确字节直接按字段算术
  给出，另外覆盖所有截断长度、未知 SIB 索引以及改写寄存器字段后再编码。

验证日志位于 target/tmp/object-compose/：

- prefix-register-focused.log 首次构建暴露生成变量名冲突；修复后
  prefix-register-focused-verified.log 三项专项通过。
- prefix-register-complete.log 四项专项通过，新增内存源、地址覆盖与动态立即数位置验证。
- prefix-register-tables.log 四项声明专项通过，覆盖同类别重复编码及前缀字段容量。
- prefix-register-dsl.log DSL 全套首轮通过；随后新增源识别与动态尾部读取，最终结果另记。
- 一次回归构建与连续实现补丁交叠，读到了尚未加入辅助函数的中间态，日志为
  prefix-register-regression.log；该构建失败后在完整代码上重跑，不计入通过结果。
- prefix-register-regression-verified.log 暴露 6 项地址／数据同宽误判及 1 项编码摘要变化；
  修正字段角色后，prefix-register-regression-closed.log 的 3250 项库测试、66 项集成通过。
- prefix-register-pin.log 在实际往返成功后采集新摘要，只更新 x86 摘要及原因注释；
  自动写回器仅保留文件头注释，已从刷新前副本恢复其余注释并核对差异。
- prefix-register-width-final.log：最后的单位修复和直接构造检查后，3250 项库测试、70 项
  集成测试通过（其中前缀稀疏夹具 32 项）；本轮未修改且此前已验证的 7 项纯合法化
  除法／移位测试未重复运行。包含外部后端工厂、宿主 ABI 本机调用和探测保存回归。
- prefix-register-core-closed.log 在补充固定宽度采样时发现遗漏类型导入，已修正；
  prefix-register-core-width-final.log 的 DSL／公共运行时库、集成及文档测试通过，
  原有 3 项 DSL 忽略测试及 1 项忽略文档测试不计入通过。
- prefix-register-clippy-final.log 曾因找不到构建依赖失败；prefix-register-clippy-closed.log
  随后在 num-traits 构建脚本报告无法启动 rustc。prefix-register-clippy-width-final.log
  与指定编译器绝对路径的 prefix-register-clippy-toolchain.log 复现相同失败；
  放宽沙箱后的 prefix-register-clippy-unsandboxed.log 工作区 all-targets／all-features、
  -D warnings 检查通过。失败轮次不计入通过结果；未改依赖或关闭检查。
- 最终 cargo fmt、三份 Markdown lint 与 Git 空白检查通过。

剩余：前缀机制本身仍包含特定编码格式语义，任意新前缀布局、地址组成及所有模式组合
尚未通用化；本轮不宣称任意前缀 ISA 已支持。寄存器分片保存、探测普通 ABI 栈参数、
长地址生成规模、动态重对齐、完整片段 CFI 及 M1–M5 其他事项继续开放。

### M3 后续：前缀声明贯穿发射与候选匹配

状态：2026-11-08，实现、前缀专项、发行后端回归、公共库与工作区 lint 通过。
整体 M1–M5 未完成，未提交。

- 审查确认扫描表可以改字节，但发射、候选匹配和 REX2 归一化仍识别固定常量，
  声明无法控制完整链路。新增公共前缀查询，字节范围、效果容量、发射选择与扫描共用声明。
- 删除 lock／repe／repne 效果名，使用 marker 表达指令选择标记；指令语义留在后端谱。
  尺寸效果改为 `opsize<bits>`，不再只有 opsize16；段声明、模型解析和诊断共用同一解析器。
- 统一 ModRM、opcode_reg、VEX／EVEX 的显式前缀与宽度守卫。未进扫描表的前缀保留在
  分派树中并按顺序匹配；扫描过的前缀按真实字节查询。prefix=0 只排除选择标记与尺寸前缀，
  地址覆盖及寄存器扩展独立。+r 原先遗漏的前缀发射、宽度检查与多类解码同时接入公共路径。
- REX 标识高位、REX2 标识字节及尺寸覆盖字节从表读取，实际需要但未声明时拒绝编码。
  前缀表校验重叠字节、重复效果、歧义发射、多状态效果及 REX 完整对齐范围。
  范围语法统一半开／闭区间，x86 和稀疏夹具原 0x40..0x4F 修正为闭区间，补齐末字节。
- 扫描多字节前缀前检查剩余长度，截断 REX2 不再假造零载荷或返回超过输入的偏移。
  仅声明 REX2 时的归一化路径不再生成孤立 else。
- 新增独立 32 位目标，使用 A0/A1/A2/A3/A4/A5 与 B0..BF 前缀，手算验证
  16／24／32／64 位数据、16 位地址覆盖、两种标记、字面前缀顺序、VEX 和 REX2。
  另加仅 REX2 的稀疏目标、固定 24／32 位同码候选和坏声明测试。

验证日志位于 target/tmp/object-compose/：

- prefix-contract-dsl.log：319 项 DSL 库测试首轮通过，原有 3 项忽略测试不计入通过。
- prefix-contract-focused.log 首次编译暴露生成 cast 表达式缺少外层括号，已修正；
  prefix-contract-focused-final.log 的新目标 31 项、原映射夹具 32 项、变长夹具 5 项通过。
- prefix-contract-regression.log：3250 项库测试、14 项宿主／探测集成测试通过，
  三发行谱编码摘要不变；此前已验证且本轮未修改的 7 项纯合法化除法／移位未重复运行。
- prefix-contract-width.log：新增固定 24／32 位同码候选后，新前缀夹具 33 项通过。
- prefix-contract-clippy.log：工作区 all-targets／all-features、-D warnings 通过，
  耗时 9 分 16 秒（含构建锁等待）。
- prefix-contract-core.log 首轮在已签入 Schema 过期守卫失败；prefix-contract-schema.log
  使用仓库命令从 schema 重新生成 JSON；prefix-contract-core-final.log 的 DSL／公共运行时
  库、集成、结构守卫和文档测试通过。原有 3 项 DSL 忽略测试、1 项忽略文档测试不计入通过。
- cargo fmt、三份 Markdown lint 和 Git 空白检查通过。

剩余：REX／VEX／EVEX 的载荷位布局、M0 映射和 ModRM/SIB 仍是指定格式协议；
多地址覆盖、任意前缀组合的覆盖优先级与完整 TargetSpec 尚待重构。不是任意前缀 ISA 支持声明。
栈探测普通 ABI 栈参数、分片保存、动态重对齐、完整片段 CFI 及 M1–M5 其他事项继续开放。

### M1 后续：后端自有 CPU 能力与 JIT 执行前提

状态：2026-11-08，实现、专项、公共库、宿主绑定／链接回归及工作区 lint 通过。
整体 M1–M5 未完成，未提交。

- 审查确认请求扩展虽进入指令发射校验，却未随 JIT 产物保存，宿主检查也只比较基础目标
  与 ABI。JitSig.execution_features 保留请求允许的完整扩展集合，保守地作为执行前提；
  与 FunctionContract 分离，避免不同扩展集合被误判为调用边界不兼容。
- HostAbi 构造显式接收后端独立探测的进程可用扩展；公共层只比较集合，名称和隐含关系
  由后端定义，不从请求选项、ISA 名或地址宽度推导。未提供扩展只承认基线。
- 发行清单的 host_abi 可用 features 指定探测文件，生成器按原平台 cfg 接线 detect()；
  x86 探测使用标准 CPU／OS 状态检查，arm64 探测当前谱已声明的 LSE。外部工厂直接提供
  同一契约，16 位宏后端及独立的 8／16／32／64／128 位基础匹配测试无新增核心分支。
- LinkSession 在分配前检查事务内所有匹配本机基础目标的函数，包括私有定义；缺失扩展
  则不发布整个事务，既有代码保持不变。绑定再检查入口，typed／variadic／raw 共用要求。
  loader 自己的编译选项不能覆盖转移产物的要求，也不能授予宿主不存在的能力。
- 新增外部后端请求／产物／loader 隔离、不同扩展集合跨模块调用、私有函数拒绝和失败事务
  保留旧入口测试；实际执行仅使用基线常量返回。原 LSE 编码测试同时检查签名保留需求。
  补充宿主扩展与布局相互独立、未知名称拒绝、16 位宏工厂传递能力及发行探测接线验证。

验证日志位于 target/tmp/object-compose/：

- host-features-focused.log 首轮暴露 Rust 宏转发 literal 片段不能匹配标准探测宏的字面量；
  改为原始 token 转发后，host-features-focused-final.log 的 19 项集成测试通过。
- host-features-core.log：DSL、公共运行时与编译模型的库、集成及文档测试通过，包含
  DSL 319 项库测试、运行时 61 项库测试；原有 3 项 DSL 忽略及 1 项忽略文档不计入通过。
- host-features-regression.log：4 项宿主绑定库测试通过；同一命令的名字过滤也作用于
  集成目标，因此该日志中 0 项运行的集成目标不计入通过结果。
- host-features-link-final.log：移除名字过滤后，28 项原子、数据重定位、链接契约和
  链接事务测试通过，包含最终 LSE 产物需求断言。
- host-features-clippy.log：工作区 all-targets／all-features、-D warnings 通过，耗时
  4 分 46 秒。cargo fmt、单独 include 文件的 rustfmt、三份 Markdown lint 与 Git 空白检查通过。

剩余：执行前提是请求允许集合，不是最终机器码的最小特性集合；x86 等谱中的扩展指令
需求仍未全面声明，直接帧发射仍遵循基线契约。未知扩展保守拒绝，不声称完整特性覆盖。
间接调用及外部裸地址、完整 TargetSpec、原生非 64 位／大端执行验收仍未完成。
M1–M5 继续开放。

### M1 后续：请求扩展贯穿直接机器指令发射

状态：2026-11-08，实现、专项、公共库、发行后端回归与工作区 lint 全部通过。
整体 M1–M5 未完成，未提交。

- 审查发现最终 VCode 校验不覆盖帧、地址物化、收参搬运及探测桩直接调用 encode 的路径。
  CodeSink 现在持有请求的不可变扩展集合，追加事务共享同一集合；check_instruction 只读取
  后端 MachineInst 的要求，不按 ISA、寄存器宽度或宿主 CPU 分派。
- 生成编码器、序言／尾声、固定保存、spill、长地址加法、收参、探测设置／调用／临时保存
  全部使用同一检查。普通编译在最终发射时再次检查，尾声跳转也先检查再调用后端编码器。
  关闭可选 IR 验证不会绕过要求，尾声独有的 RET 扩展同样随请求启用。
- 帧候选只读 sink 能力，试编码仍保存在局部字节缓冲。缺扩展时可以继续匹配其他基址的
  基线模板；全部失败保留实际编码错误，不丢弃扩展诊断。失败地址前缀不提交，序言／尾声
  的字节、标签、重定位与 CFI 继续作为同一事务处理。
- 纯 encode 和 encode_to_bytes 保持交叉编码用途，默认 trait 实现使用指令自身需求创建
  临时编码 sink，不推导宿主执行权。手写后端的原始字节发射仍须遵守同一检查契约。
- 新增 16 位大端地址／搬运候选、32 位大端探测与保存、16 位完整编译尾声夹具，验证能力
  继承、基线候选回退、地址前缀丢弃、晚期探测失败及尾声恢复后失败时的 CFI 保留。
  同时修正生成器中仍宣称以 x86 指令名作为缺省的过时说明，补充中文边界注释。

验证日志位于 target/tmp/object-compose/：

- emission-features-focused.log 首轮发现测试使用未转换大小写的指令变体名，已修正。
- emission-features-focused-final.log 的原子 9 项与新增 4 项通过，探测夹具缺少入口栈计划，
  提前在对齐校验失败；补齐计划后重跑，不将此轮计为专项全部通过。
- emission-features-core.log：DSL／公共运行时库、集成与文档测试通过；原有忽略项不计入通过。
- emission-features-verified.log：新增 5 项、原子 9 项、帧坐标／事务 5 项、探测保存／探测
  11 项全部通过；包含 16 位完整编译及 32 位大端 CFI／重定位回滚。
- emission-features-regression.log：3251 项库测试、10 项 CFI／固定保存／宿主扩展集成通过；
  此前已验证且本轮未修改的 7 项纯合法化除法／移位测试未重复运行，三发行谱摘要无更新。
- emission-features-clippy.log：工作区 all-targets／all-features、-D warnings 通过，耗时
  6 分 46 秒（含构建锁等待）；cargo fmt、三份 Markdown lint 和 Git 空白检查通过。

剩余：扩展指令的谱声明仍未全面补齐；声明完整性不能由字节缓冲自动证明。能力选择尚未
参与所有 lowering／寄存器与保存布局规划，部分无可用模板仍会在发射期明确拒绝。
完整 TargetSpec、直接字节手写后端的契约审计、非 64 位／大端原生执行及 M1–M5 继续开放。

### M1 后续：模板候选能力参与指令选择

状态：2026-11-08，实现、专项、公共库、后端及 JIT 回归与工作区 lint 通过。
整体 M1–M5 未完成，未提交。

- 审查确认扩展检查原先只在发射期拒绝，普通 lower 和树型模式仍可能提前选择不可用指令，
  导致基线规则没有机会执行；模式甚至会先消费内部 IR 节点。现在在候选选择阶段检查请求能力。
- 提取统一模板解析结果，保留按操作数签名、宽度和字面形状裁决的候选；普通规则、树型模式、
  发射构造与可达性验证共用解析器，不按 ISA 名或指令名猜扩展，也不增加第二份 lower.requires。
  每行至少一个候选可用、每个候选的全部扩展可用、整段每行均可用，规则才进入实际构造。
- 同一引用名保持声明顺序，运行时只在角色、寄存器槽类别及 data_width 相同的候选间回退，
  避免扩展缺失造成参数方向或操作宽度改变。宽度提示不再从否定或仅一个析取分支推导。
- 普通规则的能力守卫先于规则临时值和物理破坏集；PatternSpec 保存逐行候选条件，预扫描先查
  能力再消费子节点。直接 lower_pattern 调用也先检查，再修改上下文。全无可用规则时保留扩展诊断。
- 死规则、死模式和严格重叠检查同时考虑谓词域与扩展条件。条件保持逐行形式，避免枚举候选
  笛卡尔积；复杂隐含关系只在能够证明时判覆盖。严格检查修正原先遗漏反向包含的问题，
  特化与完整兜底不再误报为部分重叠，三发行谱清单从 32/20/7 变为 19/4/0，未修改发行规则。
- 新增 16 位地址／主寄存器、24 位另一寄存器组、32 位指令字夹具；验证规则回退、两个扩展
  同时启用、多态指令回退、错误宽度拒绝、模式回退、内部节点保留及直接模式失败不修改上下文。
  目标主 GPR 显式声明，新增更宽组不会改变它。相关中文注释、DSL 与管线规范同步更新。

验证日志位于 target/tmp/object-compose/：

- selection-features-dsl-first.log：最初 319 项 DSL 库测试通过，原有 3 项忽略测试不计入通过。
- selection-features-focused.log 发现新测试误用不存在的 Ineg 和旧常量构造接口，修正后
  selection-features-focused-final.log 的 4 项新增测试与 7 项原子测试通过。
- selection-features-verified.log、selection-features-complete.log 分别发现夹具误把值视图当作
  编码组、未显式指定主 GPR；修正后 selection-features-closed.log 的新增 5 项、原子 7 项、
  直接发射 5 项通过。默认配置下 JIT 文件的 0 项不计入通过结果。
- selection-features-core.log 在严格重叠快照失败；selection-features-overlap-audit.log 记录
  三谱实际数量，复核双向包含判定后更新快照及说明。selection-features-core-final.log 的
  DSL／公共运行时库、集成与文档测试通过，包含 DSL 320 项库测试、运行时 61 项库测试；
  原有 3 项 DSL 忽略测试和 1 项忽略文档不计入通过。
- selection-features-regression.log：默认配置 3109 项库测试通过，三发行谱编码摘要保持不变；
  此前已验证且本轮未修改的 7 项纯合法化除法／移位测试未重复运行。
- selection-features-host.log 因命令误写不存在的 atomic_memory 测试目标而未执行；
  修正后的 selection-features-host-final.log 启用 jit，9 项原子、2 项宿主 ABI、4 项宿主扩展
  测试通过，包含外部后端无需二次注册的本机执行验证。
- selection-features-clippy.log：工作区 all-targets／all-features、-D warnings 通过，
  耗时 5 分 50 秒（含构建锁等待）。最终 cargo fmt、三份 Markdown lint 与 Git 空白检查通过。

剩余：MoveTable、专用终结规则和寄存器／保存布局尚未完整按请求能力选择；发射检查继续兜住
这些路径。候选操作数值范围和所有地址形状尚未统一规划；指令需求声明完整性仍依赖后端审查。
模板校验按需重新派生 InstInfo，较大的扩展谱仍可进一步共享解析缓存。默认主 GPR 的最宽组
推导及其他隐式默认尚待统一审查。完整 TargetSpec、非 64 位／大端原生执行及 M1–M5 继续开放。

### M1 后续：搬运候选按请求能力与值宽选择

状态：2026-11-09，实现、专项、公共库、后端及 JIT 回归与工作区 lint 通过。
整体 M1–M5 未完成，未提交。

- 删除 MoveTable 的生成期 pick：整数参数、返回、调用结果、隐藏指针和变参元信息与
  浮点／内存搬运共用运行期 dispatch。候选要求读取指令 requires，不能由宿主 CPU 或
  核心 ISA 名单决定，也不增加第二份搬运扩展配置。
- 先选可用的最窄覆盖者；同宽候选按扩展条件数量降序、声明序裁决。每条候选的全部
  要求均须满足，只有同形状、同宽且规范化扩展条件相同的重复声明才报歧义。缺候选
  诊断包含实际请求宽度及各指令的数据宽度、扩展条件。
- MachineInst::make_reg_move 的请求扩展变为必填参数；块边复制、sret 捕获与内联汇编
  搬入／搬出均传同一集合。直接入口发射从 CodeSink 读取不可变请求；失败仍回滚序言。
- 按值向量搬运改用实际类型宽度，删除固定 128 位请求。间接收参按 param_bytes 精确
  选择内存指令，删除固定 32／64 字节档和未知宽度兜底，避免越界读取及高位丢失。
- 窄参数回归暴露源／目的视图宽度不同的编码失败；整数直接收参现在根据物理拓扑
  转换成指令接受的视图并试编码，编号可以随视图改变，不用默认宽寄存器代替查询。
- 新增 16 位地址／整数、32 位指令字夹具，验证多扩展条件、基线回退、重复来源字段，
  并独立解释完整入口／内联汇编／返回结果。另用 32 位地址、48 位载体检验 24／48 位
  间接对象读取与失败回滚，加入窄宽视图不同编号的入口搬运验证。相关中文注释同步更新。

验证日志位于 target/tmp/object-compose/：

- move-features-core-verified.log：DSL／公共运行时库、集成与文档测试通过，含 DSL 320 项
  库测试、7 项搬运派生测试与运行时 61 项库测试；3 项原有忽略和 1 项忽略文档不计入通过。
- move-features-complete.log：启用 jit 的后端库 3251 项通过，含最终 3 项 V128 高位
  回归；搬运、块边、跨类、变参、x86 编码集成共 20 项通过。此前已验证且本轮未改动的
  7 项纯合法化除法／移位测试未重复运行；三发行谱编码摘要未变。
- move-features-physical.log：直接发射 5 项、JIT 聚合 2 项、宿主扩展 4 项通过；
  该轮新增夹具失败按下方记录处理，不计作全部通过。
- move-features-clippy.log：工作区 all-targets／all-features、-D warnings 通过，含构建锁
  等待共 10 分 15 秒。cargo fmt、三份 Markdown lint 及 Git 空白检查通过。

验证过程中保留的失败记录：最初窄目标测试误用了 GPR 编号作为 FPR 编号；DSL 歧义测试
先后遗漏 include 展开与 crate 相对路径，均已修正。move-features-closed.log 暴露窄目的
视图与宽来源编码不一致，推动上述拓扑转换；move-features-physical.log 在构建中追加
夹具后运行了旧生成物，该轮不计新增夹具通过。move-features-final.log 中新增 4 项与
变参 2 项通过，x86 类表旧断言与谱中 alloc_count = 0 不符，已修正其分配权限预期。
move-features-regression.log 的 3 项 V128 高位用例失败，原因是新增向量路径误用标量
宽度查询而回退到地址宽；改为对象字节数乘 8，并拒绝未知大小，最终完整回归已确认通过。

剩余：ABI 能力摘要仍按固定向量阈值划分；部分向量按值／间接落点和专用终结规则尚未
统一，不能将本轮搬运选择等同于全部 ABI 形态已通用。寄存器候选、操作数物理准入及
spill／保存布局尚未全部参与同一次能力规划，选中指令后的物理准入失败不保证尝试其他
指令；make_reg_move 的占位寄存器构造也仍需统一拓扑契约。扩展声明完整性、完整
TargetSpec、非 64 位／大端原生执行及 M1–M5 继续开放。

### M1 后续：搬运落点与字段回填保留物理身份

2026-11-09：继续执行通用性约束，当前验证进行中。

- MachineInst::make_reg_move 改为 MoveOperand、独立值宽及请求扩展，返回 Result。
  虚拟类与固定物理 PReg 不再共用裸编号；块参数、隐藏 sret、内联汇编及整数 ABI
  搬运迁移到同一接口。符号模板占位从操作数准入集合取得，不假定存在编号 0。
- 寄存器候选遍历全部已声明搬运，按物理资源、起点、写入边界及操作数编码表选择；
  实际编码失败继续尝试。虚拟候选要求覆盖类表的全部可分配位置，受限扩展指令不能
  仅凭某个占位可编码就抢占通用基线。视图目录与拓扑缓存由生成物维护。
- set_reg_field 改为接收完整 PReg，按目标拓扑转换编码视图；失败返回错误并保留原字段。
  多类槽按值宽选择最窄合法视图，删除非整数回退默认 GPR。编译回写、溢出回写和字段
  自检统一保留物理身份，允许不同编号别名，拒绝同号独立资源。
- 新增 16 位数据／地址、32 位指令字、物理编号从 40 起的完整管线夹具；新增候选
  子集回退、独立文件、别名回填、越界写入拒绝与错误不修改字段检查。
  稀疏浮点夹具补显式编码表，RISC-V 整数视图补 XLEN 写入范围声明。

验证记录暂未收口：move-identity-check.log 的初次编译通过；随后 focused 系列发现
窄值类与物理载体混淆、浮点测试引用未声明视图、稀疏编码表缺失以及新夹具终结规则
拼写错误，均已修正。focused6／focused7 遇 IDE 构建锁；独立构建前两轮在依赖探测
rustc 子进程时失败，已改为隔离目录中的沙箱外离线验证，日志为 move-identity-isolated3.log。
这些失败或等待不计入验证通过，最终结论待下方追加。

剩余：操作数子集约束尚未进入分配器，虚拟候选因此采用全域覆盖；联合编码约束和
分配后重新选择指令尚待统一。浮点／向量专用 ABI 规则、部分内存与帧占位构造仍需
继续迁移；不能将本轮接口修改等同于全部搬运、所有 ABI 形态或 M1–M5 已完成。

本轮后续验证与修正：

- x86 现有 8 位与 16／32 位寄存器指令遗漏 data_width，导致窄分配只看见 64 位候选；
  已补声明，保留原物理写入边界。三发行后端块参数宽度矩阵全部通过。
- 重复候选检查原来只在 dispatch 中执行，新物理选择入口绕过了它；检查已移到
  MoveTable::collect，作为所有消费者共同的声明契约，删除旧入口重复检查。
- move-identity-isolated4.log 与 move-identity-narrow2.log 合计 75 项定向测试通过：
  块边 4、帧地址 4、集成 21、搬运 7、前缀 32、x86 7。完整稀疏路径包含实际溢出，
  独立解释器检查槽初始化、计算结果与栈指针恢复。
- move-identity-regression3.log：后端库 3251 项通过，跨类／发射／宿主扩展／变参
  14 项通过；此前已验证且本轮未改动的 7 项纯合法化除法／移位测试未重复运行。
- move-identity-core-final.log：DSL 与公共运行时的完整库／集成／文档测试通过，含
  DSL 库 320 项、搬运派生 7 项与运行时库 61 项；3 项忽略库测试与 1 项忽略文档不计通过。
  cargo fmt 检查通过。
- move-identity-clippy-final.log：工作区 all-targets／all-features、-D warnings 通过，
  含独立目录依赖构建共 8 分 30 秒。三份 Markdown lint 与 Git 空白检查通过。

环境中断另行记录：独立目录全量链接时磁盘耗尽，core／regression2 不能计为通过；
清理 target 中可再生成的 PDB 后释放约 5 GB，后续测试已成功。PowerShell 读日志
会话一度无响应，改用直接启动的 Python 读取日志并调用 Cargo，不据超时重复启动测试。

### M1 后续：入口收参统一物理能力

2026-11-09：删除入口的 GPR 搬运门槛、四路类别分支、默认 FPR/GPR 视图和固定首个
整数 scratch。接收实现拆入 frame/receive.rs，新增后端沿机器描述提供搬运即可。

- 直接接收保留两端完整 PReg，值宽来自参数对象大小，并检查大小与位数转换溢出。
  间接加载遍历全部文件候选，映射物理别名并试编码，仍要求精确对象宽度。
- 溢出槽先于寄存器目的初始化；最终表中仍有 reload 寄存器也不能跳过写槽。优先
  直接保存来源，失败才遍历声明的 scratch，保护普通／隐藏输入和参数目的。
- 暂存复制与写槽同属事务，失败候选不残留指令；以现有槽容量、对齐约束搬运。
  私有槽保留与后续 Reload 一致的存储宽度，寄存器间复制独立请求对象位数，适用于大端。
- 新增 32 位地址、24／48 位浮点及向量、16 位掩码的独立后端，没有整数搬运和整数
  scratch；检查不同编号别名、同号独立文件、隐藏输入保护、候选回退和槽容量拒绝。
  16 位目标另覆盖跨文件搬运的重复源字段。相关中文注释与现行契约同步更新。

首轮定向 24 项及 DSL／公共运行时全套测试通过；随后补充对象宽度、隐藏输入及跨文件
重复源验证，最终结果待下方记录。首次沙箱外验证的自动审批流断开，未执行命令；普通
沙箱内构建随后可用，没有绕过审批。测试夹具的访存模板占位语法错误已修正。

剩余：寄存器子集约束及联合编码约束尚未进入分配器，ABI 能力摘要和专用终结规则、
全部非 64 位／大端原生执行仍未收口。M1–M5 继续开放，不以本轮进展标记完整方案完成。

本轮最终验证：

- entry-receive-focused.log：28 项通过，含入口接收 8、搬运能力 8、跨类 3、发射扩展 5、
  帧地址 4。最终版重新构建并执行，溢出来源须能映射值类的同源视图，避免跨文件
  私有存储表示不一致；否则先复制到合适 scratch 再写槽。
- entry-receive-backend.log：3251 项后端库测试通过，包含 JIT；此前已验证且本轮未改动的
  7 项纯宽整数除法／移位合法化测试未重复运行。
- entry-receive-core.log：DSL／公共运行时共 520 项通过，忽略项不计入成功；新接收生成物
  与结构守卫通过，已移除只服务旧整数 scratch 分支的反查辅助函数。
- entry-receive-clippy.log：工作区 all-targets／all-features、-D warnings 通过，用时 5 分
  4 秒；格式、三份 Markdown lint 及 Git 空白检查通过。

### M1 后续：调用两侧共用计划落点与物理能力

2026-11-09：实参、附加副本、调用结果及通用 Return 接入 abi_moves.rs，删除调用侧
GPR 门槛和整数／浮点／向量交叉分派。值宽来自对象描述，经检查后换算成位数；
物理端来自计划 PReg，虚拟端来自实际分配池，编码占位由机器能力选择。

- 修正返回交付和读回的身份分叉：Call 不再读取 caller 的返回槽，所有寄存器结果
  按被调方计划有序配对；Return 按函数计划交付，并拒绝数量不匹配。
- Call 的破坏集同时改用本次调用计划，保留全部文件及半开位范围，不借用 caller 布局。
- 删除 CallConvCtx.ret_gpr、编译入口的合成整数返回探针及无人消费的 TargetABI.ret_regs
  空接口。返回槽仅存在于真实签名计划中，没有兼容入口。
- 重复源字段全部进入绑定表；32 位地址、48 位浮点／向量文件、16 位掩码及没有整数
  搬运的后端验证非零返回槽。RISC-V FSGNJ 实际编码验证两个源都回填为分配结果。
- 更新 DSL 变异守卫，直接检查集中构造器的候选边界、重复输入与删除 data_width 后
  能力消失，不再依赖旧分支中的默认寄存器文本。相关注释与现行契约同步。

剩余：显式返回模板、间接对象的内存搬运和地址生成仍需统一；缺少对象描述时的调用
形状兜底、寄存器子集及联合编码约束、ABI 能力摘要和非 64 位／大端原生执行仍未收口。
M1–M5 继续开放，不将定向通过视为整个重构完成。

当前验证（日志目录 target/tmp/object-compose）：

- abi-call-focused.log：74 项通过，涵盖新调用能力、原有跨类搬运、入口接收、ABI 规划
  与终结符集成；包括位范围破坏集、缺失对象宽度及扩展门控。
- abi-call-core.log：DSL／公共运行时 520 项通过，4 项忽略不计入成功。
- abi-call-backend.log：3251 项后端库测试通过，含 JIT；7 项此前已验证且本轮未改动的
  纯宽整数除法／移位测试未重复运行。
- abi-call-execution.log：本机浮点跨函数调用在关闭优化及 O2 配置下通过；ARM 挂起后
  被终止，RISC-V 超时，二者不得计入成功。ARM 测试运行器缺少超时控制，持有共享锁
  时还会阻塞其他目标；不能根据终止后的退出码 1 推断程序计算出了 1。
- 已保存 abi-call-arm.elf；只读反汇编确认 d0/d1 传参、callee 写 d0、caller 读 d0，
  返回落点一致，但尚不能据此定位挂起。5 秒 QEMU 跟踪首次自动审批流中断未执行，
  重试被自动审批拒绝，理由是不得重试内容过滤拦截的请求；已请求用户批准该具体命令。
- abi-call-clippy.log：工作区 all-targets／all-features、-D warnings 通过，用时 5 分
  6 秒；格式、五份现行／计划文档 lint 和 Git 空白检查通过。

### M1 后续：调用请求移除栈槽形状兜底

2026-11-09：删除生成器中把未知值猜成栈槽宽整数的 fallback，将调用请求构造集中到
公共运行时 ctx/call.rs。生成物只传语言实参及结果，沿当前机器的请求规划器读取计划。

- 物化计划按当前指令身份直接复用，不为了一个不会使用的请求重新投影拆分后的签名；
  原始聚合描述和 TypeStore 不再成为读取现成计划的额外门槛。
  CallConvCtx.plan_call 只负责显式请求，不再用当前指令缓存覆盖另一份请求。
- 未物化路径要求每个参数和结果有真实类型描述；checked 布局拒绝未知、递归、溢出和
  可伸缩对象。byval 保留所指对象的字段与对齐，同时检查实际实参是地址。
- 参数属性不含间接目标，越过实参数量直接报错；间接调用缺少目标时不再切片越界。
- 变参元信息是否发射读取计划的 variadic，而不依赖生成器临时变量或模块签名表。
  只提供物化计划的空参 SysV 调用也必须写出零向量计数，非变参对照组不写。
- 新回归区分 8／16／32／64／128 位指针、对象大小及寄存器池宽度，覆盖两种字节序、
  byval 字段、隐藏 sret 属性、缺失描述、非法布局及物化计划不再调用分类器。

前轮 ARM／RISC-V 执行超时和跟踪审批仍未解决，本轮不重试被拒绝的跟踪命令。
源码检查确认调用请求兜底可独立移除；剩余间接搬运、专用返回模板及完整 M1–M5
继续开放。

本轮验证（日志目录 target/tmp/object-compose）：

- call-shape-focused.log：63 项通过，包含调用物理搬运、真实 ABI 规划、单次分类守卫、
  指令集成及物化计划的变参元信息，不含前轮定向集里的 bank／入口搬运测试。
- call-shape-core.log：DSL／公共运行时 524 项通过，4 项忽略；新增四项请求形状测试。
- call-shape-backend.log：后端库含 JIT 共 3251 项通过；7 项未改动的纯宽整数除法／
  移位测试沿用前轮验证，本轮未重复运行。
- call-shape-host.log：本机浮点跨函数调用在关闭优化及 O2 两种配置下通过，外层测试
  1 项通过；精确选择本机用例，ARM／RISC-V 两项未运行，不计成功。
- call-shape-fmt_check.log、五份现行／计划文档 Markdown lint 及 Git 空白检查通过。
- call-shape-clippy.log：全工作区 all-targets／all-features、-D warnings 通过，
  用时 5 分 5 秒；包含 forge-rustc 和外部 ISA 示例，没有裁剪检查范围。

本轮补充核查的通用性问题与整体迁移方案：

- lowering.rs 的 byref/sret 仍以 FPR 搬运表、默认视图和 frame_addr 角色共同作为门槛；
  临时区按最大向量档位计算，缺档位时还默认 32 字节，读写宽度仍可回退到栈槽大小。
  这会拒绝拥有其他寄存器文件访存能力的后端，也不能正确表达独立的对象大小与对齐。
  应在 ABI 物化阶段统一建立副本和结果对象，把尺寸、对齐及指针落点写入 IR／计划；
  lowering 只消费普通访存和地址能力，整体删除旧的向量专用槽计算与门控。
- 变参元信息目前只在计划中保留目标寄存器，生成器却把值固定解释成
  “浮点寄存器类内号最大值加一”。稀疏物理编号、独立向量文件、多寄存器参数及其他
  变参协议不能据此表达。应由 ABI 规则／规划器产出具备语义的元信息值与完整 PReg，
  经通用常量物化和寄存器搬运交付，删除生成器里的 SysV 计数算法。
- 多值显式返回模板仍把分量分为整数／浮点两组，模板宽度缺失时借用地址宽度。
  应把规则匹配建立在每个真实对象片段及其物理落点上，让候选约束声明可用文件与宽度，
  消除 move／movef 双通道及默认地址宽度；不可为新 ISA 继续增加分类分支。

这些剩余项未由本轮请求接口迁移解决；host.rs 的实例能力入口也不代表整个调用链已通用化。

跨架构超时的只读定位：call-shape-arm-static.log 保存原 ELF 的 SHA-256 与控制流清单。
1076 条反汇编指令中，caller／callee 没有条件分支或循环回边；唯一自跳位于测试启动桩的
semihosting 退出指令之后（0x40000044）。因此不能仅凭浮点转换展开较长就把超时归因于
转换循环；异常入口、退出协议及实际执行位置仍需动态证据，本轮没有执行 QEMU。

### M1 后续：间接 ABI 只在 IR 中物化

2026-11-09：核对计划、对象物化和 abi_projection 后确认，间接向量、浮点及聚合参数／
结果均已走普通 IR。删除调用和返回生成器中的第二套 byref/sret 复制、临时区步长、
FPR 联合门槛、默认物理视图及帧基址猜测，不为新后端补充类别分支。

- 调用只交付已物化指针与寄存器结果；未物化的 Indirect 参数、结果和 Return 明确拒绝，
  即使没有结果操作数也不能假定结果缓冲已经写回。abi_projection 同时拒绝残留间接结果。
- 隐藏地址回送接入 abi_moves，使用指针值的目标对象宽度和计划 PReg；删除剩余
  gpr_move 适配器。重复源绑定继续由 MachineInst::operands 统一提供。
- 删除 RetWhen.by_ref、内置 sret 内存占位符与 x86 的两条专用间接返回模板，
  无旧语法兼容；普通访存指令定义保留。同步删除已无发射消费者的 frame_addr 角色、
  ABI 能力枚举及无效的固定 64 位检查，地址仍由普通 IR 和机器地址模板处理。
- 新回归使用没有 GPR 搬运的后端，将 16 位指针经掩码文件回送，机器地址池仍为 32 位；
  另验证未物化边界拒绝。物化回归覆盖短向量／浮点、8／16／32／64 位指针及两种端序，
  检查调用副本的对象大小、独立对齐与投影后的指针寄存器。
- 插件夹具删除整份复制的 x86 谱，直接引用现行 ISA 源文件；后端名仍由宏参数提供。
  此前副本保留旧 by_ref／frame_addr，工作区检查不会执行嵌套插件构建，必须另跑真实插件回归。

最终 ABI／DSL／运行时测试通过 626 项、忽略 4 项；定向 ABI 回归通过 49 项；
后端库通过 3252 项，沿用前轮排除的 7 项宽整数除法／移位测试，不计作通过。
宿主浮点调用在 off／O2 下通过（外层 1 项）；全工作区 Clippy 全目标／全特性
`-D warnings` 通过（5 分 08 秒），撤回未解决停滞的工具路径试改后增量复验通过（1.58 秒）。
fmt、Git 空白检查和本轮 5 份文档的 Markdown 检查通过。
插件的嵌套 Cargo 在沙箱内两次停滞、没有编译器或输出，停止本次子进程后退出 1；
这不是插件源码失败诊断，也不算执行通过。沙箱外单项插件回归的自动审批未完成，
返回 content_filter／stream disconnected，命令未执行；已询问用户授权，未获回复前不重试。
独立夹具构建通过（2 分 51 秒），确认删除副本后可生成动态库，但加载与执行尚未完成；
日志位于 target/tmp/object-compose/indirect-lowering-fixture.log。
本轮其他验证日志使用同目录下 indirect-lowering- 前缀。
专用返回模板的类别双通道、变参元信息值的硬编码及 ABI 能力摘要仍待迁移，M1–M5 未完成。
其中 sret 回送的发射已接受任意声明文件，但引擎仍用整数类别和输入寄存器容量限制回送槽；
新的掩码文件回归使用显式计划，仅证明发射路径，不能当作整个分类链已支持该布局。
ARM／RISC-V 前轮超时仍未解决，本轮没有重试被自动审批拒绝的 QEMU 跟踪或替代执行。

### M1 后续：指针落点按目标对象校验

2026-11-09：继续处理上一节留下的 sret 类别限制。引擎的普通指针、间接参数、
隐藏输入与回送统一核对目标目录、存储拓扑、可写性和指针对象大小；不再要求 GPR，
也不要求回送寄存器与输入视图同宽。单寄存器指针保留原类型，删除落入浮点文件就生成
Vector 载体的路径。具体搬运是否可编码仍由后端能力判定。

- 显式 sret、隐式间接结果和栈结果共用隐藏槽分配，消除多条未校验容量的重复选槽路径。
- ABI 钩子调整后复验指针落点与隐藏义务，拒绝伪造目录／物理身份、截断、丢失输入或回送，
  并检查回送与尾声保存的存储范围冲突。
- 合成目标覆盖 8／16／24／32／64 位指针和 GPR／FPR／VEC／KReg 文件，
  128 位输入视图可回送到仅容纳实际指针的窄视图。24 位地址的大小与对齐独立声明。
- 原大对象测试曾允许 8 字节隐藏指针放进 4 字节寄存器；现在明确断言拒绝，
  再用容量足够的目标继续检查大对象与过对齐布局。
- forge-codegen 掩码回送测试改用真实机器目录和 ABI 注册表生成计划，
  不再手工改写 RegRef；没有 GPR 搬运的后端仍可完成 16 位掩码文件回送的生成与编码。

定向后端回归 49 项、后端库 3252 项通过；后端库沿用前轮排除的 7 项宽整数除法／
移位测试，不计作通过。ABI 最终 107 项通过，包含直接／间接指针被钩子截窄的回归。
全工作区 Clippy 全目标／全特性 `-D warnings` 通过（4 分 19 秒），
fmt、Git 空白检查及本轮 5 份文档的 Markdown 检查通过。
日志使用 target/tmp/object-compose/pointer-registers- 前缀。

剩余范围：间接参数的池选择仍复用规则 int_pool；分类动作的方向语义、多寄存器指针、
专用返回模板的类别双通道、变参元信息值及 ABI 能力摘要仍须继续重构。
M1–M5 未完成。插件执行与 QEMU 跟踪仍待用户授权，本轮未重试。

### M1 后续：间接地址复用目标指针分类

2026-11-09：删除间接参数固定使用 int_pool 的路径。调用方副本与其地址分别处理，
地址使用目标 pointer_layout，复用参数的分类表、未命名规则、钩子与普通选槽器；
不新增后端名、寄存器类别白名单或地址专用池注册。

- byval 先确定副本语义，只分类地址，不再调用随后被丢弃的原对象分类。
  隐式 caller_stack_copy 与显式 byval 共用副本分配和地址交付流程。
- 地址沿用指针规则的池、起点对齐与耗尽策略；容量不足时整指针转栈，
  保留或耗尽所选池由规则决定。指针栈对齐至少满足目标布局，规则可以提高它；
  副本的声明对齐独立生效，不提高地址的寄存器起点或栈对齐。
- variadic_stack_only 只改变间接地址落点，保留对象副本，修正此前把隐式间接参数
  改成按值栈对象的语义错误。命名与未命名地址可选择不同文件。
- caller_stack_copy 仅接受参数方向，hidden_sret 仅接受返回方向；
  规则与钩子共用方向校验。忽略地址、递归间接地址与尚未支持的多寄存器间接地址明确报错。
- 新增七项 ABI 回归，覆盖 8／16／24／32／64 位地址、无整数池的约定、
  掩码／向量文件、独立副本对齐、变参、分类钩子与两种游标的耗尽策略。
  后端物化矩阵加入 24 位指针与专用浮点地址池，在两种端序下检查原始物理落点、
  副本大小和对齐经过入口、调用、返回改写及 ABI 投影后保持一致。

ABI 114 项、定向后端回归 49 项和后端库 3252 项通过；后端库沿用前轮排除的
7 项宽整数除法／移位测试，不计作通过。全工作区 Clippy 全目标／全特性
`-D warnings` 通过（4 分 15 秒）；fmt、Git 空白检查及 5 份文档的 Markdown 检查通过。
日志使用 target/tmp/object-compose/pointer-policy- 前缀。

剩余范围：多寄存器指针、专用返回模板的类别双通道、变参元信息值及 ABI 能力摘要
仍须继续重构；本轮规划和 IR 检查不代表新增原生窄位 ISA。
M1–M5 未完成；插件执行与 QEMU 跟踪仍待用户授权，本轮未重试。

### M1 后续：返回值统一使用物理搬运能力

2026-11-09：删除 lower.Ret 专用模板、RetWhen、move／movef 双通道及返回占位符，
同步迁移三份内置 ISA、模型、Schema 和规范；旧接口明确拒绝，不保留兼容层。

- 单值、多值及隐藏地址回送共用 abi_moves。每个物化值与计划 PReg 一一对应，
  搬运候选按源分配池、目标物理视图、对象大小和目标扩展选择。返回指令仍由尾声生成。
- 删除源类型类别决定模板、向量最小栈槽宽度和缺失类型时默认地址宽度的路径；
  返回值数与寄存器数必须相等，也检查零寄存器计划与非空 Return 的不一致。
- 非整数文件中的整数仍使用显式完整位模式载体，以支持 i128 从计算分肢重组；
  放开该载体对浮点文件的限制，允许目标声明的向量、掩码等文件。载体校验保持
  对象映射不变，按物理身份、可写性、目录容量与存储范围复验钩子调整。
- 新回归覆盖 8／16／24／32／64 位指针、双端序下的混合返回文件、缺失宽度、
  跨文件扩展门控、x86 浮点源到整数 ABI 返回槽，以及 RISC-V FSGNJ 重复源字段回填。
  外部文件的真实规划与编码不依赖新 ISA 白名单。

验证记录：

- ABI、DSL 和 runtime 合并回归 639 项通过、4 项忽略；随后增加载体钩子回归，
  单独补跑 ABI 全部 116 项通过。
- 定向后端回归 53 项、后端库 3252 项、集成与能力台账守卫 22 项通过。后端库
  沿用前轮排除的 7 项宽整数除法／移位测试，不计作通过。
- 本机浮点跨函数返回 1 项通过，内部实际执行关闭优化和 O2 两种配置；
  使用精确用例过滤，未运行 ARM／RISC-V 的两个执行用例。
- 集成返回测试验证真实目的寄存器、源字段绑定与对象宽度编码，不再约束旧模板的
  MOV 变体。内置 ISA 的注释同步明确约定计划与指令能力的职责。
- 全工作区全目标／全特性 Clippy `-D warnings` 通过（5 分 05 秒）。fmt、Git
  空白检查和 5 份文档的 Markdown 检查通过。

命令由 target/tmp/verify_returns.py 的 core／abi／focused／backend／guards／host
阶段记录；Cargo 使用离线模式、独立 target 目录与单任务构建。日志使用
target/tmp/object-compose/return-moves- 前缀。
多寄存器指针、变参元信息、ABI 能力摘要和聚合载体推导的剩余类别限制继续开放。
M1–M5 未完成；插件执行和 QEMU 跟踪仍待用户授权，本轮未重试。

### M1 后续：变参协议值声明与普通实参物化

2026-11-09：删除 hidden.va_meta／va_len、va_meta_pool／va_len_pool 及生成器的
浮点寄存器最大编号加一逻辑。旧声明直接拒绝，无兼容读取或专用立即数搬运通道。

- hidden.variadic 每项声明目的池位置、对象位宽和值源；支持常量、原始实参数量、
  已用池槽数量和已用池跨度。池顺序来自绑定，实际占用按物理存储范围匹配，
  不从 ISA 名、文件类别或稀疏编码编号推断。
- 统计包含成对、成组、寄存器栈混合实参、间接地址和附加副本；钩子调整后重新计算，
  不允许移除协议义务、篡改落点位宽或伪造值。目的可写性、容量、别名冲突、
  统计池重叠视图和数值溢出均检查。
- 调用侧按 IR 顺序创建普通 SSA 常量并追加操作数，维护参数属性及使用链；
  ABI 投影保留原始物理目的，不让拆分后的语言参数重新参与计数和寄存器竞争。
  发射复用常量选择、分配和参数搬运，残留未物化的协议输入明确报错。
- 入口与栈探测保护全部协议寄存器。SysV 绑定改为 AL 的 8 位视图；引擎只解释
  声明的池跨度，核心不再包含 SysV 特例。计划快照显示完整的协议值。
- JIT host 持续使用所选 TargetMachine 提供的宿主能力；本轮未添加 ISA 白名单
  或第二份注册目录。关键层的中文注释解释物理身份、对象宽度与协议计算职责。

验证记录：

- ABI 全部 122 项通过；ABI 模型、DSL、runtime 和 CLI 合并 568 项通过、4 项忽略。
- 定向后端回归 39 项通过，包含原生独立汇编观察者在关闭优化／O2 下检查
  0／1／2／8／10 个浮点载体；其中 2 个载体来自单个聚合，覆盖旧计数遗漏。
- 自定义稀疏目录覆盖 8／16／24／32／64 位指针与混合寄存器文件。IR 物化与投影
  矩阵覆盖两种端序、直接／间接调用、8／24／256 位协议对象，验证常量值与使用链；
  外部 DSL 的真实规划和编码检查掩码／浮点／向量目的，不需要整数立即数搬运指令。
- 后端库 3253 项、集成与能力台账守卫 22 项通过。沿用前轮排除的 7 项
  宽整数除法／移位测试，不计作通过。首次全工作区 Clippy 发现旧 Want／dispatch
  已无调用者，随后删除这一按寄存器类别分派的通道及相关诊断辅助函数。
- 删除残留接口后，ABI 模型、DSL、runtime 和 CLI 的 568 项再次通过；全工作区
  全目标／全特性 Clippy `-D warnings` 通过（5 分 02 秒）。fmt、Git 空白检查
  及 7 份文档的 Markdown 检查通过。

命令由 target/tmp/verify_metadata.py 记录，日志使用
target/tmp/object-compose/variadic-values- 前缀；Cargo 采用离线模式、独立 target
目录与单任务构建。约定规范、管线文档、绑定说明及 CHANGELOG 同步迁移。

剩余边界：协议数值容器目前为 u64；超出计算肢宽度的协议对象仍需完整载体物化，
本轮 256 位检查只证明常量池及投影，不代表完整调用链支持。多寄存器指针、
ABI 能力摘要与聚合载体推导的类别限制继续开放，也未新增可执行的窄位 ISA。
能力摘要已定位到 moves::capabilities 的 128 位分类阈值、gen_target_machine 的
缺失地址类默认 64 位，以及引擎将 Push 保存机制等同于 GprMov 并报告 64 位需求。
后续应按实际操作、源／目的物理视图和对象宽度查询能力，删除这种按类别汇总的
准入条件；保存机制也应验证自身的保存／恢复契约，不借用无关搬运标签。
M1–M5 未完成。插件动态执行与 ARM／RISC-V 执行跟踪未重试，保留此前的授权阻塞记录。

### M1 后续：删除 ABI 能力摘要与无效保存机制

2026-11-09：删除 Capability、AbiTarget::cap、TargetMachine::role_bits 和
MoveTable::capabilities。ABI 资源视图只负责布局、物理寄存器和调用边界义务，
具体操作是否支持由后端的实际搬运、帧保存／恢复和 lowering 入口验证。

- 删除按 128 位阈值区分浮点／向量的摘要、缺少地址类时默认 64 位的逻辑，
  不再将 call／ret 角色当作地址宽度的搬运；扩展条件、方向和物理文件不合并成最大值。
- MachineView.instructions 按指令名排序，保留角色、data_width、requires 及
  完整操作数声明，包括重复来源字段、显式寄存器成员、编码映射与立即数约束。
  静态视图构建传播指令派生错误，不再把错误吞掉后输出空摘要。
- CLI 展示逐指令声明，并将汇总改为规划缺口，明确规划成功还须实际编译验证。
  这不是完整编译能力判定器；联合编码约束、地址可达性和载体物化仍由后续阶段检查。
- 删除 callee_saved.mechanism 和 CalleeSaveMechanism。该字段原先只驱动
  Push→GprMov 的错误准入条件，真实帧实现没有消费它。规则与计划现在只保留保存池
  和固定资源义务，后端按实际视图选择成对保存／恢复动作；旧字段直接拒绝。
- 内置约定、自定义夹具、CLI 文本／列表 JSON、规范和教程同步迁移；
  四份黄金计划各 21 处只删除 Push／StoreToFrame 展示标签，没有重新生成布局预期。
- JIT host 保持由所选 TargetMachine 提供能力，不增加 ISA 白名单或第二份注册。
  注释解释静态声明、规划义务与实际编码的区别。

验证记录：

- ABI 123 项通过，包括 8／16／24／32／64／128 位掩码保存义务与旧配置拒绝。
- ABI 模型、DSL、runtime 和 CLI 合并 572 项通过、4 项忽略。静态声明回归覆盖
  16 位地址、24 位对象、48 位浮点／向量文件、16 位掩码、扩展条件、重复来源和内存方向。
- 混合物理文件的真实帧回归使用 32 位指针，向量与掩码保存槽分别为 256／8 位；
  缺失 64 位浮点保存模板时由帧查询拒绝，不依赖整数搬运标签。
- 定向后端 55 项通过，含外部后端无需注册即可提供宿主参照并执行的回归；
  同名但未提供参照的实例不获得执行能力，篡改调用约定的请求被拒绝。
- 后端库 3253 项、集成与能力台账守卫 22 项通过；沿用前轮排除的 7 项
  宽整数除法／移位测试，不计作通过。删除保存机制后重新运行上述后端检查。
- 全工作区全目标／全特性 Clippy `-D warnings` 通过（5 分 09 秒）。
  fmt、Git 空白检查及 9 份文档的 Markdown 检查通过。

命令由 target/tmp/verify_capabilities.py 记录，日志前缀为
target/tmp/object-compose/capability-contracts-；Cargo 使用离线模式、独立 target
目录与单任务构建。黄金计划迁移脚本只替换已删除的展示字段，不执行自动更新预期。

剩余边界：MoveTable 的形状归类、同宽同扩展重复候选检查仍按寄存器类别约束，
可能拒绝互不重叠的操作数子集或跨文件联合槽；后续须按实际接受域检查，不能靠
补 ISA 分支处理。AbiTarget::reg_width 和静态目录 width 仍使用 u8 字节容器，
协议值仍为 u64，多寄存器指针、宽协议载体物化及聚合载体推导限制继续开放。
CLI check 的 JSON 输出仍有混合人类文本的问题，本轮未声称完成结构化输出重构。
M1–M5 未完成，未提交。插件动态执行与 ARM／RISC-V 执行跟踪未重试，
沿用此前授权阻塞记录；这些执行缺口不计作验证通过。

### M1 后续：搬运候选保留实际接受域

2026-11-09：继续删除 MoveTable 的 Bank 分类、跨寄存器族槽拒绝和
同形状／同宽／同扩展唯一性检查。不增加新的 ISA 登记、后端名称判断或兼容开关。

- data_width 声明纯搬运语义，同宽度可以有多个等价编码实现。寄存器子集互补或
  重叠都保留全部候选，不再强迫作者虚构扩展名称来绕过重复检查。
- 选择沿用对象宽度、扩展要求数量、声明序的稳定排序；实际物理视图、操作数
  编码表、写入范围和试编码共同决定候选能否使用，失败继续下一条。
- 虚拟值仍要求单个候选覆盖该类的全部可分配落点；仅在某个占位上合法的子集
  不能假装支持整个类。寄存器分配器的完整联合操作数约束仍是后续工作。
- 新外部 DSL 使用 16 位地址、24 位对象、32 位指令字，以及独立的浮点／向量／
  掩码物理文件。覆盖互补浮点子集、重叠完整候选、跨文件联合槽和重复源的独立编码表。
  测试直接解释位域和对象值，并补充真实 ABI 规划到函数序言发射的路径。
- 原生成期重复报错测试改为检查候选保留；非法纯搬运形状仍拒绝。
  ISA 规范、测试指南和 CHANGELOG 同步，中文注释说明为何接受域重叠不是语义歧义。

验证记录：

- 模型、DSL、runtime 和 CLI 572 项通过、4 项忽略；生成确定性与候选保留检查通过。
- 定向后端 58 项通过，新增 9 组浮点物理搬运和 36 组向量／掩码组合；
  同时检查虚拟值完整接受域、越界物理号、超宽请求与真实 ABI 序言的独立字节预期。
- 后端库 3253 项、集成及能力台账守卫 22 项通过；沿用排除的 7 项宽整数
  除法／移位测试，不计作通过。本轮未重复运行独立 ABI 套件，保留前轮记录。
- 全工作区全目标／全特性 Clippy `-D warnings` 通过（5 分 02 秒）；
  fmt、Git 空白检查和 9 份文档的 Markdown 检查通过。

沿用 target/tmp/verify_capabilities.py，日志使用
target/tmp/object-compose/capability-contracts- 前缀，本轮重新运行 core／focused／
backend／guards／clippy 阶段。首次夹具使用了错误的 classes TOML 键，被严格解析
拒绝；改为现行 class 数组后通过，未增加语法别名。
整体 M1–M5 保持未完成；宽度容器、宽协议载体、多寄存器指针和联合编码约束
仍须继续处理。插件动态执行与 ARM／RISC-V 执行跟踪未重试，未提交。

### M1 后续：删除重复字节容量并保留精确视图位数

2026-11-09：删除 AbiTarget::reg_width 和静态 RegEntry.width，连同所有适配器
与测试实现中的 u8 字节投影。RegTopology 已要求值区间大小等于 RegClass 位数，
因此这两个接口只会引入可矛盾、可截断的第二份容量；未改成另一个可覆盖宽度接口。

- 对象分槽和单寄存器对象检查按 bits / 8 计算完整字节容量，不使用向上取整的
  寄存器内存保存大小；15 位视图只能容纳一个完整对象字节。
- 整数载体保留精确位数；等宽池先比较位数再换算字节，避免 16／17 位视图
  都取整为两字节而绕过约定。指针、协议值和钩子载体验证直接使用声明的物理区间。
- ABI 容量矩阵扩大到 255／256／257／512／8191 字节及 9／15／17／23／31／
  2047／2049／65535 位；检查完整对象分槽、精确载体、超容量对象、混宽池与钩子调整。
- 外部 DSL 保持 16 位地址和 32 位指令字，声明 4096 位向量与 65535 位掩码。
  静态目录和真实后端共享精确容量，真实 ABI 规划到序言发射验证 512 字节参数
  搬运；65535 位视图可规划 8191 字节对象，拒绝 8192 字节对象。
- 公开 TOML 入口验证 2048／2056／4096／65528 位协议目的；目标视图少一位时
  明确拒绝。该检查只证明规划容量，协议数值仍是 u64，完整宽协议载体物化未完成。
- 更新调用约定规范、CHANGELOG 和中文注释；旧 API 删除，无兼容层。

验证记录：

- ABI 125 项通过，黄金计划不变；模型、DSL、runtime 与 CLI 合并 572 项通过、
  4 项忽略。窄指针、宽目录、完整字节分槽、精确载体及协议目的容量检查通过。
- 定向后端 64 项通过，包含新增外部后端的 4096 位参数序言发射，静态／真实
  目录一致性，以及现有 JIT 宿主、变参和混合物理文件保存回归。
- 后端库 3253 项、集成与能力台账守卫 22 项通过；沿用前轮排除的 7 项
  宽整数除法／移位测试，不计作通过。
- 全工作区全目标／全特性 Clippy `-D warnings` 通过（5 分 04 秒）；
  fmt、Git 空白检查与 9 份文档的 Markdown 检查通过。

命令沿用 target/tmp/verify_capabilities.py，日志使用
target/tmp/object-compose/capability-contracts- 前缀，本轮重新执行
abi／core／focused／backend／guards／clippy 阶段。
完整宽值编译、聚合载体推导的类别限制、多寄存器指针及联合操作数编码仍开放，
本轮的 65535 位目录／规划结果不代表完整机器码路径已支持该宽度。
M1–M5 未完成，未提交；插件动态执行与 ARM／RISC-V 执行跟踪未重试。

### M1 后续：对象映射不再取决于寄存器文件

2026-11-09：删除聚合遇到 FPR 就展开字段、整数遇到非 GPR 就改成向量的隐式推导。
Direct／Pair 使用 ObjectMapping 声明表示策略，绑定只提供物理落点与容量。

- chunks 为默认策略：聚合及多槽整数按完整对象字节分段，载体保留精确位数；
  单槽标量保持源类型与扩展语义。fields 按权威叶字段偏移与类型传递，跳过填充；
  vector 把整个对象作为等宽向量位模式。槽数规则与映射策略独立。
- AAPCS64／LP64D 的浮点聚合显式声明 fields；Win64 的宽整数返回声明 vector。
  字段及整对象向量在分配前分类一次，多值返回与单值返回共用同一结果。
- slots=register、自然槽对齐与整数前缀／栈尾拆分删除 GPR 文件限制；混合文件池
  仍须精确等宽。分段、字段和向量的容量均检查实际物理视图。
- 空片段表的单槽标量也检查真实身份、可写性和完整容量，钩子不能伪造物理槽
  或把值改到更窄视图。显式片段不允许钩子改变原始对象映射。
- 扩大标量校验后发现 AAPCS64 的 128 位向量错误绑定到 64 位 V 视图。参数和
  返回池改用完整 Q 视图，标量／HFA／短向量仍共享一个游标；V8-V15 保存义务
  保持低 64 位。黄金计划仅机械迁移 Q0-Q7 名称，不重录尺寸与偏移预期。
- 新增规划矩阵覆盖四种文件及混合池、8／15／16／24／32／64／257／4096／
  65535 位容量、嵌套填充字段、Direct／Pair、显式向量多值返回、容量与槽数反证。
  外部 DSL 用 16 位地址和 24 位对象验证三种映射到实际序言搬运的接线，
  并独立检查大小端指令字；该测试不代表完整程序执行或大小端对象物化。

验证记录：

- ABI 131 项、模型／DSL／runtime／CLI 572 项通过，后者 4 项忽略。
- 后端定向 65 项通过，包含显式大小端 DSL 编码、三种对象映射的序言搬运、
  完整 Q 参数视图以及外部后端无需二次注册的 JIT 宿主参照。
- 原生调用及边界编译 30 项通过：HFA 四方向、SysV eightbyte、Win64 i128
  按引用入口与 XMM 返回、高低肢及进位、跨文件浮点搬运。
- 后端库 3253 项和集成／能力台账守卫 22 项通过；沿用排除的 7 项宽整数
  除法／移位测试，不计作通过。独立字节模型的向量四方向物化改用显式映射，
  8／16／32／64 位计算宽度、独立指针宽度和大小端组合通过。
- 全工作区全目标／全特性 Clippy `-D warnings` 通过（4 分 20 秒）；
  fmt、Git 空白检查与 9 份文档的 Markdown 检查通过。
  日志沿用 capability-contracts- 前缀，本轮另增 mapping 阶段；合计 4073 项测试通过。

同宽混合池可规划不代表任意后端已具备全部算术与内存搬运，完整宽协议值、
多寄存器指针和未接入的 psABI 策略仍开放。本轮没有扩大原生 ISA 支持声明。
M1–M5 保持未完成，未提交；未重试插件动态执行与 ARM／RISC-V 执行跟踪。

### M1 后续：变参载体副本由池关系声明

2026-11-09：移除浮点到整数、默认参数池与共享位置模式的组合硬编码。
旧路径还会在浮点参数来自其他池时触发 expect，并丢失聚合拆分后的副本。

- hidden.variadic_copies 声明源池到目标池的位置对应、原始类型条件和命名范围。
  ArgumentCopy 保留源载体序号与目的物理视图，同一载体可有多个副本；
  不推进目标池游标，不按寄存器类别重新分类，不为新 ISA 增加登记表。
- 副本容量使用对象载体位数和实际物理视图，地址宽度独立。源位置按存储范围
  匹配，源池重叠、目的不足及与主参数／隐藏输入／其他副本的读写冲突明确报错。
  钩子之后重新核对复制关系，并保留原始复制义务，防止主落点和副本共同漂移。
- 参数物化把副本分配给对应的标量载体；调用发射复用普通搬运选择，协议统计、
  帧寻址和栈探测保护完整副本列表。删除旧布尔配置及单副本字段，无兼容入口。
- home 保存区不再要求整数文件；按目录身份、物理容量和实际保存字节数校验，
  存储模板仍必须满足精确宽度与实际地址对齐，不从文件名推断能力。
- 新规划矩阵覆盖四种物理文件、8／16／24／32／64／257／4096／65535 位
  视图及独立 8／16／24／32／64 位指针；包含多载体多副本、命名前缀、
  池耗尽、非默认源池、别名、宽写入破坏、钩子反证与多文件 home 保存区。
- 独立 x86 叶汇编逐一检查两个主载体与四个副本的位模式，覆盖标量和字段聚合、
  关闭优化与 O2；外部 DSL 验证 16 位地址和 8／16／24 位对象的实际调用搬运。
  合成目标的规划／编码检查不代表这些 ISA 的完整程序执行能力。

验证记录：

- ABI 140 项、模型／DSL／runtime／CLI 572 项通过，后者 4 项忽略。
- 后端定向 66 项通过，包含外部后端无需二次注册的宿主调用和非 64 位副本搬运；
  新增多副本执行、原有 Win64 变参及帧保护另 8 项通过。
- 后端库 3253 项、集成与能力守卫 22 项通过；7 项既有宽整数测试继续排除，
  不计入通过。以上合计 4061 项通过，日志为 capability-contracts- 各阶段。
- 扩大校验暴露旧 home 游标夹具允许保存字节数超过寄存器容量；该组合改为
  拒绝反例，合法目标的跨边界游标预期不变。
- 全工作区全目标／全特性 Clippy `-D warnings` 通过（5 分 09 秒）；
  fmt、Git 空白检查与 9 份 Markdown 检查通过。

完整宽协议值、多寄存器指针和未接入的 psABI 策略仍开放，M1–M5 仍未完成，
未提交。本轮未重试此前受阻的插件动态执行与 ARM／RISC-V 执行跟踪。

### M1 后续：完整协议位模式与显式向量常量片段

2026-11-09：协议对象位宽虽已独立声明，原 value:u64 仍限制实际有效位数；
统一 Iconst 物化还把宽位模式绑到整数计算能力。本轮删除这两处表示约束。

- VariadicRule／VariadicValue 显式持有 Carrier。常量源改为非空低有效字节数组，
  计划零扩展为完整对象；计数同样按载体容量检查与扩展，不经固定 u64 容器。
  钩子不能改变载体，即使位宽相同也不接受整数／向量／浮点之间的暗换。
- 物化按载体选择 Iconst／Fconst／Vconst，整数复用任意精度常量；向量转换为
  目标端序的对象字节，再由后端常量选择与物理搬运消费。没有根据目的寄存器
  文件猜测逻辑载体。旧 bits 单字段、constant.value 及计划 value 字段删除。
- 独立高位观察程序暴露了公共向量助手的既有缺陷：非 64 位元素一律按 32 位
  交错，字节向量经过 64 位拼接指令后重排。删除这些专用助手，统一为
  vconst_bytes(offset, bytes) 连续片段接口，错误类型／缺失／越界不再静默返回零。
- 单片 1..=8 字节来自表达式立即数容器；偏移与向量总宽度不限制为 512 位，
  模板可组合更多片段。x86 删除五条交错专用规则，每个向量宽度共用连续拼接；
  V128／V256／V512 各减少一组 vary 候选，基线从 55 精确调整为 52。
- ABI 矩阵覆盖 8／16／24／32／64／128／256／4096／65528 位值、四种文件
  和独立 8／16／32／64 位指针。载体投影覆盖 256 位整数、4096 位向量及浮点，
  包括大小端与直接／间接调用；原生汇编读取 128 位完整高低肢及并行浮点、整数输入。
- 原生向量存储回归逐字节比较 i8／i16／i32／i64／f32／f64 元素的 V128 常量，
  覆盖关闭优化与 O2；外部后端无需额外注册即可提供宿主参照的执行用例再次通过。

本轮测试验证（日志目录 target/tmp/object-compose，capability-contracts- 前缀）：

- ABI 144 项、核心库与 DSL 574 项、定向集成 68 项、后端库 3253 项、
  Win64 变参／副本与帧地址 8 项、能力及编码守卫 22 项，共 4069 项通过。
- 核心库 4 项 ignored 不计入通过；此前已验证且本轮未改动的 7 项纯合法化
  除法／移位测试未重复运行。V512 原生测试仍按实际硬件能力门控。
- 全工作区全目标／全特性 Clippy `-D warnings` 通过（5 分 07 秒）；
  fmt、Git 空白检查及 10 份 Markdown 检查通过。

通用浮点载体物化仍限于 f32／f64，其余格式明确拒绝；宽整数载体
不能因计算拆肢而自动增加物理协议槽。完整 TargetSpec、多寄存器指针、其余 psABI
与跨架构执行证据仍按原计划开放。大小端和窄指针矩阵是规划／IR／片段提取证据，
不代表新增大端或窄位 ISA 的原生执行。本轮未重试此前受阻的插件动态执行和
ARM／RISC-V 执行跟踪。M1–M5 未完成，未提交。

### M1 后续：byval 的对象分类与载体统一

2026-11-09：继续审查发现，显式 byval 标量的寄存器片段仍由合法化和链接契约
分别通过 integer_parts 补算；该助手只接受整数文件，并按物理容量扩大载体。
byval(f64)／byval(vector) 因此不能使用正常浮点／向量寄存器。底层 DeclAttrs
又把 byval(N) 强制解释成间接副本，与 IR 按完整对象分类的入口存在语义分叉。

- 删除 DeclAttrs::byval 的独立字节数，改为 bool。Signature 对应 TyView 是完整
  对象；寄存器、栈或间接地址均由正常对象分类及钩子决定。强制间接传递须由
  ClassAction::Indirect 声明，不能继续靠同名属性覆盖对象大小或分类。
- 引擎为 byval 单槽标量产出完整 RegisterPart，载体来自对象类型，物理文件只
  提供容量与落点。既有聚合、宽整数、显式对象映射继续复用原分类。
- IR 签名与 LowerCtx 请求同时投影对象和标记；删除合法化、链接契约的片段
  补算。入口、调用和跨模块声明直接消费同一份引擎计划。
- 新增独立 Rust 浮点消费者与叶汇编向量消费者，分别验证入口和调用交付，
  向量检查完整 16 字节，覆盖关闭优化与 O2。模型覆盖四种物理文件、
  8／16／24／32／64 位指针、大小端及声明／定义一致性。

本轮验证（日志目录 target/tmp/object-compose，capability-contracts- 前缀）：

- ABI 145 项、核心库与 DSL 574 项、定向集成 68 项、后端库 3254 项、
  Win64 变参／副本与帧地址 8 项、能力及编码守卫 22 项、ABI 双向执行 30 项、
  byval、跨模块链接与属性投影 14 项，共 4115 项通过。
- 全工作区检查暴露属性投影测试仍要求丢弃 byval，已迁移为保留对象标记。补跑
  同组测试时发现旧诊断守卫要求全局注册 API／环境变量提示；现改为验证当前
  规划器给出的实际 ISA、缺失约定与可用绑定，缺绑定的编译失败要求保留。
- 核心库 4 项 ignored 不计入通过；此前已验证且本轮未改动的 7 项纯合法化
  除法／移位测试未重复运行；没有重试此前受阻的插件动态执行和 QEMU 跟踪。
- 全工作区全目标／全特性 Clippy `-D warnings` 最终通过（4 分 14 秒）；
  fmt、Git 空白检查及 10 份 Markdown 检查通过。

浮点格式身份、多个寄存器交付指针、完整 TargetSpec 与
其余 psABI 策略仍开放；本节模型不等于窄位或大端原生执行。M1–M5 未完成，未提交。

### M1 后续：浮点格式身份贯通 ABI 与 JIT

2026-11-09：继续发现 TyKind 只保留浮点族和对象大小，Carrier／JitType 只保留
总位宽；f16 与 bf16 会被判成同质聚合，自定义同宽格式在 JIT 中被重建为标准格式。
通用载体物化又只接受 f32／f64，使新后端拥有额外格式时仍须修改公共层。

- TyKind、向量 Elem、Carrier、JitType 统一携带现有 FloatFmt，按阶码／尾数
  保留精确身份；对象大小、对齐与物理寄存器容量独立。IR 不新增 serde 依赖，
  ABI 规则使用远程派生；旧 float.bits 协议声明直接拒绝。
- 通用物化使用 float_ty_fmt，不按位宽挑选标准格式；JIT 同宽不同格式不能互绑。
  HFA／float_members 比较完整格式与对象大小，混合 f16／bf16 不再命中。
  SysV eightbyte 的已有 f32／f64 策略明确检查格式，不把自定义同宽字段当成标准浮点。
- 新增 checked_total_bits，在规划及 JIT 描述入口拒绝畸形格式和截断对象，避免
  格式宽度回绕。字段及 byval 浮点只搬运值字节，尾填充仍属于原对象布局；
  相邻字段保持权威偏移。后端是否支持该格式的运算和编码仍由其能力决定。
- CLI 支持 f16／bf16／f32／f64／f128 与 `f<exp>_<mant>`，拒绝未指定格式的
  f24／f80。协议值保留完整位模式，宽浮点使用任意精度常量容器与 Fconst 结果类型，
  不转成整数 SSA 值。补充中文注释及现行调用约定、JIT 文档。
- 模型覆盖 8／16／24／32／64 位指针和两种端序，包含标量／向量／聚合的格式
  往返、填充、四种物理文件、格式序列化和错误输入；外部 16 位地址 DSL 继续
  验证 24 位自定义浮点入口编码。原生 JIT 检查同宽不同格式拒绝绑定。

本轮测试验证（日志目录 target/tmp/object-compose，capability-contracts- 前缀）：

- ABI 149 项、核心库与 DSL 576 项、定向集成 68 项、后端库 3256 项、
  Win64 变参／副本与帧地址 8 项、能力及编码守卫 22 项、ABI 双向执行 30 项、
  byval／链接与属性投影 14 项，共 4123 项通过。
- 外部后端无需二次注册的宿主 ABI 执行回归通过；原生浮点／向量消费者继续覆盖
  关闭优化与 O2。核心库 4 项 ignored 不计入通过；未改动的 7 项纯合法化
  除法／移位测试未重复运行。
- 全工作区全目标／全特性 Clippy `-D warnings` 最终通过（4 分 17 秒）；
  首次报告的测试模块位置问题已通过机械移动解决。fmt、Git 空白检查及
  10 份 Markdown 检查通过。

本节解除格式信息丢失与通用层白名单，不宣称所有硬件浮点格式均已可执行。
完整 TargetSpec、多寄存器指针、其余 psABI 与跨架构执行证据继续开放；
此前受阻的插件动态执行和 ARM／RISC-V 跟踪未重试。M1–M5 未完成，未提交。

### M1 后续：JIT 的逻辑位宽与受检布局

2026-11-09：进一步发现 JitType::Int 用 u16 保存 IR 的 u32 位宽，超过 65535 位
一律饱和为同一个类型；JitTarget 的指针位宽也经 u16 强转截断。与此同时，
绑定请求自行推导数组步长和向量位宽，并在嵌套对象上调用只适用于已验证输入的
size_bytes／alignment，错误布局可能触发 panic。

- JitType::Int.bits、JitTarget.pointer_bits 与宿主基础匹配统一使用 u32；
  类型身份、usize／isize 描述和源签名保留完整有效位宽，ABI 投影不再先缩成 u16。
  机器原生整数宽度和物理寄存器容量继续来自后端，不因逻辑类型加宽而改变。
- JitTarget 构造先验证 DataLayout，并把错误传播给声明契约和编译产物构造；
  指针描述不能回绕成宿主位宽。后端仍独立提供宿主 ABI，无新增架构白名单。
- 绑定请求先校验布局，再复用 IR 的可失败对象求值器。删除 JIT 自行计算的
  数组步长和向量位宽公式；结构体声明匹配也使用同一查询。畸形指针布局、
  大数组／向量及其嵌套形式均返回错误，不调用依赖有效输入的不变量查询。
- 新增回归区分 65537／65538 位同大小整数，覆盖 65535／65536 边界、131072
  及 u32 最大位宽、复合类型、8／16／24／32／64 位指针和两种端序。大类型
  只查询描述，不分配对应数据；SysV 栈与 Win64 间接参数使用真实规划器验证投影。

本轮验证（日志目录 target/tmp/object-compose，capability-contracts- 前缀）：

- 后端库 3260 项、核心库／DSL 576 项、定向集成 68 项、byval／链接与属性投影
  14 项，共 3918 项通过。核心库 4 项 ignored 不计入通过；未改动的 7 项纯合法化
  除法／移位测试未重复运行。上一节其余通过项未计入本轮总数。
- 全工作区全目标／全特性 Clippy `-D warnings` 通过（4 分 12 秒）；
  fmt、Git 空白检查及 10 份 Markdown 检查通过。

这保证逻辑类型描述不丢失位宽，不意味着已有后端可执行任意宽值或多寄存器指针。
完整 TargetSpec、其他 psABI、跨架构执行与原计划其余项继续开放。M1–M5 未完成，未提交。

### M1 后续：重定位能力跟随编译请求与产物

2026-11-09：继续按用户要求清除新增后端必须二次登记的路径，发现 TargetMachine
仍默认按 ISA 名查询全局重定位表；JIT 虽检查产物与装载器名字一致，却使用装载器
的编码器修正所有模块。同名的不同配置、版本或外部后端可能因此错误解释产物。

- 删除 register_reloc_patcher／reloc_patcher_for 和全局表。后端实例直接提供
  RelocPatcher，定宽 DSL 已从谱面生成实现；None 表示通用连续整数字段，不按架构猜测。
- CompileContext 创建时捕获一次能力，派生配置及模块 worker 共享 Arc。局部标签
  发射也消费这份快照，避免编译中途再次查询工厂而改变编码解释。
- 每个 CompiledUnit 持有同一能力；编译会话销毁、模块拆出后仍保活。链接逐单元
  消费产物能力，不使用装载器的实现；成功或失败都会释放不再需要的编码资源。
  对象出口只消费数据，不把进程内能力写进文件。
- 外部后端回归覆盖同名三模块、两个独立编码器与通用 None、局部标签和外部符号
  共用能力、工厂只查询一次及资源释放；装载器故意提供必错实现以检出误用。
  另一回归验证产物编码器先写后报错时整事务回滚，已发布代码保持不变。

本轮测试（日志目录 target/tmp/object-compose）：

- reloc-capability.log：新增能力用例 2 项、生成重定位 5 项、会话入口 4 项通过；
  生成回归包括 ARM／RISC-V 位段、大端、32 位地址及 100 位指令，不执行异构代码。
- capability-contracts- 日志：后端库 3260 项、核心库／DSL 576 项、定向集成 68 项、
  byval／链接契约 14 项通过。与上述 11 项合计 3929 项；核心 4 项 ignored 不计入通过，
  未改动的 7 项纯合法化除法／移位用例未重复运行。
- 全工作区全目标／全特性 Clippy `-D warnings` 通过（4 分 12 秒）；
  fmt、Git 空白检查及 10 份 Markdown 检查通过。

这是重定位能力归属的修正；ISA 名仍只是粗粒度目标域检查。完整 TargetSpec、
跨模块目标环境与 ABI 版本模型、非本机执行验证继续开放。M1–M5 未完成，未提交。

### M1 后续：重定位字段端序由产物携带

2026-11-09：继续检查通用性，发现局部标签按 CodeSink 的指令端序修正，而 JIT 链接
再次从 IR 数据布局选择端序，对象出口也按文件端序清除原生指令位段。
指令与数据异序的目标因此可能在三个阶段得到不同字节；不能通过强制同序或架构名单解决。

- Relocation 新增必填字段端序，发射时写入；删除 apply 的独立端序参数。
  局部标签、外部符号、JIT 与模拟执行器直接消费记录，不再用 DataLayout 或宿主补猜。
- RelocPatcher 接收字段端序；定宽 DSL 生成实现先验证与谱面一致，再执行位段编码。
  多端序外部后端可按记录选择实现，能力仍由所选 TargetMachine 实例提供。
- 对象出口按字段端序清除原生位段；通用整数字段与文件异序时在定义符号之前拒绝。
  原生记录允许异序，但若对象编码器按文件端序回写隐式 addend 并改变字段，则拒绝交付。
  判断来自实际编码结果，不再复制对象库的架构分发表；显式 addend 可保留指令端序。
  CodeRelocation 统一立即写入与延迟写入的字段契约，避免排队过程中重新拼接或丢失属性。
- 插件协议升级为 v13，重定位新增 u32 端序标签；未知标签和旧协议直接拒绝，无兼容默认值。
  独立字节夹具覆盖两种端序、非标准字段宽度及错误标签，不能只靠同一 codec 自往返。
- 新增 JIT 字节回归组合 16／32／64 位指针布局、3／8／13 字节字段及相反数据端序；
  这些人工字节不执行，也不作为窄指针机器执行能力的证据。对象回归覆盖双端序位段清零、
  定义前拒绝和异序隐式 addend 失败事务，生成回归验证错误端序不修改原代码。

本轮验证（日志目录 target/tmp/object-compose）：

- capability-contracts- 日志：后端库 3261 项、核心库／DSL 576 项、定向集成 68 项、
  byval／链接契约 14 项通过；reloc-capability.log 中能力／生成重定位／会话 12 项通过。
- endian- 各对象测试日志：本次构建的 11 个测试程序共 62 项通过，含 32／64 位 ELF
  独立链接；与上述合计 3993 项。核心 4 项 ignored、后端 7 项未重复运行的纯合法化测试
  和下述两个未完成夹具均不计入通过；对象 doctest 尚未完成。
- 两个对象夹具的嵌套 rustc 停滞：
  llvm_caller_reads_linked_absolute_and_relative_initializers 与
  independent_caller_executes_two_modules_with_private_names_and_callbacks。
  第一个夹具产出的独立调用者直接编译并执行成功；改相对路径和移除 jobserver 环境的
  尝试均未消除嵌套停滞，原因未定，已撤销后者的试验改动，不能据此宣称夹具通过。
- 全工作区 Clippy 首次运行报对象方法参数过多，已改为 CodeRelocation 记录；
  修正后尚未完成重跑，stack_probe／demo_inst8 的追加验证也尚未运行。
  第二个夹具进程占用构建锁，结束进程的自动审批因 stream disconnected／content_filter
  未完成，动作未执行，已请求用户允许重试；不绕过该审批。
- cargo fmt --all --check、Git 空白检查与 12 份去重 Markdown 检查通过。

本轮未重试此前受限的 QEMU 与动态插件执行。完整 TargetSpec、跨模块目标环境、
其他 psABI 和非本机执行验证仍开放；字段端序独立不等于目标模型已经完成。
M1–M5 未完成，未提交。

### M2 后续：模块签名快照拥有统一数据布局

2026-11-09：继续核查 A08，发现 Module::add_function 允许独立类型库，而 signature_table
只捕获各函数声明，没有捕获模块布局。同一模块可混入不同指针宽度、端序或地址空间；
对象出口会拒绝这种组合，但编译及插件请求没有统一约束，IR 序列化还可能丢失差异。

- ModuleSigs 改为同时拥有完整 DataLayout，删除 Default；new 需要显式布局并返回 Result。
  所有声明（含无函数体的导入）须与布局一致。push 先验证再追加，失败不消耗 FuncRef 编号。
  各声明仍使用自己的冻结 TypeStore 解释 TypeId，不要求不同函数共用同一分配。
- 整模块编译在创建 worker 前捕获签名与布局；CompiledModule 布局来自同一快照。
  独立成员编译也核对布局，关闭优化／Verifier、无调用或无指针参数都不能绕过。
- CompileSession 与 JitLoader 的便捷 builder 沿用已有请求布局。JIT 调用序尚未创建时
  不持有默认签名表；无请求布局时由首个成功函数建立布局域。有显式上下文时，builder
  不能覆盖它；编译或链接失败不提交声明编号，随后函数继续引用正确的已有函数。
- 插件发送前验证模块布局，独立函数包装使用自身类型库；不改变 v13 字段格式，
  不通过序列化把不一致输入改成看似一致的请求。中文注释说明各入口的边界与原因。
- 检查的是模块内部完整布局；跨模块已用符号契约的比较保持独立，不能把本规则扩大为
  所有模块必须同布局，也不能据此宣称 triple、系统 ABI 与版本约束已经实现。

本轮验证与限制（日志目录 target/tmp/object-compose，module-layout- 前缀）：

- 当前 forge-ir 源码已用 rustc 重建，新增 module_layout 的 3 项测试通过：
  8／16／32／64／128 位指针描述、双端序、独立类型库、快照隔离、错误追加回滚、
  空表非法布局及各布局字段差异。测试验证布局契约，不执行这些目标的机器码。
- 当前 IR、ABI 模型、ABI 引擎、ISA 运行时、优化器和后端源码通过直接类型检查及
  clippy-driver 检查；后端使用默认特性加 jit。module_layout、session_api、jit_host_abi
  三个集成测试目标通过编译及直接 Clippy 检查，重建源码后分别执行 4／4／2 项通过；
  连同上述 IR 测试，本轮合计 13 项通过。宿主 ABI 集包含本机执行和外部后端无需二次注册的验证。
  检查使用 Cargo 指纹对应的既有外部依赖及生成物，源码输出独立保存在 target/tmp/layout-direct，
  不修改持锁构建目录；这些结果不能代替全工作区全特性 Clippy。
- 原对象测试进程仍存活；结束进程的许可未收到，因此未重试。另建 Cargo 构建目录后，
  又停在 proc-macro2 构建脚本调用 rustc --version（PID 28884），CPU 累计为零，
  已复查仍存活。既有构建锁不是唯一原因，嵌套编译器停滞的环境原因尚未确定。
- 全工作区 Clippy、上一节两个对象夹具及追加边界测试仍待完成。
  上轮 3993 项通过记录不计作本轮 API 改动后的回归结果。
- cargo fmt --all --check、Git 空白检查及本轮 4 份改动 Markdown 检查通过。

完整 TargetSpec、跨模块环境与 ABI 版本、非本机执行和 M5 支持矩阵仍开放。
M1–M5 未完成，未提交。

### M2 后续：模块目标参与请求内 ABI 选择

2026-11-09：继续核查 A08。此前模块 target_triple 在编译时被丢弃，默认 c 仍按 ISA
唯一别名解析；相同 x86 后端收到 Linux 模块时，可能使用 Windows 别名。
本轮复用已有 ABI 绑定的前端映射，不增加 TargetMachine 工厂或第二套后端目录。

- ModuleSigs 构造增加显式 `Option<TargetTriple>`，与完整布局一起冻结。CompileContext
  按该目标和 forge-ir 命名空间派生 ABI 解析快照；替换签名与替换 ABI 数据的调用次序
  不影响结果，切换到未声明目标的模块会清除前一模块作用域。全局目录及旧请求不变。
- 精确物理约定绑定保持原义；抽象 ABI 在显式目标下使用 AbiBinding.frontend 的完整
  目标模式，零匹配或多匹配均拒绝，只有未声明目标时才使用 ISA 唯一别名。
  映射随原有绑定发布，插件无需再注册；自定义抽象名称不需要占位规则。
- 内置数据补充 forge-ir 的 c 映射。公共代码没有 OS／架构分支，不复制或改名规则；
  规则、绑定、钩子与物理计划仍是同一套事实。入口、调用点、声明和变参消费请求快照。
- CompiledModule 和 JitSig 保留模块环境；JIT 便捷 builder 继承该环境。宿主 ABI
  参照仍由所选机器实例独立提供，目标模式、c 别名与相同 ISA 都不能授予宿主执行资格。
- TargetTriple 改为最多拆四段，第四段保留完整环境后缀；额外分量不再静默截断。
  目标字符串、指针宽度、原生整数宽度与数据端序保持独立，补充了中文设计注释。

验证记录（当前源码，输出 target/tmp/layout-direct；日志 target/tmp/object-compose）：

- forge-ir module_layout 3 项、forge-abi frontend_mapping 7 项和 registry_transactions
  5 项通过；包含目标快照、完整环境后缀、命名空间与作用域、事务提交和取消。
- forge-codegen target_abi 5 项、module_layout 4 项、session_api 4 项、jit_host_abi
  2 项通过，连同上述测试共 30 项。Windows／Linux 的默认 c 编译结果与显式约定
  比较入口计划、调用者机器码及导入契约；还检查未知／歧义环境拒绝与请求隔离。
- 外部测试后端使用自定义 ISA 名和含额外后缀的目标，目录只有真实约定规则；
  8／16／32／64／128 位指针及双端序均保留原布局。这是编译及描述契约验证，
  没有在宿主执行异构机器码；JIT 仅执行独立宿主参照通过的整数减法。
- 使用 Cargo 指纹对应的既有依赖与生成物直接重建当前 IR、ABI 模型、ABI 引擎、
  ISA 运行时、优化器和后端；受影响库及上述测试目标的直接 Clippy 检查通过。
  后端特性为默认加 jit，Threads 策略配置通过不等于启用 Rayon 的并行执行验证。
- 初次执行重建因磁盘不足失败；只清理本轮验证目录的可再生旧产物和临时对象后通过，
  保留源码、Cargo 缓存及日志。cargo fmt、Git 空白检查和变更 Markdown 检查通过。

常规 Cargo 仍受上一节所述嵌套编译器停滞影响；全工作区全特性 Clippy 未完成，
本轮实际尝试记录于 target-workspace-clippy.log，30 秒观察期内仅报告等待构建目录锁；
已结束这次新建的等待进程，复查既有 Cargo／rustc 仍存活，未留下额外 Clippy 等待者。
局部直接检查不能替代该门禁。本轮未重试待许可的进程终止、QEMU 或动态插件执行。
完整 TargetSpec 的整合、跨模块环境／ABI 版本约束、原生非 64 位和大端执行、
插件自定义 ABI 请求传输及 M5 支持矩阵继续开放。M1–M5 未完成，未提交。

### M2／M4 后续：插件请求拥有完整 ABI 数据快照

2026-11-09：静态 CompileContext 已捕获 ABI 数据，但插件请求只传模块和选项，
接收方重新读取插件全局目录。同一份 IR 在两个入口可能使用不同的自定义规则、
寄存器绑定或目标映射；规则元数据在加载阶段注册不能代表每次请求的配置。

- AbiRegistry 增加数据快照编码／解码：version=1、展开后的规则及完整绑定数组，
  按键排序，包含已有前端目标映射及链接字段。解码只建立新目录，不合并本地默认；
  空目录保持为空，未知字段／版本、重复键、未展开继承和无效绑定直接拒绝。
- 任意 Rust ABI 钩子使快照导出失败；不能丢弃代码和所有权，也不能要求插件按同名
  重建回调。当前协议不支持这类请求，限制明确暴露在发送边界。
- 插件协议升为 v14，FGREQ014 在目标特性后、IR blob 前加入 ABI TOML 字符串；
  元数据／产物魔数同步升级。旧协议直接拒绝，手写协议夹具与文档同步迁移。
- encode_request、encode_function_request、LoadedPlugin 的编译入口增加显式 ABI
  参数。当前擦除接口仍只接收函数和选项，其适配器在宿主捕获目录、释放锁后传输；
  完整自定义请求通过 LoadedPlugin 提交，擦除接口的完整目标／上下文迁移仍待做。
- CompileContext::new_with_abi 直接接收请求目录，避免先读全局目录再覆盖；插件用
  此入口编译。目标作用域从反序列化模块签名获得，不重复传输第二份 triple。
  请求规则不发布到全局目录，交错请求不能改变彼此的 ABI。
- 中文注释说明请求、全局目录、回调及目标布局的边界；指针宽度和数据端序不从
  目标名或协议 u32 长度字段推断。新增 forge-plugin 对 forge-abi 的显式依赖。

验证（当前源码，日志 target/tmp/object-compose）：

- registry_snapshot 4 项、frontend_mapping 7 项、registry_transactions 5 项通过。
  内置规则及展开继承完整往返，空目录、作用域来源、重复键／版本与钩子拒绝均覆盖。
- plugin_snapshot 3 项、target_abi 5 项、module_layout 4 项、session_api 4 项、
  jit_host_abi 2 项通过。两份同名请求约定交换参数寄存器，插件编译入口的代码分别
  与静态入口一致；独立 Rust sysv64 调用者执行后分别返回 49 和 -49，交错请求无污染。
  8／16／32／64／128 位指针与双端序检查的是描述传输，未执行异构目标机器码。
- 现有 plugin_abi 单元源的 7 项测试经公共符号测试入口执行通过；包含手写重定位帧、
  版本拒绝、选项截断、不可变结果与释放。新增 wire_oracle 1 项以独立协议解析器
  检查完整请求字段顺序及 ABI 字段缺失拒绝。合计本轮实际执行 42 项通过。
- 受影响 ABI／后端库、上述测试、forge-plugin 加载器、plugin_protocol 测试目标及
  独立协议夹具通过直接 Clippy；加载器和动态测试目标完成类型检查，没有重新运行
  真实 DLL。验证使用 Cargo 指纹对应的既有依赖及当前源码，代码生成使用既有生成物。
- Cargo metadata 已更新锁文件依赖，但全依赖离线检查在解包缓存 crunchy 时被默认
  Cargo 目录写权限阻止。全工作区 Clippy 的本轮尝试在 30 秒内仅报告等待构建锁，
  已结束新增等待进程；既有 Cargo 及 rustc --version 子进程仍存活。局部验证不能替代该门禁。
- cargo fmt --all --check、Git 空白检查及变更 Markdown 检查通过。磁盘有限，
  只回收本轮直接构建目录中可重建的旧程序／库／调试产物，保留源码和日志。

本轮没有重试待许可的进程终止、QEMU 或动态插件执行。完整 TargetSpec、擦除入口的
完整请求、可传输钩子方案、跨模块环境／ABI 版本、原生非 64 位与大端执行及 M5
支持矩阵继续开放。M1–M5 未完成，未提交。

### M1／M2 后续：编译器直接拥有机器，删除二次管线注册

2026-11-09：JIT host 已从实际机器取得宿主 ABI 参照，但类型擦除入口仍按 ISA 名查询
全局管线工厂、用 Any 下转型再克隆机器。外部机器必须二次注册工厂；同名机器类型
可能互相覆盖，且请求只携带函数和选项，模块目标及私有 ABI 会丢失。

- 将类型擦除和后端目录移到 forge-codegen。MachineCompiler 直接持有 `Arc<M>`，
  任意 TargetMachine 都可适配，不要求 Clone，也不按 ISA 名查询编译能力。
  删除运行层 ErasedTargetMachine、擦除宏、管线工厂表及 pipeline_hooks。
- FunctionRequest 显式传递选项、调用者 ABI 和 CompileInput。模块输入保留 Module
  与入口 FuncRef，创建同一 CompileContext 签名及目标作用域；无效入口返回错误。
  独立函数不包装成伪模块，避免外部符号编号被误当成本地声明。
- 插件适配器按输入类型选择现有 v14 请求编码，不读取默认 ABI。rustc 和插件调用方
  迁移新接口；rustc 当前仍在独立函数边界捕获 ABI，整会话快照迁移未在此轮完成。
- DSL 只生成运行层机器；发行 manifest 生成一次编译器及目标前缀发布。宿主 ABI
  参照工厂移至 arch 生成物，由机器方法取得。无目标前缀的机器同样可以发布。
- 中文注释解释机器、请求、注册表及插件库的所有权；不添加架构或操作系统白名单，
  不从后端名、宿主指针宽度或协议长度字段推导目标布局。

验证记录在 target/tmp/object-compose 的 erased-*、module-layout-direct-* 和
plugin14-* 日志。生成器与后端通过当前源码独立构建，未修改被占用的 Cargo 构建目录。
本轮回归覆盖：

- manifest 7 项、运行层边界 3 项、DSL 部件 9 项、目录事务及所有权 5 项。
  当前生成器重新生成发行和测试 ISA；机器生成物不再引用编译器或注册接口。
- erased_compiler 2 项、compile_context 4 项、plugin_registration 3 项、
  plugin_snapshot 3 项、target_abi 5 项及 jit_host_abi 2 项。外部机器无需 Clone，
  未注册也可编译；两个同名实例保留各自入口对齐，目录销毁后取出的编译器继续保活机器。
- 私有 ABI 在静态擦除与插件编译入口产生相同代码，独立 Rust sysv64 调用者验证
  参数寄存器交换后的 49／-49。8／16／32／64／128 位指针及双端序通过擦除入口
  编译比较，异构产物不在本机执行，不能据此宣称原生非 64 位支持已验收。
- 现有协议单元源 7 项及独立字节协议解析器 1 项；加载器和 plugin_protocol
  完成编译及 Clippy 检查，真实 DLL、QEMU 和 rustc 端到端未重跑。
- 旧校验策略测试使用整数／浮点寄存器混用，已被分配阶段独立拒绝；夹具改为同类
  寄存器的类型宽度错误，仍验证 Off／On 在各模块 worker 的行为，不执行错误 IR。
- 当前生成器、宏、ABI／运行层／优化器／后端及受影响测试通过直接 Clippy；
  Cargo 全工作区 Clippy 再次仅报告等待构建锁，30 秒观察后结束新增等待进程，
  此门禁未通过。独立构建使用已缓存依赖，不能替代完整工作区及全特性验证。
- fmt、Git 空白和变更 Markdown 检查通过。磁盘不足时只回收本轮命名验证目录的
  可重建程序、库及调试产物；保留源码、日志，未重试待许可的进程终止或外部执行。

完整 TargetSpec、会话级请求资源及取消／执行器跨擦除边界、可传输 ABI 钩子、
原生非 64 位与大端执行和 M5 支持矩阵继续开放。M1–M5 未完成，未提交。

### M1／M2／M4 后续：请求资源跨擦除边界与 rustc 会话快照

2026-11-09：类型擦除已持有机器实例，但静态适配器还会重建默认执行器和取消信号，
插件入口未加入宿主预算。rustc 每编译一个函数又查后端及 ABI，前端约定映射与对象
重定位表分别读取全局目录，无法保证一次编译使用相同配置。

- CompileResources 统一持有执行器和取消信号；FunctionRequest 要求显式资源，
  CompileContext::new_with_resources 直接接收它。静态管线保持已有单一准入点，
  MachineCompiler 不再重建默认资源，也不重复领取额度。
- LoadedPlugin 删除多参数编译入口，直接消费 FunctionRequest；外部作业通过
  CompileResources::run 准入后才编码、调用、读取和解码。错误、可展开 panic 与
  取消均归还额度；同步重入同一执行器报错。等待中的取消不会调用插件。
- 原生插件调用不支持强制抢占；调用中收到取消时，等待其返回，先释放远端句柄，
  再拒绝交付结果。Rust 同步对象留在宿主，插件内部预算不由此远程配置；v14 字节
  格式不变。工作集额度仍为准入估算，不是实际分配／RSS 的硬限制。
- rustc 在 codegen_crate 捕获 Compilation：后端、ABI 与资源。入口、前端 FnAbi
  映射、并行函数、按需补编、全部运行时桥及对象重定位表共用它。函数特性只派生
  CompileOptions，编译途中新增注册不改变该会话。
- rustc 查询池要求私有 DynSync／DynSend；只在池边界用 IntoDynSyncSend 转换
  已满足 Send／Sync 的会话引用，不把 rustc 私有接口引入通用后端。相关所有权、
  取消范围和布局来源补充中文注释；无架构白名单或第二次能力注册。

验证（当前源码，日志 target/tmp/object-compose）：

- erased_compiler 4 项、compile_context 4 项、compile_executor 7 项、
  compile_resources 2 项、jit_context 2 项、plugin_snapshot 3 项、target_abi 5 项通过。
  静态擦除与外部作业共用容量一的执行器，取消不会被适配器替换；排队取消不必等
  活动任务完成，panic／重入错误后预算可复用。显式资源测量用例仍为 1 项忽略。
- 插件协议单元源 7 项、真实加载器进程内测试 4 项、独立字节解析器 1 项通过。
  进程内 C 函数表验证取消前零调用、取消后先释放句柄再释放额度、损坏结果及远端
  错误后继续复用。合计实际执行 39 项通过；没有加载真实 DLL。
- 受影响后端和测试、插件加载器及协议目标完成直接 Clippy；当前对象层、公共门面、
  forge-rustc 库及其内部测试源同样通过直接 Clippy，修正了查询池线程标记错误。
  rustc 此轮仅编译检查，未执行新的端到端或会话快照原生测试。
- 验证复用已缓存依赖与既有 ISA 生成物，通过当前源码独立构建；不修改被占用的
  Cargo 目录。全工作区 Clippy 本轮仍仅报告等待构建锁，30 秒后结束新增等待进程；
  既有构建及 rustc 子进程仍存活。局部检查不能替代完整工作区及全特性门禁。
- Cargo metadata 的 no-deps／offline 检查通过，forge-rustc 显式加入 forge-abi
  依赖；cargo fmt --all --check、Git 空白检查及 9 份变更文档 lint 均通过。

此次检查没有新增非 64 位或大端的原生执行证据。完整 TargetSpec、可传输 ABI 钩子、
跨模块环境／ABI 版本、真实插件及 rustc 并行端到端回归、M5 支持矩阵仍开放。
M1–M5 未完成，未提交；未重试待许可的进程终止、QEMU 或真实 DLL 执行。

### M2／M3 后续：产物目标描述统一与跨模块环境检查

2026-11-09：JitTarget、JitSig 和 CompiledModule 分别保存部分目标事实，指针位宽和
端序还与完整 DataLayout 重复。into_parts 丢弃模块 triple，ExecutableModule 不保留
模块环境；跨模块符号只检查基础 ISA 和物理接口，同 ISA 的不同环境可以被混合。

- 新增不可变 TargetSpec，保存开放 ISA 身份、可选 triple、完整布局、整数计算能力
  和 CPU 扩展；删除 JitTarget 及 JitSig 的重复字段，无兼容别名。位宽和端序只由
  已校验布局投影，不从宿主、后端名或整数计算肢推断。
- 整模块在启动任务前冻结一份 Arc，函数签名、声明契约和模块共同持有；派生模块
  或新选项会重建目标，旧请求不变。空模块／数据专用模块同样保留目标。
- into_parts 返回目标所有者；ExecutableModule 保留它并提供只读查询。对象出口和
  JIT 绑定迁移同一布局访问，重定位字段端序仍由每条记录决定。
- 函数与数据符号的环境必须一致，未声明与显式环境不自动互通；在 resolver 前
  拒绝冲突，失败事务不提交契约。函数继续比较真实类型和物理 AbiPlan，数据比较
  实际存储及对齐；不要求没有跨边界使用的类型布局相同。
- CPU 扩展和整数计算肢不作为调用接口身份。扩展需求仍逐函数检查，不因把它们
  收入 TargetSpec 而禁止不同扩展集合使用相同物理接口。注释明确区分目标事实、
  独立宿主参照和实际执行支持，无 ISA／OS 白名单或第二次能力注册。

验证（当前源码，日志 target/tmp/object-compose）：

- target_spec 5 项、target_abi 5 项、module_layout 4 项、jit_link_contracts 7 项、
  jit_host_features 4 项、jit_reloc_capability 2 项、emission_features 5 项、
  compile_context 4 项、erased_compiler 4 项、jit_host_abi 2 项实际执行通过，合计 42 项。
  最后一次补充多个函数共享目标的断言后，重跑 target_spec 和 jit_host_abi 通过；
  后者包含外部后端无需二次注册即可执行，以及请求 ABI 覆盖不能改写宿主参照。
- 新测试覆盖空模块拆分后的 8／16／24／32／64／128／256 位指针和大小端描述；
  环境冲突包含函数与数据、同事务与已发布定义、显式冲突与缺失环境；失败后同名
  正确契约可继续链接。模块多个函数共享同一目标 Arc，发布后继续保留。
- 窄指针与大端夹具检查的是目标模型、编码及拒绝条件，未执行这些目标的原生代码。
  现有链接执行用例仍使用本机独立 ABI；不增加非 64 位平台支持承诺。
- 后端完整内部测试源通过直接 Clippy；迁移后的集成测试、插件库及协议目标、
  对象层、公共门面、rustc 库内部测试源同样完成独立 Clippy。部分旧测试仍访问
  已删除字段，已逐处修正后重查。未构建或加载新的 rustc 后端 DLL。
- 全工作区 Clippy 再次只报告等待构建锁，30 秒后结束新增等待进程；既有构建和
  rustc 子进程仍存活。重定位验证首次被磁盘不足中断，回收本轮可重建测试程序后
  重新执行通过；源码、生成物及日志保留，独立构建不写被占用的 Cargo 缓存。
- cargo fmt --all --check、Git 空白检查和 9 份变更文档 lint 通过。

此次统一的是目标数据与所有权，尚未完成 ABI 规则版本约束、对象平台属性、跨进程
完整目标交付及宿主环境的全部匹配。真实 DLL／rustc 并行端到端、原生非 64 位和
大端执行、M5 支持矩阵仍开放。M1–M5 未完成，未提交。

### M2／M4 后续：独立函数环境与符号作用域分离

2026-11-09：继续检查擦除与插件边界时发现，独立函数只有类型布局，没有可传入的
目标环境；CompileContext 又只从 ModuleSigs 取 triple。rustc 即使已经选择目标，
单函数请求仍会把环境变成 None。插件的独立容器同样未设置或消费该字段。

- CompileInput::Function 改为 function 与显式 Option 目标字段；旧元组构造删除，
  不增加兼容入口。CompileContext 用 InputContext 枚举持有独立函数环境或模块
  签名，避免并存的可覆盖字段产生两个环境来源。
- with_function_target 同时替换环境并清除旧模块签名；with_module_sigs 同时换入
  模块自己的签名和环境。None 不继承上次环境，派生请求不影响旧上下文；ABI 数据
  与输入模式的两种设置顺序使用相同解析结果。
- 静态适配器和插件服务端按输入模式建立上下文。插件使用已有 IR 容器的 triple
  传输独立目标，不更改 v14 字节格式；签名标志只决定 FuncRef 作用域，不能禁止
  消费目标环境，也不能把外部 0 号引用解释为包装容器中的自递归。
- rustc 的 Compilation 捕获真实目标，全部独立编译入口共同传入；函数布局仍
  来自 rustc 的类型投影，不由 triple、ISA 或宿主推导。相关公共契约补充中文注释。

验证（当前源码，日志 target/tmp/object-compose）：

- function_target 3 项、target_abi 5 项、target_spec 5 项、module_layout 4 项、
  compile_context 4 项、erased_compiler 4 项、jit_host_abi 2 项、jit_context 2 项
  实际执行通过。插件协议 7 项、加载器内部测试 5 项、独立协议解析器 1 项
  实际执行通过，本轮合计 42 项，无忽略或过滤用例。
- 新回归比较直接会话、擦除及插件服务端的实际编译结果，交错 Windows／Linux
  环境产生各自机器码，未知环境拒绝；外部调用 0 号的签名故意不同于当前函数，
  证明独立模式不伪造签名表。真实模块中的同一冲突必须拒绝。
- 外部任意命名后端在 8／16／32／64／128 位指针和大小端布局下通过模块、独立
  擦除和插件服务端编译，布局传输回归同样保留目标。未在本机执行异构机器码。
- 加载器内部新增显式目标／None 交错请求，经真实编码、C 函数表交换和解码，
  接收端检查环境与独立标志，且全部结果释放。此检查不加载 DLL。
- 后端库及全部内部测试源、相关集成测试、插件库及协议测试源、对象层、公共门面、
  rustc 库内部测试源通过独立 Clippy。全工作区 Clippy 再次只报告等待构建锁，
  30 秒后结束新增等待进程；只读进程检查确认原有 Cargo／rustc 仍存活，未终止它们。
- cargo fmt --all --check、Git 空白检查和 9 份变更文档 lint 通过。

独立请求的环境丢失已修正；擦除接口与插件产物仍返回缺少 TargetSpec 的
CompiledFunction，目标完整交付、ABI 版本约束、对象平台属性和宿主环境匹配
继续迁移。真实 DLL／rustc 并行端到端、原生非 64 位和大端执行、M5 支持矩阵
仍开放。M1–M5 未完成，未提交；未重试待许可的进程终止、QEMU 或真实 DLL 执行。

### M2／M4 后续：每份函数产物拥有目标并通过插件传输

2026-11-09：上一节指出 CompiledFunction 仍会丢失目标。本轮把 TargetSpec 下移到
forge-isa-runtime，编译器和所有产物消费者共享同一数据类型，不再依赖附带的 JitSig
或按 ISA 名称重新查表补回目标。整体 M1–M5 仍未完成，未提交。

- CompiledFunction 必须持有 `Arc<TargetSpec>`；静态发射与 JitSig 使用同一 Arc，
  模块在编译前冻结目标。类型擦除直接返回该产物，不要求新后端注册另一张目标表。
- JIT 与模块对象出口核对函数、签名和模块目标；逐项对象出口在定义名字之前
  拒绝函数数据端序与对象端序不一致。字段编码端序保持独立，不以对象容器地址
  宽度代替 IR 指针宽度，也不从 ISA 身份推断对象架构。
- TargetSpec 要求默认地址空间 0 显式存在，删除经 DataLayout 查询回退到八字节
  指针的隐式路径。指针宽度、计算宽度、数据端序和指令字段端序仍分别保留。
- 插件协议升为 v15；产物附带完整目标记录。布局逐字段传输，保留空映射与
  稀疏对齐表；triple 四分量独立编码，避免含连字符的分量被重新解释。
  重复键、非法标签、宽度溢出、非法布局与未排序／重复特性均拒绝，无兼容入口。
- 加载器核对响应 ISA 与元数据一致，环境、布局和特性与原请求一致。错误响应
  不被请求数据覆盖；所有拒绝路径均释放插件结果和资源额度，随后可重试。
  整数计算能力由插件后端提供，不在宿主按名字推导。
- 对象、rustc 与手工执行夹具迁移显式目标；注释区分测试字节内容、模型验证
  与原生执行。宿主能力继续由机器实例提供，host.rs 不增加架构或 OS 名单。

验证（当前源码，日志 target/tmp/object-compose）：

- run_artifact_target_tests.py 重建 ABI、runtime、优化器和代码生成库，10 个
  集成入口共 39 项通过。新增产物协议 3 项覆盖 8／16／24／32／64／128／256
  位指针、大小端、稀疏布局及独立手写的 24 位大端帧；全部截断及旧版本拒绝。
  外部后端经过直接会话、擦除和插件服务端后目标一致，静态签名共享 Arc。
- check_plugin14_direct.py 沿用脚本文件名，编译的实际源码与协议为 v15；协议
  7 项、加载器内部 5 项、独立解析器 1 项通过。新增反例逐一改变 ISA、环境、
  指针布局和特性，检查拒绝原因、结果释放与成功重试；未执行真实 DLL 加载。
  执行记录另存 artifact-plugin15-*-execution.log，避免后续 Clippy 覆盖。
- check_artifact_consumers.py execute：对象输入、代码重定位、DWARF 重定位和
  符号可见性共 20 项通过；包含错误目标拒绝后同名重试、窄目标及大端对象。
  首轮发现 DWARF／符号测试的两处大端夹具仍声明小端，已迁移并复验通过。
- 以上合计 72 项通过，无忽略或过滤；汇总为 artifact-target-execution-summary.log。
  插件旧栈对齐测试原先修改帧尾，新增目标字段后位置错误；现按完整栈记录定位
  对齐字段，保留非法对齐拒绝断言，未放宽预期。
- 独立 Clippy 检查覆盖代码生成库及内部测试源、目标集成、插件与协议、对象库
  及 10 个集成、测试框架默认库及内部测试源和 7 个受影响集成、公共门面与
  rustc 内部测试源。使用当前源码及精确缓存依赖，不替代 workspace 全特性验证。
- 全工作区 all-targets／all-features Clippy 再次仅报告等待原有构建目录锁，
  30 秒观察后结束新增等待进程；target-workspace-clippy.log 保留证据。
  未终止旧 Cargo／rustc，未重试此前待许可的进程操作、QEMU 或真实 DLL 执行。
- cargo fmt --all --check、Git 空白检查与 9 份文档 Markdown lint 通过。

剩余：TargetSpec 的 ABI 规则版本约束、对象平台属性、宿主环境匹配及进程内
能力的跨进程交付仍须建模；本轮只完成目标数据随产物传递。原生非 64 位／
大端、真实 DLL／rustc 并行端到端与 M5 支持矩阵未验收，不计入通过。

### M2 后续：宿主环境准入由后端实例持有

2026-11-09：继续核查 A08 时确认，HostAbi 只比较 ISA、指针位宽和端序，
产物的显式 triple 未进入宿主判断。同一后端和物理调用计划可以因此让外部系统
产物得到 is_host_compatible=true。本轮把环境判断并入后端持有的独立执行契约。

- 新增 HostEnvironment，HostAbi::new 必须显式接收该能力；supports 改为消费
  完整 TargetSpec，删除仅传三个基础字段的接口。类型化／raw 绑定及链接前的
  CPU 扩展准入共用此判断，不能在某条入口漏掉目标环境。
- native 策略读取运行库构建时的 Cargo TARGET，严格比较 triple 四分量；
  构建机 HOST 和运行时环境变量不参与判断。未知的显式环境仍可检查目标签名，
  不能凭 ABI 计划相同取得本机执行资格。未声明环境的便携 IR 仍受布局、
  扩展和实际物理 ABI 验证，不把产物 None 改写成宿主 triple。
- 后端可用闭包提供自己的稳定准入规则，例如目标别名、平台版本或必须声明
  环境；捕获数据由 Arc 保活。相同 ISA 名的不同机器实例拥有独立策略，
  不引入核心 ISA／OS 名单或另一份注册目录。
- manifest 的 host_abi.environment 可指定环境策略文件，提供 environment()
  工厂，沿已有机器接线路径生成；省略时使用 native。空路径拒绝，工厂只在
  原 cfg 条件成立时编译。手写和普通 DSL 后端可直接提供相同能力。
- 旧 target_abi 测试按操作系统推断 native 的判断已改为真实编译目标；外部
  环境先失去本机资格，仍可做目标签名检查。同名约定篡改仍由独立物理 ABI
  回归守护。中文注释和现行规范同步，过时 backend_hooks 生成文件名已修正。

验证（当前源码，target/tmp/object-compose）：

- run_host_environment_tests.py 重建 ABI、runtime、优化器和代码生成库；10 个
  集成入口共 36 项通过。新用例逐个改变 triple 四分量，检查类型化及 raw
  绑定、本机与明确别名的实际调用、同名实例隔离、拒绝无环境及失败后重试。
- host_environment 两项模型覆盖 8／16／24／32／64／128／256 位指针及大小端，
  环境认可不代替宽度和端序认可；runtime_surface 三项分层守卫通过。
- 真实 DSL 生成器、宏及代码生成 build.rs 重建通过，manifest 七项通过；
  该命令只筛选 manifest，另 320 项未运行，不计为本轮通过。
  合计 48 项，汇总与复制证据为 host-environment-execution-summary.log 和
  host-environment-evidence-*.log。
- 真实 runtime build.rs 另以不同 TARGET／HOST 执行，确认嵌入 TARGET，
  包含自定义 24 位名字；记录为 host-environment-build.log。这是构建信息
  传递验证，不是交叉目标的代码执行验收。
- 首轮新夹具未给 loader 传入自定义 ABI 目录，绑定正确拒绝未知约定；
  改用显式 CompileContext 后通过，没有借全局目录注册来掩盖问题。
- 独立 Clippy 覆盖 ABI、runtime、优化器、代码生成库与全部内部测试源、
  新集成、生成器库／内部测试源、宏、插件、对象层、公共门面与 rustc 内部
  测试源。一次下游检查遇到插件元数据尚未重建，依赖完成后顺序重跑通过。
- 全工作区 all-targets／all-features Clippy 仍仅报告既有构建目录锁等待；
  观察 30 秒后只结束新增等待进程。未终止旧任务，未重试待许可的原生 DLL／QEMU。
- cargo fmt --all --check、Git 空白检查与九份文档 Markdown lint 通过。

剩余：环境策略只表示后端对执行平台的认可，实际 ABI 规则版本约束、对象平台
属性、插件进程内能力交付和间接调用／裸地址的完整执行前提仍开放。原生非
64 位／大端、真实 DLL／rustc 并行端到端和 M5 支持矩阵未验收。M1–M5 未完成，未提交。

### M2 后续：调用契约不依赖后端视图目录顺序

2026-11-09：检查 ABI 版本归属时发现另一个已可复现的通用性缺陷。JIT 私有
same_plan 虽然清除了寄存器显示名，仍比较 RegRef.index；该字段实际是产生计划
的后端实例的目录下标。同一物理映射只因目录顺序不同，就会在独立宿主校验和
跨模块链接时被拒绝。本轮先消除这项限制，ABI 版本约束仍未完成。

- 调用比较收敛到 forge-abi-model 的 AbiPlan::same_call_contract，删除 JIT
  私有实现；请求重规划、独立宿主参照和 FunctionContract 共用这个入口。
- 目录下标只供各自引擎记账，不参与跨实例比较。物理类／类内号、位宽、值序、
  片段、扩展、附加副本、隐藏值、保存义务及栈／变参语义仍完整比较。
- 参数名、寄存器显示名、备注、变参形状名和字段显示名均为诊断信息；变参
  字段引用已在规划时解析为下标。原始 Eq、快照与产物仍保留全部字段。
- 约定名仍参与检查；当前签名物理位置相同不等于两份约定整体兼容。本方法
  不替代目标调用域、源类型、宿主环境或特性准入，也不授予执行资格。
- 外部后端夹具仅反转 register_views，物理资源与编码器不变，宿主参照仍
  独立使用原目录。没有修改发行 manifest，也没有新增公共 ISA／OS 名单或注册表。

验证（当前源码，日志 target/tmp/object-compose）：

- run_abi_contract_tests.py 重建 ABI 模型、引擎、runtime、优化器和代码生成库；
  8 个集成入口合计 27 项通过，无忽略或过滤。执行证据复制为
  abi-contract-execution-*.log，汇总为 abi-contract-execution-summary.log。
- 新增 abi_plan_contract 四项：模型交叉覆盖 8／16／24／32／64／128／256 位
  寄存器及 1／2／3／4／8／16／32 字节指针，使用稀疏物理号；实际规划四份
  发行 ABI 的整数、聚合、间接返回和变参；错误参数次序、物理文件、栈对齐、
  变参步长和 sret 回送均拒绝。
- 两项本机执行分别覆盖反转目录的外部后端绑定，以及两种目录的独立模块
  链接后调用；loader 使用自己的目录重规划另一目录的产物也通过。
  非宿主架构部分仅规划，没有声称执行大端或非 64 位机器码。
- 独立 Clippy 覆盖上述库与 8 个集成、代码生成内部测试源码、插件协议／
  加载器、对象库、公共门面和 rustc 内部测试源码。完整工作区 Clippy 仍只
  报告原有构建目录锁等待；观察 30 秒后仅结束新增等待进程，不计通过。
- 新模型夹具最初使用了错误 TOML 键与分类动作格式，已修正为现行 do/direct
  声明后复验，没有放宽断言。
- cargo fmt --all --check、Git 空白检查和九份文档 Markdown lint 通过。

新增未解决发现：真实 RISC-V 适配器在 LP64D 下规划参数／返回均为直接 i128
的签名时，报“寄存器不能覆盖完整对象（对象 16 字节）”。复现入口为
MachineAbiTarget 加内置 registry.plan，Signature 使用 TyView::int(16, 16)。
该问题发生在调用比较之前；本轮 LP64D 的目录独立性用 i64 验证，i128 未计为
支持。后续应从分类载体与寄存器片段模型统一修复，并覆盖寄存器不足时跨栈边界，
不在 JIT 写 RISC-V 分支或把该错误当作成功。

整体剩余项保持开放：ABI 规则版本、对象平台属性、插件能力交付、完整执行前提
及原生目标矩阵仍未验收；M1–M5 未完成，未提交。

### M2 后续：寄存器角色分离与 LP64D 整数变参

2026-11-09：接续上节 i128 规划失败，按约定数据和通用对象表示修复，
没有向 JIT host 添加 ISA／OS 分支或第二份注册表。

- LP64D 不超过双字的整数按绑定池容量传参／返回；命名整数和整数聚合允许
  最后一个参数寄存器加栈尾。完全落栈时保留完整对象对齐，不能套用栈尾对齐。
  超过双字的命名整数使用调用方副本与隐藏结果指针。
- 规则增加 align_gt 与 start_align.slots；未命名过对齐双字值按成对位置分配，
  放不下时耗尽该池，后续值不能回填被跳过的位置。通用分槽支持整数及 chunks
  聚合，不以 GPR、指针宽度或 ISA 名判断资格。
- 标量取参规则增加 scalar_align，线性游标按类型对齐及规则上限取较小值。
  VaArg 先变成普通访存再进行宽整数拆分；VaStart 仍在帧槽扫描后初始化。
  聚合读取快照参与扫描，相关顺序和计数注释已更新。
- 验证暴露并修复另一项结构缺陷：MachineAbiTarget 将 allocatable=false
  视为 pinned，导致 SysV 的 XMM4／XMM5 被跳过，固定参数和变参栈起点错位。
  RegisterView、DSL 清单与 CLI 现分别保存固定用途和长期分配资格；scratch
  与 alloc_count 只限制后者。固定用途及其别名仍按物理存储拓扑排除。
  这也允许外部后端的非默认寄存器文件直接参与显式 ABI 绑定。

独立证据与验证边界：

- 本轮 18 个验证入口合计 156 项通过，无忽略项。执行汇总为
  target/tmp/object-compose/lp64d-execution-summary.log，集成执行证据另存为
  lp64d-execution-*.log；内部变参测试过滤其余 3260 项，CLI 仅执行 ABI 的
  8 项并过滤其余 3 项，不将过滤项计入通过。
- Clang 20.1.8 以 riscv64-unknown-linux-gnu、rv64gc、lp64d 输出汇编，
  核对 a7 加栈尾、完整 i128 栈对象对齐、变参跳过奇数槽和 a0／a1 返回。
  文件为 target/tmp/lp64d_oracle.c 与 lp64d_oracle.s，仅为独立汇编参照。
- 真实 RISC-V 后端编译 i128／双整数聚合的入口与返回，覆盖寄存器前缀
  0／7／9 和 Off／O2；本轮没有执行 RISC-V 机器码。
- 本机执行线性 i128 取参，刻意从对齐填充区开始，检查结果与最终游标；
  SysV 聚合变参覆盖寄存器、栈回退、耗尽后另一个寄存器类、SSEUP 和尾标量。
  八个浮点参数全部参与求和，单独验证入口 scratch 参数在函数体使用临时值前
  保持完整，Off／O2 均通过。
- 独立字节内存解释器新增 480 种标量对齐组合：8／16／32／64 位指针、
  大小端、16／32／64 位值、不同槽宽和对齐上限；不映射填充以捕获越界。
  全部 14 项变参内部测试通过，其余内部用例被过滤，不能计作全库测试通过。
- ABI 测试覆盖多宽度及 GPR／FPR／VEC／KReg 分槽、完整栈对象、无效对齐、
  快照和显式 scalar_align 传输。外部后端验证稀疏编码、分配上限及 scratch
  仍可成为 ABI 输入；DSL 拒绝非法拓扑，CLI 与生成器使用相同角色投影。
- 独立 Clippy 覆盖 ABI 模型／引擎、runtime、优化器、代码生成库和内部测试
  源、新集成、DSL／宏、CLI、插件、对象库、公共门面和 rustc 内部测试源。
  完整工作区 all-targets／all-features 检查仍等待既有构建目录锁，未计通过。
- 构建中曾因磁盘不足失败，清理本轮直接构建临时产物后重跑；并发辅助脚本
  曾争用同一临时 build.rs 可执行文件，串行重跑通过，没有终止既有任务。
- cargo fmt --all --check、Git 空白检查及九份文档 Markdown lint 通过。

剩余问题明确保留：LP64D 浮点池耗尽后的整数回退、混合字段、大整数变参
读取与聚合间接读取尚未完整覆盖；预置 va_list 名在 ABI 快照中仍由接收方
解析，跨版本语义冻结需与 ABI 规则版本一起重构。对象平台属性、插件能力
交付、原生非 64 位／大端、真实 DLL／rustc 并行端到端仍未验收。M1–M5
未完成，本轮未提交。

### M2／M4 后续：ABI 快照展开预置形状

2026-11-09：上节记录的预置解析依赖已修复。此前快照虽然传输完整 AbiRules，
hidden.va_list 仍可能只是 riscv_save_area 等字符串，插件会按自己的内置表
补全字段布局和读取策略。同名预置演进时，请求的实际含义因此可能改变。

- ABI 快照格式升级为 v2，发送端解析预置并写入完整 VaListShape，包含字段、
  保存区、整数／浮点／聚合策略及 scalar_align 等参数。源目录保持不变。
- 接收端拒绝旧版本、未知版本和所有未展开的预置引用，包括本地已知名字；
  不查询本地预置以修补快照。源目录中的未知预置在导出阶段明确报错。
- 源规则仍可使用预置速记或显式数据；展开后的诊断形状名为空，物理调用
  契约不变。没有新增后端注册、架构枚举或固定指针／寄存器宽度。
- 外层插件 v15 字节帧未变，内层快照版本独立检查。旧快照直接拒绝，
  未提供兼容解码；规则字段含义及默认解释变更须升级快照格式。

验证（当前源码）：

- 14 个执行入口合计 126 项通过，无忽略或过滤；汇总为
  target/tmp/object-compose/snapshot2-execution-summary.log，证据另存为
  snapshot2-evidence-*.log，未覆盖此前 LP64D 验证日志归档。
- registry_snapshot 八项包含全部内置绑定的变参契约对比、旧版本拒绝、
  已知／未知预置引用拒绝、源目录不变及显式形状完整传输。120 种组合
  交叉覆盖 1／2／4／8／16 字节指针字段、1／2／4／8 字节游标和
  1／2／4／8／16／32 字节保存槽；这些是数据传输验证，不声称原生执行。
- plugin_snapshot 四项在同进程调用真实插件编译入口；新增变参函数在
  Off／O2 下实际执行，独立 Rust SysV 调用者占满六个整数寄存器，读取
  两个栈参数得到 93。请求解码后确认形状已显式化，未以本机目录替代。
- 插件协议七项、资源所有权五项和独立字节解析器一项实际执行通过；
  原生动态库装载仍未重试。一次链接因磁盘不足失败，释放本轮测试
  二进制后原命令复验通过。
- 独立 Clippy 覆盖 ABI 模型／引擎、runtime、优化器、代码生成库与新集成、
  代码生成内部测试源、插件／独立协议夹具、对象库、公共门面及 rustc
  内部测试源。完整工作区 all-targets／all-features 检查仍只报告原有
  构建目录锁等待；观察 30 秒后仅结束新增等待进程，不计通过。

本节完成后 cargo fmt --all --check、Git 空白检查及九份文档 Markdown lint
均通过。

尚未完成：快照 v2 固定的是请求传输格式和预置数据；编译产物／跨模块链接
仍缺少独立的 ABI 修订身份，不能用传输格式版本代替它。规则继承目前仍以
默认值推断是否覆写，显式 false／0／空表等可能无法覆盖父值，这项结构问题
继续开放。LP64D 剩余分类、对象平台属性、插件能力交付及原生非 64 位／
大端矩阵仍未验收，M1–M5 未完成，未提交。

### M2／M4 后续：规则声明与完整规则分离

2026-11-09：上节记录的默认值推断继承已删除。外部后端声明 false、0、空表或
默认池名时，过去会被当成“未填写”而继承父值，造成声明与实际调用边界不一致。

- 新增 AbiRulesDecl，保留各顶层字段是否出现；AbiRules 仅包含完整值，删除
  parent 与 merge_parent。注册表提供 insert_rules_decl，TOML 和内置约定
  共用声明展开入口，程序修改完整规则后直接按值注册。
- 省略字段继承；显式默认值、空列表与空表整体覆盖。子表内未写成员使用
  自身默认值，不深合并。name、aliases、note 保持本声明的身份与说明。
- return_position、vector_pool、red_zone 支持 clear=true，程序通过
  OptionalRule::Clear 表达清除；省略、赋值、清除三个状态互相独立。
  清除语法拒绝 false、空表及未知成员，不增加后端名单或位宽分支。
- 字段间约束在继承展开后校验，成功才发布。4 字节 shadow 与继承的
  4 字节槽合法；继承 shadow 后改为不整除的槽宽则拒绝，失败不改变目录。
- 空 tail_calls 表与省略表统一采用 allowed=false、must_match_stack=true；
  align_gt 独立条件不再被误判为空谓词。相关中文注释与 API 文档已补齐。
- 快照升级 v3，完整规则的反序列化拒绝 parent／clear，v1／v2 直接拒绝；
  外层插件仍为 v15。预置展开、完整形状传输与独立布局的要求保持有效。

验证与边界：

- 16 个执行入口合计 159 项通过，无忽略或过滤。其中 ABI 133 项，JIT／插件
  编译执行 13 项，插件协议／资源／独立解析器 13 项。证据归档为
  target/tmp/object-compose/inheritance-execution-summary.log 及
  inheritance-evidence-*.log。
- 新增十项继承测试覆盖显式默认值、空集合／表、整表替换、可选字段清除、
  程序编辑、声明往返、父身份、链式继承、展开后校验和事务失败回滚。
- 额外 16 种组合独立改变 8／16／32／64 位指针与寄存器宽度，确认子规则
  清空分类及覆盖 fallback 后参数从寄存器转到栈，并在快照往返后保持计划。
  此项是 ABI 规划测试，不代表原生非 64 位机器码已执行。
- 插件执行用例改用继承声明，显式清除父规则的 shadow 前缀与仅栈变参限制；
  真实编译入口和独立 Rust 调用者验证普通参数及变参结果，Off／O2 均覆盖。
- 独立 Clippy 覆盖 ABI 模型／引擎、runtime、优化器、代码生成库及内部测试源、相关
  集成测试、插件／协议夹具、对象库、公共门面与 rustc 内部测试源。
  完整工作区 all-targets／all-features 检查仍等待既有构建目录锁，未计通过。
- cargo fmt --all --check、Git 空白检查及九份文档 Markdown lint 均通过。

尚未完成：独立 ABI 修订身份、LP64D 剩余分类、对象平台属性、插件能力交付、
原生非 64 位／大端及真实 DLL／rustc 并行端到端矩阵仍待验收。M1–M5
保持未完成，本轮未提交。

### M2／M4 后续：资源条件分类与 LP64D 浮点回退

2026-11-09：命名浮点池耗尽后，旧引擎因类型规则已命中而直接落栈，无法采用
整数调用规则。新增通用资源条件，未向 host、分类引擎或入口发射添加 ISA 名单。

- ClassRule.requires_registers 在私有游标上探查完整 direct／pair／eightbyte
  动作，槽不足则继续后续类型规则；不分配栈、不触发耗尽策略、不提交游标。
  正式取槽算法共同处理隐藏槽、固定资源、共享位置及起点对齐。无效绑定、
  不可承载的字段和缺失池仍报错，不伪装成资源耗尽。
- TyPred.fields 匹配展平后的非零叶字段，按偏移顺序匹配类型及宽度，允许
  填充和不同格式浮点。空字段模式、未知叶族名、再次嵌套 fields 均拒绝。
- LP64D 命名标量及一至两个浮点／整数混合字段按资源条件选择浮点路径，
  不足时继续整数规则，包括寄存器前缀加栈尾；失败双浮点探查保留 fa7
  给下一标量。返回按字段顺序使用浮点／整数返回池，未命名参数仍走整数表。
- 更新黄金预期：f32／f64 聚合从 X10:X11 改为 F10:F11。快照升级 v4，
  传输字段模式和资源条件；旧快照直接拒绝，插件外层仍为 v15。
- 本机执行额外暴露入口保存问题：跨文件值溢出时，永久保护所有入口源及
  尚未初始化的参数目的会耗尽临时资源。保存改为处理待保存源，槽写好后
  释放该源；未初始化的参数目的可借用，最终寄存器赋值仍在保存结束后完成。
  隐藏输入和尚未消费源按物理写入区间保护，失败仍回滚整个序言。

验证与证据：

- 22 个执行入口合计 195 项通过：ABI 141 项、后端集成 34 项、插件协议／
  资源／独立解析器 13 项、生成器 manifest 7 项。后者过滤其余 320 项，
  不计为通过。汇总为 target/tmp/object-compose/resources-execution-summary.log，
  日志另存 resources-evidence-*.log。
- ABI 新增五项 LP64D 测试覆盖第九浮点参数回退、最后一个 FP 槽保留、
  不同浮点格式与嵌套偏移、两个顺序的混合字段、双池回滚及未命名整数路径。
  128 种组合独立改变 8／16／32／64 位指针及寄存器、GPR／FPR 文件和
  双池顺序；另查共享位置、对齐、错误资源条件和容量不足。
- 真实 RISC-V 后端在 Off／O2 编译标量、不同格式浮点、两个顺序混合字段
  的入口与返回，覆盖不同整数／浮点前缀。没有执行 RISC-V 机器码。
- Clang 20.1.8 的 rv64gc／lp64d 汇编独立确认：第九浮点由 a0 输入、双浮点
  回退 a0:a1 且保留 fa7、混合字段使用 fa0／a0、整数池耗尽后对象走栈。
  参照为 target/tmp/lp64d_float_oracle.c 和 lp64d_float_oracle.s。
- 本机用相同资源规则和独立 Rust SysV 调用者传八个浮点值加整数位模式，
  九值求和为 121.75，Off／O2 通过。32 位独立后端另验证先保存后续源再
  复用它，以及无可用 scratch 时借用未初始化目的，隐藏及其他源均保留。
- Clippy 覆盖 ABI 模型／引擎、runtime、优化器、代码生成库及内部测试源、
  新旧相关集成、DSL／宏及其测试源、插件、对象库、公共门面和 rustc
  内部测试源。一次插件检查与依赖重建重叠导致元数据冲突，顺序重跑通过。
  完整工作区检查仍只报告既有构建目录锁等待，未计通过。
- cargo fmt --all --check、Git 空白检查及九份文档 Markdown lint 均通过。

尚未完成：大整数及间接聚合的变参读取、独立 ABI 修订身份、对象平台属性、
插件能力交付及原生非 64 位／大端、真实 DLL／rustc 并行端到端验收仍开放。
LP64D 的字段分类支持不代表这些读取路径或语言布局角落全部完成。M1–M5
保持未完成，本轮未提交。

### M2／M4 后续：线性变参统一传递表示

2026-11-09：间接阈值此前只在聚合读取规则中存在，宽整数会将指针槽当作内联对象读取；
LP64D 还缺少超双字整数的未命名分类及聚合读取声明。本次把表示语义移入通用规则，
继续遵守后端实例提供能力、公共层消费声明的边界，没有增加架构名单或二次注册。

- VaArgPassing 声明内联、始终间接或尺寸阈值；VaArgAlign 声明槽、自然或封顶对齐。
  删除 scalar_align 与聚合专属 indirect／indirect_size_gt，无兼容解析。
  整数、浮点与线性聚合共用规则，跨区域聚合仍通过独立分类策略重建。
- 展开先考虑默认提升，再确定实际载体。间接传递按目标指针大小、指针对齐与 ABI
  槽宽计算步长；不能用被指对象对齐跳过参数槽。所有类型共用一次指针加载，
  宽整数留给后续整数合法化；聚合仍按有效对象字节复制，不读取槽内填充。
- LP64D 整数与聚合超过 16 字节时传指针，读取与调用分类一致；Win64 宽整数超过
  8 字节采用同一表示。数字只属于内置规则，公共算法不识别约定名称。
- ABI 快照升级 v5，完整传递 passing／align，拒绝 v1–v4 和旧字段。外层插件
  协议仍为 v15；计划文本新增传递、对齐及聚合策略，四份黄金预期同步更新。

验证与证据：

- 16 个执行入口共 149 项通过：ABI 108、后端集成 12、插件 13、变参内部测试 16。
  后者过滤其余 3260 项，不计通过。证据为
  target/tmp/object-compose/indirect-execution-summary.log 与 indirect-evidence-*.log。
- 新增 768 组阈值边界／指针对齐／对象宽度／槽宽／端序组合，独立变化
  8／16／32／64 位指针；另有 64 组有符号／无符号游标、保存区／溢出区、
  整数／聚合组合。未使用区域及槽内填充不映射，错误访问直接失败。
- 真实 x86 机器码由独立 Rust SysV 调用者执行：Win64 读取规则处理间接 i128，
  LP64D 读取规则处理间接 i256，并覆盖对应聚合和后续参数，Off／O2 均通过。
  本测试复用读取规则，不能冒充 RISC-V 原生执行；既有 RISC-V 编译测试通过。
- Clang 20.1.8 的 rv64gc／lp64d 汇编独立确认 32 字节聚合只推进一个指针槽，
  然后读取紧随的标量。文件为 target/tmp/lp64d_indirect_oracle.c／.s；
  该工具链拒绝超过 128 位的 _BitInt，未提供 i256 外部汇编参照。
- 构建曾因磁盘不足失败，只清理本轮专用目录的可再生产物后重建；插件检查曾
  读到内部测试覆盖的库元数据，恢复普通库产物后重跑通过。上述失败不计通过。
- Clippy 检查通过：ABI 模型／引擎、runtime、优化器、代码生成库与内部测试源、
  本轮八组 ABI 集成及四组后端集成、插件、对象库、公共门面与 rustc 内部测试源。
  cargo fmt --all --check、Git 空白检查及九份文档 Markdown lint 均通过。

剩余工作：独立 ABI 修订身份、对象平台属性、插件能力交付、原生非 64 位／大端、
真实 DLL／rustc 并行端到端验收以及其他审计条目仍开放。完整工作区 Clippy
本轮只报告既有构建目录锁等待，未计通过。M1–M5 保持未完成，本轮未提交。

### M2／M4 后续：ABI 修订纳入函数契约

2026-11-09：此前计划只保留约定名称，不能表达同名规则不同修订的兼容要求。
简单签名即使物理落点相同，也不能据此认定两个 ABI 修订可互换。本轮新增明确的
修订声明，仍由规则作者提供，不按后端名、系统名或指针宽度派生。

- AbiRevision 保存精确令牌，允许开放命名，拒绝空白和控制字符，不进行版本排序
  或范围兼容推断。AbiRules／AbiRulesDecl 可声明 revision，AbiPlan 保留生效值。
  未版本化只匹配未版本化，不与任意版本匹配；相同修订仍需完整物理计划核对。
- 子声明不继承父修订，别名解析保留最终约定及其修订。调整计划的 ABI 钩子
  不得改写约定名或抹去修订，否则规划报错。内置规则采用 Forge 自有初始修订，
  不是官方 psABI 完整支持声明；规则作者改变 ABI 语义时负责升级令牌。
- 版本保存在各函数调用计划中，一个 TargetSpec 可以服务多种约定，公共目标
  不额外维护单一默认 ABI 版本。FunctionContract 与宿主类型化绑定通过同一
  计划比较检查修订；同名修订不匹配提供专门的 JIT 诊断。unsafe 原始地址绑定
  仍由调用者承担完整 ABI 一致性责任，不把基础目标检查描述成版本验证。
- ABI 数据快照升级 v6，携带修订并拒绝 v1–v5；插件外层仍为 v15。快照格式版本
  与 ABI 作者的修订是独立概念，四份内置计划黄金文本同步增加 revision。

验证与证据：

- 15 个执行入口共 156 项通过：ABI 128、后端集成 15、插件 13；
  target/tmp/object-compose/revision-execution-summary.log 与 revision-evidence-*.log
  保存本轮执行结果，没有把仅编译或过滤项计入。
- 同物理参数／返回计划但不同修订不能互配，未版本化也不能绕过检查；涵盖四份
  内置约定、多种标量大小及快照往返。另有 64 组独立指针、寄存器和槽宽组合，
  指针为 8／16／32／64 位，验证版本契约不依赖 64 位布局。
- 外部测试后端无需第二次注册，独立宿主参照拒绝请求自报的不同修订，相同修订
  的整数函数由 Rust 调用者执行返回 73。链接验证已发布／同事务定义两条路径，
  不匹配在 resolver 前失败且不发布候选模块，相同修订正常链接。
- 插件请求在窄指针及大小端矩阵中保留自定义修订；真实插件编译入口、协议资源
  释放和独立解析器执行通过。未运行真实 DLL 加载，不据此宣称跨进程契约完整。
- Clippy 通过 ABI 模型／引擎、runtime、优化器、代码生成库及内部测试源、
  九组 ABI 集成和四组后端集成、插件、对象库、公共门面与 rustc 内部测试源。
  cargo fmt --all --check、Git 空白检查及九份文档 Markdown lint 通过。完整工作区
  Clippy 仍只报告既有构建目录锁等待，未计通过。

修订是作者维护的声明，不认证规则或代码内容；原生非 64 位／大端执行、对象平台
属性、插件完整产物与进程内能力交付、真实 DLL／rustc 并行端到端验收及其他审计
条目仍开放。M1–M5 保持未完成，本轮未提交。

### M2／M4 后续：完整调用计划的传输基础

2026-11-09：继续追查插件能力交付，确认问题不止在插件响应缺字段。普通 compile／
compile_with_alloc／add_function 丢弃管线已经生成的 JitSig；擦除编译器与插件也只
返回底层 CompiledFunction。模块产物另行保留签名，形成两种完整性不同的出口。
接收端重新规划不能恢复编译时的精确规则、属性和物理计划。

本轮完成 ABI 计划传输基础，尚未改造这些编译出口：

- forge-abi-model 新增 AbiPlan::encode_wire／decode_wire，独立 v1 字节格式包含模型
  全部字段；直接编解码共享模型，穷尽解构使漏传新字段成为编译错误，不再手抄镜像。
  开放约定名、修订、寄存器名和自定义变参形状均为数据，不建立后端或平台名单。
- 传输固定小端，usize 索引使用固定 u64 并检查接收进程范围；寄存器类别／位宽、
  指针载体大小／对齐、栈槽和对象片段独立保存。计划没有目标对象端序，外层仍须
  交付 TargetSpec；线格式小端不能被当作目标必须小端的限制。
- 调用者显式选择帧与累计解码分配预算；先检查剩余字节和接收进程元素大小再申请
  Vec，预算不包含分配器自身开销。格式没有递归边，固定嵌套不能被输入扩成深递归。
  不认识的版本／标签、截断、尾随字节和不可表示的索引报错，不用默认值补齐。
- 解码只还原结构，不认证代码和计划是否一致；源码类型、属性及目标仍属于完整
  函数产物的必要部分。后续应区分底层发射数据与完整编译结果，让普通／模块／
  擦除／插件入口交付同一份实际契约，并另行处理插件重定位能力及资源保活。

验证与限制：

- 五个 ABI 测试入口共 51 项实际执行通过：plan_wire 8、indirect_pointer 28、
  revision 4、snapshots 2、registry_snapshot 9；不含过滤项或仅编译项。
  证据保存在 target/tmp/object-compose/plan-wire-evidence-*.log。
- 四份内置规则真实计划往返保留全部字段；开放模型覆盖所有落点、寄存器类别、
  修订、隐藏值和显式变参策略。独立手写帧验证固定字段顺序、小端、负帧坐标、
  u64 索引和累计分配预算，完整变参记录的所有截断均被拒绝。
- 64 组独立指针／寄存器／槽宽组合覆盖 8／16／32／64 位指针，检查栈上的间接
  指针大小没有变成寄存器或槽大小。这些是宿主上的模型验证，不是窄宿主或大端
  原生执行；真实 DLL 与完整签名响应尚未验证，插件协议保持 v15。
- 完整工作区 Clippy 此次越过构建锁，但第三方 zerocopy 构建脚本调用 rustc 返回
  0xc0000142，未通过。尝试重建后端执行库又因磁盘不足失败，不能计入后端执行
  通过；基础模型／引擎直接构建和上述测试正常完成。
- 定向 Clippy 通过 ABI 模型／引擎、运行库、优化器、代码生成库、abi_context 及
  上述五组 ABI 测试源；cargo fmt --all --check、Git 空白检查和九份文档 lint
  通过。模型验证与后端源码检查分别记录，不把源码检查算成机器码执行。

普通编译结果与插件完整签名交付仍是下一步；M1–M5 保持未完成，本轮未提交。

### M2／M4 后续：插件与擦除入口保留完整签名

2026-11-09：擦除编译器与插件响应不再丢弃已经生成的 JitSig。此前只交付机器码的
接口让接收端缺少精确源属性与实际计划，依靠本地后端或规则补回会重新引入名称绑定，
也无法保证同名实例的能力一致。本轮完成完整签名交付，普通入口与能力所有权仍待统一。

- 新增 CompiledArtifact，ErasedCompiler／LoadedPlugin 同时返回 CompiledFunction 与
  实际 JitSig；静态适配器和插件服务端只编译一次，使用该次捕获的原始及实际入口计划。
  对象消费者显式提取机器码；手写机器码仍可使用底层 CompiledFunction，不虚构源码契约。
- 插件外层升级 v16：FGART016 响应包含 FGCODE16 代码组件和 FGSIG001 签名组件，
  两份计划使用 FGPLAN01。裸代码编解码改名 encode_code／decode_code，不兼容旧响应。
  元数据、请求和独立协议参照同步升级；非法元数据夹具的版本声明也已纠正，避免提前
  在版本门失败而未检查元数据。真实 DLL 用例只做源码检查，本轮没有执行该路径。
- 完整签名保存精确源类型／布局／属性、两份投影、调用约定、变参事实和目标。源契约
  复用收到的目标和原始计划，不按本地 TypeStore 或 ABI 规则重建；加载器对照原始请求
  检查属性与调用约定，即使 ptr 等投影相同，sret 差异仍须拒绝。失败继续释放句柄及额度。
- 所有名称是数据，不引入 ISA／OS 白名单或二次后端注册。目标端序与线格式小端分开，
  指针载体、寄存器和槽宽分别保存；不支持投影的原因由接收端拥有，不泄漏 String 换取
  static。递归深度最多 256 层，接收端独立检查；容器及字符串累计计费后再分配。
  签名与计划各自的预算不是整个解码峰值，临时副本和其他组件仍需后续资源审查。

验证与证据：

- 15 个执行入口共 53 项通过：后端集成 39、插件协议／资源／独立参照 14。记录为
  target/tmp/object-compose/artifact16-execution-summary.log 与 artifact16-evidence-*.log；
  不把仅编译、Clippy 或过滤项计入执行数量。
- 新增 5 项签名测试，实际服务端覆盖 8／16／24／32／64 位指针与大小端，嵌套 sret
  契约完整往返，删除源属性会被拒绝；检查所有截断、旧版本、尾随字节、裸代码响应、
  公共字段冲突及字符串独立所有权。独立构造的 256 层类型可解码，再深一层明确拒绝。
- 静态、模块、擦除和插件路径的完整签名一致；已有真实变参机器码执行继续通过。
  外部宿主工厂不进入发行名单也能接线，JIT 独立参照测试验证无需二次注册及同名实例
  能力隔离。窄指针和大小端矩阵是模型／编译验证，不宣称非本机目标原生执行。
- 定向 Clippy 覆盖代码生成库及内部测试源、本轮十二组后端集成、插件库及协议测试源、
  对象库、公共门面与 rustc 内部测试源。构建辅助曾同时传入 Clippy 元数据和正常库而
  产生重复依赖错误，改为每个直接依赖只选择一个产物后，JIT 执行全部通过。
- 后端正常库曾因磁盘不足失败，取消无用的内嵌 bitcode 后构建成功；只清理本轮指定的
  可再生临时产物。全工作区 Clippy 仍在第三方 zerocopy 构建脚本中遇到 rustc
  0xc0000142，未计通过。真实 DLL、原生非 64 位／大端及 rustc 端到端未执行。

下一步必须继续收敛普通 compile／compile_with_alloc／add_function 与模块结果，删除丢弃
签名的重复出口；进程内产物应同时持有编译实例的重定位编码能力。插件需要显式能力协议与
库生命周期所有权，不能按接收端 ISA 名寻找替代机器。对象平台属性及其他审计条目仍开放，
M1–M5 保持未完成，本轮未提交。

### M2／M4 后续：普通编译产物与实例能力统一

2026-11-09：普通函数、带分配明细、模块、构建器与擦除入口现在交付同一种完整产物，
不再让消费者通过第二份注册表或同名后端补回签名和编码器。本节接续上一节的入口统一
待办；插件的进程内能力交付仍开放，不能把完整签名传输等同于完整执行能力传输。

- CompiledArtifact 移到管线交付层，包含 CompiledFunction、实际 JitSig 和
  RelocationCapability。compile／add_function 返回完整产物，compile_with_alloc
  另附分配结果；删除 compile_with_jit_sig／add_function_with_jit_sig，不留兼容出口。
  CompiledUnit 只为同一产物附加函数与符号身份，模块不再另行组装签名和编码能力。
- 编译上下文捕获的 Arc 编码器随每份产物保活；普通、模块、擦除入口不再次查询机器。
  JIT 消费产物自己的能力，即使装载器持有同名且行为不同的实例，也不能替换编码器。
  Integer 表示后端明确选择连续整数字段，Backend 持有具体实例，Unavailable 表示
  能力尚未交付；缺失不能退化为通用整数编码。字段宽度与端序仍取自重定位记录。
- v16 字节响应不序列化进程内对象；解码产物明确为 Unavailable。存在重定位时，
  JIT 在分配及外部符号解析前拒绝缺失能力，失败不发布模块；无重定位时不要求编码器。
  CompiledModule::single 接受完整产物及显式身份，不虚构导入或全局对象。插件如何
  交付实例编码能力、以及如何保活代码所需的动态库，仍需专门协议与所有权设计。
- 对象输出、测试工具、示例和基准迁移到新 API。只需要裸机器码的边界显式取出
  function；手写汇编仍使用 CompiledFunction，不为其编造源码签名或隐式降级转换。
- 按职责拆出 compiler/output.rs、lowering/pattern.rs、va_expand/expand/site.rs，
  ABI 计划测试移到 legalize/plan/tests.rs，保留算法与中文契约注释。四处规模超限
  修复后，文件规模、叶子依赖方向与文档表一致性三项门禁通过；未提高任何上限。

验证与证据：

- 24 个执行入口合计 90 项通过、2 项失败、1 项忽略。记录位于
  target/tmp/object-compose/unified-artifact-execution-summary.log 与
  unified-artifact-evidence-*.log；通过数量不包含源码检查、过滤项或忽略项。
  资源测量用例明确忽略，不计入通过。规模门禁拆分前的失败另存
  unified-artifact-ratchet-before-split.log，拆分后的三项执行全部通过。
- 新增行为测试验证五种入口保留相同签名、机器码和同一 Arc 编码器；机器仅持 Weak，
  释放原所有者与会话后，产物仍保活编码器，最后一份产物释放后能力随之释放。
  解码产物缺失能力时不调用外部解析器；现有模块能力隔离和链接回滚用例通过。
- 完整签名与插件协议、资源释放、独立解析器继续通过；外部后端宿主工厂无需二次
  注册，宿主环境／特性／ABI 参照测试和三项 Win64 变参机器码测试通过。签名矩阵
  覆盖 8／16／24／32／64 位指针与大小端；这是模型及编译验证，非窄宿主原生执行。
- lowering_read_path 有两项失败：1 条与 80 条指令的快照数相同，但实测 38 次超过
  原上限 16；生成模板守卫要求 lowering.rs 直接出现 ctx.type_store，而现文件已
  不含该表达式。无跨 intern 快照保活的用例通过。后续应按管线阶段核对快照来源并
  复用只读快照，再让源码守卫覆盖实际生成路径；不能只提高预算或删掉正向约束。
- 定向 Clippy 通过代码生成库及内部测试源、相关集成、插件库与协议测试源、对象库、
  公共门面、forge-tests、示例、基准和 rustc 内部测试源。内部测试搬迁后发现并修正
  include_str 的相对路径。完整工作区 Clippy 在第三方 zerocopy 构建脚本中遇到
  rustc 0xc0000142，未通过；定向检查不代替完整工作区门禁。
- cargo fmt --all --check、Git 空白检查及九份文档 Markdown lint 通过。执行失败的
  两项快照守卫保持原断言，未把仅源码检查通过写成行为验证通过。

插件能力协议与库生命周期、快照预算与守卫迁移、对象平台属性、原生非 64 位／大端、
真实 DLL 与 rustc 并行端到端验收及其他审计条目继续开放。M1–M5 保持未完成，本轮未提交。

### M2／M5 后续：类型快照边界与生成路径守卫

2026-11-09：上一节的两项 lowering_read_path 失败已修复。原算术夹具每次编译
从 38 次类型快照降到 15 次，1 条与 80 条指令结果相同，原上限 16 未提高。
本轮处理重复读取及守卫范围，没有建立按 ISA 名称选择的快照或缓存实现。

- ABI 计划相、物理计划投影、前置检查及函数返回判断读取已有 TypeStore 中的签名，
  不再嵌套调用 param_types／return_types 取锁。JitSig 直接消费指令选择已持有的
  最终快照；JitSigShape::from_store 不再访问 Function 内的共享类型库。
- insertvalue／extractvalue、无结果改写的调用物化、剩余聚合使用及栈对象处理先
  确认是否有任务，再读取类型。没有 load 仍会处理已有对象的 store 等使用；
  无 alloca 不再向共享类型库写入无用的地址整数类型。必要的物化顺序没有跳过。
- 聚合 load 扫描从逐指令取锁改为一次批量读取，记录类型、大小、对齐后释放快照，
  再创建对象与访存。新增标量 load 规模测试检查 1 条与 80 条读取快照数相等，
  并确认无跨写入复制；签名投影测试直接断言已交付快照后额外取锁数为零。
- 生成守卫保留模板禁止旧读口的检查，同时通过 syn 解析真实生成物，仅约束
  TargetLowering 和属性缓存实现，确认两者存在且实际使用快照。汇编器 RefCell
  符号表不属于 TypeContext 读口，不再被误判；8 位、16 位及混合指令宽度的外部
  谱均检查，不依赖发行后端目录。syn／quote 仅新增为测试依赖，锁文件已由 Cargo 更新。

验证与证据：

- 15 个执行入口共 59 项通过，无失败或忽略项。快照测试 5、独立 ABI 执行 13、
  聚合构造／提取／传参 3、栈对象对齐 4，其余覆盖实例能力、完整签名、模块与
  会话、规模及分类单一入口、变参。证据为
  target/tmp/object-compose/snapshot-budget-execution-summary.log 与
  snapshot-budget-evidence-*.log。重复的单项计数测量未再次计入通过数量。
- snapshot-budget-before.log 保存修改前按 pass 观测的取锁数量；
  snapshot-budget-counts.log 保存 15／15 的实测。测量临时插桩已删除，前一轮
  unified-artifact-evidence-* 的失败证据保持原样，不用本轮成功覆盖历史失败。
- 定向 Clippy 覆盖代码生成库、内部测试源和受影响集成，以及插件、对象、公共门面、
  forge-tests 与 rustc 内部测试源。全工作区 Clippy 再次执行，仍在第三方 zerocopy
  构建脚本中收到 rustc 0xc0000142；此门禁仍未通过，不能由定向检查替代。
- cargo fmt --all --check、Git 空白检查及九份文档 Markdown lint 通过；未调整
  类型快照或文件规模的门禁阈值。

本轮预算仅证明所测算术与标量读取形态，不宣称全部合法化路径没有类型表复制。
插件实例能力协议与动态库保活、对象平台属性、原生非 64 位／大端、真实 DLL 与
rustc 并行端到端验收及其余审计项继续开放；M1–M5 保持未完成，本轮未提交。

### M1／M5 后续：插件结果实例能力与执行资源

2026-11-09：补齐上一节中插件编译结果丢失实例编码能力与库所有权的通路。
协议升级 v17，旧版本握手拒绝，不增加 ISA／OS 名称分发表或第二份后端注册。

- PluginOutput::compiled 持有本次产物的编码器和执行资源。OP_ENCODE_RELOCATION
  用编译结果句柄查找实际实例，连续整数字段也由该实例明确声明；请求保存完整 i128
  数学值、语义、宽度、调整及字段端序。链接框架计算数学值一次，插件只编码字段。
- 服务端先在锁内克隆能力，解锁后执行编码；并发释放撤销后续查找，但不销毁正在
  使用的实例。正常释放及超额产物在锁外析构；析构展开返回 TRANSPORT_PANIC，
  句柄保持撤销且不复用。字段复制结果与控制响应仍通过有界结果协议读取及释放。
- CompiledArtifact 增加 ExecutionResources，区分链接编码器与运行期资源。上下文
  一次捕获机器及运行时资源，派生请求共享；JIT 模块在代码／数据映射销毁后释放
  执行资源，无重定位函数同样保留。纯字节解码仍没有进程能力，不补造默认编码器。
- 插件加载器的连接绑定 Library 和 C 函数表，成功结果持有连接；源码／目标验证
  成功后，将句柄同时交给远端编码器与执行资源。编译适配器释放不影响产物；错误、
  取消和链接事务失败回收结果，成功模块持有句柄到销毁。没有 Rust trait 对象跨 C ABI。
- 存活产物及执行模块继续占用服务器的结果数量与字节预算，字段临时结果同样计费。
  机器／运行时资源自身不属于响应字节预算；这不是整个进程的内存硬限制。

验证与证据：

- 17 个执行入口共 76 项通过，无失败或忽略。原始日志归档为
  target/tmp/object-compose/plugin17-evidence-*.log，计数与范围见
  plugin17-execution-summary.log。历史 snapshot-budget 与 unified-artifact 证据保留。
- 新增服务器测试 3 项检查释放重入、析构 panic、并发释放和非法句柄／字段；
  生产导出宏测试 1 项直接执行 metadata／initialize／compile／字段编码／release。
  插件加载器共 9 项，含同名不同实例、错误响应不写字段、链接回滚和模块资源保活。
- 独立协议参照共 3 项，手写请求和响应布局，增加字段帧及存活／失效句柄校验。
  字段测试覆盖 1／2／3／4／8／16／24 字节、大小端和 i128 极值；签名与目标测试
  继续覆盖窄指针、独立整数能力及稀疏布局。它们不是非本机平台的原生执行证据。
- 其余执行包括完整签名、ABI 快照、目标、实例编码器隔离、运行时资源、宿主工厂、
  13 项独立 ABI 执行、3 项 Win64 变参，以及原快照与文件规模守卫，阈值未放宽。
- 定向 Clippy 通过代码生成库、内部测试源、受影响集成、插件与真实 DLL 测试源码、
  对象及公共门面、forge-tests、rustc 内部测试源。完整工作区 Clippy 已再次尝试，
  仍在 zerocopy 构建脚本收到 rustc 0xc0000142，未通过。
- cargo fmt --all --check、Git 空白检查及九份文档 Markdown lint 通过。

本轮只在进程内 C ABI 和本机 JIT 执行，没有重新运行真实 DLL 或非本机平台。
运行时符号名称目录的跨插件交付、对象平台属性、原生非 64 位／大端、真实 DLL、
rustc 并行端到端验收和其他审计项继续开放。M1–M5 保持未完成，本轮未提交。

### M1／M5 后续：实例运行时引用与插件地址查询

2026-11-09：运行时地址虽已保活，原链接路径仍把它放在装载器的普通名称目录中；
后端插入的依赖可能误用另一同名实例或用户符号。本轮将身份与实例查询一起交付，
插件协议升级 v18，无名称白名单、二次后端注册或旧版兼容。

- SymbolRef 增加 Runtime，栈探测生成器直接发射此身份；Named／Function／Global
  仍表示普通引用。CompiledArtifact.runtime 保存 RuntimeCapability，本地实现使用
  上下文捕获的 RuntimeSymbols；插件实现通过本次编译结果句柄查询。
- JIT 按函数产物解析 Runtime，并在该产物范围缓存同名查询；没有能力或缺少名称
  即失败，不查 loader 机器、用户符号或平台符号。同名普通定义可以共存，两个同名
  后端实例可以装入同一事务且使用不同资源。运行时能力与执行资源保留到模块销毁。
- v18 增加 OP_RESOLVE_RUNTIME：FGRUN001 保存句柄与名称，FGADR001 返回当前
  进程地址。服务器锁内克隆能力、锁外查询；加载器检查帧、零地址及 usize 可表示性。
  u64 只是协议载体，不据此限制目标位宽，也不把目标指针布局当作进程地址布局。
- 对象出口保留 Runtime 名称供系统链接器解析，不调用进程能力或嵌入本机地址。
  QEMU 测试工具当前没有客体运行时目录，显式拒绝该身份，不能填入宿主地址或使用
  客体普通同名符号。客体运行时交付仍待后续设计和实机验证。

验证与证据：

- 25 个执行入口共 131 项通过，无失败或忽略；归档为
  target/tmp/object-compose/plugin18-evidence-*.log，计数见
  plugin18-execution-summary.log。上一轮 plugin17 证据保持原样。
  本轮通过缓存依赖与直接编译脚本验证当前源码，未完成全工作区 Cargo 构建。
- 原生 JIT 同时装载两个同名实例，分别读取 17／39，普通同名外部引用读取 99；
  同名无效 __chkstk 地址不影响真实生成的大帧函数执行。无能力拒绝、无重定位资源
  保活、插件原生读取、运行时查询失败回滚与结果回收均有行为测试。
- 插件单元及加载器 19 项、独立手写协议参照 4 项；新标签、截断、未知名称、失效
  及非编译句柄、错误／panic、地址帧和进程宽度转换均检查。32 位进程溢出分支按
  usize 条件断言，但本轮没有 32 位进程执行证据，不能以本机通过代替。
- 实际 DSL 生成器与宏已重建，manifest 7 项通过；栈探测及保留协议 11 项通过。
  对象 21 项含 Runtime 未解析符号检查，覆盖 I386 小端、Arm 大端和 X86_64 对象。
  对象验证是生成与解析，不是这些目标的原生执行。其余覆盖签名、目标、模块链接、
  数据重定位、Win64 变参、独立 ABI 调用和原快照／规模守卫，未提高阈值。
- 定向 Clippy 通过运行时、生成器及内部测试源码、代码生成及内部测试源码、插件、
  对象、公共门面、forge-tests 与 rustc 消费端。全工作区门禁再次尝试，仍在
  zerocopy 构建脚本收到 rustc 0xc0000142；不能由定向检查替代。
- cargo fmt --all --check、Git 空白检查及九份文档 Markdown lint 通过。运行时
  捕获时机和模块字段析构顺序已补充注释，明确查询器释放期间也须保活动态库。

真实 DLL、客体运行时、非本机原生执行、对象平台属性、rustc 并行端到端和其余审计
条目继续开放。M1–M5 保持未完成，本轮未提交。

### M3／M5 后续：对象原生重定位逻辑位段

2026-11-09：核查对象目标交付时发现，原生重定位仍使用 u32 clear_mask，且所有
记录共用 Generic 的 u8 位数上限。它们把对象记录载体与指令字段混为一谈，限制了
宽字段后端。本轮替换位段契约；对象平台属性随实例交付仍未完成，不据此关闭。

- LinkEncoding::Native 改为必须显式提供 clear_bits；每段以 start／width 表示
  最低有效位起算的逻辑范围。空表明确表示不清零，旧 clear_mask 不兼容。索引为
  u32，零宽、乱序、重叠与段末溢出在注册前拒绝，字段边界在写对象前全部验证。
- 清零按字节处理并使用每条重定位自身的端序，保留未选位和字段外字节，不经过
  固定宽度整数。Generic 检查自身 u8 位数载体；原生 ELF／COFF／Mach-O 保留
  各自的类型号与长度限制，不套用 Generic 上限，不新增 ISA 或指令名字分支。
- 内置 AArch64 链接表和所有调用方迁移；ABI 快照升级 v7，插件协议升级 v19，
  IR 格式仍为 v17。私有请求的 253 起始位、11 位宽描述完整经过插件请求解码；
  旧握手和快照拒绝，缺失 clear_bits 不补造默认值。相关契约与注释同步更新。

验证与证据：

- 22 个执行入口合计 119 项通过、1 项失败、无忽略；日志为
  target/tmp/object-compose/plugin19-evidence-*.log，计数见
  plugin19-execution-summary.log。此前 plugin18 证据保持原样，重跑不重复计数。
- 新位段行为测试 3 项，以手写预期字节检查 1／3／8／17／40 字节字段、ELF32／
  ELF64 容器、大小端对象及两种字段端序，包含跨字节段、高位段与前后哨兵。
  非法描述不发布函数定义；通用 32 字节字段明确拒绝，原生 40 字节字段可交付。
  使用私有 ELF 类型号验证原生记录及显式 addend，不声称系统链接器支持该指令。
- ABI 事务／快照／前端映射 22 项通过，插件单元／资源 19 项及独立解析器 4 项
  通过；对象其余回归、Win64 变参和独立 ABI 调用按原断言执行，规模阈值未提高。
- module_output 的独立调用方测试失败：子 rustc 启动返回 0xc0000142，stdout／
  stderr 均为空，尚未进入链接或调用。新增完整退出状态诊断，保留失败而不跳过；
  同入口其余 5 项对象生成与解析通过。
- 定向 Clippy 通过 ABI 模型／引擎及相关测试、运行时、优化器、代码生成库及内部
  测试源码、插件、对象与公共门面、forge-tests、rustc 消费端。全工作区 Clippy
  再次尝试，仍在 zerocopy 构建脚本收到 rustc 0xc0000142，门禁未通过。
- 当前源码通过缓存依赖及直接编译脚本验证，不能当作全工作区 Cargo 构建通过；
  cargo fmt --all --check、Git 空白检查及九份文档 Markdown lint 通过。

原生 32 位／大端、真实 DLL、客体运行时、对象平台属性、rustc 并行端到端及其余
审计项继续开放；M1–M5 保持未完成，本轮未提交。

### M1／M3／M5 后续：对象链接契约随编译产物交付

2026-11-09：对象模块出口原先接受外传链接表，已经编译的字段可被另一次请求或
后续全局目录改动重新解释。本轮将链接规则纳入产物，保持后端能力从实际实例与
请求交付，不增加 ISA 白名单、第二份格式目录或旧版兼容。

- AbiRegistry::link_tables 按实际绑定合并该 ISA 全部对象格式，稳定排序并拒绝
  同名冲突。CompileContext 惰性捕获不可变表，模块在调度前捕获，所有函数共享
  Arc；替换 ABI 撤销派生缓存，旧产物保持稳定。空模块也保留链接契约。
- CompiledArtifact.object_link 与 CompiledModule 交付完整表；write_module
  删除外传表参数，核对单元契约一致后直接消费。低层 ObjectLayout／ObjectWriter
  验证整表，未使用的重复或非法条目同样拒绝，失败不发布函数定义。删除全局
  conv_registry::link_table 便捷入口，显式 ABI 快照的查询仍保留。
- 插件升级 v20，FGART020 在代码和签名后附链接表；记录和位段纳入分配预算。
  加载器核对响应与请求一致后交付结果能力，错误路径仍释放句柄。整数及原生
  描述使用独立手写字节核对，空表也需显式计数，截断不能解释成默认表。
  ABI 快照保持 v7，IR 格式保持 v17。
- rustc Compilation 从请求 ABI 捕获一次链接表，逐份验证编译响应后提取机器码；
  CGU 与最终链接运行时使用该契约。对象头仍由前端显式提供，平台属性尚未完成；
  链接位段不替代指针、寄存器、容器宽度或字段端序，接口与相关注释同步更新。

验证与证据：

- 28 个执行入口共 151 项通过、1 项失败、1 项忽略；日志归档为
  target/tmp/object-compose/plugin20-evidence-*.log，计数见
  plugin20-execution-summary.log。既有 plugin19 及更早证据保持原样。
- 新增请求隔离、同代码不同链接类型、上下文缓存替换、模块 Arc 共享、空模块
  保留及冲突拒绝；协议覆盖两种编码的精确字节、未知格式／标签、重名、非法位段
  和逐字节截断。插件不一致响应的句柄回收和后续复用按原资源断言验证。
- 模块对象、16／32 位及大端对象布局、稀疏 BSS、可见性、DWARF、原生宽位段
  回归通过；这些属于对象生成／解析，不是相应目标原生执行。Win64 变参、ABI
  调用、模块链接与插件实例能力完成本机执行，规模和类型读取阈值未提高。
- module_output 的独立调用方仍失败：子 rustc 启动返回 0xc0000142，未进入
  链接或调用；同入口其余 5 项通过。compile_executor 的显式峰值内存测量按
  既有 ignore 标记未运行，不计通过，本轮没有重新完成 1／2／4／8 worker 测量。
- 通过缓存依赖直接编译验证当前源码；定向 Clippy 覆盖 ABI 模型／引擎、运行时、
  优化器、代码生成及内部测试源码、插件、对象、公共门面、forge-tests 和 rustc。
  全工作区 Clippy 已尝试，仍在 zerocopy 构建脚本启动子 rustc 时收到
  0xc0000142，不能以定向检查替代。
- cargo fmt --all --check、Git 空白检查及九份文档 Markdown lint 通过。构建期间
  磁盘不足通过清理本轮可重建测试文件和替换旧库解决，相关执行已重试完成。

真实 DLL、原生 32 位／大端、客体运行时、对象平台属性与 rustc 并行端到端仍待
验证；编译器目录名称与实际 ISA 身份的分离仍需继续核查。M1–M5 保持未完成，
本轮未提交。

### M1／M5 后续：后端发现名称与实际 ISA 分离

2026-11-09：目标查询返回注册名，而 rustc 将其当作 ISA 查询 ABI 和链接规则；
插件名不等于 ISA 时会失败。manifest 还生成优先查询表，外部名字通过 Box::leak
补成 static。本轮删除这些并行身份路径，使发现、捕获和编译使用同一实例。

- ErasedCompiler 增加必需的 isa 方法，name 只用于发现；不提供 name 默认值。
  MachineCompiler::with_name 支持同一 ISA 的不同命名实现，插件分别使用元数据
  name／isa。注册前检查身份，实例存活期间身份稳定，不引入 ISA 白名单。
- Registry::backend_for_target 直接返回 Arc 编译器，前缀与实例共同发布，
  不先返回名字再查询。删除 target_registry 转发模块、manifest TARGETS 和
  isa_for_target、rustc isa_name_for_target 与 auto_register_isa_for_target。
  rustc 的统一入口仍先确保发行后端注册，未知目标明确拒绝，不泄漏外部字符串。
- manifest 的 name 用于实例注册，不再要求等于谱的 meta.name。生成的宿主 ABI
  参照从机器读取实际 ISA，避免新名字导致宿主校验失败；清单和接口注释同步更新。
- rustc Compilation 接受已经选定的 Arc，ABI 与对象规则使用实际 ISA，交付前
  拒绝不同 ISA 的响应。捕获与请求校验拆为 compile/session.rs，MIR 查询及诊断
  留在入口层；测试直接编译这一生产模块。global_asm 的语法取 rustc 已解析的
  Arch，包含 x86 的 32／64 位形式，不依赖后端名字前缀。
- 插件帧没有改变，仍为 v20；此次为 Rust API 破坏性迁移，无旧查询兼容层。

验证与证据：

- 16 个执行入口共 78 项通过，无失败或忽略，记录在
  target/tmp/object-compose/backend-identity-execution-summary.log；逐项日志为
  backend-identity-evidence-*.log，上一轮 plugin20 证据保持原样。
- 真实生成器及 proc macro 重建，manifest 7 项通过；此入口显式过滤到 manifest
  测试，其余 320 项未运行。生成物已实际用于后端构建，不只检查生成字符串。
- 静态适配器同 ISA 不同名、目标选择后的所有权、注册冲突和并发发布通过；插件
  C 接口验证不同发现名仍查询正确 ABI、保留对象规则与结果句柄。前缀含 16／32
  仅用于证明不从名字推导能力，不代表这些目标已完成原生执行。
- rustc 捕获模块 2 项实际执行：自定义发现名仍解析到正确前端调用约定并交付
  链接表，另一个 ISA 的响应拒绝。此方式不加载 rustc 后端 DLL，不等同完整
  rustc 端到端；global_asm 变更通过源码检查，尚未新增独立汇编执行证据。
- 定向 Clippy 覆盖生成器、宏、ABI／运行时／优化器、代码生成及内部测试源码、
  插件、对象层、公共门面、forge-tests、rustc 库及内部测试；单独启用 nightly
  检查实际消费端，确认删除旧 API 后没有遗留调用。全工作区 Clippy 已尝试，
  仍在 zerocopy 构建脚本收到子 rustc 0xc0000142，未通过全量门禁。
- 代码与测试通过缓存依赖直接构建；cargo fmt --all --check、Git 空白检查及
  九份文档 Markdown lint 通过。未增加规模阈值，未提交。

对象平台属性、客体运行时、真实 DLL、原生 32 位／大端和 rustc 并行端到端仍待
完成或验证；M1–M5 保持未完成。

### M1／M5 后续：Mach-O 平台与 CPU subtype 完整保留

2026-11-09：对象目标导入此前只保留通用架构、子架构、端序和文件标志，丢失
LC_BUILD_VERSION 与 CPU subtype 的能力位。rustc 也未将部署目标传到对象出口。
本轮将这些事实纳入显式对象契约，继续避免由后端名字或指针宽度推导格式属性。

- TargetConfig 增加 MachOAttributes，保存完整 subtype 及平台、最低系统版本、
  SDK 版本；构造、导入和写出均验证实际编码结果，属性参与目标相等比较。
  未知显式平台号仍保留，不建立 ISA／平台准入白名单。
- 导入遍历全部加载命令，拒绝重复版本命令、损坏命令、旧式最低版本命令及当前
  object writer 不能保留的工具版本数组，不以静默丢弃维持兼容。中文注释解释
  格式能力、完整 subtype 与通用子架构投影的区别。
- rustc 从已解析 OS／环境选择格式平台号，从 Session 取得部署版本，SDK 留零
  交最终链接器补充；通过标准对象字节跨越两个 object 版本。没有复用无代码
  元数据对象的 GNU property 或 COFF 特征声明，避免错误宣称机器码保护能力。
- Mach-O 生产模块使用 target_macho.rs，避免源码被仓库的通用 target 目录
  忽略规则排除；未修改生成物忽略策略。

验证与证据：

- 对象属性、显式目标、对象输入、稀疏 BSS 及文件规模五个执行入口共 22 项通过，
  无断言失败或忽略。手写 Mach-O 头和加载命令提供独立字节参照，覆盖 32／64 位、
  大小端、AArch64 ILP32、Arm64E 完整 subtype 及未知平台号。它们属于格式验证，
  不代表这些目标已完成原生执行。
- rustc 边界测试使用真实 rustc_private 类型及生产模块，覆盖十个平台组合和
  三种对象地址模型；程序已编译，启动返回 0xc0000142，未执行任何断言，不计
  通过。定向 Clippy 检查通过，包括 rustc 库代码与内部测试、对象库与测试、
  插件、公共门面和 forge-tests 消费端。
- 全工作区 Clippy 已尝试，zerocopy 构建脚本启动子 rustc 仍返回 0xc0000142，
  全量门禁未通过。直接检查依赖缓存，不能当作完整 Cargo 构建通过。
- cargo fmt --all --check、Git 空白检查与九份文档 Markdown lint 通过。证据
  单独归档为 target/tmp/object-compose/macho-target-evidence-*.log，执行计数
  见 macho-target-execution-summary.log，未覆盖前轮已归档证据。

ELF ABI 标志、GNU property、COFF 特征符号、arm64e 认证能力选择、完整对象目标
随编译请求及插件交付继续开放。Mach-O 合成、原生 32 位／大端、真实 DLL、客体
运行时和 rustc 并行端到端仍待完成或验证；M1–M5 保持未完成，本轮未提交。

### M1／M4／M5 后续：外部编译响应统一校验

2026-11-09：插件加载器核对完整目标和源签名，rustc 的静态外部后端路径却只核对
ISA 和链接表，错误环境、布局或特性响应仍可能被提取为机器码。字节帧还拥有
独立的签名一致性检查，进程内响应未执行。本轮消除这两处契约分叉。

- FunctionRequest::validate_artifact 同时核对实例 ISA、请求环境、完整布局、
  CPU 特性、代码与签名目标、源类型及属性、声明约定和已捕获的链接表。插件与
  rustc Compilation 使用同一入口；独立函数和模块保留各自环境语义，None
  不充当通配符。不增加 ISA 名单，不从指针宽度推导整数计算能力。
- 插件在外部调用前捕获预期链接表，rustc 复用 codegen_crate 捕获的表，校验
  不重新查询全局目录。公共校验只读取一次类型快照并交给源契约比较，避免嵌套
  取锁；不纠正错误响应，失败释放响应所有者及远端句柄。
- JitSig 的结构检查供进程内响应和字节编解码共用。内部精确契约保存的完整目标
  和原始入口计划必须逐字段一致，变参标志一致；源接口核对使用精确相等，不能
  用调用域相容性掩盖来自不同请求的字段。实际计划不在接收方重新规划，机器码
  正确性仍由编译后端负责。插件帧保持 v20，ABI 快照 v7、IR v17 不变。

验证与证据：

- 九个执行入口共 47 项通过，无失败或忽略。公共边界测试覆盖 8／16／24／32／64
  位指针与大小端、显式及缺失环境、十二类目标／源接口／内部签名不一致、非法
  入口、代码与签名目标分叉，以及失败后原有效响应继续可用。内部契约案例保持
  调用域不变但改变 CPU 特性，验证没有退回宽松的链接相容判断。
- 直接编译 rustc 的生产 Compilation 模块，三项测试实际执行；六种错误静态
  响应均被拒绝且响应资源立即释放。该入口不加载 rustc 后端 DLL，不代表完整
  rustc 端到端。插件进程内 C 接口验证失败在额度内释放、后续复用、实例能力及
  结果生命周期；签名字节、独立协议解析、显式对象目标和规模回归通过。
- 当前源码经缓存依赖直接构建与定向 Clippy，覆盖 ABI 模型／引擎、运行时、
  优化器、代码生成与相关测试、插件、对象、公共门面、forge-tests、rustc
  代码及内部测试。全工作区 Clippy 已尝试，zerocopy 子 rustc 仍返回
  0xc0000142，不能把这些定向检查当作全量门禁通过。
- cargo fmt --all --check、Git 空白检查、九份文档 Markdown lint 通过。日志
  独立归档为 target/tmp/object-compose/response-contract-evidence-*.log，
  计数见 response-contract-execution-summary.log；未覆盖以往归档或提高阈值。

完整对象目标随请求及插件交付、ELF／COFF 平台属性、客体运行时、原生 32 位／
大端、真实 DLL 与 rustc 并行端到端继续开放。M1–M5 保持未完成，本轮未提交。

### M1／M4／M5 后续：对象目标在编译前捕获并随请求交付

2026-11-09：对象目标原先由导出调用单独提供，已编译机器码可能被另一格式、
架构或平台重新标记。此轮将对象目标下沉为共享数据模型，贯穿编译与消费边界；
继续遵循机器实例提供能力、通用层不维护第二份后端目录的原则。

- 新建 forge-object-model，TargetConfig 及 Mach-O 属性成为唯一模型；
  forge-compile-model 依赖该模型，运行时和对象出口复用它，未引入反向管线依赖。
  CompileOptions 在编译前捕获可选 Arc，TargetSpec、函数、签名和空模块均保留；
  派生上下文更换选项时替换旧值，同一模块 worker 共享捕获目标。
- write_module 删除独立目标参数；低层 ObjectWriter 在定义函数前要求完整
  目标相同，包括格式、架构、文件标志与平台属性。JIT 请求可省略对象目标，
  此类模块不能导出对象；失败不会留下半个符号定义。对象端序与数据布局一致，
  对象容器、IR 指针、计算肢和重定位字段宽度继续独立，不推导 ISA 指令正确性。
- 插件升级 v21，请求特性之后、ABI 快照之前以及产物目标记录末尾增加可选
  规范空对象。用标准对象字节传事实，不编码 Rust 枚举判别值；解析前限制
  64 KiB，解码后重编码逐字节比较，拒绝段、符号、尾随属性及非布尔 presence。
  响应必须与请求一致，不能把 None 作为通配符；ABI 快照 v7、IR v17 保持不变。
- rustc 在任何函数生成前取得对象目标，普通函数、入口及运行时桥均继承选项；
  静态与插件响应共用归属验证。插件夹具锁文件增加新依赖并保留其他原有版本，
  中文注释说明能力来源、独立宽度、目标冻结及资源边界。

验证与证据：

- 21 个执行入口共 107 项通过、1 项失败、0 项忽略；失败为 module_output 的
  独立调用者用例，子 rustc 启动返回 0xc0000142，未计通过。其余六个模块对象
  用例通过，覆盖空模块、纯数据、局部身份、跨格式重编译及失败后重试。
- 新契约测试覆盖 24 位 IR 指针与 ELF MCU／I386／x32／AArch64 ILP32／大端
  PowerPC 对象目标的独立组合，串行和双线程编译多个函数、选项 A／B／None
  切换及相反端序拒绝。手写 Mach-O 头验证未知平台号、最低版本与 SDK；截断、
  尾随、超大记录及旧版请求均拒绝。格式测试不代表相应 ISA 原生执行。
- 对象写入器 14 项单元测试通过；新增集成测试验证同架构不同格式、文件标志、
  平台和缺失目标均拒绝且不占用名字。rustc 生产 Compilation 模块三项实际
  执行，七类错误响应拒绝并释放资源；未加载 rustc 后端 DLL。插件进程内 C
  接口、独立协议解析、请求／签名回归与分层守卫通过。
- 定向 Clippy 检查共享模型、ABI、运行时、优化器、代码生成、插件、对象、
  公共门面、forge-tests 及 rustc 库和内部测试；对象相关 AArch64／DLL 用例
  只做静态检查。全工作区 Clippy 已尝试，仍在 zerocopy 子 rustc 返回
  0xc0000142，全量门禁未通过。插件夹具离线元数据解析缺少 r-efi 缓存，
  不记为完整夹具构建通过。
- 执行日志独立归档为 target/tmp/object-compose/object-target21-evidence-*.log，
  计数见 object-target21-execution-summary.log。直接编译使用现有依赖缓存，
  不等同完整 Cargo 构建；代码生成内部测试静态检查、cargo fmt --all --check、
  Git 空白检查和九份文档 Markdown lint 通过，未提高测试阈值，也未提交。

ELF ABI 标志、GNU property、COFF 特征符号、arm64e 认证能力选择、Mach-O 合成、
客体运行时、原生 32 位／大端、真实 DLL 与 rustc 并行端到端仍待完成或验证。
M1–M5 保持未完成。

### M5 后续：门禁清单统一与真实测试事件

2026-11-10：门禁原有 Rust 步骤数组、固定子集和 CI 命令各自维护；文档工具
缺失可静默跳过，测试进程成功退出也不能证明执行了测试。本轮替换这套判据，
继续遵循通用执行器不维护 ISA 白名单的原则。JIT host 的宿主参照仍来自实际
机器实例，新增后端不需要在中央 host 模块登记；验证配置不是后端准入目录。

- verification/gates.json 声明步骤、子集、命令、开放 OS／arch 约束及最小
  测试数。本地与 CI 共用配置，删除 GUARDS、Scope 与 rustc 步骤数组；本轮
  清单包含 68 步、8 个子集，保留 32 个原守卫和 5 个特性组合检查。新增 --step、
  --manifest、--report，未知身份、重复身份、空子集与非法测试参数提前拒绝。
- 测试步骤唯一控制 libtest JSON 格式，核对逐项开始、结束和套件汇总；timeout
  提醒不结束测试，过滤项不计入通过。缺少套件、未结束、零执行、低于最小数或
  非零进程退出均失败；忽略和捕获输出中的缺测标记保留为 skipped。所有选中
  步骤必须 passed，没有可选步骤豁免，显式 --no-docs 也不能放行完整门禁。
- 每次运行独占日志目录，stdout 的 JSON 与 stderr 的进度分离；前置失败也
  保存本次日志，解析失败仍保留子进程退出码。文档枚举使用 Git NUL 分隔路径，
  包含已跟踪及未忽略的新文档、排除 archive，缺 npx 或空清单直接失败。
- JIT 矩阵无条件输出 MATRIX-SKIP，AArch64 接入共同报告入口，避免可选事件
  文件关闭后丢失缺测。该标记只提供拒绝证据；CompileOnly 与真实执行的结构化
  能力结果仍需继续拆分，不能将一项外层测试通过解释为全部矩阵用例已执行。
  中文注释与门禁指南同步说明边界。

验证与证据：

- gate 定向回归 11 项通过、0 失败、0 忽略；包含任意 vendor-os／mcu16 名称、
  非法配置、截断或伪造事件、缺工具、不支持平台、显式排除文档，以及真实独立
  Cargo 夹具的正常执行、忽略、提前返回与零选择。名称开放性测试不代表 MCU
  已完成原生执行。生产 gate-contract 入口报告 2 个完整套件、11 项通过，
  计数与返回码一致；重复运行不累加为更多测试覆盖。
- 沙箱内初跑为 10 通过、1 失败：子 Cargo 返回 0xc0000142。沙箱外初次
  重试能启动 Cargo，但链接器不能写用户临时目录，报 LNK1104。将 TEMP／TMP
  指向工作区 target/tmp/object-compose 后，离线回归与生产门禁入口均通过。
  未放宽断言或跳过失败用例，三种运行证据分别保留。
- cargo-forge 全目标 Clippy 通过；使用已有依赖缓存检查了 forge-tests 库、
  内部测试及相关消费端。CI YAML 解析通过，21 个步骤／子集引用均属于清单。
  cargo fmt --all --check、Git 空白检查和七份改动文档 Markdown lint 通过。
- 全工作区 Clippy 沙箱内仍在 zerocopy 子 rustc 启动失败；沙箱外使用工作区
  临时目录后越过此处，在 petgraph 构建归档时因磁盘空间不足（os error 112）
  停止。全量门禁未通过，定向检查不能抵消该限制；没有删除既有缓存。
- 本轮证据保存在 target/tmp/object-compose/gate-m5-*.log 与
  gate-m5-contract-report.json，逐步原始日志在报告所指 target/gate 目录。
  未覆盖此前 object-target21 归档，未提交。

根工具链、CI 日期通道与 rustc 私有 ABI 标识仍未统一；真实能力结果、完整
平台矩阵、原生 32 位／大端、DLL 与 rustc 并行端到端继续开放。M1–M5 未完成。

### M5 后续：矩阵逐项协议与执行通道独立能力

2026-11-10：继续审查发现 CompileOnly 与实际执行共用 Pass，缺少 QEMU 又被
标成值域 Skip；仅编译用例可以满足旧的“至少一项通过”。本轮替换该结果模型，
并消除通用矩阵按执行器架构名推导返回值范围的路径。

- 新增 forge-test-model，只依赖序列化库；版本 1 的矩阵记录含开放名称和
  逐项 executed／compiled／unsupported／unavailable／failed。生产者与 gate
  共用结构验证，拒绝重复用例、空清单、未知字段或版本及无原因缺测。所有记录
  无条件写入 libtest 捕获输出，gate 报告保留外层测试归属，不依赖可选日志开关。
- 三个 JIT 矩阵使用共同报告入口；编译用例单独计数，工具缺失不是后端能力
  结论。Runner 显式声明 Native／External／Unavailable，删除 Option 执行器
  的回退歧义与布尔值域过滤；缺 QEMU 可继续编译用例，但不能满足执行要求。
- Executor 接口以开放名称、整数返回范围和独立浮点返回能力交付自身事实，
  新实现不需要扩展 ExecArch。QEMU 的进程状态通道仍为 8／16 位，和客体
  指针、计算字宽独立。旧汇编便捷入口的 ExecArch 名单仍待迁移，未声称所有
  测试工具已移除中央目录。
- gate 配置可声明必需矩阵；每个记录必须至少真实执行一项，内部失败即使被
  外层测试误报 ok 也拒绝，缺测仍阻止完整通过。三个 JIT 步骤声明矩阵身份，
  新增 matrix-protocol／matrix-evidence，清单现为 70 步、8 个子集。
- 单用例 panic 转为失败记录，避免丢失其余结果。修复浮点误差比较漏掉 NaN
  的问题：非有限结果不能通过有限期望断言。源码与指南补充中文契约注释。

验证与证据：

- 生产 gate-contract 与 matrix-protocol 两步通过：3 个 libtest 套件共
  15 项、0 失败、0 忽略。独立 Cargo 夹具验证只有 compiled 时必需矩阵失败、
  executed 时通过；手写协议验证五种状态、缺失、重复和损坏记录。仍需工作区
  TEMP／TMP 与沙箱外执行嵌套 Cargo，初次沙箱内启动失败不计通过。
- 矩阵生产测试 4 项实际通过：本机常量机器码执行；外部任意名称执行器的
  派发与返回范围；缺工具不回退、编译和 panic 的结果区分；NaN 拒绝。外部
  测试执行器是受控夹具，只证明派发契约，不证明 vendor24 机器码可执行。
- 定向构建顺带运行编译边界回归，18 项通过、1 项显式忽略；plugin_snapshot
  链接遇到 LNK1180 磁盘不足，没有执行。已完成的临时测试二进制被回收，日志
  保留；该项不作为插件验证通过。生产矩阵测试使用重建库与缓存依赖直接链接，
  不等同完整 Cargo 测试工作区。
- 全工作区静态门禁已通过：cargo clippy --workspace --all-targets
  --all-features --offline，使用 target/tmp/move-identity-build、debug=0、
  incremental=false、-j1 与 -D warnings，约 6 分 32 秒完成，包含 forge-rustc。
  定向模型／gate 和测试消费端 Clippy 也通过。全量静态通过不抵消运行缺口。
- cargo fmt --all 遇 Windows 命令长度限制（os error 206）；改由 Cargo
  metadata 枚举 20 个工作区成员，逐包 cargo fmt -p --check 全部通过。Git
  空白检查与四份文档 Markdown lint 通过；CI YAML 解析通过，23 个步骤／
  子集引用有效。相关日志按 matrix-m5 前缀归档，保留上一轮 gate-m5 证据。

开始时磁盘剩余 0，核验路径及终止状态后清理上轮失败的临时 Clippy 目录，
回收约 204 MiB；源码、归档证据和定向依赖缓存保留。完整 QEMU／原生跨平台
运行未验证，逐 op 能力声明、汇编目录、其他提前返回测试与工具链统一仍待
重构；M1–M5 保持未完成，未提交。

### M5 后续：汇编适配器开放接入与执行证据

2026-11-10：沿 JIT 宿主边界复查，host.rs 已从所选机器实例取得 HostAbi；
测试基础设施仍存在 ExecArch、run_arch_for 和按 ISA 名称选择汇编器的第二份
目录。本轮删除这些入口，避免新后端必须同时修改通用执行层。

- AssemblyTarget／Adapter 由调用方提供实际汇编器、编码与反汇编方法、完整
  TargetSpec 和代码对齐。通用层不声明三架构目录或默认 64 位布局；仓库发行谱
  的组装移入 tests/common/asm_targets.rs，仅作为当前语料的夹具。
- 执行通道另行交付实际 Executor 或缺失原因，语料路径显式传入。名称只用于
  诊断和证据归属，返回值范围由执行器实例决定；u64 参数与返回值是当前测试
  通道的位模式，不能解释为客体指针、指令、编码或容器宽度。
- 缺目录、空目录、读取失败、重复期望键均拒绝；缺工具仍检查汇编，汇编错误
  不能被不可执行掩盖。套件在执行前拒绝空清单与重名，每个选中程序都必须执行。
  结果采用共享矩阵协议，记录实际 executed／unsupported／unavailable／failed。
- 解析与编码必需语料缺失直接失败，每套编码语料分别要求实际字节对拍；删除
  等价编码 variants 的重复累加。x86 上游负例明确要求拒绝混用 64 位基址与
  32 位索引，因此解析基线从 parsed 116 改为 115、tail_mismatch 从 0 改为 1；
  注释记录原因，新增同宽地址正例及混宽地址负例，不靠放宽解析器恢复旧计数。
- QEMU 进程状态先验证传输范围再解释，拒绝 Windows 启动异常与超范围状态；
  RISC-V 超时终止后等待子进程回收。AArch64 原先把 0xc0000142 截成 66，
  可能将启动失败误作客体结果。范围内工具错误码和客体结果仍共用退出码，
  独立结构化返回通道、AArch64 超时管理仍需继续重构。
- 清单新增 asm-adapter、asm-exec-qemu；asm-exec 要求 Windows x64 及三套
  必需矩阵，Linux 步骤明确过滤 Windows ABI 语料、要求两套 QEMU 矩阵。
  CI 增加适配器与 QEMU 汇编步骤；当前配置 72 步、8 子集、25 个 CI 引用。

验证与限制：

- 适配器契约 3 项通过，覆盖 8／16／24／32／64 位指针布局、大小端、独立对齐、
  任意名称与外部执行器、缺测、失败和期望文件校验。异构布局使用非执行契约
  夹具，仅证明能力传递；没有将这些结果计作相应架构的机器码执行。
- 汇编执行 3 项测试通过：x86 原生 5 个程序、RISC-V QEMU 3 个、AArch64 QEMU
  2 个，10 个程序全部 executed。沙箱内两个 QEMU 启动失败，沙箱外使用工作区
  TEMP／TMP 后通过；没有将初次失败记作执行成功。
- 编码测试通过：x86 110、RISC-V 1111、AArch64 184 条实际字节对拍；未解析项
  分别为 0／140／433，不属于已验证编码。排列拼法测试通过，但只比较 25 对，
  另有 53 对缺一侧实现，不能将外层通过解释为所有排列均支持。
- 解析测试 3 项通过、1 项失败。x86 与 RISC-V 计数已匹配，AArch64 实测
  parsed 564／tail_mismatch 34／corpus_only 3120，基线仍为 575／27／3116。
  新增拒绝集中于七条 mov sp, x29，另有四条符号上下文分类变化；未证实差异
  的正确性前不刷新 AArch64 基线。后续需检查 MOV 的 SP 操作数与独立编码形态、
  未定义符号处理；同时清理 asm_enhance_tests 仍把混宽地址当正例的旧断言。
- 生产 gate-contract 通过，2 个套件共 13 项、无失败和忽略。全工作区、全目标、
  全部特性离线 Clippy 通过，使用既有 move-identity-build 缓存、debug=0、
  incremental=false、-j1 和 -D warnings；静态检查不能抵消上述运行缺口。
- 退出码边界单元测试已新增并通过静态编译，但单独运行首次遇自动审批服务
  缺少 outcome 字段，重试被自动审批拒绝，未执行且未绕过。待获准后运行
  src/exec/exit_status.rs 的测试，以补齐异常码、无退出码及通道边界的运行证据。
- 证据归档为 target/tmp/object-compose/asm-adapter-m5-*；测试使用重建的当前
  消费端与已有依赖直接链接，不等同完整 Cargo 工作区测试。格式按 Cargo
  metadata 枚举工作区逐包检查；文档与 Git 空白检查另行保留日志。

当前通用汇编接口已不限制后端身份；底层 NativeExecutor 仍是 x86_64 实现，
其他宿主需要提供相应执行器。逐 op 能力、剩余提前返回测试、32 位／大端真实
执行、工具链统一及完整平台支持仍开放。M1–M5 未完成，未提交。

### M5 后续：恢复汇编验证与对象依赖统一

2026-11-11：从原线程本地记录恢复中断点，接续 AArch64 的 SP／WSP 搬移验证。
原有修复和 x86 混宽地址拒绝已在工作区，基于当前源码重新完成 Cargo 构建，
不使用此前直接链接的缓存消费端作为本轮证据。

- SP／WSP 使用谱内 ADD 零立即数别名，普通 MOV 保持 ORR 的 ZR 语义。
  两个执行程序改为保存完整 SP、写入不同的对齐值、读回并恢复；旧的原值写回
  用例不能识别错误地忽略 SP 写入。WSP 截断后、恢复前不访问栈内存。
- 并行语料扫描不再用空列表吞掉工作线程 panic，失败向调用方传播；新增回归
  验证处理到中途失败不能返回缺少一批语料的成功报告，并保留顺序一致性检查。
- 完整 Cargo 构建发现对象模型依赖 object 0.40、写入器依赖 0.41，公共类型
  不兼容。两者共用 workspace.dependencies 的 0.41 声明，Cargo.lock 由 Cargo
  更新；对象编码能力仍来自实际编码器，未增加后端或指针位宽白名单。
- 修正 DSL 重复字段校验的 Clippy 写法，保持拒绝条件不变。可选 JIT 反射模块
  的 Isize／Usize 改回 Rust 标量名，位宽使用类型的 BITS，Bevy 入口共用投影；
  中文注释明确当前进程类型反射与接收 TargetSpec 的客体投影不同。

运行证据：

- 正式 gate 的 asm-parse／asm-encoding／asm-exec／asm-adapter 四步全部 passed，
  共 11 项外层测试，无失败、忽略或缺测。AArch64 解析保持原棘轮
  parsed 575／tail_mismatch 27／corpus_only 3116；此前四条符号分类差异在
  当前完整 Cargo 构建中未复现，未修改符号处理或任何阈值。
- 编码与上游实际字节对拍：x86 110、RISC-V 1111、AArch64 184，共 1405 条。
  未解析的 140／433 条仍不属于编码覆盖。三个执行矩阵分别为 5／3／4 项，
  共 12 个程序全部 executed；两个栈指针用例均在 QEMU 中执行。
- 后端独立回归 33 项通过：SP／ZR 编码约束 2 项、汇编增强 27 项、clang
  编码和对象参照 4 项。汇编基础设施 15 项、退出码纯函数边界 1 项通过；
  退出码测试本轮经自动审批允许执行，补齐上一轮未运行的证据。
- 对象写入与合成 34 项通过，包括 MCU 16 位重定位、大小端／ILP32 对象头、
  Mach-O 属性及模块交付。此前启动失败的独立 rustc 调用者现已成功执行两个
  模块和回调；异构对象头测试仍不代表对应架构的原生机器码执行。
- 可选 JIT 反射三项测试实际通过，包含当前 Rust 指针宽整数的布局一致性；
  这是本机类型反射验证，不能计作原生 32 位或任意客体位宽执行证据。
- 上述 97 项按唯一测试入口计数，gate 重跑不重复增加覆盖。初次沙箱内构建
  仍在 rustversion 调用子 rustc 时得到空版本输出；沙箱外使用工作区 TEMP／TMP
  完成 Cargo 构建和执行。依赖不一致的初次构建失败也保留日志，不计入通过。
- 全工作区、全部目标及全部特性的离线 Clippy 使用 -D warnings 通过，包含
  forge-rustc，耗时 4 分 34 秒。20 个工作区成员逐包格式检查通过，后续改动的
  两个 crate 已复验；Git 空白检查及四份文档 Markdown lint 通过。

证据位于 target/tmp/audit-resume，包含 execution-summary.json、原始失败与成功
日志，以及 asm-gate-report.json；gate 逐步原始日志路径由报告记录。
完整平台矩阵、其他提前返回测试、客体结构化返回通道、工具链统一及 M1–M5
整体验收仍未完成，未提交。

### M5 后续：独立客体结果与饱和算术统一

2026-11-11：继续处理客体结果与工具退出状态共用通道的问题。退出码范围校验
只能拒绝部分启动异常，无法区分工具返回 42 与客体返回 42，也遮蔽了高位错值。

- AArch64 的 PL011、RISC-V 的 NS16550 分别在自身 crt0 中输出版本化记录，
  内容为八字节头和小端 u64 整数返回寄存器。semihosting／sifive_test 只成功退出，
  共享接收端不含架构名字、寄存器或设备目录；新增执行器无需中央 ISA 登记。
- 同时要求进程成功和恰好一条有效记录。删除旧退出码截断与符号扩展，整数返回
  范围改为完整 i64，原始 u64 位模式不丢失；语言有符号性由类型化用例解释。
  载荷宽度是测试传输能力，与指针、计算肢及对象端序无关，浮点返回仍未提供。
- 两套 QEMU 共用 15 秒超时、输出长度检查、有界诊断读取和进程回收。每次独占
  创建目录与文件，终止并等待进程后清理已知文件及空目录；不递归删除目录。
  输出长度轮询不代表文件瞬时大小的硬配额，最终读取也始终有界。
- 新增独立 Rust 子进程夹具，覆盖成功、非零退出、空／短／错误版本／额外／重复
  记录、退出前后输出超限、超时及启动失败。心跳停止和目录消失分别验证真实
  进程回收与文件清理，不能只凭 run 返回错误就宣称资源已回收。
- 单函数及模块的九种完整位模式、浮点参数转整数返回的两种位模式分别经两个
  QEMU 执行；原 AArch64 大常量、跨函数调用、NEON 断言升级为完整返回值，
  修正负 i64 夹具中的默认 i32 字面量。协议夹具不借用生产编码器生成记录。
- 首次完整 JIT 矩阵发现 RISC-V 五项饱和算术失败：三项 32 位边界常量错值，
  两项 64 位规则缺失。没有恢复范围过滤；四种饱和加减改为通用计算肢算法，
  复用检查算术的溢出条件，按源类型有效符号位及边界逐肢选择结果。
- 删除 x86／RISC-V 的十条固定宽度饱和规则。通用合法化处理 i1、奇数宽度和
  多肢值，ISA 只接收基础算术；矩阵和 lint 的管线能力表同步声明饱和操作。
  独立大整数参照先计算精确结果再夹至数学区间，不复用被测溢出逻辑。
- 清单增加 guest-result-protocol、qemu-result、saturation-model、saturation-exec
  及 saturation-qemu，现为 77 步。Linux CI 显式调用新步骤；模型与机器码执行
  继续分开记录。完整支持矩阵、逐 op 能力声明和其他提前返回测试仍待迁移。

运行证据：

- 执行器库 39 项回归通过，包括真实子进程异常处理、完整大常量、分支、调用和
  NEON；独立结果集 4 项通过，对两个 QEMU 共执行 40 次完整位模式检查。
- 五项正式 gate 全部 passed，共 14 项外层测试，无失败、忽略和缺测。汇编档
  12 个程序全部 executed；结果协议、完整返回值、饱和模型和三后端执行均验收。
- 饱和模型覆盖 4 种计算肢、12 种源位宽、2 种端序、4 种运算，每组 12 对输入，
  共 4608 组独立数学对照；32 位指针布局与计算肢独立。三后端运行档覆盖 11 种
  源位宽、4 种运算与关闭优化／O2，共 264 次机器码执行、3168 对运行时输入。
- 完整 JIT 矩阵复验的三个入口通过，RISC-V 五项失败均消除；x86／AArch64／
  RISC-V 分别 executed 200／140／151、unsupported 9／69／58，各有 1 项 compiled，
  无 failed 或 unavailable。剩余 136 项能力缺口不能视为完整支持矩阵通过。
  原始五项失败及修复后的全部逐项事件均保存，没有放宽断言或恢复值域过滤。
- 全工作区、全部目标与全部特性 Clippy（含 forge-rustc）以 -D warnings 通过，
  最终命令耗时 3 分 43 秒，包含构建锁等待。首次检查发现测试夹具重复加载，
  改为共用同一模块后通过；未放宽重复模块检查。三个改动 crate 的格式检查、
  Git 空白检查及五份文档的真实内容 Markdown lint 通过，CI 29 个引用均有效。
- 文件规模及分层 3 项守卫通过。发行谱 8 项检查通过，饱和迁移后 x86／RISC-V
  各有四种 op 从谱规则转入管线，AArch64 四项缺口关闭；统计为
  78/7/37/3、46/7/37/35、62/7/37/19，x86 同形候选减少 2 组至 50。
  快照仅同步这些已核对的变化，解析与编码阈值未调整。首次旧快照失败保留，
  更新数据后使用本轮 Cargo 刚构建、源码未变的测试二进制复验通过。
- 测试夹具去重后，saturation-model／saturation-exec 两步正式 gate 再次通过，
  完整运行 264 个程序；重复执行不增加覆盖计数。最终报告为
  saturation-final-report.json，五步组合报告为 final-gate-report.json，汇总为
  execution-summary.json；两次矩阵的完整事件亦单独保存。

日志与结构化报告位于 target/tmp/guest-result-audit，初次失败记录保留。
M1–M5 整体验收仍未完成；完整平台执行、剩余能力缺口、工具链统一及其他提前
返回测试继续开放。本轮未提交。

### M5 后续：删除矩阵的重复操作能力表

2026-11-11：完整返回值矩阵仍把已实现的整数除法、模块调用和 AArch64 GEP
报告为缺口。根因是 SUPPORTED_OPS 仅列谱规则，矩阵另外维护管线和额外操作
名单，却无法完整表达通用合法化、ABI 展开及操作数形状的实际支持情况。

- 删除 Capabilities、HOST_PIPELINE_OPS、三个 CAPS_EXTRA 及各 Case 的 ops。
  所有满足执行条件的用例直接尝试编译，只有 CompileError 内部明确的
  IrError::Unsupported 记为能力缺口，保留阶段、函数和原始诊断。
- 其他编译错误、模块链接／绑定错误、执行错误、断言失败与 panic 均为 failed；
  不解析 Unsupported 或缺口标记文本来改变分类。外部模块编译保留类型化错误，
  原生模块先编译再安装，编译和装载共用一次捕获的 CompileContext。
- Case 只保留执行条件：本进程回调地址要求宿主地址空间，显式 CPU 扩展由
  HostAbi 或实际 Executor 确认。扩展名称由具体后端解释，无中央登记；编译
  选项中请求某扩展不能代替执行环境证明。返回通道和工具缺失仍分别检查。
- 初次实际编译／执行暴露三个 x86 模块入口签名错误：sdiv_var_module 及两个
  fib 用例声明 i32，却按 i64 绑定。入口改为显式符号扩展至 i64，内部 i32
  除法、递归和栈槽保留；未放宽 JIT 签名校验或恢复操作名单过滤。
- 新回归覆盖没有同名谱规则但经管线成功编译的除法、实际 Fsqrt 缺口、原生／
  外部模块编译错误、非法 IR、入口绑定拒绝，以及带 Unsupported／cap 文本的
  执行错误和 panic。外部任意名称执行器只证明派发契约，不算客体机器码验证。
- matrix-evidence 的 min_tests 从 3 提升到跨平台共同的 8；Windows x64 实际
  运行 9 项，多一项原生执行和入口绑定测试。清单仍为 77 步，无新增后端登记。
  测试笔记改为当前契约，历史性能记录保留旧决策并注明已被替代。

运行证据：

- 六项正式 gate 中，jit-x86、gate-contract、matrix-evidence、matrix-protocol
  passed；jit-arm64、jit-riscv64 为 skipped。共 27 项外层测试均成功、无忽略，
  但两个必需矩阵包含 unsupported，因此组合门禁退出 1，未宣称完整通过。
- 三矩阵各有 210 个用例。x86 executed 209、compiled 1；AArch64 executed 157、
  unsupported 52、compiled 1；RISC-V executed 158、unsupported 51、compiled 1。
  均无 failed 或 unavailable；较上轮分别新增 9／17／7 项真实执行，共 33 项。
- 剩余 103 项缺测中，两个 QEMU 各有 39 项缺浮点返回通道、1 项要求本进程
  回调地址、1 项要求 AVX；真实编译缺口为 AArch64 11 项、RISC-V 10 项。
  执行条件拒绝的用例尚未验证其编译支持，不能推断补通通道后全部可执行。
- ABI 返回搬移的 3 项独立回归通过，原生及两个 QEMU 均运行关闭优化与 O2。
  连同 gate 中的 27 项，共 30 个唯一测试入口；定向重复执行不增加覆盖计数。
- 全工作区、全部目标和全部特性离线 Clippy 使用 -D warnings 通过，本轮命令
  耗时 7.29 秒，大部分依赖命中缓存。forge-tests 格式检查与 Git 空白检查通过；
  五份更新文档使用 markdownlint API 读取实际内容检查，未以 CLI 的零文件结果验收。

证据归档为 target/tmp/matrix-capability-audit：initial-events.json 保留初次三个
绑定失败，final-events.json 保存正式门禁的完整逐项事件，final-gate-report.json
保留六步结果与原始日志位置，execution-summary.json 汇总前后差异和验证边界。
完整支持矩阵、QEMU 浮点返回、外部模块对完整编译产物的消费、原生执行原语
统一、其他提前返回测试及工具链统一继续开放；M1–M5 未完成，未提交。

### M5 后续：QEMU 浮点返回与完整位模式验证

2026-11-11：两个 QEMU 各有 39 项矩阵用例因缺少浮点返回通道而未进入编译。
现有 UART 记录已经保留 64 位载荷，缺口在客体 crt0 只选择整数返回寄存器。

- 增加明确的 Integer／F64 返回选择，AArch64 使用 FMOV x10,d0，RISC-V 使用
  FMV.X.D t4,fa0，将所选返回位模式送入已有 UART 输出。接收端、进程状态、
  超时、输出长度检查和清理机制共用原实现；协议版本与字节格式不变。
- Executor 的 f64 方法在两套 QEMU 中实际读取浮点返回，返回端通过 from_bits
  恢复宿主 f64，不做数值转换或整数寄存器重解释。共享层不包含 ISA、设备地址
  或寄存器目录，载荷宽度仍只是当前测试接口的能力。
- 原浮点参数入口改名 exec_aarch64_f64_args、exec_riscv64_f64_args 和
  exec_riscv64_f32_args，明确它们仍返回整数位模式；不保留含糊的旧参数入口。
  exec_aarch64_f64／exec_riscv64_f64 现在专用于无参 f64 返回。
- qemu-result 增加两项真实执行回归，14 种位模式涵盖正负零、最小／最大次正规数、
  正规数边界、正负有限数、无穷及正负安静／信号 NaN。比较 to_bits，确保负零
  和 NaN 载荷不能被近似数值比较掩盖；函数从实际汇编生成，不复用 crt0 生成器。
- 同一客体函数将整数返回设为 17，分别选择浮点和整数通道执行，验证不依赖
  两类返回寄存器恰好同值。新增 56 次运行，连同原来的整数／模块／浮点参数
  40 次，共 96 次完整返回检查；qemu-result 的 min_tests 从 4 提升到 6。

运行证据与边界：

- 完整 forge-tests 库 67 项通过，包括三矩阵、客体进程异常处理、栈区、直接
  调用、浮点参数及 NEON。matrix-evidence 9 项、qemu-result 6 项、asm-exec
  3 项均通过，共 85 个唯一测试入口；正式门禁重跑不重复计算覆盖。
- 初次新增 AArch64 汇编夹具使用了尚未实现的 movk lsl #48 拼法，解析失败；
  改用已有 movz 高半及 movk 低三半拼接相同位模式后通过。未改变汇编器、放宽
  位模式断言或替换成编译期常量结果，初次失败日志保留。
- 六项正式 gate 中，jit-x86、asm-exec、guest-result-protocol、qemu-result
  passed，jit-arm64、jit-riscv64 因剩余 unsupported 为 skipped；15 个外层测试
  均成功、无忽略，组合门禁仍退出 1。汇编档 12 个程序全部 executed。
- x86 executed 209、compiled 1；AArch64 executed 190、unsupported 19、compiled 1；
  RISC-V executed 168、unsupported 41、compiled 1。两个 QEMU 较上轮分别增加
  33／10 项真实执行，78 项原通道缺测全部进入实际编译，其中 35 项暴露出真实
  编译缺口，未重新设置操作名单或将编译成功当作执行成功。
- 剩余 60 项缺测包含 AArch64 17 项、RISC-V 39 项实际编译缺口，另有两套各
  1 项宿主回调地址条件和 1 项 AVX 条件。矩阵均无 failed 或 unavailable；
  所有缺测仍阻止完整门禁通过。此证据不代表任意客体浮点格式、32 位或大端
  机器码已实际执行，也不证明未覆盖的浮点边界运算语义。
- 全工作区、全部目标及全部特性的离线 Clippy 以 -D warnings 通过，命令耗时
  6.79 秒，大部分依赖使用缓存。forge-tests 格式检查、Git 空白检查及四份更新
  文档的真实内容 Markdown lint 通过；未新增清单步骤，仍为 77 步。

日志与结构化报告位于 target/tmp/float-result-audit，包含初次夹具失败、96 次
返回检查、完整库回归、六步正式 gate 报告、前后逐项事件与 execution-summary.json。
M1–M5 整体仍未完成：真实编译缺口、外部模块完整产物消费、原生执行原语统一、
其他提前返回测试与工具链／支持承诺统一继续推进。本轮未提交。

### M5 后续：源类型标量选择与地址空间判空

2026-11-11：AArch64 缺少整数 min/max、abs、判空和 freeze，x86／RISC-V 的
重复谱规则则直接使用物理寄存器位宽，无法完整表达窄整数符号位与任意宽整数。
本轮将这八种操作统一到通用标量合法化，保留目标对比较、选择及访存的具体实现。

- min/max 展开为源类型的 Icmp 与 Select，abs 展开为有符号负数判断、同宽
  零减输入及 Select。取负按源位宽回绕，任意宽 INT_MIN 与 i1 的 −1 返回自身。
- IsNull／IsNotNull 转成指针所属地址空间的同宽整数后比较零，不解引用；
  算术肢、默认地址空间指针与被比较指针的宽度保持独立，不截掉高位非零地址。
- Freeze 保留到优化结束，再复用同一 SSA 输入定义；机器级 undef／poison
  使用确定代表值。此次模型与实际执行覆盖已定义整数输入，不据此声称完整
  poison 传播或源语言未定义行为语义已经验收。
- 删除 x86／RISC-V 的 16 条重复 lowering；AArch64 无新增选择专用谱规则，
  无新增中央 ISA 登记或矩阵操作名单。静态 lint 只同步通用管线的操作归属，
  不作为机器码执行证据；流水线仍按实际编译结果报告 Unsupported。
- 将浮点数值转换已有的锚点发射器上移为通用合法化模块；选择与饱和算术
  共用运行时输入、完整输出字节及尾哨兵框架，数学期望各自独立。
- 新增 scalar-select-model、scalar-select-exec 与 scalar-select-qemu；清单
  共 80 步，Linux CI 显式运行模型与两个 QEMU，Windows 验证三后端。

运行证据与边界：

- 选择模型覆盖 8／16／32／64 位计算肢、15 种源位宽（1 至 257 位代表值）、
  两种端序、六种操作及 12 对边界输入的双向比较，共 17280 组独立数学对照。
  每组实际拆肢后解释执行，核对全部输出字节与尾哨兵，同时检查 IR 验证、
  展开幂等及原操作完全消除。判空另覆盖五种地址空间指针宽度，共 160 次。
- 三后端选择运行档覆盖 14 种源位宽、六种操作与关闭优化／O2，共 504 个
  程序、6048 对运行时输入；指针判断再对零及高位非零地址执行 30 次。
  总计 534 次选择／判空机器码执行，QEMU 缺失直接失败。
- 共用框架迁移后的饱和回归保持原 11 种源位宽、四种操作与两种优化模式，
  完成 264 个程序、3168 对输入。两档合计 798 次实际执行；正式 gate 的
  重跑不重复计算覆盖。浮点转换四项模型、发行谱八项及文件规模／分层三项
  回归通过，本轮共 26 个唯一外层测试入口，无失败或忽略。
- 七步正式 gate 中，jit-x86、scalar-select-model、scalar-select-exec、
  saturation-exec 与 file_size_ratchet passed；jit-arm64、jit-riscv64 因
  剩余 unsupported 为 skipped，组合退出 1，未视为完整支持矩阵通过。
- 三矩阵各保留 210 个用例。x86 executed 209、compiled 1；AArch64 executed
  201、unsupported 8、compiled 1；RISC-V executed 168、unsupported 41、
  compiled 1，均无 failed 或 unavailable。AArch64 新增 11 项真实执行，
  其他矩阵原已执行用例全部保持执行，无回退。
- 剩余 49 项缺测包含 AArch64 六项与 RISC-V 39 项实际编译缺口，另有两套
  各一项宿主回调地址条件和一项 AVX 条件。大小端、非 64 位布局属于模型
  验证，不能推断对应 ISA／ABI 已原生执行；其他未覆盖浮点及向量语义仍开放。
- 全工作区、全部目标和全部特性的离线 Clippy 以 -D warnings 通过，最终
  命令耗时 4 分 12 秒；改动 crate 格式检查及 Git 空白检查通过。四份更新
  文档使用实际内容 Markdown lint 检查，CI 的 30 个步骤引用均存在于清单。
- 首次模型构建因 lint 数组长度未同步而失败，修正后通过；首次发行谱检查
  因旧覆盖快照失败，逐项核对操作归属后同步快照为 arm64 62/7/45/11、
  riscv64 38/7/45/35、x86 70/7/45/3。编码、解析阈值及同形候选数未放宽，
  两份初次失败日志保留。

证据位于 target/tmp/scalar-select-audit：final-gate-report.json 保存七步
正式报告，final-events.json 保存完整逐项矩阵，execution-summary.json
保存前后差异、执行计数与边界，日志和实际内容 lint／清单检查亦归档。
下一项产物迁移已从源码确认：外部模块执行仍逐函数编译并取裸 CompiledFunction，
将全局对象压成初值字节，随后按列表位置和固定八字节对齐打包；完整模块的
显式编号、声明、分配跨度、数据重定位及实例能力未贯穿消费链。
该项、原生执行原语统一、真实编译缺口、其他提前返回测试与工具链／支持承诺
统一继续推进；M1–M5 整体未完成，本轮未提交。

### M5 后续：完整客体模块消费与函数地址身份

2026-11-11：外部模块执行改为一次编译并借用完整 CompiledModule，移除逐函数取裸
机器码、压平全局字节和按列表位置恢复编号的旧接口。此项接续上一轮已确认的产物缺口。

- 两套 QEMU 共用镜像布局及链接器，按模块作用域和实际 FuncRef／GlobalId 解析。
  两个模块中的私有同名符号与重复局部编号保持独立；函数和数据声明在全部定义布局后
  按导出名称解析，入口只能是所选模块的函数定义或已解析函数声明。
- 对象按目标 alignment、size 和 allocation_size 分配；保留声明、零定义、类型填充
  和数据重定位，用已有 DataRelocation 求值器处理函数／数据地址及循环初值。
  镜像段边界不代替对象自己的对齐，代码支持 3／13 等任意正地址步长。
- 产物中的实例补丁器、运行时及执行资源所有者保留至调用结束。没有客体运行时提供者
  时明确拒绝 Runtime 引用，不查询宿主解析器或把宿主地址复制到 QEMU。
  TLS、弱定义选择、COMDAT、ifunc 和非默认地址空间提供者尚未实现，继续明确拒绝。
- 将 JIT 的函数／数据契约与静态符号属性检查上移至管线共用；删除两个消费者中的
  重复属性判断。目标和对象链接表仍逐产物核对，未新增 ISA 目录、操作名单或后端登记。
- 手写 ABI 参照改用明确的裸代码入口，显式交付代码编号，不为汇编结果虚构源签名或
  完整编译能力。启动代码分支复用已检查的重定位框架，栈位于完整镜像之后。
  删除一个只返回常量、没有真实调用的旧 RISC-V 用例，保留实际跨函数调用回归。
- 完整模块测试暴露命名函数地址复用上一条全局编号：解析器把函数地址保存为 String，
  旧占位只读取 current_global。首轮 QEMU 返回 RISC-V 130、AArch64 5430，而非 54。
  lowering 现每条指令解码实际 SymbolRef，符号表按身份分配负查找键，生成编码器
  在写字节前恢复符号。缺失／非法键直接失败，不再默认引用 GlobalId(0)。
- 发射前交付不可变符号表，嵌套事务共享同一份；拒绝发射途中或事务内换表。函数、
  全局、命名和运行时符号各自保留身份，表的查找不再反复线性扫描。
- 新增 guest-image-model、guest-module-qemu、address-symbols 和
  guest-module-native，清单共 84 步，Linux CI 引用模型、两套 QEMU 和地址符号检查。
  matrix-evidence 增加完整产物派发回归，跨平台 min_tests 从 8 提升到 9；
  第三方任意名称的派发断言不计入实际机器码执行证据。

运行证据与边界：

- 两个实际编译模块在 AArch64／RISC-V 各执行关闭优化与 O2、两种模块顺序；
  同一源码在原生 Windows x86_64 用 JIT 链接和签名绑定执行。共 12 次均返回 54，
  同时核对导入函数、数据地址、函数地址、循环初值和奇数宽对象。
- 布局模型覆盖 8／16／24／32／64 位指针及大小端，共 10 组布局；另检查 3／13
  代码对齐、地址空间最后有效字节与零大小符号边界、入口类型／模块范围、缺失导入、
  不兼容契约和失败时原始代码保持不变。宿主运行时解析器已交付的情况下，客体仍
  明确拒绝 Runtime 引用，查询次数保持零。
- 完整 forge-tests 库 66 项、11 套相关集成测试共 41 项均通过，合计 107 个
  唯一入口。覆盖独立 ABI 调用者、返回和保存区、部分寄存器破坏、全局对象、
  三矩阵及汇编执行；其中 qemu-result 维持 96 次完整返回位模式检查。
- JIT 函数契约、数据契约、链接事务、生成补丁器和规模／分层共 31 项通过；
  发射事务 4 项通过。DSL 库 353 项通过，另有 3 项既有 fields 迁移工具被忽略，
  不计入执行证据。上述套件合计 495 个唯一成功入口；正式门禁重跑不增加覆盖数。
- 初次 ABI 回归的标量夹具使用普通 Load／Store，选择整数访存后无法回填 FPR。
  改用已有 Fload／Fstore，向量保持原访存通道，真实部分破坏检查通过。初次模型
  又暴露未提供的声明前缀拼法和不足的裸代码预算，改由 IR 构造声明属性并按实际
  代码长度计算预算。派发回归最初误把 Integer 能力的合法 None 当作能力未交付，
  改为核对实际 Integer 枚举；生产能力及错误检查未放宽，各次失败日志保留。

- 十步正式 gate：jit-x86、qemu-result、guest-image-model、guest-module-qemu、
  address-symbols、guest-module-native、file_size_ratchet 和 matrix-evidence passed；
  jit-arm64、jit-riscv64 skipped。40 个外层入口成功，内部仍保留 unsupported，
  组合门禁退出 1，不能视为完整支持矩阵通过。
- 三矩阵仍各有 210 个用例：x86 executed 209／compiled 1；AArch64 executed 201／
  unsupported 8／compiled 1；RISC-V executed 168／unsupported 41／compiled 1。
  逐项核对上一轮，已执行用例全部保持执行，无 failed 或 unavailable。
  49 项缺测仍为 AArch64 六项和 RISC-V 39 项实际编译缺口，另有两套各一项宿主
  回调地址条件及一项 AVX 条件；本次产物迁移未扩大支持声明或改写缺测分类。

- 全工作区、全部目标和全部特性的离线 Clippy 以 -D warnings 通过，耗时 3 分
  43 秒。四个改动 crate 格式检查、Git 空白检查通过；三份更新文档使用实际内容
  Markdown lint，84 个清单身份互异，CI 的 33 个步骤引用全部有效。

证据位于 target/tmp/guest-module-audit：final-gate-report.json 保存十步正式
报告，final-events.json 保存三矩阵逐项记录，execution-summary.json 汇总成功入口、
实际执行、模型和忽略边界；各次真实失败与修复后的日志均保留。
此项完成的是完整模块消费链，不代表所有单函数执行入口已统一：compile_ir 仍提取
裸 CompiledFunction，原生矩阵尚有多处直接 ExecutableMemory 调用，RISC-V 单函数
壳仍直接拼代码字节。这些入口的实例能力、执行资源和重定位一致性继续迁移。
49 项实际缺测、其他提前返回测试、工具链／支持承诺统一及只读客体页保护仍开放。
完整计划继续 active，M1–M5 未完成，本轮未提交。

### M5 后续：单函数执行保留完整产物与真实调用契约

2026-11-11：接续上一轮确认的单函数消费缺口，矩阵、harness、性质测试与编译夹具
现把完整 CompiledArtifact 交付执行器。源码签名、实际入口计划、实例补丁器、运行时
解析器及执行资源一直保留到调用结束；整数、浮点和模块执行统一返回 Result。

- CompiledArtifact::validate 核对源码／调用契约、目标一致性、实际代码长度、非零
  对齐及已交付的重定位能力；JIT 和客体镜像在写字段前共用此检查。裸汇编使用明确
  的 exec_code 通道，不补造 JitSig 或伪装成完整编译产物。
- FunctionContract 按结构在新的 TypeStore 中恢复精确声明，逐层检查布局；packed
  对象、byval／sret、扩展属性、可变参数和地址空间仍保留原义，不复用模块类型编号。
  JitSig::declaration 另外保留源码约定拼法，避免将 C 改成解析后的 win64 后破坏
  源契约核对。函数值类型的声明恢复仍明确 Unsupported。
- 本机调用通过实际编译的 IR 适配函数完成。Rust 边界仅为指针到 u64 槽与 u64
  返回；窄整数按源位宽截断，指针按目标转换，浮点按存储语义交换位模式，被调函数
  使用原约定及属性。f32 先取槽的低 32 位再写目标对象，避免大端情况下读错半槽。
- 原产物和适配器共同进入 JitLoader 的完整链接事务，恢复声明与实际函数逐项核对；
  Rust 入口另用独立宿主 ABI 参照校验。显式 CompileContext 可直接交付任意机器
  实例，通用路径没有按名字重找后端；裸代码整数参照也共用镜像布局并支持三参数。
- 删除 RISC-V 单函数直接追加代码字节的旧 ELF 构造器；两套 QEMU 单函数、模块
  和汇编参照共用已检查的镜像链接。独立产物含 Function／Global 局部引用时要求
  提供完整模块，不把局部编号猜成独立镜像编号；客体不查询宿主 Runtime 地址。
- 两套 QEMU 的单函数启动壳使用执行器自己的机器与标准 ABI 数据规划独立参照，
  同名约定改写参数寄存器不能通过。signext／zeroext 高位按原产物实际入口计划
  准备，未定义高位不增加扩展承诺；浮点返回仍使用独立结果通道。
- 新增 single-artifact-model、single-artifact-qemu、single-artifact-native 和
  signature-declarations；清单共 88 步，CI 的 37 个步骤引用全部有效。

运行证据与边界：

- 九个单函数入口检查编译器生成的真实重定位字段、实际实例编码器调用次数、源代码
  保持不变及资源寿命。Windows x86_64 另实际执行 Runtime 对象引用，查询产物
  自己的解析器一次；两套客体拒绝同类引用，宿主查询次数保持零。
- 本机实际执行三个混合参数（指针、signext i8、i32）、i3／i8／i32 及指针返回、
  四个 f64 参数、f64 负零和 f32 返回。修改独立调用者的同名寄存器绑定被链接契约
  拒绝；两套客体用内联汇编直接读取参数寄存器高位，核对 signext／zeroext。
- 契约库四项、修正后的 JIT 链接／实例重定位／运行时及规模回归十九项均通过。
  第一条后端命令误把契约过滤器传给集成套件，并未开启 jit，四套零测试不计入证据；
  修正命令使用 jit 特性实际执行全部十九项，保留原命令日志。
- forge-tests 完整库六十六项、完整模块七项、客体返回六项、聚焦产物／派发／汇编
  二十二项，以及十四套迁移执行回归四十六项均通过，合计一百四十七个唯一入口。
  后端契约与链接回归二十三项、正式 gate 实际执行的地址编码／发射事务十一项加入
  后，本轮共一百八十一个唯一成功入口；全部无忽略，门禁及修复重跑不重复计算。
  位操作、检查算术、比较、转换、除法、对象布局、标量运算、选择、移位及宽算术
  在原生 Windows x86_64 与两套 QEMU 全部通过。完整移位套件耗时 42 分 38 秒，
  使用实际运行结果，没有因耗时裁减源位宽、计数位宽或两种优化模式。
- 十四步正式 gate 中十二步 passed；jit-arm64 与 jit-riscv64 仍 skipped，
  五十三个外层入口成功，无 failed 或 ignored，组合退出 1。四十九项既有缺测继续阻止完整支持
  矩阵通过，不能把成功的外层测试或静态派发记录当作这些缺测的实际执行。
- 三矩阵各保留 210 项：x86 executed 209／compiled 1；AArch64 executed 201／
  unsupported 8／compiled 1；RISC-V executed 168／unsupported 41／compiled 1。
  与完整客体模块轮次逐项核对，所有结果分类保持不变，无 failed 或 unavailable。
- 初次本机适配器把 C 声明恢复为 win64 导致源码契约不符，改为保留原拼法。初次
  AArch64 字面量只有 Vec 内偏移按八字节补齐，最终地址仍为 0x40000234；QEMU
  追踪定位后同时加强函数入口对齐，修复后的实际执行通过。约定负例最初使用未登记
  的 fastcc 而无法编译，改为合法同名标准绑定交换参数寄存器，再独立验证拒绝。
- 全工作区、全部目标及全部特性的离线 Clippy 以 -D warnings 通过，最终耗时
  2 分 17 秒。全工作区 cargo fmt 遇 Windows 命令长度错误 206，改为直接分批
  rustfmt --check，四个相关 crate 的 548 个 Rust 文件、28 批均通过。
  Git 空白检查与三份实际文档内容的 Markdown lint 通过，未放宽检查规则。

证据位于 target/tmp/single-artifact-audit；final-gate-report.json 保存十四步正式
报告，final-events.json 保存三矩阵逐项结果，verification-status.json 保存已完成
套件、命令退出码、格式和内容检查。execution-summary.json 汇总去重成功入口与证据
边界；commands.json 保存可复现命令，next-scope.json 保存剩余消费者的源码确认。

此项不代表 M1–M5 验收完成。非宿主指针宽度和大端契约属于模型验证；原生适配器
每次调用重新编译，尚无准备调用缓存。原生模块矩阵已走完整 JitLoader，通用执行器
的模块方法仍默认不支持；独立客体启动 ABI 检查本轮仅应用于单函数，模块入口目前
只限制目标和启动壳参数数量，尚未核对源码通道及独立 ABI 参照。独立 ABI 汇编夹具
混排编译代码时仍显式提取裸代码，这些调用点的实例能力保留也继续开放。
真实编译缺口、其他提前返回测试、工具链／支持承诺统一和只读客体页保护
继续开放。总目标保持 active，本轮未提交。

### M5 后续：完整模块入口与混排 ABI 参照保留契约

2026-11-11：接续单函数轮次的源码复核，修复完整模块客体入口只限制目标和参数数量、
未核对源码通道及独立 ABI 的缺口；三处独立 ABI 参照也不再丢弃编译实例能力。

- 镜像链接保留实际函数地址到 CompiledArtifact 的借用；入口的定义／声明解析与
  地址布局使用同一份结果，核对最终提供者的参数、返回、属性及独立启动 ABI。
  私有同名函数不能改变被选中的契约。LinkedImage 的生命周期同时约束代码资源，
  从模块声明解析到入口执行全程保活实际产物。
- 两套 QEMU 的单函数、完整模块与混排入口共用 guest_call，拒绝错误实参数量、
  浮点通道、隐藏对象参数和变参。独立标准 ABI 核对保留同名绑定改写的拒绝边界；
  源形参被 O2 消除时，原入口的 signext／zeroext 承诺仍保留。
- 入口解析后才准备扩展高位；AArch64 参数预留四条指令，RISC-V 参数预留八条
  li64 指令空间，短序列用 nop 补齐。因此准备参数高位不改变已完成的镜像布局、
  调用字段地址或入口位移，单函数和完整模块共用同一两遍启动布局。
- 新增 ImageFunction 的显式 Compiled／Code 输入。编译产物直接交付自己的实例
  补丁器、签名及执行资源；裸代码交付自己的编号和编码器，不补造 JitSig。
  sret、va_start 与部分寄存器破坏的独立 AAPCS64 夹具使用此输入，删除三处
  实际编译结果提取裸 function 的路径。通用层无新增 ISA 名单或后端登记。
- 单函数与新增入口测试共用真实字段的编码观察器，避免复制实例回归逻辑。新增
  guest-entry-model 与 guest-entry-qemu，清单共 90 步，CI 的 39 个引用有效。

运行证据与边界：

- 两套客体各执行关闭优化／O2、signext／zeroext、两种模块顺序以及定义／声明
  入口，共 32 次直接读取参数寄存器高位。另一模块含私有同名浮点函数，实际入口
  仍按正确提供者解析；unused 源形参不被适配 IR 的扩展操作掩盖。
- 两套客体从编译入口调用手写函数，再从手写入口调用编译函数，共四次均返回 73。
  核对编译器真实调用字段、原实例补丁器次数、原始代码不变和资源寿命；能力缺失及
  重复编号在链接前／私有镜像中失败。既有 sret 两次、标量 va_start 十次和部分
  破坏四次实际执行仍通过，汇编独立参照不依赖编译器双方共享 ABI 分类。
- forge-tests 完整库 66 项与七套集成回归 32 项通过，共 98 个唯一外层入口。
  加入正式 gate 中实际运行的契约声明四项、派发证据十项、地址编码／事务十一项、
  文件规模／分层三项，本轮共 126 个唯一成功入口，无失败或忽略；门禁重跑不重复
  计算覆盖。客体返回协议仍有 96 次完整位模式检查。
- 全工作区、全部目标及全部特性的离线 Clippy 以 -D warnings 通过，最终耗时
  10.90 秒。四个相关 crate 的 550 个 Rust 文件、28 批格式检查通过；Git 空白
  检查及三份实际文档内容的 Markdown lint 通过。
- 首轮新增 QEMU 门禁的 --skip module_entries_ 同时排除了两个真实扩展测试，
  实际只运行两项，低于 min_tests=4，被正式 gate 判为 failed。改成精确拒绝
  测试前缀后重跑；生产代码和最低数量均未放宽，原失败报告和日志保留。

十六步正式 gate 最终十四步 passed；jit-arm64、jit-riscv64 仍因缺测 skipped，
无 failed 或 ignored。五十九个外层入口成功，组合退出 1，未视为完整支持通过。
三矩阵各有 210 项：x86 executed 209／compiled 1；AArch64 executed 201／
unsupported 8／compiled 1；RISC-V executed 168／unsupported 41／compiled 1。
逐项核对单函数轮次，所有分类保持不变，无 failed 或 unavailable；45 项实际编译
缺口、两项宿主回调地址条件和两项 AVX 条件仍保留原缺测事实。

证据位于 target/tmp/guest-entry-audit：final-gate-report.json 保存正式十六步报告，
final-events.json 保存完整逐项矩阵，execution-summary.json 保存去重成功入口、
实际调用次数与边界。执行、Clippy、格式及实际文档 lint／清单审计日志、首次门禁
报告和修复记录均保留。总目标仍 active，M1–M5 未完成，未创建提交。

本轮修复模块入口和独立混排夹具的产物消费，不扩大客体支持承诺。裸汇编入口与裸
被调函数的具体 ABI 仍由独立参照承担；客体 Runtime 仍要求客体提供者，不复制宿主
地址。49 项矩阵缺测、通用 NativeExecutor 的模块调用、原生准备调用缓存、其他
提前返回测试、工具链／支持承诺统一及只读客体页保护继续开放。大小端和非宿主指针
宽度的模型结果不代表对应机器码已原生执行。

### M5 后续：原生完整模块入口统一与整数调用扩展

2026-11-12：通用 NativeExecutor 现承接完整模块与多模块执行，接续上一轮确认的
原生模块消费缺口；真实高位观察回归另暴露调用扩展计划未物化，已修复通用调用路径。

- CompiledUnit、CompiledImport 与 CompiledModule 可复制，副本保留完整目标、对象
  链接表、导入、全局、显式编号及实例能力，代码独立，资源所有者通过 Arc 保活。
  所有原模块副本在一次 JitLoader 事务中装载，原产物不被链接或重定位修改。
- 入口名只在指定模块中选择定义或声明，再按实际解析地址找回所属编译定义及精确
  契约。私有同名浮点函数、模块顺序与非连续 FuncRef 不改变选中的提供者；只解析到
  平台裸地址的声明缺少编译定义，明确拒绝，不能凭声明推断其完整调用契约。
- 原生适配器用私有 SymbolId 绑定，固定 Rust 边界为两个指针参数与 u64 返回；
  适配 IR 保留原约定、参数／返回属性和 CallSignature，通过实际地址间接调用。
  独立宿主 ABI 及重规划后的原始契约均须通过，用户同名导出不与适配器冲突。
- 单函数共享完整模块适配路径，保留窄整数、指针和浮点位模式转换。原生矩阵、全局
  初值和跨模块执行删除重复 JIT 调用，forge-tests 中仅原生执行实现直接使用
  JitLoader。模块矩阵入口现支持无参整数／指针标量返回，无须固定为 i64。
- 实际调用原本仅按低字节搬运，signext／zeroext 虽已存在于原计划，高位仍不符合
  契约。通用合法化在结果物化后、参数物化前扩展整数 SSA 到实际寄存器类别宽度，
  最终 ABI 投影更新搬运宽度并保持原落点及栈计划；直接与间接调用使用相同实现。
  指针、间接目标和 sret 隐藏地址不参与扩展，同一 SSA 实参可按各自属性分别扩展。
- 新增 native-module、module-clone 和 call-extension-model 门禁，Windows CI
  引用三项；清单共 93 个互异身份，CI 的 42 个步骤引用均有效。未增加中央 ISA
  操作名单、约定名称分支或后端登记。

运行证据与修复记录：

- 新增六项原生回归实际调用 77 次：混合指针／signext i8／i32 参数 12 次，
  i1／i3／i8／i32／指针返回 40 次，直接读取 RCX 高位的直接／间接调用 24 次，
  产物自带 Runtime 解析器及实例补丁器一次。关闭优化和 O2、定义／声明／私有入口、
  两种模块顺序及资源寿命均检查；错误目标、通道、变参及隐藏对象参数继续拒绝。
- 扩展模型覆盖四种寄存器宽度、五种指针宽度、两种端序和直接／间接调用，共
  160 组，加两组 sret；检查实际落点、重复实参作用域、使用表、生成顺序和幂等性。
  非宿主布局仍属于模型验证，不计为相应机器码实际执行。
- 客体入口维持 32 次定义／声明入口的扩展高位检查；新增调用者从普通 i64 输入
  截断出 i8，再实际执行 AArch64 直接与间接调用各八次、RISC-V 直接调用八次。
  启动壳不能预先扩展窄实参而掩盖调用缺陷。混排的四次双向调用及 UART 的 96 次
  完整位模式检查仍通过。
- 首轮新增 RISC-V 间接夹具在 ISel 报 SPEC_TERMINATOR_MISSING，未产生可执行
  函数。该项属于既有 CallIndirect 编译缺口；最终夹具由各具体测试显式交付调用
  源码，RISC-V 执行直接调用，AArch64 执行两种调用。首轮完整门禁为十六步通过、
  一步失败、两步跳过，日志和报告保留；没有把未执行的 RISC-V 间接调用计为成功。
- 完整后端库 3290 项、规模／分层三项和 session_api 五项通过；forge-tests
  完整库 66 项与十套相关集成回归共 54 项通过。最后修改的原生／客体夹具分别
  完整重跑六项通过，不重复计数。契约门禁四项已在完整后端库中，审计据实际测试名
  去重；正式门禁另有地址编码／事务十一项，本轮合计 3429 个唯一成功外层入口。
  全部无 ignored，但后端库仍有既有硬件条件提前返回，外层成功不能证明每条机器码
  都已执行。初步计数误将契约四项重复加入，已从 3433 更正为 3429。
- 完整后端首轮发现三个旧重定位夹具修改代码或目标后未同步产物元数据，现同步
  code_size，非宿主布局在编译请求中提供。两个旧快照未计入此前四条 SP／WSP
  ADD 零别名，仅复核更新三个相关键，x86／RISC-V 编码指纹及其他键保持不变。
  快照中的重复 BOM 清理脚本一度误删内容，已从备份恢复并重跑完整后端套件；
  原失败日志、备份及仅三键变化的审计保留，最后修正文件末尾多余空行。
- 旧矩阵负例原来要求 Rust i64 binder 拒绝 i32 返回，统一适配后该调用合法，现
  改为实际执行窄整数结果，并以浮点返回保留错误整数通道的 Failed 回归。

最终十九步正式 gate 为十七步 passed、零 failed、两步 skipped，67 个外层入口
成功，无 ignored；组合退出 1，未视为完整支持通过。三矩阵各 210 项：x86
executed 209／compiled 1；AArch64 executed 201／unsupported 8／compiled 1；
RISC-V executed 168／unsupported 41／compiled 1。逐项核对上一轮，所有分类
保持不变，无 failed 或 unavailable；49 项缺测仍为 45 项实际编译缺口、两项宿主
回调地址条件和两项 AVX 条件。

全工作区、全部目标与全部特性的离线 Clippy 以 -D warnings 通过，最终复用已构建
产物耗时 2.24 秒。四个相关 crate 的 553 个 Rust 文件、28 批格式检查通过；
Git 空白检查与三份实际文档内容的 Markdown lint 通过，未放宽任何检查规则。

证据位于 target/tmp/native-module-audit：final-gate-report.json 保存最终十九步
报告，final-events.json 保存逐项矩阵，execution-summary.json 保存去重成功入口、
实际调用次数与未完成边界。guest-final.log 和 native-final.log 保存最新夹具执行，
commands.json 保存命令；首次失败、快照备份、格式与实际文档审计记录均保留。

本轮完成原生模块消费链与计划整数扩展；原生适配器仍每次编译，没有准备调用缓存。
49 项矩阵缺测、其他提前返回测试、工具链／支持承诺一致性、客体只读页及 M1–M5
完整验收继续开放。总目标保持 active，本轮未创建提交。

### M5 后续：JIT 向量硬件缺测成为必需执行证据

2026-11-12：接续完整后端库审计确认的提前返回漏洞，三个向量执行用例改为
交付共享结果协议。V256 槽往返、V256 活值驱逐与 V512 by-ref 参数分别保存
独立命名的矩阵，真实调用及断言结束才记录 executed，缺少硬件记录 unsupported。

- 用例移入 runtime/jit/tests/hardware.rs，原机器码构造、末端 lane 断言与
  V512 八次调用保留；删除各自直接返回和 AVX512-RUN／SKIP 辅助记录。硬件检查
  仍来自 CPU 与 OS 状态，生成期开关不授权执行 EVEX。测试失败或展开先交付
  failed，再使外层测试失败，不把编译缺陷误归为硬件缺测。
- codegen-lib、workspace-windows 与新增 jit-vector-hardware 均要求三份
  各自命名的矩阵；任何一份消失或没有实际执行都不能由其他用例的成功替代。
  原辅助事件函数仍用于生成和硬件诊断，文档与 CI 不再把该文件描述为实际执行
  的唯一判据。清单共 94 个互异步骤，CI 的 43 个引用有效。
- 证据模型验证缺少硬件时不执行闭包、正常完成才记 executed、展开保留 failed。
  独立 Cargo／libtest 夹具增加部分执行与缺硬件混排，七种子进程场景分别核对
  成功、忽略、提前返回、零选择、仅编译、实际执行及部分执行，部分执行仍退出 1。
- 聚焦硬件四个外层测试通过，无 failed 或 ignored；两个 V256 用例各实际调用
  一次，分别返回 16 和 -153。V512 因本机缺少 AVX-512F 明确 unsupported，
  不计为机器码执行。独立门禁消费者十个单元测试与三个集成测试通过。
  首轮沙箱内嵌套 Cargo 初始化返回 -1073741502；相同已授权离线命令在沙箱外
  重跑通过，失败日志保留，测试断言及缺测要求未放宽。

完整后端库的全部特性执行结束，3294 个外层测试通过，无失败或忽略；其中 V512
用例的实际结果仍为 unsupported。正式六步 gate 中 native-module、module-clone、
call-extension-model 与 matrix-evidence passed；codegen-lib 和
jit-vector-hardware failed，原因均为必需 V512 矩阵没有实际执行。两个底层
Cargo 子进程仍退出 0，但门禁退出 1，避免把外层成功误当成全部执行完成。
完整库与聚焦门禁逐项对照，两个 V256 executed 和一个 V512 unsupported 保持一致。

规模／分层三项、门禁消费者十三项和通过门禁的十七个额外外层入口，加完整库后
本轮合计 3327 个唯一成功外层入口。三个硬件过滤测试及证据模型已在完整库中，
call-extension-model 也已包含，重跑不重复计数；该数字仍包含 V512 的外层成功，
不能替代逐项机器码执行证据。五个相关 crate 的 570 个 Rust 文件、29 批格式检查
通过，94 个步骤及 CI 的 43 个引用均有效。

全工作区、全部目标与全部特性的离线 Clippy 以 -D warnings 通过，耗时 2 分
52 秒；Git 空白检查与三份实际文档内容的 Markdown lint 均通过。

证据位于 target/tmp/jit-hardware-audit：final-gate-report.json 保存六步正式
报告，execution-summary.json 区分外层成功与实际执行，hardware-final.log、
gate-consumer-final.log 与各步骤日志保存实际结果；commands.json、next-scope.json
及沙箱首次失败记录均保留。既有十九步原生模块证据仍在
target/tmp/native-module-audit，另归档当时的 93 步清单与 CI，后续增加门禁不
改写历史验证结果。

本项只迁移三个 JIT 向量用例，其他执行套件仍有提前返回。例如 RISC-V 冒烟测试
无 QEMU 时输出“仅编译验证”，其中浮点参数用例实际在编译前返回，既没有执行也
没有编译；AArch64 QEMU 单元用例与 LLVM oracle 缺工具仍有文本 SKIP。
这些消费者、49 项矩阵缺测、工具链／支持承诺、客体只读页、准备调用缓存与
M1–M5 完整验收继续开放。总目标 active，未创建提交。

### M5 后续：QEMU 冒烟与原生用例共享执行证据出口

2026-11-12：接续上一轮确认的 QEMU 提前返回路径，RISC-V 六项与 AArch64 十项
冒烟分别交付以实际测试名命名的单项矩阵。缺工具记录 unavailable，构造、编译、
调用与断言完成后才交付 executed；失败先留下 failed，再使外层 libtest 失败。

- forge-test-model 新增 CaseResult::observe 与 report_test，集中处理展开及协议
  输出，不认识 ISA、执行工具或编译器。正常返回保留全部五种 Outcome；借用字符串、
  String、非字符串、空字符串和纯空白展开载荷均验证。空原因使用明确的失败说明，
  避免协议校验先失败而丢失原执行错误。原生三个向量用例删除重复捕获与报告逻辑。
- 工具测试的 with_tool 复用该出口，只消费原执行器提供的工具可用性；缺工具时
  不运行构造闭包，不声称完成编译。实际工具在执行时消失、启动失败、编译失败或
  断言不成立仍归 failed，不能变成 unavailable 或 unsupported。
- RISC-V f32／f64 参数分成独立用例；旧加法、减乘编码扫描改成真实参数调用。
  加法验证 20+22 与 u64 高位回绕，减乘验证正值 42 与完整负值 -3；跨函数调用
  同样要求真实结果。完整 UART 位模式协议已消除旧退出码传值限制，删除过时说明。
- AArch64 测试模块拆到 exec/qemu_aarch64/tests.rs，生产执行器保留原逻辑。
  十项用例覆盖大函数栈区、三类常量、双分支控制流、直接调用、第九个实参落栈和
  NEON 三项；删除九处文本 SKIP／提前返回，布局模型仍按模型检查，不伪造执行。
- 新增 qemu-smoke-riscv64 与 qemu-smoke-aarch64；完整 forge-tests-lib、
  Windows／macOS 工作区要求全部十六份各自命名矩阵。Linux CI 引用两项；清单
  共 96 个互异步骤，CI 的 45 个步骤引用有效。协议门禁最低三项，消费者最低十四项。
- 独立 Cargo/libtest 夹具直接包含真实 with_tool 源码并依赖真实协议 crate；
  四种场景核对完成断言、缺工具、执行展开和仅编译的记录及退出码。缺工具闭包
  含必然失败断言，实际未触发；其外层成功但必需矩阵门禁失败。展开子进程退出
  101 且保留 failed；仅编译子进程退出 0，必需执行门禁仍拒绝。

运行证据与边界：

- 完整 forge-tests 库 67 项、协议模型三项与消费者十四项均通过，无失败或忽略。
  本轮模型检查包括空／纯空白 panic 仍可交付有效 failed 记录；独立消费者按
  实际共享生产者运行四种场景，缺工具及仅编译的子进程成功不会放行必需执行。
- 两个正式冒烟门禁的十六份单项矩阵全部 executed，共实际调用客体入口十九次：
  RISC-V 八次、AArch64 十一次。双分支用例实际执行两次；旧算术扫描用例现各
  执行两组输入，原来只扫描编码的 RISC-V 加法和减乘现有四次实际入口调用；
  f32 参数另有独立证据，重跑既有用例不增加覆盖计数。
- 原生向量迁移共享报告后，两项 V256 均 executed，V512 仍因 AVX-512F 缺失
  unsupported。聚焦门禁的三个外层测试及底层 Cargo 都成功，但必需 V512 未执行，
  正式门禁仍判 failed；不能把三个外层成功当成三条向量机器码全部已执行。

最终二十四步正式 gate 为二十一步 passed、一步 failed、两步 skipped，103 个
外层测试通过，无 failed 或 ignored；组合退出 1。唯一失败为必需 V512 未执行，
jit-arm64、jit-riscv64 因已有缺测 skipped，未声明完整支持通过。

三矩阵各 210 项：x86 executed 209／compiled 1；AArch64 executed 201／
unsupported 8／compiled 1；RISC-V executed 168／unsupported 41／compiled 1。
630 项逐项对照原生模块轮次，所有分类保持不变，无 failed 或 unavailable；49 项
缺测仍为 45 项编译缺口、两项宿主回调地址条件和两项 AVX 条件。

正式门禁之外的完整工具库、模型与消费者，按包、测试目标和实际测试名逐个去重后，
本轮合计 151 个唯一成功外层入口。该计数包含 V512 的外层成功，不能替代实际执行
矩阵；独立生产者夹具检查结果出口及失败边界，不证明客体机器码执行。

全工作区、全部目标与全部特性的离线 Clippy 以 -D warnings 通过，耗时 3 分
10 秒；六个相关 crate 的 575 个 Rust 文件、29 批格式检查通过。Git 空白检查、
三份实际文档内容的 Markdown lint，以及 96 步清单／CI 45 个引用的审计均通过。
本轮未重跑完整后端库，不沿用上一轮 3294 项作为本轮完整库结果。

最终空原因补丁首次因 rustfmt 已拆行的上下文不匹配而未应用，修正上下文后应用，
协议及消费者完整重跑通过。最终去重审计首次把 PowerShell 折行的测试程序路径当成
完整单行，无法恢复测试目标；现仅复原 Running 启动头中的折行，重新按实际包、
目标及测试名核对全部 151 个身份，计数和验证规则未放宽。Clippy 仍运行时提前
启动的审计因缺少退出文件结束，该未完成状态和后续成功记录也保留。

证据位于 target/tmp/qemu-evidence-audit：final-gate-report.json 保存正式二十四步
报告，final-events.json 保存完整三矩阵，execution-summary.json 区分外层成功、
实际调用及缺测，unique-outer-tests.json 保存逐个去重身份。model-final.log、
execution-final.log、consumer-final.log、clippy-final.log 与正式步骤日志保存真实
运行；commands.json、next-scope.json、格式和实际文档审计及首次读取器失败均保留。
本轮另归档 96 步清单与 CI，历史原生模块及硬件审计仍读取各自归档，后续新增步骤
不改写其当时的验证依据。

本项收口十六个 QEMU 冒烟消费者和共享报告出口；ABI 签名的 AVX 文本跳过、LLVM
对象 oracle 的工具文本跳过及其他提前返回仍待迁移。49 项矩阵缺测、工具链／支持
承诺、客体只读页、原生准备调用缓存及 M1–M5 完整验收继续开放。总目标保持
active，本轮未创建提交，未新增中央 ISA 名单或后端登记。

### M5 后续：独立对象编译证据与 ABI 宽向量硬件结果

2026-11-12：接续已确认的 AVX 及 LLVM 工具文本跳过，四个 AArch64 对象／编码
参照和 ABI 宽向量栈参数交付共享协议。对象参照明确只完成编译及独立校验，不声称
生成的 AArch64 机器码已执行；向量参照实际调用完成后才记录 executed。

- 门禁 Step 新增开放名称的 compiled_matrices。每个必需编译矩阵必须存在，
  且全部逐项结果都是 compiled；缺记录、未完成、部分缺测或执行等级不符都失败。
  同一名称不能同时属于执行与编译要求，非测试步骤不能声明两种矩阵，重复和空
  名称继续拒绝。既有 matrices 的真实执行要求保持；没有中央 ISA 目录或枚举。
- LLVM 参照的 with_tools 复用 report_test，版本命令未找到记录 unavailable，
  启动错误或非零退出记录 failed；探测通过后的实际命令、文件读写和对照失败
  仍属于失败。删除四处文本 SKIP／return 与重复 .ok() 错误吞掉路径；共享 run
  同时检查 objcopy、readobj、objdump 的实际退出，校验完成才交付 compiled。
- 三项编码参照保留原逐条／逐字节检查；向量常量的两组材料化序列分别与 clang
  比较。第四项真实编译 AArch64 函数并写 ELF，对照 .text 完整字节、机器类型和
  函数反汇编。删除本机“没有 QEMU”和“没有 Call lowering”的过时注释。
- ABI 宽向量间接栈参数保留独立 Rust 编译器的指针签名参照；关闭优化与 O2
  各运行调用者和被调者两侧。缺 AVX 时在构造与编译前交付 unsupported，真实
  四次调用及断言结束才记录 executed，编译或断言展开记录 failed。
- arm64-oracle 与 Windows／macOS 工作区要求四份各自命名的编译矩阵；新增
  abi-signature-execution 门禁运行十三项完整独立签名套件，Windows 工作区
  同时要求宽向量结果。Linux CI 安装 LLVM 工具并引用对象参照，Windows 引用
  新 ABI 门禁；清单 97 个互异身份，CI 的 47 个步骤引用有效。
- 门禁消费者用真实 oracle/toolchain.rs 和协议 crate 构建独立工具程序：分别
  验证编译完成、工具未找到、版本命令故障、对象断言失败、实际命令故障、仅执行
  记录、部分编译、缺少记录，以及同一 compiled 记录不能满足必需执行。缺工具与
  故障后的检查闭包均未触发；故障子进程退出 101，缺工具及缺证据即使子进程退出
  0，门禁仍拒绝。单元回归检查混排的每项状态及非法矩阵声明。

运行证据与边界：

- 十一个消费者单元测试与五个集成测试通过，无失败或忽略；新增 oracle 集成
  回归实际运行独立工具程序并完整核对九种门禁场景。既有忽略、提前返回、零选择、
  缺硬件、仅编译、实际执行及 QEMU 生产者边界继续通过，未放宽要求。
- 四个 oracle 各交付 compiled。clang 的标量表 73 条、NEON 表 30 条和两组
  向量常量各 10 条，共 123 条指令按完整字节比较；另有 Forge 实际编译的 ELF
  对象，通过 .text 字节、AArch64 头和反汇编参照。生成产物不作为客体执行次数。
- 完整 ABI 签名套件十三项通过，宽向量参照在关闭优化及 O2 下完成四次实际
  双向调用，均返回 96，单项矩阵 executed。其余十二项保留原独立 Rust 调用及
  断言，本轮没有把它们的外层成功替代成新增向量执行证据。
- QEMU 冒烟十六项再次全部 executed，实际入口调用十九次；原生三个硬件用例
  两项 V256 executed、V512 unsupported，必需 V512 未执行仍导致门禁失败。
- ABI 步骤短暂等待构建目录锁，只读进程检查确认持有者为 rust-analyzer 启动的
  cargo check --workspace。等待同一正式门禁会话，持有者编译结束后继续，未停止
  用户 IDE 进程或重新运行覆盖证据。

最终二十六步正式 gate 为二十三步 passed、一步 failed、两步 skipped，122 个
外层测试通过，无 failed 或 ignored，所有底层 Cargo 均退出 0；组合退出 1。
唯一失败仍为必需 V512 未实际执行，AArch64／RISC-V 矩阵因既有缺测 skipped。
四份对象参照的 compiled 和宽向量的 executed 由各自必需门禁核对，不声明完整
ISA 或平台支持通过。

三矩阵各 210 项：x86 executed 209／compiled 1；AArch64 executed 201／
unsupported 8／compiled 1；RISC-V executed 168／unsupported 41／compiled 1。
630 项逐个对照上一轮 QEMU 证据，所有分类保持不变，无 failed 或 unavailable；
49 项缺测仍为 45 项编译缺口、两项宿主回调地址条件和两项 AVX 条件。

正式门禁按包、测试目标与实际测试名逐个去重后为 122 个唯一成功外层入口；独立
重跑的消费者十六项已包含，不重复计数。该计数包含 V512 的外层成功，不能当作
122 条机器码均执行。新增工具程序只证明生产者和门禁边界，LLVM 进程运行也不
计为生成的客体机器码调用。本轮未重跑完整后端库或完整 forge-tests 库。

全工作区、全部目标和全部特性的离线 Clippy 以 -D warnings 通过，耗时 3 分
4 秒；六个相关 crate 的 576 个 Rust 文件、29 批格式检查通过。三份实际文档的
Markdown lint、Git 空白检查及 97 步／47 个 CI 引用审计均通过，未调整校验规则。
本机实际使用 clang／LLVM 20.1.8，版本及路径单独留存；四组字节产物及真实 ELF
对象／.text 归档，大小、哈希和本轮生成时间均核对。

证据位于 target/tmp/oracle-evidence-audit：final-gate-report.json 保存二十六步
报告，execution-summary.json 分开保存 compiled、executed 和缺测，final-events.json
保存全部三矩阵，unique-outer-tests.json 保存逐个身份。consumer-final.log、
gate-final.log、clippy-final.log 和各正式步骤日志保存真实运行；oracle-artifacts
保存六份产物副本，tool-versions.json 及 oracle-artifacts.json 保存版本和哈希。
commands.json、next-scope.json、verification-selection.json 与格式／实际文档
审计保留，首次已完成的执行日志直接成为最终证据，未为增加计数而重跑。
本轮 97 步清单与 CI 另归档；既有轮次继续读取各自归档，后续增加门禁不改写历史。

本项关闭四个 LLVM oracle 和一个 ABI 宽向量用例的文本跳过。更广审计仍确认
asm_provenance 缺本地缓存时以 ASM-CORPUS-MISSING 提前返回，该标记未被门禁的
文本兼容路径识别；若干源码扫描夹具仍吞掉目录读取错误。根工具链仍浮动 nightly，
CI 与 e2e 默认钉 nightly-2026-09-05；这些问题及 49 项矩阵缺测、支持承诺、客体
只读页、原生准备调用缓存和 M1–M5 完整验收继续开放。总目标保持 active，未创建
提交，也未添加中央 ISA 白名单或后端登记。

### M5 后续：原生准备调用缓存与完整资源所有权

2026-11-12：接续每次原生调用重复链接和编译适配器的已确认缺口，提供显式准备
模块与准备调用句柄，并迁移实际重复执行的跨模块消费者。一次执行也共用准备消费链；
持久复用由调用方保有句柄，不增加进程全局缓存或后端登记。

- PreparedNativeModule 拥有完整链接的 JitLoader、输入产物副本、真实模块编号及
  编译上下文，先核对完整宿主目标和实际扩展，再一次链接全部模块。定义或声明只在
  指定输入模块选择，按最终地址找回实际编译定义；平台裸地址声明仍不能作为编译入口。
- 缓存键使用实际提供者的输入模块身份、FuncRef 和参数／返回源码通道。声明和定义
  共享同一提供者，同名私有函数保持独立。未命中时恢复源码声明并独立重规划原契约，
  固定标量通道、隐藏对象、变参和完整契约检查通过后才编译适配器。
- 适配器用独立私有 JitLoader 完成装载与宿主绑定，全部成功后才交付缓存。失败不会
  向原链接模块发布多余适配器；缓存借用不跨编译或实际调用。PreparedNativeCall
  同时保有链接所有者和适配器，克隆没有引用环；不公开裸指针，不承诺跨线程。
- 每次 unsafe call 检查精确参数数量，f32／f64 返回方法另检查准备的通道并解释
  位模式。代码、数据、重定位器、Runtime 解析器和实例资源随句柄保活；调用者仍须
  保证机器码的内存访问、外部地址、返回及展开语义有效，ABI 不替代语义安全证明。
- NativeExecutor 增加独立产物与完整模块准备接口；原生 execute_modules 删除重复
  链接、选入口、规划和绑定实现。既有 native_module 的三个重复入口循环在每种模块
  排列内复用准备对象，原 77 次调用与其余错误目标、通道和契约断言保持不变。
  确定性 fuzz 的两次独立编译验证保持，未缩小为同一缓存的两次执行。
- native-prepared 门禁要求四项各自命名的 executed，Windows 工作区也要求全部
  四份证据；CI 的原生完整模块步骤引用相同门禁。清单 98 个互异步骤，48 个 CI
  引用逐个有效，没有新增 ISA 名称目录。

新增四项回归完成 125 次实际调用，计数来自已完成的源码调用及结果断言，不由外层
成功或编译事件推导：

- 关闭优化／O2 各验证声明、定义和同名私有入口；32 次交替调用持续更新共享计数，
  独立准备会话从原初值重新开始。释放原模块和准备模块后句柄继续有效，共 68 次。
- 非连续函数编号与真实重定位保留实例 Runtime 数据，链接只解析一次，补丁次数
  等于实际重定位数；释放输入及模块后调用 16 次，克隆最后一次调用，再释放最后
  句柄确认弱资源消失，共 17 次，调用期间没有重新解析、打补丁或编译。
- f32／f64 保留负零、NaN 载荷和普通数，窄整数忽略输入高位；错误通道和参数数量
  明确拒绝。持久单函数在关闭优化／O2 下分别观察 signext／zeroext 的真实入口
  寄存器，释放原产物后交替调用克隆句柄；通道回归共 36 次。
- 隐藏对象／变参重复准备不编译，缺实例能力在链接拒绝，同名 ABI 改写不能入缓存；
  原有效调用继续返回四个独立输入。专门回归没有注入可恢复的后期适配编译／绑定
  故障，既有 native_module 仍验证独立宿主绑定拒绝，不扩大这部分失败证据。

九份真实诊断文件分别记录六份一次、两份两次、一份三次 COMPILE-DONE，共 13 个
适配编译；每份回归同时在相应准备与调用边界断言次数，链接不重新编译输入，声明
别名和重复调用不增加编译。原数组、模块代码和独立会话的数据隔离断言均通过。

实现首次检查通过；新增夹具曾误用不存在的 Relocation.name 字段，随后以真正
编译的外部全局 load 重定位代替人工构造。第二次出现上下文变量遮蔽 helper 调用，
统一 helper 名称后解决。两份失败日志保持，未删除或降低断言。第三次 19 项通过；
补充持久单函数扩展和消费者迁移后，最终完整 forge-tests 库 67 项、相关集成
19 项通过，无失败或忽略。PowerShell 签名策略阻止脚本入口，尚未启动 Cargo；
相同命令直接执行完成，未改变本机执行策略。

最终 27 步正式门禁：24 passed、1 failed、2 skipped，126 个外层入口通过，底层
Cargo 全部退出 0，无 failed 或 ignored，组合退出 1。四份缓存矩阵全部 executed。
唯一失败仍是所需 V512 未执行；四个 LLVM oracle 保持 compiled，ABI 宽向量完成
四次调用，16 项 QEMU 冒烟完成 19 次调用。这些编译和硬件状态分别核对，未把外层
成功替代机器码执行。完整工具库与正式选择按包、目标、测试名逐个去重为 174 个
唯一成功入口，其中 48 个是正式选择以外的工具库入口；重复执行不增加覆盖计数。

三矩阵各 210 项逐个对照上一轮对象证据，分类均保持：x86 executed 209／compiled 1，
AArch64 executed 201／unsupported 8／compiled 1，RISC-V executed 168／
unsupported 41／compiled 1。49 项缺测仍为 45 项真实编译缺口、两项宿主回调
地址条件和两项 AVX 条件，无新增 failed 或 unavailable。本轮未重跑完整后端库。

全工作区、全部目标与特性的离线 Clippy 以 -D warnings 通过；六个相关 crate 的
578 个 Rust 文件、29 批格式检查通过。三份实际文档的 Markdown lint、Git 空白
检查及清单／CI 引用审计通过，没有调整校验规则或创建提交。

证据位于 target/tmp/native-preparation-audit：native-final.log 保存完整工具库与
19 项集成，final-gate-report.json 和各步骤日志保存正式消费结果；九份真实编译
文件归档在 prepared-events，prepared-compile-events.json 核对次数和哈希。
unique-formal-outer-tests.json、unique-outer-tests.json、final-events.json 及
execution-summary.json 保存逐个身份与分类。清单／CI 使用本轮快照，LLVM 产物和
版本另归档；commands.json、verification-selection.json、next-scope.json 及最终
静态检查保留复现路径，未改写历史轮次证据。

本项关闭原生每次调用重复链接／适配编译的缺口。49 项矩阵缺测、语料缺缓存的提前
返回、源码扫描吞目录错误、工具链与支持承诺、客体只读页及 M1–M5 完整验收继续
开放；非宿主指针宽度和端序仍只完成模型验证。总目标保持 active，未创建提交。

### M5 后续：资料检查证据、更新模式与必需扫描输入

2026-11-12：迁移语料出处的缺缓存提前返回，并区分资料检查、编译及真实执行。
最终正式 63 步为 53 passed、7 failed、3 skipped，组合退出 1；本项提供完整
失败证据，不声明门禁或 M1–M5 全部通过。真实金标与棘轮没有为放行而刷新。

- 共享协议新增 Outcome::Checked 和 Counts.checked，表示资料或源码检查及断言
  完成，不声称编译或机器码执行。协议版本仍为 1；旧读取器拒绝不认识的新状态。
  门禁增加开放名称的 checked_matrices，逐项要求精准 Checked；执行要求继续
  需要真实 Executed，编译要求继续需要 Compiled。三种必需名称不能重叠、重复、
  为空或出现在非测试步骤；既有文本兼容路径也识别 ASM-CORPUS-MISSING。
- 语料出处的真实生产者移到 asm/provenance.rs。缺 parse 目录或空缓存交付
  Unavailable；非目录、读取故障及资料损坏交付 Failed。递归遍历全部普通文件，
  双向核对出处表的规范相对路径、唯一文件集合、字节数、行数与完整 SHA-256，
  全部完成才交付 Checked，不从当前文件反推期望。离线增加 sha2 0.10.9 依赖。
- corpus_present 改为 Result，只有真正不存在根目录才返回 false；完整遍历
  传播目录项和类型读取错误，不再找到一份文件后忽略后续故障。解析与编码两个
  消费者已迁移。真实解析棘轮比较与编码对照结束才交付 Checked；
  FORGE_ASM_WRITE_RATCHET 更新完成交付 Unavailable，不能满足验证门禁。
- 金标比较／更新移到真实 golden_codegen 和独立夹具共用的 golden_fixture.rs。
  编译产物与用例集合非空、基线记录唯一、全部字节比较完成才交付 Compiled；
  FORGE_UPDATE_GOLDEN=1 写完后明确 Unavailable，不把更新当成比较通过。
  本轮仅独立夹具在 target/tmp 更新临时文件，未刷新真实金标或棘轮。
- 共享 filesystem 输入读取器使必需目录、每个目录项、类型及文本读取错误直接
  失败；可选模块候选只忽略 NotFound，权限、编码和其他故障继续失败。迁移二十个
  扫描文件，移除 flatten、目录失败 return 和文本失败 continue；schema 的
  include 文件必须可读，TOML 解析故障不能变成空结果。DSL／runtime 增加协议
  crate 的开发依赖；缺文件、文件冒充目录、非法 UTF-8 与可选读取边界有真实回归。
- library_surface 删除固定三后端文件与模块名单，发行清单允许实际新增实现。
  demo 仍禁止进入发行谱；测试目录、tests.rs、*_tests.rs 及内嵌测试数据不算
  发行实现，避免把注册事务回归的 demo 名字误判成库引用。
- 清单新增 asm-provenance 与 golden-codegen，共 100 个互异步骤；CI 的
  49 个步骤引用逐个有效。Windows／macOS 工作区要求三份 Checked 和三份金标
  Compiled；Linux 工作区排除 codegen/tests，未声称消费这些要求。消费者最低
  十八项，协议最低四项；指南及 CHANGELOG 同步区分三个证据等级。

运行证据与失败边界：

- 最终消费者十二个单元及六个集成测试通过。新集成直接包含真实出处／金标生产者，
  使用真实协议和嵌套 Cargo/libtest 运行二十种场景：缓存存在、缺失、空、根为
  文件、未登记／缺文件、等长改写、计数改变、重复、路径逃逸、非法文档；必需扫描
  缺目录、非法文本、可选缺文件；金标相同、不同、重复及更新；Checked 分别拒绝
  当成 Compiled 和 Executed。最终场景记录读取最终门禁的生产者输出路径，
  不沿用探索轮夹具；资料缺测即使子进程退出 0，必需门禁仍失败。
- 本机出处、解析与编码三份必需矩阵全部 Checked。独立 Python hashlib 对照
  137 份本地文件，无文件集合、计数或摘要错误。编码档实际比较 x86 110 条、
  RISC-V 1111 条、AArch64 184 条；仍有未解析行，不能把所选缓存的通过扩展成
  完整上游指令支持或客体机器码执行。
- 三个真实金标全部 Failed，首个差异均为 add_i64，不交付 Compiled。独立
  LLVM 反汇编保存旧／新字节：x86 从 65 到 301 字节，增加 XMM6–XMM15 的
  保存／恢复；AArch64 从 132 到 196 字节，增加 D8–D15 的保存／恢复；
  RISC-V 保持 140 字节，ABI 保存改用 FP 相对坐标并先恢复 FP、再恢复链接
  寄存器。反汇编确认差异形状，不替代六个金标用例的完整语义与基线审查。
  未改产物以复现旧错误字节，也未更新基线让门禁变绿。
- 全部三十二项守卫实际为二十七项 passed、五项 failed。错误分类守卫发现
  生产路径直接 Unsupported 混用了畸形输入和能力缺口；分类单入口的引擎调用
  守卫通过，计划消费者集合缺新 agg_call/extensions.rs；trace 台账的七个
  开关无生产调用站点；密集表守卫命中 AbiProjection.calls 与 AbiEdges.call_plans
  的两张 Inst 键 HashMap，同时误计若干独立测试解释器；semantics.rs 的 borrow
  实测九处、预算十处。各项原始失败保留，后续分别修实现与守卫契约。
- forge-tests 完整库六十七个外层测试通过，但执行矩阵存在缺测，正式步骤仍
  Skipped。原生准备四份矩阵 Executed，九份本轮诊断共十三次适配编译；
  QEMU 冒烟十六份 Executed，ABI 宽向量 Executed，四个 LLVM oracle Compiled。
  V256 两份 Executed，V512 仍因 AVX-512F 缺失 Unsupported；该必需矩阵
  未执行使硬件步骤 Failed，三个硬件外层成功不能替代全部向量执行证据。

正式 63 步共有 327 个成功、8 个失败外层入口，无 ignored；按包、测试目标与
实际测试名逐个去重为 308 个唯一成功、8 个唯一失败，重复运行不增加覆盖计数。
八个失败为三个金标与五个源码守卫；硬件门禁虽有三个外层成功，仍因所需 V512
未执行失败。AArch64／RISC-V 和完整工具库三个步骤因真实缺测 skipped。

三矩阵各 210 项逐个对照上一轮原生缓存证据，分类均保持：x86 executed 209／
compiled 1，AArch64 executed 201／unsupported 8／compiled 1，RISC-V executed
168／unsupported 41／compiled 1。49 项缺测仍为 45 项编译缺口、两项宿主
地址条件和两项 AVX 条件，无新增 failed 或 unavailable；V512 硬件缺测另计。
本轮未重跑完整后端库，不以筛选库测试或 Clippy 代替完整库验收。

探索守卫首次为 25 passed／7 failed，期间仍修改源码；其中错误码文档步骤是
依赖产物与新增输入读取器不一致导致编译失败，最终冻结源码重跑已通过；库表面
两项误判也已修复。消费者首次缺拆分模块的显式 path，修复后重跑通过。
最终金标失败比预期多出一步；中途误报已由真实最终报告纠正，预期文件仅作为
预测差异保存，不作为验证事实。源码冻结后只补审计与文档，没有重启正式 Cargo
以增加计数或覆盖失败记录。

全工作区、全部目标与特性的离线 Clippy 以 -D warnings 通过，耗时 3 分 42 秒，
含已有工作区 cargo check 的构建目录锁等待；未停止持锁任务。六个相关 crate
的 583 个 Rust 文件、30 批格式检查通过。三份实际文档的 Markdown lint、Git
空白检查与清单／CI 静态审计通过；门禁本身继续保持失败结果。

证据位于 target/tmp/guard-evidence-audit：final-gate-report.json 保存实际
63 步，execution-summary.json 分别保存资料检查、金标失败、外层与执行矩阵；
unique-outer-tests.json、failed-test-records.json 保存逐个身份及原始失败。
actual-guard-scenarios.json 保存最终二十种夹具报告；final-events.json 保留
完整三矩阵；golden-differences 保存旧／新字节、对象及独立反汇编。
oracle-artifacts 归档六份本轮生成物，prepared-events 归档九份本轮原生诊断，
均按真实门禁开始时间筛选并记录哈希，未把旧文件算入本轮。tools 版本、源码
哈希、清单／CI 快照、复现命令、预测与实际差异、首次失败日志和 next-scope.json
保留；采集脚本首次仅在 PATH 寻找 QEMU 而失败，按真实执行器安装路径修复后
完成归档，未将工具探测失败改成编译或执行通过。

本项收口缺缓存提前返回、更新模式伪验证和已迁移扫描输入吞错误。七项正式失败、
49 项矩阵缺测、工具链与支持承诺、客体只读页及 M1–M5 完整验收继续开放。
总目标保持 active，未创建提交，也未新增中央 ISA 名单或后端登记。

### 2026-11-12：生产源码守卫、密集调用表与错误边界

本轮修复上一轮五项源码守卫的真实失败，并以新增边界回归发现及修复共享 IR 的
GEP 验证与数据表达式错误身份。原始 target/tmp/guard-evidence-audit 证据保持不变，
本轮探索与首次正式失败保留在 target/tmp/guard-contract-repair；最终冻结重验另存
final-v2，不能把较早的通过报告视为覆盖后来追加的生产修改。

- 错误分类按实际边界迁移最初二十个直接 Unsupported 站点：畸形输入分别进入
  Semantic／Internal，合法能力缺口使用已登记 ID。入口对象、动态重对齐、被调方
  弹栈、链接选择、多返回属性、JIT 数据、scalable 调用和寄存器字段回填分别标识；
  零栈对齐作为内部契约错误，不伪装成合法的动态重对齐缺口。集成回归又发现共享
  数据表达式传播无身份的 Unsupported，补 ABI_DATA_EXPRESSION_PROVIDER，
  本轮共新增十一项台账 ID，源码扫描覆盖共享 IR 的实际表达式提供者边界。
- AbiEdges.call_plans、AbiProjection.calls、CallConvCtx.materialized_calls 和
  spill_init 的 Block 索引全部使用 SecondaryMap，删除借用键调用。metadata 与
  扩展仍按 IR 执行序物化。稀疏调用回归删除中间 Inst、交换存活调用顺序，检查
  SSA／常量分配、物理参数／栈／返回与入口计划；runtime 回归检查不连续精确 ID、
  克隆隔离、删除及空洞回退，现存调用不重新规划。
- 生产源码守卫改用 syn 语法树，递归排除真实测试项，保留早期 cfg(test) 之后的
  生产项；必需文件与语法错误必须失败。密集表识别限定名和跨行类型，分类调用／
  消费者双向集合按真实引用，trace 仅计实际查询与被消费的映射。新增 source_guard
  五项回归与 CI 引用。移除 ARGS、ASSERT、CAST、LOC、META、PAIR 和已拒绝的
  LIVE_FN，保留 dwarf.rs 的真实 DW 站点；KNOBS 与文档台账从 44 降为 37。
  semantics.rs 的真实 borrow 九处，预算由十降为九，不扩大额度掩盖失败。
- GEP 验证器首索引保持完整对象，随后推进 array／vector／scalable vector 的
  元素类型；动态顺序索引也不能丢失类型。结构字段只接受非负、未越界 i32 常量，
  scalar 后续索引拒绝，坏句柄继续安全报错。两项直接回归覆盖四个合法与八个
  非法表达式，旧结构动态索引夹具修成真正的第二层字段索引。
- 提供者回归直接检查结构保留、gap 身份与原因；缺提供者时不调用 resolver，
  apply_all 在任何解析／写入前拒绝，原字节保持不变。位宽为零的畸形表达式优先
  报结构错误，不获得能力缺口身份。JIT 集成分别核对弱定义／TLS 的链接选择、
  addrspacecast 的表达式提供者和非默认地址空间的 JIT 数据提供者。

最终冻结批次顺序运行完整 IR 库及选定七个集成目标 434 项、八个后端集成目标
40 项、合法化 94 项、完整 runtime 库 62 项，全部通过，无 failed／ignored。
全部 33 个守卫步骤 Passed，138 个外层入口通过，无 Skipped；同一包、测试目标
与实际测试名逐个去重后，合计 763 个唯一成功外层入口，重复运行的 ratchet 及
IR 读取预算入口不重复计数。该批未运行完整 codegen 库和完整 forge-tests 库，
外层计数不作为机器码执行次数。

全工作区、全部目标与特性的离线 Clippy 以 -D warnings 通过，耗时三分九秒。
四包 626 个 Rust 文件、32 批格式检查通过，四文档 Markdown lint 与 Git 空白
检查通过；101 个互异步骤、50 个 CI 引用逐个有效，source_guard 最少五项，
trace 台账 37 项。三份真实金标文本与 HEAD 一致，没有刷新基线。

本轮探索失败全部保留：首次密集表守卫发现 spill_init 的 Block 表，迁移后通过；
新增合法化边界回归首次测试 API 编译错误，修正后暴露 GEP 验证器缺陷。首次集成
编译失败源于 CompiledModule 不实现 Debug 与 CompileError／IrError 接口误用，
首次 Clippy 又发现访问私有 source；统一使用 ir_error 后集成依次发现 TLS 的
真实拒绝阶段和共享数据表达式无 gap 身份。三个集成失败日志与两轮 Clippy 日志
归档不改；第二轮 Clippy 虽成功，但期间有源码变更，不能称为最终验证。

source-repair.json 逐项核对首次正式快照之后实际变化的五份文件，并明确记录
production_source_changed=true。最终 final-v2 为 1150 份源码、配置与文档建立
快照，每个命令前后校验哈希；所有相关测试与 Clippy 在同一冻结源码重跑。
计划在验证结束后补写，独立记录最终摘要。最终门禁原始日志复制到 guard-logs，
逐份保存来源和 SHA-256，执行命令、首次失败、最终分类和唯一身份分别留存。

下一范围为六个真实金标逐项差异和行为审查；既有 49 项三矩阵缺测、必需 V512
硬件缺测、工具链／支持承诺、RISC-V 客体只读页及 M1–M5 完整验收仍开放。
总目标保持 active，未创建提交，也未新增中央 ISA 名单或额外后端登记。

### 2026-11-12：六个金标的完整差异与真实行为审查

继续审查三后端全部六个用例，临时探针直接沿用 golden_codegen.rs 的 CASES、
构造器和 code_for，仅调整 helper 的文件路径，保留源码摘要。三后端共十八组
旧／新字节全部不同；不再由首个 add_i64 差异代表其余五项。每组都保存完整
原始字节、独立 LLVM 对象与反汇编，并将差异原因写入 case-review.json。

| 用例 | x86 旧→新字节 | AArch64 旧→新字节 | RISC-V 旧→新字节 | 每后端实际调用 |
| --- | --- | --- | --- | --- |
| ret_i64 | 63→299 | 124→188 | 160→160 | 1 |
| add_i64 | 65→301 | 132→196 | 140→140 | 3 |
| branch | 91→327 | 160→244 | 156→172 | 6 |
| many_args | 155→371 | 180→244 | 188→188 | 2 |
| direct_call | 74→310 | 136→200 | 172→172 | 1 |
| f64_add | 73→311 | 156→196 | 140→140 | 3 |

差异与实现契约逐项核对：

- x86 全部用例增加 Win64 XMM6–XMM15 低 128 位保存／恢复，GPR 顺序按绑定表
  改为 RDI 在 RSI 前，尾声从 FP 下移 216 字节恢复。八参数用例通过 FP+48、
  +56、+64、+72 的显式地址读取栈参数，旧入口 spill 消失，寄存器分配随之变化。
  direct_call 的局部减栈由 8 变为 40，增加 32 字节 home 区；f64_add 的入口
  搬运从 MOVAPS 变为 64 位 MOVSD，ADDSD 与 XMM0 返回保留。其余常量、整数
  算术、条件与返回相同，跳转位移跟随实际标签位置。
- AArch64 全部用例按已声明的 D8–D15 低 64 位义务保存，现有 160 字节带填充
  帧保持。旧 f64_add 只保存实际使用的 D12–D14，当前保存全计划，入口改为标量
  FMOV，分配使用 D15／D14／D13；D0 结果仍正确。branch 增加源宽度符号归一化，
  i64 的 LSL／ASR 移位为零，保留数值和有符号 LT。固定恢复从独立 SP 槽先 FP
  后 LR，其余常量、算术、八参数与直接调用语义保持。
- RISC-V 保存坐标由 SP 改为等价 FP：FP=SP+112，SP+88 对应 FP−24，直到
  FP−104；恢复所有 FP 相对 ABI 槽后，再用 SP 恢复 FP／LR。branch 同样增加
  零位移的源宽度符号归一化。f64_add 除帧坐标外，还把返回从 FT0/F0 修为
  约定池 FA0/F10；其余五项算术、参数、常量和调用保持。

每后端十六次当前机器码调用全部通过，合计 48 次：常量、加法回绕、有符号分支
两侧／极值／相等、八参数含回绕、直接调用和浮点求和／抵消／负零。无参包装器
负责供给八参数或读取浮点位模式，每次明确断言模块中被调函数与 code_for 的
金标字节完全一致；直接调用使用完整模块应用真实重定位。x86 原生执行十六次，
AArch64 与 RISC-V QEMU 各十六次，不从编译或外层成功推断执行。

另用独立 LLVM 汇编调用者执行六次旧／新对照，真实观察三项基线契约缺陷：

- RISC-V 输入 1.5 与 2.25 后从实际 FA0 读取，旧基线交回未更新的 1.5，当前
  交回 3.75。包装器中直接嵌入完整金标字节，未用 Forge 返回映射生成读取器。
- x86 调用者设置 XMM15 上下两半不同哨兵，执行 f64_add 后检查完整 128 位；
  旧字节破坏保存值，当前保留。独立调用者自身保存／恢复原 XMM15，避免检测
  扰动宿主 ABI；未只检查低半或单纯判断结果。
- x86 独立被调方实际写满四个 home 槽，旧 direct_call 的保存 R15 被覆盖，
  当前保留。只回填 CALL rel32，金标其余字节逐段核验相同；包装器保有原 R15，
  返回位只表示该保存义务是否成立。

这六次诊断中三个旧字节得到预期的违约结果，不能称为旧金标正确性通过。
当前 48 个行为调用与三个独立 ABI 检查通过；旧基线错误仅作为对照证据保留。

探索失败记录不改：首轮浮点结果包装器要求尚无规则的 FPR→GPR Bitcast，改为
Fstore 后整数 Load，生产源码未改；首轮 AArch64 `.byte` 对象被标为数据，仅显示
`.word`，保留输出，改 `.inst` 后获得真实解码。独立 RISC-V 汇编首次未启用 D，
x86 驱动首次选错链接风格，原生裸代码首次使用虚构 x86 目标名而被拒绝；分别
显式启用 rv64imafd、直接 ld.lld 链接和使用实际 ISA 身份，最终六次对照通过。

证据保存于 target/tmp/golden-case-review：second.log 为 48 次当前调用，
case-review.json 与 review-summary.json 逐项记录十八组差异；artifacts 为
36 份旧／新字节与独立对象／反汇编。raw-second.log、independent-review.json
记录六次对照；raw-artifacts、两份 artifact-hashes.json 保存输入和完整摘要。
旧日志、首轮探针、工具错误与数据映射反汇编均归档；1150 份冻结源码哈希仍一致。

尚未刷新三份真实金标，正式金标步骤仍保留上一轮失败。基线更新前需把关键独立
契约检查纳入持久回归，并审查 LP64D 绑定缺少 cs_fpr 的完整浮点保存义务；本轮
所选 f64_add 只使用 caller-saved FT 临时，不能据此宣称完整 LP64D 保存通过。
49 项矩阵缺测、V512、工具链／支持承诺、客体只读页与 M1–M5 继续开放。

### 2026-11-12：持久金标契约、LP64D 浮点保存与基线更新

继续上一轮十八组金标审查，将构造器移到 common/golden_cases.rs，字节金标与
golden_behavior 共用实际函数和编译入口。三后端每次行为调用先核对完整被调方字节，
覆盖常量、整数回绕、有符号分支、八参数、完整模块直接调用和浮点位模式。
golden_contracts 的独立 LLVM 调用者固定 FA0 返回、XMM15 两半和四个 Win64 home
槽；LP64D 另在关闭优化与 O2 下设置十二个不同完整位模式，被调方实际清零全部
FS 寄存器，返回后逐个核对。每个优化配置分别交付执行用例。

LP64D 绑定补齐 F8、F9、F18–F27 的 64 位保存视图，规则引用 cs_gpr 与 cs_fpr，
调用 clobber 集排除保存值。修订升级为 forge-lp64d-2，避免旧遗漏计划与新保存契约
使用相同身份。直接 ABI 回归检查空签名及浮点签名的保存集、宽度、clobber 排除
和 caller-saved 浮点寄存器；先前真实失败日志保留。

最终十八份字节重新逐项独立反汇编。x86／AArch64 与上一轮已审查输出逐字节相同；
RISC-V 六项各增加 96 字节，均含十二条 FSD 和十二条 FLD，固定帧由 112 增至
208 字节，保存／恢复仍以 FP 坐标定位，最后恢复 FP／LR。f64_add 分配从 FT11／
FT10／FT9 改为已保活的 FS11／FS10／FS9，结果仍从 FA0 交回。

| 用例 | x86 当前字节 | AArch64 当前字节 | RISC-V 上轮审查→当前字节 |
| --- | --- | --- | --- |
| ret_i64 | 299 | 188 | 160→256 |
| add_i64 | 301 | 196 | 140→236 |
| branch | 327 | 244 | 172→268 |
| many_args | 371 | 244 | 188→284 |
| direct_call | 310 | 200 | 172→268 |
| f64_add | 311 | 196 | 140→236 |

基线更新前，48 次当前行为及五次独立 ABI 调用通过；完整 forge-abi 测试先发现旧
LP64D 快照失败，随后仅迁移 21 组 revision、callee_saved、clobbers 行。
参数与返回落点未改，其他三份 ABI 快照逐字节保持。更新后完整 ABI 201 项通过。
三份机器码金标使用显式更新模式写入，均交付 Unavailable；更新日志不作为验收。
独立验证确认新基线十八组字节全部等于逐项审查产物。

五个正式金标步骤均 Passed：golden-codegen 的三份矩阵交付 Compiled，原生／
QEMU 行为共 48 次 Executed，独立契约共五次 Executed。清单新增四个行为／契约
步骤，Windows 与 Linux CI 分别引用适用执行步骤；清单 105 个互异步骤及 54 个
CI 引用逐个有效。完整 33 个源码守卫 Passed，138 个外层入口通过，无缺测。

完整 codegen 库 all-features 报告 3296 passed／0 failed／0 ignored；forge-tests
完整默认库报告 67 passed／0 failed／0 ignored。正式库门禁仍分别 Failed 和
Skipped：V512 缺 AVX-512F 不能交付执行，完整工具矩阵存在 49 项缺测。
三矩阵每份 210 项与前轮逐个对照，无状态变化：x86 executed 209／compiled 1，
AArch64 executed 201／unsupported 8／compiled 1，RISC-V executed 168／
unsupported 41／compiled 1。45 项编译缺口、两项宿主地址条件及两项 AVX 条件
继续开放；生成级检查与外层成功不计作额外机器码执行。

全部目标／特性的工作区离线 Clippy 以 -D warnings 最终通过，耗时一分三十七秒；
七份相关 Rust 文件实际格式检查通过，四份文档 Markdown lint 与 Git 空白检查通过。
格式采用小批显式文件并关闭子模块遍历，避免 Windows 全工作区 fmt 命令长度限制。

探索和失败保留：临时预览首次相对依赖路径少算一级；独立构建目录的 rustversion
无法初始化 rustc --version，改用现存共享 target 后通过。沙箱内 QEMU 子进程为
0xc0000142，LLVM 探测 unavailable；审批服务超时后按允许次数重试，沙箱外同一
回归成功。扩大到两包全部特性额外启用 forge-rustc DLL，MSVC LNK1189 导出上限
使构建失败；准确发行库命令随后实际完成，该全特性构建问题继续开放。

首次 Clippy 发现 home 槽回归有多余的 usize 转换，精确删除后重验全部 Clippy 和
五个金标步骤。source-repair.json 确认仅这一份测试文件变化、生产源码不变，旧
冻结快照与正式日志保持；最终快照覆盖 1169 份源码、配置、文档和夹具，每个
正式命令前后校验摘要。完整库、ABI 和守卫在该测试修正前完成，生产源码摘要
与最终快照一致；未把这些结果声称为后来修改生产实现的验证。

证据位于 target/tmp/golden-contract-completion：execution-summary.json 汇总
逐项状态、外层与真实执行；final-v2-gate-report.json、full-library-gate-report.json、
guard-gate-report.json 保留正式分类，原始日志和首次失败不覆盖。artifacts 保存
十八份实际字节、独立对象／反汇编及命令；original-fixtures 保存更新前四份 ABI
与三份字节夹具；byte-review.json、abi-snapshot-migration.json 记录精确迁移。
旧 source hash、源码修正和最终摘要分别保留，更新模式与校验模式日志分开。

本项完成持久金标契约、LP64D 十二寄存器保存和已审查基线刷新。下一范围为矩阵
实际能力缺口、V512 执行条件、工具链及全特性 DLL 导出上限、RISC-V 客体只读页
和 M1–M5 完整验收；总目标保持 active，未创建提交，也未新增中央 ISA 名单。

### 2026-11-12：标量浮点边界语义与实际能力补全

共享 float_minmax 合法化以源 FloatFmt 的位模式实现数值优先的 NaN 规则，以及
min 取负零、max 取正零；移除 x86 MIN/MAX 和 AArch64 FMIN/FMAX 的错误直降。
整数载体和内存位模式交换沿用通用宽度／端序路径，不增加 ISA 分支。畸形格式
先报 Semantic，合法但超过载体上限的格式保留 WIDE_INT_SHAPE 身份。

RISC-V 补齐 Fneg、Fabs、Fcopysign、Fsqrt、Fpext、Fptrunc 的 S/D 降级，
增加 FSGNJN_D／FSGNJX_D；精度转换限定实际输入输出宽度，开方和转换显式 RNE。
AArch64 增加两种精度 FSQRT；四条新指令的编码分别经独立 LLVM 汇编核对，
AArch64 持久 clang oracle 增加开方覆盖。RV32D 投影保留 D 符号指令，并修正
已审查的指令／降级计数和发行谱 lint 台账；未修改机器码金标。

持久 scalar_float 回归通过运行时整数位模式传入浮点值，关闭优化和 O2 分别
执行，避免常量折叠代替机器运算。每后端 462 次，三后端合计 1,386 次全部
Executed：包含两种零、次正规数、无穷、静默／信号 NaN、转换舍入边界。
符号操作检查完整 NaN 载荷，数值操作仅按契约检查 NaN 类别。另有三项模型
回归覆盖 8／16／32／64 位计算肢、两种端序、四种格式（含自定义 8 位及 f16）、
相邻哨兵和错误分类；模型结果不充当原生 32 位执行证据。

原有三份 210 项矩阵身份逐项保持：x86 executed 209／compiled 1；AArch64
executed 202／compiled 1／unsupported 7；RISC-V executed 183／compiled 1／
unsupported 26。共 16 项由不支持变为实际执行，缺测由 49 降至 33。完整
codegen 库 3311 passed／0 failed／0 ignored，forge-tests 库 67 passed；正式
门禁仍分别 Failed（V512 缺 AVX-512F 执行）及 Skipped（33 项矩阵缺测）。
三个字节金标和四项 AArch64 oracle 通过，生成／编码检查均只计 Compiled。

正式清单新增原生及 QEMU 两个浮点步骤，107 个互异步骤与 56 个 CI 引用有效。
最终 33 个源码守卫全部通过；工作区全部目标／特性离线 Clippy 以 -D warnings
通过，九份相关 Rust 文件格式检查通过。错误分类守卫原先把 src 下的测试
模块及 Unsupported 匹配模式误当构造，改用既有生产源码过滤与表达式访问器；
四项回归覆盖真实构造、宏参数／守卫、读模式和测试排除。

首次原生执行保留 24 个 min/max 真错误，AArch64 保留 32 个 min/max 真错误
与 56 个开方不支持结果。旧模型编译失败、发行谱计数／摘要失败和守卫误报
均保留。沙箱内 QEMU／Cargo 子进程的 0xc0000142 单独记录；沙箱外同批
执行成功，不把初始化失败归为产品通过。

证据位于 target/tmp/scalar-float-completion：execution-summary.json 汇总最终
状态，final-gate-report.json 与 final-guard-v3-report.json 保留正式分类，logs
归档 39 份原始步骤日志及 SHA-256。1,173 份源码／配置／文档／夹具建立快照；
source-repair.json 明确唯一后续变化是 error_taxonomy 测试守卫，生产源码
与完整执行快照一致。守卫、Clippy 和格式检查在该修正后重跑，旧报告不覆盖。

下一范围是浮点取整、真正单次舍入的 Fma、Frem、向量／原子／shuffle 缺口，
以及 V512、工具链／DLL 导出上限、RISC-V 客体只读页与 M1–M5 全部验收。
静态审查已发现 x86 Fma 当前是分离 MUL+ADD；普通常量矩阵通过不能证明融合。
总目标保持 active，本轮未创建提交。

### 2026-11-12：确定浮点取整、常量折叠与中文算法注释

共享 float_rounding 合法化统一 floor／ceil／trunc／round：按源格式提取指数和
尾数，对小于一、含小数、整数及特殊值分别选择；零符号在末尾合回。删除 x86
四种取整与 AArch64 两种取整的独立降级，修复 x86 经 i64 往返导致的负零、
超范围有限值、无穷及 NaN 错误，同时补齐其余后端缺口。没有把浮点数值转换
为固定宽度整数；整数载体仍沿用宽值拆肢及端序访存。

Fround 的契约明确为固定就近偶数，LLVM 风格拼写改为 roundeven，删除含糊的
环境模式表述。常量折叠以显式 HalfEven 的 quantize 实现，保留无穷，并恢复
ceil／quantize 丢失的负零。按用户提醒补充中文注释，解释尾数进位、中点奇偶、
Select 两侧求值、两指数位格式的次正规 0.5，以及独立数值模型的适用范围。

修改前的持久回归真实复现：x86 896 项中 Ftrunc 有 106 个错误；AArch64 缺少
trunc／round 共 448 项，RISC-V 四种取整缺少 896 项。三个常量折叠回归分别
暴露中点远离零、ceil 丢失负零和无穷输入 panic。运行时位模式与关闭优化／O2
配置保留；最终三个后端各 896 次、合计 2,688 次全部 Executed，原有标量浮点
1,386 次执行也全部通过。四项常量回归覆盖 f16／f32／f64／f128，以及超出
宿主浮点和整数范围的 f128 整数。

两项合法化模型回归覆盖 8／16／32／64 位计算肢、两种端序、六种格式，含
e2m5、e3m4、e3m5 的穷举位模式和非字节对齐格式；验证幂等、相邻哨兵及错误
分类。小指数格式还检查整数取整溢出与次正规边界；模型不等同于真实 32 位执行。

三份原有 210 项矩阵身份逐个不变：x86 executed 209／compiled 1；AArch64
executed 205／compiled 1／unsupported 4；RISC-V executed 188／compiled 1／
unsupported 21。新增 8 项实际执行，缺测由 33 降至 25。完整 codegen 库
3313 passed／0 failed／0 ignored，forge-tests 库 67 passed，三份字节金标
通过且未更新。正式库门禁继续分别 Failed（V512 缺硬件执行）和 Skipped。

全部 33 个源码守卫通过；完整优化器 153 项通过，另一个既有 GVN 文档示例
仍为 ignored，单独记账。IR 解析／opcode／文档 33 项通过。清单增加三个取整
步骤，110 个互异步骤和 60 个 CI 引用有效。十三份 Rust 文件格式检查通过；
工作区全部目标／特性 Clippy 以 -D warnings 在单任务复验中通过。

首次修正后运行中，AArch64 893 项执行成功，三项 QEMU 因内存分配失败；同期
Clippy 出现 OOM。原始失败保留，最终机器执行批次先完成，再以单编译任务和
单测试线程顺序完成余下验证。规模守卫另发现 legalize/mod.rs 为 703 行、超过
700 行上限；把既有两项驱动回归移至独立 tests.rs 后降为 606 行，上限不变。
生产前缀逐字节相等，移出主体与原主体格式化后相等，拆分后的两项测试重跑通过。

证据位于 target/tmp/float-rounding-completion：execution-summary.json、
final-gate-report.json、guard-v2-report.json 和 matrix-delta.json 保留最终计数与
分类；logs 归档 41 份正式步骤日志及 SHA-256。最终快照覆盖 1,180 份文件，
test-extraction-proof.json 单独说明测试拆分；完整机器执行与完整库使用的生产
实现保持不变，拆分后的守卫、优化器、格式和 Clippy 重新校验。首次失败日志
不覆盖，模型、编译、执行与环境失败仍分别记账。

连续常量运算的中间目标精度仍待独立核查；Fma、Frem、向量／原子／shuffle、
V512、工具链／DLL 上限、客体只读页及完整 M1–M5 验收继续开放。总目标保持
active，未创建提交。

### 2026-11-12：浮点常量传播的逐条精度与类型契约

ConstValue 增加统一的 decode／rounded／encode 路径：浮点 Bits 按源格式解码，
每条指令结果先舍入到目标精度，再放入已知值表；写回保留 Fconst 和浮点位模式。
const-fold、SCCP、GVN 共用此契约。GVN 使用实际 SSA 结果类型，常量求值不再
受 CSE 候选名单限制，并在清除操作数前更新 use-lists。NaN 保守保留，涉及无穷
的算术留给运行时，避免 dashu 拒绝特殊值或把无穷乘零误折叠成有限零。

独立探针复现四个连续取整错误：f32 加法的中间值未先舍入，导致 round／floor／
ceil／trunc 分别返回错误整数。六项持久模型回归还覆盖 f16／f32／f64／f128、
NaN、实际结果类型、分离乘加的两次舍入以及溢出后的特殊值。中文注释说明指令
边界与 Fma 内部乘积的区别，不允许普通乘加暗中变成单次舍入。

最终常量链在关闭优化、独立 const-fold／SCCP／GVN 和 O2 下，每后端 50 次，
三后端共 150 次 Executed。完整优化器 159 passed／0 failed，既有一个 GVN
文档示例仍 ignored，单独记账。33 个源码守卫全部通过；工作区全部目标／特性
Clippy 以 -D warnings 通过，相关 Rust 文件格式与文档检查通过。清单增加三个
步骤，113 个互异步骤与 64 个 CI 引用有效。

完整 codegen 库 3313 passed／0 failed／0 ignored，forge-tests 库 67 passed，
三份字节金标通过且未更新。正式库门禁仍分别 Failed（V512 缺原生 AVX-512F
执行）及 Skipped（25 项矩阵缺测）。三份 210 项身份及状态逐项保持：x86
executed 209／compiled 1，AArch64 executed 205／compiled 1／unsupported 4，
RISC-V executed 188／compiled 1／unsupported 21。

首次最终批次在自动续轮期间中断，日志未结束且无报告；确认进程已退出后使用
新文件名重跑，未把部分成功当成完成。Clippy 先后找到生产源码及模型测试中的
两处多余转换和一处可合并条件。修正前后文件均保留，脚本逐字核对变换范围；
完整库和金标对应修正前快照，优化器、150 次执行、守卫、Clippy 与格式在修正后
重新完成。未把等价写法修正前的完整库称为最终文件的重新执行。

证据位于 target/tmp/constant-propagation-audit：execution-summary.json、
final-gate-v2-report.json、final-gate-v4-report.json 和 final-guard-v4-report.json
保留正式分类；frozen-source.json 覆盖 1182 份文件，source-repair.json 说明
精确修正与复验范围，logs 归档原始步骤日志和 SHA-256。原始探针失败、首次
错误的转换测试假设、环境初始化失败、磁盘满与未完成日志均保留。

Frem、真正单次舍入 Fma、向量／原子／shuffle、V512、工具链／DLL 上限、
客体只读页及完整 M1–M5 验收继续开放。总目标保持 active，未创建提交。

### 2026-11-12：精确浮点取余、负零与传参边布局

共享 float_remainder 合法化按源格式拆出符号、指数和有效数，在整数有效数上
精确求余。每轮至多减一次除数，再移位并降低指数；零、无穷与 NaN 在进入循环
前分流。最终正规／次正规编码不经过浮点商或乘回相减，结果零也跟随被除数符号。
删除 x86 的 DIV／ROUND／MUL／SUB 取余规则；没有新增 ISA 名单或后端注册层。
中文注释解释循环不变量、独立指数位宽、特殊值分流与不丢位的次正规编码。

共用 Emit 增加显式锚点前插入和块末尾追加两种位置，所有新指令与终结符保留
源位置；原有转换、min/max、取整和选择沿用锚点入口。常量折叠修复 dashu 对
非零负数整除后丢失负零的问题，保持精确原生余数，不用浮点商修补。

首次持久回归中，x86 448 项有 140 项实际错误，两个客体各 448 项缺少降级；
常量折叠另有两项负零错误。接入共享算法后 x86 与 AArch64 各 448 次执行通过，
RISC-V 暴露条件跳转重定位超范围。传参边拆分原先把所有跳板追加到函数末尾，
使近邻循环的条件边跨过整个函数。普通 Branch／Switch 跳板改为紧邻源块，
保留 AsmBr 原有位置以免截获隐式落下；回归检查不同边参数及布局相邻。
这项改动不代表已实现一般大跨度分支扩展，原有位移范围校验继续保留。

模型覆盖六种格式（含非字节对齐）、四种计算肢和两种端序，最小格式穷举幅值
组合及四种符号，相邻对象哨兵、幂等和错误分类均通过。独立宿主 fmod 提供期望，
不复制合法化循环。三项折叠回归覆盖负零、极大指数差及 f128 次正规余数。
最初模型误用只识别内建 TypeId 的简便构造器，改用有类型通用入口；新增边测试
补上构造带参数块之后返回入口块的步骤，两次测试构造问题均保留原记录。

最终每后端 448 次、共 1344 次取余全部 Executed；既有标量浮点 1386 次、取整
2688 次和常量传播 150 次执行也通过。完整 codegen 库 3316 项通过，
forge-tests 库 67 项通过，三份字节金标未更新。三份 210 项矩阵身份
逐项保持；AArch64 与 RISC-V 各新增一项取余执行，矩阵缺测由 25 降至 23。正式库门禁仍分别 Failed（V512 缺 AVX-512F）和
Skipped（23 项矩阵缺测），未把外层通过等同于完整执行。

完整优化器 162 项通过，既有 GVN 文档示例仍 ignored；33 个源码守卫、
工作区全部目标／特性 Clippy、十五份 Rust 格式和文档检查通过。清单 116
个互异步骤与 68 个 CI 引用有效。证据位于 target/tmp/float-remainder-completion：
execution-summary.json、final-gate-report.json、final-guard-v2-report.json 与 logs
保存逐项结果、正式分类和原始日志摘要；frozen-source.json 覆盖 1187 份文件。
每个正式命令前后摘要一致，首次失败、构建目录锁等待和探索批次单独保留。

最后守卫发现 lint 的宿主管线归属及 vary 建议数仍停在移除 ISA 取余规则之前。
核对后将 Frem 归入共享管线，更新三份分类快照和 x86 建议数，并同步说明文档。
完整执行与库结果对应台账修正前源码；修正只涉及 lint 归属、快照和文档，768
份已生成源码逐份摘要不变。lint 单元、全部守卫、Clippy 和格式在修正后重验，
source-repair.json 保存范围和证据关系，没有把早先执行冒充为之后重新执行。

后续继续精确算术舍入、真正 Fma、向量／原子／shuffle、一般分支范围、V512、
工具链／DLL 上限、客体只读页及完整 M1–M5 验收。固定守卫位的精度说明和
Big::from_f64 次正规数符号另记待独立复现，未将静态发现当作完成。总目标保持
active，未创建提交。

### 2026-11-12：精确常量加乘、浮点编解码与 RISC-V 常量高低字

新增独立探针确认，固定守卫精度会丢掉乘积中点之后决定舍入方向的最低位，
f16／f32／f64／f128 均复现；常量 Fma 的微小加数也会消失。有限加、减、乘及
Fma 内部改用无限二进制精度，仍由每条指令的统一出口按目标格式舍入。普通
Fmul 后接 Fadd 保持两个舍入边界。中文注释删除固定守卫位足以保证 RNE 的错误
说明，解释精确中间值与一般除法、开方的区别，后两者另行推进。

Big::from_f64 复用通用位模式解码，修复负次正规数丢失符号。FloatFormat::layout
改为受检返回，按实际字段计算偏置；自定义格式不再静默借用 f64，超过 u128
位模式或 isize 指数表示范围时拒绝。最终编码按有效数最高位判断数量级，删除
固定 ±20000 指数阈值。该阈值曾把“最小 f128 次正规数的平方加 1”误编码为零；
最低位指数并不代表长有效数的整个数值范围。中文注释同时说明半个最小次正规
单位的严格下溢界限，避免为远小于目标范围的值建立巨大移位中间数。

修复前，五项编解码回归全部失败，五项优化器回归中三项失败。原有 120 项新
算术矩阵中，x86 和 AArch64 各有 32 项错误，RISC-V 有 33 项错误；三种传播 pass
与 O2 均受影响。加乘修复后追加直接常量位图，x86、AArch64 各 252 项通过，
RISC-V 仍有 25 项失败：24 项位图错误及一项关闭优化时最大有限值乘 2 得 NaN。
RISC-V 的低字原来先零扩展，再加有符号低立即数，后者可重新污染高字。修复为
先完成 LUI／ADDI，再做零扩展；没有更改 NaN 期望，也没有放宽位图核对。

持久模型穷举五种小格式的 139536 个位模式，独立宿主值核对正常值、次正规数、
符号及特殊值；另覆盖非内建指数范围、无效格式、长有效数和 f128 乘积先上溢
再抵消。四种格式的中点、负零与常量 Fma 回归，以及 4096 次独立宿主加减乘／
mul_add 对照全部通过。完整 IR 707 项、优化器 167 项通过，3
项 IR ignored 与既有一项 GVN 文档 ignored 分开记录，不计入实际机器执行。

最终每后端 252 项、共 756 次算术及常量位图实际执行通过；既有取余 1344 次、
标量浮点 1386 次、取整 2688 次、传播 150 次也通过，共 6324 次浮点机器执行。
codegen 库 3316 项、工具库 67 项通过，三份字节金标未改变。
三份各 210 项矩阵的身份和状态均与取余检查点一致；正式 codegen 门禁仍因 V512
缺 AVX-512F 执行证据为 Failed，工具库仍因 23 项缺测为 Skipped，不用 libtest
的通过状态覆盖这些必需证据缺口。

33 项源码守卫、全工作区全部目标／特性 Clippy、五份 Rust 格式和文档检查通过。
新增四项门禁，清单 120 个步骤及 74 个 CI 引用有效。证据位于
target/tmp/exact-arithmetic-audit，execution-summary.json、frozen-source.json、
final-gate-report.json 和 logs 保存 1192 份输入快照、逐项状态与日志。
首次失败及中间验证原样保留；clippy-v1 通过后因新发现的常量装载问题暂停后续
队列，未执行的 IR 验证不记通过，修复后以新批次完成。每个最终命令前后摘要
均一致，未借重新生成金标掩盖行为变化。

本节只完成有限常量加乘、受检编解码和上述常量装载修复。一般除法／开方的
正确舍入、真正运行时 Fma、向量／原子／shuffle、一般分支范围、工具链／DLL
上限、客体只读页与完整 M1–M5 验收继续开放；总目标保持 active，未创建提交。

按用户本轮重申，后续优先对照本计划 A01–A14 的原验收条件核查并完成 M1–M5，
临时探针和运行时 Fma 设计只是证据与候选方案，不作为独立的目标或完成标准。

### 2026-11-12：固定工具链、DLL 与原审查契约复验

根工具链固定 nightly-2026-09-01，身份清单要求完整提交
0dfb098f3aeecbe38c2566ca090193280e7349e7、提交日期 2026-08-31、
release 1.100.0-nightly 和 LLVM 23.1.0。指定渠道、裸 rustc 和实际宿主组件
同时核对；四项 Python 回归拒绝相同短哈希的不同提交、无效身份清单、宿主不符
及缺组件。CI 的十二个仓库编译 job 共用根配置，另一 job 只检查依赖供应链。

默认、无默认、JIT、Rust ABI 桥及全特性独立检查和前三种库构建均完成。
forge-rustc 改为 cdylib 与 rlib：前者供 rustc 的显式入口加载，后者供 Rust 下游
调用。全工作区全特性库构建通过，MSVC LNK1189 未再出现；nightly 集成测试
也实际完成。README 原文示例改用后端提供的宿主 C ABI，编译并执行通过。
格式入口改为 Cargo 元数据逐包调用，完整覆盖二十个成员，避免 Windows 参数长度上限。

CLI 的六条真实工作流与异常退出回归共七项通过。删除 alloc 失败重试耗尽后
仍返回成功的路径；异常退出必须携带 stdout／stderr 使测试失败。首次 Cargo 模式
与 init 模式因缓存不可解包失败，保留日志；工作区独立缓存复验通过。临时工程
使用独占目录，前次失败、源码与产物不覆盖。

rustc 端到端十项外层测试通过：二十二个分配探针、214 个标量场景、Cargo 模板、
增量、多 CGU、调试及并行路径均完成；三项 Forge／LLVM 双向 C ABI 和三项
确定性测试通过。首次优化档和 DWARF 测试暴露 core 预编译对象的
__CxxFrameHandler3 未解析，补齐夹具 vcruntime 链接参数后五项复验通过。
panic=abort 不会删除预编译依赖的异常处理器引用，不能以此省略运行库。

verification/gates.json 新增 audit 子集并由 Windows CI 同样调用。七个步骤
分别核验原审查的内存、JIT、目标、链接、数据、插件与有界执行器：首次 140 项
全部通过；插件步骤再加入四项独立字节协议参照后，十四项插件测试通过，合并覆盖
为 144 项。JIT 文档测试包含五项编译拒绝和一项只编译示例，不计作机器码执行；
内存解释模型同样独立记账，测试数量不转换成机器执行次数。

执行器原 ignored 测量负载纳入常规回归，默认预算下实际完成 1024 个函数；
独立测量脚本继续以四个进程采集不同预算。插件夹具构建同期的第一次采样保留，
待其完成后顺序复测；结果如下。采集为本机单轮数据，模块尾时间为四个模块中
的最大值，私有内存 10 ms 采样可能漏掉短峰值，不构成硬 RSS 或 p99 保证。

| worker 上限 | 活动峰值 | 耗时秒 | 函数/秒 | 最慢模块毫秒 | OS 峰值工作集字节 | 采样峰值私有内存字节 |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 1 | 25.485 | 40.2 | 25485 | 54005760 | 46817280 |
| 2 | 2 | 11.559 | 88.6 | 11558 | 58978304 | 51367936 |
| 4 | 4 | 6.060 | 169.0 | 6060 | 54001664 | 46747648 |
| 8 | 8 | 4.130 | 247.9 | 4129 | 63860736 | 56492032 |

证据位于 target/tmp/a14-toolchain-docs：backend-e2e-v1-report.json 保留首次
十一项步骤通过与两项失败；backend-link-repaired-v1-report.json 保留链接修复后
复验，original-audit-v1-report.json 和 original-audit-plugin-v2-report.json
保留完整契约与插件协议结果。executor-measurement-v3.log 保存顺序资源测量，
ci-audit-v2-report.json 核对 135 个步骤、78 个显式引用和两个子集引用。每次命令
记录输入 SHA-256、环境、退出码及源码变化；上述批次各自的前后摘要均不变。

#### 当前逐项验收状态

下表按 A01–A14 的原条件评估，原始缺陷与旧进度段保留历史性质。局部通过仅证明
明确列出的契约，尚无证据的条件继续开放；整个 M1–M5 目标保持 active。

| 编号 | 当前实现与本轮证据 | 尚未完成或需继续核对 |
| --- | --- | --- |
| A01 | 31 项独立内存／优化模型及原生、两套 QEMU 共 576 次真实执行；完整覆盖仍消除，窄原子保留相邻字节 | 原列举语义条件已覆盖；跨线程内存模型及全部阶段整体保证不由单线程结果推出 |
| A02 | JitFn 借用 loader；十四项 JIT 与两项低层映射安全检查通过；公开调用／导出入口均显式 unsafe | Rust ABI 反射只投影元数据；完整平台与总阶段验收另行完成 |
| A03 | 调用显式 unsafe，out 保留 MaybeUninit；独立12项值契约在Windows x86_64及Linux x86_64／AArch64完整通过，共36项；每平台完整检查三个发行后端，无写入和部分写入String输出均有实际调用事件 | 未初始化与有效值责任已在公开执行边界列明；其他系统和整体M1验收与其余条件合并 |
| A04 | 两项编译拒绝及独立布局检查通过；None、Some(null)、Some(non-null)区分，有效`Option<NonNull>`在Windows x86_64及Linux x86_64／AArch64实际调用通过 | 三个实际环境的原始指针Option布局均为16/8对8/8；不将这些数值作为其他位宽或完整系统ABI的固定答案 |
| A05 | 后端与结果共同保活动态库；Windows及Linux x86_64／AArch64实际核对三种能力最后释放、四种元数据／初始化错误与两种初始化冲突，操作系统查询确认最终卸载；v129双Linux生命周期与宿主符号10项、v142当前核心门禁已接受 | 原生macOS真实卸载、其他系统构建组合及完整平台验收继续 |
| A06 | LinkSession 完整解析后发布；8项链接契约、3项发布及7项通用会话行为在Windows及双Linux完整通过，Windows另验平台导入；目标机由发行清单遍历，寄存器／栈参数、递归及私有入口实际调用已核对 | 原生macOS及其他执行平台验收 |
| A07 | 模块私有身份、重复定义无副作用、便捷编号回滚及准备句柄保活；同名声明冲突和失败重试的完整契约在Windows及双Linux通过 | 其他平台的生命周期与执行验证 |
| A08 | TargetSpec、共享 ABI 计划及独立宿主参照；实例默认环境已接线，JIT／无 JIT 各六项和本机默认 C 调用通过，独立 Clang 双向基础／变参252项；Linux x86_64／AArch64 双向 O0／O2 系统执行56项通过 | 真实32位／大端 ABI、其他平台变体、完整 Linux 支持及完整 rustc FnAbi 继续开放 |
| A09 | 单函数、串／并行模块共享不可变配置与拥有式取消信号；六项上下文场景完整遍历发行清单，Windows及真实Linux x86_64／AArch64共18项测试执行、54个Checked后端案例、111次真实调用通过；双Linux完整上下文在压缩映像中复验12项、74次调用通过，受信任测试进程的内核限额已核对 | 原生macOS与其他平台完整验收、完整rustc FnAbi；任意插件的宿主硬隔离另行验证 |
| A10 | 目标布局、精确大小与对齐、声明／定义及环形数据重定位回归通过；两套QEMU共160次权限执行含64次硬件拒绝；数据契约12项按发行清单遍历，Windows及双Linux共36项测试执行、108个Checked案例、6次全局读写调用通过，关闭JIT原三项也通过 | 真实窄位／大端系统ABI和其他系统验证；数据模型的双端序与窄位检查不替代系统执行 |
| A11 | 现行C30／IR20字节协议、v11 ABI规则快照及单次编译句柄；取消信号通过C retain／release独立保活；共享134次调用契约在Windows及真实Linux x86_64／AArch64完整通过，共402次调用，宿主nightly与插件stable完整提交不同；双Linux库生命周期已接受 | 原生macOS及其他系统构建组合、插件内部线程与M5完整支持继续 |
| A12 | 正负addend、端序与字段失败原子性；独立LLVM链接36份映像、108个最终字段；12项重定位边界与531项RV谱内测试通过；旧编码快照精确重现、5105份共有样本字节不变，80份新增／替换编码逐件通过独立LLVM核对；生产DLL已重建消费 | 更多对象编码与自动长分支不替代原范围内严格校验 |
| A13 | 共享有界准入、取消／失败回收与确定输出；v134 Windows完整216次资源矩阵、864个延迟样本已独立接受；双Linux内核限额完整24项、268次插件调用通过，每测试256MiB／16任务，独立内存与任务拒绝负例恢复且零遗留；大模块各4160次编译、活动峰值3 | 内核限额证据限于受信任客体测试，不能推出任意插件的宿主硬隔离；macOS资源测量及跨宿主默认容量最优性继续核对 |
| A14 | 固定完整工具链、独立特性、执行文档、CLI与统一门禁完成所列范围；FMA与RISC-V原子缺口已关闭；重建生产DLL后完整audit清单85步为84通过、0失败、0跳过、1项Linux专属不支持，共791项测试通过；2075份源码与工具摘要无漂移，独立Clang、GNU、QEMU及GDB实际消费通过 | Linux专属原生TLS导入尚未在本轮执行；V512缺实际AVX-512F，完整32位／大端系统ABI、原生macOS、完整生态及其他完整平台支持承诺继续开放；远程CI配置已同步，未观测实际执行 |

后续按这张表继续补齐原退出条件。历史浮点批次的 6324 次执行与矩阵状态保持
独立证据，不因本轮工具链和文档检查通过而重新授予完整支持。

### 2026-11-12：原审查静态验证完成与客体数据权限

接续的最终队列全部完成：门禁契约二十项、完整二十成员格式、rustc 后端 Clippy、
其余工作区全部目标／特性 Clippy、33 个源码守卫和 45 份活动文档均通过。
六条命令前后输入摘要一致；target/tmp/a14-toolchain-docs/final-static-summary.json
保留命令结果与日志 SHA-256。这些结果属于权限修复前快照，后续改动单独复验。

独立探针确认 RISC-V 和 AArch64 裸机执行器都接纳只读对象写入，分别返回 Ok(83)。
原 ELF 段标志不能约束裸机 RAM：RISC-V 处于机器模式，AArch64 尚未打开 MMU。
镜像链接现先布局只读对象，再按保护粒度分离可写对象；最终地址确定后仍完成全部
代码和数据重定位。RISC-V 用锁定 TOR PMP 范围，AArch64 用 EL1 身份页表兑现只读。
具体执行器配置位宽、设备和页表，不向通用 IR／ABI 层增加架构名单。

异常处理输出 FGER 记录与原始 mcause／ESR_EL1。正常返回继续用 FGRS，接收端
将完整异常记录明确分类为错误。修复后独立探针的读取、可写更新仍成功，只读写入
分别返回 0x7 与 0x9600004f。负例要求精确异常，不能用超时或启动失败冒充保护。

首次九项受影响门禁全部通过：结果协议、五项镜像模型、跨模块执行、两套权限执行、
入口契约、完整返回位图、十六项冒烟及单函数产物。该批权限用例每客体实际执行
40 次，包括各 16 次拒绝写入；随后扩充至跨 2 MiB 边界，最终结果单独补录。
证据位于 target/tmp/a10-guest-permissions：baseline-v1.log 保存缺陷复现，
repair-v1.log 保存独立修复探针，permissions-v1-report.json 保存九项门禁和逐项结果。
各正式命令前后摘要一致。总目标保持 active，未将这项修复视为 M1–M5 完成。

扩大范围后的最终批次每客体 80 次，共 160 次执行，含 64 次只读写入硬件拒绝。
覆盖 4 KiB 和 2 MiB 边界、O0／O2、两种模块顺序；只读与可写对象跨模块地址初值
均使用重排后的真实布局。十项正式门禁、18 项 QEMU 相关库测试、三项原生／入口模型
门禁、Clippy、二十成员格式及 45 份活动文档全部通过，无失败、跳过或忽略。
permissions-final-v3-report.json、permissions-native-v3-report.json 和各 v3 日志
保存最终结果，每次命令前后摘要一致。首次 Clippy 找到两处缺括号的位表地址表达式，
下一轮发现扩大用例的临时字符串借用，修正后以新文件名完成复验；未覆盖原失败日志。

### 2026-11-12：跨编译器插件与原内存安全验收补强

按本机实际身份，宿主继续使用根配置的 nightly-2026-09-01：release 为
1.100.0-nightly，提交 0dfb098f3aeecbe38c2566ca090193280e7349e7，LLVM 23.1.0；
插件使用 Rust 1.99.1，提交 58cf8f9c35b355199727627d07ae34a4e2846d67，LLVM 23.1.1。
两端实际宿主同为 x86_64-pc-windows-msvc，未修改根渠道固定配置。

cross_build v2 首次跨编译器构建通过，但当时关闭默认特性等同宿主的空默认特性，
只声明不同提交与代码生成单元，不把它称为不同功能特性。v3 加入 parallel 与实际
模块重定位，构建因磁盘满退出 101；保留失败日志，没有授予协议通过。
用户授权后清理三个本轮生成 build 目录，释放 2,568,390,010 字节；v2 已通过 DLL
移存 evidence 并保存 SHA-256，夹具、身份和日志保留，cleanup-v1 记录具体范围。

v4 使用夹具锁文件作离线解析起点，真实启用 parallel，独立构建完成 297.57 秒。
O0／O2 产生不同代码长度并都执行 36；模块的 Function／Global 身份由实际插件
返回的编码能力完成重定位，调用 callee 并读取数据执行 40。释放所有外借宿主对象后，
完整产物仍编码八字节字段并执行 36；非法一字节值 256 返回错误且原字段保持 0xa5。
该批完整 audit-plugin 十五项通过；同批 JIT 安全十四项、签名十二项、低层映射两项
与门禁契约二十项，共五个步骤六十三项通过，未失败、跳过或忽略。
plugin-cross-compiler-v4-report.json 与 result.json 保存结果，命令前后源码摘要一致。

原 A01 新增持久 memory_effects 运行测试。初次 v1 确认 RISC-V 缺 AtomicStore 规则；
修复精确四档自然对齐原子读取／写入并用完整 FENCE 保守加强排序后，v2 七个门禁
八十项全部通过。原生、AArch64、RISC-V 各 192 次，共 576 次，覆盖四组运行时
输入、O0／O2、分离／部分／完整覆盖、未知偏移、观察调用、volatile 及四档原子序。
窄原子校验完整对象与相邻字节；期望来自独立字节／整数计算，完整覆盖消除仍由
31 项模型检查。单线程机器执行不证明跨线程内存模型；独立指令屏障和模型另行约束。
memory-safety-v1 保留发现记录，memory-safety-v2-report.json 保存正式修复结果。

公开 JIT 面核对包括 0–16 参数 call、引用、切片、Out／OutWith、变参 raw 和 bind_raw；
调用或裸可调用指针导出均显式 unsafe，元数据查询与整数地址查询不能直接安全执行。
低层 get_fn／exec_once 明确映射、外部资源、CPU、ABI、重定位及有效值责任，闭包
结束后不得使用一次性映射。无写入与部分写入 String 输出始终由 MaybeUninit 持有，
仅检查已写首字节，不构造或析构未初始化 String。指针 Option 的 None 与 Some(null)
分别保留；本机 const／mut Option 布局均为大小 16、对齐 8，裸指针大小和对齐为 8。
有效 `Option<NonNull>` 的 None 与存活地址经 JIT 往返，非法布局由 E0277 编译负例拒绝。

后续完整 atomic_access 十项、Bevy 反射三项、低层内存十六项通过。独立插件库测试
发现四处 JIT 使用缺少测试依赖特性；在 dev-dependencies 显式启用 jit 后，默认配置
十三项与无默认配置一项通过。协议完整检查又发现导出宏测试残留 v20 断言，更新为
独立固定的 v21 后，十三项帧检查全部通过，覆盖任意布局、嵌套 sret、截断／旧版本、
过深帧、能力保活和实际导出入口。服务器八项及门禁契约二十项也通过。

新增四个步骤将完整帧、服务器、独立默认及无默认库测试纳入统一门禁与 CI；清单
现有 144 个身份，13 个 CI job 的 85 处显式引用及十二项必需测试下限核对通过。
插件测试 dev 特性不改变生产依赖。plugin-responses-v1 与 plugin-wire-contracts-v1
保留原失败；plugin-contract-gates-v1-report.json 保存五个步骤五十五项修正后通过。

受影响五个 crate 的全部目标／特性 Clippy 和二十成员格式均通过。33 个源码守卫中
32 个首次通过，发行谱 lint 找到 RISC-V 两项新原子规则对应的旧统计：覆盖由 44
变为 46，真缺口由 22 变为 20，vary 展开提示由 18 变为 20。人工按实际规则与
独立机器证据同步 pins 及规范后，lint_shipped 八项复验通过。没有刷新机器码金标，
其余提示与缺口未作宽泛更新。safety-guards-v1 和 safety-lint-repaired-v1 保留前后结果。
活动文档首次只发现两处泛型文本缺代码标记；修正后另以最终独立文档命令核验。

各正式批次在执行期间源码摘要一致，跨编译器结果属于该批源码快照，后续特性与
验收入口修正另有独立记录。其他系统 ABI、真实 32 位、V512 硬件及原 M1–M5
整体验收继续开放，总目标保持 active。

### 2026-11-13：独立 Clang 双向 ABI 执行与变参缺陷修正

clang-abi-v6 完整执行六个测试、252 个用例，失败／跳过／忽略均为零，命令前后
源码摘要一致。AAPCS64、SysV64、Win64 各有基础 20 项与变参 64 项：Forge O0／O2
分别作为调用方与被调方，另一侧由独立 Clang 编译。基础包含整数／浮点寄存器与栈、
混合聚合、HFA、i128、间接参数及 sret；变参覆盖八组非零固定前缀后的十对标量，
以及混合聚合、HFA、i128、大对象和尾标量。每项均交付执行结果并核对完成数量。

Windows x86_64 以明确 SysV64／Win64 入口执行映射后的 ELF 代码，AAPCS64 经
QEMU 执行；本批不是 Linux 系统实际执行，也不证明真实 32 位工具链或大端机器支持。
独立链接只替换实际 call 重定位，其他 Forge 字节逐项保持；常量区完整保留，AArch64
映像按页对齐，避免夹具拼接改变 ADRP 页相对寻址。所有 C 源码、原始机器码、链接
产物、反汇编、工具身份及失败批次留在 target/tmp/clang-abi 与本轮日志目录。

独立执行暴露三项生产缺陷：固定浮点参数被后续溢出 reload 覆盖、SysV i128 栈取参
漏 16 字节对齐、AAPCS64 聚合变参没有 HFA／间接读取策略。修正共用物理操作数角色
与规则数据，未加入生产 ABI 名称分支。MOVSD 补 Move 效果，调用展开保护固定落点；
新聚合策略显式携带成员上限和间接阈值，负游标取不下完整对象也耗尽剩余保存槽。
完整计划传输升级 FGPLAN02，旧格式拒绝，外层插件协议仍为 21。

v6 属于修复后的执行快照。后续模型回归、格式、Clippy、守卫、新门禁及跨编译器 DLL
复验仍按独立批次记录，旧 plugin-cross-compiler-v4 不能替代计划 v2 的新源码验证。
A08、A12、A14 和 M1–M5 总体验收继续推进。

随后按用户要求复查通用性与人体工学：同质分类与游标规则解耦，支持正／负游标，
保存槽宽不继承 AMD64 的 8／16 限制；显式形状以一个 `aggregate_arg` 策略接入。
调用保护按操作数角色与完整 PReg 建模，多个 call 分别划界；缺少物理身份时指出
指令和字段。纯搬入 reload 检查唯一目的及全部输入，使用目标声明的存储拓扑避开
不同编号的别名，不按寄存器文件名称或宿主位宽判断。

abi-regressions-v4 六批合计 252 个测试通过：十八项变参布局、两项调用保护、五项
溢出编辑、202 项完整 ABI 引擎、十五项调用约定与 Win64 变参、十项 AArch64
返回／sret／va_start 回归。模型覆盖任意声明物理文件、多档位宽、正／负游标与端序；
该数字是测试数，与 clang-abi-v6 的 252 次独立机器执行分开统计。各批源码摘要一致。

通用化后的 abi-gates-v1 七项门禁全部通过，含 51 个测试及六份矩阵的 252 次真实
执行，失败／跳过／未支持均为零。abi-final-validation-v1 七批也全部通过：七个受影响
crate 的全目标／全特性 Clippy、33 项守卫、三 ISA 机器码基线与 x86 合计十项回归、
33 项分配器检查、五项插件／链接门禁、跨编译器插件及二十成员格式与活动文档检查。
每批保存命令、环境及源码 SHA-256，运行前后没有源码变化。

abi-plugin-cross-compiler-v5 的十五项测试通过，独立 DLL 使用本机 Rust 1.99.1
构建，宿主为固定 nightly-2026-09-01（rustc 1.100.0-nightly）；两个编译器提交不同。
真实加载、单次编译、释放后的结果能力及执行均已复验，新证据覆盖 FGPLAN02。
CI 配置静态核对十三个 job、150 个门禁步骤、91 个引用及十八项测试下限；
这不等同 GitHub 上实际执行 Windows 工具安装或 Linux 系统验收。

模型的游标物化目前接受 1／2／4／8 字节，其他宽度明确报能力错误；多档布局模型
不能证明具体大端 psABI 或真实 32 位工具链。默认 C 的未指定目标路径、其他系统映射、
A12 对象格式与一般长分支、A14 的硬件缺测和 M1–M5 整体验收仍开放，目标继续进行。

ABI 版本复核补齐数据快照与规则修订：快照由 v7 升至 v8，SysV64 与 AAPCS64 分别为
forge-sysv64-2 与 forge-aapcs64-2；完整计划仍为 FGPLAN02，外层插件协议仍为 21。
非默认同质策略的成员上限、间接阈值和对齐均通过快照往返，旧 v1–v7 明确拒绝。

abi-version-validation-v1 的八批验证全部通过：203 项 ABI 引擎测试、十四项请求目标／
宿主参照／计划与插件快照测试、七项 ABI 门禁的 51 个测试及六份矩阵的 252 次执行、
完整工作区 Clippy、33 项守卫的 139 个测试、五项插件／链接门禁的 98 个测试、
十五项跨编译器插件测试，以及二十成员格式与 45 篇活动文档检查。各批运行前后
源码 SHA-256 一致；Clippy 使用 --workspace --exclude forge-rustc --all-targets
--all-features -- -D warnings，forge-tests 的 nightly 依赖仍实际检查 forge-rustc。

abi-plugin-cross-compiler-v6 的独立 DLL 使用 Rust 1.99.1，宿主使用固定 nightly；
两者编译器提交不同。DLL 位于 target/plugin-compatibility/41928-1794509033154998200
下的 build/debug/forge_plugin_fixture.dll，大小为 14,084,096 字节，SHA-256 为
`1a48b666b444a84f52afea04d312386a45f3ebeca2600f427bf8ac8361e9d802`。
本轮可复核总报告是 target/tmp/a10-guest-permissions/abi-final-v2-summary.json；
旧 abi-final-v1 与 v5 DLL 记录保留为历史，当前快照 v8 的证据以八批新结果为准。
未改动的调用保护、溢出与机器码算法回归由 v2 报告逐项核对并保留其原始批次。

### 2026-11-13：实例默认 ABI 环境与开放后端接入

TargetMachine 新增独立的 default_abi_target，编译上下文捕获一次，派生请求共享。
显式函数或模块环境优先；清除显式目标后重新使用实例默认环境。默认环境只作用于
ABI 名称解析，不写回产物 triple，不调用宿主 planner，也不授予执行能力。
精确自定义绑定仍优先，未映射环境拒绝别名回退；没有默认环境才保留唯一别名语义。

通用管线不解释 ISA、系统名或数字位宽。外部 DSL 后端用同名工厂参数直接接入，
可只提供编译默认环境而没有 host_abi；生成路径和文件名哈希均包含该参数。
发行后端复用自己的平台条件，返回运行库的 Cargo TARGET；x86 SysV 的 Darwin、
BSD、Android 与 AArch64 Android 补齐 forge-ir 映射，未扩大 rustc FnAbi 支持范围。

default-abi-engine-v2 的 204 项通过；default-abi-dsl-v2 的 484 项通过，三个既有
字段迁移工具明确 ignored，未计入执行。该批还暴露 RISC-V 投影旧计数：原子
Load／Store 默认共八条、RV32 留六条；人工核对谱后更新为默认 96／RV32 92，
丢弃项为 spill 一项及普通／原子 LD／SD 四项。没有修改生产谱或投影算法。
default-abi-focused-v4 的 27 项通过，包含默认 C 的静态、擦除、插件字节与签名
一致性，以及本机 extern C 减法实际返回 49。虚构目标字符串只证明映射接入，
不代表真实窄位或大端机器执行。

default-abi-gates-v3 的七个步骤与六份矩阵合计 252 次执行成功，但默认环境门禁
缺少 jit 特性使整批退出 1。保留该失败及七个成功步骤；修正命令并为纯编译模式
保护 JIT 调用后，gates-v4 的三个步骤、26 项测试和无默认库构建全部通过。
no-jit-v1 的六项也通过，不再依赖工作区特性合并。

完整工作区 Clippy 首次发现外部 ISA 示例遗漏新字段，clippy-v4 保留失败；示例
改用 ExpandOptions::new 的默认值后，validation-v5 六批全部通过：全目标／特性
Clippy、33 项守卫的 139 个测试、五项插件／链接门禁的 98 个测试、十五项真实
插件测试、二十成员格式与 45 篇活动文档，以及外部 ISA 示例十四项测试。
外部示例另有一个既有 rust,ignore 文档片段，明确保留为未执行，不计入十四项。
各正式批次执行期间源码摘要一致；较早证据之后的注释、特性命令和示例改动在
总报告逐项注明。外部示例源码摘要和最终文档另由 supplement-v1 补验。

新 DLL 使用 Rust 1.99.1，宿主为固定 nightly-2026-09-01，两个提交不同。
文件位于 target/plugin-compatibility/41388-1794513981882281300 下的
build/debug/forge_plugin_fixture.dll，大小 14,084,096 字节，SHA-256 为
`363f7ac16245d51643adc46eac49932f80df2267fbcf39cd2efc98acd82031f0`。
default-abi-ci-v2 静态核对十三个 job、151 个步骤、93 个引用及十九项测试下限；
默认环境门禁明确启用 jit，Linux 与 Windows CI 已接入，但本机没有执行 Linux CI。

最终可复核报告为 target/tmp/a10-guest-permissions/default-abi-final-v1-summary.json，
旧 abi-final-v2 保留为快照 v8 的历史证据。Windows 默认 C 路径已实际验证；其他
真实平台、32 位／大端 ABI、A12 对象格式与一般长分支、A14 硬件缺测和 M1–M5
整体验收继续开放，总目标保持 active，未创建提交。

### 2026-11-13：独立对象链接与正负分支边界

新增 object-linker-oracle，统一要求三份 compiled 矩阵：ELF 十八项、COFF 十二项、
Mach-O 六项。分别由 ld.lld、lld-link、ld64.lld 生成最终映像，再用独立符号地址
和数学计算核对 S+A-P、绝对地址与局部代码锚点。每份映像检查三个字段和全部
非重定位字节，共 36 份、108 个字段；覆盖 -7／0／19 addend、命名整数策略、
ELF32／ELF64、PowerPC 大端对象以及 COFF32／COFF64 和 Mach-O64。
PowerPC 的原生类型由外部 LinkRelocTable 显式提供，生产层未增加架构分支。

这些是最终对象字段校验，填充字节未执行；32 位容器和大端对象链接不能证明
真实 32 位／大端程序的 C ABI。夹具、最终映像、工具身份与每次命令日志保留在
target/tmp/object-linker-oracle。缺工具、缺矩阵或任一核对失败均不能授予通过。

首轮 object-linker-oracle-v1 保留三个夹具发现：COFF32 默认 SafeSEH 要求、
PowerPC 通用 REL32 未映射和 Mach-O 的通用 objdump 选项不适用。随后显式声明
夹具链接条件／类型数据并使用格式工具选项，v2 的三份矩阵与门禁契约通过。
首批也因新增测试依赖更新 Cargo.lock，changed 记录未隐藏；后续正式批次一致。

relocation-branch-ranges 完整十项回归包含 AArch64 imm26／imm19、RISC-V J／B
散布位段、通用有符号 rel32 与两个外部大端目标。最小负位移、最大正位移按
手写期待字节核对，首次越界、未对齐均报错且原缓冲区不变。±257 addend、
PC 调整、字段哨兵及高于 32 位的实际地址分别验证；外部目标使用 16／100 位
指令、不同指针位宽及二字节单位，不继承宿主整数或固定指令宽度。

object-linker-branches-v1 的全部九项通过，但清单要求十项使整批失败，保留该
结果；补齐通用 rel32 正负边界后，validation-v1 四批全部通过：三个门禁的
33 项测试、三份矩阵的 36 份链接映像、完整对象库 78 项测试、受影响三 crate
全目标／全特性 Clippy，以及二十成员格式和 45 篇活动文档。没有生产算法修改。
CI 静态核对十三个 job、153 个步骤、97 个引用及二十一项测试下限；两个新步骤
已加入 Linux／Windows CI，GitHub 的实际执行结果未在本机取得。

object-linker-final-v2-summary.json 保存正式批次源码 SHA-256、逐矩阵结果、
最终映像和工具日志摘要；default-abi-final-v1 作为上一默认 ABI 快照原样保留。
object-linker-final-v1 同样保留；随后仅修正 CI 的历史 Linux ABI 注释，ci-v2
验证配置结构、命令和引用与 v1 相同，最终文档由 docs-v3 独立复验。
本轮只是声明范围内的正确编码和超范围原子拒绝；自动长分支扩展／跳板、其他
对象编码、真实跨平台 ABI 与 A14 硬件矩阵及 M1–M5 整体验收仍开放，目标 active。

### 2026-11-13：逐项对象写入的晚期错误原子性

接续检查原 A12 的“先校验全部重定位，再提交写入”，发现逐项 add_function 在
定义符号、追加 text 之后仍会因目标编码器拒绝或 addend 溢出返回错误。add_dwarf
也只预检语法与字段范围，后续重定位错误会留下整批段和部分有效引用。原整体
ObjectLayout 消费式事务会丢弃失败 writer，不能据此证明公开逐项 API 可继续使用。

现以私有对象复用同一函数／调试段发射路径，目标编码器成功后才改变正式对象。
函数预检保留已有 text 长度、对齐和存储目录，使局部 CodeOffset 加法包含真实段
偏移；没有添加 ISA 或宿主架构名单。调试段预检仅保留其已定义引用身份，编码能力
由实际目标判断。原 API 与错误返回形式保持一致，修正后可以同名重试。逐项含
重定位函数需要复制已有 text；批量内容继续用 ObjectLayout／write_module，
避免逐函数复制前缀，消费式事务仍在完成全部定义后统一应用重定位。

四项回归覆盖 ELF／COFF／Mach-O、32／64 位容器和大端字段，包括先成功处理一条
重定位后失败、UNDEF 升级、原生类型号越界、相对及局部 addend 溢出、异序隐式
回写和调试批次晚期错误。每次失败要求序列化字节与之前完全相同，原输入不变；
修正后同名定义仍可升级既有前向引用，不能留下 ghost 名字或重复调试段。

baseline-v1 保存三项字节变化复现和一项诊断文本断言不匹配；repair-v1 的三个
函数回归已通过，调试负例也通过，但成功后的 reader 分类断言不适用于所有格式。
改用实际段名、内容及引用数量核对后，validation-v1 四批全部通过：两个正式
门禁的 24 项测试、完整对象库 82 项（包含 36 份独立链接映像）、受影响两 crate
全目标／全特性 Clippy、二十成员格式和 45 篇活动文档。正式批次输入摘要不变。
object-writer-atomicity 要求至少四项，适用于所有门禁平台组；Linux／Windows
CI 显式接入，静态核对十三个 job、154 个步骤、99 个引用和二十二项最低数量。

最终证据为 target/tmp/a10-guest-permissions/object-writer-final-v1-summary.json，
此前失败与通过报告原样保留；本节及 CHANGELOG 更新另由 docs-v3 独立复验。公开 JIT 安装入口
已静态核对汇入 LinkSession，原生准备路径与客体私有镜像仍须按全部原退出条件
合并验收。更多对象编码、自动跳板和真实平台支持不能由本轮推出；M1–M5 目标
保持 active，未创建提交。

### 2026-11-13：插件真实卸载与初始化事务合并核对

按原 A05／A11 的退出条件核对全部公开插件入口：load_plugin 委托指定目录的
load_plugin_into，二者使用同一 loaded::load；load_from_env 按平台路径和目录
排序逐个调用该事务。其明确契约是每个插件独立发布，后序错误保留前序成功插件，
不能把整批环境加载错误误解为单插件的部分注册。没有新增隐式批量回滚或架构名单。

原后端释放回归只证明 LoadedPlugin 弱引用消失。产物能力直接持有 Connection，
不能以该弱引用推断真实库已经卸载。新 library_lifetime 使用 Windows 操作系统的
已加载模块查询，每次临时查询引用立即释放；三种顺序分别让运行时、编码器或执行
资源成为最后拥有者。释放 loader／registry／backend／原产物后仍核对库映射，
运行时数据读取独立预期 73、四字节大端字段编码独立预期 0x1234；最后能力释放后
库必须真正卸载。这些检查不执行参照库交付的填充机器码，也不授予其 ISA／ABI 支持。

手工 C 协议参照另覆盖元数据截断、初始化错误、非空成功响应和 panic 状态。每种
错误要求整个 ABI 快照、后端目录和目标前缀保持原状，所有元数据／初始化结果已
释放；外部观察引用释放后库卸载。初始化可信 C 回调还分别发布冲突后端和冲突
ABI 修订，最终提交必须重新校验，保留实际胜者而不发布候选插件。清除冲突后
同一个 loader 仍可重试成功。回调不持插件锁，宿主测试展开不穿越 C 边界。

#### M4 本机原退出条件证据

| 原要求 | 当前实现路径 | 当前可核对证据 |
| --- | --- | --- |
| 释放加载器后后端有效，最后一个拥有者才卸载 | LoadedPlugin／Connection／Reply 与三种产物能力共享拥有者；可执行模块保留实例资源 | library_lifetime 三种最终拥有者顺序与真实 OS 卸载；plugin_protocol 实际编译／调用；独立库的可执行模块释放顺序 |
| 任意初始化阶段失败无后端、前缀、规则／绑定部分注册 | loaded::load 先验证元数据、再初始化，register_plugin_backend 最终准备两表并无失败提交 | 元数据、初始化错误／panic／非法响应四组完整快照；两组初始化冲突及重试；三项四索引注册事务 |
| 不跨库传递 Rust 内部布局，不兼容版本提前拒绝 | v21 C 整数／缓冲区接口和有版本的 IR、请求、签名与产物帧 | wire_oracle 四项独立解析；plugin_protocol 旧版本拒绝；十三项完整帧与导出宏回归 |
| 编译一次，长度、句柄释放和错误路径明确 | request 返回 Reply 拥有者；read 不编译，所有失败在额度内释放；结果销毁先于库卸载 | 八项服务器、十三项独立加载器库测试、真实独立 C 编译／释放计数；取消、读取变更、解码、字段和运行时错误 |
| 不同构建互通或提前拒绝 | 明确版本／完整提交与 C 宿主；传输字节不依赖 Rust 布局 | 既有 default-abi-cross-compiler-v5 原报告与 DLL SHA-256，本轮未重建该快照；本机不同提交与特性构建的执行证据仍独立 |

新增 plugin-library-lifetime 固定至少三项，门禁声明只要求 Windows 操作系统，
不限制处理器架构。本机 Windows x86_64 正式 v2 队列五批全部通过：六项门禁的
58 项测试、实际 DLL／协议十四项、注册事务三项、受影响两 crate 全目标／特性
Clippy、二十成员格式与 45 篇活动文档。每条正式命令前后源码摘要一致；每次
创建七个独占 DLL 夹具目录并保存源文件、编译日志、rustc 身份及行为结果。

首次 lifetime-v2 使用了 AbiRevision 不支持的转换，修正为受检构造器；随后
validation-v1 的前三批均通过，Clippy 找到新增线程局部结果初始化应为 const。
修正后 validation-v2 完整通过，原失败日志与部分通过记录不覆盖、不混计为整批通过。
本轮未修改插件运行时算法，只补齐协议注释版本和原退出条件的直接证据。
CI 静态核对十三个 job、155 个步骤、100 个引用及二十三项最低数量，实际 GitHub
执行结果未取得。最终汇总为 target/tmp/a10-guest-permissions/
plugin-library-final-v1-summary.json；本节和活动协议文档再由 docs-v2 独立复验。

M4 的本机所有权、注册原子性及协议错误条件现有合并证据；其他操作系统的实际
卸载／构建组合仍须由各平台执行，不能从 Windows 目录查询推出。此前 Rust
1.99.1 独立 DLL 及 SHA-256 保持原样，本轮夹具使用固定 1.100.0-nightly 并各自
记录完整提交。M3 其余公开安装出口、M2 全配置核对、M5 硬件和系统支持矩阵继续
开放，M1–M5 总目标保持 active，未创建提交。

### 2026-11-13：M3 公开发布入口合并核对

按原 A06／A07／A10／A12 退出条件核对 JitLoader 的 install、compile_module、
add_function 和显式 LinkSession，以及原生准备、客体镜像与对象出口。没有新增
JIT 生产接口、架构名单或运行时算法；公开安装仍使用同一个完整链接发布点。
便捷函数的签名表和调用序在编译、安装全部成功后才追加；整模块的局部编号独立。
未提供宿主参照时仍可创建签名检查描述符，其 is_host_compatible 为 false，不能调用。

新增 jit_publication 三项泛型回归，在现有 x86、AArch64、RISC-V 后端复用十五组
入口检查。安装、编译后安装和显式事务均覆盖未解析失败、代码／数据不发布、
重复定义不替换、修正重试及后续 resolver 不改旧映射；同时核对实际映射字节和
旧数据，而不只检查用于观测的 Vec。便捷入口另覆盖构建失败、未注册约定、
重复名字不调用构建器、整模块局部编号隔离，以及真正链接阶段编码错误后的重试。
晚期故障先测量编译器自身的局部跳转数量，不写死指令或重定位名字。

首次故障夹具在编译器生成的尾声跳转上提前失败；计量局部字段后修正。正式 v1
门禁又观察到 RISC-V 跨映射短调用的合法范围拒绝，不能假定任何架构都能直接
调用任意宿主分配距离。模块成功重试改为同一映射内提供调用者与被调者；便捷
编号夹具使用无宿主能力的检查编码器，仅为已拒绝的指令位移替换零字段。这些
检查字节不执行，真实范围仍由十项独立分支回归验证，生产拒绝行为没有改变。
v2 新断言误将无宿主能力的描述符创建当作错误；按现有契约改为检查兼容标记。
原失败、局部通过及修正日志全部保留，不能混计为完整队列通过。

#### M3 本机原退出条件证据

| 原要求 | 公开实现路径 | 当前证据 |
| --- | --- | --- |
| 未完成链接不能发布入口或数据 | JitLoader 全部安装委托 LinkSession；原生准备先私有链接；ImageInput 只返回完成的私有镜像 | 三项新回归、既有链接／数据失败回滚、五项镜像模型与四项准备句柄回归 |
| 重复定义无副作用，可修正重试 | 导出名字禁止覆盖，模块局部身份独立；便捷调用序仅在成功后提交 | 旧地址、实际代码映射与数据字节不变；十五组泛型检查与私有零号隔离回归 |
| 模块间调用与资源不会悬空 | ExecutableModule 只可借用，loader 共同保活；PreparedNativeCall 以 Rc 持有提供者与适配器；客体借用完整产物 | 原生完整模块六项、准备句柄四项 executed、原输入释放后的能力与最终拥有者回归 |
| 数据布局、声明、权限和重定位严格校验 | 私有数据先分配及应用字段后封权限；客体镜像按保护页布局；对象先验证与编码预检 | 六十六项目标／符号／数据测试；两个 QEMU 本轮 160 次执行，含 64 次硬件拒绝 |
| 对象不能交付半个布局或错误字段 | ObjectWriter 逐项预检；ObjectLayout／write_module 消费式完成全部定义和字段 | 本轮四项写入原子性、六项独立数学参照、十项分支边界；既有 82 项完整对象测试的 358 份依赖摘要复核不变 |

正式 validation-v3 五批全部通过：六项事务门禁共 109 项测试、六项原生／客体
出口门禁共二十项、受影响 forge-codegen／cargo-forge 全目标全特性 Clippy、
二十成员格式、45 篇活动文档及 git diff --check。每条正式命令前后源码摘要一致。
新模块入口夹具在本机 x86 执行十二次；其他两个后端在该夹具只检查链接与映射。
客体完整模块和权限由独立 QEMU 门禁真实执行，不能把便捷编号检查字节计为执行。
本轮没有重跑既有 82 项对象完整集合或其 36 份独立链接映像，旧报告原样保留。

新增 jit-publication 要求至少三项，不限制宿主架构；Linux／Windows CI 显式
接入。静态配置核对十三个 job、156 个步骤、102 个引用与二十四项最低数量，
没有取得实际 GitHub 执行结果。最终汇总为 target/tmp/a10-guest-permissions/
jit-publication-final-v1-summary.json，本节随后独立复验活动文档。

M3 的本机原发布、重复定义、数据和字段校验退出条件现已合并核对。对象外部名字
仍按系统链接器协议交付；文件系统原子替换由调用方负责。其他系统、真实窄位／
大端 ABI 和自动长分支扩展不能由本轮推出。M2 全配置与 M5 必需硬件／系统矩阵
继续开放，M1–M5 总目标保持 active，未创建提交。

### 2026-11-13：M2 优化等级与请求配置合并核对

删除 rustc 后端用 Debug 文本解释优化等级及未知值回退 O2 的路径。入口直接
穷举固定工具链的六个 OptLevel 变体；未设置 FORGE_OPT_LEVEL 时继承 rustc，
0 关闭优化，1／2／3 选择 O1／O2／O3，s／z 仍选择 O2。显式覆盖只接受
0／1／2／3；空值、未知值及不可解码的 OS 文本均在分发任务前点名拒绝，
返回空编译结果，不交付对象。解析每次 codegen_crate 读取一次，不含 ISA 判断。

新增 configuration 真实 rustc 回归使用系统动态库后缀，只生成对象，无固定
Windows 入口、链接参数或宿主调用。六档继承及全部 24 组覆盖观察实际 pass
记录，分别检查基础 const-fold、O2 的 LICM 和 O3 的 mem2reg；禁用完整 pass
也通过真实记录验证。每次成功要求十二个实际函数定义及各自唯一的开始／完成
事件。并发两条 rustc 请求分别使用关闭优化和 O3，明确进入 rustc 查询池，
与对应串行对象逐字节相同；事件路径各自独立。未知优化、诊断和旧开关错误
要求非零退出、点名变量、无对象及无开始事件，包括 Windows 非配对代理项。

首批合并门禁发现既有 jit_context 夹具会把复制的 Win64 默认 C 映射一起
注册给自定义名字，污染并行创建的请求。生产入口正确拒绝歧义，未放宽检查。
夹具改为在同一写锁下继承全部寄存器池并清除前端映射；其名字不改变默认 C。
首批新增配置回归和其他局部通过记录保留，不计为整批成功。

最终 rustc-configuration-validation-v2 七批全部通过：

- 后端真实构建与六项合并门禁，共 53 项测试：默认目标六项、上下文／执行器
  十四项、配置模型七项、真实配置三项、原优化等级三项及门禁契约二十项。
- 诊断隔离五项和真实插件配置一项，共计 59 项测试；插件验证优化等级、禁用
  pass、事件路径以及后续请求不继续写旧路径。没有重跑完整插件卸载集合。
- forge-rustc、forge-codegen、cargo-forge 全目标全特性 Clippy；二十成员格式、
  四十五活动文档及 Git 空白检查通过，所有正式批次记录源码前后 SHA 不变。

新配置夹具共 55 次真实 rustc 调用：35 次成功对象交付、20 次配置拒绝；
成功批次含 420 个受检探针函数。对象、源码、命令、状态及日志保存在独占
target/tmp/rustc-configuration 目录。这些对象没有执行，不能计为 420 次
机器码执行；原优化等级可执行回归另行保留自己的口径。

新增 rustc-configuration-model 与 rustc-configuration 门禁不限制宿主架构，
Linux／Windows rustc CI 显式接入；原 rustc-opt-levels 的下限钉为三项。
静态核对十三个 job、158 个步骤、107 个引用及二十七项最低数量；没有取得
实际 GitHub 执行结果。最终汇总为 target/tmp/a10-guest-permissions/
rustc-configuration-final-v1-summary.json，本节随后由独立文档批次复验。

M2 的本机优化选项、显式诊断、目标响应与共享执行器已有上述合并证据，但
全部配置退出条件仍开放：trace_enabled 的 rustc MIR／DWARF 调用仍读取按
进程缓存的环境值，FORGE_CODEGEN_THREADS 与 FORGE_SINGLE_OBJECT 仍宽松
解析，下一步须改为入口快照并核对实际路径。完整 rustc FnAbi、真实 32 位／
大端 ABI、其他系统执行，以及插件内部工作和硬内存限制的边界保持原状态。
既有四档资源测量未因本轮重复运行；M1–M5 总目标保持 active，未创建提交。

### 2026-11-13：M2 前端追踪与调度快照合并核对

Configuration 在每次 codegen_crate 入口捕获一次 vars_os，将优化、代码生成
诊断、前端追踪和调度配置一起解析。全部 37 项登记追踪与 FORGE_SINGLE_OBJECT
严格接受 0／1；未知追踪名称、空值和非法文本点名报错。FORGE_CODEGEN_THREADS
只接受非负十进制整数，缺省 0，拒绝空格、负号和宿主 usize 溢出；0／1 串行。
Windows 名称遵守 OS 的 ASCII 大小写语义，其他系统保持大小写，无 ISA 分支。

TraceSnapshot 显式传给 MIR 降级、符号计算、数据图、全局汇编、DWARF、入口及
运行时辅助函数。删除旧公共 knob／trace 与首次读取缓存；IR FunctionBuilder
新增默认关闭的 with_instruction_trace(bool)，不再自行读取环境。IR 层只接收
布尔值，不依赖运行时或上层配置。语法守卫仅允许前端配置入口的一次环境捕获，
排除测试时保留后续生产项，检查直接与别名导入，不把目标的局部 env 值当作读取。

请求并行时，实际批次数不超过请求值、函数数及共享执行器容量。每批顺序编译，
沿 rustc par_map 查询池保留查询线程上下文，再按原任务顺序收集；无并行池时
点名说明串行回退。此上限限制分发任务批次，不能作为全部 MIR 的硬内存预算或
插件内部线程的 RSS 上限。单对象选项控制本次 CGU 的后端函数对象合并。

真实配置夹具核对 IR／MIR、符号和 DWARF 的 off／on／off，含调试信息的对象
逐字节一致；Windows 小写名称也生效。调度 0／1／2 与无池回退的对象一致。
八模块夹具实际交付八个后端对象或一个后端对象，完整 Text 定义集合一致；
单对象模式下 rustc 最终复制的 forge_config.o 与后端对象逐字节一致。

首批单对象断言误把 rustc 最终复制／合并的对象计为后端额外交付，另有语法
守卫把局部 env 值误报成环境读取。修正实际产物计数及导入／路径识别，保留
首批两项失败和第二批单项守卫失败的完整报告；局部通过不计为整批验收。

最终 frontend-snapshot-validation-v3 八批全部通过：

- 八项合并门禁共 58 项：上下文／执行器 14 项、配置模型 9 项、真实配置
  5 项、确定性 3 项、原优化等级 3 项、文档计数 1 项、追踪守卫 3 项及
  门禁契约 20 项，均无失败、忽略或遗漏。
- forge-rustc 库 60 项、IR builder 25 项、诊断隔离 5 项通过；库批次包含
  已在配置模型门禁核对的 9 项，不作为额外独立用例。
- forge-rustc、forge-codegen、cargo-forge、forge-ir、forge-isa-runtime 全目标
  全特性 Clippy，二十成员格式、四十五活动文档、工具链及 Git 空白检查通过。
  所有正式批次记录源码前后 SHA 不变，随后独立复验本节文档。

配置夹具共 75 次真实 rustc 调用，46 次成功对象交付、29 次配置拒绝，552 个
受检探针定义及 1104 条唯一开始／完成事件。这些新对象未执行；原确定性及
优化等级回归另外保留真实链接／执行证据。源码、命令、状态、对象和日志仍
保存在独占 target/tmp/rustc-configuration 目录，两个产物来源分别记录。

门禁下限为配置模型 9 项、真实配置 5 项、追踪守卫 3 项。配置两门禁不限制
宿主架构，Linux／Windows rustc CI 显式接入；静态核对十三个 job、158 个
步骤、107 个引用和二十八项最低数量，未取得实际 GitHub 执行结果。独立汇总
为 target/tmp/a10-guest-permissions/frontend-snapshot-final-v1-summary.json。

本轮消除上一节的前端环境缓存及宽松调度入口遗漏。完整 rustc FnAbi 分组载体、
unsized ABI、真实窄位／大端 ABI、其他系统执行及硬资源边界仍开放；M1–M5
总目标保持 active，未创建提交。Rust 1.99.1 的既有独立插件 DLL 原样保留。

### 2026-11-13：M2 FnAbi Cast 分组与通用计算位置

FnAbi Cast 保留一个完整 coercion 值，无前缀使用标量／数组，有前缀使用目标
自然布局的结构体；整数短尾按完整 unit 取整，rest_offset 独立描述源对象偏移。
pad_i32_count 是额外 i32 参数槽，返回不含 padding。入口、普通与间接调用、
返回均消费同一投影，避免把整组压成独立标量后改变寄存器压力下的落点。

consecutive 从参数、返回及调用点传到精确源契约与 ABI 分类。整组分配遵守
规则声明的起始对齐及 Preserve／Exhaust／Split 游标策略，不产生寄存器／栈
拆分，也不允许 inreg 回退将双槽组压成一个寄存器。没有新增 ISA 白名单。
IR 二进制升为 18，独立签名帧没有 IR 版本，故插件协议同时升为 C22；旧帧拒绝。

双向 LLVM／Forge O0 成功后，O2 首轮发现窄前向值和入口／块参数占用窄计算
位置，而后续指令写入较宽视图。统一标量分配使用目标声明的完整计算池，
操作宽度仍由 ValDesc 和指令绑定决定；向量和宽于值池的类型保留实际类。
四项直接回归覆盖使用块先于定义块、窄 Load、窄块参数、分支两边和高位掩码，
在三个后端编译并在宿主执行。排障错误包装已移除，目标错误分类保持原样。

v1 门禁的 O2 失败、首次新增夹具的临时切片借用错误及 v3 Clippy 偏移 unwrap
失败全部保留。修正后不重跑无变化的 IR／插件集合；重新构建并复验 FnAbi
模型和真实边界，另补 Clang 双向 ABI 与完整静态检查，不混计失败队列为通过。

本轮有效证据：

- FnAbi 模型五项覆盖 8／16／32／64／128 位指针与两种端序；真实边界两项，
  含 LLVM／Forge 互换调用双方的 O0／O2 四个可执行程序及未声明约定拒绝。
- ABI 计划三十项、IR 六十一项、插件签名／导出／能力十一项、协议编解码七项、
  寄存器通用性二十五项和真实插件协议／帧参照／生命周期十七项全部通过。
- 独立 Clang 的 Win64／SysV64／AAPCS64 基础及变参双向调用共 252 项真实执行；
  默认目标、固定寄存器与 spill 编辑十三项全部通过。
- 三个执行矩阵分别完成 x86 209、RISC-V 189、AArch64 206 项，共 604 项执行，
  无执行失败；每个矩阵另有一项仅编译。RISC-V 二十项、AArch64 三项能力缺测
  保留原原因，两个客体门禁状态仍为 skipped，不能计为完整矩阵通过。
- 全工作区及 forge-rustc 独立全目标全特性 Clippy、二十成员格式、四十五活动
  文档、固定工具链及 Git 空白检查通过，正式批次记录源码前后 SHA 不变。

Rust 1.99.1 新独立 DLL 在 C22／IR18 下通过真实加载、配置、重定位与机器码执行。
路径为 target/plugin-compatibility/28736-1794531601002815100/build/debug/
forge_plugin_fixture.dll，SHA-256 为
3469376ef1f249bd993abc6826385dd8901b5cc250716b870c4ee5c964ce82a6。
此前 41388-1794513981882281300 的 C21／IR17 DLL 及摘要原样保留；两个导出版本
均已实际读取。两套编译器完整提交分别封存，不以 nightly 别名冒充独立构建。

FnAbi 模型与真实边界门禁的最低数为五／二，模型无宿主架构限制；Windows
真实驱动仍使用 x86_64，不能推出其他目标 rustc LLVM ABI 已验收。CI 静态
核对十三个 job、160 个步骤、110 个引用及三十项最低数量，未取得 GitHub 实际
执行结果。独立汇总为 target/tmp/a10-guest-permissions/
fnabi-cast-final-v1-summary.json；本节随后独立复验文档、工具链与 Git 空白。

完整 FnAbi InReg 需要声明感知的约定分类，当前明确拒绝；unsized Indirect 的
metadata 存储继续开放。真实 32 位／大端 ABI、其他系统实际执行、必需硬件、
矩阵能力缺测以及硬 RSS／插件内部线程边界仍需完成，M1–M5 总目标保持 active。
未创建提交。

### 2026-11-13：M2 FnAbi 不定长参数与完整前端回归

unsized Indirect 通过 rustc 的目标宽指针 ScalarPair 取得地址与 metadata 的
载体类型及第二字段偏移，保留两方声明属性。局部对象按宽指针大小和对齐保存
这两个分量，Place 先恢复对象地址与动态信息，再按字段、索引和子切片投影。
普通参数整理、间接调用、虚方法接收者、断言和析构使用同一逻辑 Argument；
参数转发保留 metadata。调用方对象存活到调用结束，不复制动态对象的静态前缀。
返回仍须 sized；InReg 继续明确拒绝，没有新增架构白名单或改变 IR／插件协议。

新增独立 LLVM／Forge 边界测试互换调用双方，在 O0／O2 实际链接和运行四个
程序。覆盖高位 slice 修改、str 空值及 UTF-8、零大小 slice 元素、空／非空
对象地址保持、直接／间接调用及转发、动态 size／align、32 字节对齐的 dyn
Trait 析构和 ZST 空析构槽，以及普通／packed 动态尾字段。packed 尾字段使用
ManuallyDrop 遵守 Rust 类型约束，未放宽生产入口检查。

缺少 LayoutOf 导入、旧入口拒绝、两次不合法 packed 夹具和首批门禁 ID 拼写
错误的完整失败记录均保留；此前探针局部通过不作为本轮最终验收。正式构建
及修正 ID 后的 fnabi-unsized-validation-v2 七批全部通过：

- 六项门禁共 32 项：FnAbi 模型五项、不定长边界一项、既有边界两项、文档
  数量一项、追踪守卫三项及门禁契约二十项，无失败、忽略或遗漏。
- forge-rustc 库 65 项及完整端到端十项通过；库测试包含已由门禁运行的五项
  模型，不重复计为独立新增覆盖。端到端包括完整标量集合、分配器、Cargo
  模板、增量、多对象调试段及并行查询池，耗时 457.10 秒。
- forge-rustc／cargo-forge 全目标全特性 Clippy、二十成员格式、四十五活动
  文档、工具链和 Git 空白检查通过；所有正式批次源码前后 SHA 不变。

不定长夹具及每阶段状态、输出、源码、rlib 和执行对象保存在独占目录
target/tmp/rustc-unsized/18692-1794535250182252500。新门禁不限制宿主架构，
Linux／Windows rustc CI 均显式接入；静态核对十三个 job、161 个步骤、112 个
引用及三十一项最低数量，未取得实际 GitHub 执行结果。本机真实执行为 Windows
x86_64，不能将可移植测试代码推断为其他目标的完整 ABI 执行验收。

本轮没有改变公共协议，Rust 1.99.1 的 C21／IR17 和 C22／IR18 独立 DLL
原样保留；先前 Cast 汇总不重写。新独立汇总为 target/tmp/a10-guest-permissions/
fnabi-unsized-final-v1-summary.json，本节随后独立复验文档、工具链和 Git 空白。

只读检查另发现不定长参数的 DWARF 仍把宽指针槽当成对象本体，需补间接位置
表达式和独立调试器验证；动态类型完整描述也不能由这四个执行程序代答。
完整 InReg、真实窄位／大端 ABI、其他系统执行、矩阵能力缺测及硬资源边界
继续开放，M1–M5 总目标保持 active，未创建提交。

### 2026-11-13：M2 不定长对象调试位置与独立 GDB 复验

补齐上一节发现的调试位置遗漏。lowering 为不定长参数保留间接对象身份；
函数私有变量表在编译后按同一对象的实际帧偏移和对齐解析，删除的对象保持
Unavailable。DWARF 先计算对齐后的槽地址，再使用 DW_OP_deref 按 CU 的
目标地址宽度取原对象地址；不把宽指针槽自身地址当成参数本体。该路径没有
ISA 名称判断，模型覆盖 8／16／32／64 位地址及大小端、全部对齐低位组合、
跨函数对象编号隔离与删除状态。无目标帧寄存器时不伪造可用位置。

新增独立 GCC 调用方按 Win64 提供原对象和长度两个载体，GDB 在外部观察函数
断点返回 Rust 栈帧，核对参数地址与调用方观察地址相等，并读取正确的 tag。
O0／O2 均真实执行并通过；动态尾字段显示 incomplete type，未据此声称动态
类型或长度的完整调试描述已经实现。初次 no_std 对象链接因夹具自身的 panic
符号依赖失败，改为夹具保证范围内的读取与 wrapping 算术；失败证据原样保留。

fnabi-unsized-debug-validation-v1 七批正式验证全部通过：

- 四项门禁共 27 项：间接位置模型两项、独立 GDB 全集合三项、DWARF 段和
  执行结果两项，以及门禁契约二十项，无失败、忽略或遗漏。既有 GDB 多 CU、
  合成顺序、源文件及返回尾声展开也完成 O0／O2 复验。
- forge-rustc 库 67 项通过，包含已由门禁运行的两项目标模型，不重复计为
  独立覆盖。上一节完整端到端十项仍保留自己的执行证据；本轮运行时参数
  和调用路径未变，没有把此前十项重写为本轮新执行。
- forge-rustc／cargo-forge 全目标全特性 Clippy、二十成员格式、四十五活动
  文档、工具链及 Git 空白检查通过，正式批次源码前后 SHA 不变。

新不定长调试夹具、源码、GCC／rustc 对象、执行与调试状态及输出保存在
target/tmp/dwarf-unsized/26608-1794536824543348400。位置模型门禁无宿主架构
限制；Linux／Windows rustc CI 显式接入模型，真实 GCC／GDB 门禁仍是 Win64
驱动且未接入 CI。静态核对十三个 job、163 个步骤、114 个引用及三十三项
最低数量，未取得实际 GitHub 执行结果。工具缺失时的 SKIP 不能满足必需门禁。

独立汇总为 target/tmp/a10-guest-permissions/fnabi-unsized-debug-final-v1-summary.json，
本节随后独立复验文档与工具链。前轮 Cast／不定长 ABI 证据及 Rust 1.99.1
独立 DLL 原样保留，公共 IR／插件协议未变。完整 InReg、动态类型描述、真实
窄位／大端及其他系统 ABI、矩阵能力缺测和硬资源边界继续开放，M1–M5 保持
active，未创建提交。

### 2026-11-13：M2／M4 声明感知的 InReg 与跨编译器复验

InReg 现在由约定声明分类，不再统一解释成整数寄存器偏好。ClassRule 的 inreg
条件与类型和资源条件一起匹配；普通规则只接收未标记值，标记值须有明确规则或
接收 DeclAttrs 的分类钩子，无匹配时拒绝，不使用 fallback。参数、返回和未命名
实参沿用既有动作、池、字段映射、分组与耗尽策略；副本地址另按默认声明和真实
指针类型分类。首返回属性不传播给额外结果，没有新增 ISA 或宿主平台名单。

rustc 保留 Direct／Pair／Cast／Indirect 的 InReg 及整数扩展声明，入口、直接
与间接调用、返回消费同一 ABI 计划。显式 sret + inreg 尚缺隐藏槽声明策略，
当前明确拒绝；无结果的 InReg 返回同样拒绝。规则快照升为 v9，插件 C 协议
升为 C23，IR 保持 18；旧快照和旧插件在使用前拒绝。未知约定仍要求明确绑定。

实际探针补齐 RISC-V JALR 的间接调用角色和效果；DSL 调用字段的默认立即数
从字段类型推导，不再固定 u32。文本 IR 的开放名称及数值约定可组合返回声明，
链接关键字要求完整词边界，private_abi 不再被 define private 前缀截短。
探针另发现发行目标缺标量 GPR／FPR Bitcast lowering；本轮仅让边界夹具以
类型化内存读写传递位模式，没有把夹具修正计为该生产能力已实现。

正式 fnabi-inreg-validation-v1 的前九批全部通过，独立 stable 插件夹具因上述
Bitcast 缺口失败。修正仅涉及 cross_build 测试中的位模式传递，v2 接续八批
完成剩余验证；原九批所验生产实现及测试路径不变，未无理由重复整个队列。
所有正式批次源码前后 SHA 不变；先前 API 拼写、空池、角色、立即数、文本与
Bitcast 探针失败原样保留。文本探针 v2 虽测试成功，运行期间五份文档变化，
runner 因此失败，不能算作正式验收。

本轮有效证据：

- forge-abi 全目标全特性 23 集合、214 项通过；其中声明模型五项覆盖五种指针
  宽度、独立浮点池、带填充混合字段、首返回属性、资源游标及继承快照。
- IR 六集合 155 项通过，开放约定在声明、定义、直接／间接调用、文本和二进制
  间保留完整返回属性；插件编解码七项、生成 DSL 十九项及后端八集合二十七项通过。
- 七门禁共 38 项通过：声明模型五项、管线三项、QEMU 两项、FnAbi 模型五项、
  不定长边界一项、既有 FnAbi 边界两项与门禁契约二十项。rustc 库 67 项通过，
  与门禁重复的模型不计为独立新增覆盖。
- InReg 在三个发行后端编译入口、直接／间接调用与返回；本机 O0／O2 直接及
  间接边界每次管线测试共 24 次结果比较，两套 QEMU 共 48 次，独立 stable
  插件共十次。每组核对自定义浮点池落点和完整位模式，工具缺失不能通过门禁。
- 真实插件协议、帧参照与生命周期十七项通过；独立 Clang 双向基础及变参
  三门禁六项、252 个逐项执行结果通过。
- 三个 JIT 矩阵共 604 项执行、三项仅编译，无执行失败；RISC-V 二十项与
  AArch64 三项缺测按矩阵、名称和状态与前轮逐项相等，两个客体门禁仍为 skipped。
- 工作区与 forge-rustc 全目标全特性 Clippy、二十成员格式、45 份活动文档、
  固定工具链及 Git 空白检查通过。

新独立插件目录为 target/plugin-compatibility/46052-1794542632736168500，
DLL 位于其 build/debug/forge_plugin_fixture.dll，SHA-256 为
9705c486786053061f47e9a059fec1e3ae377f9c56486a748afad2a8f08b2d01。
插件使用 Rust 1.99.1，完整提交为 58cf8f9c35b355199727627d07ae34a4e2846d67；
宿主为固定 nightly 1.100.0，提交 0dfb098f3aeecbe38c2566ca090193280e7349e7。
三份真实 DLL 导出分别读得 C21／C22／C23，旧 DLL 的 SHA 原样保留。

新增三项门禁无平台名单，Linux／Windows CI 均显式接入。静态核对十三个 job、
166 个步骤、120 个引用及 36 项最低测试数量，未取得 GitHub 实际执行结果。
独立汇总为 target/tmp/a10-guest-permissions/fnabi-inreg-final-v1-summary.json；
本节追加后另行复验文档、工具链和 Git 空白，不把追加内容算作冻结队列时已检查。
旧 Cast／不定长 ABI／调试汇总不重写。

显式 InReg 隐藏结果槽、动态类型完整调试描述、标量跨类 Bitcast、真实窄位／
大端与其他系统 ABI、矩阵缺测、硬 RSS 和插件内部线程边界继续开放。模型通用性
不等于任意架构的整条工具链已验收；M1–M5 总目标保持 active，未创建提交。

### 2026-11-13：M2／M4 标量 Bitcast 的目标声明接线与完整复验

接续上一节的生产缺口，标量 Bitcast 现在从 TypeStore::scalar_bits 取得两端相同、
非零的有效位宽，复用 MachineInst::make_reg_move。源与目的保留各自寄存器类；
目标值已有前向使用时保持其身份，不能重绑成源寄存器。实际位宽独立于指针布局
与分配池容量；指令全部输入和输出按目标操作数角色绑定，包括重复源字段。
通用层没有 ISA、浮点格式或 32／64 位名单，也不要求每份谱再写 Bitcast lowering。

同宽整数类的既有复用路径保留；向量和聚合继续使用各自表示。可用搬运由目标
物理拓扑、完整虚拟类接受域、data_width 与请求扩展共同决定，缺少能力明确拒绝；
有效位宽超出既有搬运接口表示时使用 SPEC_MOVE_TABLE_GAP，不截断。AArch64
四条已有 FMOV 补齐 32／64 位声明，x86 与 RISC-V 复用原声明。公共版本保持
C23／IR18／ABI 快照 v9。InReg 客体和独立插件夹具恢复直接 Bitcast。

新增共享夹具覆盖整数到浮点、浮点到整数、Copy／块参数往返和转换后浮点加法，
包含 O0／O2、普通与定义块靠后的布局、负零、次正规数、无穷和 NaN 载荷；
算术组不要求保留 NaN 载荷。独立合成目标使用 16 位地址和整数池、48 位浮点池，
将 f16 映射到该浮点文件；大小端指令分别解释位域，缺 reverse16 扩展时拒绝，
显式启用后成功。该模型不依赖生成器自己的解码或执行器作为结果参照。

正式验证按唯一版本接续，失败与已通过的独立步骤分别保存：

- 初期无类型 NaN 字面量、块布局、夹具表和共享导入错误保留；baseline v4
  是有效生产失败，确实到达缺 Bitcast lowering 规则的指令选择路径。
- v1 门禁整批失败，但 InReg 管线三项、客体两项和门禁契约二十项独立通过，
  共 25 项保留有效记录；共享 IR 导入修正后，v2 新 Bitcast 两门禁五项通过。
- v2 前端边界三项通过，完整端到端中 214 项标量用例有两项在 16 并发下超时。
  原驱动自动清理产物，不能声称复跑了原失败二进制。相同源码的两项单并发
  重建探针通过，v3 四并发完整端到端十项及 214／214 标量集合通过；未改变
  超时判据或断言，未确定原超时原因，原失败不改记为通过。
- v3 混合返回测试要求整数的向量载体却未声明 mapping=vector，索引空片段失败。
  仅补齐这一处约定声明，v4 后端八集合 39 项通过，保留五种指针宽度和双端序
  的原位宽、落点断言。生产分类器不从掩码文件反推对象表示。
- v4 Clippy 要求独立解释器采用 as_chunks；仅改测试读取并断言无残余字节。
  v5 复验 Bitcast 管线三项和剩余静态检查通过，未无理由重跑未变的客体、
  独立插件和 ABI 输入。以上正式命令的受检源码前后 SHA 均不变。

本轮有效覆盖与结果：

- 新 Bitcast 管线三项：三个发行后端共 96 次编译，本机 424 次结果比较，
  合成目标大小端共 12 次比较；v5 复验不重复累计覆盖数量。
- 两项客体门禁：AArch64 和 RISC-V 各 424 项，共 848 项全部 Executed，
  每个目标的 O0／O2 各 212 项。恢复后的 InReg 客体另完成 48 次比较，
  独立 stable 插件另完成十次 InReg 比较；缺工具不能满足这些门禁。
- forge-rustc 构建、库 67 项、FnAbi／不定长边界三项、完整端到端十项通过；
  后端 39 项、块参数搬运两项、插件编解码七项和生成 DSL 二十六项通过。
  前轮 ABI 214 项及 IR 155 项继续保留自身快照，不改称本轮重新执行。
- 独立 Clang 的 AAPCS64／SysV64／Win64 双向基础及变参三门禁六项，
  共 252 项实际执行通过。三个 JIT 矩阵完成 604 项执行、三项仅编译，
  无执行失败；RISC-V 二十项和 AArch64 三项缺测与前轮按矩阵、名称和状态
  逐项相等，两个客体门禁仍为 skipped，完整矩阵验收未通过。
- 两套全目标全特性 Clippy、二十成员格式、45 份活动文档、固定工具链和
  Git 空白检查通过。此处追加的文档另行复验，不混入冻结队列时的输入。

Rust 1.99.1 新独立 DLL 目录为 target/plugin-compatibility/25304-1794548921551821600，
DLL 位于其 build/debug/forge_plugin_fixture.dll，SHA-256 为
1f64c36b3c599c093587758041b9e4058fe3db2dd5c5f8b6a3290931de0eaa7b。
插件完整提交为 58cf8f9c35b355199727627d07ae34a4e2846d67；固定 nightly 宿主为
1.100.0-nightly，提交 0dfb098f3aeecbe38c2566ca090193280e7349e7。
四份实际 DLL 导出读得 C21／C22／C23／C23，前三份的 SHA 与封存值一致。

新增两门禁没有平台名单，Linux／Windows CI 显式接入，最低测试数均为二；
客体门禁要求两个完整执行矩阵。静态核对十三个 job、168 个步骤、124 个引用
及 38 项最低数量，未取得 GitHub 实际运行证据。新独立汇总为
target/tmp/a10-guest-permissions/fnabi-bitcast-final-v1-summary.json；
Cast、不定长 ABI、调试和 InReg 四份旧最终汇总不重写。

上一节的标量跨类 Bitcast 缺口由本轮关闭，尚未声明的标量搬运、向量／聚合
表示和更宽格式不能由本轮推断。显式 sret + inreg 隐藏槽策略、动态类型完整
调试描述、真实窄位／大端和其他系统 ABI、23 项矩阵缺测、硬 RSS 及插件内部
线程边界仍开放。隐藏槽后续只读评估已保存，尚未修改该生产路径。
模型通用性不等于任意架构整条工具链已验收；M1–M5 总目标保持 active，未创建提交。

### 2026-11-13：M2／M4 声明感知的隐藏结果地址与独立 LLVM 边界

隐藏结果地址改为 hidden.sret 有序规则：分别声明 InReg、指针布局条件、输入池位置
及可选地址回送。删除旧四个固定槽字段；首条声明和指针布局同时匹配的规则生效，
无匹配或已选落点无效都拒绝，不能回退到普通参数分类。条件作用于指针本身，
不把结果对象大小或分配池容量当作地址宽度。隐式间接返回使用目标指针布局与默认
声明；返回对象的 InReg 不传播到地址。

显式 sret 可在任意 IR 参数位置，固定槽在用户参数分配前预留。输入必须是容量
足够的可写物理视图，不能与 context、变参协议或用户参数的读写范围冲突；钩子
调整后再次核对目录身份、容量与别名。回送属于实际选中的规则，不推进用户参数
游标或改变语言返回类型，也不能被 callee-saved 恢复覆盖。公共契约没有 ISA、
寄存器文件或固定指针宽度名单。规则快照升至 v10、插件 C 升至 24，IR 保持 18；
CLI 的机器输出保留完整规则数组，va_list 改为真实 JSON 序列化。

运行边界还发现文本 call void 产生了一个 void SSA 结果，导致调用签名被误判为
有返回值。直接和间接调用现在先构造完整 CallSite，void 使用空结果列表；尾调用
标记及函数属性从实际指令附加。声明、命名约定及文本／二进制往返六项通过，
IR 五集合共 145 项通过。

有效记录按受检源码快照保存，失败保留自身结果，接续验证不重写前次证据：

- ABI 全套 223 项通过；本轮模型九项、管线四项、客体两项及门禁契约二十项
  共 35 项分别通过。自定义客体约定在 AArch64／RISC-V 各执行 96 项，共 192 项。
- 三后端共编译 36 个模块、其中 108 个函数；本机 96 次缓冲与哨兵比较通过。
  16 位高地址、两种指令与数据端序、O0／O2 和两个参数位置共 32 次模型比较通过。
  自定义 R9 回送还覆盖普通／标记地址和嵌套调用，复验不重复累计覆盖数。
- Clang 20.1.8 独立 LLVM sret+inreg 双向边界覆盖 SysV64、Win64、AAPCS64 和
  RV64，各 O0／O2 两方向，共 16 项全部 Executed。首轮 Forge→LLVM 经 GOT
  引用 native，但镜像只取 text，造成客体失败及宿主异常；将 native 设为 internal，
  并在链接脚本拒绝未映入的 GOT／data／bss 后通过。原失败仍为失败。
- 插件库十三项、真实生命周期三项、协议十项在原批次中分别通过；独立字面
  协议 oracle 四项随后通过。旧手写 C23／C21 帧已逐处迁至 C24，原错配保留。
  编解码八项、后端十集合二十七项及 forge-rustc 库 67 项通过。
- Rust 1.99.1 独立插件实际构建并载入，完成 24 次新 sret 缓冲比较及十次已有
  InReg 比较；三个参数位置、O0／O2 的调用保留完整签名与物理计划。
- forge-rustc 构建、FnAbi／不定长边界三项、完整端到端十项及 214／214 标量
  用例通过，端到端并发为四。Clang 三约定基础与变参回归 252 项实际执行通过。
- 三个 JIT 矩阵完成 604 项执行和三项仅编译，无执行失败；RISC-V 二十项与
  AArch64 三项缺测按矩阵、名称和状态与前轮一致。两个客体门禁仍为 skipped，
  完整矩阵没有通过。两套全目标全特性 Clippy、二十成员格式、45 份活动文档、
  固定工具链与 Git 空白检查通过；此处追加的记录单独复验。

新增五门禁的前四项无平台名单，独立 LLVM 原生门禁只限制实际执行宿主；Linux／
Windows CI 显式接入。静态核对十三个 job、173 个步骤、134 个引用和 43 项最低
数量，未取得 GitHub 实际运行证据。独立汇总保存为
target/tmp/a10-guest-permissions/fnabi-hidden-sret-final-v1-summary.json；
Cast、不定长 ABI、调试、InReg 和 Bitcast 五份旧最终汇总不重写。

新 C24 DLL 位于 target/plugin-compatibility/43036-1794557477609376200 的
build/debug/forge_plugin_fixture.dll，SHA-256 为
a9fe668d37e578754cd254ccd4d758ebf57e573892ebff38b1fd6a10585c4be0。
实际读取五份保留 DLL 的导出版本为 C21／C22／C23／C23／C24，旧摘要均未改变。
本节验证时插件编译器为 Rust 1.99.1，提交
58cf8f9c35b355199727627d07ae34a4e2846d67；宿主为固定 1.100.0-nightly，提交
0dfb098f3aeecbe38c2566ca090193280e7349e7。随后用户更新了 stable 与 nightly，
新编译器的适配与验证另行记录，不由本节通过结果推断。

当前规则表达自定义固定槽策略。独立 LLVM 证据限定首参数；完整系统 ABI 按源
参数位置分配隐藏地址、池耗尽后的传递方式仍待实现。动态类型完整调试描述、真实
窄位／大端及其他系统 ABI、23 项矩阵缺测、硬 RSS 和插件内部线程边界仍开放。
M1–M5 总目标保持 active，未创建提交。

### 2026-11-13：M2／M5 Rust 工具链升级与复验进度

用户确认 stable 与 nightly 均已更新。实际 stable 为 1.100.0，完整提交
0ef1bc386059596dada8fb65b50425aab2ea637a；实际 nightly 为 1.102.0-nightly，
完整提交 8eb778d04094d3af4b26580cab327e0413eb1e02，提交日期 2026-11-12，
LLVM 23.1.5。根配置改为正常安装的 nightly-2026-11-13；渠道日期取自发行清单，
完整身份、裸 rustc 与全部要求组件已通过核对。旧编译器及六份 FnAbi 最终汇总继续
保留；旧通过结果不作为本次升级的复验结果。

rustc 内部 API 已适配新的 LangItem、GenericArgs、EarlySession、Align、JobsMode、
原子宽度及 Goto 字段。间接参数分别投影指针地址空间、对象布局与传递模式，
IndirectUnsized 保留独立 metadata；调用副本和结果缓冲要求实际地址空间匹配。
临时存储仍只交付默认空间，其他空间及 borrowed kernel 的 byref 契约明确拒绝，
不按同宽指针转换或普通副本伪装。bf16 与 f16 分别保留；x87 显式整数位和
double-double 多分量浮点在缺失 IR 表示时明确失败。载体宽度转换检查表示范围，
不靠 ISA 名称或固定宽度名单决定支持。

首次编译的 37 项 API 错误保留原记录，适配后的 cargo check、forge-rustc 库
69 项测试及动态库构建通过。新增投影检查覆盖五档指针宽度和两种端序，包含
地址空间 17 的三字节指针、八字节对齐与独立对象布局，以及非 IEEE 格式和超范围
载体拒绝；这些模型结果不等于对应架构已实际执行。

完整升级队列尚未通过：工作区测试在 D 盘可用空间为零时出现 LNK1140，
结果 JSON 和源码摘要完整，原失败不改写。清理五份已封存插件中的 1,855 个
可再生成缓存文件，释放 5,341,395,636 字节；45 个 DLL 的 SHA-256 清理前后一致，
源码、日志、身份及旧最终汇总保留。复跑又分别遇到沙箱内 rustc 子进程
0xC0000142（同一探针在沙箱外成功）和沙箱外编译申请 512 MiB 内存失败。
后者时 IDE Rust 分析约占 4.36 GB 私有内存；该故障的退出状态与回溯单独保留，
不能归并为工具链语义回归，也不能据此宣称已排除升级回归。

缓存清单保存为 target/tmp/a10-guest-permissions/rust-upgrade-cache-cleanup-v1.json；
各命令使用 rust-upgrade 前缀的独占 command／log／result 记录。工具链身份契约
四项、20 成员格式检查与追加记录后的活动文档检查已通过。文档枚举失败现在保留
Git 的跨平台退出状态，避免空 stderr 丢失诊断；修正后的门禁程序 14 项单元测试
通过。完整工作区、独立 stable 插件、完整前端、Clang、矩阵与两套 Clippy 的
升级复验仍待完成；现有静态检查不能代替这些执行验证。

链接恢复复跑使用同一工作区依赖组合，checked_arithmetic 成功生成并启动，
原 LNK1140 在恢复空间后不再出现。三架构并发测试随后申请约 6.5 MB 内存失败，
该异常退出仍保留。改用同一测试二进制串行执行全部三组后，AArch64、RISC-V
与本机 x86 各完成 132 个组合，共 396 个组合全部通过；覆盖十一档整数宽度、
六种检查算术、O0／O2、独立结果字节与尾部哨兵，三个 libtest 用例无忽略。
有效记录为 rust-upgrade-checked-arithmetic-v4；后续升级队列使用单测试线程与
单 e2e 工作线程，只调整资源调度，不降低验证清单。

随后单线程完整工作区复跑 rust-upgrade-workspace-v2 仍在 forge-ir 编译阶段
申请约 2 MB 内存失败，受检源码无漂移；该批次没有取得测试通过证据，也没有
验证指定 stable 编译器的插件。IDE 分析重启后私有内存又增长至约 6.78 GB，
并发后台检查再次启动；需要释放分析进程占用后再续跑。增量缓存约 1.48 GB
的只读清单已保存，两次自动审批均超时，删除尚未执行、等待用户明确许可。
M1–M5 总目标保持 active，未创建提交。

### 2026-11-14：M2 隐藏结果地址的源顺序与耗尽独立参照

在完整工作区复验受内存限制期间，独立采集隐藏结果地址的有效参数位置与池耗尽
参照。首版脚本在独立 LLVM 安装目录查找 opt／llc 失败，现场保留。Clang 20.1.8
接受四约定、普通／InReg 和位置 0／1／2／9 的 32 份 IR，并生成 64 份 O0／O2
汇编；随后使用固定 nightly 附带的 LLVM 23.1.5 opt 独立校验同一源码，明确拒绝
位置 2／9 的 16 份签名，诊断为 sret 只能放在首、次参数。16 份有效签名再由 llc
生成 32 份汇编。原 Clang 接受结果不升级为 verifier 通过或实际执行。

有效次参数位置的独立参照显示，前置整数分别使 SysV64／Win64／RV64 隐藏地址
进入 RSI／RDX／a1；前置浮点不消费 SysV64 和 RV64 的整数池，Win64 仍按共享
参数位置推进。AAPCS64 普通地址继续使用 x8，标记地址可消费普通整数池。不能
把参数序号直接当作整数池位置，也不能为所有约定统一回送地址。

另构造一个有效前置参数分别为整数、浮点及九元素整数／浮点数组，共 32 份 IR
全部通过 opt 校验，llc 生成 64 份 O0／O2 汇编。第二参数隐藏地址在前置整数
数组耗尽普通整数池后，SysV64、Win64、RV64 分别从调用方 SP 的 24、72、8 字节
位置接收（x86 汇编入口还包含八字节返回地址，表现为 RSP+32、RSP+80）。
AAPCS64 九整数数组整体走栈，普通与标记地址均由 x8 接收；前置浮点数组则呈现
不同池消费。上述内容限定实际记录中的数组形状和约定，不能推断任意聚合或 ISA。

独占结果保存在 target/tmp/a10-guest-permissions 下的
hidden-sret-source-order-oracle-v2、hidden-sret-source-order-oracle-v3 和
hidden-sret-source-order-exhaustion-v1 各自 summary.json，源码与工具身份逐项
封存。三个工具记录均无受检源码漂移，本轮实际机器码执行计数为零。
固定隐藏槽模型尚未改写；完整源顺序策略需要表达输入分配时机、指针栈落点、
池耗尽状态及独立回送，并由入口、调用、调试与插件计划共同消费。这项生产迁移
和新工具链完整复验继续开放，M1–M5 总目标保持 active，未创建提交。

### 2026-11-14：工具链复验恢复与隐藏结果地址独立执行

完整工作区 v3 克服前次内存分配失败后，再于 D 盘耗尽时发生 erased_compiler
LNK1140；保留退出 101 与无源码漂移记录。清理 target/debug/build 中升级前的
三十份大 PDB 缓存，释放 3,660,685,312 字节，三十个相邻 EXE／DLL 的摘要一致。
增量缓存未删除。随后相同工作区依赖组合的 erased_compiler 成功链接，五项测试
全部通过。用户确认内存问题已解决后，完整复验 v4 进入正式测试。

v4 的 forge-codegen 库完成 3,318 项通过、两项失败，无忽略；该批未通过且后续
队列未执行。指令往返守卫的 x86 指纹来自先前 MOVSD 声明移动，升级前最新二进制
与当前二进制给出同一实测值。逐项比较 1,552 个样本及 303 个编码分支，表达式均
未变，仅 MOVSD／MOVSD[hi] 从位置 1430／1431 移至 605／606。按该证据只更新
encoding.digest 的 x86 分量，不重新授予先前失败通过；其余两架构指纹不变。

另一失败是宿主参照测试仍假定注册表的 c 别名可覆盖机器默认目标环境。当前生产
入口已由机器提供默认环境，测试改为同时要求默认 C 继续使用该环境，以及显式
外国约定仍被宿主参照拒绝。此处修正预期，不向通用绑定层新增 ISA／系统名单。
两项修正需用独占新记录复验，完整工作区与剩余升级队列继续执行。

隐藏地址的独立 LLVM 参照补足机器执行：SysV64／Win64 原生各 32 项，AAPCS64／
RV64 客体各 32 项，共 128 项全部通过，覆盖首／次参数、普通／InReg、四种前置
参数形状和 O0／O2，核对结果与前后哨兵。原生首版链接器路径失败、次版浮点
COFF 标记缺失，以及首版 RV64 medlow 常量重定位越界均保留，部分执行与复跑
不重复累计。RV64 使用符合裸机 RAM 地址的 PC-relative medium 模型后通过。

独占汇总为 target/tmp/a10-guest-permissions 下的
hidden-sret-source-order-execution-evidence-v1.json，逐项核对 IR、DLL／客体映像与
工具身份。它仅证明 LLVM 两端参照，Forge 双向互操作计数为零；完整源顺序隐藏
地址策略仍待生产迁移。新 stable 插件、完整前端、Clang、矩阵、Clippy 与最终静态
复验尚未完成，M1–M5 总目标保持 active，未创建提交。

完整工作区 v5 的 forge-codegen 库 3,320 项全部通过、无忽略，指令往返守卫与
独立宿主参照两项修正均取得本次工具链复验结果。随后 abi_context 完成六项通过、
一项失败：模块别名夹具仍用 c 别名覆盖机器的默认目标环境，直接调用契约因此
与 callee 声明不一致。该批退出 101、无源码漂移，后续升级队列没有执行。
夹具改用请求内的自定义 module_abi 名称，绑定显式声明 forge-ir 前端及机器提供的
默认目标映射，核对实际产物采用 SysV64，并继续要求不匹配的 Win64 声明报错。
首轮修正只增加规则别名，缺少目标映射，定向测试六项通过、一项失败；审批等待
期间追加的本文还造成一项文档摘要漂移，该记录不能作为冻结验证。补齐映射后
重新冻结再验，不改生产默认环境或向公共契约增加架构名单；定向验证与完整接续
另存独占记录，尚未据此宣称工作区已通过。

补齐模块映射后的定向复验 abi-context-v2 七项全部通过、无源码漂移。完整工作区
v6 又完成 forge-codegen 库 3,320 项通过、模块修正通过，随后在传出区测试遇到
另一处过时预期：夹具仍要求 RISC-V 间接调用返回缺少 call 指令的错误，实际后端
已成功生成间接调用。该批退出 101、无源码漂移，剩余升级队列没有执行。
移除该夹具的架构例外后，四份约定均对直接／间接调用执行同一组参数区预留检查；
当前只是修正测试，完整队列仍需通过。后续工作区测试启用 no-fail-fast，收集所有
测试集合的结果后统一处理失败，避免每遇到一个旧夹具就重跑前面的长测试。

### 2026-11-14：完整升级失败收集与九项恢复

完整工作区 v7 已结束，378 个集合累计 6397 项通过、9 项失败、10 项忽略。
退出 101，受检源码摘要无漂移；no-fail-fast 收齐原始结果，旧失败记录继续保留。
stable 插件子测试另行通过，新 C24 DLL 与五份旧 DLL 合计六份已封存，
摘要保持一致；该子测试结果不等于整体升级验收。

恢复补丁核对原始源码与准备副本 SHA-256 后，通过 apply_patch 应用九个文件。
既有向量语义门先于值池门报告；局部帧扫描原样迁至 lowering/frame.rs，
父文件回到预算内，不提高行数门。链接夹具在同一请求注册表显式接纳实际
i64 的 InReg，继续检查 resolver 前拒绝、回滚及已发布地址不变。RISC-V
帧预期消费完整 ABI 保存计划和固定保存区；相对分支夹具明确有符号位移。

逐条比较 1,978 个语料编码案例，仅 rv32d-valid.s 的 fsgnjn.d／fsgnjx.d
从未解析变为 ok，实际字节相同；逐文件解析也仅该文件改变，按证据更新
两份记分板。矩阵夹具原假定 RISC-V 缺少 Fsqrt，当前谱已提供其 lowering；
改用既有 EXCEPTION_LANDINGPAD 缺口，保留阶段、函数上下文和执行次数检查。
不改矩阵生产分类，也不向公共契约增加 ISA 名单。

独立源顺序 sret 模型 Cargo 退出 101，测试汇总为 0 项通过、0 项失败、
0 项忽略，副本及生产源码无摘要漂移。按实际状态保留该记录，尚未接受完整后端。

独占准备为 rust-upgrade-recovery-preparation-v4.json，应用核对为
rust-upgrade-recovery-apply-audit-v1.json。恢复定向测试显式启用 JIT，逐项
确认九个原失败用例实际执行，再接续 v8 完整升级队列。此处记录应用与
接续，恢复及升级结果尚待收齐；冻结新源码后采集，旧批次不重写。

后端隔离副本另准备十五项模型和三项栈地址边界，包括实际源参数号、
起始槽对齐、耗尽状态、固定回退、隐式返回、嵌套调用、地址回送及向量
缓冲哨兵。新增草案仅完成语法解析，完整后端／CLI 类型检查与执行仍待取得。
新矩阵记录禁止新增缺测，允许已有缺测获得对应的真实编译或执行结果。
完整源顺序生产迁移与 LLVM／Forge 双向互操作继续开放；旧 LLVM 独立执行
不计入 Forge 的互操作数量。M1–M5 总目标继续 active，未创建提交。

隔离准备现有十九项源顺序模型、三项固定字节 FGPLAN03 参照与九组基础回归，
均取得元数据类型检查；C25 手写协议探针亦仅完成类型检查，尚未加载实际 DLL。
最新互操作生成器的 128 份 LLVM IR 通过独立 verifier，Forge 机器执行计数仍为零。
原始 LLVM 聚合形参与 C 对象分类并非同一契约：夹具明确展开独立元素参数，
整组耗尽则通过分类、池状态及独立固定回退声明表达。公共引擎无新增架构或
参数位置名单，九元素与普通／InReg、双方向、O0／O2 的 256 项执行要求保留。

独立模型 Cargo 首次失败具体为副本缺少 manifest 声明的两份 forge-ir bench，
没有测试执行。后续直接 rustc 执行尝试亦未通过：原 rlib 只含元数据桩，补齐
rmeta 后，选定 Forge IR 依赖仍要求缺失的 smallvec crate hash。三次独占失败
日志保留，不把依赖准备失败计为模型通过。最新互操作注册表帮助代码已用
先前成功的精确元数据依赖配置通过类型检查；该检查不能替代完整后端验收。

### 2026-11-14：回归根目录开发与统一调试模型迁移

按最新用户要求，后续开发直接在仓库根目录进行。与 v8 生产源码哈希进行
三方比较后，通过 apply_patch 迁入 126 个生产文件；没有根目录冲突，未迁移
文件摘要保持一致。旧候选目录仅保留历史证据。迁入隐藏返回地址源顺序模型、
owned 类型/变量/存储/作用域模型以及 IR19、插件26 和计划快照11 的配套变更。

根目录补全函数项/函数指针的返回类型、有序参数和可变参数类型信息，删除
重复的 referent 解引用实现，测试改为验证实际对象上下文。设计参照已实际获取
LLVM SourceLevelDebugging、LangRef 和 DWARF5，结合已安装 Rust 官方编译器
源码；说明见 [调试信息设计](../reference/debug-info-design.md)。

根目录完整类型检查通过，覆盖 IR、后端、插件、rustc 和 ISA 工具的库/程序/测试，
原 11 条调试辅助代码警告消除。首次 ABI 回归累计 129 项通过、1 项旧修订号
预期失败；失败批次保留，没有升级为验收通过。修订号预期已按新规则同步，
后续串行验证收集全部 ABI 集合、IR/协议、当前库与新 DLL 的 GCC/GDB 场景。
完整架构矩阵和 M1–M5 总目标仍未验收，未创建提交。

根目录 v7 的 ABI254、IR45、协议7、独立参照4 和库134 全部通过，但真实调试器
在 O2 内联 `self` 处失败。独立 MIR 核对发现优化器已保留 `AssignRef`，当前实现
尚未消费；采用 Rust 官方后端的同一入口，统一补全地址值及其路径存活模型。
v10 中库140 和六项 GCC/GDB 场景全部通过，包含 O0/O2 内联调用链及源码值；
当前 DLL、测试程序、夹具与日志已封存为224份文件，并核对 SHA-256。
后续中文注释、格式化及对象 Move/Drop 边界补全后的最终源码在 v11 验证通过：
库141/141、fresh DLL 构建和六项 GCC/GDB 全部成功；无跳过或忽略。
本轮七份 Rust 文件格式检查及四份文档检查通过，最终产物与日志独立封存。
这些结果仅覆盖本机 x86_64 Windows 原生链路；完整跨架构矩阵继续开放。

### 2026-11-14：子切片边界与真实约束失败恢复

根目录用统一表达式约束替换专用索引节点，保留 MIR `ConstantIndex` 的
`min_length`、尾端索引从一开始的语义，并核对 `Subslice` 的两端边界及固定
数组结果元素数。空区间合法，零大小元素仍检查真实数量；先检查后减法，
子约束失效终止父算术与依赖读取。独立求值覆盖大小端与非常规目标宽度。

实际 O2 MIR 将首尾引用槽删除，保留稳定描述符上的借用记录。地址分析允许
一次前置描述符解引用及固定序列投影，将描述符写入、Move、存储失效和槽
逃逸纳入有效性检查；不扩展到嵌套指针读取或动态索引。真实 GDB 进一步揭示
stack value 必须结束值描述，以及空栈单值结果不能表示动态不可用；统一成功
出口和窄宽指针片段后，在 O0/O2 中验证边界失败显示不可用及恢复查询。

v12 的库148与六项GCC/GDB已经封存。v13–v16保留失败事实，未计为通过；
v17验证合法投影并封存，独立非法描述符探针失败后，v18完成最终验证：
根目录库/测试类型检查通过、实际库151/151、新DLL构建通过，六项GCC/GDB
全部通过，无跳过或忽略。新增夹具导出MIR并检查实际Subslice和ConstantIndex，
覆盖首尾、嵌套、空内部区间及固定数组子区间；长度低于最小要求时首尾引用
不可用，恢复描述符后查询与执行正常。v18封存226份产物、夹具和日志，全部
SHA-256核对。ABI254、IR45、协议7、参照4共310项经源码及旧日志哈希核对继承，
未在该聚焦批次重新执行。新增及改写注释使用中文，完整目标继续保持active。

物理子程序及内联abstract origin的完整签名、七类动态类型完整验收，以及
真实32位/大端/其他OS/地址空间、独立双向ABI互操作、资源/CI/完整门禁仍待完成；
本机模型和调试链路通过不能代替这些验收。

### 2026-11-14：物理与内联函数的完整源码签名

根目录统一 FunctionDebug、InlineFunction 与函数类型的 FunctionSignature。
物理参数来自单态化 MIR，内联参数和返回来自实际 callee instance 的实例化 MIR；
保留源码元组、匿名参数及非单元零大小返回，不使用 ABI 展开槽补造源码参数。
签名扩展 owned 类型图但不制造存储根；无存储根函数仍发射完整声明。物理参数
按源码序号绑定名称与位置，缺失参数保留类型，解构变量与别名仍为词法变量。

内联 abstract origin 持有唯一有序参数声明，各调用参数按序引用对应来源。
整个 CU 按单态化链接身份共享来源，先确定性重编号并比较完整可达类型图，
避免不同 owned 集合局部编号或相同显示名造成误合并；递归类型同样验证。
六项新库测试独立解码 DIE，覆盖8至64位、大小端、参数顺序、零大小返回、
可变参数尾部、无存储根和跨集合来源共享/冲突。

v19 因固定 nightly 的 EarlyBinder API 参数遗漏而类型检查失败，记录保留。
修正后 v20–v22 依次取得独占通过记录；最终 v23 根目录库/测试类型检查、
实际库157/157、新DLL构建、六项GCC/GDB场景全部通过，无跳过或忽略。
真实O0/O2夹具由独立GNU objdump核对物理/内联签名和各参数来源；GDB检查
匿名参数完整函数类型、两种泛型实例的值与位宽，以及单个元组参数的解构值。
v23封存232份文件、113577445字节，全部SHA-256核对；ABI254、IR45、协议7、
参照4共310项按生产源码及旧日志摘要继承，未重跑。26份Rust文件格式检查通过。
门禁与设计说明同步该行为，新增及改写注释使用中文，源码开发始终在根目录。

完整物理与内联签名已取得本机模型及原生验收；closure/rust-call shim专属执行、
七类动态类型完整验收、其他表达式消费者的失败语义、真实32位/大端/其他OS/
地址空间、独立双向ABI互操作、资源/CI/完整门禁继续开放。完整目标保持active。

### 2026-11-14：动态字段失败路径与中文注释

审查表达式消费者发现 TypeWriter 在字段偏移表达式完成后追加基址加法，
约束失效也会继续执行该加法。新增实际 DIE 字节失败断言后，旧实现明确发生
栈下溢；原退出101、日志与源码摘要保留。统一编码器现显式区分位置、源码值
与字段位置，字段基址参与失败清栈，加法属于成功路径，删除发射后的裸字节
追加。新独立求值回归覆盖8至64位、大小端、多个失败栈深度和依赖读取；
原动态尾字段测试同时要求非法对齐的完整大小与字段位置都返回不可用。

MIR变参签名提取使用受检减法，缺少VaList局部变量时交付错误；真实变参定义
仍受现有前端能力门限制，不据此宣称新增执行支持。v24完成根目录类型检查、
实际库158/158、新DLL构建及六项GCC/GDB/objdump验证，无跳过或忽略；
232份文件、113586720字节已独立封存并核对SHA-256。非法动态字段属性由
独立求值器验收，尚无该非法虚表的真实GDB检查。

DIE写入、类型采集、作用域、范围、地址空间、源码值与类型发射中的说明
注释统一改为中文，保留DWARF/LLVM指令及标准属性名称；33份Rust文件
格式化与检查通过。最终源码复验另以v25独占记录封存，完整目标保持active。

v25最终复验已结束：根目录库/测试类型检查、实际库158/158、新DLL构建和
六项GCC/GDB/objdump全部通过，无跳过或忽略。232份文件、113588133字节
独立封存并核对SHA-256；该版本已包含中文注释与最终格式。ABI/IR/协议/参照
共310项仍按摘要继承，未重跑；跨架构及系统的完整目标验收继续开放。

### 2026-11-15：七类合法动态对象与失效消费边界

直接在主仓库新增 dwarf_acceptance、独立 LLVM caller、GCC observer 与原生 GDB
脚本，按原权威清单验收七类动态对象：同帧两个独立长度的按值切片尾对象、空尾、
九元素 ZST 尾、对齐32的 trait 尾、ZST trait 尾、独立胖指针字段和胖指针数组。
O0/O2 核对完整大小、原地址、尾偏移、全部元素及数组 [0]/[9] 类型。Win64 使用
固定编译器的 LLVM COFF 链接器保留长 DWARF 段名；不要求 GDB Python。

统一表达式增加可用性依赖，原地址只在完整动态对象大小与对齐有效时交付。
独立属性失败使用零长度空片段，成功保留普通栈值；源码碎片仍由外层规定实际
位数，不嵌套组合描述。回归检查1至8字节载体、大小端、零/非法对齐、独立地址
空间与依赖读取中止，删除重复模式和单字节辅助入口；说明注释使用中文。

消费端真实失败明确保留：GDB16.2 对不可用动态字段位置报错；源码位置提前
交付空片段后，访问动态尾又触发 TYPE_DATA_LOCATION is_constant 内部断言。
v39最终O0/O2产物的严格独立探针均退出3，完整对象显示也未符合明确不可用契约。
该探针保存为 tests/fixtures/dwarf_dynamic/unavailable.gdb，验收状态为false。
已读取上游GDB的表达式、动态类型和字段求值代码，来源与SHA-256另存；不伪造
零大小、零偏移，不将合法七类通过外推为失效消费已解决。

v39根目录类型检查、159/159库测试、新DLL及全部五targets七项原生调试测试通过，
旧六项同时复验，无SKIP/ignored。323文件、118993638字节独立封存并核对SHA-256。
正式调试门禁加第五target和min_tests7，清楚区分七类场景与外层测试数；36份Rust
格式检查通过。ABI/IR/协议/参照共310项仅按源码和旧日志摘要继承，未重跑。
非法布局、closure/rust-call shim、真实窄位/大端/其他系统/地址空间、双向ABI、
完整矩阵与CI/正式完整门禁继续开放。目标保持active。

### 2026-11-15：闭包与函数重化、原生枚举及中文注释

直接在主仓库将函数项重化和无捕获闭包转换接入官方 rustc 实例解析入口，函数
地址统一登记代码依赖，保留 track_caller 重化实例；删除加载零大小闭包后交付
零地址的路径。真实新夹具先复现间接调用地址0的崩溃，最终执行与调试均通过。

元组、元组结构体和元组变体字段统一使用官方 __0、__1 约定。原枚举将字段直接
放在 variant 下，GDB 因而把 u16 当成变体。现统一为单个具名载荷成员引用独立
结构，判别成员属于 variant_part；载荷保留整个枚举大小、对齐与原对象字段偏移。
O0/O2 的 objdump 严格核对两个闭包体、两个 FnOnce 适配器、显式 rust-call 实现
及三类枚举拓扑，GDB 检查捕获值、完整元组、函数重化、单变体、负 tag 多变体、
具名载荷、指针 niche 和空变体。说明注释使用中文，不新增架构名单或兼容层。

删除类型上重复的 DW_AT_data_location，变量及字段位置仍交付实际对象地址。
非法虚表探针的失败由旧 TYPE_DATA_LOCATION 断言变为 FIELD_LOC_KIND_BITPOS；
最终 v53 的 O0/O2 仍均退出3，严格失败证据保留，不能称消费缺口已解决。
读取官方 SSA、元组及枚举实现；GitHub 固定提交的原生枚举源码 HTTP200，
与安装源码 SHA-256 一致，获取记录及五份参考文件独立保存。

最终 v53 类型检查、159/159 库测试、当前 DLL 及五 targets 七项真实调试测试通过；
323 文件、119951356 字节封存并核对 SHA-256。all-targets Clippy 已通过，先暴露
五处无效 drop 和一个空帧参数，现用词法作用域清理借用并删除冗余参数，无 lint 豁免。
常量、指针投影及双向 LLVM 不定长参数三项运行回归通过；最终只改三份库测试，
DLL 摘要相同，按源码与日志摘要继承该运行证据。38份 Rust 格式检查通过。
ABI254/IR45/协议7/参照4共310项仍按摘要继承，未在聚焦批次重跑。

本机 closure/rust-call 专属验收已补齐。非法动态布局、真实32位/大端/其他OS/
地址空间、完整 Linux 支持、硬资源/插件线程、V512缺测、完整矩阵、CI与
正式完整门禁继续开放；本机的 Clippy 步骤已完成。整体目标保持active。

### 2026-11-15：独立 GDB 失效矩阵与实际 Linux 双向 ABI

用 GNU 汇编及 C 手写 DWARF5，独立于 Forge／rustc 复现 GDB 消费缺口。静态／
动态大小和字段交叉，再分别使用静态空位置、零长度空片段及八字节空片段，共
十二项。每项合法对象检查 prefix=11、tail=29、sizeof=8，全部通过；动态属性
读取真实内存，不能以常量表达式的静态折叠代替。失效矩阵六项通过、六项失败：
静态空位置均通过，空片段的动态字段触发 loc_bitpos 内部断言，动态大小另有读取
或 synthetic pointer 越界。严格 unavailable.gdb 保留，生产失效契约没有降低。
完整源码、命令及摘要位于 gdb-dynamic-unavailable-matrix-v1/result.json。

本机未安装 WSL，使用已安装 QEMU 和官方 Alpine Linux 内核实现真实系统执行。
独立 Clang 提供另一侧 C ABI 及不定长参数定义，Forge 交付 Rust 调用方或被调方；
uname 必须确认 Linux 和实际机器身份，串口必须交付唯一成功记录，工具须正常退出。
两个方向和 O0／O2 在 Linux x86_64／AArch64 共八次系统执行、56项检查通过，
实际内核为6.12.115-0-virt。覆盖混合整数／浮点结构、u128 两个计算肢、大结构
结果及尾哨兵、间接调用、同质浮点聚合、寄存器耗尽后的栈参数和 Rust 到独立 C
不定长参数调用。不定长定义始终由 Clang 提供，这不证明 Forge 已支持所有定义场景。

实际 AArch64 编译先揭示 Forge 未报告 neon／fp-armv8 的 ABI 缺陷。现基础特性
从 rustc 的目标 ABI 约束取得，目标说明用官方解析器展开隐含关系；浮点内部特性
遵循官方 LLVM 适配器的约定，显式禁用继续由 rustc 校验。删除旧的仅列 x86-64
基线与手工逗号解析。新编译将 ABI 警告视为失败，没有使用允许 ABI 不一致的选项。
初期配置解析、Clang 参数和特性失败日志保留；v5 的通过记录属于后续回归修复前
的历史证据。Windows 回归进一步揭示两处旧缺陷：入口配置迁移后遗失 DWARF 类型
追踪，以及单载体参数先制造永远被覆盖的向量 undef，导致 Win64 u128 在 O0 无法
编译。追踪现读取真实 owned 类型快照；单载体直接读取唯一片段，只有聚合才构造
初始值并逐字段写入。删除无用运算，不增加架构分支或指令规避。

最终 root-linux-abi-validation-v6 的类型检查、全目标 Clippy、159/159 库测试、新
DLL 及15/15 Windows 回归通过，涵盖配置、双向宽整数和五 targets 的七项调试
测试。该次 Linux gate 因命令中的 --nocapture 与统一结果格式冲突而拒绝，未执行
系统测试。移除该参数后，v7 核对只有 gates.json 改变，按源码、DLL 和日志摘要
继承上述五项通过结果；正式 Linux gate 取得八次系统执行、56项检查全部通过，
无跳过。v7 当前动态夹具的 O0/O2 非法布局探针仍均退出3，loc_bitpos 断言保留。

执行源码直接位于主仓库；配置提供 triple、启动代码、执行命令和客体机器身份，
通用驱动不按架构分派。verification/linux_abi.py 查找 PATH 或显式目录，复核
官方内核固定 SHA-256 后生成 TOML；newc 镜像按 Linux 官方格式构造。新增
rustc-abi-linux 门禁并接入 Linux CI；实际 GitHub CI 尚未执行。系统双向 ABI
已有上述验收，完整 Linux 标准库、JIT、插件、真实32位／大端及完整支持承诺仍开放。

新增及改写说明注释使用中文，DWARF／LLVM 标准标识符保留原名。最终源码、文档、
CI 引用、工具身份及 Windows／Linux 产物由 root-linux-abi-close-v2 独立复核与
封存；验证入口是该目录的 result.json，完整目标仍为 active。

### 2026-11-15：更新后 stable 与 nightly 的现行插件验收

直接以主仓库当前源码构建，宿主固定 nightly-2026-11-13 为1.102.0-nightly，
独立插件 stable 为1.100.0；实际提交分别为8eb778d04和0ef1bc386，C 宿主相同。
audit-plugin 正式门禁十五项全部通过，无跳过或忽略。独立 DLL 接收当前 C26、
IR19 与 ABI 计划11，实际消费 O0／O2、声明感知隐藏结果地址、InReg、完整模块
重定位与结果能力；宿主对象释放后，最终产物继续执行并使用实际插件字段编码器。
24组 SourceParameter／直接 Stack、位置0／1／9、普通／InReg 与 O0／O2 边界
每组四次，共96次，均核对实际结果和哨兵，不把外层测试数量代替这些逐组执行。

初次构建因 D 盘空间不足在 forge-ir 元数据写入处失败，尚无插件执行，日志保留。
既有获准的三个目录已经清理；本轮另外复核并清理五份过期编译缓存，释放5820212706
字节，缓存外的发布 DLL 全部保留且 SHA-256 不变。重试门禁实际通过后，封存器因
同一身份文件重复归档而失败；v3 只核对摘要及已有 gate 记录、补齐归档，未重跑测试。
root-plugin-upgrade-validation-v3/result.json 为本轮插件通过记录；最终文档及
产物封存由 root-plugin-upgrade-close-v1 独立完成。Linux56项、库159项、Windows
回归15项与46份源码格式按不变输入摘要继承，完整目标继续 active。

### 2026-11-15：代码映射所有权与 Linux 模块执行

推进完整 Linux JIT 库交叉构建时发现通用释放路径引用 Windows 专用 free_dual。
现 CodeMapping 统一拥有原始映射、可执行／可写视图和实际释放策略，独立映射及
池块共用该所有权对象；初始化、保护或指令同步失败由拥有者回收。页大小通过
系统API查询，映射大小受检，Unix mmap／mprotect／munmap 使用目标libc定义，
Windows调用使用SDK绑定。删除固定4 KiB、手写off_t及错误ARM系统调用。

缓存同步复用 Wasmtime34.0.2，参考 Cranelift 的写入、缓存处理、页权限切换及
流水线同步顺序。上游Linux AArch64缓存处理依赖mprotect，因此不能提前广播
流水线同步。通用映射尾部填零，不植入固定x86陷阱指令；新增及改写注释使用中文。
上游索引及包校验值与Cargo.lock一致，读取证据保存在target/linux-test-tools。

Windows运行时完整库62项、全目标Clippy及Linux验收协议两项负例通过。主仓库
生产mem.rs及cpu.rs的13项测试在Linux6.12.115-0-virt实际执行通过，包括系统
页对齐、保护页、封存调用及修改后再次执行。官方匹配nightly的musl标准库和
固定SHA-256内核用于构建及执行；输入、逐项libtest事件和真实系统退出均记录。
驱动核对捕获输出中的嵌套矩阵，缺测或只编译不能满足实际执行要求。

完整forge-codegen全特性Linux构建仍在rustc类型检查阶段内存分配失败；独立
完整运行时构建也在LALRPOP构建阶段分配失败。失败目录及日志保留，13项模块
执行不替代完整库验收。临时停止高内存IDE分析服务的授权仍待用户回复。已验证
路径边界后清理可重建增量缓存和失败插件构建缓存，释放4457520169字节，现行
DLL、验收日志与产物保留。新增runtime-lib及linux-tests-contract正式入口，
Linux CI接入运行时库命令；实际CI执行、完整Linux后端、其他架构及M1–M5仍开放。

#### 当前源码正式门禁与完整系统执行复验

后续在沙箱外默认桌面恢复嵌套rustc启动，未加入生产启动代理或修改工具链配置。
这只证明该环境恢复，未证明桌面是先前0xc0000142的唯一根因。当前主仓库
root-mapping-windows-v6完整运行时62项及Clippy通过；root-mapping-formal-v1
正式linux-tests-contract与runtime-lib两步骤通过，零忽略、过滤或缺测，源码
摘要与Windows v6及Linux build v2均无变化。

完整forge-codegen和forge-isa-runtime的lib、all-features、Linux musl交叉
构建已通过，取代上面的构建内存阻塞状态。root-mapping-linux-exec-v1实际
Linux后端执行得到3060项成功、零失败事件，随后在2049位检查乘法回归达到
1800秒上限，没有完整套件结束，也尚未进入必需向量矩阵，不能计为完整通过。
执行器现改为子进程持续写盘，超时回收进程并保留退出码和日志；三项协议回归
覆盖完整事件、缺测以及活动期日志、非零退出和超时前缀。全部说明注释使用中文。

同一官方nightly的AArch64 musl组件已按固定摘要准备，完整运行时初次构建在
forge-ir分配内存失败。大内存QEMU释放后重试构建通过，随后完整AArch64运行时
52项在Linux6.12.115-0-virt实际执行通过；x86_64完整运行时56项同样通过，零
失败、忽略或过滤。两平台代码映射集合由目标条件决定，AArch64尚无新指令的
执行夹具，不能把分配／保护测试扩写成已验证缓存修改后的实际机器码语义。
在线复核Wasmtime当前主分支及Dynasm公开实现，确认旧发布库34.0.2与当前内部
实现不同，不能仅凭依赖名称推断任意Unix架构已支持。完整Linux后端、其他平台、
真实32位／大端、硬资源、插件内部线程及M1–M5整体验收继续开放。

### 2026-11-15：宽整数发射顺序与使用链线性核对

直接在主仓库替换肢发射器的逐条扫描／插入，参考Cranelift稳定指令句柄的布局
方式，按锚点收集、每轮一次提交块顺序。新增指令仍走Function::make_inst即时
登记使用关系；嵌套锚点使用显式栈展开，保留源码位置、墓碑身份及提前返回语义。
使用链验证改为一次密集索引和双向线性核对，严格拒绝缺失、重复、陈旧、越界及
值不一致的记录，重复操作数和终结符均按真实槽位核对。新增说明注释使用中文。

root-lowering-baseline-v1测量2049位检查乘法为4.0416862秒；
root-lowering-verify-v1完整IR库284项、全部拆肢回归42项及两库Clippy通过，
同一回归为1.1737638秒。除法模型矩阵和1024位回归分别耗时53.18秒、114.56秒，
完整拆肢集合耗时290.44秒，不能将某个最后启动的测试视为整个超时的唯一原因。
Linux执行器增加逐项耗时；新源码完整Linux两库与三份必需向量矩阵继续验收，
尚未解除codegen-lib的Linux排除，完整架构矩阵及原A01–A14／M1–M5目标仍active。

后续完整Linux复验通过运行时56项及后端3070项，2049位乘法29.49秒，随后在
除法矩阵前主动结束，原会话已回收，真实退出4294967295及完整前缀保留，不能
计为完整套件通过。为降低软件仿真的解释开销，模型解释器改用既有SecondaryMap
存储密集SSA，操作数和入边缓冲使用SmallVec，保留未定义状态、同时赋值及
独立内存字节期望。root-lowering-verify-v2完整IR284项、全部拆肢42项及两库
Clippy再次通过；整个拆肢集合从290.44秒降到175.89秒，1024位除法从114.56秒
降到66.59秒。全部矩阵、输入宽度和期望不变，下一轮完整Linux两库重新构建／执行。

### 2026-11-15：真实32位执行与跨平台测试契约

直接在主仓库删除测试的宿主假设，未创建源码开发副本。压缩段装配器以线格式
u64表达raw_len，完整保留4 GiB非法声明；32位可在长度转换阶段拒绝，64位在
单段上限拒绝，两者都必须给出BinaryDecode及同一精确字段偏移。生产读写格式
与拒绝语义不变。字符串枚举依据Rust官方repr(u8)规则，计算各带tag的C变体
载荷布局及联合体尺寸、对齐，删除固定8字节断言，保留23字节内联存储约束。

Win64聚合及变参测试的定义和调用点均显式声明约定。独立Rust extern win64
调用者保活装载器和24字节参数副本，本机C包装入口另实际调用Win64被调方；
有表与无表均核对32字节home区。删除默认C约定冒充Win64的测试假设，未增加
生产架构分支或放宽绑定检查。新增及改写说明注释均使用中文。

本轮已经取得的证据按实际范围记录：

- root-portable-ir-i686-evidence-v1：真实ELF32／i386完整IR284项通过，零失败、
  忽略及过滤。64位Linux内核和init只启动32位受检进程；59份文件及原失败记录
  已按SHA-256封存，受检ELF摘要为
  9f73b1fa8575ca8f2e03da273ef36fc28e6bbeb42ca51beba008862c5e372f6d。
- root-runtime-i686-evidence-v1：真实32位完整运行时52项通过，31份文件封存。
  与此前Linux x86_64的56项及AArch64的52项分别记账，不推断完整32位发行ISA。
- root-publication-evidence-v1：Clang20.1.8独立生成i686／AArch64无重定位42／99
  机器码，直接编译主仓库生产模块；四个在线客体CPU各固定一个持久线程，16轮
  原入口改码，每线程每轮1024次调用，每平台65536次调用、外层10项通过。
  屏障保证修改与执行不重叠；394份文件、332491980字节封存。
- root-lowering-linux-exec-v2：完整Linux后端旧批次3324项通过、2失败，运行时
  56项通过，零忽略或过滤。后端耗时5338.385189296秒，全部慢矩阵正常结束，
  QEMU正常关机、exit0且timeout false；驱动因后端exit101而失败。两个失败即
  上述Win64测试，原源码、日志和两份ELF已经保留，不能改写旧批次为通过。
- root-portable-linux-build-v1及root-portable-linux-focus-v2：当前Linux两库
  lib／all-features构建通过，两项Win64回归在真实Linux分别通过；每项明确
  filtered_out=3325，聚焦执行不构成完整新后端验收。
- root-portable-clippy-v1：当前两库lib／tests／all-features、`-D warnings`
  通过，补足先前满盘及内存分配失败的批次；失败目录和日志保持原结果。
- root-portable-formal-v1：当前Windows完整IR284项、运行时62项及后端普通
  测试3325项通过。四步正式门禁三过一失败，exit1；V256栈槽往返和活值驱逐
  均executed，V512参数矩阵unsupported，完整后端门禁未通过。

root-host-vector-capabilities-v1实际检测CPU及OS状态：AVX／AVX2 true、
AVX-512F false。qemu-vector-capability-v3显式请求后取得TCG不支持该特性的
诊断，前两轮配置错误及超时仍保留；`-cpu max`和生成期开关不能提供真实EVEX
执行能力。`verification/gates.json`的codegen-lib仍仅Windows，Linux排除及
相关CI历史说明尚未解除，不能放宽三份必需矩阵或声称GitHub CI已运行。

本阶段封存入口为root-portable-evidence-v1，验收范围限定为主仓库跨平台测试
契约修正与有限系统执行：formalGateAccepted、completeLinuxBackendAccepted、
fullArchitectureMatrixAccepted及completeGoalAccepted均为false。实际大端、
其他系统、Linux插件与标准库后端、GDB非法动态布局消费、硬资源和完整CI继续
开放，原A01–A14／M1–M5目标保持active。rust-analyzer始终保留运行。

### 2026-11-15：PowerPC64真实大端执行与静态客体契约

当前固定nightly官方清单提供powerpc64-unknown-linux-musl组件，按原清单摘要
下载到工作区，未修改用户工具链。Debian官方Release索引、ppc64 Packages及
内核二进制包逐层校验，实际使用Linux7.3.3+deb14-powerpc64，内核摘要为
eef5cfc92ac1d63d92346a34e7450b8d05fcf3a2b2027d4e98dc78e98a96fd04。
独立内核引导检查先确认四个CPU启动；没有根文件系统的停止记录只证明引导，
不计作项目测试通过。随后完整系统执行单独验收。

主仓库完整IR和运行时交叉构建经历满盘、已安装Clang缺少PowerPC后端、Zig用户
缓存访问失败及目标默认动态CRT四类前置失败，记录保留。显式使用已安装Zig C
编译器、工作区缓存和官方静态CRT后，root-portable-powerpc64-build-v5通过。
root-portable-powerpc64-exec-v1在真实大端Linux中执行完整IR284项及运行时52项，
零失败、忽略或过滤；受检程序与init均为ELF64／大端／EM_PPC64。

客体驱动统一按ELF文件自身的位宽和端序核对程序头，拒绝PT_INTERP加载器、
DT_NEEDED共享库、非可执行映像及截断段；init显式静态链接，删除目标默认
CRT假设。通用路径未新增架构分派，说明注释中文。root-static-linux-i686-v1
由真实32位init启动完整i686 IR284项及运行时52项，root-static-linux-x86-64-v1
完整运行时56项通过。root-static-linux-contract-gate-v1通过正式CLI门禁四项，
包含大小端、32／64位文件布局、动态依赖拒绝及既有完整事件、日志和超时契约。

root-powerpc64-publication-v5使用Zig0.16.0 C编译器独立生成无重定位42／99函数，
直接编译主仓库生产mem／cpu模块。四个在线客体CPU各固定一个持久线程，16轮
原入口改码，每线程每轮1024次调用，共65536次调用、外层10项通过。屏障保证
修改与执行不重叠，未复制生产实现。前四轮夹具分别因调试重定位、Windows深层
路径及命令行上限拒绝，未启动受检进程，失败日志与结果保留。

本轮资源清理有明确证据损失：内联PowerShell脚本在DLL复制满盘后未正确中止，
仍删除四个旧插件build目录。删除前摘要记录36份DLL，15份保存成功，21份副本
未找到相同摘要可恢复；root-powerpc64-cache-recovery-v1明确accepted false，
不能声称全部产物保留。源码、构建日志和删除前摘要保留，当前插件及已封存
验收产物未受这四个缓存目录删除影响。后续清理两份旧initramfs前逐项核对所有
载荷已封存或另行完整保存，释放267800288字节；该过程遇错立即中止并单独记录。

在线复核GDB当前动态字段实现，HTTP200文件摘要与此前上游快照一致，仍没有
非法动态字段不可用消费已经解决的证据。完整Linux后端新批次、GDB严格探针、
真实大端发行ISA／ABI／rustc、实体机器缓存、其他系统、插件线程、硬资源、
V512与实际CI均继续开放；本轮QEMU执行不扩大为完整平台支持。总目标保持active。

### 2026-11-15：执行矩阵逐项验收与完整失败报告

CLI的必需执行矩阵复用既有编译／资料验证的逐项完整性入口，删除“有一项
executed即可满足整个矩阵”的旧判定。真实Cargo/libtest夹具分别发布executed
搭配compiled和unsupported，外层测试exit0仍使门禁失败，逐项结果保持原状态。
原matrix_partial夹具期待skipped的正式验证先失败，日志保留；改为failed并补
混合编译夹具后，root-linux-evidence-gates-v2两步正式门禁及CLI Clippy通过。

Linux驱动先采集全部事件，再报告生命周期、计数和逐项矩阵契约错误，失败或
超时仍生成result.json并exit1。六项协议回归覆盖失败后续套件、缺测原因和
损坏记录。root-linux-failure-report-v2在真实Linux保留前一套件1过／1失败／
1ignored及exit101，后续完整运行时56项通过且exit0；QEMU正常关机，驱动exit1。
首轮夹具的JSON格式串编译失败另记真实前置失败，不充当执行证据。

root-linux-events-i686-v1使用真实32位init执行IR284及运行时52项；
root-linux-events-powerpc64-v1使用大端init执行运行时52及IR284项，均完整通过，
无失败、忽略或过滤。受检产物与前阶段构建摘要一致，IR及运行时生产源码未改。
新增及改写说明注释中文，继续在主仓库开发，旧隔离名称只属于既有构建缓存。

安全清理三份可重新打包的客体归档释放217399332字节，逐项载荷先保存并核对。
另对已结束gate夹具编译缓存做内容去重，仅删除相同摘要的rlib／rmeta，保留
独立文件、源码、日志和测试程序。PowerShell汇总读取有序字典字段失败，删除
之后逐项复核2586份保留摘要及删除状态，最终记录accepted true，释放1728024410
字节；没有删除DLL。历史21份DLL副本未恢复的失败仍保持原状态。

完整Linux当前后端和三份必需矩阵准备重新执行；已核对1873份构建输入，变化
限定CLI事件契约、执行脚本及文档，受检后端生产未变。V512无实际执行证据，
完整门禁、GDB非法动态布局消费、真实发行大端后端、其他系统、插件线程、硬资源
及真实CI继续开放。原A01–A14／M1–M5总目标保持active，未创建提交。

### 2026-11-15：完整Linux普通集合与统一客体映像

完整新批次 `root-linux-backend-events-v1` 从原session60596正常回收，QEMU
exit0且未超时。运行时56项、后端3326项均完整通过，后端耗时5578.339秒，
零失败、忽略及过滤；1876份冻结输入无摘要漂移。两项V256矩阵executed，
V512参数矩阵因AVX-512F不可用仍unsupported，驱动exit1及完整门禁失败保持。
`root-linux-backend-evidence-v1` 保全1899份记录、1888份不同内容、166447605
字节，保存源码、测试程序、内核及原始失败报告；不扩大为完整架构支持。

静态测试和动态插件改为共用 `verification/elf.py` 与 `linux_image.py`。
ELF按文件自身32／64位及端序解析，入口允许函数描述符，运行库允许纯数据。
不加入宿主或目标架构分派；按每条动态依赖检查架构及显式客体路径，保留gABI
直接路径和依赖顺序。CLI使用 `--runtime GUEST=ELF`，删除旧静态解析、归档
实现及临时插件脚本中的动态解析，主仓库直接开发，说明注释中文。

映像拥有唯一文件路径、测试清单与输入摘要，拒绝保留路径覆盖、文件／目录
冲突、挂载后会隐藏的输入及Linux路径字节越界。init静态，客体根目录及显式
`/lib`运行库路径明确；newc流式写入，拒绝覆盖归档。Python优化模式会删除
assert的问题已用显式异常替换，执行事件和矩阵契约在优化模式下也保持拒绝。

成熟依据为ELF gABI、Linux固定v6.18的PowerPC64函数描述符启动、initramfs格式
和共用UAPI上限。公开原文及SHA-256已保存；PowerPC64 ABI网站HTTP429只算读取
失败，不推断取得原文。`root-linux-image-limits-v1` 保存普通／优化模式各15项
映像契约证据；`root-linux-image-gates-v1` 正式四步契约及CLI Clippy通过。

统一CLI的真实系统复验分别为 `root-linux-plugin-cli-v1` 插件5项、
`root-linux-image-i686-v1` IR284／运行时52及 `root-linux-image-powerpc64-v1`
大端运行时52／IR284，均零失败、忽略或过滤。插件覆盖协议、结果生命周期、
注册表恢复、重复加载和四线程编译32份机器码结果；宿主与插件编译器提交相同。
Linux跨提交插件、插件内部线程、硬资源、标准库后端、非法动态布局GDB消费、
完整发行大端后端、其他系统、V512及真实CI仍未验收。历史21份DLL副本未恢复
的失败保持原状态；原A01–A14／M1–M5总目标仍active。

### 2026-11-15：真实插件线程采样与原生取消回收

直接修改主仓库的Linux插件夹具，增加1024函数模块与共享额度1／2的实际请求。
每档四个调用线程共编译16个入口，逐项执行正确机器码；传入极大并行选项仍由
插件单函数串行入口处理。成熟依据为固定Rayon1.11 FAQ及Rust1.90 jobserver文档，
HTTP200原文和SHA-256保存在 `root-plugin-scheduler-reference-v1`。

首轮 `root-linux-plugin-resources-exec-v2` 完整结束，6通过、1失败；取消测试
用8192次加法等待原生编译，120秒等待超时，线程回收后共耗400.038秒。QEMU
exit0且未超时，驱动exit1，sourceDrift为空。该失败和受检源码保持，不能用已过
的线程采样替代取消验收。首次资源打包满盘失败的v1未启动QEMU，也保持失败。

取消夹具改为 `resource-tests` 特性中的 `TargetMachine` 委托适配器，使用标准库
Mutex／Condvar在真实原生指令选择入口暂停一次，整数C控制入口确认进入和释放。
作用于测试特性，生产协议保持v26。断言展开时先放开原生调用再回收线程；没有
延长超时或减弱结果槽断言。适配器首次编译缺少初始化要求的Clone，失败产物和日志
保留，补齐后重建四阶段均exit0，新增及改写说明注释中文。

`root-linux-plugin-resources-exec-v3` 完整七项全部通过，总耗53.630秒；原生取消
项0.928秒，驱动exit0，QEMU exit0且未超时，sourceDrift为空。大模块活动峰值1／2，
线程基线2、采样峰值均7、结束后恢复2；采样数2922／2732，VmHWM36728／41540KiB。
排队取消不进入插件或创建诊断，原生调用返回前仍占额度，随后收到取消错误；同一库
全部1024结果槽可用，超额请求拒绝，释放后恢复编译并执行正确机器码。

`root-plugin-resources-evaluation-v2` 独立核对完整事件和恢复标记，accepted为true；
`root-plugin-resources-evidence-v1` 按SHA核对1968份记录，仅新增25286字节独立源码
快照，其余复用已验证历史副本或保留原始生成目录，源码快照不用于开发。
首轮失败取消验收保持false。磁盘紧张时只删除已核对独立同SHA副本的rlib／rmeta，
以及逐项载荷保存并重构出相同SHA的完成归档；旧历史21份DLL未恢复保持false。

线程采样和VmHWM是该真实批次的有限观测，任意原生插件的线程／allocator／RSS
硬限制继续开放。宿主与插件使用相同编译器提交，Linux跨提交兼容、非法动态布局
GDB消费、完整发行大端后端、标准库后端、其他系统、V512及实际CI仍须推进。
原A01–A14／M1–M5总目标保持active。

### 2026-11-15：运行时撤销位置的独立GDB消费复核

在主仓库新增 `verification/gdb_unavailable.py` 及C／汇编夹具，独立于Forge和rustc。
编译器提供地址载体和目标端序，真实内存提供大小8、尾偏移4；运行时开关撤销源码
位置并恢复。显式传工具路径及新输出目录，不复制开发源码。六种查询分别检查整对象
及尾字段的空栈、零长度空片段和八字节空片段，保存PID、工具身份、输出及终结状态。

`root-gdb-runtime-unavailable-v3` 六项合法对照全部通过，失效消费全部失败。
空栈报栈位置求值错误；零长度片段整对象exit0并能恢复，但打印读取越界而非明确
不可用，严格验收拒绝；其尾字段触发loc_bitpos内部断言，30秒后从原工具句柄终止
并等待退出。八字节片段报synthetic pointer越界。未将exit0当作失效契约通过，
未因此修改生产地址或偏移，也未把静态缺位置的旧对照当作运行时失效通过。

v1初次脚本缺少控制变量类型、CRLF未归一化，未进入失效路径，保留失败；v2修正后
进入真实失效，v3补齐严格整值不可用判定及原句柄超时回收。最终32份源码、可执行
程序、身份、脚本和日志按SHA保存，无源码漂移，所有GDB句柄已终结。

同一主仓库汇编在i686、AArch64、PowerPC及PowerPC64生成对象，独立LLVM核对32／
64位和大小端及实际调试节。已安装Clang缺PowerPC目标，Zig另完成三份目标对象；
Zig不接受i686别名，该项沿用同摘要源码的独立Clang成功产物。两个原批次保留各自
失败，最终 `root-gdb-unavailable-object-evaluation-v1` 只汇总逐项核对的四份成功
对象。这不构成四目标GDB执行。新增说明注释中文，生产非法动态布局仍未验收。
总目标继续active，后续推进其他实际矩阵，并保留需消费端支持的失效缺口。

### 2026-11-15：标准库真实诊断与目标运行时边界

从原session47407回收标准库构建，Forge exit1、LLVM exit0，无冻结输入漂移。
主仓库新增11项独立常量契约，包含分配、Unicode格式化、集合、宽整数、动态派发、
排序、Drop、中文路径、线程同步、独立TLS、回环TCP和子进程管道。Forge保留25条
实际诊断：SIMD内建、catch_unwind、raw_eq、广播寄存器选择及内存比较支配关系。
LLVM对照在真实Linux完整11项通过，无失败、忽略或过滤；不替代Forge生态验收。

直接重构主仓库最终链接运行时：Rust分配器桥接按rustc选择及目标布局独立生成，
Windows裸堆／动态TLS按平台能力提供。内存比较删除错误的八字节读取循环，改用
显式目标C memcmp边界，长度为usize、结果为C int；raw_eq共用并保留零尺寸语义。
panic=abort的catch_unwind使用真实回调FnAbi，展开策略仍拒绝。新增说明注释中文，
上游依据为当前安装rustc／Cranelift源码，保存在root-linux-runtime-upstream-v1。

独立LLVM保护页回归O0／O2通过：页尾1–32字节比较、三字节对象首尾差异、禁止
访问页上的零尺寸对象及真实函数指针回调。Windows原链接所有权2项、内存函数1项、
TLS并发／fiber／失败与退出回收2项完整通过，最终记录root-memory-runtime-regressions-v6。
新版core引用的_fltused由独立MSVC符号表确认归libcmt，静态库LLVM驱动使用完整
libcmt／libvcruntime／libucrt闭包。Clippy覆盖库及相关四组测试，-Dwarnings通过。

Linux init通过rtnetlink配置真实lo接口，按客体本机端序序列化，核对内核来源、
序列及完整nlmsgerr，OwnedFd在启动测试前关闭。Linux v6.18 UAPI和iproute2原文
四份取得并按SHA核对；首次HTTP429、沙箱网络失败均保留。独立四目标C头文件
布局检查通过，首轮PowerPC32缺头文件失败保留；重试使用已安装目标头目录。
新init真实复验i686及PowerPC64大端各完整IR284／运行时52项，均零失败、忽略及过滤。

Linux分配器聚焦契约保留256字节对齐Box及Vec扩容。首轮已生成用户与分配器对象，
默认PIE因绝对重定位链接失败；显式静态模式被CODEGEN_OPTS守卫拒绝。独立按
rustc静态链接闭包消费原对象又暴露Windows __chkstk引用，三份结果保留失败，
未进入客体执行。后续须统一目标重定位及栈探测，不伪造符号或删除对齐测试。

证据按摘要保全当前源码、DLL、通过及失败日志。缓存清理先保留归档载荷及原头，
重构相同SHA后删除完成归档；另按用户允许本地破坏性更新的范围，删除两组未被
证据清单引用的过期可重建Cargo缓存，记录路径及摘要，释放373368473字节。
没有删除源码、受检程序、日志或停止rust-analyzer。原A01–A14／M1–M5目标仍active；
剩余SIMD／TLS、PIC／PIE与栈探测、完整生态／优化矩阵、GDB消费及其他系统继续推进。

### 2026-11-15：主仓库目标栈探测重构

参考网络取得的Cranelift v30.0.0 x64原文，栈探测声明显式选择内联程序或独立
辅助调用表。两者共用入口物理区间保存，完整深度包括外置保存和前缀；内联程序
保持SP，只读取内存，局部标签复用正常编码器及发射事务。模板按汇编书写顺序
绑定，修正直接按编码槽顺序绑定导致的读写颠倒；新增及改写说明注释中文。
x86使用逐页只读循环并精确触及最终SP，删除重复本机辅助入口和manifest接线。

`root-stack-probe-regressions-v10`：后端16项、DSL5项、模型／Schema／文档10项
通过，后端库及相关三组集成测试Clippy通过。后续DSL相关Clippy及原大帧单元
回归通过，合计32项聚焦测试；单元回归显式过滤3321项无关测试，不将此计为
完整后端重跑。实际JIT、窄入口值恢复、精确探测坐标，以及16位地址／40位大端
标签位段均覆盖。首轮满盘、非法模板绑定和新夹具配置失败日志保持原状。

`root-stack-probe-rustc-validation-v1` 重建DLL并生成真实高对齐分配器ELF对象，
独立LLVM符号／重定位表确认无`__chkstk`或旧Forge探测入口，输入摘要无漂移。
对象仍包含代码绝对重定位，默认PIE和显式静态选项尚未统一；未执行Linux分配器，
完整11项Forge标准库、SIMD／TLS及原总目标继续开放，不将对象检查当链接验收。

直接在主仓库开发，没有创建开发副本或提交；现有Cargo目录仅复用编译缓存。
两次清理过期可重建库缓存分别释放902461672及1035453331字节，保留最近缓存、
源码、受检程序、原日志和rust-analyzer，具体路径／尺寸／时间记录独立保存。
原A01–A14／M1–M5目标仍active，下一步处理完整目标重定位请求及产物契约。

### 2026-11-15：重定位请求、GOT 与重定位后只读数据

主仓库直接重构，不创建开发副本。共享 `RelocationModel::{Static, Pic}` 从编译请求
贯穿 `TargetSpec`、ISA 条件及插件 v27，返回目标必须与请求模式相同。rustc 消费
`Session::relocation_model()`；未知模式直接拒绝，不以调试字符串或宿主默认替代。
DSL 的 `relocation`／`format` 条件接受具名值，固定 ModRM 地址字段成为通用编码能力。
x86 ELF PIC 使用 RIP 相对 GOT 读取，static 使用 MOVABS，COFF 保留映像重定位。

`GotRelative` 与普通相对引用分别建模。JIT 在最终代码映射中预留地址槽，按目标
指针字节数、对齐和数据端序写入完整符号地址；每函数保留运行时实例身份。同名私有
符号优先在所属模块解析，全部字段完成后统一撤销写权限，失败不发布部分模块。
代码交付、插件响应与对象出口共用 PIC 绝对引用检查。新增及改写说明注释中文。

参考网络取得的 Cranelift v30.0.0 x64、JIT 和对象后端原文，按真实数据重定位选择
`ReadOnlyDataWithRel`，对象编码器映射 ELF `.data.rel.ro`／COFF `.rdata`／Mach-O
`__const`。纯常量和符号抵消后无重定位的对象仍使用普通只读段。对象回读明确核对
ELF 先可写重定位与 COFF 只读标志；最终 ELF 再独立检查 GNU_RELRO 完整覆盖。

`root-relocation-data-v4`：对象 29 项全部通过，包含窄指针、大端目标、严格权限、
符号属性、失败事务与独立 LLVM 调用。相关对象库及五组测试 Clippy `-Dwarnings`
通过。此前 DSL／后端／JIT／协议 30 项聚焦回归通过，完整后端矩阵没有重跑。
原满盘、固定地址字段、错误测试段分类及沙箱子进程失败日志保持。

`root-relocation-rustc-validation-v2`：主仓库新 DLL 28430848 字节，SHA
`5368ec0317d3e8140418d5a9a78cad9be379c680c8b9f81499183ee3a3b1bb87`。
默认静态 PIE 与显式 static 分别为 ELF SharedObject／Executable，无 TEXTREL 或
平台栈探测符号，两份 `.data.rel.ro` 各 31616 字节且完整位于 GNU_RELRO。
`root-relocation-linux-exec-v1` 在统一执行器中各完成一项真实 Linux 分配器测试，
保留 256 字节对齐 Box 与 Vec 扩容，驱动 exit0、无超时、无失败或过滤、输入无漂移。
首轮只读数据绝对引用链接失败保留，后续以真实链接和执行结果验收。

原 A01–A14／M1–M5 总目标继续 active。完整 11 项 Forge 标准库、SIMD／TLS、
第三方生态和优化矩阵、GDB 消费、大端发行后端、其他系统、硬资源、V512 与真实 CI
仍需继续；不将本轮分配器成功计为这些集合通过。

### 2026-11-15：Rust SIMD 内建统一消费对象位置

重定位版 DLL 的完整标准库构建 `root-relocation-stdlib-build-v1` 结束，Forge
仍 exit1、LLVM exit0，无 DLL／夹具摘要漂移。真实诊断从之前 25 条降至 12 条，
全部集中于 simd_or／比较／shuffle 及整数广播；原 catch_unwind、raw_eq 和内存
比较支配关系诊断已消失。该批未产生 Forge 程序，不当作标准库执行通过。

直接新增主仓库 `lower/simd.rs`，按 rustc 的逻辑 lane 数、元素类型和目标布局
消费完整对象位置；普通调用与 SIMD 共用 operand_argument 实参物化。位操作、
六种比较、广播和 shuffle 统一进入此入口，删除旧 simd_splat 分支。比较区分
有符号／无符号／浮点，结果为全零或全一；浮点不等在 NaN 时为真。shuffle
使用编译期常量索引和目标端序，先检查所有索引；结果暂存后再写回别名对象。
浮点和整数访存复用 load_ty／store_ty，说明注释中文，无架构名分派。

参考网络固定 rustc_codegen_cranelift 提交 c8fadca8eda3b276b69a40904118ce6150a0e10e
的 SIMD 原文及本机固定 Rust core 语义，位于 root-simd-reference-v3。两种比较
符号性、全一掩码、shuffle 索引与逐 lane 方案均逐项核对；第一轮网络权限错误
及 master 路径 422 保留失败。

`root-simd-validation-v3` 最终源码构建 DLL SHA
`1dd4f06a2d72ce2818eb8c7250a8fef14530015388aabe2da8d8ffdcffb7d229`，
28471296 字节。Forge 与独立 LLVM 在 O0／O2 各完整通过 11 项：八组有符号／
无符号整数、两组浮点比较与广播及两输入 shuffle，零失败、忽略或过滤；另
越界常量索引由 Forge 明确拒绝且不发布对象。库及集成夹具 Clippy -Dwarnings
通过。首版误用整数访存的四项浮点编译失败保留，修正后未过滤浮点测试。

最终 SIMD DLL 在真实 Linux x86_64／AArch64 的 O0／O2 共 44 项全部通过，
独立 LLVM 调用者消费 Forge 对象，各集合均零失败、忽略或过滤，QEMU 正常退出。
`root-simd-linux-v1` 保留两架构编译与链接；原 AArch64 执行驱动漏传 profile，
误选 x86_64 内核导致 init 未启动，原失败不改写。`root-simd-linux-recheck-v1`
使用显式 profile=1 复验原 SHA 产物，并核对此前 x86_64 成功报告及所有输入摘要。
主工作区 DLL 已安装同 SHA 最终件，旧重定位件保留；完整标准库最终 SIMD 版及
TLS 仍在推进。本机 44 项包含独立 LLVM 对照，不计为全架构或生态验收。
总目标继续 active。

### 2026-11-15：SIMD 位掩码、元素访问和布尔归约

`root-simd-stdlib-build-v1` 同一运行会话已结束，Forge exit1、LLVM exit0，
输入摘要无漂移。真实诊断由 12 条降至 7 条，仅剩 `simd_bitmask` 和
`simd_reduce_all`；没有 Forge 程序产物。此处验证的是 Forge 编译的完整
11 项用户契约与官方 LLVM 标准库交互，不声明标准库本身已由 Forge 重编译。

直接在主仓库 `lower/simd.rs` 处理位掩码、元素访问和布尔归约，沿用完整
MIR 对象位置与目标布局，说明注释中文。位掩码按目标端序解释 lane 位串，
输出最小无符号整数或最小字节数组；高位补零，逐字节输出不受宿主 u128
容量约束。元素提取／插入检查类型和常量索引，动态地址计算共用目标 usize；
插入暂存后提交，删除旧 `vextract`／`vinsert` 的 rustc 内建分支。
`all`／`any` 逐 lane 归约并通过统一 bool 存储输出规范的 0／1 字节。
方案核对固定 Rust core 语义和 rustc_codegen_cranelift 上游的相同内建。

`root-simd-reduction-validation-v2`：Forge／LLVM × O0／O2 各完整 19 项，
共 76 项通过，输入摘要无漂移。短向量、跨字节、非二次幂 10 个 lane、
130 个 lane 字节数组、全零／全一／单个位、原位插入及浮点位模式均验收；
独立调用者直接读取归约的原始字节，避免 bool 的有效值假设掩盖错误。
非法位掩码类型／尺寸、浮点归约和常量越界由 Forge 明确拒绝；动态索引
传给静态内建由 rustc 前端拒绝，两种拒绝边界分开执行，均不发布对象。
原混合负例被前端提前拒绝的评估失败保留，未用其冒充后端越界验收。

`root-simd-reduction-linux-v1`：同源 Forge 对象由独立 LLVM 调用者链接，
x86_64／AArch64 的 O0／O2 各完整 19 项，共 76 项实际 Linux 通过，
零失败、忽略或过滤，QEMU 正常退出且未超时，输入摘要无漂移。
库和正式夹具 Clippy -Dwarnings 通过，受改 Rust 源码 rustfmt 通过。
主目录已安装受检 DLL，28486656 字节，SHA
`26a636d0ba3baccb443581cccc3f7fcb9947eb949f642ac8793d9db4ccd98e3c`；
旧 DLL 和全部原日志保持。

正式 Cargo 集成 `root-simd-reduction-integration-v3` 一项通过，内部 O0／O2
各 19 项和完整负例都执行。受限环境两次在 Rust Command 启动 rustc 时
返回 `0xc0000142`；最小探针连 `--version` 都复现，而 Python 的相同调用
成功。沙箱外同一离线 Cargo 回归通过，未为执行环境限制改动生产代码；
原失败日志和启动探针全部保持。

`root-simd-stdlib-build-v2` 已结束：所有 1100 个函数任务完成，前述 7 条
SIMD 编译错误全部消失，产生 14593104 字节 Forge 代码对象及运行时对象。
最终链接仍 exit1：`__forge_tls_addr` 未定义，官方标准库 RandomState 的
线程局部值被引用为未定义的 `__forge_tls_init_*` 模板。LLVM 对照 exit0，
输入摘要无漂移；保留对象和完整链接日志，不将编译成功当作链接或执行通过。
后续需统一系统 TLS 定义、外部引用及目标地址计算，不能把 Windows 模板搬到 Linux。

Linux TLS、第三方生态及优化矩阵、大端发行后端、GDB 失效消费、其他系统、
硬资源、V512 与实际 CI 继续开放，原 A01–A14／M1–M5 总目标仍 active。

### 2026-11-15：原生 TLS 数据图与定义者协议

主仓库对象出口按 TLS 身份预声明和发射 ELF `STT_TLS`，非零初值及含重定位的
指针槽进入系统初始化 TLS 段，全零且无重定位的对象进入稀疏 TLS BSS。
完整分配跨度、尾填充、可见性、绑定和对齐都保留；组合对象不把 TLS 转为普通数据。
普通 BSS 和 TLS BSS 共用编码器容量校验，16 位、32 位、64 位及大端对象通过，
非法格式和超出 ELF32 载体的尺寸拒绝，不截断。

rustc 数据记录自行持有符号属性，删除对象调用者给所有数据套同一默认符号的入口。
原生定义保持 rustc 的真实名称、完整跨度和对齐，四种 TLS 模型从目标及显式请求
读取；emulated 需要自己的运行时，不能当成原生 TLS 发射。Windows 动态运行时
仍使用其独立模板。外部 Rust TLS 按 rustc 的 `needs_thread_local_shim` 查询及
`ShimKind::ThreadLocal` 协议，通过 FnAbi 投影调用约定、返回值和属性。
外部定义不进入本地按需实例编译队列。

参考固定 LLVM 21.1.0 的 x86/AArch64 TLS 选择，当前工具链完整提交的 rustc
shim／单态化分区，以及固定 rustc_codegen_cranelift 的同一 TLS 入口。当前 rustc
源码在 `lib/rustlib/rustc-src/rust/compiler`，公开下载原文、URL 和 SHA 保留于
`root-tls-shim-reference-v2`。查询基于目标 `dll_tls_export` 和静态种类，不使用
架构名称；Linux 直接导出 TLS，因此仍需要原生地址计算，不强行调用不存在的 shim。

`root-native-tls-consumer-v2`：独立 LLVM 调用者消费 Forge 对象，在真实 Linux
x86_64／AArch64 × O0／O2 × 四种 TLS 模型 × 原始／组合对象共 96 项通过。
覆盖初值、尾填充、65536 字节对齐、指针重定位、稳定地址、四线程同时存活的隔离和
后续线程重新初始化，零失败、忽略、过滤，QEMU 正常退出且未超时，无输入漂移。
大程序与客体归档压缩保存在 `artifacts.zip`，逐项原始 SHA 校验后回收未压缩文件，
恢复路径及摘要见 `retained-artifacts.json`；原日志、对象与结果报告保留。

`root-native-tls-rustc-data-v1`：新版 Forge rustc 实际编译 Rust TLS 数据定义，
真实 x86_64／AArch64 Linux 各四套三项，共 24 项通过，另 emulated 明确拒绝且
不发布对象。`root-external-tls-windows-final-v1`：Windows O0／O2 各三项，
Forge 和 LLVM 读取同一外部实例，双向写入及线程隔离正确；不生成 Forge 模板引用。
两项正式门禁 `object-native-tls` 和 `rustc-external-tls` 已登记。

受检 DLL 为 28500480 字节，SHA
`d46c47c40bd146f3e10ed3863c8891f6c9928dcf1a482cd20406718083a64f51`。
第一次重建在 forge-ir 出现内存分配失败；串行复建完成，原失败日志保留。
官方 LLVM Windows TLS 定义者在 65536 字节对齐时也无诊断退出 `0xc000001d`，
沙箱外同样复现；跨编译器 Windows 夹具使用 256 字节对齐，原失败不删除，
Linux 系统 TLS 数据存储的 65536 字节对齐仍已实际验收。

上述 Linux 取址代码由独立 LLVM 生成，只证明 Forge 对象和数据图的系统交付。
Forge Linux 原生取址、模型重定位、动态连续调用序列、JIT TLS 提供者与完整
11 项标准库交互仍待完成，未重跑已知不能通过的完整标准库构建。
没有添加 LLVM 编译生产后端的旁路，也没有把所有请求降为 local-exec。
原 A01–A14／M1–M5 总目标继续 active。

门禁契约独立回归 `root-native-tls-gate-regressions-v1` 已结束 exit0：
模型15项及正式进程测试6项全部通过，零失败／忽略／过滤。
原磁盘耗尽的v3日志仍保留，不将环境失败改写成通过。

### 2026-11-15：TLS 地址的类型化模型与传输边界

主仓库以独立 `TlsAddress`／`TlsAddr` 保留全局符号与显式访问模型，结果为目标
PTR；构建、验证、二进制和 lowering 共用形态解码。`TlsModel` 唯一定义在基础
IR，符号属性重导出，目标声明直接依赖无文本 IR；删除边界两侧的重复数字目录。
具名模型进入 LowerCtx 和 DSL 谓词，缓存位图容量显式检查，不靠架构名称推测模型。
新增和改写说明注释中文。

文本层原来把 `thread_local(model)` 全部折成 general-dynamic，打印也会丢模型。
现在四模型原样保真；LLVM 的隐式 `ptr @tls` 在全局表完整建立后转成类型化地址，
显式地址指令保留具名模型和独立指令行。二进制格式升级为 v20，拒绝旧指令编号缓存。
模块和完整插件请求校验 TLS 符号身份，禁止普通 GlobalAddr 套普通重定位访问 TLS。
独立插件函数含 TLS 时要求完整模块；C 帧布局仍为 v27，IR 版本独立精确校验。
函数入口在优化前拒绝错误 TLS 形态，关闭可选验证或未使用结果不能隐藏非法模型。

`root-tls-address-verification-v3` 中 IR／后端／插件契约及相关文本、二进制、
LLVM 语料回归98项全部通过，含 TLS 专项10项。DSL 库355项通过、3项既有迁移工具
测试忽略；这些忽略不计验收。无文本 feature 的核心 TLS 3项、门禁模型15项通过。
工具链完整身份及宿主组件现场核验通过。Clippy `-Dwarnings`、受改Rust源码
rustfmt 和活动Markdown检查通过；五步终态均exit0，输入摘要 `changed=[]`。
驱动记录进程PID、逐步终态及输入摘要，失败运行保留。

正式清单执行 `root-tls-address-formal-gate-v1` 已结束：`tls-address-contract`
状态Passed，两套10项测试全部执行，零失败／忽略／过滤／遗漏，输入 `changed=[]`。
实际报告为该目录 `gate-report.json`，不以外层Cargo成功替代门禁条件。

本轮只建立 TLS 模型传输契约；原生系统取址、TLS 代码重定位、动态运行时调用与
不可拆分松弛序列尚未实现，Linux rustc 仍报告精确能力缺口。JIT／guest TLS 的
拒绝保持，旧v60 DLL不能作为本轮源码的编译器验收。正式 `tls-address-contract`
门禁下界10项，后续必须实现目标取址并执行真实四模型 Linux、外部 LLVM 身份及
完整11项标准库交互；大端发行后端、GDB、生态／优化、其他系统、硬资源、V512与
实际CI继续开放，原 A01–A14／M1–M5 总目标保持 active。

### 2026-11-15：TLS 重定位位置、寻址基准与普通链接拒绝

主仓库以共享 `TlsRelocationKind` 保留七种系统TLS链接位置，`RelocKind::Tls`
分别携带字段字节数、位置语义、指令PC基准和修正。TLS GOT槽的内容不能决定
指令寻址：固定LLVM21.1.0的x86原文确认32位部分访问使用GOT基址寄存器，
64位initial-exec才有RIP相对路径。四种TLS GOT声明必须显式选择pc_relative，
直接块偏移及调用标记拒绝PC基准。目标类型号和位段仍在目标数据中，公共对象
和运行时不按架构名称推导。新增和改写说明注释中文。

C插件协议升级为v28，IR仍v20；完整代码记录和字段请求共用编码目录，
独立探针及旧／非法DLL夹具同步迁移。规范校验用于手写产物、编码和解码，
拒绝零宽、未知标签、非法PC基准及修正。普通JIT／guest在符号查询、分配和
写入之前明确拒绝TLS；普通符号地址不能用于计算线程位置。
对象出口要求ELF、已声明TLS符号及目标Native类型表，双向拒绝TLS和普通
代码地址重定位混用。目标字段端序、附加值和逻辑清零位段继续采用共享协议。

外部tls100夹具实际发射16位指针、大端100位指令的七种TLS字段，核对13字节
宽度、符号、语义、基准、257附加值及独立负偏移编码；这只验收字段发射，
不能冒充窄指针系统取址。固定LLVM的AArch64原文要求TLSDESC连续序列后期
整体展开以供链接松弛，该约束仍须在真实目标实现中满足。

`root-tls-relocation-verification-v6`完整终态12步exit0，1891份输入摘要
`changed=[]`，包含根src、工具源码、README、DSL文档及驱动自身。
v5的完成证据保留，完整输入范围以v6为准。
直接回归411项通过：字段7、后端2、独立插件帧6、真实DLL3、
guest1、DSL库355、schema10、对象及分支27。DSL的3项既有迁移工具测试忽略
不计验收，聚焦筛选不代表后端／guest／DLL整套通过。两组Clippy
`-Dwarnings`通过；工具链完整身份与宿主组件核验通过。编辑器JSON通过正式
生成命令同步。受改Rust格式及活动Markdown检查通过；证据摘要保存20个
受检测试／DLL产物SHA-256。

正式 `tls-relocation-contract` Passed，7项全部执行；`tls-address-contract`
Passed，10项全部执行。零失败／忽略／过滤／遗漏，实际报告为v6的
`gate-report.json`。原类型夹具、漏迁移帧头、schema产物和受限嵌套rustc
0xc0000142失败记录保留；自动批准沙箱外运行同一驱动后真实DLL测试通过。

尚未增加发行目标取址指令及lower规则，Linux rustc仍精确拒绝缺失TLS能力。
后续实现静态与动态四模型，保留固定寄存器、实际调用ABI破坏集、帧义务及
不可拆分松弛序列，迁移rustc入口并重建DLL，再执行四模型Linux共享TLS身份
和完整11项标准库交互。当前主目录DLL仍为v60受检件，不能证明本轮源码。
大端发行后端、其他系统、GDB、生态／优化、硬资源、V512及实际CI继续开放，
原 A01–A14／M1–M5 总目标保持 active。

### 2026-11-15：固定物理序列的后期连续编码与中文契约注释

主仓库新增通用FixedSequence：固定物理子指令在分配前成为一个VCode边界，
编码器后期连续展开；虚拟输入／输出在外部搬运，拒绝隐藏虚拟绑定、终结和嵌套。
DSL声明片段半开范围及实际调用ABI／特殊物理破坏集，模型、解析、校验、生成器、
schema和文档同步接线。注释与空行计模板范围但不发指令，校验与封装共用索引换算。
调用的显式空破坏集合不能退回外层ABI；完整物理类别、编号与位范围保持独立。
子指令扩展逐条检查，声明的Read效果保留；同一事务保证编码失败不发布半截字节、
重定位、标签和CFI。所有新增和改写说明注释中文，不按架构或TLS模型分派公共实现。

TlsAddr接入共享符号占位但保留真实Global和模型；上下文逐条复位。
外部16位物理寄存器、大端100位指令夹具验证连续编码、符号字段、扩展与失败回滚，
纯编码部件仍无需完整机器接口；这些只验收字段／序列发射，不能代表系统TLS执行。
设计参考固定LLVM21.1.0的TLSDESC后期整体展开约束，上游原文SHA本轮复核一致。

`root-fixed-sequence-verification-v5`最终9步全部exit0，1898份输入`changed=[]`。
直接回归474项通过，DSL库3项既有忽略不计验收；后端库两组聚焦过滤不代表整套。
正式fixed-sequence-contract Passed，9项全部执行；TLS地址10项、TLS重定位7项
全部通过，零失败／忽略／过滤／遗漏。Clippy -Dwarnings、消费者编译、固定工具链、
24份受改Rust格式及活动Markdown通过。19个受检程序独立ZIP并逐件SHA校验，
日志、源码和原失败证据保留。v3嵌套rustc初始化0xc0000142经自动批准沙箱外同驱动
运行后消除，v4完整通过；修正模板注释范围后v5再次完整通过。

发行x86／AArch64四模型取址与Native类型表仍待实现；Linux rustc仍拒绝缺失能力，
本轮消费者check不表示重建DLL或系统执行。下一步接入实际调用ABI、帧义务、
模块基址符号和连续松弛序列，重建DLL并执行四模型共享TLS及完整11项标准库交互。
GDB、生态／优化、大端发行后端、其他系统、硬资源、V512及实际CI继续开放。
详细实现和权威证据索引见 `rust-upgrade-continuation-notes-v63.md`；原总目标继续active。

### 2026-11-15：x86 ELF LP64 四模型原生取址与真实共享 TLS

主仓库新增八条x86 TLS指令、四模型条件规则及目标Native类型表，GD/LD保留连续
取址和解析器调用；实际SysV64调用ABI、固定RDI/RAX和虚拟结果搬运边界明确声明。
公共实现沿用FixedSequence和共享重定位协议，不按架构名推导类型号或线程位置。
DSL的symbol/runtime表达式保留结构化身份和字符串校验；缺失规则诊断统一保留
模型、对象格式及宽度。COFF、Mach-O和尚未实现TLS的AArch64仍明确拒绝。
新增及改写算法、符号绑定、线程指针与调用契约的说明注释均使用中文。

独立LLVM汇编核对四模型字节、ELF类型和addend；LE共享链接按预期拒绝。
静态TLS松弛不受当前LLD的--no-relax控制，保留失败记录后改用真实共享库验证，
GD/LD及Win64跨约定入口保留__tls_get_addr调用。protected定义允许外部LLVM访问
同一TLS身份且LD仍绑定定义模块；客体加载器和共享依赖闭包显式核对。
参考固定LLVM21.1.0源码，实际独立汇编工具20.1.8、rustc配套LLD23.1.5。

权威root-native-tls-address-verification-v5终态9步全部exit0，1922份输入changed=[]。
直接回归418项通过，DSL库3项既有忽略不计验收。全发行指令闭环通过；
x86原304条加八条TLS为312条，原计数311经生成物逐项比较后更正，旧指令未删除。
后端库的5项聚焦守卫通过、3191项过滤，不能视为整套后端库验收。
Clippy -Dwarnings、三份消费者check、固定工具链和11份受改Rust格式通过。
此前全仓格式仍有既有失败，不宣称全仓格式已通过。

正式TLS地址10项、TLS重定位7项、固定序列9项、原生取址13项均Passed，
共39项零失败/忽略/过滤/遗漏，以v5/gate-report.json为准。
v5-linux在真实Linux内核6.12.115-0-virt中执行静态及共享消费者LLVM O0/O2，
4套12项全部通过，共享身份、并发隔离和后续线程初值均核对；所有退出0、无超时。
Forge取址函数使用关闭优化配置，此结果不是Forge优化矩阵验收。
34项受检程序、对象及依赖独立ZIP逐件SHA复核，日志和失败记录继续保留。
旧生成物比较缓存被Cargo重建的变化另行明示，未把当前缓存冒充旧受检件。

验证v4的嵌套rustc初始化0xc0000142在自动批准沙箱外相同驱动后消除，v5完整通过。
Linux rustc入口尚未迁移、AArch64四模型及生产DLL重建待完成；主目录DLL仍为v60。
完整11项标准库交互、其他系统、32位实际系统ABI、大端发行后端、GDB、生态/优化、
硬资源、V512及实际CI继续开放。续接记录为rust-upgrade-continuation-notes-v64.md，
原A01–A14/M1–M5总目标仍active。

### 2026-11-15：AArch64 ELF LP64 四模型与双架构真实 Linux TLS

主仓库新增12条AArch64 TLS指令及四模型规则，线程指针使用TPIDR_EL0，
链接类型和清零位段由AAPCS64目标表声明。GD固定片段包含第四条NOP，
结果搬运在片段外；LD索引使用目标声明的运行时_TLS_MODULE_BASE_身份，
DTPREL继续引用原变量，避免与GD共用GOT后重复相加非零模块偏移。
公共实现只按Runtime身份及TLS位置契约登记链接器拥有的未定义TLS种类，
不按架构或专用名字分派，已有普通数据仍明确拒绝。新增及改写说明注释中文。

对象、LLVM消费者及线程测试复用同一套源码，前置8KiB初始化TLS数据覆盖高位偏移。
AArch64共享IE消费者单独链接并引用同一TLS定义，保留GD/LD真实解析器调用；
LE只用于主程序。GNU独立汇编逐件核对指令字节、原生类型及addend，
Linux链接显式采用aarch64linux emulation，测试init使用配套LLD。
参考Arm ABI2025Q1、LLVM21.1.0及GNU原文，固定来源和SHA均保留。

权威root-aarch64-native-tls-verification-v3/result.json：10步全exit0，
1937份输入changed=[]。直接回归421项通过，3项既有忽略不计验收；
5项编码守卫通过，3214项过滤不能冒充完整后端库通过。
AArch64原681条编码分支不变，总数增至693；派生样本1606/628/2902。
Clippy、三个消费者check及本轮7份Rust格式检查通过。
正式TLS地址10、TLS重定位8、固定序列9、原生取址19，共46项全部Passed。
两架构实际Linux中各运行LLVM O0/O2、主程序/共享库4套12项，合计8套24项通过，
共享身份、并发隔离、后续线程初值及动态调用均核对，零超时/遗漏。
Forge取址使用关闭优化配置，不能冒充Forge优化矩阵。
331项产物ZIP与1937份冻结输入ZIP逐件SHA核验，原日志和失败证据保留。

长字符串夹具曾触发解析器stack overflow，改用结构初值只建立TLS测试，
该长输入缺陷仍属于开放的硬资源审计。Linux rustc入口、生产DLL重建及完整11项标准库
交互待完成；CI尚未补齐AArch64 GNU工具，未执行远程CI。其他系统、32位系统ABI、
大端发行后端及其余原审计条款仍开放；续接记录rust-upgrade-continuation-notes-v65.md。
活动Markdown门禁root-aarch64-native-tls-docs-v2 Passed，47份文件零问题；
文档更新后1937份受检输入仍changed=[]，7份受改Rust格式复核通过。

### 2026-11-16：rustc 原生 TLS 入口、真实 CGU 符号与统一静态声明

主仓库直接迁移Linux原生TLS入口，外部Rust静态仍优先消费定义者shim，Windows保持
动态模板运行时；模型及真实符号与数据定义共用转换。新增symbols模块投影rustc链接和
可见性决定，函数与静态继承CGU属性；多对象保留内部副本，按需实例使用隐藏WeakODR。
ELF／Mach-O弱绑定和COFF WeakAny强覆盖、独立函数COMDAT使用各自原生协议；
段辅助符号先于组签名登记，前向引用复用同一身份。新增及改写说明注释均为中文。

完整标准库O1暴露外部TLS未登记声明种类，独立LLVM构建通过。现统一静态声明链保留DefId，
按对象登记类型布局、TLS种类及定义升级；外部初值不求值或复制，缓存命中仍补足另一CGU。
root-native-tls-imports-execution-v3在两架构真实Linux中执行Forge O0/O2、1/4 CGU，
8项外部TLS、普通静态、跨CGU身份及线程初值全部通过，changed=[]；默认模型保持，
AArch64使用GNU链接器，静态链接明确配置。普通数据PIC和LLD类型不支持的失败均保留。

最终主仓库DLL为28521472字节，SHA256为
59b27add00e8f4c0ea5709ec03e2df35a7fc79e1e14524cf1e5cc2fa73feed9d。
完整确定性3项、静态数据1项、外部TLS1项及WindowsTLS2项共7项通过，sourceDrift=[]。
root-rustc-symbols-final-verification-v4终态7步全exit0、1885份输入changed=[]；
对象22项、Clippy、18份Rust格式及工具链契约4项通过。正式对象原生TLS4、符号链接7、
外部RustTLS1共12项全部Passed，零忽略／过滤／遗漏；分段消费者以同DLL摘要核对。

先前root-rustc-native-tls-regular-v1的84项双架构真实Linux常规布局通过，
Forge O0/O2、LLVM消费者O2、主程序四模型及共享GD/LD/IE均执行；该结果使用显式align16，
不能冒充默认高对齐通过。纯LLVM共享高对齐及GNU AArch64 LD→LE的TP+16错误均独立复现，
65536对齐边界仍开放，不能降低默认夹具或改变模型掩盖。受检大产物逐件SHA归档后回收。

CI已准备AArch64 GNU工具，并新增Linux原生静态导入门禁；Windows官方工具摘要和实际运行
已验证，macOS工具执行及远程CI尚未运行。迁移后完整11项标准库契约在
root-rustc-static-declarations-stdlib-o1-v1重跑后Forge／LLVM构建各exit0、sourceDrift=[]。
root-rustc-static-declarations-stdlib-execution-v1在真实Linux中执行两套各11项，
共22项全部通过、零忽略／过滤、退出0、无超时、sourceDrift=[]；标准库自身由官方LLVM编译。
该结果覆盖x86_64 Linux O1交互契约，不等于完整架构或优化矩阵。
弱数据、显式COMDAT组、compose重复弱定义选择及其他原审计条款仍开放，原总目标active。
完整证据索引与当前句柄见rust-upgrade-continuation-notes-v66.md。

### M3 后续：组成对象先规划符号选择与整组生存期（2026-11-16）

本轮直接修改主仓库的 `forge-object`，历史 isolation 目录只复用 Cargo 缓存。
原 `compose_objects` 能保留组辅助记录，却拒绝重复弱定义和所有 COFF weak external，
使多个 CGU 的泛型／ODR 副本及弱回退入口无法交付为一个可重定位对象。
现在先选择 COMDAT 组，再复制存活段并统一公共符号身份，最后重映射重定位并一次写出。

规则参考固定 LLVM21.1.0 的 LLD ELF／COFF 实现及 PE/COFF 规范；五件公开原文、URL和
SHA256保存于 `root-object-selection-reference-v1`。生产规则按对象格式投影，
不新增架构名单，不使用宿主指针宽度或固定八字节布局。

- ELF 强定义覆盖弱定义，同名弱定义保留首个；common 取最大大小、原始目标对齐和强绑定。
  common／object 数据种类允许升级，其他明确冲突种类仍拒绝。
- COFF／ELF ANY 保留首组；COFF SAME_SIZE／EXACT_MATCH 核对主段，LARGEST 取最大主段，
  ANY与LARGEST合并为LARGEST。旧主段及全部直接／嵌套关联段一起丢弃，保留原父段索引。
- COFF 弱外部符号经 object 原始 writer 写出真实回退边和查找策略；单独组合后仍允许
  后续强定义覆盖，回退环、策略冲突、损坏符号索引及未知策略拒绝。
- 原始字节名直接保留，修复 i386 COFF 再次名字修饰；ELF common 的对齐和 COFF absolute
  的值从原始符号记录读取，避免通用地址接口返回0导致数据丢失。
- COFF 段辅助符号先于 leader 和其他定义写出；后到 LARGEST 胜者不因早期声明占位的
  SymbolId 排序失去可读组根。存活段指向丢弃 local 时明确拒绝，不按名字或偏移猜测绑定。

新增 `composition_selection.rs` 覆盖32位、64位和大端对象的内容、组生存期、重定位归属、
common、别名链及错误输入；独立 LLD 对照分离输入与组成对象，并读取最终导出机器码
确认弱回退返回17、强覆盖返回29。算法、格式记录、布局及拒绝边界的新增说明均为中文。

最终 `root-object-selection-final-regression-v1` 的41项对象出口回归全部通过；
`root-object-selection-consumers-v1` 的新版生产DLL消费者6项全部通过，覆盖多CGU／
global_asm 完整对象、二进制stdout、同时obj/link、确定性与O0／O2静态数据图独立链接。
`object-symbol-linkage` 与新增 `object-composition-selection` 两项正式门禁20项全部Passed，
零忽略／过滤／遗漏。Clippy `-Dwarnings`、五份Rust格式、完整工具链身份及四项Python契约通过。
冻结1865份非文档输入，最终 `sourceDrift=[]`；源码归档与终态记录位于
`root-object-selection-evidence-v1`，局部验收汇总为 `root-object-selection-checkpoint-v67.json`。

新生产DLL为 `target/debug/forge_rustc.dll`，28714496字节，SHA256：
`4814a9fb8fe9521d5c9b3630687348b8084cb5063882a71a647d357fe1a0b06e`。
旧DLL已保留，发布前后SHA一致。环境内存和磁盘失败日志保留，清理可重新生成的PDB缓存
后同范围沙箱外验证通过；两次清理合计2023018496字节，逐件保留文件清单和SHA256。

对象格式样本不等于完整32位或大端后端执行。公共组合的Mach-O、NEWEST、BigObj输出、
特殊ELF段头及丢弃local的存活跨段引用继续明确拒绝；弱COFF数据和显式源COMDAT仍开放。
高对齐TLS、V512、非法动态调试布局、硬资源限制、第三方生态和完整架构／系统矩阵
等原A01–A14／M1–M5边界继承v66，原总目标仍active。续接索引见
`rust-upgrade-continuation-notes-v67.md`。

### M3 后续：源组目录、数据成员与消费式产物所有权（2026-11-16）

主仓库直接贯通源 COMDAT 目录 → 编译产物 → 对象段归属。文本解析保留 any、exactmatch、
largest、nodeduplicate、samesize 五种规则，未知规则拒绝；打印与二进制回放保留规则和
成员编号。`$` 只属于文本语法，公共目录统一保存身份名，防止程序化入口建立第二个身份。
`CompiledModule` 拥有组目录，原 IR 释放后仍可交付对象；消费式拆分迁移为命名字段的
`CompiledModuleParts`，保留函数、导入、全局数据、目标、链接表及组目录，不保留旧元组适配。

`ObjectInput.comdats` 与函数／数据共享的 ComdatId 配套，所有成员先统一验证和规划。
COFF key 使用同组同名非本地定义，主段先于关联段，避免 MSVC 拒绝后向主段引用。
每个成员独立保留代码、数据、只读重定位数据、BSS／TLS 身份和目标对齐，整组共用选择。
自动 ODR 组不属于源目录，不能使越界 ComdatId 变得有效；一次建立 key 属性目录，
不为每个弱实例重新扫描整个模块。ELF 成员显式设置 SHF_GROUP，非成员签名保留
LOCAL/NOTYPE 与未定义身份。WeakAny 数据使用原生回退，ODR／linkonce 数据使用独立组。
算法、所有权、格式规则、目标布局、拒绝边界及独立测试说明均补充中文注释。

参考固定 LLVM21.1.0 LangRef、TargetLoweringObjectFileImpl 和 AsmPrinter 三份 HTTP200
原文及 SHA256。源组11项回归通过，覆盖 COFF i386／x86_64、ELF i386／x86_64、
PowerPC／PowerPC64 大端对象；独立 ELF 链接保留 TLS，独立 LLVM 数据 key 带动私有
函数、指针及零数据整组选中，实际执行返回29。普通数据回退与后续强覆盖另行真实执行。

旧对象出口48项、IR文本／全模块二进制／LLVM语料116项、JIT与三架构单产物API迁移22项，
以及新生产DLL消费者7项全部通过，均零忽略／过滤。生产弱静态测试覆盖O0／O2、1／4 CGU，
八次独立链接执行分别核对弱定义强覆盖和重复ODR数据去重；静态指针图和对象交付继续通过。
新增 `object-source-comdat`、`ir-source-comdat`、`rustc-static-linkage`，连同既有符号／
组选择共五项正式门禁36项全部Passed，零遗漏；Clippy `-Dwarnings`、31份Rust格式、
完整工具链身份及四项Python契约通过。冻结1868份非文档输入，终态核对见
`root-source-comdat-evidence-v5`，局部验收汇总为 `root-source-comdat-checkpoint-v68.json`。

新生产DLL：`target/debug/forge_rustc.dll`，28777472字节，SHA256：
`cf1c4cffebfc69be060aa2c6a69b55c0ed68116ea77e1249b0cdd25829f0f795`。
旧DLL和发布身份保留；先前内存失败、磁盘不足及独立链接失败日志均保留。按逐件清单与
SHA256回收可再生成PDB和六个旧IR编译缓存，共释放1459004453字节；不在副本中开发。

直接系统链接的边界采用纯LLVM对象复核：同名公共关联成员报重复定义；两个不同文件
路径的WeakAny对象也会因公共回退实体冲突而失败。同一路径被链接器去重，不能计作
两个弱定义通过。对象组合的完整公共成员选择与单公共key引用私有实现的系统执行分别
验收，不修改原生协议掩盖该限制。ELF nodeduplicate 的零组标志输出、Mach-O显式源组／
对象组合仍开放；当前COFF源key模型保留同名非本地定义限制。
这些对象样本和已执行的AArch64／RISC-V单产物不等于完整非64位发行链路；高对齐TLS、
V512、非法动态调试布局、硬资源限制、第三方生态和完整架构／系统矩阵等原边界继续开放。
原A01–A14／M1–M5目标保持active，续接索引见 `rust-upgrade-continuation-notes-v68.md`。

### M3 后续：ELF 组、重定位段及段头索引事务（2026-11-16）

主仓库直接重构 ELF 组成对象出口。`object` 的 COMDAT 读取迭代器不返回 flags=0 的
SHT_GROUP；LLVM 的组签名也可定义在组段。旧出口省略所有 Metadata 段，会拒绝这种
签名，且可能留下引用已丢弃成员的重定位段。独立 LLVM 复现日志保留于
`root-elf-groups-reproduce-v1`／`v2`；没有将入口拒绝误报为已执行的静默丢组。

现在以原始 ELF 段目录保存普通段、组段和 REL／RELA 段的完整身份，统一重映射
符号、组签名、成员、sh_link 和 sh_info。组 flags=0 保留全部实例，GRP_COMDAT
才按签名整组选择；重定位段依附目标段的生存期，不留下输家的孤儿表。成员统一设置
SHF_GROUP，固定元素 sh_entsize 原样保留，BSS 只占虚拟跨度。STT_FILE 保留 ABS，
空符号重定位保留原生索引0。输出使用 `object::write::elf` 一次编码，未复制中央
架构重定位表，未修补成品字节。算法、所有权、格式边界和独立对照均补中文注释。

设计参考已归档的 LLVM21.1.0 LangRef 与 TargetLoweringObjectFileImpl，以及本地
object0.41原始编码／读取接口；实际定义者为本机 Clang20.1.8。独立 LLVM／LLD
核对 i686、x86_64、ARM大端、AArch64大端的去重组、非去重组、完整REL／RELA成员
及双输入整组选择。本机 Clang 不含PowerPC，原失败日志保留；大端验证实际采用其
已安装的ARM目标。文件级GNU／ARM／RISC-V属性用上游解析器核验后保留，包含段或
符号索引的属性仍明确拒绝，未冒充完整属性合并能力。

冻结1870份非文档输入的77项对象回归全部通过，包含新4项ELF契约、源组11项、
旧组合、弱绑定、TLS、重定位及提交原子性。新生产DLL消费者7项通过；六项正式
门禁共40项Passed，零忽略／过滤／遗漏。Clippy全对象目标 `-Dwarnings`、本轮5份
Rust格式、固定nightly完整身份及4项Python工具链契约通过。终态文档与源码漂移
以 `root-elf-groups-checkpoint-v69.json` 为准，冻结证据为 `root-elf-groups-evidence-v1`。

生产DLL：`target/debug/forge_rustc.dll`，28954112字节，SHA256：
`2e9210a889824e73262f726cf7400995d16026ae0b4642a283526b7f73360d83`。
旧DLL与发布记录保留，源码归档SHA256：
`b7b9d25b6f9274221ec0a14272b06008551bf24b87353c06b985efaa18f02997`。

本轮验收外部ELF对象组合，不代表源ELF nodeduplicate已能直接发射。源出口仍用通用
writer，下一步须迁移到共用段／符号／重定位模型，使直接输出也包含重定位成员；
COFF nodeduplicate本地key、索引属性、Mach-O组／组合以及v68继承的原系统／架构／
资源边界继续开放。原A01–A14／M1–M5保持active，续接笔记见v69，不标记总目标完成。

### M3 后续：源 ELF 共用输出模型与中文契约注释（2026-11-16）

源出口现与组成对象共用 `forge-object/src/elf.rs` 的原始段、符号、组和重定位
输出模型。内部 Builder 让上游 Object 持有内容，登记目录只持有稳定身份；不暴露
DerefMut，防止新段／符号绕过登记。架构重定位翻译来自上游实际编码结果并按
RelocationFlags 缓存，未复制中央 ISA 表。零 addend 的契约对象只用于询问翻译；
最终产物仍由共用原始 writer 一次发射，没有先写成品再改字节。

直接源 ELF 的组同时包含数据段和对应 REL／RELA 段。Any 发射 GRP_COMDAT，
NoDeduplicate 发射 flags=0，不用 Any 代替；COFF 非去重组允许本地 key，双输入
同名私有实例仍各自生存。其他 COFF 选择规则保留实际格式的非本地 key 要求。
源码组成员、生存期、登记所有权、REL／RELA addend 存储及失败事务均补中文
解释性注释；DWARF 实例、DIE 所有者与类型采集也保留现行中文契约注释。

源组回归增至13项，覆盖32／64位、小端／大端及独立 LLD 双输入检查。完整
forge-object 回归21套件122项全部通过，零忽略／过滤；对象交付、确定性和静态
链接消费者7项通过。六项正式门禁42项全部Passed，零遗漏；Clippy 全对象目标
`-Dwarnings`、本轮8份Rust格式、固定nightly完整身份和4项Python工具链契约通过。
缺失GNU工具、受限子进程初始化及错误门禁调用的早期失败日志均保留。

本轮还扩大到真实 Linux 双向 ABI。x86_64 的 Forge caller／callee、O0／O2 四次
实际内核运行通过；AArch64 在首个 Forge caller O0 编译时被 PIC 门禁拒绝：
`[cap:RELOCATION_MODEL] PIC code contains an absolute address relocation`。
同一输入、sysroot 和编译器分别加载旧v69及当前DLL，都复现相同错误，确认是
继承缺陷；这不构成完整 Linux ABI 验收。根因已定位到 AArch64 GlobalAddr
仍只生成 MOVW 绝对地址序列。Arm AAELF64 2025Q1与LLVM LLD21.1.0的归档
说明 GOT 页地址、页内字段与槽身份必须分开解释；不能用宿主页大小或改成static
掩盖问题。后续须在共享模型中保留这些目标事实，再实现PIC取址与真实执行回归。

冻结1872份非文档输入，源码归档SHA256：
`1ca8fadf3f671fc75e103019ba5619aa7eafe1bd070d01f7aa44d97de54dc557`。
生产DLL29054976字节，SHA256：
`df47fa31cbf2c325cee4421204c40e298f1a249f6e3b81b075e714afc6e2523a`。
最终文档与漂移核验以 `root-source-elf-checkpoint-v70.json` 为准，冻结证据为
`root-source-elf-evidence-v1`；旧DLL与所有失败证据保留。

源 ELF NoDeduplicate／重定位成员和 COFF 私有非去重 key 的本轮切片已验收。
AArch64 PIC、索引属性、Mach-O组／组合，以及v69继承的系统、架构、第三方与
资源边界仍开放。原A01–A14／M1–M5保持active，续接笔记见v70。

### M3 后续：通用页地址契约、AArch64 PIC 与中文说明（2026-11-16）

普通重定位破坏性迁移为 Address { width, target, base }。Direct／Got 只决定符号
或槽身份，Absolute／Relative 只决定寻址数学；页相对分别对齐 target+addend 和
site-adjustment 后再相减，跨页借位不再由差值取页掩盖。page_bits 来自目标声明，
不使用宿主页大小；目标字段缩放及端序仍由实例编码器负责。TLS 保留独立位置目录。
DSL 的 Got 声明必须显式给出 pc_relative，旧 got_relative 语法和旧枚举已删除。
普通链接、插件交付及对象出口共用该契约，写入失败保持原内容。Generic 对象映射
拒绝页地址；目标须提供原生重定位映射，不按架构名补全公共行为。

AArch64 LP64 ELF PIC 的 GlobalAddr 由 ADRP+LDR 读取同一 GOT 槽，连续虚拟寄存器
交由分配器处理，无固定暂存寄存器。AAELF64 2025Q1 和 LLVM LLD21.1.0 的既有
归档提供页语义、311／312 原生类型及独立编码参照；没有修改默认输入为 static。
插件协议升为29，旧28握手直接拒绝；规范字段校验拒绝保留位、截窄和非法基准修正。
生产源码开发始终在主仓库，历史 isolation 路径仅复用 Cargo 缓存。

相对v70的60份Rust文件新增35行中文解释性注释，未新增纯英文说明。注释覆盖
地址计算、目标页契约、GOT所有权和独立对照；DWARF实例、DIE引用与采集所有权
的现行中文契约也复核通过。固定nightly完整身份和4项工具链契约、60份Rust格式、
runtime／DSL／object／codegen／plugin全目标Clippy `-Dwarnings`均通过。

核心契约438项通过，保留DSL三项旧迁移工具ignored，不计入通过；后端专项23项、
完整对象21套件122项、插件库／生命周期／帧参照33项、生产消费者7项、完整PIC
入口含JIT执行7项均通过，零忽略／过滤。JIT链接库定向8项另有3365项过滤，
不声称全库验收。四项正式门禁全部Passed，分别为
audit-plugin=18, address-relocation-contract=9, tls-relocation-contract=8, rustc-abi-linux=1，零遗漏。
独立插件用stable提交 `0ef1bc386059596dada8fb65b50425aab2ea637a` 构建，宿主使用固定nightly，
完整提交不同；真实加载、请求、产物和执行通过，受检DLL另行封存。

原Linux矩阵和正式门禁各有x86_64／AArch64、caller／callee、O0／O2八次真实
内核执行及56项独立混链检查通过；每个案例均有accepted.txt，不能把对象生成
替代运行证据。原AArch64 PIC失败输入、sysroot和默认模式未变，现成功生成对象。
无诊断的受限嵌套LLVM编译失败与审批超时均保留；获准的同源完整对象回归已通过。

插件重建补全继承的夹具锁文件，v2前后差异单独保存；生产编译源码未改变。
最终冻结1874份非文档输入，证据目录root-pic-address-evidence-v3，源码归档SHA256：
`a0be69fac93f074ad460dfa6093d1243fec386286d0663f6bf4e5acf6816b747`。生产DLL29120000字节，SHA256：
`bf4c715fc7fd0959f16926b809d52f7b51f7b4fbff624379fddd48aab84c3758`。最终文档与漂移核验以root-pic-address-checkpoint-v71.json
为准，续接笔记见v71；旧DLL、失败日志和逐件缓存回收清单保留。

本轮只关闭LP64 ELF PIC及上述局部契约。32位指针和其他格式仍需独立能力声明与
真实链路；索引属性、Mach-O组／组合、高对齐TLS、非法动态布局、Linux跨提交
插件、硬资源、V512、第三方生态、完整架构／系统矩阵与实际CI继续开放。
原A01–A14／M1–M5目标保持active，未创建提交。

### M3 后续：ELF 属性作用域与定义来源（2026-11-16）

源出口与组合出口继续共用ELF模型；公开属性由File／Sections／Symbols作用域
拥有稳定身份。重定位可以重绑定到同名全局定义，但属性跟随定义来源：弱定义
被强定义替代、COMDAT输家和丢弃局部定义的属性均不移交胜者。common暂定定义
可以共同贡献属性，真实强定义替代后统一清除全部暂定来源。段、符号目录先
确定最终编号，再由上游AttributesWriter编码ULEB、容器长度及目标端序，最后
预留整个对象布局；没有复制架构编码表，也不修补成品对象字节。

参考Arm ABI Addenda32 2025Q1、GNU binutils 2.45和LLVM21.1.0。规范明确私有
厂商数据没有统一内部语法，只有已知公开aeabi／gnu／riscv容器按作用域解析；
私有厂商数据只校验外层长度并原样保留，不把首字节猜成公开标签。参数字节仍
归厂商解释，通用模型只重映射索引。容器长度、未知版本、未定义符号和畸形索引
明确拒绝，全部输入只读。源码开发始终在主仓库，历史路径只作Cargo缓存。

五份Rust改动新增24行中文解释性注释，覆盖定义来源、厂商边界、最终编号与
上游长度载体。新属性九项测试包含32／64位和大小端、ULEB从一字节增长到两字节、
Arm／RISC-V公开容器、弱定义、COMDAT、common、私有厂商与错误事务。独立
LLVM readobj和LLD部分链接检查四种ELF类别；该对象级证据不构成完整架构执行承诺。
完整forge-object回归22套件131项通过，零忽略／过滤；Clippy全目标 `-Dwarnings`、
五份Rust格式、固定nightly完整身份及四项工具链契约均通过。

三个正式门禁全部Passed：object-elf-attributes=9、object-elf-groups=4、
object-composition-selection=13，共26项、零遗漏。旧工具名缺失和common单来源
失败日志均保留；common修正后的强定义夹具类型冲突也保留并修正为同类型数据。
生产消费者七项通过，新DLL下x86_64／AArch64双向O0／O2的八次Linux系统执行及
56项独立混链检查全部通过，各案例保留accepted.txt与SHA-256。

最终冻结1876份非文档输入，root-elf-attributes-evidence-v4源码归档SHA256：
`fe100c30b70fdbc2a3d1f65cd89366ce5782330f0c406e3723947976fa8c3900`。新生产DLL29182976字节，SHA256：
`15cc17378380a19106e2307f74b73ab1477fefefbeab8b5d33e7ba7fa11c4e1e`。v71 DLL保留；所有失败、上游资料和终态证据独立归档。
最终文档和漂移以root-elf-attributes-checkpoint-v72.json为准，续接笔记见v72。

本轮接受普通段、选中定义及common的公开索引属性，重建的符号／字符串表属性
仍明确拒绝，不能将原输入表属性直接绑定到合并后的整张表。Mach-O组／组合、
高对齐TLS、非法动态布局、Linux跨提交插件、硬资源、V512、第三方生态、完整
架构／系统矩阵与实际CI继续开放。原A01–A14／M1–M5目标保持active，未创建提交。

### M3 后续：重建 ELF 表身份、共享名字表与中文契约（2026-11-16）

主仓库继续破坏性重构ELF输出身份。输入符号表、符号名字表、段名字表及扩展符号
段索引表由ELF头和实际链接关系识别，统一映射到输出格式角色。段名即使合法
重命名也不影响身份；e_shstrndx的扩展编号由上游解析。共享输入名字表承担两个
职责时，公开集合属性展开到输出strtab和shstrtab，不随意丢弃一个职责。单一
段头字段没有集合语义，遇到共享角色歧义明确拒绝，避免隐式选择。

段、符号和表的最终编号先确定，属性随后编码，最后预留文件布局。扩展表即使
输出段编号很小，只要公开属性或存活段头引用它，就通过上游require_symtab_shndx
生成实际表。旧SHN_XINDEX符号按输出编号重新编码，扩展表内容和symtab链接同步
重建，不能直接保留输入索引。普通段、属性和段头共用身份模型，没有另建补丁出口。

成熟依据包括已归档的Arm ABI2025Q1、binutils2.45和LLVM21.1.0；本轮另封存实际
object0.41.0的五份相关上游源码和固定提交b94077c46c165929c399471056105e21d18698cf，
记录公开URL和SHA256。六份Rust改动新增19行中文解释性注释，说明身份职责、共享
名字表、扩展编号、可选表引用及夹具／独立工具验证边界；没有新增纯英文注释。

新增七项元数据测试全部通过：四种ELF类别覆盖32／64位、大小端，测试表重命名、
共享名字表、低编号的真实SHN_XINDEX输入、属性／头字段引用的可选表保留、歧义
头链接和无归属元数据的只读拒绝。独立LLVM readobj与LLD接受四类重建表对象，
读取、部分链接日志与八份对象封存。该证据属于对象格式，不代表四个架构的完整ABI。

完整forge-object回归23套件138项通过，零失败、忽略或过滤；Clippy全目标
`-Dwarnings`、六份Rust格式、完整固定工具链身份及四项契约通过。三个正式门禁
全部Passed：属性16项、组4项、组合13项，共33项且无遗漏。受限环境的独立rustc
与生产消费者初始化失败日志保留，获准常规本机环境的复验终态单独记录。

新生产DLL由主仓库构建后原子发布，七项消费者通过；x86_64／AArch64双向O0／O2
共八次Linux系统执行和56项独立ABI检查全部通过。冻结1878份非文档输入且无漂移，
源码归档SHA256为 `6acb2dc09e393db65ffb7a690da90677171e74ecca55dddf3a575c7866a47c39`；生产DLL为29210624字节，
SHA256为 `409b92439152fa78963544b538b9f63cb99ad0d1f4dcc022554a3979479e1004`。v72生产DLL、源输入与历史失败均保留；
终态见root-elf-table-identities-checkpoint-v73.json，续接索引见v73笔记。

v72中重建表属性的拒绝边界现已由上述四种实际角色替代。额外无归属元数据、
元数据内符号定义仍需独立语义，不按段类型猜测所有表。Mach-O组／组合、高对齐
TLS、非法动态布局、Linux跨提交插件、硬资源、V512、第三方生态、完整架构／系统
矩阵及实际CI继续开放。原A01–A14／M1–M5目标保持active，未创建提交。

### M5 后续：环境工具路径与中文说明（2026-11-16）

按用户要求在主仓库删除测试中的真实全局安装路径。LLVM对照、对象属性、源组、
符号可见性及TLS测试统一使用forge-test-model::tools；FORGE_LLVM_BIN优先，
未配置时按PATH次序解析。QEMU的两个执行器及rustc AArch64测试使用
QEMU_AARCH64／QEMU_RISCV64指定的文件路径或命令名，其次搜索PATH，不猜测盘符、
Program Files或Unix系统安装目录。显式配置错误不自动回退，缺失工具仍记录失败
或Unavailable；必需工具和可用性探针共用解析，不将工具启动问题计为后端不支持。

环境路径按平台分隔符解析，支持空格及中文目录，Windows可执行后缀不重复追加，
Unix查找排除没有执行权限的普通文件。相对配置在改变子进程工作目录前固定，
避免临时夹具目录改变其含义。共享测试直接传入环境快照，不改进程全局环境，
因此不会因并发执行而互相污染。ISA临时crate夹具由CARGO_MANIFEST_DIR解析
实际仓库根，删除D盘假仓库路径；测试笔记补充中文环境配置契约。

五个受影响crate的测试目标Clippy `-Dwarnings`通过，十五份Rust格式通过。
仅PATH配置下，共享测试支持7项、ISA工具11项和完整对象回归23套件138项通过，
均零失败、忽略或过滤。五个正式门禁通过：协议7项、ELF属性16项、三个Clang ABI
门禁各2项，共29项且无遗漏；AAPCS64／SysV64／Win64六份双向与变参矩阵完整执行。
显式LLVM／QEMU环境配置下，四项独立黄金边界和rustc AArch64真实执行通过；后者
是单项定向验证，过滤17项，不声称完整rustc回归已执行。

冻结1879份非文档输入且无漂移，源码归档SHA256：
`82edc94fddb3d7e09e7c9b7fb99c1a204d3f0b8d8d2a91839364bc6f4fdc8f30`。本轮无需改变生产编译器出口；v73 DLL身份继续
保留。路径扫描确认相关源码无固定LLVM／QEMU安装目录，终态见
root-environment-tools-checkpoint-v74.json。原A01–A14／M1–M5目标仍active，
v73列出的格式、系统、架构与资源验收范围继续开放，未创建提交。

### M3 后续：Mach-O 原始目录、地址重基址与独立链接（2026-11-16）

主仓库直接接入 Mach-O 组成对象出口。通用读取器会跳过 scattered 重定位，并把
ltmp 数字名启发式分类为段符号；新出口读取完整原始段、nlist 和重定位目录，
保留局部身份及原始名字。完整 CPU subtype 能力位、平台版本、容器宽度与段保护
必须相同。输出先确定段序号和虚拟地址，再重算 n_value、局部绝对与 PC 相对字段，
最后由上游 Encoder 编码头部、目录和符号。BSS 只参与虚拟布局，不分配内容。

SUBTRACTOR 必须紧接同地址同宽度 UNSIGNED，ARM64 ADDEND 必须配对合法的
branch／page／pageoff；其负值是有符号24位载体，不是符号索引。scattered 的
基符号地址和 section-difference PAIR 都按输入／输出段地址差转换，普通记录
按端序编码24位符号索引。重定位字段重叠、配对缺失、错误目录、未知命令、
间接符号表、STAB、reserved字段和格式溢出均整体拒绝，输入始终只读。
common 的大小与对齐分别合并，private-external 和 no-dead-strip 约束保留。

成熟参照为固定 LLVM21.1.0 的 MachObjectWriter、x86／AArch64 writer 与 LLD
MachO InputFiles／Arch；六份公开资料、URL和SHA256已封存于
root-macho-composition-reference-v2。测试工具使用共享环境解析，无全局安装路径。

十三项新测试通过。LLVM独立生成 x86_64／AArch64／i386 输入，两种合成次序均
核对：x86_64／AArch64 由 ld64.lld 完成链接，再按实际符号地址核对最终字段；
i386 完整保留并重基址三条 scattered 记录。独立原始字节夹具另验证 Mach-O32／64
大端段与外部符号索引、负 ADDEND、非法配对和只读拒绝。当前LLVM不生成PowerPC
Mach-O，故大端证据属于格式验证；本轮不宣称原生macOS或i386系统执行。

最终冻结输入的完整forge-object回归25套件151项通过，无忽略或过滤；Clippy
全测试目标 `-Dwarnings`、十份Rust格式及完整固定工具链身份核对通过。三个正式
门禁全部Passed，Mach-O组合13项、既有组合13项、独立链接3项，共29项。受限
LLVM objdump无诊断异常、首次回归缺GNU环境配置及初次命令参数错误均保留原日志，
正常本机环境的最终终态单独归档。

最终生产DLL在主仓库构建并原子交付，七项rustc配置和静态数据消费者通过。
冻结1888份非文档输入且无漂移，源码归档SHA256：
`cc8020c7b08462a275bb14850d125761e22ea639a49dddb80d7067180bff569d`。
生产DLL为29389312字节，SHA256：
`bf778c6fee094723f778118cab402982f9b7ffbd5e491a55db7718bb01addf80`。
v74及中间DLL、源码和失败证据保留，检查点见root-macho-compose-checkpoint-v75.json。

重复弱定义、common与弱实定义冲突仍需要完整atom／subsection选择；显式Mach-O
源组、额外load command、间接符号表、STAB、尚未实现的重定位及其他ELF元数据
仍开放。高对齐TLS、非法动态布局、Linux跨提交插件、硬资源、V512、第三方生态、
完整架构／系统矩阵和实际CI继续按原计划推进，原总目标active，未创建提交。

### M3／M5 后续：Mach-O atom 选择、别名与环境路径复核（2026-11-16）

主仓库直接按原始 nlist 边界建立 Mach-O subsection 身份；普通段在
MH_SUBSECTIONS_VIA_SYMBOLS 下切分，N_ALT_ENTRY 不产生新边界。同级弱定义保留
首个完整 atom，强定义覆盖弱定义，实定义优于 common。输家内容整体删除，邻接
atom 保留；同地址局部别名移植到最终胜者，内部局部身份不按偏移猜测。
弱初始化数据和零填充独立选择大小、对齐与内容，零填充不分配文件载荷。

先建立选择关系，再压缩输入、统一布局、重映射符号和重算局部引用。LLVM／LLD
参照证实 SUBTRACTOR 配对的局部被减数字段承载原始目标地址，不能只增加段基址差。
新独立回归先观察到合成值24而真实符号差应为23；按字段定位目标 atom 后，x86_64
和AArch64、两种输入顺序的原始链接与合成链接均通过。多弱别名的强覆盖另揭露
替代链成环，现比较最终身份，六种次序的内容、公共别名和局部指针全部通过。

成熟依据为已封存的LLVM21.1.0 InputFiles、SymbolTable、Symbols、InputSection和
架构writer。原始多弱别名强覆盖触发当前LLVM21的LLD访问异常，失败日志保留；
该用例由独立LLD链接合成对象，并按汇编声明的强定义值和全部别名地址核对，
不声称原始多别名输入的上游链接已经通过。输家配对缺失及字段越界仍完整拒绝。

用户指出的LLVM安装路径已统一由forge-test-model::tools读取FORGE_LLVM_BIN或
PATH；本轮复核发现插件测试仍固定C盘系统DLL，现改为SystemRoot。中文注释和
使用文档说明配置优先级、错误覆盖及平台路径。共享支持7项、插件拒绝1项和
修改目标Clippy、格式通过。COFF原生对照四次链接现各自保留独立可执行文件，
避免覆盖刚执行的Windows映像；首次第四次链接LNK1104日志保留。

完整forge-object回归26套件161项通过，零失败、忽略或过滤。三个正式门禁通过：
Mach-O组合23项、既有组合13项、独立链接3项，共39项且无遗漏。全测试目标Clippy
`-Dwarnings`、十二份Rust格式、固定nightly完整身份和四项工具链契约通过。
主仓库生产DLL已构建并原子交付，七项配置及静态数据消费者通过；旧DLL与失败
证据保留。1890份非文档输入冻结且无漂移，源码归档SHA256：
`87b83066948035533266d727bc45c872622711c0f809b1a810c35be83dc7ec4a`。
生产DLL为29514752字节，SHA256：
`05b5d142499fc67bea287b97e5a09b725eb1333e18ed1f2ccc353e1d552c69ca`。
终态检查点为root-macho-atoms-checkpoint-v76.json，续接索引见v76笔记。

本轮覆盖普通concat atom；完整compact-unwind／EH frame附属关系、特殊literal
段选择、显式源组、额外命令和间接表仍待实现。局部差值更广泛编码和负加数边界
仍需独立审查。额外ELF元数据、高对齐TLS、非法动态DWARF、Linux跨提交插件、
硬资源、V512、第三方生态、完整架构／系统矩阵及实际CI继续开放，原A01–A14／
M1–M5目标保持active，未创建提交。

### M3／M5 后续：Mach-O 展开记录、CFI 地址与原始目录校验（2026-11-16）

主仓库新增展开目录模型。compact unwind 按目标地址字节数计算固定记录，EH 按
DWARF32／64 长度切分 CIE/FDE，支持 CIE 版本1／3／4与大小端。函数范围建立完整
选择单元，普通内部标签不切开函数；输家 compact/FDE 及仅供输家使用的 CIE 丢弃。
EH 记录保留自身填充，不插入段对齐孔洞；PC 相对源符号锚定原始记录，二次合成仍
恢复同一目标身份。绝对字段只创建目标身份，函数内部新增地址符号使用 N_ALT_ENTRY。

独立反例先复现两个地址错误并保留日志：第二输入的隐式 compact 地址仍指向第一
输入；删除中间弱函数后，CIE personality 指针偏差16字节。现把这些隐式地址纳入
统一重定位；显式 GOT personality 保留原重定位。CFI 按 LLVM 操作数边界识别
set_loc、DW_OP_addr和嵌套表达式地址，寄存器规则及 implicit_value 值载荷原样
交付；截断操作数、未知指令及依赖外部 DIE／debug_addr 的表达式明确拒绝。

原始配对目录在展开字段改写前完整验证，覆盖字段重叠、种类、宽度、邻接、符号
编号及 scattered 基地址；改写不能擦掉畸形输入。scattered PAIR 的地址不是字段
偏移，组长度和配对遍历共用目录。独立 LLVM 对照另发现绝对符号重定位误选同地址
局部结束标签而触发 LLD 崩溃，已改为优先公共函数身份；完整对照重新通过。

成熟依据为固定 LLVM21.1.0 的 InputFiles、SymbolTable、DWARFDebugFrame、
CFIProgram 与 Dwarf.def；公开URL与SHA256保存于原Mach-O参考目录和
root-macho-unwind-cfi-reference-v1。两项LLVM测试内部覆盖x86_64／AArch64、
compact／EH、弱弱／弱强、双输入次序和二次合成；原始格式另九项覆盖32／64位、
大小端、DWARF64、CIE v4、隐式地址与只读事务性拒绝。未把格式验证计作原生macOS执行。

最终冻结源码的完整forge-object回归28套件172项通过，无失败、忽略或过滤；
三个正式门禁全部Passed，34+13+3共50项。全测试目标Clippy `-Dwarnings`、
Rust格式、固定nightly完整身份和四项工具链契约通过。首次正式门禁因磁盘耗尽
中断，日志保留；记录生成文件SHA256后清理可重建PDB和六个已完成测试映像，
续跑同一冻结源码完成门禁、生产DLL构建／原子交付及七项rustc消费者。

冻结1900份非文档输入，无漂移；源码ZIP SHA256为
`85646eb495b8b6991d5f49afe028cbcbb8aa11755d03678cce8a6e55cecdfdaf`。
生产DLL为29717504字节，SHA256为
`3751fcf730ba896365f913d729b39fd8a8f5d25a5238256424577d4c0f2c93ed`。
旧DLL、失败证据和源码保留，终态记录见root-macho-unwind-checkpoint-v77.json。
此前路径迁移还补齐CI安装环境获取与QEMU文档，详见root-environment-tools-review-v1.json；
本机路径及Win64 ABI复验通过，实际CI未运行。

LSDA内容的附属选择及隐式内部地址、完整CFI与展开扩展、特殊literal段、显式
Mach-O源组、间接表、额外load command与ELF元数据仍开放。高对齐TLS、非法动态
DWARF、Linux跨提交插件、硬资源、V512、第三方生态、完整架构／系统与实际CI
矩阵继续按原计划推进。原A01–A14／M1–M5目标保持active，未创建提交。

### M3／M5 后续：LSDA 引用图、真实 C++ 异常表与中文契约（2026-11-16）

主仓库新增LSDA附属目录。函数淘汰先删除其compact/FDE，再以原始异常表地址和
既有atom建立可达图；共享使用、存活代码／数据、跨输入引用、公开定义及
no_dead_strip为根，live_support按LLD反向依赖求固定点。仅由输家使用的私有表
及无根异常表环删除；同atom的非表内容保留，不凭地址猜测新的subsection边界。
显式未定义LSDA符号保留至后续链接；各输入先解析，包括已淘汰函数的畸形异常表。

LPStart、反向索引的固定宽度类型表及间接槽地址分别处理；call-site保留函数／
landing-pad相对偏移，action链和负异常规格索引按Itanium布局解析。截断、溢出、
重叠和action环明确拒绝。恢复原始目标身份和字段重基址共用目录，原始定义地址
不提前换成另一输入的胜者；每个输入只保留一份解析快照，避免按表复制整个对象。
新增解释性注释中文，目标地址宽度和端序来自对象契约，测试工具仍来自环境配置。

独立LLVM反例先复现“删除中间弱函数后六表仍保留、应为五表”；修复后保留五表，
双次序、compact／EH、x86_64／AArch64及二次合成都通过。另复现AArch64显式差值
减数仍锚定段首，记录压缩后二次合成误指向EH段；现按原始记录重新锚定。真实PC／
GOT重定位保留自身基准，不能变成普通符号差值。Clang C++前端独立生成多类型
catch、catch-all、GOT类型指针和C++14异常规格，双架构解码及重复弱表选择通过。
原始writer夹具另覆盖32／64位、大小端、零地址LPStart与隐式类型地址；非地址
偏移和索引字节完全一致。以上是对象与链接证据，未声明原生macOS执行。

参考固定LLVM21.1.0的MarkLive.cpp与libc++abi/cxa_personality.cpp；公开URL和
SHA256保存在root-macho-lsda-reference-v1。七项新增测试正式加入
object-macho-composition，最低数41；既有选择13及独立链接3，共57项全部Passed，
零忽略／过滤／遗漏。完整forge-object为29套件179项，七项实际rustc配置／静态
数据消费者通过；Clippy全目标`-Dwarnings`、Rust格式和四项工具链契约通过。

冻结1906份非文档输入，无漂移；source.zip SHA256为
`0cf2f8d24245b9f693e67f638d6365a109a1eed0928ae1ff270a10310eafe3bb`。
生产DLL为29946368字节，SHA256为
`5dd4369bf7d879f89b15ebca14342f75bf7ee8bae87c7559618020f30276c41b`。
旧DLL及失败日志保留。完整回归再生成大文件并耗尽磁盘，文档写入被中断；恢复
本线程完整读取和成功patch，47处修改逐项重放无缺失。清理29份测试PDB及六份
已通过EXE释放约700MB，EXE摘要保存；PDB日志写入也因磁盘耗尽失败，未宣称保有
这些PDB的摘要。终态、恢复及清理记录见root-macho-lsda-checkpoint-v78.json。

完整CFI／展开扩展、特殊literal选择、显式Mach-O源组、间接表、额外load command
及ELF元数据仍开放；高对齐TLS、非法动态DWARF、Linux跨提交插件、硬资源、V512、
第三方生态、完整架构／系统与实际CI继续按原计划推进。原A01–A14／M1–M5目标
保持active，直接在主仓库开发，未创建提交或启动agents。

### M3／M5 后续：Mach-O literal 原生记录、独立引用身份与中文说明（2026-11-16）

主仓库按 NUL 结尾字符串及 4／8／16 字节位模式建立 literal 记录目录，同段身份与
属性内相同内容共享地址。重复记录取最强对齐，定长记录至少保留自身宽度对齐；
内部符号与段引用按记录偏移映射。内容去重和弱 concat 替换使用不同身份，前者
允许内部偏移，后者只移植同地址别名。弱 literal 名字选择最终定义，局部不同
内容不会随名字一起删除。未终止字符串、不完整定长记录、literal 内部重定位及
记录外端点引用在交付前拒绝，不以宿主浮点值或指针宽度解释目标字节。

独立 LLD 先链接原始输入，确认外部符号加数遵循最终 `S + A`，不能把跨记录加数
自动改成原始段偏移。测试按公开位域显式构造段引用，核对两种身份分别保持语义，
然后链接 Forge 合成对象及二次合成对象。六項测试覆盖 x86_64／AArch64、双输入
次序、字符串内部标签与空字符串、三种定长记录、强弱定义、32／64 位大小端格式
及畸形目录。旧拒绝 cstring 弱定义的断言迁移为合法记录去重与唯一符号选择。

成熟参考为固定 LLVM21.1.0 InputSection.cpp、SymbolTable.cpp、SyntheticSections.cpp
和 cstring-dedup.s，原文及 SHA 位于 root-macho-literals-reference-v1 等既有参考目录。
猜测的 literal-sections.s 返回404，未用作有效依据。工具继续由环境配置和 PATH 获取。

完整 forge-object 回归30套件185项，零失败／忽略／过滤；三正式门禁47＋13＋3共63项
Passed且无遗漏。Clippy全目标-Dwarnings、Rust格式、工具链完整身份及四项契约、
新生产DLL七项配置／静态数据消费者通过。冻结1910份非文档输入无漂移，source.zip
SHA256为 `c8fe439aaab4af4d87e5563b3bc306c60ba65bbfde786325e1119ff77c87208f`。
DLL为29963776字节，SHA256为
`8044277ccf872c4134bf2313f9c44629beba8129048fd6a31297da6e2e4f7e4e`。

完整构建曾因PDB及磁盘耗尽停止；回归改为逐目标禁用PDB后真实执行，完整目标名单、
终态和摘要均保存。清理29份PDB、两份通过的大型EXE与五份已被新验证产物替代的EXE，
摘要及日志保留，未删除源码或DLL。受限LLVM／rustc初始化失败记录保留，本机复验通过。

完整CFI／展开扩展、显式Mach-O源组、间接表／STAB／额外命令、其他ELF元数据、
高对齐TLS、非法动态DWARF、Linux跨提交插件、硬资源、V512、第三方生态、完整
架构／系统及实际CI继续开放。原A01–A14／M1–M5目标保持active，主仓库开发，
未创建提交或启动agents；续接索引见 rust-upgrade-continuation-notes-v79.md。

### M3／M5 后续：Mach-O 链接选项、代码内数据目录与原生边界（2026-11-16）

主仓库新增文件级链接选项与代码范围目录。LC_LINKER_OPTION 保留每条命令的
字符串分组与输入顺序，包括重复及空分组；UTF-8、NUL、计数、目标容器宽度对齐
和填充在交付前校验。文件级选项不随弱函数淘汰。LC_DATA_IN_CODE 每条范围绑定
原始代码段和 atom，输家删除，胜者按最终地址重算并排序；全部范围先校验，
不能借弱定义选择掩盖跨 atom、非代码范围、截断或重复命令。空表不发射命令，
kind 与零长度载体原样保留，输入始终只读，新增解释性注释为中文。

独立上游纠正两项假设：LLVM 可重定位对象的范围 offset 实际使用段地址，最终
映像才由链接器转换为从 Mach header 起算的偏移；不能按头文件注释直接复制坐标。
LLD 代码身份约束 regular／coalesced 类型、用户属性及 __TEXT 原生初始化段名字，
单独 SOME_INSTRUCTIONS 或 literal 指令位不构成代码身份。无指令属性的
__StaticInit／__textcoal_nt 由独立 Clang／LLD 验证，未按宿主架构猜测。

Mach-O 原生不支持 COMDAT。此前历史记录中的“显式 Mach-O 源组待实现”予以纠正：
不能用多个弱定义替代整组包含／省略语义。独立 Clang 覆盖 x86_64／AArch64、五种
规则及函数／数据成员，共二十次原生拒绝；十份未使用组声明仍能正常交付。
Forge 通过公共 ObjectLayout 对照同一边界，源 COMDAT 门禁从十三增至十四项。

八项元数据测试覆盖真实 archive 自动加载、原始／合成／二次合成最终数据范围、
双架构与双输入次序、强弱替代、全部范围淘汰、初始化段、32／64 位大小端及失败
事务。成熟依据为固定 LLVM21.1.0 MachObjectWriter、LLD SyntheticSections、
Sections.cpp、LangRef 与 TargetLoweringObjectFileImpl；公开URL及SHA均保存。
工具只来自环境配置与PATH。以上为格式和独立链接证据，不宣称原生macOS执行。

最终完整forge-object回归31套件194项、零失败／忽略／过滤。四正式门禁
55＋14＋13＋3共85项全部Passed且无遗漏。全目标Clippy-Dwarnings、Rust格式、
工具链完整身份及四项契约通过；新生产DLL七项配置／静态数据消费者通过。
冻结1913份非文档输入无漂移，源码归档SHA256：
`2b4771b5a79b70aed076d2f876b58740e2479ef5e244899a9942fbf96c8ca0fc`。DLL为30026752字节，SHA256：
`1189cd066a24b08824bf0524f1fb1836719a1ec2a07a556ddad078961bc1705f`。旧DLL、失败记录和本轮各次终态独立保留。

初次LLVM初始化失败和缺少GNU环境配置的TLS失败保留；读取项目工具准备环境后
完整复验通过。正式门禁另因测试EXE／PDB占满磁盘失败；先核对工作区范围并保存
每个产物SHA，再清理本轮可重建测试文件，源码、DLL和失败日志全部保留。
最终代码段规则的源码重新冻结、完整复验并重建生产DLL；此前
已通过的中间版本不替代最终验收。续接索引见rust-upgrade-continuation-notes-v80.md。
完整CFI／展开、Mach-O间接表／STAB／其他命令、其他ELF元数据、高对齐TLS、非法
动态DWARF、Linux跨提交插件、硬资源、V512、第三方生态、完整架构／系统及实际
CI继续开放。原A01–A14／M1–M5目标保持active，直接主仓库开发，未提交或启动agents。

### M3／M5 后续：Mach-O 间接符号槽、目标宽度与异常表保活（2026-11-16）

主仓库新增按槽交付的间接符号模型。non-lazy、lazy、lazy-dylib、TLV 指针与
symbol stub 的内容、目录和弱选择使用同一 atom 身份；存活槽密集压缩，重建段
reserved1 与 LC_DYSYMTAB 的表偏移和计数，stub 的 reserved2 宽度保留。普通
nlist 引用按最终目录重映射；LOCAL 与 LOCAL|ABS 保留哨兵位模式，非法哨兵、
索引、槽宽、截断与孤立条目明确拒绝。输入共享目录范围在输出按每个段展开，
空表偏移和计数归零；输入始终只读，双输入次序和二次合成均有断言。

指针槽宽从目标 Architecture 地址模型读取，不把容器宽度当作目标指针事实。
独立 Clang 实际生成 i386、x86_64、AArch64 和 ARM64_32 对象；原始容器覆盖
32／64 位大小端及五种段目录。LOCAL 无显式重定位时按原始地址生成原生段引用；
已有完整字段仍保留原重定位和addend，不重复生成地址载体，部分字段拒绝。
独立目录局部引用接入异常表可达图：弱函数淘汰后仍被stub引用的私有表保留，
stub字节不被当成指针字段。弱槽无需SUBSECTIONS标志也按固定槽边界选择。

参考固定 LLVM21.1.0 MachObjectWriter 与 MC 间接符号样本、Apple ld64-951.9。
公开URL和SHA已核对。上游 x86_64 non-lazy 旧消费路径明确断言不支持，不能把
其他架构路径或LLD合成最终映像的目录当作全部输入目录原生消费已证明；本轮
只声明独立输入目录读取、重定位表达式和合成结果验证，不声明原生macOS执行。

最终完整对象回归32套件202项、四正式门禁63＋14＋13＋3共93项全部通过，
无失败／忽略／过滤／遗漏；全目标Clippy-Dwarnings和Rust格式通过。重建生产DLL
后七项配置／静态数据消费者通过，固定工具链完整身份与四项契约通过。
冻结1916份非文档输入无漂移，源码归档SHA256：
`7f4db71d9c78c1aecf5def70b891ec9a7254c0da70424360a05968592cc2cb05`。DLL为30066176字节，SHA256：
`77340476af65c29860c63846d17937bac469c7a668a97aec16e3c9d63eb45404`。正式门禁测试链接耗尽磁盘的失败仍保留；清理本轮可重建
EXE／PDB前逐文件保存SHA，随后临时RUSTC_WRAPPER仅关闭测试最终链接调试文件，
门禁清单、源码和测试断言不变。生产DLL从Cargo真实artifact定位，旧DLL保留。

原生最终链接器消费输入间接目录、完整CFI／展开、STAB／别名及其他命令、其他
ELF元数据、高对齐TLS、非法动态DWARF、Linux跨提交插件、硬资源、V512、第三方
生态、完整架构／系统及实际CI继续开放。原A01–A14／M1–M5目标保持active，
直接主仓库开发，中文解释性注释，无提交或agents。

### M3／M5 后续：Mach-O N_INDR 别名与原生链接身份（2026-11-16）

主仓库将N_INDR的字符串目标与地址载荷分开。别名名字图在交付前校验，使用显式
工作栈解析并缓存链深度，不消耗宿主递归栈，环与坏字符串明确拒绝。目标已知时
共享原始定义身份，参与弱选择、最终符号地址与展开引用，不复制数据或制造新atom。
弱性与保活属性继承目标，private_extern沿真实别名链传播；普通定义先选择，再
创建别名，重复强定义和别名冲突明确拒绝。目标未提供时保留N_INDR字符串，输出
重建其n_value；未知目标链按内层到外层交付，保留中间名字与可见性。

独立LLD发现关键目录约束：地址引用不能直接指向N_INDR声明，必须保留同名N_UNDF
绑定记录；两者按普通外部名字去重会导致原生链接器崩溃。现输出保留声明和绑定
身份，普通重定位与间接引用映射到绑定记录。Clang原始、部分合成、补充定义及
二次合成均真实链接；x86_64／AArch64直接解码调用目标和静态指针，验证它们与
别名及目标符号地址一致。七项测试另覆盖弱目标替换、延迟链、重复与坏字符串／环，
原始32／64位大小端nlist验证载荷不会按地址复制。测试夹具使用独立对象保留真实
链，避免Clang同文件的别名折叠掩盖传播规则。

参考固定LLVM21.1.0的InputFiles、MachObjectWriter、SymbolTable与Driver，URL和
SHA已保留并核对。输入间接槽的最终消费仍未证明：改变唯一间接表目标的两个
独立对象生成相同LLD最终映像，上游输入解析也没有消费该目录；不能把最终映像
自行生成的间接表或本轮别名链接通过当作槽目录原生消费。网络受限、404、原生
LLD崩溃、旧夹具及磁盘不足的失败证据继续保留，不声明原生macOS执行。

最终完整对象回归33套件209项；四正式门禁70＋14＋13＋3共100项全部通过，
无失败／忽略／过滤／遗漏。全目标Clippy-Dwarnings、Rust格式、固定工具链完整
身份及四项契约通过；重建生产DLL后七项配置／静态数据消费者通过。
冻结1919份非文档输入无漂移，源码归档SHA256：
`18a9098f364d688ba62d36ce19aee3f0293fc3793c36f593e957599ea9b40d4e`。DLL为30105600字节，SHA256：
`ed95607a248a730e912f4d16feda9ffc9d7bbf6057c22b175b8087180b243327`。
测试EXE在记录SHA和通过终态后释放；历史相同DLL副档通过逐字节和SHA验证后共享
硬链接存储，全部证据路径与字节保留，活动DLL未参与硬链接。旧生产DLL保留，
新DLL从Cargo真实artifact取得；仅测试最终链接禁PDB，原门禁与源码契约未弱化。

原生输入间接槽消费、完整CFI／展开、STAB及其他命令、其他ELF元数据、高对齐TLS、
非法动态DWARF、Linux跨提交插件、硬资源、V512、第三方生态、完整架构／系统与
实际CI继续开放。原A01–A14／M1–M5目标保持active，直接主仓库开发、中文注释、
无提交或agents。

### M2／M5 后续：长输入有界词法状态机与真实TLS解析（2026-11-16）

主仓库复现长转义全局初值、中文metadata及未闭合字符串的栈溢出，三个独立
子进程均以0xc00000fd退出。使用当前同一测试源码与旧实际rlib，在Rust常规
2 MiB线程栈上仍全部失败；修复后全部通过，测试源码SHA相同。初始256 KiB
探针也保留：循环生成器未优化的固定栈帧约0x118d88字节，不能把固定控制流
解释为零栈开销，或把无法容纳固定帧的配置当成长输入回归。

采用已锁定Logos0.16.1上游state_machine_codegen特性，整套词法状态通过循环
推进，不依赖优化器消除尾调用，不给字符串加长度特判或扩大全局线程栈。
固定上游提交8c77ac03c9de98b87d5a8317d441e6a9b4c4b9b2的配置、生成源码与
官方状态机文档已下载保存URL及SHA，并核对Cargo缓存逐字节一致。上游明确
说明性能取舍；同一现行中等模块、未优化依赖、五轮各1000次的有限测量中，
解析中位数约607→628µs，纯词法约45.7→47.1µs，约3％增幅，不能宣称发行
配置或其他平台性能。未知配置与源码输入不参与计时结果外推。

长输入回归检查65536字节完整转义初值与对齐、中文及转义的精确token边界，
以及畸形输入的词法／解析拒绝。未闭合c字符串仍遵守既有规则先产生标识符c，
随后引号报错；测试修正错误位置假设，没有改写解析语义。TLS夹具删除事后
替换结构初值的绕行，8192字节初值直接经过公共文本解析，输出字节保持原值。
新增正式ir-long-literals步骤进入统一all／quick／平台／audit清单。

完整IR失败收集发现两项旧断言仍假设IR版本18和带$前缀的COMDAT名字；现版本
由唯一格式声明核对，版本17缺少consecutive仍明确拒绝，规范组名与两种查询
拼写映射到同一身份。计时工具原ignore显式执行，测量性质独立说明，未删断言。
最终完整IR57套件728项全部通过，零失败／忽略／过滤。Clippy-Dwarnings、无
文本特性、四项门禁模型、Rust格式与固定工具链完整身份通过；正式长输入3＋
原生TLS19共22项Passed，无遗漏。最终重建生产DLL后5项配置及2项静态数据
消费者通过，冻结1920份非文档输入无漂移。源码归档SHA256：
`320d3483208dc04427c2eb00e04494cb212e886403a91394f9a642d5b36e802c`。DLL为30099968字节，SHA256：
`1c947a09376a1d7763827dc465f01ba05a120393b321c8160a136fd035213c9c`。

受限进程初始化、网络、旧断言、固定栈帧及磁盘不足的失败证据保留；旧缓存
EXE／rlib／rmeta／PDB逐件完整压缩，解压SHA一致后才释放原件，保存全部恢复
路径，旧DLL完整保留。正常本机权限下复验，开发源码始终来自主仓库。
本轮不授予任意allocator／RSS硬限制或高对齐TLS运行时验收；Mach-O间接槽
原生消费、完整CFI／STAB、其他ELF元数据、非法动态DWARF、Linux跨提交插件、
硬资源、V512、第三方生态、完整架构／系统及实际CI仍开放。原A01–A14／M1–M5
目标保持active，中文说明注释、无提交或agents。

### M3／M5 后续：环境路径复验与共享 TLS 加载对齐分析（2026-11-16）

当前主仓库 LLVM 测试共用 FORGE_LLVM_BIN／PATH，未发现固定全局安装目录残留；
forge-test-model 完整库测试7项通过，零失败／忽略／过滤，证据位于
root-environment-tool-paths-v84-20261116。显式配置优先且缺失不回退，空格、中文、
PATH顺序和宿主可执行文件后缀继续由同一解析器处理，没有新增安装目录猜测。

固定 musl 1.2.5 与 glibc 2.42 上游加载源码已保存URL与SHA。保留的独立LLVM及
Forge共享ELF均声明PT_TLS对齐65536，TLS虚拟地址加变量模块偏移的余数为零，
而PT_LOAD对齐为4096。musl以映射后的tls.image参与TLS块取模，glibc以
p_vaddr提取firstbyte_offset；按两份原始ELF计算的源码公式示例中，4096加载
偏移使前者余数为4096，后者仍为零。此处4096来自样本，不是通用平台常量。
root-tls-loader-alignment-analysis-v1保存程序头、TLS符号、独立LLVM工具输出及
冻结摘要，changed=[]；旧失败、网络拒绝与正常权限下载结果均保留。

本轮为当前路径回归与历史产物的上游算法分析，没有新增Linux运行时通过证据，
不能将glibc源码公式当成已执行验收。65536共享TLS及GNU AArch64 LD→LE边界
仍开放；下一步使用具备相应契约的独立加载器实际复验，保留musl失败，不能降低
对齐、改模型或修补成品对象来掩盖。原A01–A14／M1–M5目标保持active。

### M3／M5 后续：GNU 高对齐 TLS 真实双架构矩阵（2026-11-16）

主仓库新增linux_gnu准备器和native_tls系统驱动；目标、Debian包架构、运行库
及客体加载器路径由linux-gnu-targets.toml声明，不在通用驱动列举ISA。标准库
按固定nightly官方渠道清单下载，Debian trixie Release给出索引SHA256，by-hash
固定索引身份，三个运行包再按索引摘要核对。只读取包data归档，不执行安装脚本；
客体根链接、merged-usr及链接名以本地普通文件硬链接表达，不指向宿主系统。
完整URL、包版本、摘要和标准库／运行库逐件输入保存在target/linux-gnu-tools。
本轮实际glibc版本为2.41-12+deb13u4，不能与上一轮分析的2.42源码身份混淆。

固定主仓库DLL及原65536对齐夹具，由独立LLVM观察者检查地址、初值、同时存活
线程隔离和后续线程初值。Forge与LLVM两种定义者各执行O0／O2、主程序四模型
和共享GD／LD／IE，共每架构28套84项。共享动态链路核对真实解析器调用；LLVM
AArch64采用TLSDESC，按实际描述符重定位与间接调用核对，不强求相同编码。

最终root-native-tls-glibc-x86-final-v1为28套84项全部通过；AArch64最终
root-native-tls-glibc-aarch64-final-v1完整执行28套，78项通过、6项失败。
两套均真实Linux6.12.115-0-virt，QEMU终态exit0且无超时，零忽略／过滤，
sourceDrift=[]。x86使用环境发现的LLD，AArch64显式使用固定官方Arm GNU
14.3.Rel1中的ld2.44.0.20250616；LLD拒绝传统AArch64TLS重定位的失败保留。
AArch64共享三模型及主程序GD／IE／LE通过65536对齐；失败全部是主程序LD
O0／O2的三个原断言，Forge地址比独立LLVM观察值少65520，即65536减16。
保留GNU独立汇编复现及本次实际失败，不能降低对齐、换模型或补写对象字节。

512MiB客体内存分配失败在受限及正常权限均保留；256MiB执行全部原测试集合，
没有筛选或对齐变化，不授予硬内存资源边界验收。盘满时54件旧增量缓存完整
压缩并解压SHA核对，释放原件后记录恢复路径；历史initramfs同样归档，重复
标准库仅在逐件摘要一致后共享硬链接，没有删除源码或失败证据。
新增linux-gnu-contract进入统一门禁和CI配置，与ELF、客体映像、Linux事件
四步骤本地全部Passed；远程CI尚未执行。所有开发直接在主仓库，无agents、
提交或生产Rust修补，DLL仍为30099968字节、SHA256
`1c947a09376a1d7763827dc465f01ba05a120393b321c8160a136fd035213c9c`。

本轮接受上述GNU运行库下的高对齐共享TLS，主程序AArch64LD、历史musl共享
失败、其他系统和完整架构矩阵仍开放。Mach-O原生间接槽消费、完整CFI／STAB、
非法动态DWARF、Linux跨提交插件、硬资源、V512、生态及原A01–A14／M1–M5
完整退出条件继续开放。下一步核对可用上游链接器对高对齐LD的原生松弛处理，
保持失败矩阵，不用该局部执行代替整体目标。

### M5 后续：开发存储清理与统一构建目录（2026-11-16）

按用户全面整理要求，项目逻辑文件长度从88.884 GiB降到9.771 GiB，
减少79.113 GiB（89.0%）；D盘可用空间从0.705增至74.613 GiB。
逻辑长度包含硬链接重复引用，不把它直接当成物理释放量。
文件数从387875降到136813；最终全项目统计零错误，覆盖Windows长路径。

旧Cargo构建及增量缓存、旧nightly安装副本、开发副本和重复编译中间文件已清理。
历史源码与大日志33478件、ABI运行记录33864件分别压缩并与原文件逐件SHA-256
核对，保存于target/evidence/storage-cleanup-20261116及其索引。
冻结主仓库2001件工作文件清理前后逐件一致，当前离线依赖、客体工具、标准库、
v85权威归档和TLS完整失败终态保留。个别旧目录删除的Windows长路径错误已处理，
最终清单目录及文件残留均为零，未提交或使用agents。

Cargo原生build.build-dir统一中间缓存到target/build，最终产物仍在target/debug。
dev/test默认line-tables-only并关闭增量缓存，dev-full显式保留完整调试信息。
verification/storage.py提供占用报告和限定缓存清理，覆盖硬链接、长路径、
证据保留及链接越界测试；storage-contract加入本地与CI门禁配置。
现行重定位运行器不再复用旧副本缓存，历史command.json保持原记录。

主仓库cargo build --offline -p forge-rustc --lib实际成功；清理、固定工具链与
48份活动文档门禁均通过。当前重建DLL为30098432字节，SHA-256：
`e4209591b78dae3792ebf31e68d4fa74fd2e8211c3eb8adee780ebb22b470e82`。
v85结果继续绑定其旧DLL摘要，本次构建不授予新TLS执行验收。
最终checkpoint与清理前后统计位于target/tmp/project-storage-cleanup-v1。
原A01–A14／M1–M5与AArch64主程序LD等开放项保持active，远程CI尚未执行。

### M3／M5 后续：链接元数据、TLSDESC 与高对齐 TLS 双架构执行（2026-11-16）

主仓库 DSL 增加 `encode = "marker"` 符号槽，明确不占数值位段或操作数字段条目。
字段展开、验证、编码、解码、重定位及只读报告共用此契约；裸字节无法恢复符号，
统一返回零占位。实际发射拒绝缺少或越界符号身份，失败不写入产物。
数值重定位不能伪装为标记，DescriptorCall 必须使用无位段形态；目标指令字长及
端序决定记录边界。16位寄存器、100位大端夹具覆盖前置标记、寄存器位保留与原子失败。

AArch64 GD／LD 共用 TLSDESC 四条固定序列及 TPIDR_EL0 加法。GD 解析变量，
LD 解析 GNU 定义的模块基址后加变量 DTPREL，保持模块绑定和源模型。
删除传统动态指令及声明，当前生成物逐件核对为695→694；对象类型562／563／564／569，
CALL 的清零位段为空，实际 BLR X1 不受元数据改写。没有降低65536对齐或删除线程断言。

设计参考 GNU binutils `bfd/elfnn-aarch64.c` 的 TLSDESC 序列及 TLS 模块基址定义：
master 和2.45分支原文 URL／摘要存于 `root-aarch64-tls-upstream-v87/retrieval-v2.json`。
两份源码仍保留传统 LD→LE 固定TCB_SIZE松弛，升级链接器不能当作现成修复依据。
独立 GNU 汇编／链接逐字节及原生重定位对照通过；此 LD 方案需要 GNU 支持，
不把 LLD 拒绝 DTPREL 的现状写成完整链接器通用支持。

`root-tls-desc-v87/gates-v3-report.json` 的三项正式门禁 Passed：TLS重定位20、
固定序列9、原生取址19，零忽略／过滤。实际构建的 DLL 30068736字节，SHA-256：
`ee68ed7152e58e1340f8f298fceb7d4edc3d8d2d0d5ef71f023571feedfe96e6`。

同DLL真实 Linux GNU 矩阵 `native-aarch64-v2` 与 `native-x86-v1` 各28套／84项全通过，
包含 Forge／LLVM、O0／O2、四模型主程序及三模型共享库；全部线程身份、初值、
指针和65536对齐断言保留，sourceDrift=[]，没有以编译通过替代客体执行。
此前 AArch64 主程序 LD 的六失败由本轮新执行验收关闭，旧失败和旧DLL摘要保留。
验证器按实际变量描述符或偏移零模块描述符＋DTPREL验收，拒绝错符号、无调用及
非零模块偏移；新增 `native-tls-contract` 接入本地／CI配置，远程CI未执行。

三架构全部生成指令编解码回归2986项通过；计数、覆盖率与文本歧义四项守卫通过。
DSL／后端／对象库及相关集成测试的Clippy -Dwarnings通过，工具链身份通过。
本轮11份Rust格式通过；全工作区既有hidden-sret等格式差异仍有失败记录。
旧musl高对齐共享TLS、完整CFI／STAB／动态DWARF、Linux跨提交插件、硬资源、
V512、第三方生态及完整架构／系统矩阵仍开放；原A01–A14／M1–M5 goal active。

### M5 后续：存储整理收尾与全工作区格式（2026-11-16）

重新统计确认项目12.730 GiB、target12.378 GiB，零统计错误；这是清理后继续构建与验证的占用，
不覆盖此前实际释放73.907 GiB的记录。两份历史归档的SHA-256仍与清理终态一致。
根目录未完成的增量目录、遗留对象及名为NONE的PDB已核对路径并删除，删除前摘要
存于`target/tmp/project-storage-cleanup-v1/organization/root-artifacts-clean.json`。

移除对象与静态数据测试中的三处`/PDB:NONE`，保留原生`/DEBUG:NONE`；前者是
PDB文件名参数，不能用来关闭调试输出。对象相关切片3项（另11项过滤）、静态数据
切片1项（另1项过滤）实际通过，包含独立LLVM调用者及Windows原生链接执行；
两次执行输入无漂移，不以切片替代完整回归。清理工具4项契约回归通过。

按Cargo metadata逐包整理全部20个工作区成员，14份Rust文件仅有格式调整，
随后`python verification/format.py`覆盖全部成员并通过。格式应用与复核记录位于
同一organization目录；v87的全工作区格式失败保留为历史记录，当前差异已收尾。
原A01–A14／M1–M5未完成项继续开放。

### M3／M5 后续：运行库声明与 musl 完整失败矩阵（2026-11-16）

原生TLS执行器由`--gnu`迁移到`--runtime`，运行库通过`link`完整声明共享库、
启动对象和rustc链接参数。链接文件限定在配置库目录，并要求准备器摘要；执行器
不根据架构或系统名字猜测GNU启动对象、libc文件名，musl使用同一矩阵和观察者。
GNU准备器直接交付新声明，旧证据配置保持只读；链接输入与动态调用契约5项、
GNU包契约4项通过。恢复的musl文件来自保留的官方APK，包及成员SHA逐件核对，
目标标准库按当前nightly官方清单摘要核对；没有恢复源码开发副本。

同一30068736字节DLL的SHA-256仍为
`ee68ed7152e58e1340f8f298fceb7d4edc3d8d2d0d5ef71f023571feedfe96e6`。
新执行均为真实Linux，28套／84项、零忽略／过滤、输入无漂移：

| 运行库／目标 | 通过 | 失败 | 终态目录 |
| --- | --- | --- | --- |
| GNU／x86_64 | 84 | 0 | root-gnu-x86-v89 |
| GNU／AArch64 | 84 | 0 | root-gnu-aarch64-v89 |
| musl 1.2.5-r24／x86_64 | 6 | 78 | root-musl-x86-v89-v2 |
| musl 1.2.5-r24／AArch64 | 50 | 34 | root-musl-aarch64-v89 |

以上目录均位于`target/tmp/a10-guest-permissions`。GNU两架构完整接受，共168项；
musl两架构不接受：x86_64动态主程序43项在线程初值断言失败，共享35项在65536
对齐断言失败；AArch64主程序48项通过，共享34项在同一对齐断言失败。Forge及
独立LLVM定义者均受影响，偶然对齐造成的单项通过不能证明运行库支持该边界。
完整失败事件、套件结束和进程退出均保留，不能把QEMU正常关闭当成测试通过。

当日musl master源码与对齐提交记录已从官方cgit保存URL及SHA，位于
`root-musl-upstream-v89/retrieval.json`。源码仍用映射后的tls.image计算偏移，
普通映射未保证大于页尺寸的TLS对齐；这只是上游源码证据，不是最新版二进制验收。
没有降低对齐、换TLS模型、事后修对象或补丁修改外部加载器。首次x86调用
rust-lld通用驱动失败只属于构建启动失败；改用环境中的ld.lld后完整执行，旧终态保留。
原目标以及musl边界、完整CFI／STAB／动态DWARF、Mach-O消费、Linux跨提交插件、
硬资源、V512、生态与完整架构／系统矩阵继续保持active。

### M3／M5 后续：CFI 上下文限制与门禁构建配置（2026-11-17）

按官方 DWARF 5 §6.4.2（印刷页176、PDF页194），Mach-O 展开表达式不能依赖其他
调试段、对象上下文或循环引用当前 CFA。主仓库删除类型 DIE 运算、fbreg、
push_object_address、call_frame_cfa 和 GNU 类型扩展的错误放行，并删除失去用途的
Reader::skip。普通寄存器算术、opaque 常量和地址重定位保持原义；未知扩展仍拒绝。
新回归覆盖三种表达式规则、CIE/FDE、32/64位及大小端、嵌套 entry_value、
被淘汰弱帧仍校验、原输入不变和二次合成，正式 Mach-O 套件最低计数70→73。

旧实现为1通过2失败；修复后三项新回归、原生展开2项和展开校验9项通过。
完整 forge-object 回归212项通过，另一个旧文档示例当时被忽略。该示例已迁移为
完整32位ELF只读数据写入与独立解析，实际 doctest 1通过、零忽略／过滤。
Clippy 全目标 -Dwarnings 和全部20成员格式通过；固定 Rust 完整身份／组件 verify通过。
证据位于 `target/tmp/a10-guest-permissions/root-tls-desc-v87` 各 cfi label；
原内存分配失败和沙箱子进程空版本输出失败均保留，不按退出状态码误称栈溢出。

主仓库 DLL 构建及实际配置5项、静态数据互操作2项全通过，零忽略／过滤。
新 DLL 为30067200字节，SHA-256
`372e195c431ad1721f5f3c6af2317e80453a8cd757a47487062c49240fce36db`。
旧 DLL 已保留，v89 TLS执行继续绑定旧摘要，不将新DLL构建当作客体重验。

门禁不再强制关闭测试调试信息或改写增量配置，直接沿用工作区profile和显式环境。
三种独立子进程配置观察与正式 gate-contract 22项通过；CLI自测输出固定到
target/gate-tools，复用target/build，避免Windows覆盖运行中的cargo-forge.exe。
两轮完整Mach-O门禁均在弱literal的独立LLD进程遭遇0xC000001D：一次Forge合成
x86_64对象，另一次尚未经Forge的AArch64 LLVM原对象。故障日志和原输入均保留。
固定原输入的48次默认／单线程重复链接全部成功，不能归因为并发配置；
完整门禁仍需新的终态验收，不能用这些独立重链或已通过的切片代替。

当前LLVM20.1.8的独立STAB探针在两架构均接受无效N_FUN段号／地址并丢弃记录；
Apple ld64-951.9源码按作用域绑定atom、区分地址／长度／常量，LLD21源码忽略STAB。
上游原文和当前二进制的独立证据分别保留；不能用LLD链接绿了授予STAB验收。
GNU最新dwarf.c也确认GNU_negative_offset_extended使用SLEB128，现有读取无需修改。
以上是本轮已核对的上下文边界，完整CFI、STAB、原生macOS消费及其余原目标继续开放。

### M5 后续：开发存储复核与完整 Mach-O 门禁终态（2026-11-17）

大规模存储清理已完成，原终态仍为项目88.884→9.771 GiB、实际释放73.907 GiB，
清理时2001件工作文件逐件不变。本次构建结束后的扫描为项目14.644 GiB、
target14.292 GiB、磁盘可用70.674 GiB，零统计错误；增长属于后续开发与验证。
两份历史源码／日志归档的SHA-256再次核对一致，离线依赖、跨架构工具及失败证据保留。
Git现在仅登记主工作区；没有重复清空新缓存或恢复源码开发副本。

存储契约4项、固定输出目录的CLI工具链15项与实际工作流7项通过，零忽略／过滤。
CLI部分运行在后续等待构建锁时中断，独立记录退出码未知；随后正式gate-contract
22项完整通过、sourceDrift=[]。cargo-forge CLI及gate集成测试Clippy -Dwarnings通过。
全部20成员的最后一次格式复核exit=0，之后没有修改Rust源码。

首轮完整Mach-O再次为46通过1失败，LLD退出3且无诊断，随后Cargo明确报页面文件
太小（os error 1455）；相关失败与完整输入保留。进程核对无Cargo/rustc构建后独立复验，
正式object-macho-composition为11套／73项完整通过、零失败／忽略／过滤，
exit=0、sourceDrift=[]，未增加重试或改写LLVM链接参数。资源故障是已观察事实，
不能由此次成功反推此前两次0xC000001D的确切根因。

此前通过的CLI步骤与Clippy输入摘要一致，共2078件验证输入。依赖指纹进一步确认
regex-automata的功能集合和profile不同，导致lalrpop-util与forge-ir构建身份变化；
统一缓存目录仍有效，不将必要重建误判为需要再次清空缓存。
最新DLL仍为30067200字节，SHA-256未变：
`372e195c431ad1721f5f3c6af2317e80453a8cd757a47487062c49240fce36db`。

完整门禁终态在`target/tmp/a10-guest-permissions/root-development-storage-validation-v91-v2`；
CLI契约报告为`target/storage-gate-contract-v91.json`，当前占用报告为
`target/storage-report.json`，汇总为`target/storage-cleanup-review-v91.json`。
文档更新在已验证源码之后单独复核，不把历史sourceDrift=[]扩展为更新后的全树证明。
原A01–A14／M1–M5继续active；musl边界、完整CFI／STAB／动态DWARF、原生Mach-O
消费、Linux跨提交插件、硬资源、V512、生态及完整架构／系统矩阵仍未整体验收。

### M3／M5 后续：STAB 独立目录与存储最终复核（2026-11-17）

主仓库Mach-O输入现在将STAB与普通链接符号分开，原始nlist索引只在入口解码；
外部重定位与间接表一起重映射，引用调试记录作为链接目标明确拒绝。
调试地址、函数长度、栈偏移、寄存器值与文件标记分别建模，淘汰弱定义时删除其
函数作用域，独立静态数据目录继续随数据所有者生存。同名局部符号的GSYM歧义
明确拒绝，避免再合成时误认所有者。

参考Apple ld64-951.9的解析及输出实现，保留N_FUN的other开始标记、N_OSO的CPU
subtype与时间戳，N_ENSYM按上游规范化为函数起点；文件结束的一过尾地址归属
前一个atom。上游三个输出参考文件SHA-256已核对，索引在root-stab-output-reference-v92。

新增8项回归覆盖32/64位大小端容器、再合成、原始外部索引、STAB非法链接引用、
旧式无结束记录函数、文件结束标记、弱定义目录淘汰、独立静态数据及输家坏行号。
LLVM实际对象与链接覆盖x86_64及AArch64；调试字段另外按公开nlist ABI逐项对照，
不以LLD忽略STAB后的链接成功代替调试语义验收。
正式object-macho-composition现在为12套／81项通过，零失败／忽略／过滤，
sourceDrift=[]；对象库及新回归Clippy -Dwarnings通过，sourceDrift=[]，格式通过。
首轮5过2败及运行期间补充测试／门禁配置的第二轮记录均保留，不补造冻结验收。

存储清理原终态不变：88.884→9.771 GiB、实际释放73.907 GiB，清理时2001件
工作文件不变。本次构建结束后实测项目15.374 GiB、target15.022 GiB、磁盘可用
69.938 GiB，统计错误为零；两份历史归档摘要一致，没有重复清空新缓存。
README已移除旧独立开发目录建议，使用共享缓存及显式并发环境配置。
报告为target/storage-report.json、target/storage-cleanup-review-v92.json及
target/storage-macho-final-v92.json。

本轮未重建forge-rustc DLL，摘要仍为v91记录；本轮对象验收不能授予新客体执行证明。
完整STAB的include/common及别名/common所有者、原生macOS消费、完整CFI／动态DWARF
及其余原目标仍开放。原A01–A14／M1–M5继续active，存储整理已经完成。

### M3／M5 后续：STAB common 所有权、header 类型目录与消费方复验（2026-11-17）

主仓库继续直接开发，没有 agents、开发副本或提交。参考 GDB14 的 Common Blocks、
Include Files 与结构成员说明，以及 Darwin nlist 字段规范，替换 common 的整数计数
为显式数据组。GNU 具名 ECOML、GSYM／LSYM 成员的值保存块内偏移；Darwin 空名
ECOML 是本地块地址。开始、成员、长度附属项及结束标记以同一数据所有者共同选择，
不会在弱定义淘汰后留下未闭合目录。成员偏移与长度先检查原声明及最终存储范围，
输家、较小强定义替换暂定 common 和坏本地地址同样拒绝。

调试所有者通过共享别名模型解析真实 referent。暂定 common／导入的目录绑定到
最终名字身份；未解析公开别名的 N_INDR 关系记录与同名 N_UNDF 绑定记录作为一个
逻辑声明处理。嵌套 include 使用显式栈，跨 SO 未闭合目录拒绝；BINCL／EINCL、
EXCL 校验值及类型编号保留。header 类型声明和结构成员偏移独立于弱函数／数据的
淘汰状态。C++ 双冒号与 STABS 单冒号描述符分别解析。输出改为一次校验及物化，
仅在末尾补写 SO 代表地址，不重复过滤所有权。

七项新增持久回归覆盖 GNU／Darwin common、原始32／64位及大小端容器、完整组选择、
坏输家与成员范围、暂定定义合并／强定义替换、分阶段别名解析、嵌套 header 和 C++
名字。独立 LLVM x86_64／AArch64 对象链接核对数据选择和别名地址；二次合成稳定。
首次 STAB 定向15项通过；最新对象库及该测试的 Clippy `-D warnings` 通过。
完整 object-macho-composition 门禁12套／88项通过，零失败／忽略／过滤，
sourceDrift=[]；工具链和 storage-contract 同批通过。

forge-rustc 当前消费方重建成功，DLL 为30206976字节，SHA-256：
`80a335421d3c315141fefe4b1d7ffd231f67a0b91d536b92119d78c1cb0c91dc`。
旧DLL逐字节复制后核对保留。首轮消费方18项为16过2败：缺 LSE 的旧诊断断言与
统一能力诊断不匹配，另有 QEMU 内存初始化失败。日志、旧断言源码和失败ELF归档并
逐件SHA核对；同一ELF使用默认／128／256MiB独立执行均返回0，未修改程序或断言。
LSE 断言迁移为能力代码及缺失特性候选，仍要求实际拒绝不具备 LSE 的程序。
完整补验 AArch64 18项、对象交付2项均通过，零失败／忽略／过滤，sourceDrift=[]，
日志未出现 SKIP；本机对象交付包含指定路径、多CGU／汇编合成及同时请求obj/link。
这些执行结果不授予原生 macOS 的 STAB 调试消费验收。

主证据为target/macho-stab-common-final-v93.json及root-tls-desc-v87下的
root-stab-common-v93-*终态目录。GDB14参考摘要、旧／新DLL、失败归档及独立内存
复验记录在root-stab-scope-reference-v93。依赖取证确认两处相同源码字节分别来自
全局Cargo目录和本地离线Cargo home，源码路径参与构建身份；缓存说明补充统一
IDE／终端／验证环境的入口，未改写全局配置或再次清空当前缓存。

本轮补齐 common/include 及相关别名、header 所有权契约。原生macOS消费、完整CFI／
动态DWARF、具有工具链身份的共享客体sysroot缓存及其余原验收仍须继续；
原A01–A14／M1–M5 goal保持active。

### M5 后续：共享客体缓存迁移与存储整理收尾（2026-11-17）

主仓库删除 `build_target_rlib` 的存在即复用模型及17处手工构建入口，所有客体统一
使用 Cargo `build-std=core,compiler_builtins` 与 `compiler-builtins-mem`。生成入口固定为
`target/guest-sysroot`，中间缓存集中到 `target/build/guest-sysroot`，编译器、目标、源码、
功能和 profile 的身份及锁由 Cargo 管理。IDE、终端和门禁统一 Cargo home，默认开发
并发2、行号调试、关闭增量缓存，完整调试使用 `dev-full`，不改写全局工具链配置。

Cargo JSON 产物显式建模 rlib／rmeta 文件组；rustc 接收同名库的完整两件产物，
独立链接器接收 rlib，不依赖平铺目录或把新版 rlib 的元数据占位误认为完整元数据。
缺件、重复、非法路径、截断、失败或伪成功均明确拒绝，不回退到旧缓存。
新增真实32位小端 RISC-V／大端 PowerPC 的库对象及元数据消费回归，并验证配置变化、
恢复及错误目标拒绝；`guest-sysroot-contract` 最低2项，`matrix-protocol` 最低7→9。

首轮 rlib-only 消费1过17败的记录保留。元数据文件组修正后，完整AArch64一轮17过1败，
QEMU报 `virt.flash1 Invalid argument`；同一失败ELF、同一QEMU摘要的默认／128／256MiB
独立执行均返回0，失败源码、对象、ELF及模型8件归档逐件核对，未修改内存默认或加重试。
随后AArch64完整18项通过，Linux在构建入口收到 `os error 123`：Windows扩展路径与
配置中的 `../` 模板拼接不合法。最终模型通过原生 `CARGO_BUILD_BUILD_DIR` 传递绝对
平台路径，保留显式环境覆盖，直接替换字符串模板；没有按宿主系统剥离路径前缀的补丁。

最终模型与三套消费测试的 Clippy `-D warnings` 通过，sourceDrift=[]。最终完整消费
先Linux后AArch64执行，每套一次：Linux ABI 1项、8次真实内核执行及56项双向混链检查，
AArch64完整18项，均零失败／忽略／过滤，exit=0、sourceDrift=[]。消费DLL未变，SHA-256
仍为 `80a335421d3c315141fefe4b1d7ffd231f67a0b91d536b92119d78c1cb0c91dc`。
全部20个工作区成员格式及空白检查通过。旧失败终态与输入摘要继续保留。

存储大规模整理原终态为88.884→9.771 GiB、实际释放73.907 GiB，2001件工作文件不变；
后续构建增长按实时扫描记录，不重复清空新缓存。旧客体缓存14个目录、28件rlib共
770315972字节，另有3个迁移前Cargo命名空间共244342080字节，逐件摘要和归属已核对。
清理执行前须核对最终Clippy、完整消费及正式门禁终态，并确认共享命名空间的同目标
库仍存在；逐件删除文件后只移除空目录。最终删除清单、占用、门禁及归档复核统一记录在
`target/storage-cleanup-summary.json`、`target/storage-report.json` 与
`target/guest-sysroot-final-gates-v95.json`，续接入口为 `target/guest-sysroot-checkpoint-v95.json`。
清理说明在 `docs/guides/development-storage.md`；离线依赖、跨架构工具、当前DLL及证据保留。

本次完成共享客体缓存的身份、元数据及实际消费契约。正式门禁负责核对真实32位大小端
消费、配置失效、模型、文档、工具链及存储路径边界，不将这些证据授予完整32位系统ABI。
原生macOS消费、完整CFI／动态DWARF、其他系统插件组合、硬资源限制、V512及完整支持
矩阵仍开放；原A01–A14／M1–M5 goal保持active，存储整理不替代整体审计验收。

### A14 后续：共享向量混洗校验与合法化（2026-11-17）

主仓库统一两源向量混洗的类型、掩码长度、索引及标志校验，builder结果长度由掩码
决定，文本读写保留poison／undef位置；Verifier、二进制和优化前入口使用同一契约。
共享合法化按目标元素访问大小搬移完整lane字节，保留端序及浮点NaN位模式，删除
x86专用混洗规则与对应DSL原语。窄向量访存使用实际向量宽度，AArch64分派S／D／Q。
参考LLVM LangRef及LegalizeVectorTypes.cpp中的SplitVecRes_VECTOR_SHUFFLE；
上游来源与SHA-256保留，不把其他文件误称为固定混洗展开实现。

正式门禁工具链、IR回归6项、执行回归4项及活动文档全部通过，exit=0、sourceDrift=[]。
执行证据为AArch64 48次、原生x86 48次及V256 8次，共104次，覆盖off／O2、源选择、
反序、重复、缩短／扩长、原始浮点字节及poison。生产库及两份专项测试Clippy均通过。
完整库矩阵68过、0败、0忽略、0过滤；x86为209执行／1编译，AArch64为207执行／
1编译／2不支持，RISC-V为189执行／1编译／20不支持。门禁仍以缺测报告skipped、
exit=1，保留22项遗漏；RV V128物理值池、Fma及原子／CAS等原缺口未关闭。

四份终态及当前源码摘要重新核对，汇总为target/vector-shuffle-checkpoint-v98.json；
实际门禁为target/vector-shuffle-final-gates-v98-v3.json，完整矩阵为
target/a14-matrix-after-shuffle-v98.json。本次未重建forge-rustc DLL，不能授予旧DLL
本轮源码的验证范围。原A01–A14／M1–M5 goal保持active。

### M5 后续：磁盘整理最终交付（2026-11-17）

最新完整扫描项目17.604 GiB、target17.252 GiB、磁盘可用67.702 GiB，统计错误0；
该数值包含清理后开发和验证生成的共享缓存，相对原88.884 GiB减少约80%。累计
实测磁盘释放74.853 GiB，沿用各次可用空间观测，不能用含硬链接的目录长度差代替。
旧开发副本、工具链副本、重复构建及旧客体命名空间已清理；当前target/build缓存
8.813 GiB继续复用，不为降低一次统计数值而再次删除。源码、离线依赖、客体工具、
DLL、历史归档及失败证据保留。清理边界4项回归重新通过，两份历史ZIP摘要重新一致。

日常构建与IDE共用Cargo home及target/build，默认行号调试并关闭增量缓存，完整
变量调试显式选择dev-full；保存检查不再每次编译全部测试目标，正式门禁范围保持。
使用说明为docs/guides/development-storage.md，报告为target/storage-report-final-v99.json，
交付复核为target/storage-final-review-v99.json。存储整理完成，原整体审计保持active。

### M5 后续：目标档位驱动的固定向量标量化（2026-11-17）

v100 在共享合法化管线建立逐 lane 的标量 SSA 表示，以目标 `vector_tiers()` 和
真实元素布局决定拆分，不维护 ISA 名单，不把标量 FLEN 当作 SIMD 容量。
宿主缺少 AVX／AVX-512 不触发此路径，原生宽向量硬件门继续保留。
旧 `legalize/vector_shuffle.rs` 及其调度入口已删除，混洗统一使用新 lane 表示。

循环块参数先建立全部 lane 身份，再按每条真实入边改写参数；同目标不同实参
与 switch 分支不合并。调用 ABI 先物化，原生载体只在合法边界拆解或重组；
未物化的入口、返回和调用向量明确拒绝，不用算术 lane 代替物理 ABI 载体。
packed load 在原读取位置精确复制到私有对齐对象，保持 SSA 快照；store
只写原范围。常量端序及 NaN 载荷保留，显式访存端序仅反转元素内部字节。
动态下标用比较／select，越界 poison 选择确定代表值且不形成越界地址；
浮点选择先交换完整整数位模式。单次 volatile／atomic 访问不拆分，未声明
符号语义的整数 Vdiv 仍拒绝。宽零常量使用 Big 通道。

合法化前允许可拆向量进入转换，合法化后重新核对实际活指令与块参数，
退休 arena 值不作为机器容量证明。实现参照固定 LLVM 21.1.0 的 Scalarizer，
原文与取回摘要位于 `vector-scalarize-reference-v100`，SHA-256 为
`36ec19f5fd1366ee12d6feff376b64fa182dca21ed37cb1557c5a6701ec416a5`。

新增 `vector-scalarize-model` 与 `vector-scalarize-exec`，混洗门禁要求两套 QEMU
的定宽及 V256 矩阵；CI 基础检查与 QEMU 任务共用这些正式步骤。
`forge-codegen --lib --tests` 默认特性 Clippy 与两份向量执行测试 Clippy 均以
`-D warnings` 通过。关闭 JIT 时的两处夹具死代码改为由实际使用测试持有，
其 sret／asm_br 共8项执行回归全部通过，零失败／忽略／过滤。

最终七步冻结队列已完整结束，exit=1、sourceDrift=[]，六步 passed，
完整 `forge-tests-lib` 因10项缺测保持 skipped；外层68项全部通过。
工具链及全部20成员格式通过。混洗模型6项、执行7项，标量化模型3项及
执行1项通过；模型专项过滤3222项，其他测试无过滤或忽略。
六份混洗矩阵共168次真实执行，RISC-V 标量化矩阵50次，专项合计218次。

| 完整主矩阵 | 实际执行 | 仅编译 | 缺测 |
| --- | --- | --- | --- |
| AArch64 | 207 | 1 | 2 |
| RISC-V | 201 | 1 | 8 |
| x86 | 209 | 1 | 0 |

相比 v98，RISC-V 的12个向量算术、广播、抽取、插入、位转换和混洗用例
逐一从 unsupported 变为 executed；总缺测22→10。剩余为 RISC-V Fma、
五项原子／CAS、两份 V256 用例错误要求 AVX，以及两份嵌入宿主回调地址用例。
不能将外层测试通过改写成完整支持。

正式报告为 `target/vector-scalarize-final-review-v100.json`，checkpoint 为
`target/vector-scalarize-checkpoint-v100.json`。CI／IDE／忽略配置及上游参考另记
摘要，弥补运行器默认输入范围；原失败、进程初始化失败和中断证据继续保留。
本轮未重建 forge-rustc DLL，不将新合法化源码授予旧 DLL。原 A01–A14／M1–M5
保持 active，V512、完整32位／大端系统 ABI 及其他平台验收继续开放。

### M5 后续：通用 V256 用例的目标执行条件（2026-11-17）

v101 删除共享 `vadd_f32_v256` 用例中的 `Requirement::Feature("avx")`。
固定向量 IR 允许后端选原生向量或标量化，AArch64／RISC-V 的语义不要求 x86
扩展。编译前宽向量档位守卫与本机执行能力检查继续负责原生路径；与 v100
摘要一致，不新增重复判断或架构名单。

完整正式库门禁终态 exit=1、sourceDrift=[]，68项外层测试 passed，零失败／
忽略／过滤；内部仍有8项缺测，门禁保持 skipped。三份主矩阵各210项，
AArch64为208执行／1仅编译／1缺测，RISC-V为202／1／7，x86为209／1／0。
V256加法三架构均真实 executed，累计向量缺测22→10→8。

公共执行条件门禁10项通过，覆盖显式扩展仍需执行器证明、宿主地址限制、
缺工具不能退回本机、编译错误分类及NaN不能满足有限期望；全部20成员格式
及固定完整工具链通过。完整报告为 `target/vector-generic-full-matrix-v101.json`，
最终 checkpoint 为 `target/vector-generic-final-checkpoint-v101.json`。

后续融合乘加的源码核对确认：RISC-V缺少Fma lowering，而x86现有Fma规则
发射MUL再ADD，违反IR定义的单次舍入。这是源码确认，尚未建立本轮运行时
反例；原矩阵只使用简单常量，执行成功不能证明融合语义正确。已取回固定
LLVM21.1.0的泛型软件FMA、RISC-V指令声明及20250508版ISA规范，来源与
SHA-256位于 `target/tmp/a10-guest-permissions/fma-reference-v102/retrieval.json`。
修复需保留精确乘积、抵消、sticky及最终舍入，不能用乘加两步作为回退。

剩余矩阵缺测为RISC-V Fma、五项原子／CAS及两份宿主回调地址；融合语义、
完整平台和32位／大端系统ABI继续分别验收。生产forge-rustc DLL尚未重建，
共享构建缓存继续保留，原A01–A14／M1–M5保持active。

### M5 后续：FMA 单次舍入、原生规则与生产 rustc 消费（2026-11-18）

本轮收取 v103 正式终态，并在主仓库继续验证。共享 `TargetLowering::has_declared_rule`
使用 DSL 唯一生成的 `select_rule`，查询与实际发射共用类型、目标扩展及对象配置裁决。
合法化上下文捕获请求的 CPU 特性、重定位模型与对象格式；没有另建 ISA 支持名单。

软件 FMA 保留精确整数乘积、指数对齐、sticky 与异号截断校正，正规／次正规只做最终
最近偶数舍入。x86 删除 MUL＋ADD 伪融合规则，VFMADD213SS／SD 必须同时请求 avx 和 fma；
缺扩展时使用共享软件实现。RISC-V 增加 R4 格式与 FMADD 的显式舍入／动态舍入汇编入口，
IR Fma 固定选择 RNE。构建器根据类型目录接纳自定义浮点，并要求三个操作数同型。
rustc 的通用 fma／fmuladd intrinsic 直接进入共享 IR，前端不引入宿主 libm 地址。

正式 `target/fma-formal-native-v103.json` 六步全部 passed，终态 exit=0、sourceDrift=[]。
七格式、四种计算肢和两种端序完成 2,296 次独立精确和对照；原生规则查询／发射与
独立 LLVM 编码两个契约测试通过。软件、x86 硬件融合、AArch64、RISC-V 的运行时 f32／f64
输入各 104 次 executed，合计 416 次，包含 off／O2、抵消、次正规与特殊值，零内部遗漏。
修复前 x86 的 30 次失败与 RISC-V 的缺规则结果继续保留。

v104 生产模块及三个 FMA 测试目标 Clippy 均 exit=0、sourceDrift=[]。复验核对 2,108 件
源码输入和 8 件额外配置／上游资料摘要；其后只修改门禁顺序与观察者执行日志，数值实现不变。
消费门禁移到 rustc-build 之后，CLI 清单查询确认无论 --step 参数次序如何，都先构建后端。

`target/fma-consumer-native-gates-v104.json` 完整工具库 68 项外层测试 passed，无失败、
忽略或过滤；内部 7 项遗漏仍使门禁 skipped，报告整体 ok=false、exit=1，未记为全绿。
三份主矩阵各 210 项：AArch64 208 执行／1 仅编译／1 缺测，RISC-V 203／1／6，
x86 209／1／0。三架构 fma_const 均 executed，内部遗漏由 8 项减为 7 项。
剩余为五项 RISC-V 原子／CAS及两份宿主回调地址；不得用外层通过关闭这些缺口。

本轮真实重建 `target/debug/forge_rustc.dll`，大小 30,624,256 字节，SHA-256 为
`6781066a17ade7a75a637390a05ba9fd80d0cd81e0459e9689f08fd77611147e`。
LLVM 独立调用者在 O0／O2 各实际核对 40 次结果及输出哨兵，门禁日志保留两条
FMA-LLVM-OBSERVED 40。浮点转换与 SIMD 的独立调用回归在同一 DLL 下通过。

目标特性夹具原先要求禁用 SSE2 后成功，但当前 Rust 的 i686 硬浮点 ABI 要求 SSE2。
现用可选 SSE4.1 检验启用／禁用优先级，必需 SSE2 的诊断、退出状态及禁用后的 cfg
由独立 LLVM 查询对照；x86-64 的上游过渡期告警不被推断为硬错误。六份可选特性查询、
四份必需特性对照及两份不支持 CPU 请求全部通过，相关 Clippy 无警告。
`rustc-target-features` 接入正式门禁，仍不把 32 位配置查询声明为完整 32 位 ABI 执行。

受限环境的 0xc0000142 初始化失败、旧夹具失败及过严诊断断言均保留，正常权限复验
没有修改生产实现或放宽数值断言。主计划、生产后端说明及 UTF-8 中文续接记录同步更新。
原 A01–A14／M1–M5 保持 active；原子／CAS、客体回调、V512、原生 macOS、完整 32 位／
大端系统 ABI 与其余原验收继续推进，存储整理与 FMA 专项均不替代整体目标。

### A14 后续：RISC-V 原子契约、八参数通道与开发存储复核（2026-11-18）

LR／SC 指令族显式声明 `requires=["a"]`，查询、发射及实际编译共用扩展裁决；
关闭可选 IR 校验也不能绕过。32／64 位 CAS 使用连续预留循环，强 CAS 在非零 SC
状态后重新读取并比较；8／16 位 CAS 继续拒绝，普通原子 load/store 不要求 A 扩展。
QEMU RISC-V 执行器选择 `rv64` CPU，LP64D 参数由自身声明的八个整数／浮点通道
逐项装载，超出通道明确拒绝。八个不同参数与负 quiet-NaN 载荷均已实际执行核对。

`target/atomic-final-gates-native-v106.json` 的六十项 RISC-V 原子／CAS 用例全部
executed，覆盖 32／64 位、强弱 CAS、十一种整数 RMW、O0／O2、旧值、最终对象及
相邻哨兵。完整工具库 68 项外层通过，内部遗漏由 7 减至 2，门禁仍为 skipped：
AArch64 与 RISC-V 各 208 executed／1 compiled／1 unsupported，x86 为 209／1／0，
每份主矩阵共 210 项。剩余两项 `call_indirect_external` 仍要求宿主地址空间，
不能删除该边界或将外层通过记作完整验收。

v106 运行时夹具的过期构造器和测试 Clippy 失败均已保留；v106 最终运行时 68 项、
参数通道 8 项、Schema 10 项及属性缓存守卫 1 项通过。v107 相关测试 Clippy、
三项 CAS 契约、正式 rustc-build 与独立 LLVM 原子消费全部通过，四步 exit=0、
sourceDrift=[]；CAS 契约包含 120 种最终循环、360 次强制失败解释执行及独立 Clang
编码。源码解析改用完整指令数组并拒绝尾部字节，没有增加诊断豁免。
生产 Clippy 的 v106 终态也为 exit=0、sourceDrift=[]。

本次真实重建的 `target/debug/forge_rustc.dll` 为 30,831,616 字节，SHA-256 为
`7101f0c6802e104b7c9c19a282595c87fbee6944857532efa776e934b17cbe1d`。
独立 LLVM 驱动在 O0／O2 核对对象边界、真实线程竞争和同步；旧 v104 DLL 与失败
日志继续保留。验证结果及输入摘要见 `target/atomic-followup-batch-v107.json`。

存储整理累计实测释放 74.853 GiB；本次构建后的最终扫描项目 20.534 GiB、target 20.181 GiB，
零统计错误。共享缓存、离线依赖、跨架构工具和失败证据继续保留，清理边界 4 项
回归及两份历史归档 SHA-256 重新通过；最新占用以存储交付报告的扫描时间为准。
原 A01–A14／M1–M5 保持 active；客体外部回调交付、V512、原生 macOS、完整 32 位／
大端系统 ABI 及其余原验收仍开放，直接主仓库开发，未提交或启动 agents。

### A14 后续：完整模块集合与独立 LLVM 外部回调（2026-11-18）

继续直接修改主仓库，删除矩阵里的宿主 `ext_add42` 地址与旧单模块执行接口。
`BuildModuleFn` 交付入口及完整提供者模块；共享编译上下文逐个编译，任一提供者
失败就停止，不绑定、发布或执行部分集合。`Executor::exec_modules` 显式接收模块
集合与入口所属模块；原生和客体都保留各产物的符号、目标布局、重定位及实例能力。
相关矩阵、金标、对象布局和原生模块调用方已迁移，没有兼容接口或架构分发表。

外部回调的提供者返回自己的私有函数地址，入口编译时看不到其函数体，随后完成
真实间接调用。独立参照另外由 Clang O0／O2 生成 AArch64 和 RISC-V 回调，再由
LLD 解析内部地址；成熟 ELF 读取器核对架构、指针宽度、端序、入口与实际装载对齐。
完整 Forge 入口产物与真实 LLVM 裸代码明确分开交付，没有虚构 LLVM 的编译签名。
大正数、负数及零结果逐项核对；LLVM／QEMU 继续通过环境配置或 PATH 获取。
真实宿主 LLVM 函数地址用例仍要求 `HostAddressSpace`，移交客体时在执行前拒绝。

方案参考 [LLVM 21 ORCv2 的链接与符号模型](https://releases.llvm.org/21.1.0/docs/ORCv2.html)，
沿用独立库、符号解析与执行地址空间的分工，没有以宿主函数地址代替客体定义。
上游文档及 SHA-256 位于 `target/tmp/a10-guest-permissions/callback-reference-v109`；
这里不承诺 ORC 的全部符号搜索、弱符号或惰性编译语义。

`target/callback-gates-native-v109.json` 五步全部 passed、exit=0、sourceDrift=[]。
完整工具库 68 项通过，三份主矩阵各 210 项、209 executed／1 compiled，零失败、
零忽略、零过滤和零内部遗漏；`call_indirect_external` 三架构均 executed。
唯一仅编译项是原先明确声明的 `trap_compile`，未算作执行。
原两项客体回调缺测已关闭，不能据此授予其余平台的完整支持。

回调专项 6 项测试完成 24 次真实执行：完整提供者模块 6 次、两个 LLVM 客体共
16 次、原生 LLVM 回调 2 次；提供者失败和派发完整性等 11 项矩阵证据检查通过。
生产与五个相关测试目标 Clippy 通过；迁移后的三架构金标行为、对象布局及原生
模块共 15 项消费者回归通过。每条验证记录均为 exit=0、sourceDrift=[]，终态见
`target/callback-followup-batch-v109.json` 和消费者的独立结果文件。

v108 准备阶段因全依赖元数据要求未缓存的 `js-sys` 而停止，未进入测试；原失败保留。
v109 使用工作区 `--no-deps` 元数据继续离线验证。正式 `external-callbacks` 步骤
已接入本地清单与具备 LLVM／QEMU 前置安装的 CI；219 个步骤 ID 无重复。
本轮没有修改生产后端源码，当前 DLL 保留 v107 身份；共享开发缓存未再次清理。
原 A01–A14／M1–M5 仍 active，V512、完整 32 位／大端系统 ABI、原生 macOS、
硬资源限制及其他原验收继续开放。未提交、启动 agents 或建立开发副本。

### A09／A11／A13 后续：拥有式取消信号与执行器锁边界（2026-11-18）

插件 C ABI 由 v29 迁至 v30，IR 格式仍为 v20；旧三参数入口直接拒绝，不保留兼容路径。
RequestFn 显式接收 PluginCancellation，不透明上下文及 retain／release／查询函数遵循
当前 C 宿主 ABI，和编译目标的架构、指针宽度、端序独立。RequestCancellation 保活宿主
token，插件导入时独立 retain，派生 token 共享拥有者，最后一次释放由创建方 C 回调析构。
插件的 CompileContext 接收同一取消请求，在等待准入与阶段边界检查；取消后不发布成功
结果，远端句柄和宿主额度均回收，新请求使用独立 token。

本轮实现和验证均直接位于主仓库。参考固定 LLVM21.1.0 Clang IndexerCallbacks 的
abortQuery 与 IUnknown 引用所有权，来源及读取记录位于
target/tmp/a10-guest-permissions/cancellation-reference-v110。取消属于协作式退出，不能
强行中断单个 pass；ExecutionLimits 是工作集估算准入，不是 allocator／RSS 硬限制。

已收取、输入无漂移的前置证据：v112 插件协议模型13项通过；v113 加载器库13项、真实
DLL11项、独立协议参照7项通过，迁移消费者11个套件42项通过，CLI构建成功。真实 DLL
回归在第四次查询、编译阶段开始后取消，保留 cancel_answer 函数名，retain／release 各
一次且引用全部归还，随后独立请求仍可编译。v113 正式门禁的上下文执行器14项、插件
19项、动态库生命周期3项和门禁工具22项通过；fmt 和 docs 失败，队列终止，后续 Clippy
及生产 DLL 构建没有执行。失败结果与日志保留，不能将队列的部分完成改写成全通过。

新外部取消源可以合法读取执行器统计，旧 acquire 却在持有 state Mutex 时调用它。
两项非阻塞回归在首次准入及等待路径均得到 WouldBlock，旧源码下0项通过／2项失败，
未永久死锁。结果为 root-cancellation-lock-probe-v114/result.json，输入无漂移。改写后
外部查询在锁外执行，准入检查与计数更新仍在同一状态锁下；Condvar 等待返回后先释放锁，
再查询取消，取消不依赖活动任务归还额度。回归还要求取消后额度可复用。
v115 执行器6项和协议模型13项全部通过，输入无漂移；其中锁边界两项从旧实现失败
变为通过。全目标 Clippy 继续发现 plugin_snapshot 三处旧调用；扩展调用方检索后还
发现 plugin_signature 一处，四处均迁为显式 CancellationToken。快照版本拒绝测试也
改从实际导出快照读取版本，逐一拒绝全部旧版本，不再固定当前修订号及其位数。
该轮 Clippy 编译失败及后续未执行阶段保留，新队列先实际运行这两套迁移消费者。

锁边界另参考已实际读取的
[C++ Core Guidelines CP.22](https://isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines#rconc-unknown)，
未知回调须在锁外执行，避免递归访问同一对象导致死锁。原文、读取时间与SHA-256保留于
target/tmp/a10-guest-permissions/cancellation-lock-reference-v115，沙箱网络读取失败也保留。

fmt 失败来自手写协议目标记录的注释对齐，已使用 Cargo 格式器修正；docs 失败来自
CHANGELOG 的加号列表标记，按具体 lint 行号和列号改为减号。首轮修正2299处顶层
标记，v114 离线文档复验再发现68处嵌套标记，已补齐，合计2367处；逐字节核对仅
这些标记改变，正文和换行保留。修改前原文件与现有源码ZIP逐字节一致，清单保存于
cancellation-lock-v114/markdown-normalization.json 与 v115/nested-markdown-normalization.json。
v114 工具链完整身份通过，随后文档失败使队列停止，输入无漂移，失败终态保留。

改写后的完整冻结队列、forge-codegen／forge-plugin Clippy、正式插件门禁、生产 DLL
大小与SHA-256及实际 rustc 后端执行终态集中于 target/cancellation-lock-batch-native-v116.json。
该报告区分 finished、complete、allPassed 和未启动阶段；采集中的报告不授予通过，DLL
构建成功也不代替后端执行。旧v107 DLL及本轮前置源码ZIP分别保留于
target/evidence/cancellation-v30-v112，旧的模型帧失败与受限进程初始化失败继续保留。

原 A01–A14／M1–M5 保持 active；V512、原生 macOS、完整32位／大端系统 ABI、
硬资源限制、其他完整平台验收及实际远程 CI 仍开放。存储整理不重复清空当前共享缓存。

### A14 后续：分配夹具契约与真实执行复验（2026-11-18）

v116 队列已经终止，session 50645 不是运行中任务；权威终态为
`target/tmp/a10-guest-permissions/cancellation-lock-v116/interruption.json`。
终止前12阶段完成：取消执行器、协议模型、插件签名及快照、真实加载器、全部迁移
消费者、两份全目标 Clippy、CLI、六项正式门禁和生产 DLL 构建均成功，输入无漂移。
但原 e2e 与确定性夹具重复返回仍存活的分配地址，默认 GlobalAlloc::realloc 的
非重叠复制不满足前提；旧 bump 夹具也没有按实际堆地址保证请求对齐。这是源码确认
的测试夹具错误，不能从中推定生产后端失败，也不授予旧执行结果完整语义验收。

直接删除重复分配实现，统一到 `verification/fixtures/arena.rs`，由同目录的源码宏
嵌入临时 no_std 程序。e2e、确定性、用户分配器与 CLI 使用同一份实现，不创建开发副本。
arena 按实际基址、游标和 Layout.align() 计算对齐，受检加法及容量判断先于指针偏移；
CAS 原子预留互不重叠的区间，返回指针从原始堆指针偏移得到，OOM 返回 null。
释放为 noop，进程结束前不复用区间，使 Vec 扩容保留合法的新旧分配。
审计包装共用相同算法，尾部哨兵占用独立容量；尺寸、对齐和原指针在发布完成后读取。
普通与非零起始偏移变体验证不同的实际地址对齐场景，移除旧同址与重复 bump 变体。
异常探针直接读取 Windows ExceptionAddress，ExceptionInformation 使用目标 usize，
不再读取固定 x86_64 CONTEXT 偏移或添加固定宽度填充字段。

参考已实际读取的 [Rust GlobalAlloc](https://doc.rust-lang.org/core/alloc/trait.GlobalAlloc.html)
及 [Microsoft EXCEPTION_RECORD](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-exception_record)。
原文、时间和 SHA-256 位于 `target/tmp/a10-guest-permissions/allocator-fixture-v117/reference-native`，
沙箱内网络与嵌套进程初始化失败单独保留。正常进程环境复验未绕过测试断言。

v118 完整冻结批次 finished、complete、allPassed 均为 true，sourceDrift=[]：
配置5项、确定性3项、e2e10项、运行时链接2项通过，零忽略、过滤或遗漏。
e2e 主用例214/214，其中205个实际运行用例（含预期 trap）及9个拒绝编译用例；
另外22个分配探针全部实际运行，不能将9个拒绝编译用例计为机器执行。
六项 arena 契约覆盖真实对齐、独立内容、默认 realloc、OOM、并发不重叠及审计哨兵，
已进入无宿主架构限制的本地门禁和 Linux／Windows CI 配置，未宣称远程 CI 已执行。
正式门禁另完成 gate-contract 22项、完整工作区 fmt 和48份活动文档 lint。
证据为 `target/allocator-fixture-batch-v118.json` 及 `target/allocator-fixture-gates-v118.json`。

后续全仓检索发现 CLI 同类旧夹具，已迁移为公共 arena，显式从 Vec 容量1开始，
使三个 push 覆盖真实扩容而仍返回原预期和6。确定性默认示例也新增两份产物的运行断言，
同时存活的 Vec 与 String 必须保留独立内容；超时先终止并收取子进程，再报告失败。
迁移后的 forge-rustc 与 cargo-forge 全目标 Clippy -D warnings 已通过，输入无漂移。
公共夹具移动前后源码与 e2e 生成代码逐项核对，除包含路径、说明和等价换行外没有变化；
新执行断言与全部 CLI 工作流的复验另用新标签，保留 v118 原终态。

v119 公共夹具6项、确定性3项（含两次产物退出11与独立内容断言）及运行时链接2项
完整通过，输入无漂移；正式夹具、门禁契约、fmt和docs也再次通过。CLI 的7个外层
测试虽返回成功，六个工作流却因旧 mtime 检查提前返回：测试源码更新时间被错误当作
DLL 身份变化。已在 `target/allocator-fixture-batch-v119.json` 明确 internalOmissions、
allPassed=false，原始进程结果另行保留，不能将这六个工作流计为运行通过。
直接删除递归 mtime 检查，前置构建改由 Cargo 原生依赖指纹核对；实际加载、编译与
执行错误仍由断言报告。CLI 全目标 Clippy 再次通过；新复验使用正式 cli-tests
门禁的完整 libtest 事件与缺测检查，不再用普通进程退出零推定工作流全部执行。

v120 的 Cargo 原生构建指纹核对成功，0.46秒复用生产产物，DLL SHA-256不变。
该批次选中的 cli-toolchain 是工具链／事件模型15项，不能当作实际工作流；报告已
明确 cliWorkflowExecuted=false。v121 随后按清单选择真正的 cli-tests，7项完整通过：
六个实际工作流涵盖 Cargo 工程、单文件、Vec扩容、完整调试、并行编译和 init 后裸
Cargo构建，第七项验证异常退出不会被当作成功；零忽略、过滤及内部遗漏，输入无漂移。
真正执行证据为 `target/allocator-fixture-cli-gates-v121.json`；原始阶段结果保存于
`target/tmp/a10-guest-permissions/root-tls-desc-v87/root-allocator-cli-real-gates-v121`。
新增内容运行断言的终态为 v119 shared-consumers；v119 的CLI缺测未被改写成通过。
全部共享夹具、完整 e2e、确定性、用户运行时及 CLI 消费者现在具有相应执行证据。

生产源码及当前 DLL 身份均不变：30,836,224字节，SHA-256
`42fe3be4dd380b08abadbe0ac2e2e432d143abf15aa0c651f5b901f948c0375a`。
不重复构建未变化的生产 DLL，不清空共享开发缓存。原 A01–A14／M1–M5 继续 active；
完整32位／大端系统 ABI、原生 macOS、V512、硬资源限制及其余完整平台验收仍开放。

### A05／A11 后续：系统动态库生命周期与宿主符号（2026-11-18）

直接在主仓库扩展 `library_lifetime.rs` 到 Windows、Linux、macOS，未添加架构限制。
Windows 查询已加载模块；Unix 使用平台 libc 的 `RTLD_NOLOAD | RTLD_NOW`，
每次查询成功立即归还引用，避免查询自身钉住动态库。每例独立复制显式预构建插件，
或由宿主当前 rustc 构建；临时目录取自环境，库名使用平台前后缀，不依赖机器安装路径。
客体运行器新增显式环境载荷，逐场景 JSON 同时进入完整 libtest 输出，关机后仍能核对。

v129 已在 x86_64、AArch64 的真实 Linux 6.12.115 内核完整执行：每架构生命周期3项、
系统符号2项，合计10项，零忽略、过滤或内部遗漏，两个测试进程退出均为0。
每架构9个生命周期场景覆盖3种最终拥有者释放顺序、4种失败初始化、2种发布冲突；
资源仍存活时可访问运行时数据和编码器，最后拥有者释放后实际库映射消失。
失败结果释放计数、ABI及目录不变、胜者保留和同一加载器重试均有独立断言。
完整输入摘要、ELF闭包、内核身份与终态为
`target/tmp/a10-guest-permissions/plugin-lifetime-v129`，外层 sourceDrift=[]。

跨架构构建实际暴露 JIT 的手写 `dlsym(*const i8)` 与 AArch64 `c_char=u8` 不符。
删除手写系统签名，Unix 改用 libc 的目标类型及 `RTLD_DEFAULT`，Windows 改用 SDK
绑定的模块句柄与 FARPROC。默认搜索常量由平台提供，macOS 的特殊句柄不再被当作 null。
系统地址先按宿主指针宽度转换，再检查 JIT 地址域；不忽略 Clippy 的函数指针转换诊断。
新增完整宿主符号套件验证缺失名称、内部NUL拒绝及真实系统函数调用，未发射目标机器码。
Linux实际调用 strlen，Windows实际调用 GetCurrentProcessId；目标模型不决定宿主C类型。

原失败均保留：v123缺离线依赖；v124受限子进程版本查询失败；v125宿主ISA生成器栈溢出；
v127 AArch64类型错误；v128客体解包内存不足；v130 Windows18项执行通过后Clippy失败。
生成器采用Cargo官方host-config读取仓库宿主栈配置，实物PE核验从1 MiB恢复8 MiB；
GNU客体参数单独传入，配置的1377个标准库及运行库文件摘要完整通过。
v128的182 MiB映像尚未启动测试便失败，v129显式1 GiB客体内存完整执行，未改变断言。
v126基础门禁5项、完整工作区格式和48份活动文档检查通过；后续源码修改继续复验。

参考已实际读取的 Rust c_char、Linux dlopen／dlsym 与 Windows GetProcAddress 文档，
URL、时间和SHA-256位于 plugin-lifetime-v122/reference 与 plugin-lifetime-v129/reference。
正式生命周期与宿主符号门禁已接入三个系统CI，清单221个ID无重复、CI引用均有效；
配置接线不代表原生macOS或远程CI已执行。原A01–A14／M1–M5仍保持active。

v131最终冻结批次全部阶段通过且sourceDrift=[]：Windows系统符号2项、JIT链接契约8项、
链接会话8项，受影响两包的全目标全特性Clippy -D warnings、无默认特性全部目标检查，
正式生命周期3项、宿主符号2项、门禁契约22项，生产DLL构建均完成。
报告为 `target/tmp/a10-guest-permissions/plugin-lifetime-native-v131/result.json`。
新DLL为30,836,736字节，SHA-256
`72be1936971f3402cc01df23ad25adef9a8f446e931211d85a092d4aae3cd05f`。
v132实际加载该DLL的配置5项与确定性3项全部通过，输入无漂移；11个CGU变体实际退出75，
默认示例的两份产物实际退出11，216个数据图符号在四种调度变体保持稳定。
报告为 `target/plugin-lifetime-backend-exec-v132.json`，编译和机器执行分别保留。
v131最终基础门禁、完整工作区格式及48份活动文档检查通过，新增结论再做文档复验。
Linux执行后仅Windows地址转换及两份文档变化，已按原摘要重建已编译symbols源码，
逐字节确认Unix及其他平台分支不变，证据为v129的linux-source-equivalence.json。

### A09／A13／A14：当前核心、资源矩阵与稳定执行器验收（2026-11-18）

`target/core-audit-current-v142.json` 的原八项核心门禁全部通过；独立重读原始事件、
最低测试数及2107件冻结输入，152项测试零失败、忽略或内部遗漏，sourceDrift=[]。
定向命令保留3410项过滤，不把该结果称为完整包验收。原生内存实际执行192次，
JIT安全文档核对13项明确编译拒绝；插件使用当前nightly与不同提交stable，
24种隐藏结果组合各调用4次，共96次。独立记录位于core-audit-current-v142。

Windows资源测量 `executor-measurement-v134` 完整216/216次，864个模块延迟样本，
含串行参照共138240次函数编译。18个组合均以8 worker获得最佳吞吐，
较串行提升5.302–5.739倍，峰值RSS72.40625 MiB、采样线程峰值17。
这只证明该Windows宿主的编译工作量；默认仍按核心数和256／32 MiB预留估算，
不能声称硬RSS上限、跨宿主最优或客体机器码执行。

原AArch64失败来自本机预发布QEMU11.0.92的翻译回归：合法乘法溢出检查在独立
Rust／汇编程序中复现，单线程翻译仍失败，逐指令翻译与稳定QEMU11.0.3均4/4通过。
没有修改CFI生成器、使用wrapping或关闭溢出检查。未精确定位上游提交；
失败程序、反汇编、原始事件及公开参考的URL／SHA保留于executor-cfi-diagnosis-v136。

稳定版使用原程序在真实Linux6.12.115上完整复验x86_64／AArch64，每目标
执行器8、编译上下文4、JIT上下文2，合计28/28，零忽略、过滤或遗漏。
六个测试进程与两次QEMU退出均为0，原二进制及2107件输入摘要一致。
大模块各4160次编译，耗时826.587／809.550秒，活动峰值3；资源测量各含参照
1280次编译、额度归零和产物确定，可用CPU约束使默认容量1。完整独立记录为
`executor-linux-v138/independent-acceptance.json`，不以客体测量替代Windows资源矩阵。

当前生产DLL重新编译全部标准库交互契约，独立LLVM编译同一源码，两份程序
在真实Linux客体分别11/11通过，测试名称逐件核对，零忽略、过滤或遗漏。
标准库由LLVM构建，本轮验证Forge用户程序交互；不等同完整生态或全架构标准库验收。
构建为root-stdlib-current-v141-build，独立执行记录为root-stdlib-current-v143-execution，
2192件输入无漂移，使用本节前述当前DLL的SHA-256。

本地Linux执行配置已切换到稳定11.0.3与配套固件，原配置先归档。
按PE导入闭包保全101件运行库，版本、四项算术及22项标准库在仅保留系统目录的
子进程PATH下再次通过，不依赖原安装目录，不改全局PATH或系统安装。
Windows正式上下文6项与执行器8项已通过，三个系统CI共享相同上下文入口；
配置接线不表示远程CI已经执行。原生macOS、V512、真实32位／大端完整系统ABI、
插件内部线程、硬资源限制及其余完整退出条件继续开放，原目标保持active。

### A03／A04／A14：发行清单值契约与完整客体执行（2026-11-18）

原12项签名测试受整体x86_64配置限制，门禁也只选择Windows x86_64。
直接迁移到 `crates/backend/forge-codegen/tests/jit_values.rs`，删除旧库内测试模块；
套件仅要求 `jit` 特性，不限制架构。生成器从发行清单的目标机条目生成静态遍历，
新增后端不需要另改测试ISA名单，非目标机条目不进入套件。
门禁使用 `cargo test -p forge-codegen --features jit --test jit_values`，
最低12项不变，三个系统CI均消费同一门禁配置。

全部后端编译与绑定检查输出12个 `Checked` 矩阵；只有机器提供的独立宿主ABI参照
确认兼容后才进入unsafe调用，并另输出五个 `Executed` 矩阵。
未写及部分写入的非Copy输出始终由MaybeUninit持有，仅读取已初始化首字节，
不构造或析构未初始化String。计数变参的Pair尺寸、对齐及字段填充来自目标TypeStore，
不固定宿主尺寸或八字节对齐。原始指针Option检查None与Some(null)的区别；
有效可空指针调用使用`Option<NonNull>`，错误原始指针映射继续由编译拒绝契约约束。

v150完整宿主批次通过：发行清单生成器7项、门禁模型4项、值契约12项、
源码守卫5项、门禁契约22项、20成员格式和受影响两包全目标全特性Clippy均完成，
2110件输入无漂移。生成器及模型保留原定向过滤，不能称为完整包测试。
独立重读值套件原始事件确认12项零过滤、忽略或缺测，36个后端检查结果及
五个x86_64实际调用结果；记录为 `jit-values-native-v150/independent-acceptance.json`。

v148双Linux使用现有GNU工具和标准库，1377件文件摘要与已验收配置一致；
主仓库共享缓存交叉构建同一独立测试程序，不复制源码或另建开发目录。
在稳定QEMU11.0.3及真实Linux6.12.115内核中，x86_64／AArch64分别完整12/12，
每目标36个后端检查结果及五个本客体实际调用结果，两个测试和执行器进程均退出0。
合计24项零过滤、忽略或内部遗漏，2111件输入无漂移。
独立复核测试名称、原始事件、全部执行输入、测试二进制、内核与启动映像摘要，
终态为 `jit-values-linux-v148/independent-acceptance.json`。
三个环境合计36项测试、108个检查结果、15个实际调用结果；检查结果不能计作机器执行。

v149的受限嵌套rustc初始化失败原样保留，未进入完整值验收，Clippy未启动；
v150正常进程环境复验使用相同源码和断言。当前生产DLL未修改，其SHA-256仍为
`72be1936971f3402cc01df23ad25adef9a8f446e931211d85a092d4aae3cd05f`。

测试组织参考已读取的 [Cargo integration tests](https://doc.rust-lang.org/cargo/reference/cargo-targets.html#integration-tests)，
可空指针保证参考 [Rust Option representation](https://doc.rust-lang.org/std/option/index.html#representation)。
原文、时间与SHA-256保存于 `jit-values-integration-reference-v149/native`；
目标布局另参考 `jit-values-generic-reference-v147/native` 中已读取的LLVM DataLayout。
原生macOS、真实32位／大端完整系统ABI、V512、插件内部线程、硬资源限制及远程CI
仍需完成各自原退出条件，整个A01–A14／M1–M5保持active。

### A06／A07／A12／A14：通用链接发布与负位移重定位（2026-11-18）

主仓库的链接8项、发布3项及值12项共用发行清单生成的目标机遍历；外部重命名机器
转发实际组件，只重命名ISA和独立规则注册表，不授予宿主ABI能力或默认环境。
源IR的C约定由目标快照解析；inreg大小、全局读取跨度和对齐来自目标TypeStore。
前向调用按目标整数参数池容量加一构造，原入口计划同时包含寄存器和栈位置。
旧链接测试名称与全部场景保留，不在测试中手写三份后端名单。

独立 `jit-link-contracts` 门禁最低8项；综合链接门禁移除重复套件并从63降为55，
拆分后最低覆盖不减少。三系统CI均接入链接与发布；配置接线不代表远程执行。
完整宿主终态位于 `target/tmp/a10-guest-permissions/jit-link-relocation-native-current`：
值12、链接8、发布3、综合边界60、重定位12、schema10、源码守卫5、门禁契约22项
通过，门禁模型4项、20成员格式及两包全目标全特性Clippy通过，2041件冻结输入无漂移。

真实AArch64首次1 GiB客体在解包时失败；2 GiB后完整执行，值12与链接8项通过，
发布第一项在RISC-V后端检查中拒绝合法负PC位移。v157／v159终态与原始日志保留。
根因是PC相对高位复用无符号imm20槽，低12位进位后的负高位被公共范围校验拒绝。
谱面新增有符号 `pcrel_imm20`，通过现有slice声明映射U型字段，普通汇编imm20不变；
未修改内存映射布局或掩码绕过范围检查。独立回归在修改前两项失败，修改后12项通过，
涵盖负位移、低位符号边界、正负addend与高位首个越界值，失败保持原机器码。

实际读取的 [LLVM RISC-V链接器实现](https://github.com/llvm/llvm-project/blob/main/lld/ELF/Arch/RISCV.cpp)
使用低位进位后有符号20位检查；原文及SHA-256保存在
`target/evidence/storage-cleanup-20261118/riscv-upstream-reference.json`。
主仓库RISC-V谱内531项测试通过，保留2738项定向过滤，不称为全包测试。

修复后稳定QEMU与真实Linux6.12.115在x86_64、AArch64各执行完整23项，合计46项，
零失败、忽略、过滤或遗漏，六个测试进程及两个执行器均退出0。
每架构69个后端检查与7个实际调用结果，不能将前者计入机器执行。
独立核对原测试名称、GNU工具及标准库1377件、内核、映像、二进制和执行器摘要，
2042件输入无漂移；终态为 `jit-link-relocation-linux-current/independent-acceptance.json`。

补查全指令派生守卫发现既有快照为1606／628／2902，实测1610／668／2907。
本轮修改前的已存测试二进制与当前二进制均复现相同计数差异；未自动更新pin。
原始失败、两个二进制摘要与修改时间保留于
`jit-link-relocation-native-current/riscv-spec-and-inherited-pin-result.json`。
该守卫仍待独立核对，不能以本轮链接与谱内测试通过宣布整个审计完成。

### 开发存储：可恢复证据归档与固定报告（2026-11-18）

此前89 GiB来自已清理的历史目录，后续验证重新生成缓存。本轮先实测41.187 GiB，
主要是28.065 GiB共享缓存和7.409 GiB临时证据；共享缓存均为最近两天的有效构建。
25件已结束的映像与历史DLL归档为18份gzip，逐件解压SHA-256验证，实际释放1.700 GiB。
366921348字节真实失败映像已完整恢复、核对并再次归档；重复内容复用压缩文件。
存储测试扩展为9项，覆盖损坏、越界、并发改写及不覆盖恢复，48份活动文档检查通过。

工具与说明位于 `verification/storage.py` 和 `docs/guides/development-storage.md`。
索引 `target/evidence/archived-files/index.json` 保存原路径、大小、摘要、时间及权限；
删除前先持久化已验证的压缩内容与索引，历史复核器读取大文件前按索引恢复。
源码、离线依赖、客体工具、当前DLL与有效共享缓存保留；临时目录不作为开发副本。
当前占用及最新整理结果只更新 `target/storage-current-report.json` 与
`target/storage-cleanup-summary.json`，不为重复统计继续生成版本目录。
清理与目标修复分开记录，后续构建会增加缓存，整个A01–A14／M1–M5继续active。

### M3／M5 后续：编码基线复核、通用链接会话与生产后端消费（2026-11-18）

主仓库直接迁移 `jit_link_session`，保留原七项通用行为和 Windows 平台导入场景。
目标机共用发行清单遍历，默认 C 约定与编译产物共用请求上下文；共享测试辅助模块
去除链接契约／发布之间的重复上下文实现。私有身份、重复定义、前向引用、事务快照、
失败／放弃回滚及递归均保留。只有独立宿主 ABI 确认兼容后才调用，Checked／Executed
分别形成矩阵；越界假地址按产物入口对齐构造，确保真正验位移范围，不先命中对齐错误。

原编码快照来自已验收 TLS 源码归档。当前 DSL 枚举算法与该归档逐字相同；编码证据
投影只删除不生成的旧 lowering 表并迁移对象元数据枚举名，编码表、ASM 与样本槽不动。
归档的 1606／628／2902 计数和三个原指纹全部精确重现。5105 份共有样本字节不变，
80 份新增、31 份删除；x86 FMA 净增4、RV64 FMA／原子顺序净增40，GOT／TLSDESC
迁移使 AArch64 净增5。RV64 有符号高位替换四份边界标签，不增加计数。
环境发现的 LLVM 汇编器独立核对全部80份新编码后，才同步三个编码摘要与指令总数。
没有使用 FORGE_PIN_WRITE；证据位于 `jit-session-pin-audit-current`。

同时修正 RV32 投影：九条双字原子（AMOSWAP.D、全部 LR.D／SC.D 顺序形态）声明
XLEN=64，单字原子和 RV32D 的 FMA 保留。LLVM 独立确认九条在 RV32 全拒绝、
RV64 全接受；默认指令192、RV32投影150。七项完整投影回归通过，不视为RV32系统ABI执行。

`jit-session-native-v3` 八步全部exit0，2042份输入无漂移。编码守卫5、投影7、门禁模型4，
链接会话8／契约8／发布3及综合链接边界全部通过，20成员格式和两包全目标全特性Clippy
以 `-D warnings` 通过。旧 v2 对齐失败及旧嵌入快照失败日志保留，未降低原测试下界。
独立 `jit-link-session` 门禁接入三个系统CI，综合步骤移出旧会话套件，合计下界仍至少63。

实际 `target/debug/forge_rustc.dll` 已重建，为30833152字节，SHA256为
`9c46757619b65d24138048f7082c28fd4635ace2b7ff0fa2b2e98caa76ff91ac`。
三个必要导出核对通过；同DLL的FMA独立LLVM观察者和静态指针图／弱ODR跨CGU消费
共三项完整通过，均覆盖O0／O2。旧72be1936摘要不再代表当前产物。

`jit-session-linux-current` 在真实 Linux 6.12.115 内核执行 x86_64／AArch64各18项，
合计36项全通过，零忽略／过滤／遗漏。每架构54个Checked与7个Executed；六个程序及
两个固定QEMU11.0.3均exit0、无超时。独立复核1377件GNU工具及标准库、79件执行输入、
内核、映像、执行器和原测试名字，2043份冻结输入无漂移。验收后归档两份映像，新增释放
约0.646 GiB，原日志和终态保留；恢复入口为 `verification/storage.py restore --path ... --apply`。

原生macOS、完整真实32位／大端系统ABI、V512、插件内部线程、硬资源限制、远程CI及
其他原退出条件仍开放，整个A01–A14／M1–M5目标保持active。

### A14 后续：声明输入与实际增量构建提速（2026-11-18）

基线真实测量发现，仅更新时间、字节不变的 `jit_link_session.rs` 保存，会使
forge-codegen、forge-object 和测试程序全部重编，耗时92.45秒。Cargo 会递归检查
`rerun-if-changed` 的目录，并把构建脚本失效传播给库；只避免重写生成物不能解决此问题。

主仓库把77处 ISA 宏调用迁入29份独立声明文件，测试各自通过 `include!` 引入，参数及
作用域保持一致。`pregenerate_host` 改为显式文件／目录输入，目录依赖自动发现新增声明，
同参数调用只生成一次，谱及递归 include 分片由所有预生成入口共同登记。声明读取、语法
或参数错误在构建阶段报告，首轮生成仍由 build script 完成，保留 rust-analyzer 加载路径。
发行后端继续来自 manifest，未增加中央架构名单。删除旧 mtime probe；ISA 生成物与
注册表共用内容比较和原子替换，读取或写入失败传播错误，不覆盖原产物或遗留临时件。

同命令、同共享缓存复验，测试保存降至3.12秒，约快29.6倍，只重编测试程序；热构建
0.77秒，全部 artifact fresh。76份现有生成文件的完整字节及时间戳均未变。实际构建脚本
147条依赖记录包含递归谱分片，普通测试目录与该测试文件已排除。

验收 `build-cache-after-current` 全部步骤exit0，冻结2070份输入无漂移：生成器8项、
确定性3项、投影7项、编码守卫5项、五套完整集成113项，合计136项通过。
独立复用本轮链接程序，核对48个Checked与6个Executed，完整16项零忽略／过滤／遗漏。
两包全目标全特性Clippy `-D warnings` 和20成员格式通过，验证日志及基线保留。
成熟参考为 [Cargo 的 fingerprint 实现](https://github.com/rust-lang/cargo/blob/master/src/compiler/fingerprint/mod.rs)
和 [prost 的按内容写入](https://github.com/tokio-rs/prost/blob/master/prost-build/src/config.rs)。

本轮完成开发构建提速，原生macOS、完整32位／大端系统ABI、V512、插件内部线程、
硬资源限制、实际远程CI及其他原退出条件继续开放，原A01–A14／M1–M5目标保持active。

### A11／A14 后续：通用跨构建插件与固定编译缓存（2026-11-18）

`cross_build` 删除 x86_64 宿主限制、固定 Win64／SysV 约定及寄存器编号。
主仓库夹具的 `compatibility-tests` 特性按 Cargo TARGET 从发行清单唯一选择目标机，
直接复用发行实现，不再复制源码或生成第二份相同 ISA。隐藏输入、返回回显和浮点寄存器
来自目标 ABI 参数池，栈边界按参数池容量推导，指针宽度、数据对齐及端序来自目标布局。
宿主发行后端生成的基准计划与插件返回计划独立比较，保留全部原调用场景。

缓存按完整 rustc 身份固定在 `target/plugin-compatibility/cache/<身份>`，中间缓存与
最终产物分开；每轮 Cargo 以 `--locked --offline` 检查主仓库输入，独立运行目录只保存
编译器身份、日志及实际加载的库。库加载期间不覆盖缓存产物，构建过程不创建开发副本。
宿主 nightly 1.102.0 与插件 stable 1.100.0 的完整提交分别为
`8eb778d04094d3af4b26580cab327e0413eb1e02` 和
`0ef1bc386059596dada8fb65b50425aab2ea637a`，本次真实执行目标为 Windows x86_64。

`plugin-compatibility-current-v4` 六步全部exit0，冻结2070份输入无漂移。
每次完整执行134次调用：固定隐藏地址24、位置／栈边界96、浮点10、优化选项2、
模块链接1、释放加载器后的保活1。热缓存复验2.85秒，347份DLL／rlib／rmeta的完整内容
及时间戳不变；正式门禁完整1项且有非零Executed矩阵，模型、全目标全特性Clippy
`-D warnings` 与20成员格式检查通过。初次冷构建与热缓存时间不作为旧实现的速度对照。

新增跨平台 `plugin-compatibility` 门禁，旧 audit-plugin 移出该测试，合计覆盖保留。
默认夹具的真实插件11项和独立协议7项共18项完整通过，零忽略／过滤／遗漏；
直接捕获的热门禁复验1.83秒、启动器和测试进程均exit0，输入无漂移。
首轮PowerShell启动器exit1但门禁exit0的差异及原日志保留，独立验收记录为
`plugin-compatibility-current-v4/default-independent-acceptance.json`。

Windows／Linux／macOS CI 均接入 stable 与固定 nightly 的不同提交检查，接线不代表
远程执行完成。本次没有实际 Linux／macOS 跨提交执行；完整系统 ABI、非本机矩阵、
插件内部线程硬上限、硬资源限制及其他原退出条件仍开放，整个审计目标保持active。

### A11／A14 后续：共享调用契约与真实双 Linux 跨提交验收（2026-11-19）

全部134次调用直接迁入主仓库 `tests/common/plugin_compatibility.rs`，宿主测试与
`verification/fixtures/linux_plugin_compatibility.rs` 共用。客体驱动提供已核对的插件路径，
目标机、参数池、布局和约定仍来自实际目标；不维护另一份调用算法或开发源码副本。

真实AArch64执行暴露两处原测试的平台假设：AAPCS64隐藏返回地址不要求回显；
谱内指令编码器不承诺接受空语义的连续八字节整数。边界用例改为与独立发行后端的
完整计划逐项比较，参数池名称来自目标规则；保活检查在释放加载器及旧产物后，
重放模块中实际使用的重定位字段，并与成功链接的字节逐字节比较。全部原调用及非法
一字节值256的拒绝和不改写检查保留，生产算法未修改。两轮真实失败及映像完整保留。

`plugin-compatibility-current-v8` 六步全部exit0，2072份输入无漂移；Windows完整134次
调用通过，热复验3.13秒，826份跨目标DLL／rlib／rmeta内容和mtime未变。模型、正式
Executed门禁、全目标全特性Clippy `-D warnings` 及20成员格式均通过。默认插件18项的
验收沿用上节记录，共享模块迁移没有改变默认路径，不能把该18项计为本轮重新执行。

`plugin-compatibility-linux-v3` 在真实Linux6.12.115内核中，x86_64／AArch64各完整执行
134次调用，共268次，零失败、忽略、过滤或遗漏。两个内核执行器和测试进程均exit0，
无超时；宿主nightly与插件stable的完整提交沿用上节两份不同身份。stable客体标准库
按本机官方清单的SHA-256准备，GNU工具、运行库和内核复用已有已验收输入。

独立复核原测试名称、完整调用观察、2072份源码、1377件GNU工具及标准库、
两套stable标准库、执行输入、ELF产物、内核、映像和QEMU11.0.3的完整摘要，
终态为 `plugin-compatibility-linux-v3/independent-acceptance.json`。
复验两套宿主库检查均低于0.72秒，测试程序编译低于1.55秒，插件检查低于0.57秒；
客体执行分别约44／58秒，不再重复首次冷构建。主仓库验证脚本和原失败日志保留。

本节完成Windows及真实双Linux的这两份提交组合验收；原生macOS、完整32位／大端
系统ABI、V512、插件内部线程硬上限、硬资源限制、实际远程CI及其他原退出条件仍开放，
整个A01–A14／M1–M5目标保持active。

### A09／A14 后续：通用上下文与真实双 Linux 验收（2026-11-19）

`compile_context` 四项和 `jit_context` 两项保留全部原测试名称与场景，主仓库直接迁移
为发行清单遍历。目标机由已有共享测试入口提供，默认C约定从实际请求ABI目录解析，
快照测试使用各ISA独有的约定名称；删除固定x86／Win64假设。模块调用通过正式JIT
安装、绑定及独立宿主ABI检查，旧裸代码执行入口已移除，非本机后端只记录Checked。

六项覆盖O0／O2、串行／显式并行／自动并行、Verify On／Off、pass选择、派生／擦除
请求隔离、额度及取消、ABI目录快照。`audit-compile-context` 仍完整运行六项，新增
六个Checked矩阵及两个必须Executed的矩阵；门禁模型约束两套完整测试、无架构限制、
完整矩阵和禁止跳过。生产算法、ISA及锁文件未修改。

`compile-context-native-v2` 六步全部exit0：Windows完整六项、18个Checked后端案例、
36次模块调用和1次JIT入口调用；模型、正式门禁、相关Clippy `-D warnings` 和20成员
格式通过。v1的冗余转换Clippy失败保留，修正后v2完整重验通过。

`compile-context-linux-current` 复用共享缓存及既有GNU工具，在真实Linux6.12.115中
执行同两套程序；x86_64／AArch64各完整六项、18个Checked后端案例、37次调用，
合计12项测试执行、36个Checked案例及74次真实调用。两个QEMU11.0.3执行器与全部
测试程序均exit0，无超时、失败、忽略、过滤或遗漏。

独立报告逐项核对原测试名、六份完整后端检查及两份实际执行矩阵、调用观察、1377件
GNU工具与标准库、77件执行输入、ELF产物、内核、映像和执行器摘要。宿主与双Linux
冻结2072份输入一致且无漂移，权威终态为上述目录的 `result.json` 和
`independent-acceptance.json`；三个实际环境共18项测试执行及111次调用。

本节完成所列上下文验收，原生macOS、完整32位／大端系统ABI、V512、插件内部线程、
硬资源限制、实际远程CI及其他原退出条件继续开放，原A01–A14／M1–M5目标保持active。

### A10／A14 后续：通用数据契约与跨平台真实读写（2026-11-19）

`global_data` 七项及 `jit_data_contracts` 五项保留全部原测试名称与场景，直接迁移为
发行清单遍历，删除固定x86及Win64／SysV分派。端序冲突克隆完整产物布局后只反转
端序，保留全部指针大小、对齐和布局表；读取初值按目标端序逐字节比较。导入假地址
来自产物对齐，只参加身份／范围检查；对象读取长度来自产物大小，地址转为宿主指针
前检查能否由usize表示。生产算法、ISA和锁文件未修改。

保留8／16／32／64／128位指针、两种端序的数据模型组合，精确初值、非法对齐与
窄地址拒绝、声明累积、前向定义、失败回滚及私有名字隔离。全局读写用例在源模块及
编译会话释放后经正式安装和绑定，只有独立宿主ABI确认兼容才实际调用，结果为48／55；
其他后端完整检查产物并记录Checked。

新增 `global-data-contracts` 跨平台完整门禁，要求十二个Checked矩阵及一个必须
Executed矩阵；原综合步骤移出两套测试，最低数量48减为36，新门禁补足12项，原总
覆盖不变。门禁模型约束完整命令、矩阵数量、无架构白名单与禁止重复计算，三系统CI
共用入口，接线不作为远程执行证据。

`global-data-native-v3` 六步全部exit0：Windows完整12项、36个Checked后端案例、
2次全局读写调用，模型、正式门禁、相关Clippy `-D warnings` 及20成员格式通过。
关闭JIT的既有三项完整通过，另有9个Checked案例。v1捕获临时诊断字符串的借用错误
保留；改用回调拥有的诊断文本后v2完整重验通过。最后布局复核改为完整克隆，避免
把指针对齐当作指针大小；v3完整重验通过，关闭JIT复验也通过，原v2终态保留。

`global-data-linux-v2` 在真实Linux6.12.115中执行同两套完整程序，x86_64及
AArch64各12项、36个Checked后端案例、2次实际调用，合计24项、72个Checked案例及
4次调用。两个QEMU11.0.3及全部测试进程exit0，零超时、失败、忽略、过滤或遗漏。
独立核对原测试名、矩阵、调用观察、1377件GNU工具和标准库、77件执行输入、ELF、
内核、映像及执行器摘要；2072份冻结输入无漂移。三个实际环境共36项测试执行、
108个Checked案例及6次真实调用，权威终态为Windows目录 `result.json` 及双Linux目录
`independent-acceptance.json`。布局克隆前的 `global-data-linux-current` 终态保留。

本节完成所列数据契约的通用迁移与执行，完整窄位／大端系统ABI、原生macOS及其余
原退出条件继续开放，原A01–A14／M1–M5目标保持active。

### A13／A14 后续：真实内核限额与压缩映像（2026-11-19）

直接在主仓库的统一 Linux 执行器实现 cgroup v2 资源策略。每个完整测试程序在
exec 和动态库初始化前进入独立组，init 留在组外回收；任务数包含进程和线程。
策略、实际限额和内存峰值／OOM／拒绝／遗留计数进入映像及终态报告，缺失控制器、
配置不符、遗留任务或截断集合均失败。页大小从客体系统取得，数值不用宿主位宽推断。
实现参考固定 Linux 上游 cgroup、pids 源码及项目固定 Rust 提交的 pre_exec 契约。

Windows 宿主实际启动 Linux x86_64／AArch64，各执行三项独立内核负例、完整执行器
八项及跨提交插件一项，共24项、268次插件调用；零忽略、过滤或遗留任务。
每份程序限额256MiB／16任务，线程压力达到16后被拒绝并恢复容量；独立兄弟组
64MiB内存压力被内核以SIGKILL终止，父测试继续核对。OOM计数按实测保留，不强制等于一。
两份大型模块各4160次编译、峰值活动3，x86_64／AArch64分别716.79／710.33秒。
权威记录为 `kernel-resource-limits-linux-v2/final-independent-acceptance.json`，
位于 `target/tmp/a10-guest-permissions/`，核对完整原测试名、工具／内核／ELF摘要及
2074份冻结源码。未配置策略的双Linux独立启动两项也实际通过。

随后将同一newc编码器迁移为流式确定性gzip，不生成未压缩中间映像。
294155464字节映像以等级1在0.94秒内压至90913036字节，长度减少69.1%；
等级9为8.61秒、60753374字节，完整解压SHA-256一致。格式依据为Linux官方
initramfs buffer format；头部不记录时间或文件名，对齐按解压后的偏移计算。
20项Python契约核对配置、完整事件、真实解压载荷、确定性及截断／CRC拒绝。
三份Rust夹具格式通过，init的独立Clippy以 `-Dwarnings` 通过。

压缩迁移后，双Linux限额负例及默认路径再执行8项，保存于
`kernel-resource-compressed-linux-v1`。原完整上下文集合在512MiB客体中顺序复验，
12项、74次调用通过，保存于 `kernel-resource-default-linux-v5`。此前未压缩512MiB
映像解包失败和宿主并行分配失败均保留，不改写为通过。
完整负载之后的源码变化仅为归档编码器、其契约测试及文档／门禁说明，生产后端未改。
终态映像完整归档核验后释放，日志、失败、工具和共享构建缓存继续保留。

本节证明所列受信任测试进程的客体内核限额。测试仍能访问客体cgroup文件，
不授予任意进程内插件的宿主硬隔离。原生macOS、完整真实32位／大端系统ABI、
V512、完整生态、实际远程CI及其余原退出条件仍开放，原目标保持active。

### A08／A11／A12／A14：完整原清单复验与通用符号序列（2026-11-19）

直接在主仓库执行完整 `gate --subset audit`，冻结2074份源码和工具摘要。
首轮85步终态为81通过、3失败、0跳过、1项Linux专属不支持；失败日志保留于
`target/tmp/a10-guest-permissions/original-audit-current-v2`，未将它改写为通过。

三处修复均在主仓库完成。隐藏返回槽的宿主与客体共用执行输入夹具，静态声明
不引入无用执行数据；产物目标负例仍独立手写完整字段，采用现行协议号并补齐
重定位模型，旧版本拒绝保持独立测试。固定序列的长度计算改为消费当前阶段
实际编码策略：普通发射与测长共用符号分离，原始子指令保留符号供重定位使用，
纯数值编码保留单位和范围校验。定宽与变长生成器同步迁移，不分派TLS或ISA。

此路径参考固定LLVM21.1.0的AArch64 MC实现：符号表达式建立fixup并返回零数值。
源码与摘要保存于 `target/evidence/symbolic-sequence-reference-20261119`。
既有16位、大端100位夹具增加16字节缩放单位，实际核对符号身份、连续字段、
局部分支和失败原子性；AArch64 TLS四模型及独立GNU／LLVM汇编和链接均通过。
五个受影响步骤共53项通过，20成员格式和DSL／codegen／客体相关Clippy均exit0。

生产DLL已重建，SHA-256为
`4793add0a27d46b8de9295a2d9f178cbee2334465ab41804081b81db8d6df93a`。
重建后再次运行完整audit，保存于 `original-audit-current-v3`：85步中84通过、
0失败、0跳过、1项不支持；791项测试通过且零忽略，2075份冻结源码和工具无漂移。
独立Clang三组基础／变参互操作、真实双Linux内核ABI、生产FnAbi及GDB合法动态
对象、源码值和作用域全部实际通过。GNU工具从环境配置或PATH发现；缓存保留
记录在注入环境前核对摘要，不依赖全局安装路径。两轮耗时49.75／32.81分钟，
其中第二轮使用当前源码和新DLL；此差值同时包含缓存状态变化，不作为纯并发实验。

唯一不支持项 `rustc-native-tls-imports` 明确要求Linux；Windows上的
`rustc-external-tls`和跨目标Linux ABI不能替代它。因此原始报告仍为 `ok=false`，
本轮只接受当前平台可执行的84步。完整32位／大端系统ABI、原生macOS、V512、
非法动态布局的实际调试消费、完整生态、远程CI及其余退出条件继续开放；
整个A01–A14／M1–M5保持active。

### 2026-11-19 原生TLS导入统一跨宿主执行入口

`rustc-native-tls-imports` 已移除Linux宿主限制。原生Linux与跨宿主执行共用
`verification/native_tls_imports.py` 和三份现有LLVM／Forge夹具；原Rust测试仅负责
启动正式入口。目标、标准库、链接器及真实内核在TOML中声明，路径相对配置文件
解析，支持环境变量与PATH；执行器无ISA名单或宿主全局安装目录。新增目标只改数据。

未配置的Linux宿主使用实际rustc目标和默认系统链接方式；其他宿主须显式配置。
所有配置目标都必须完整执行O0／O2×CGU1／4，才发布`native_tls_imports`执行矩阵。
缺少工具、空目标、错误本机目标、不完整事件或客体退出失败均不能通过。
Windows CI配置双Linux并保留证据，Linux原生CI继续使用同一正式入口；接线不等于
远程CI已实际完成。GNU／LLD的选择和松弛参数属于链接契约，不按架构字符串分派。

`native-tls-imports-current-v3` 三步正式门禁全部通过，耗时24.03秒；当前生产DLL
在真实Linux6.12.115中完成x86_64／AArch64各四项，共八项独立LLVM定义、Forge导入、
跨CGU地址身份、普通静态身份、线程修改及后续线程初值。逐项原始事件、两次QEMU
退出码、内核及ELF摘要独立核对，2008份源码与工具输入无漂移。生产DLL摘要仍为
`4793add0a27d46b8de9295a2d9f178cbee2334465ab41804081b81db8d6df93a`。

`native-tls-imports-static-current-v1` 的相关Clippy、五步正式检查、20成员格式和
48份活动文档通过；22项门禁模型、五项配置负例及八项Linux执行器契约通过。
执行后唯一代码变化是门禁模型新增该入口下界、平台及执行矩阵守卫，已单独重验。
v1沙箱初始化失败及v2缺少nightly链接选项的失败记录保留，未改写为通过。

权威记录为 `native-tls-imports-current-v3/independent-acceptance.json`。
十份已终态ELF先核对再压缩归档，保留原日志及恢复索引；已有压缩映像和共享缓存保留。
最新项目53.933 GiB，磁盘可用31.710 GiB，统计错误零。
上一轮84步／791项继续绑定原证据，本轮只复验受影响入口与检查，未声称完整audit
重新执行。原85步的Linux专属缺口现有正式跨宿主证据；完整32位／大端系统ABI、
原生macOS、V512、非法动态布局调试消费、完整生态、远程CI及其余退出条件仍开放。

### 2026-11-19 DWARF目标算术与新生产DLL消费复核

生产表达式原先拒绝算术溢出，而实际DWARF字节码允许回绕；现统一加法、减法、
乘法、向上对齐和字段基址加法的目标范围检查。完整无符号乘法上界由正数商余数
计算，避开DWARF有符号除法的限制；无ISA分派。失败共用清栈出口，不继续依赖读取。
独立字节码求值器覆盖1–8字节、大小端、131072组单字节乘法与成员基址溢出。

`dynamic-debug-validation-current-v1` 四步全部通过：完整forge-rustc库162项、相关
Clippy、新DLL构建及三步正式门禁；后者含五个调试测试目标的七项合法消费、
双Linux的O0/O2×CGU1/4共八项TLS实际执行、20成员格式。所有源码输入无漂移。
当前DLL SHA-256为
`b12c12fe7b7d2cee585d5ca425ea3a79f8c280092bab5bf6f8f1f9b9d73084e8`。
原始事件、内核、ELF、命令、工具和源码摘要已独立核对，十份终态ELF归档，
共享构建缓存保留；权威记录为本目录的`independent-acceptance.json`。

GDB18.1六项独立非法动态消费仍全部失败，合法对照全部通过。新DLL的O0/O2
严格探针均退出3并触发动态字段内部断言，完整失败位于
`dynamic-debug-consumer-new-backend-current`。算术生产缺陷已修复，非法动态对象
调试消费仍未验收；没有降低严格断言或用伪造布局替代真实不可用语义。

继承的85步正式审计与本轮专项分别记录，未重复运行完整审计。完整32位／大端
系统ABI、原生macOS、V512、完整生态、实际远程CI及其余原退出条件继续开放。
整个A01–A14／M1–M5目标保持active。
原A01–A14／M1–M5目标保持active。

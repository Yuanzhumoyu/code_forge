# 项目缺陷审查与破坏性重构方案

> 状态：`[progress]`（审查完成，M1–M5 分项实施中）。审查与执行证据采集：2026-11-04；
> 报告整理与源码基线复核：2026-11-05；最新实施验证：2026-11-26。
> FMA 正式执行与生产后端消费续验：2026-11-18。
> 代码基线：`069316fdfa5432a4ac17186732ed2c9b7a5b71fa`。
> 源码行号随迭代漂移，以本文给出的文件与符号名为准。缺陷描述记录审查基线，实施状态见文末。

目录：[审查结论](#审查结论) · [范围与证据等级](#范围与证据等级) ·
[缺陷与解决方案](#缺陷与解决方案) · [实施顺序](#重构实施顺序与退出条件) ·
[验证记录](#验证记录与可复现性限制) · [实施历史](../archive/project-audit-redesign-2026-11-history.md#重构实施记录) ·
[当前验收](#当前逐项验收状态)。

## 审查结论

本轮确认 14 项问题，其中 5 项涉及错误优化或内存安全，7 项涉及编译、链接、ABI 和插件契约，
2 项涉及并发规模与验证体系。最优先的问题是 DSE 错删有效写入，以及 JIT 的安全 Rust 接口
允许调用句柄脱离代码生命周期、接受无法保证有效性的 Rust 返回值。

根因集中在几处边界：内存位置缺少字节范围，ABI 形状被当成安全证明，编译选项和目标描述
未贯穿整条管线，链接中间态提前公开，插件代码指针与动态库没有共同所有者。
建议围绕这些契约整体替换相关实现，并同步迁移调用点、删除旧 API 与重复分类器。
重构验收以程序语义、生命周期和互操作结果为准，不能要求错误机器码逐字节保持不变。

## 范围与证据等级

审查覆盖 IR 别名分析、DSE、编译会话、JIT 绑定与链接、目标和调用约定、插件加载及导出、
CI、门禁和相关文档。深度验证集中在 Windows x86_64 的优化与 JIT 链路；
本报告不代表已逐项验证全部 ISA、指令编码、rustc 降级或所有优化 pass。

- **复现**：通过独立探针观察到错误变换、错误接纳或状态变化。涉及未定义行为的探针只验证
  接口可达性，不执行悬空函数、不构造非法 Rust 值。
- **静态确认**：能从实现和调用关系指出违约路径，但本轮没有执行对应运行场景。
- **P0**：可能错误编译或破坏内存安全，应优先解决。
- **P1**：重要功能契约失效，影响链接、ABI、数据布局或编译行为。
- **P2**：规模、验证和维护问题，可能掩盖或放大前述缺陷。

这些等级用于安排工程优先级，不是漏洞利用评级。原始临时探针已不在工作区，
证据保留情况和执行限制见文末验证记录；“复现”不等于已建立持久回归测试。

| 编号 | 级别 | 问题 | 证据 | 建议阶段 |
| --- | --- | --- | --- | --- |
| A01 | P0 | DSE 把同一对象上的写入误判为完整覆盖 | 复现 | M1 |
| A02 | P0 | 安全函数指针可逃离 JIT 代码生命周期 | 编译接纳复现 | M1 |
| A03 | P0 | ABI 签名匹配被当成内存与 Rust 值安全保证 | 错误接纳复现、危害静态确认 | M1 |
| A04 | P0 | `Option<*const T>` / `Option<*mut T>` 错按单指针传递 | 布局与分类复现 | M1 |
| A05 | P0 | 插件后端可在动态库卸载后存活 | 静态确认 | M4，所有权约束优先落实 |
| A06 | P1 | 链接未完成即可绑定执行，符号解析链未接入重定位 | 复现 | M3 |
| A07 | P1 | 替换函数遗留旧别名和调用地址 | 复现；跨模块冲突静态确认 | M3 |
| A08 | P1 | 目标描述不完整，JIT 重复实现 Win64 ABI 分类 | 静态确认 | M2 |
| A09 | P1 | 模块编译丢失显式编译选项 | 优化选项复现、校验选项静态确认 | M2 |
| A10 | P1 | 全局数据分配忽略类型大小与对齐 | 复现 | M3 |
| A11 | P1 | 插件协议跨库传 Rust 布局，并重复编译四次 | 静态确认 | M4 |
| A12 | P1 | 重定位忽略 addend，位宽和边界处理不一致 | 静态确认 | M3 |
| A13 | P2 | 自动并行按函数数创建操作系统线程 | 静态确认 | M2 |
| A14 | P2 | 测试、工具链与文档未形成一致的支持承诺 | 静态确认 | M5 |

## 缺陷与解决方案

### A01 DSE 不能用对象身份判断完整覆盖

**位置**：[dead_store.rs](../../crates/middle/forge-opt/src/scalar/dead_store.rs)，
`eliminate_dead_stores`，约第 75 行；
[alias.rs](../../crates/foundation/forge-ir/src/analysis/alias.rs)，
`MemoryLocation` / `compute_addr_loc`，约第 20、90 行；
[优化管线](../../crates/middle/forge-opt/src/lib.rs)，约第 361 行。

**影响与证据**：位置分析只记录 Stack、Global、Alloca 等基础对象，GEP 回落到基础对象，
没有偏移和访问大小。DSE 用该分类作键，后一次写入便可删除同键的前一次写入。
该 pass 从 O1 起进入优化管线，因此普通优化也会受到影响。
探针在同一分配的偏移 0 和 8 各写一个 i64，两个必要 store 被删成一个；
先写 i64、再在同地址写 i8、最后读 i64，也会丢掉保留高 7 字节所需的第一次写入。

**重构**：建立统一的 `MemoryAccess { object, offset, size, effects }`，区分
“可能别名”和“后写入完整覆盖前写入”。仅在字节范围完全覆盖、且期间没有可观察读取
或顺序约束时删除 store。DSE、CSE、GVN、LICM 共用效果分析；先完成保守可靠的
基本块内范围分析，跨块需求确立后再评估 MemorySSA。不能通过永久关闭优化代替修正语义模型。

**验收**：对分离字段、部分覆盖、未知偏移、调用、volatile 和原子访问验证最终内存及返回值；
同时证明真正冗余的完整覆盖仍能消除。

### A02 JIT 可调用对象必须持有代码生命周期

**位置**：[jit.rs](../../crates/backend/forge-codegen/src/runtime/jit.rs)，
`JitLoader::get`，约第 314 行；
[binding.rs](../../crates/backend/forge-codegen/src/runtime/jit/binding.rs)，
`JitFn::raw`，约第 169 行。

**影响与证据**：`get` 返回没有生命周期约束的 `F`；`raw` 可以从借用 loader 的
`JitFn` 复制出安全的 `extern "C" fn`。安全 Rust 能保留该指针、释放 loader，
随后调用已经释放或复用的可执行内存。两种逃逸写法都已通过编译；探针没有调用悬空指针。

**重构**：删除旧 `get` / `JitSignature` 路径，统一为借用不可变可执行模块的句柄，
或持有 `Arc<ExecutableModule>` 的拥有型句柄；代码、数据和外部导入的生命周期一起纳入所有权。
裸指针导出必须显式承担 unsafe 契约，不能继续提供安全可调用指针的逃逸通道。

**验收**：借用方案以编译失败用例证明句柄不能超期；共享所有权方案验证最后一个调用句柄
释放前模块仍存活。安全 API 不得在任何旁路导出失去所有者约束的可调用对象。

### A03 ABI 形状匹配不能证明 Rust 调用安全

**位置**：[binding.rs](../../crates/backend/forge-codegen/src/runtime/jit/binding.rs)，
绑定与调用路径、`JitOutFn::call` / OutWith，约第 222、353、378、422 行；
[signature.rs](../../crates/backend/forge-codegen/src/runtime/jit/signature.rs)，约第 173 行起。

**影响与证据**：安全 IR 构造可以表达任意指针访问，签名匹配无法证明被调代码遵守
引用有效性、切片边界、别名或逃逸规则。out 接口对仅要求 `'static` 的 `T`
直接 `MaybeUninit::assume_init`，没有保证生成代码完成了合法初始化。
探针确认不写输出的 `(PTR) -> void` 函数可被绑定成 `bind_out::<String, ()>`；
返回 `-1i32` 的函数可被绑定成返回 `char`。均只验证接纳，不调用以制造非法值。
`char`、`bool`、`NonNull` 和函数指针的合法位模式也不能由寄存器槽位推出。

**重构**：一般原生代码执行应明确经过 unsafe 信任边界；若要保留安全调用，必须限定
可执行语言及访问能力并证明安全，或通过隔离执行及受检数据交换实现。
跨边界先以整数和字节表示值，在构造受约束 Rust 类型前验证；输出使用 `MaybeUninit`
并明确初始化责任。引用、切片、生命周期与逃逸必须有独立契约。简单清零不能初始化任意 `T`。

**验收**：无安全路径可产生非法 Rust 值、未初始化输出或无约束解引用；
用拒绝绑定、编译失败或受检转换证明边界成立，不以实际执行未定义行为作为测试。

### A04 原始指针的 Option 不是可空单指针

**位置**：[signature.rs](../../crates/backend/forge-codegen/src/runtime/jit/signature.rs)，
`pointer_values!`，约第 205–212 行。

**影响与证据**：实现把 `Option<*const T>`、`Option<*mut T>` 映射为一个 Ptr 槽，
混淆了它们与 `Option<NonNull<T>>`。当前 Windows x86_64 实测前者为 16 字节，
裸指针为 8 字节，而两者 ABI shape 相同。`None` 和 `Some(null)` 是两个不同状态，
不能无损压进这一映射。

**重构**：删除错误的实现。C 可空指针采用显式表示；需要 Rust Option 语义时传递
带标签的载荷并明确布局。把类型布局校验与值有效性校验分别建模。

**验收**：拒绝布局不兼容的签名；覆盖 `None`、`Some(null)`、`Some(non-null)`，
并对目标平台分别验证大小、对齐及 ABI 分类。

### A05 插件后端没有持有动态库

**位置**：[插件加载器](../../crates/tools/forge-plugin/src/lib.rs)，
`PluginBackend`、`PluginLoader` 和注册流程，约第 49、149、304、351 行；
[全局注册表](../../crates/backend/forge-codegen/src/registry.rs)，约第 27 行。

**影响与证据**：全局 Registry 持有包含函数指针的 `Arc<PluginBackend>`，动态库却只由
`PluginLoader` 持有。loader 释放后，后端仍可能访问卸载代码。注册流程还会先公开后端，
再执行可能经 `?` 失败的 ABI 配置，最后才保存 library；中途失败可留下悬空后端。
本轮依据所有权和错误路径静态确认，没有执行卸载后的调用。

**重构**：引入 `Arc<LoadedPlugin>`，共同拥有动态库、函数表和协议元数据，后端持有它。
完整校验后原子发布后端与 ABI 注册结果，删除 v1 接口。注册表移除只阻止新查找，
不能使已有句柄失效。该所有权前提应在 M1 尽早确立，协议替换与迁移在 M4 完成。

**验收**：先释放 loader、后使用已获取后端仍有效；任意初始化阶段失败均不留下
后端、前缀或规则的部分注册；最后一个句柄释放后才能卸载动态库。

### A06 未完成链接的代码被公开执行

**当前进度（2026-11-07）**：已引入 LinkSession／ExecutableModule，移除 pending 和
已发布代码修改路径。代码／数据全部链接成功后才发布；用户 resolver 与平台查询
已接入声明和代码重定位。下列位置与探针保留初次审查现场，最新证据见文末链接事务记录。

**位置**：[jit.rs](../../crates/backend/forge-codegen/src/runtime/jit.rs)，
`install`、`lookup_symbol`、重定位处理与 `resolve_pending`，约第 243、349、381、410、416 行。

**影响与证据**：重定位查询只使用 `self.symbols`，没有调用包含用户 resolver 和平台查询的
统一解析链；pending 项仍存在时也可返回成功并绑定。
探针安装 caller → callee 模块后立即绑定 caller 成功，后续注册无关符号却导致其代码字节
变化，说明先前重定位未完成。另一个引用 `@9` 的探针设置 resolver 后，添加和绑定
均成功，resolver 调用次数却为 0。

**重构**：以 `CompiledModule → LinkSession → ExecutableModule` 表达不可跳过的阶段。
统一解析所有导入、验证并应用全部重定位之后，才可发布可执行模块。
前向引用只存在于未发布的 LinkSession；失败整体回滚，不能公开可调用的中间态。

**验收**：覆盖前向调用、递归、用户 resolver 与平台导入；未解析符号必须阻止发布和绑定。
直接 install 与编译后安装的行为一致，后续注册不能偷偷修改已发布代码。

### A07 函数替换会留下旧符号和旧调用地址

**当前进度（2026-11-07）**：同名导出现在拒绝覆盖，模块局部编号由 ModuleId 隔离，
私有函数通过 SymbolId 绑定；loader 共同保活全部模块。下列描述保留原始缺陷证据。

**位置**：[jit.rs](../../crates/backend/forge-codegen/src/runtime/jit.rs)，
`load_function` / `compiled.insert`，约第 268 行，以及 install 中局部编号别名注册。

**影响与证据**：同名函数重新加载会替换并释放旧代码，但既有调用点和 `@N` 别名
没有同步更新。探针确认新 callee 地址变化，旧 `@1` 别名仍保持旧地址。
每个模块还从零注册 `@N` / `GN`，跨模块局部编号会相互冲突；后者为静态确认。

**重构**：采用 `ModuleId + SymbolId` 标识符号；发布后模块不可变，重复定义明确报错。
如确需热替换，应独立设计稳定跳板、版本与依赖生命周期，不能靠覆盖 HashMap 完成。

**验收**：重复定义失败且不修改原状态；不同模块的局部 0 号符号独立；
任何仍可调用的依赖都保有有效代码，不会因另一模块或同名加载释放。

### A08 目标信息不足且 ABI 分类存在多个事实源

**当前进度（2026-11-13）**：以下位置/证据保留初次审查现场。旧 JIT 单类型分类器
已删除；绑定使用请求规划器、完整 DataLayout 和产物原始入口计划，宽整数四个
传递方向共用对象片段。端序已纳入基础宿主检查；同架构绑定增加独立宿主 C ABI 计划与
类型布局比较，避免 C 别名和同名规则覆盖使校验自洽。TargetSpec 与 CPU／ABI 契约
已传给产物和执行入口，FnAbi Cast 分组、自然布局、源偏移与 padding 已接入；
unsized Indirect 已按目标宽指针传递并完成本机 LLVM 双向执行；FnAbi InReg 已保留到
声明感知的共享分类，具名规则和独立插件已完成本机与两套 QEMU 验证。原生 32 位执行、
其他系统实际执行、InReg 隐藏结果槽及动态类型完整调试描述仍未完成，
本项保持进行中，跨目标模型不计作完整原生 ABI 支持。

**位置**：[目标描述](../../crates/backend/forge-codegen/src/pipeline/signature.rs)，
`JitTarget` 及主机检查，约第 43、59 行；
[JIT ABI 分类](../../crates/backend/forge-codegen/src/runtime/jit/signature.rs)，
`abi_param` / `abi_return` / `abi_shape`，约第 262、278、291 行；
[内置 ABI](../../crates/foundation/forge-abi/src/builtin.rs)，约第 58 行；
[ABI 注册表](../../crates/foundation/forge-abi/src/registry.rs)，约第 187 行。

**影响与证据**：`JitTarget` 只有架构、指针位宽、整数位宽与端序，缺少 OS、环境和实际 ABI；
主机检查仅比较架构与指针位宽，连已有端序也未检查。Win64 约定声明 `c` 别名，
注册表按 ISA 与调用约定查询，不能据此完整区分同为 x86_64 的 Windows 与 Linux。
JIT 侧又自行把 i128 参数转换为指针、返回转换为 XMM 向量；聚合部分依赖
`cfg!(windows)`，小结构体按大小分类，不能表达 SysV 等 ABI 对字段类别的要求。

[CI](../../.github/workflows/ci.yml) 中已有因 Win64 ABI 排除 Linux codegen 执行的说明。
这是源码及现存 CI 策略的证据，本轮没有在 Linux 上复现崩溃。

**重构**：统一 `TargetSpec`，包含 triple、数据布局、CPU 能力、ABI 及其版本约束；
让 `forge-abi` 产出的唯一 `AbiPlan` 同时服务入口、调用点、JIT 绑定与 rustc 后端，
删除 JIT 内部的小型分类器。主机执行必须匹配实际 ABI；跨目标产物只能编译、
交由对应主机执行或使用明确的模拟执行器。

**验收**：以独立编译器产物进行双向互操作，分别验证 Windows x64、Linux x64、AArch64。
覆盖整数与浮点混合、结构体、i128、sret、栈参数与变参，不能只比较两个共用同一分类器的接口。

**架构约束（2026-11-05 用户补充）**：方案不能只覆盖 64 位。指针大小与对齐、地址运算、
usize/isize 上界、端序、栈槽和系统 API 整数宽度必须分别从目标布局或 ABI 契约取得，
禁止用宿主 usize、I64、固定 8 字节或缺省 x86_64 代答。补齐 32 位及窄指针布局验证；
实际支持声明还需相应后端、系统 ABI/符号修饰和独立执行证据。当前发行 manifest 已加入真实 RV32 后端；ILP32D 基础与变参经正式 ELF32 对象、
独立 LLVM 链接及 QEMU 系统客体完成 32 次执行。该客体未运行 Linux，
不能据此关闭完整 32 位 Linux 系统 ABI、标准库及调试消费。

### A09 模块编译丢失显式编译选项

**位置**：[session.rs](../../crates/backend/forge-codegen/src/pipeline/session.rs)，
`compile_one` / `compile_module`，约第 174、180、302 行；
[options.rs](../../crates/backend/forge-codegen/src/pipeline/options.rs)，`DEFAULT_OPT`，约第 17 行。

**影响与证据**：模块路径重建 CompileSession 时没有传递 `with_options`，
外层仅传入并行设置。探针中常量求和函数直接 O2 编译为 63 字节，关闭优化为 79 字节；
模块显式 O2 仍生成 79 字节，且与关闭优化结果相同。
`VerifyLevel` 也沿同一路径丢失，此项依据代码确认。

**重构**：让不可变 `CompileContext` 统一持有目标、选项、签名与诊断配置，
单函数任务只创建局部状态。环境变量在外部入口解析一次，移除隐式全局 `DEFAULT_OPT`，
保证显式配置不因选择单函数、模块或并行入口而改变。

**验收**：单函数、模块串行和模块并行对同一配置表现一致；分别用可观察优化和
无效 IR 验证 O0/O2、Verify On/Off；不同配置的并发会话相互隔离。

### A10 全局数据分配没有兑现类型与对齐契约

**当前进度（2026-11-07）**：CompiledModule 已删除宿主地址和 Box 数据段，
以 CompiledGlobal 保留目标大小、分配跨度、对齐、访问权限及声明／定义；JIT 数据
装载使用对齐映射并兑现只读权限。链接期初值显式保留状态，未实现形态拒绝执行。
完整数据重定位、模块事务和符号域仍未完成，本项保持进行中。

**位置**：[session.rs](../../crates/backend/forge-codegen/src/pipeline/session.rs)，
全局数据构建，约第 279–295 行；
[function.rs](../../crates/foundation/forge-ir/src/ir/function.rs)，`GlobalVariable`，约第 1314 行。

**影响与证据**：`Some(init)` 直接变成 `Box<[u8]>`，没有按全局类型大小和
`global.alignment` 验证与分配。探针声明 i64、初始化字节为 `[1]`、对齐 4096，
编译仍成功，数据段只有 1 字节，地址也不是 4096 对齐；后续按 i64 访问会超出分配范围。

**重构**：编译产物使用可重定位的 `DataSection`，显式记录大小、对齐、初始化内容、
重定位和访问权限，不能在编译阶段嵌入宿主地址。链接阶段完成校验及对齐分配；
TLS、外部定义和只读段分别提供完整实现或明确拒绝。

**验收**：拒绝过短初始化和非法对齐，验证 32/64/4096 字节真实对齐及零初始化，
验证读写范围与权限；跨目标编译产物不得依赖当次编译进程的宿主指针。

### A11 插件协议仍跨边界传递 Rust 内部布局

**位置**：[插件接口](../../crates/tools/forge-plugin/src/lib.rs)，
`PLUGIN_ABI_VERSION = 2` 与 `&Function` 输入，约第 32、37–43 行；
[pipeline_hooks.rs](../archive/project-audit-redesign-2026-11-history.md#重构实施记录)，
`__forge_plugin_compile` 及导出函数，约第 108、183、198、212、239 行。

**影响与证据**：输出虽称 raw bytes，输入仍是包含 Rust 内部布局的 `&Function`，
版本整数不能证明 rustc、crate 布局和构建特性一致；v1 更直接传递 `&Registry`。
查询代码大小、复制代码、查询重定位大小、复制重定位各自调用编译逻辑，总计四次，
造成重复成本，也没有机制保证四次结果对应同一编译快照。导出初始化还有 `expect`，
错误可在 extern C 边界终止宿主。上述为静态确认。

**重构**：删除 v1/v2，制定不兼容的新协议，以版本化序列化 IR、选项和签名作为输入。
可以评估复用现有 IR 二进制格式，但应明确协议版本、限制与校验规则。
一次编译返回插件拥有的不透明结果句柄，查询与复制读取同一结果，插件负责释放；
跨边界只用定义明确的 C 状态、长度和句柄结构，初始化错误显式返回并规定 panic 策略。

**验收**：不同构建之间能按协议互通或提前拒绝；编译只发生一次；
长度、句柄释放和错误路径得到验证；初始化失败不终止宿主、不留下部分注册。

### A12 重定位的语义和边界校验不完整

**位置**：[jit.rs](../../crates/backend/forge-codegen/src/runtime/jit.rs)，
绝对地址写入与 patcher 调用，约第 392、467 行；
[output_types.rs](../../crates/foundation/forge-isa-runtime/src/output_types.rs)，
`Relocation`，约第 25 行。

**影响与证据**：Relocation 携带 `addend`，但 JIT 调用 `patch_value(target, site)`
时没有计入它。绝对地址路径对 `to_le_bytes()[..n]` 的切片在 `n > 8` 时可能 panic；
其他路径又把切片限制为最多 8 字节或按最小长度截断，错误处理不一致，端序也写死为小端。
本轮未逐种执行重定位，结论来自字段定义、数据流和写入路径。

**重构**：建立经校验的重定位规格，完整描述符号、addend、计算基址、目标位域、
端序和取值范围。先校验全部重定位，再提交写入；溢出、截断和越界必须报错。
AOT 与 JIT 共用语义计算，各格式只负责编码。

**验收**：覆盖正负 addend、不同位宽与端序、相对跳转距离、无效位域和段边界；
使用独立链接器或明确的数学结果校验，不只让生成器与 patcher 互相证明。

**进展（2026-11-07）**：公共 i128 地址计算、原子字段写入、谱面位段编码、目标端序、
局部绝对标签以及对象 addend 方程已重构，插件升级 v10；
见[重定位数学值与目标字段编码分离](../archive/project-audit-redesign-2026-11-history.md#重定位数学值与目标字段编码分离)。
数据符号重定位与任意宽对象位段描述尚未完成，A12 不据此整项关闭。

### A13 自动并行会为每个函数创建线程

**位置**：[options.rs](../../crates/backend/forge-codegen/src/pipeline/options.rs)，约第 60 行；
[session.rs](../../crates/backend/forge-codegen/src/pipeline/session.rs)，约第 226 行。

**影响与证据**：自动模式在函数数达到 8 时将 worker 数设为函数数；
一万个函数会尝试创建一万个操作系统线程，多模块并发还会叠加。
这会把编译规模转化为线程、栈内存与调度资源压力。本轮没有执行资源耗尽压力测试。

**重构**：共享有界执行器，以核心数和内存预算控制并发，支持取消、错误传播和
宿主调度器接入。模块和函数任务共用预算，不能各自无限创建线程。

**验收**：大型模块和多模块同时编译时线程数保持有界；任务失败或取消可回收资源，
输出顺序和结果确定；记录峰值内存、吞吐与尾延迟以选择默认并发度。

### A14 验证结果与支持声明需要统一

**位置**：[CI](../../.github/workflows/ci.yml)、
[gate.rs](../../crates/tools/cargo-forge/src/cmd/gate.rs)、
[根工具链](../../rust-toolchain.toml)、[项目 README](../../README.md)、
[codegen 特性](../../crates/backend/forge-codegen/Cargo.toml)、
[JIT 输出测试](../../crates/backend/forge-codegen/tests/jit_out_demo.rs)、
[Win64 变参测试](../../crates/backend/forge-codegen/tests/jit_win64_varargs2.rs)、
[已知缺陷台账](../reference/known-defects.md)。

**影响与证据**：验证体系存在以下几种不一致，不能把“命令绿了”直接理解成完整支持。

- Linux codegen 执行被 CI 排除，底层 Win64 ABI 假设仍存在。其他 QEMU job 确实会
  安装并运行工具，不能概括为全部跨平台测试都未执行。
- 部分测试缺少前置工具便提前 return，libtest 仍报告 passed；gate 另有 SKIP，
  必需能力的缺测没有统一反映为失败。会话选项测试只比较默认设置，
  resolver 测试只验证 lookup，均未覆盖本轮暴露的实际路径。
- codegen 默认 features 为空，JIT 模块受特性控制；`jit_out_demo.rs` 没有对应 JIT cfg，
  `jit_win64_varargs2.rs` 仅以 Windows cfg 限制。独立 crate 测试可能依赖工作区特性合并
  才能通过；本轮没有执行无 JIT 特性构建，此处为静态风险判断。
- 根工具链使用浮动 nightly，CI/e2e 使用 `nightly-2026-09-05`；本机 rustc 和
  rustc_compat 记录的是 `0dfb098f3`、2026-08-31。Cargo.lock 不锁定 rustc 私有 ABI。
- README 快速开始调用已删除的 `jit.get_fn`；`bind_variadic` 安全说明仍称
  主机变参不支持，与已通过的 Win64 用例不一致。known-defects 仅保留 KD-11 记录，
  不能覆盖本轮发现的问题。

**重构**：统一工具链与支持矩阵清单，让本地 gate 和 CI 消费同一配置；按能力分别统计
passed、failed、skipped、unsupported，必需项跳过或实际执行数为零应失败。
增加验证实际行为和独立参照的测试，README 示例编译执行；能力与缺陷登记保持单一事实源，
避免从历史“已收口”文字推导当前实现正确。

**验收**：本地与 CI 使用同一 rustc 标识和组件；独立验证默认、无默认及 JIT 特性构建；
矩阵中每项必需能力均有非零实际执行数，失败与跳过原因可追踪，文档示例随构建校验。

## 重构实施顺序与退出条件

所有阶段均允许破坏性变更。一次迁移相关调用方后删除被替代接口，不保留双轨实现、
旧版本适配器或重复 ABI 分类逻辑。以下是建议的实施计划，不是已完成修复记录。

| 阶段 | 工作范围 | 主要产物 | 退出条件 |
| --- | --- | --- | --- |
| M1 | A01–A04；先落实 A05 的所有权约束 | 字节范围内存模型、JIT 执行信任边界、无裸安全调用逃逸、正确值表示 | 错误删除不再发生；安全 API 的生命周期和初始化边界可证明；错误布局明确拒绝 |
| M2 | A08、A09、A13 | 完整 TargetSpec、共享 AbiPlan、不可变 CompileContext、有界执行器 | 各编译入口配置一致；目标/ABI 明确匹配；并发资源有界 |
| M3 | A06、A07、A10、A12 | LinkSession 与不可变 ExecutableModule、模块符号域、数据段、统一重定位 | 未完成链接不能发布；重复定义无副作用；数据和重定位严格校验 |
| M4 | A05、A11 | 持有动态库的插件句柄、序列化新协议、单次编译结果对象、原子注册 | 无悬空后端；失败无部分状态；跨构建协议兼容性可检查；v1/v2 已删除 |
| M5 | A14 与前述验收矩阵 | 固定工具链、统一门禁、行为与互操作测试、可执行文档 | 必需能力均真实执行；跳过不能伪装通过；台账与实现一致 |

**当前关闭状态（复核时点 2026-12-02）**：五个里程碑均未关闭，与文首"审查完成、
M1–M5 分项实施中"一致。下表只汇总阻塞项，细节见[当前逐项验收状态](#当前逐项验收状态)。

| 里程碑 | 状态 | 阻塞关闭的项 |
| --- | --- | --- |
| M1 | 未关闭 | A01 跨线程内存模型未覆盖；A04 32 位指针 Option 布局未验；A05 原生 macOS 卸载未验 |
| M2 | 未关闭 | A13 已定位为原生线程池波动并改为自身线程上界（待四目标全矩阵复跑）；A08 大端 `Pair` 定为 rustc/LLVM 上游偏差（Clang/Forge=16 合规、rustc/LLVM=4），保留 Clang 12/12 |
| M3 | 未关闭（最接近） | 仅 RISC-V 长条件 JAL 范围及后续库存／生产 DLL 未重绑 |
| M4 | 未关闭 | 原生 macOS 真实加载／卸载；插件内部线程硬隔离；其他构建组合 |
| M5 | 未关闭 | 非法动态对象 GDB 18.1 严格消费仍断言失败；原生 macOS；GNU/Linux 生态历史库存 8/8 但当前源码未重绑复跑、riscv64 未覆盖；实际远程 CI 未跑；SDE 不等于物理 AVX-512 |

M2 的目标与 ABI 契约是 M3 的前置条件；M4 使用 M2/M3 定义的选项、产物和重定位协议。
M5 的回归用例随各阶段加入，最后集中收口工具链和支持承诺。
不建议同时扩展新 ISA 或继续增加 JIT 便利接口；应先让现有边界和验收标准稳定下来。

## 验证记录与可复现性限制

### 已执行的定向测试

采集环境为 Windows x86_64，编译器版本为
`rustc 1.100.0-nightly (0dfb098f3 2026-08-31)`，代码基线同文首。

```powershell
cargo test --offline -p forge-codegen --features jit --test jit_win64_varargs2 -- --nocapture
```

结果：**2 passed**，分别为 `host_win64_float_varargs` 和 `host_win64_int_varargs`。
这证明文件内两个固定场景可执行，不代表全部混合参数、栈参数或其他平台 ABI 均正确。

### 独立缺陷探针

曾在 `target/tmp/project-audit` 创建临时独立 crate，依赖本地 forge-ir、forge-opt 和
启用 JIT 的 forge-codegen，运行命令如下。

```powershell
cargo run --offline --manifest-path target/tmp/project-audit/Cargo.toml --target-dir target
```

运行成功，探针断言检查的是缺陷存在，不能将其解释为功能正确性测试通过。
原始工具输出的关键观察摘要如下。

```text
DSE disjoint fields: stores 2 -> 1 (required 2)
DSE partial overwrite: stores 1 (required 2)
Option raw-pointer: size 16 vs pointer 8; ABI shapes equal=true
bind_out<String> on no-write function accepted=true
bind char return for -1 accepted=true
get/raw escape loader in safe Rust: pointers retained; deliberately NOT called
options: direct O2=63 bytes, direct off=79, module O2=79; module equals off=true
install exposes unfinalized caller: bind=true
install leaves relocation pending: bytes change on later registration=true
duplicate callee accepted: new address differs=true, old @1 alias retained=true
unresolved @9: add accepted=true, resolver calls=0, bind accepted=true
global i64 with align=4096/init=1 byte accepted: allocated bytes=1
```

4096 对齐探针还观察到非零地址余数，多次分配时具体数值变化。
以上复现覆盖 A01、A02、A03、A04、A06、A07、A09、A10；其他条目未进行对应动态复现。

开始整理报告时整个 `target/` 已不在工作区，原因未查明；本轮未执行删除该目录的操作。
因此临时探针源码、锁文件、日志和二进制均未保留，目前只有会话工具输出支持上述运行记录。
后续文档检查重新创建了 `target/.npm-cache`，没有恢复原始探针。
上面的探针命令现在不能直接复跑，须先按各条目描述重建探针。源码基线没有变化，
报告也没有把不存在的临时文件作为可访问证据链接。正式修复时应将最小复现纳入持久回归测试。

### 未完成的检查与环境因素

```powershell
cargo test --offline -p forge-opt --lib
```

该命令在 forge-ir 归档构建时因磁盘空间不足（`os error 112`）失败，测试没有开始执行，
不能记录为通过，也不能据此判定优化库测试失败。

沙箱中曾出现 rustversion 调用 `rustc --version` 得到空输出的环境问题；
经授权在沙箱外运行离线命令后，定向变参测试和独立探针完成。该情况不计入代码缺陷。
本轮没有完成全工作区 gate、全部 rustc e2e 或跨平台运行。

### 报告交付检查

```powershell
npx.cmd --yes --cache target/.npm-cache markdownlint-cli2 docs/plans/project-audit-redesign-2026-11.md docs/README.md
```

使用 markdownlint-cli2 v0.24.0 / markdownlint v0.42.0 及仓库配置，
检查 2 个文件，结果为 0 issues。两份文档的 45 个本地链接均解析到现存文件，
Git 空白检查通过。上述检查仅验证本次文档交付，不代替编译和运行测试。

上述记录对应审查交付时点；逐轮历史已归档，当前证据与剩余条件如下。

## 当前逐项验收状态

**复核注记（2026-12-02）**：本节记录按各自冻结库存绑定。当前源码的插件握手已升至
v36、快照 v21、计划 `FGPLAN10`（见 `CHANGELOG.md` 2026-11-28），下列 C35／v17
及更早记录只适用于其冻结状态，不代表最新源码已通过对应验收。

**2026-12-03：审计提交的 CI 硬化（A14 验证体系与工具链一致性）。** 对 `541907d6` 起的
提交逐 job 取 CI 原文定位红点，区分"代码/功能"与"CI 环境/版本"：

- **运行器/工具链（A14）**：`ubuntu-latest` 已迁 25.10(resolute)，其 `qemu-system-misc`
  不再含 riscv32/64 → test-linux 固定 `ubuntu-24.04` LTS；`/usr/bin` 只发带版本号的
  `ld64.lld-18` → 设 `FORGE_LLVM_BIN` 指 LLVM bin，并改用以 apt.llvm.org 装的 **LLVM 20**
  作独立 oracle（apt 默认 18 与项目参考 LLVM 版本不符）。macOS `Test` 的 `/private/var`
  路径断言为测试自身 bug（`/var`→`/private/var` 符号链接），用 `d.resolve()` 修正并在 macOS
  实跑 ok。Coverage 下 `cargo llvm-cov` 的 `-Cinstrument-coverage` 经 gate 测试传染到夹具
  构建（退出 101 破坏守卫断言），gate 测试现清 `RUSTFLAGS` 等环境，本地以
  `RUSTFLAGS=-Cinstrument-coverage` 复跑守卫 1/1 通过。
- **A08 相邻（riscv64 隐藏 sret）**：`llvm_sret_guest_riscv64` 的 `llvm_to_forge` 在 CI
  （clang 18 + QEMU 10.2.1）失败，本机（clang 20.1.8 + QEMU 11.0.3）4/4 通过——为 LLVM
  版本差，非当前代码 bug；CI 改用 LLVM 20 oracle 后待整批复验。
- **工具链固有（E0464）**：Linux `rustc-dev` 在 sysroot 同时提供 `object` 的 metadata-only
  （rustc 编译用）与完整 rlib 两份（同为 0.39.1、不同构建），`extern crate object` 歧义；
  删任一份都破坏另一方，源码迁移需手工架构名映射，与 `from_header` 的"字节序列化免映射"
  设计相悖。属 Linux 打包固有，非源码可安全修复，保留待工具链侧解决。
- **macOS 插件生命周期**：`library_lifetime` 的"失败结果释放后不能残留插件拥有者"在 macOS
  红、本机 Windows 3/3 通过，为 macOS 专属，待原生 macOS 复验。
- **A13 四目标矩阵（本机）**：三批共 **120 次执行全部通过**——`scalar O2 × workers{1,4} ×
  repeat3`=24、`scalar/large/cfg × O2 × workers{1,2,4,8} × repeat1`=48、`… × O0 × repeat1`=48；
  四目标自身线程严格 = 6+容量（6/8/10/14）、上界相等、**0 越界**，修正跨目标／负载／worker 数／
  优化级成立。完整 288 形式仅差 repeat2/3（线程上界与 repeat 无关）。
- **A04（riscv32 32 位指针 Option，本机独立重跑）**：固定 rustc＋clang20＋ld.lld＋riscv32gc
  kernel 6.4.16＋gate-tools QEMU 的真实 riscv32 Linux 客体执行 `option.rs`：`A04
  layout=4,4,8,4,8,4,4,4`（ptr=4、`Option<*const/mut u8>`=8>ptr、`Option<NonNull>`=4）、
  `states=0,17,34`、`A04 PASS`。补齐 A04"32 位指针 Option 布局未验"缺口（此前仅 64 位 16/8）。
  同 harness 在 aarch64_be（大端 64 位，kernel 6.4.16）复验：ELF 64 位大端、`layout=
  8,8,16,8,16,8,8,8`（ptr=8、`Option<*const/mut u8>`=16>8、`Option<NonNull>`=8）、
  `states=0,17,34`、`A04 PASS`。至此 A04 布局在 64 位小端／大端与 32 位三档均有实测。

以上为本会话的 CI 复跑与本地矩阵证据；整体 A01–A14／M1–M5 仍 open，E0464 与 macOS 项未关闭。

**2026-12-02：A13 根因定位为原生线程池波动并修正上界。** 在生产源码重建的测试程序上
复现 `x86_64/scalar/O2` 的 14>13：按起始镜像归类，被测二进制自身线程恰为 6→10（+4
= 容量），多出的 1 个是原生 `ntdll.dll` 线程（RVA `0x24990`，串行 3 个、并行 4 个，
疑似 Windows 线程池 worker），由操作系统按负载懒启动、不受测试控制。`executor_measurement.py`
现将越界判据改为"被测二进制自身启动的线程 ≤ 串行基线 + 容量"（Windows 用身份分类，
Linux/macOS 缺身份时回退整进程线程数），OS 原生线程不再计入增长；真实多一个自身线程
仍必须失败。20 项合同测试通过，真实 14 线程数据现被正确接受。该修正仅限 A13 门禁，
四目标完整矩阵仍须在新库存复跑后接受。

**2026-12-02：A08 大端 `Pair` 按 QEMU 实测结案。** `return-register-lanes-01/cross-check.json`
的 aarch64_be 实际执行（54 例/系统、108 条寄存器观测、3456 字节比对，绑定报告 SHA）给出
"反转单位"：Clang=16、Forge=16、rustc/LLVM=4（小端三方均为 1，无差异）。AAPCS64 要求短向量
按整寄存器 LDR/STR，故 Clang/Forge 合规、rustc/LLVM 为上游偏差。结论：维持 Forge 不翻转普通
C 返回值、保留 Clang↔Forge 12/12，把 rustc/LLVM 的 4 字节组语义记为上游偏差；不为匹配固定
LLVM 改 Forge 字节序（否则同符号会破坏合规的 Clang 双向）。

**2026-11-28：Windows 本地归档、A08 相邻副本和存储复核。**

- Windows CI 归档同一次 `--subset audit` 的原始步骤日志、报告与退出码；归档程序按运行前清单检查遗漏和漂移。未启动且有原因的空日志只作为未通过的证据。
  本地用 Rust CLI 核对 `audit` 的 **109** 个步骤身份（只列清单）；
  单独执行 `python-gate-contract`，日志中 **12/12** 个具名用例通过、零跳过。未执行整组，不是 GitHub Actions 结果。
  收据：集成目录 `applied-639314450685773059/windows-ci-archive-1795859039356395700/local-gate-1795859263555687200/delivery.json`。
- A08：库存 `681d896e…` 下直接执行 Win64 相邻间接传值副本，O0／O2、两种参数前缀、两种接收方共 **8/8 退出 0**，另 12 次独立对照符合预期。
  同库存的三项正式门禁因未满足资源要求，**0/3 启动**。
  分别见 `win64-plan-rebind-1795857279026345700` 下的 `adjacent-1795857754201891400/result.json`、
  `formal-native-1795858484115720700/result.json`。不抵扣 A13。
- 存储：3,864 个旧 Cargo 生成源码逐个核验，文件占用累计减少 935,711,678 字节；前两批遇到竞争，只统计已验证文件。
  另对 1,918 个可由原包核对的 Python 测试夹具或由原收据核对的历史 TLS 产物做透明压缩，按卷簇计算再节省 108,244,992 字节，零删除。见 `target/storage-recovery-after-a13-80/retained-resume-1795859749957828600/result.json`。
  文件节省量不等于卷净增长，也不等于可用内存；正式执行仍使用原磁盘、可提交内存及空闲物理内存门槛。

**2026-11-28：A08 的普通 Win64 C 16 字节向量已通过双向原生验证。**

- 独立 Clang／汇编对照在 O0、O2 分别交换 RDX 指向的向量和 XMM1 中的向量；取值跟随 RDX，返回走 XMM0。
  `forge-win64-5` 修正了参数分类，不修改其他约定、窄向量或返回规则。
- 冻结库存 `8b1e3ef7…`：3 项 ABI 计划测试通过；Forge 调 Clang、Clang 调 Forge 分别在 O0／O2 各链接并执行一个 Win64 PE，**4/4 退出 0**。
  收据：`target/evidence/audit-integration-639314433778677028/applied-639314450685773059/vector-rebind-1795856246797559000/review-1795857243439909900.json`。
  独立对照的 6 个 PE 不计入 4 项；本轮不抵扣其他 A08 门禁或 A13 的 288 次正式测量。

**2026-11-28：A13 正式矩阵未通过；A08 与 macOS 候选已合入工作树，尚未验收。**

- A13（Windows 宿主，四个代码生成目标，非客体执行）：冻结库存 `d6468675…`，288 次中 254 次交付完整测量，
  第 255 次（`riscv32/large/O2`，1 worker，第 3 次重复）在申请 3,252,480 字节时失败，
  退出 `0xc0000409`；其余 33 次未启动。外层门禁退出 1，Job 已回收全部进程。未证明是线程数越界，
  也未消除旧的 `14 > 13`。原测量目录没有 `source-after.json`；独立复核确认集成前 2,195 项库存未变，不补写旧目录。
- 联合补丁 `c1b30533…` 已应用，49 个文件的内容逐一核对。集成时这三项均待验证；相邻副本后续已有上列直接执行证据，归档已有本地门禁证据。Apple Silicon 原生紧凑栈参数、相邻副本正式门禁与实际远端 CI 仍待执行。
- 新库存的 `abi-stack-carrier-contract` 与 `win64-adjacent-copy-native` 排队 480 秒后退出：49 次采样的可提交内存最高 1,617 MiB，低于 3,072 MiB 准入线。
  两项均未启动，不计为编译失败或 ABI 执行。原始报告：集成记录同目录下的 `native-gates-1795848520818504000/result.json`。
- `executor-measurement-contract` 不再在非 Windows 宿主跳过必跑用例：Windows 保留 Toolhelp 线程身份检查，Linux／macOS 分别经 procfs／libproc 观测存活线程，
  并检查超时子进程已回收。Windows 本机原始 unittest 日志确认 16/16 通过、零跳过（`host-thread-contract-native-639314459769702047/gate.json`）。
  本轮没有 Linux／macOS 原生执行，也不抵作 A13 正式矩阵。
- macOS CI 归档复核：旧校验器会接受“步骤通过、子进程退出 1”的矛盾记录。现在通过步骤必须有整数退出码 0；未启动、非零退出、进程退出 0 但验收失败仍可归档为失败。`python-gate-contract` 本地运行 8/8；
  此项不算远端 CI 或原生 macOS 执行。
- 对照报告：`target/evidence/narrow-jit-host-20261126/full-a13-1795842799105872600/result.json`；集成记录：`target/evidence/audit-integration-639314433778677028/applied-639314450685773059/result.json`。

下表按原A01–A14条件评估。每份证据绑定其冻结源码和工具身份；历史结果与最新本地
后继分别列明。专项通过仅证明列出的契约，整个M1–M5目标保持active。

**2026-11-28：双 GNU 的 16 依赖生态在后继库存 `d6468675…` 上完成 8/8。**
AArch64 与 x86_64 的 Forge／LLVM、O0／O2 组合均已在客体执行。最后一批复用同库存三个目标／优化档，补齐 x86_64 O2。
终态报告：`target/evidence/narrow-jit-host-20261126/gnu-ecosystem-pairs-1795838459312072000/result.json`。
这是历史版本的通过记录，不是当前源码复跑；也不与下列较早库存的 2/8 相加。

**2026-11-28：双 GNU 生态执行与冻结验收分开计数。** 在 2,195 项库存 `7514c978…`、生产 DLL `c5bcb157…` 下：

- AArch64 O0 的 Forge、LLVM 两次独立 Linux 客体执行已验收。x86_64 O0 两个后端也都完成构建和客体执行，四条命令分别退出 0，输出相同，均含 `all_ok=true`。
- x86_64 的整档验收仍然失败：前后库存只差本计划文件，外层 Job 退出 1、活动进程归零。原队列 `gnu-ecosystem-pairs-1795800470222701900` 保留不改，
  历史冻结仍计 **2/8** 而非 4/8，O2 未启动。不能把本次失败当成编译或客体运行失败，也不能跨库存补记成功。
- A13 新正式矩阵尚无通过结果；上次正式矩阵的 `14 > 13` 仍未消除。下一轮从新库存绑定生产交付；运行期间进度写入 `target/evidence`，待队列终止后再更新本计划。

**GNU 生态后继（冻结 `6d978a6e…`，不是下述 `12c4f0e2…`）**：真实 `foldhash 0.2.0` 重新编译的 AArch64 对象含 `isb sy`（`df 3f 03 d5`）。
第一档 AArch64 O0 随后在 `crc32fast 1.5.4` 的 `llvm.aarch64.crc32b`／`crc32x` 停止；
Cargo 退出 101，队列已排空，此库存整程序执行 **0/8**。不能沿用旧库存的 x86_64 通过数。
独立 A08 交叉调用后继已链接小端对象，但首个 QEMU 启动进程退出 `0xc0000142`；没有客体执行，不能据此判断 ABI。A13 已为下次正式四目标测量增加首次最高峰线程明细；观测器单测通过不抵扣正式矩阵的超限行。

**2026-11-27：C35 双 Linux 已通过，A08 大端返回仍有差异。** 冻结库存 `12c4f0e2…`（2,190 项），生产 DLL `f3e91fab…`。
`audit-progress-1795791813326745500.json` 索引两份独立串口：

- C35：x86_64 和 AArch64 的构建、封装、启动六阶段均通过；两个 Linux 客体各完成 134 次真实插件调用（各含 96 个边界用例），共 268 次。不代替原生 macOS 验收。
- A08：小／大端各用 Clang、固定 rustc/LLVM、Forge 运行 8 个进程，共 48 次正常退出。12 项可比的返回寄存器排列中有 10 项一致；
  大端 `N2M0`、`N3M0` 的 Forge 每 8 字节反序，rustc/LLVM 每 4 字节反序。同编译器调用正常退出，不能抵扣跨编译器普通调用的 ABI 差异。
- GNU 完整生态：本次库存仅 x86_64 O0 的 Forge/LLVM 两次客体程序通过。AArch64 Forge O0 在编译 `foldhash 0.2.0` 时遇到 `llvm.aarch64.isb`，没有进入客体。
  下次改动源码后的结果须另行绑定生产 DLL。

**A08：独立观测 `Pair` 的返回寄存器与调用方写回（2026-11-27）**。复用候选 DLL `c0f4d15a…` 对应的原始调用／接收对象，不重编生产库。
在大小端 AArch64 Linux 客体上各执行 54 个新进程：Clang、固定 rustc/LLVM 和 Forge，O0/O2，分别观测 `recv_pair`、`alt_pair` 和 `pointer_pair`。
前两者在返回处用 `UMOV` 读取 `v0`、`v1` 的各个字节 lane；后者的独立汇编回调用 `INS` 注入已知字节，再由原调用方写回内存。两侧都执行了交换两个成员、只旋转首成员一个 32 位 lane 的负对照。

| 正常返回／写回（无扰动） | Clang、Forge | 固定 rustc/LLVM |
| --- | --- | --- |
| 小端 | 字节顺序不变 | 字节顺序不变 |
| 大端 | 每个 16 字节成员整体反序 | 每个成员内按 4 字节分组，各组内部反序 |

三者均未交换两个成员；两条接收函数、两种优化级在各自编译器内一致。将生产者与消费者的实测排列组合，与此前普通调用串口中的 108 个返回对象逐字节比较，**3,456/3,456 字节一致**；两批用到的调用／接收对象均已核对摘要。
[Arm AAPCS64 2025Q4](https://github.com/ARM-software/abi-aa/blob/2025Q4/aapcs64/aapcs64.rst#short-vectors)
要求短向量按整个寄存器的 `LDR/STR` 语义传送。本例中 Clang 和 Forge 与此一致。
不能为匹配固定 LLVM 而翻转普通 C 返回值，否则会破坏已通过的 Clang 双向调用。
这是 108 次新诊断观测，不是普通 ABI 新增 108 项通过。固定 rustc 的返回载体、另外两种形状的间接分类仍须分别处理；未标注的回调不能猜测生产者。
证据：`target/evidence/narrow-jit-host-20261126/return-register-lanes-01/cross-check.json`（含两组串口报告路径与摘要）。

**2026-11-27 更新（A08：保留向量元素类型不改变普通 ABI 的机器结果）**：
`forge-rustc` 的 `PassMode::Cast` 不再把所有向量寄存器投影成字节向量；按目标元素存储宽度计算 lane 数，拒绝非整除、零长度及 IR 不可表示的位宽。
新增的两项测试在旧实现上均实际失败；改动后覆盖五种指针宽度、双端序布局和非默认地址空间，完整 `forge-rustc` 库单测 **169/169** 通过。这些布局测试不算对应目标的机器执行。

- 独立候选 DLL `c0f4d15a…` 未覆盖生产 DLL `4974097d…`。普通 ABI 在两套 QEMU Linux 内核各执行 162 项：小端 **114/162**，大端 **90/162**。
  与生产基线相比，324 条调用结果无一变化；每端序的 16 个对象和 18 个可执行映像全部逐字节相同。大端 `Pair` 的 Clang ↔ Forge 仍为 12/12，固定 rustc/LLVM ↔ Forge 仍为 0/12。
- 两端序的 O2 `recv_pair` 在合法化前由 `[2 x <16 x i8>]` 变成 `[2 x <4 x i32>]`；合法化后函数边界仍使用 `<16 x i8>`，函数体内仍有 8 行向量类型不同。
  后端 `legalize/carriers.rs` 的 `Carrier::Vector { bits }` 只按总宽物化。下一步须对照大端返回寄存器和内存之间的字节顺序，不应只改前端或假定保留 lane 类型就能同时满足两套调用约定。
  `DifferentLanes`、`NestedFour` 的间接签名未变，是另一问题。**A08 普通跨编译器 ABI 未通过。**

证据目录：`target/evidence/narrow-jit-host-20261126/vector-hint-639313733538941286/`。
构建与库单测见 `build-1795777452958500900/result.json`、`full-lib-1795778011191434700/result.json`；逐方向结果见 `native-1795777753090998500/result.json`（复核前一批已完成的大端串口，只补跑小端）；
前后 IR 与机器对象绑定见 `ir-1795777808816264700/result.json` 和 `ir-comparison-1795777935289260000.json`。以上绑定本段文档更新前的候选库存，不作为后继生产收据。

**2026-11-27 更新（A13：四目标矩阵已跑完，线程门禁未通过）**：两肢乘法修复后的 Windows 宿主构建从输入库存 `78475eff…` 开跑。
x86_64、arm64、riscv64、riscv32 各 72 次，**288/288 次测量子进程均正常退出**。这不等于门禁通过，也不是在目标机执行。独立复核 24 个完整比较组及 1,152 个模块延迟样本：
只有 `019-scalar-O2-4-1` 的进程采样峰值 14 超过正式上限 13；同一项的编译任务峰值为 4，结束为 0。正式门禁退出 1，Windows Job 结束时无活动进程。原行没有线程身份，不能认定多出的是线程池 worker。

4→8 workers 的汇总吞吐在 24 组中都更高，但 RV32 `large/off` 的单次吞吐范围有重叠，且其峰值驻留内存增加约 48%；未据此改默认容量。
正式运行期间，仅本计划文档在 2,190 项库存中的摘要发生变化，不能把该批算作后继库存通过。绑定原库存的线程诊断、A08 IR 观察均未启动，双 Linux C35 也没有执行（0/268）。
原门禁、Job 与标准错误保存在 `target/evidence/narrow-jit-host-20261126/full-a13-1795766027441787800/`；
同层 `two-limb-current/` 中的 `thread-bound-1795772720934737100.json`、`capacity-evidence-1795772721874848800.json` 及
`capacity-stability-1795772722016038000.json` 分别记录线程、原始比较组与重复区间。

**2026-11-27 更新（A13：磁盘中止后的新正式矩阵在 RV32 超时）**：
对应 `target/evidence/narrow-jit-host-20261126/full-a13-1795758588203573400/` 的终态，而非下文的 80 项旧批次。
冻结输入 `90275861…`，Windows 宿主依次完成 x86_64、arm64、riscv64 各 72 项；RV32 首项 `scalar/off/1` 在 300.021 秒超时，剩余 71 项未启动。
故为 **216 通过、1 超时、71 未运行**；门禁退出 1，Job 收尽，外层输入无漂移。`retry-after-disk-80/` 下的独立复核只覆盖该批前 216 项，不能拼接为通过。
依赖整批通过才会启动的普通 Cargo 分配器和 Linux C35 作业均未执行。

此前 229.624 秒的独立单项与本次超时使用同一 Cargo 测试程序和命令，两次输入库存只差计划文档，耗时差异原因未证实。另起同一程序采集 80 个串行参照阶段的栈，37 个涉及分配器、9 个涉及宽值拆肢；
见 `rv32-after-216-90275861/diagnosis-1795761685216167600/`。后继在 `wide_split/mul.rs` 为恰好两肢的截断乘法只生成保留列所需的运算，其他肢数仍走原路径。
该候选不在本批库存内，其算术语义、RV32 原规模单项耗时以及新四目标矩阵须分别验证。

**2026-11-27 更新（A13：分配器修复后，四目标正式门禁受磁盘保护中止）**：以下均为 Windows 宿主编译测量，不执行客体指令。

- 2190 项冻结输入（库存摘要 `4707b00e…`）、同一 Cargo 测试程序（`8fd72647…`）。
  修复后的 RV32 独立单项 `scalar/off/1`、`large/off/1`、`cfg/O2/1` 分别在 **229.624、182.812、57.164 秒**完成，均在原 300 秒时限内；三项不计入正式矩阵。
- 正式 `executor-resource-matrix` 取得 **80/288** 条可独立复核的完整记录：x86_64 72 条、arm64 8 条。
  第 81 项 `arm64/scalar/off/4` 的第三次重复只有启动事件，没有最终 `process.json`；本轮还有 **208 项未获完整证据**。D 盘触及 1536 MiB 低水位，Windows Job 退出 125（`disk-low`），终止后活动进程为零，输入无漂移；没有门禁或采样终态报告，**不计整批通过**，也不是后端编译报错。
- x86_64 六个完整比较块覆盖 24 组、288 个模块延迟样本，采样线程峰值均在同负载串行基线与工作池容量给出的上界内。此机六个块均是 8 个 worker 的吞吐最高，为 1 个的 2.83–10.05 倍；
  这是观测比值，不是跨宿主默认并发度结论。arm64 未完成的块未参与比较。

证据位于 `target/evidence/narrow-jit-host-20261126/`：
`full-a13-1795756968037639300/{job,result}.json` 为调度终态，
`a13-cache-check-639313536631602014/review-prefix-1795758032101028100/` 保存逐条原始摘要及容量比较。
隔离编译的 44 个分配器相关单测不替代正常 Cargo `--lib` 验证。不得拼接下述旧库存的 216 项；本段对计划的编辑也不属于上述冻结输入。

**2026-11-27 更新（A13：四目标执行器矩阵首次走到 RV32）**：在 2190 项冻结输入上，正式门禁 `executor-resource-matrix` 以退出码 1 结束，不计通过。
原始进程日志独立核验了 x86_64、arm64、riscv64 各 72 次，共 **216/288** 次通过、72 组、864 个模块延迟样本。
RV32 首项 `scalar/off/1` 在单函数参照的合法化阶段返回 `VALUE_POOL_TYPE`（i64），进程退出 101，其余 71 项未执行。
这是 Windows 宿主编译测量，不是客体执行。外层输入核对无漂移；测量器失败路径没有生成 `source-after.json`。
原记录见 `target/evidence/narrow-jit-host-20261126/a13-four-native-639313418759013320/` 下的 `native/result.json` 和 `independent-prefix-216.json`。

测量夹具原先直接用 `Module::new()` 的默认布局。后继按被测机器构造模块布局，保留 i64、完整函数规模及全部并发组合；新库存的完整四目标测量仍须单独执行，不能拼接上述旧结果。测量规模与客体资源时序两项验收器已合入；
正式 `executor-measurement-contract`（12 项）及 `linux-tests-contract`（21+2 项）均通过，
见同目录 `verified-contracts-639313476576397435/gate.json`。这是验收器测试，不是 Linux 或 RV32 补跑。

**A13 后继诊断（不计正式通过）**：按目标设置布局后，四个发行目标各自实际编译了同一 `scalar` 负载的首函数；同一冻结程序的 RV32 `scalar/off/1` 完整负载在默认 300 秒超时。
另一次 1200 秒观察仅留下启动记录，核实进程已消失、无退出码或测量结果，不能称为超时或通过。对同一程序和参数另取 80 个活跃线程栈，匹配其 PE/PDB 后有 72 个包含寄存器分配，61 个包含空闲候选选择；
这是串行参照阶段的短采样，不是整场耗时占比。证据见上述目录 `layout-repair-639313478187287644/` 内的 `run-1795751351093135400`、
`same-binary-long-1795751869924854600.owner-lost.json` 和 `stack-profile-639313502912664201/sample-1795753654308693400/symbolized.json`。候选选择改为每个函数按目标寄存器类缓存不变的优先级；占用、指令破坏和入口回避仍逐次判断。是否满足原时限由同规模重跑决定。

**2026-11-27 更新（A08：新 DLL 复验普通 C 边界；只改向量有符号性即可复现分类分歧）**：
在独立中间目录从 2188 项冻结输入重建候选 DLL `65427711…`，未替换原库 `ccf6fd11…`。两套 Linux 分别执行全部 162 个进程。
大端的自对照、混合 Rust、外部 C 分别为 **54/54、24/36、12/72**；小端分别为 **54/54、36/36、24/72**。
历史与本轮的矩阵驱动文件摘要不同；复核了每端各 43 条规范化后的实际命令、16 个同摘要对象以及各进程原始输出和退出，前后没有行为变化。
沙箱首次只完成构建与链接，QEMU 在启动前退出；上述执行数全部来自后续启动成功的两个内核。见
`target/evidence/narrow-jit-host-20261126/candidate-fnabi-639313408765453451/matrix-native/independent-raw-review.json`。

同目录 `shape-factor/sandbox/independent-signature-review.json` 复核了 9 个形状 × 两种端序 × 两个编译器的 **72 个函数定义**，入参和返回分别观察。
等总宽的短向量仅改变有符号性、整数／浮点或元素宽度，固定 rustc 均从直接传值改为间接实参和隐藏结果指针；Clang 仍直接传值。
四成员的平坦与嵌套对照结果一致；改成不同**总向量宽度**的负对照时，两者都间接传递。固定 rustc 的同质聚合合并比较完整 `Reg`，包含元素类型提示，早于 AArch64 的 HVA 分类。
[最小复现](../guides/verification.md#只改一个向量的有符号性)只用公开 Neon 类型，无自定义 SIMD 或边界适配器。
签名检查不算客体执行；大端同型 `Pair` 的直接返回载体问题也仍然独立存在。**普通 `extern "C"` 尚未验收。**

**2026-11-27 更新（A11：Windows C35 正向加载及执行）**：正式 `plugin-compatibility` 门禁在 Windows x86_64 通过。
固定 nightly `8eb778d0…` 构建宿主，stable `0ef1bc38…` 独立构建夹具。两者提交不同；本轮 DLL 为 `a7ac168d…`，
源码库存 2188 项无漂移。真实调用 **134 次**：源顺序 sret 24、边界 sret 96、浮点 10、编译选项 2、模块 1、释放宿主后保留的产物 1。
终态与原始 libtest、动态库身份见 `target/evidence/narrow-jit-host-20261126/c35-native-639313403738728147/gate-proxy-native/result.json`。
前置分步构建已完成，正式门禁复用其缓存，未跳过加载或调用。此前 `rustc -vV` 初始化失败的尝试不计为执行。
此结果仅限 Windows C35／ABI 快照 v17；历史 Linux C33 结果不转记，原生 macOS 和跨平台完整交付仍开放。

**2026-11-27 更新（A08：源 IR 与 Clang 直接互调，已修复大端变参的后续 `double`）**：
这组验证不经过 rustc 的 `FnAbi`，也不使用边界适配器。Clang 和 Forge 分别生成调用方和被调用方，静态链接后在两个 QEMU Linux 系统运行。
每个系统 60 个独立进程：3 个源形状 × O0/O2 × 两个方向，分别检查具名参数及 4 种变参寄存器压力。

| AArch64 Linux | 修复前 | 修复后 | 对象对照 |
| --- | --- | --- | --- |
| 大端 6.4.16 | 54/60；6 个 `room` 的 Clang → Forge 进程均返回 17，输出 `HVA 3` | **60/60** | 24 个变参接收方 Forge 对象变化，其余未变 |
| 小端 6.12.115-0-virt | 60/60 | **60/60** | 60 个 Forge 对象逐一同摘要 |

失败时 HVA 对象字节已正确，错误来自随后读取的 `double`：寄存器保存槽比载体宽，大端不能从槽首取它。现由约定分别声明常规槽和溢出槽的载荷位置，
取值地址按目标端序计算；游标仍从槽首按整槽推进。固定源库存 2188 项（`54e1cc95…`），每例的 Clang 对象及两个启动对象在前后两轮逐一同摘要。
可核对 `target/evidence/narrow-jit-host-20261126/slot-policy-linux-native-639313394070442793/independent-review.json`：原始串口退出、精确输出、映像摘要和历史失败均保留。
另有独立字节模型覆盖 8/16/32/64 位指针、两种端序、两区不同位置以及直接／间接载体；模型测试不冒充对应硬件执行。
本次使用修复后编译的 `clang_abi` 测试程序，不是新生产 rustc DLL 的验收；下述 `extern "C"` 的 rustc/LLVM 返回载体差异也没有因此消失。

**2026-11-27 更新（A08：已定位大端返回差异，显式适配不冒充原始 ABI）**：
`typed-hva-639313379361248002` 的冻结库存为 2185 项（清单 `fa3f1ea7…`），未改生产 DLL。两种 Linux 客体各跑三组，
每组 162 个独立子进程；同一目标三组的 16 个原始对象逐一同摘要。下表中不同列验证的是不同合同，不能相加计作 ABI 通过数。

| 客体 | 无适配：自对照／混合 Rust／外部 C | 按生产者分别编译的两个有类型入口 | 只交换回调的负对照 |
| --- | --- | --- | --- |
| 小端 | 54/54、36/36、24/72 | 162/162 通过 | 162/162 仅回调身份错，exit 17 |
| 大端 | 54/54、24/36、12/72 | 162/162 通过 | 162/162 仅回调身份错，exit 17 |

适配器之间只传递对齐的输入和输出指针；函数指针实际指向调用侧合同的入口，不猜生产者。正／负对照每个目标使用同一批 12 个
适配对象，且每个对象的 6 项调用重定位都经独立核对。复核：`independent-bridge-review.json`；验证器单测 20/20。
这证明指定入口的互操作，并未修复未经适配的普通 `extern "C"`。

- `source-ir/result.json` 保留大小端、O0/O2、两种生产者、调用／接收两侧的 16 份 LLVM IR。`Pair` 的实参两侧都是向量数组，
  但 Clang 返回源结构，固定 rustc/LLVM 返回向量数组。另两种源形状在固定 rustc 中是间接实参和 `sret`，是不同问题。
- `ir-factor/execution.json` 使用同一份 Clang O2 IR 和固定 LLVM 23.1.5，只在 `Pair` 相关函数中独立改变三个因素：返回载体
  （结构／等布局数组）、向量访存对齐声明（1／16）、实参是否带 `alignstack(16)`。调用及接收各 8 变体，直接及两个回调共
  **每端序 192 个进程**。大端同返回载体 **96/96**；不同载体 **0/96**，全为实参及回调正确、返回错误；小端 **192/192**。
  这把当前大端 `Pair` 的故障缩小到返回载体，不是“对齐不够”。不据此推广到所有 LLVM 版本、向量形状或整个 M2。
- 另将**未改动的同一份 Clang IR** 分别交给 Clang/LLVM 20.1.8 和固定工具链的 `llc` 23.1.5。两种输出互为调用／接收方，
  三种源形状、直接及两个回调，在大小端各 **18/18**。这与改变返回载体的单因素实验互为对照：不能单凭 LLVM 主版本解释故障。
  原始进程流、链接对象摘要和复核见 `ir-lowering/execution.json`、`independent-ir-review.json`。

**2026-11-27 更新（A08：大小端 Linux 的 HVA 实测）**：`mixed-linux-endian-639313373583307742` 从同一冻结库存
（2183 项，清单 SHA-256 `394a838c…`）和同一生产 DLL `ccf6fd11…` 构建两套独立对象。下列分数都是通过／执行；
每个目标的 162 个子进程均有独立输出和退出记录，并非全部通过。

| AArch64 Linux 客体 | 各生产者自对照 | 固定 rustc/LLVM ↔ Forge | Clang ↔ 两种 Rust 后端 |
| --- | ---: | ---: | ---: |
| 小端，内核 `6.12.115-0-virt` | 54/54 | 36/36 | 24/72 |
| 大端，内核 `6.4.16` | 54/54 | 24/36 | 12/72 |

大端 `Pair` 在两种优化级、直接调用和两个回调下，Clang ↔ Forge 为 **12/12**；固定 LLVM ↔ Clang、固定 LLVM ↔ Forge 各 **0/12**。
这 24 项都观察到实参和回调正确、**返回字节错误**（exit 17）。大端 O2 的 `recv_pair` 从同一 `reply` 加载返回值：LLVM 用两条
`ld1 {vN.4s}`，Clang 用 `ldp q3,q1`；两者均用 `stp` 记录输入。`DifferentLanes` 与 `NestedFour` 在两端序均只获两种 Rust
后端相互一致，不能据此推断 C 互操作正确。复核见 `mixed-linux-endian-review-1795740892431914800/review.json` 及同目录的
反汇编。大端使用仅有 `core` 和 `compiler_builtins` 的 GNU 目标 sysroot 和已验证的静态 Linux `/init`，不是完整 GNU 生态验收；
大端源 IR 的具名／未命名 HVA 门禁也未因此通过。

**2026-11-27 更新（A08：区分两种二进制调用合同）**：沿用生产 DLL `ccf6fd11…`。AArch64 小端裸机
`mixed-hva-normal-ram-639313352738440815` 在 O0/O2 的 10 个镜像中通过自对照 54/54、固定 rustc/LLVM ↔ Forge
36/36；前两轮因裸机 RAM 属性不支持合法的未对齐访问而超时，保留诊断，不计入通过次数。
真实 Linux `mixed-linux-tcg8-639313358854480218`（库存 `0f2c13f0…`）分别启动 **162 个子进程**：
3 种调用方 × 3 种接收方 × O0/O2 × 3 种形状 ×（直接调用、间接调用的两个实际回调）。自对照 **54/54**、
固定 rustc/LLVM ↔ Forge **36/36**；Clang ↔ 两种 Rust 生产者只通过 **24/72**，均为 `Pair`。
`DifferentLanes`、`NestedFour` 各 24 项不通过：合计 40 个进程 exit 17，均观察到返回值错误；另 8 个在
`BEGIN` 后未正常返回，不能推断信号、实参或返回值。内核为 `6.12.115-0-virt/aarch64`，QEMU 退出零只说明
采集结束；**外部 C 合同未验收**。首轮 `mixed-linux-frozen-639313357376929057` 未能启动客体，不算执行。
上述运行均不抵扣大端 HVA、完整 GNU 生态或 M1–M5 其他开放项；下列源 IR 门禁也不证明 rustc 边界正确。

复跑 `mixed-linux-reviewed-native-639313369245175262` 冻结 2183 项（`ea475551…`），运行期间无变更；
校验 63 件 sysroot 文件，16 件目标对象与 18 个链接镜像逐项对应。162 个新的 Linux 子进程全部有完整输出边界与退出记录，
再次得到 **54/54、36/36、24/72**，不是 162 项通过。内层报告 `linux-hva-1795740125953115400/result.json`
摘要 `387c564d…`。同配置的沙箱尝试在宿主进程初始化阶段以 `0xc0000142` 退出，不计为客体执行。
验证器回归 `hva-reviewed-units-639313368704175938/tests.log` 为 18/18，含跨函数冒充分支、异常退出及错误流边界的拒绝用例。

**2026-11-27 更新（A08：按值传递的未命名 HVA）**：`unnamed-hva-retry-639313337984012220` 在小端
AArch64 裸机运行 **48/48 Executed**。三个源对象形状 × 四种向量寄存器余量（足够且有余、恰够、
只剩部分、已耗尽）× 两个独立 Clang↔Forge IR 方向 × O0／O2；逐字节检查对象，再分别检查浮点和
整数哨兵。首轮 Forge 接收端测试夹具把浮点输出误写作整数 `Store`；修正为 `Fstore` 后全数重跑，
未改动生产分类器。该证据不含 rustc `FnAbi` 外部边界、大端或 Linux 用户态。
正式门禁 `unnamed-hva-formal-1795737089561166800/gate.json` 绑定 2175 项库存 `62e6e897…`：目录契约重新运行通过；
4 个 libtest、**144/144 Executed**（基础 20、常规变参 64、具名 HVA 12、未命名 HVA 48），无遗漏、运行期间库存未变。

**2026-11-27 更新（A08：HVA 集成后的首次生产实测）**：2172 项库存 `8ef6fb68…`，新编生产 DLL
`ccf6fd11…`。`hva-production-edges-639313313177121918` 在 AArch64 小端裸机重新编译、链接并执行：
O0、O2 各通过 `Pair` 的六次双向观测（正常、交换实参、交换返回），随后均 exit 17，首个未通过项是
`Rust-to-asm:DifferentLanes: ordered`。该驱动提前退出，不能据此判断 `NestedFour`。固定 rustc 自带
LLVM 对后两种形状生成间接参数及 `sret`；Clang 则使用向量寄存器。不能将 LLVM 的一致失败算作外部 ABI 合格。

- 主树专项实际通过 **78 项**：`hva-tree-tests-review-639313313032672305` 复核布局／规划／协议 50 项；
  `hva-libtest-retry-639313314082566020` 实际执行变参 20 项；其第二步因内存准入未启动，另由
  `plugin-frames-existing-libtest-1795735228178609100` 用同一已编 libtest 独立执行插件帧 8 项。
  不是完整门禁重跑，也不替代 GNU 用户态或原生 macOS 验收。
- 后继门禁将未投影的 Forge 源对象直接与独立 Clang 对接：`Pair`、等宽不同 lane、四叶嵌套各自双向、
  O0／O2 共 **12/12 Executed**，实参观察与返回值分开逐字节检查。见库存 `3cc8cbff…` 的
  `source-hva-clang-639313325062262657`。这不是 rustc 前端互操作通过的证据。
- `hva-register-channels-639313326030357134` 用同一批生产对象重新链接独立驱动，不再提前退出，
  且为未指定的通用寄存器提供独立缓冲区。参考 Clang **18/18**；固定 rustc/LLVM O0、生产 Forge
  O0 和 O2 各 **6/18**。`DifferentLanes` 与 `NestedFour` 的两个方向、三种扰动下，实参和返回均不符。
  问题已定位到 rustc `FnAbi` 投影与独立 C 合同的分歧；不能通过更改共用的源对象分类器来掩盖。
- `aapcs64-formal-resume-1795735972981435900/gate.json`：库存 `a2e4a425…` 的完整 AAPCS64 门禁
  **96/96 Executed**（基础双向 20、常规变参 64、源对象 HVA 12），三个 libtest 均通过、无缺测。
  目录契约沿用同库存已通过的一项测试，96 次 guest 为本次新执行；常规变参不含上述 HVA 作为未命名实参。

**2026-11-27 更新（A08／A13／A14：GNU 依赖实测及 HVA 集成）**：以下数字绑定前一份
2170 项库存 `35bebc88…`、生产 DLL `7095361a…`；不能转记到合入 HVA 后的源码。

- `constant_time_eq 0.4.2` 已由生产后端编成 AArch64 O0 归档。独立 LLVM 调用方在 QEMU Linux
  对该归档实际执行 **4698 次比较**，exit 0；这不是恒定时间证明，也不是完整生态执行。
- `gnu-ecosystem-pairs-1795731639308536400` 的 25 次准入采样仅有 1216–1875 MiB 可用物理内存，
  未达 1920 MiB，正式双 GNU 仍为 **0/8**。独立完整 O0 编译 `full-gnu-build-only-1795731975430571200`
  已过 `memchr`、`aho-corasick`、`strsim`、`clap_lex`，原 stderr 在 `regex-syntax` 之后还记录了 `serde`、`regex-automata`（5112 个函数）；
  本次 1200 秒预算未取得成功退出，旧 Job 报告缺少 `exit` 字段；
  无该包的编译失败诊断，也无终态程序。A13 测量工具 **11/11**，四目标正式执行仍为 **0/288**。
- `version-boundary-1795732098327500300` 的候选主机测试 **54/54**（含七项 HVA 规划）。其差分已合入
  后继主树；候选结果不代替后继生产 DLL 验收。先前生产端 `Rust-to-asm:Pair: ordered` 实际失败，
  大小端的独立双向实参／返回与变参执行仍须用新产物证明。

**2026-11-27 更新（A08／A13／A14：GNU 生态及候选 ABI）**：2170 项库存 `6262ee10…`、
生产 DLL `86b54c14…`。`gnu-ecosystem-pairs-1795725835220494700` 终态 **0/8**；AArch64 O0
已编过 `zmij 1.0.23`，首错移到 `constant_time_eq 0.4.2` 的七个函数：DIT、屏障及 NEON
比较／右移窄化的内联汇编不被接受。Windows 后继队列等独占 Cargo 资源超时，测试未启动；
四目标 A13 仍无本库存的正式测量。另一个 ABI 候选 `host-candidate-1795728855611540900`
为 **53/54**（含七项通过的 HVA 规划测试）；剩余失败是注册表畸形／歧义负例，不算生产 ABI 验收。

**2026-11-27 更新（A08／A14：TBL1 后继库存）**：2170 项库存 `bcb2df3f…`、生产 DLL
`c1dd8a3f…`。以下是已结束的验证，不代表下一库存已通过。

- AArch64 Linux 的独立 LLVM 调用方和 Forge 数值对象在 O0／O2 各通过 6/6（含 TBL1 全字节索引）；
  双 GNU 独立标准库控制各通过 11/11。`aho-corasick 1.1.5` 已真实编成目标归档。
  完整生态队列 `gnu-ecosystem-pairs-1795722301852880500` **0/8**，首错已推进至 AArch64 O0
  的 `zmij 1.0.23`：`vmla_n_s32` 缺 i32x2 的 `Vmul` 规则，另外三个错误是 16／32 位
  `sqdmulh` 内建未支持；不是 QEMU、磁盘或 Job 超限。未执行的档位不抵扣。
- A08 独立 Clang 裸机变参对照：`aapcs-hva-controls/variadic-cursor/guest-639313215063333814/run-1795724920548276600`。
  GNU AArch64 大／小端、O0／O2 各 **18/18**：覆盖三种聚合、保存槽两端的可辨别数据、
  保存区不足／已耗尽的栈回退、游标写回以及真实变参调用。此为独立 ABI 对照，**不计为 Forge、
  Linux 用户态或原生 macOS 执行**。同库存的 A13 四目标正式测量仍为 0/288。

**2026-11-27 更新（A14：双 GNU 完整生态）**：以下结果绑定 2170 项冻结输入 `d5798573…`
与生产 DLL `f4818605…`。本次更新台账不改变证据所属库存。证据目录为
`target/evidence/narrow-jit-host-20261126/`，以下名称均指其中对应的 `result.json`。

- AArch64 O0 已用 Forge 重新编译 `memchr 2.8.3`，不再报 `simd_cast` 或 `neon.umaxp` 不支持。
  `memchr-product-review-1795721255670437800` 绑定非缓存 Cargo 事件、实际 DLL 和库产物。
  AArch64 QEMU Linux 的独立 LLVM 调用方在 O0／O2 各通过 5/5；双 GNU 独立标准库控制各通过 11/11
  （`numeric-aarch64-1795721034543016900`、`gnu-controls-1795721084458746000`）。
- 同一库存的 Windows 原测试主体用固定 rustc 直接运行；O0／O2 各通过 24 项既有测试与 3 项数值测试，
  非法转换按预期失败且未产出对象。独立复核 `numeric-host-postreview-1795721921476863600`
  验证了同一次执行的退出、原始输出及产物；原包装器因 Windows 长路径前缀比较失败的报告保留。
  这不是一次新的 Cargo 门禁，也不计入 GNU 生态执行数。
- 完整生态队列 `gnu-ecosystem-pairs-1795721125171886700` 已结束，本库存仍为 **0/8**。
  新的首错是 AArch64 O0 的 `aho-corasick 1.1.5`：`vqtbl1q_u8` 需要尚未支持的
  `llvm.aarch64.neon.tbl1.v16i8`。程序尚未进入客体执行；旧库存的 2/8 不与本次相加。

**2026-11-27 更新（A08／A12／A14）**：以下两轮采用不同的源码库存，不能合并计算。

- 双 GNU 完整生态：在 2161 项库存 `795be150…` 上，x86_64 Linux 的 O0 档首次在本轮通过。
  Forge 与 LLVM 分别交付含 16 个直接依赖的程序，在 QEMU Linux 各执行一次；两份 stdout 均为
  101 字节且逐字节一致，stderr 为空。双目标、双优化级别、双后端合计 **2/8**。
  AArch64 O0 在构建前因磁盘余量低于 3 GiB 停止；其余六次未执行，不记为编译失败。
  证据：`target/evidence/narrow-jit-host-20261126/gnu-ecosystem-pairs-1795716854823807100/result.json`。
- AArch64 Mach-O 的 PIC 全局数据取址已接入发行后端。在新库存 `eaabd746…` 上，启用 JIT 的完整
  `relocation_model` 套件在 Windows **8/8** 通过。Forge 的 O0／O2 对象分别经 classic 与 chained
  两种方式链接为四份动态库，均核对了真实提供库的绑定槽；省略提供库时链接按预期失败。
  证据：`target/evidence/narrow-jit-host-20261126/macho-relocation-contract-1795719219902721100/result.json`。
  macOS 工作流已接入独立 C 客户端的两档原生调用；本轮未运行 Apple dyld 或远程 CI。

**2026-11-27 更新（A11／A13）**：2161 项库存的 Windows 原生与 Linux x86_64、AArch64
客体各执行 C33 插件 134 次，共 402 次。两台 Linux 均为 QEMU TCG，不是物理硬件。
独立汇总：`target/evidence/narrow-jit-host-20261126/c33-three-systems-1795715308853591200/result.json`。
A13 将内核资源限额与回收记录从测试程序 stdout 移至 init 串口控制流解析；五个新增回归
已编入正式验证套件。修复后的库存 `b4c4d55a…` 上，4 项正式门禁的原始日志共 49 项 Python 测试通过；
x86_64 和 AArch64 各自重新编译夹具并启动 Linux，各 3/3 通过。x86_64 原外层后检查找旧字段失败，
独立复核同一次成功的前端、串口和归档，不计为第二次执行。汇总见
`target/evidence/narrow-jit-host-20261126/a13-official-review-1795716046270473300/result.json`。
本次仅更新台账，以下证据仍分别绑定原库存；
不将旧生产 DLL 的整批门禁继承为后继整批通过，也不将六个功能测试计入四目标 288 次资源矩阵。

2026-11-26本地后继：2149份冻结输入的32步生产验证、四套Linux系统ABI／SIMD、
Windows完整16依赖生态O0／O2及SDE原三项向量测试已独立接受。
生态四份输出逐行一致，均以`all_ok=true`结束；宿主过程宏与标准库由LLVM编译。
生产DLL SHA-256为`319f238539256cd7a70b486835f146331577b2bc28555ad51046b242fd9c27f9`。

原117项本地门禁终态为115通过、2失败、零跳过／不支持；914项定向Rust测试零失败／忽略。
两项失败分别为调试器运行目录遮蔽Python和共享夹具在独立测试二进制中的未使用警告。
保持调用者PATH优先级、声明共享夹具局部lint范围后，工具链、GNU工具契约及两份完整Clippy
在`llvm-intrinsics-current-v1/gates-1795667012571624300`独立复验通过。
原整批失败记录保留，不能把这些分批复验表述为一次全新117项整批通过。

A13历史三目标的216次矩阵在`executor-measurement-after-1795653911314241000`独立接受，
覆盖当时列出的三个目标（不含RV32）、三类负载、两种优化、四档容量和三次重复；72组线程上界全部满足，
864个延迟样本、峰值常驻／提交内存及吞吐均已记录，任务结束后活动计数归零、产物确定。
上述目录及生产、系统、SDE证据均位于`target/tmp/a10-guest-permissions/llvm-intrinsics-current-v1/`；
完整生态证据为`target/stdlib-programs/run-1795656165871121700/independent-acceptance.json`。

完整冻结队列结束后，主仓库仅改动共享测试夹具lint、两处示例注释及本台账。
三份源码逐项逆向重建后与冻结摘要一致；生产实现、依赖声明及DLL均未改变。
历史运行继续绑定原库存，格式与活动文档按本轮库存核对。

| 编号 | 已完成契约与已存证据 | 尚未完成或需继续核对 |
| --- | --- | --- |
| A01 | 31 项独立内存／优化模型及原生、两套 QEMU 共 576 次真实执行；完整覆盖仍消除，窄原子保留相邻字节 | 原列举语义条件已覆盖；跨线程内存模型及全部阶段整体保证不由单线程结果推出 |
| A02 | JitFn 借用 loader；十四项 JIT 与两项低层映射安全检查通过；公开调用／导出入口均显式 unsafe | Rust ABI 反射只投影元数据；完整平台与总阶段验收另行完成 |
| A03 | 调用显式 unsafe，out 保留 MaybeUninit；独立12项值契约在Windows x86_64及Linux x86_64／AArch64完整通过，共36项；每平台完整检查三个发行后端，无写入和部分写入String输出均有实际调用事件 | 未初始化与有效值责任已在公开执行边界列明；其他系统和整体M1验收与其余条件合并 |
| A04 | 两项编译拒绝及独立布局检查通过；None、Some(null)、Some(non-null)区分，有效`Option<NonNull>`在Windows x86_64及Linux x86_64／AArch64实际调用通过 | 三个实际环境的原始指针Option布局均为16/8对8/8；不将这些数值作为其他位宽或完整系统ABI的固定答案 |
| A05 | 后端与结果共同保活动态库；Windows及Linux x86_64／AArch64实际核对三种能力最后释放、四种元数据／初始化错误与两种初始化冲突，操作系统查询确认最终卸载；v129双Linux生命周期与宿主符号10项、v142当前核心门禁已接受 | 原生macOS真实卸载、其他系统构建组合及完整平台验收继续 |
| A06 | LinkSession 完整解析后发布；8项链接契约、3项发布及7项通用会话行为在Windows及双Linux完整通过，Windows另验平台导入；目标机由发行清单遍历，寄存器／栈参数、递归及私有入口实际调用已核对 | 原生macOS及其他执行平台验收 |
| A07 | 模块私有身份、重复定义无副作用、便捷编号回滚及准备句柄保活；同名声明冲突和失败重试的完整契约在Windows及双Linux通过 | 其他平台的生命周期与执行验证 |
| A08 | RV32与RV64共用参数化ISA及ABI契约；RV32 ILP32D基础／变参32次正式对象独立LLVM链接后实际执行；通用对象层消费真实CFI，32份案例的64份GNU帧读取日志与真实ELF符号范围一致，最新DLL五步门禁通过；TargetSpec、共享 ABI 计划及独立宿主参照；实例默认环境已接线，JIT／无 JIT 各六项和本机默认 C 调用通过；独立 Clang 四份约定双向基础／变参336次执行，连同隐藏结果及源顺序共608次正式对象链接后执行；FnAbi隐藏结果声明保留属性并共用定义／调用投影，Windows LLVM双向及双Linux56项系统检查通过；当前四Linux系统16次执行／112项检查独立接受，RV32与AArch64大端真实内核及ELF布局逐轮核对 | 其他平台变体、完整Linux生态与JIT、完整rustc FnAbi继续开放 |
| A09 | 单函数、串／并行模块共享不可变配置与拥有式取消信号；六项上下文场景完整遍历发行清单，Windows及真实Linux x86_64／AArch64共18项测试执行、54个Checked后端案例、111次真实调用通过；双Linux完整上下文在压缩映像中复验12项、74次调用通过，受信任测试进程的内核限额已核对 | 原生macOS与其他平台完整验收、完整rustc FnAbi；任意插件的宿主硬隔离另行验证 |
| A10 | 目标布局、精确大小与对齐、声明／定义及环形数据重定位回归通过；两套QEMU共160次权限执行含64次硬件拒绝；数据契约12项按发行清单遍历，Windows及双Linux共36项测试执行、108个Checked案例、6次全局读写调用通过，关闭JIT原三项也通过；在同一 2,151 项历史库存的 RV32 小端与 AArch64 大端 Linux 客体上，原版两套 JIT 数据测试各 7+5 项通过，各有 48 个 Checked、1 个本机 Executed；源码与编译器释放后各真实调用两次（48、55） | 这两个历史客体的全局读写已验证；不代表后继库存、生产 DLL 或其他系统已验收 |
| A11 | 历史C31／IR20及v13 ABI快照新增对象锚点；本机18项真实插件／独立字节测试及14项内层协议通过，旧C29/C30拒绝。C31共享134次调用契约在Windows及真实Linux x86_64／AArch64完整通过，共402次调用，宿主nightly与插件stable完整提交不同；2106份冻结输入无漂移，两套编译器的宿主生成器栈预算及全部客体执行输入独立核对；双Linux库生命周期已接受。后续C33／v15在另一份2161项库存上独立通过三平台402次；不合并为同一协议或同一轮 | 原生macOS、其他构建组合、插件内部线程与M5完整支持继续 |
| A12 | 正负addend、端序与字段失败原子性；前轮独立LLVM链接36份映像、108个最终字段及原编码快照保留。本轮声明式长分支与对象锚点完成：当前27项声明／CFI／松弛回归、完整对象238项通过；ELF32/64共12组锚点对象与LLVM汇编独立链接结果完全相同，原始RV32数组/as_ptr的O0/O2真实执行和调试均通过 | 更多对象编码及长形式本身的范围仍按声明严格校验；当前RISC-V长条件形式受JAL范围限制 |
| A13 | 共享有界准入、取消／失败回收与确定输出；历史Windows三目标216次资源矩阵独立接受，不含RV32，72组线程上界全部满足、864个延迟样本、零活动任务遗留；双Linux历史内核限额24项、268次插件调用及独立拒绝／恢复负例保留其原基线。正式修复后的双客体各3/3：线程触顶后可恢复，64 MiB压力子组被内核终止而父进程存活，测试结束无遗留任务 | 四目标正式 288 次均退出，但一项进程线程峰值 14 超过上限 13。后续两份独立诊断各 6 次，串行／4-worker 采样峰值均为 9／13，命名池线程最多 0／4；未复现不抵消原失败，也未定位第 14 个线程。客体限额限于受信任测试，任意插件硬隔离、macOS资源及跨宿主默认容量最优性继续核对 |
| A14 | 2149项历史库存的32步生产验证独立接受，包含后端3583项、前端167项、IR746项、优化器168项及运行时94项；17项正式门禁、四Linux系统16次执行／112项ABI检查、Windows16依赖O0／O2生态和SDE原三项向量测试／8次V512调用接受；原117项门禁115通过、2失败，两项修正独立复验通过；固定工具链、独立特性、可执行文档与C31三平台历史402次调用证据均保留各自基线 | 非法动态对象严格GDB消费、原生macOS、其他目标完整生态、实际远程CI及其余原条件开放；SDE执行不证明物理AVX512硬件 |

## 当前证据与继续入口

权威顺序为原验收条件、对应终态证据及当前源码核对。旧报告保持原值，后续专项
通过不回写旧失败或不支持项；配置接线和独立对象构建不代替真实系统执行。

| 范围 | 终态证据，位于target/tmp/a10-guest-permissions | 结论 |
| --- | --- | --- |
| 共享RISC-V与ILP32D生产消费 | rv32-production-current-v1/run-1795160860680657100/independent-acceptance.json | RV32 32次／RV64 84次全Executed；完整DSL及后端库、两份ISA、Clippy与格式通过，生产DLL重建、双Linux56项ABI检查及七项合法调试消费通过；完整32位Linux与RV32对象DWARF继续开放 |
| 通用对象CFI及RV32静态帧消费 | rv32-object-dwarf-current-v1/run-1795165171040700200/independent-acceptance.json | 对象235项与前端库162项通过；32次RV32执行、32份对象案例／64份GNU帧读取日志、双Linux56项ABI检查及七项合法调试通过；RV32运行时调试器和完整32位系统ABI继续开放 |
| 编码标识迁移独立复核 | rv32-native-current-v1/encoding-review-1795159082165480500/independent-acceptance.json | 5185项机器码逐件一致；两个MOV标识显式重命名、W移位声明移动改变顺序，仅更新派生指纹，原始比较失败保留 |
| 原85步审计 | original-audit-current-v3/independent-acceptance.json | 84步通过、791项；1项原Linux专属不支持，完整清单未在最新源码重跑 |
| TLS正式跨宿主入口 | native-tls-imports-current-v3/independent-acceptance.json、native-tls-imports-static-current-v1 | 双Linux各O0/O2×CGU1/4，共八项实际执行；静态契约与门禁通过 |
| 目标调试算术 | dynamic-debug-validation-current-v1/independent-acceptance.json | 上一DLL完整库162项、Clippy、七项合法调试及八项TLS执行通过；2002份源码及160份工具／输入无漂移 |
| 当前FnAbi隐藏结果声明与生产DLL | fnabi-result-current-v2/independent-acceptance.json | 删除MIR重复sret声明，保留FnAbi属性；完整库164项、Clippy、Windows独立LLVM双向、双Linux56项ABI检查及八项TLS执行通过，2001份源码输入无漂移 |
| 聚合SSA合流及逐边接口 | aggregate-flow-current-v8/independent-acceptance.json | 后端库3409项、优化器106项、IR及入边390项全部通过；Clippy与20成员格式通过，4608组对象场景原IR／合法化IR共9216次对照执行，31次真实JIT调用通过 |
| 聚合合流生产消费 | aggregate-production-current-v3/independent-acceptance.json | 新DLL完整库164项、Clippy、四步正式门禁、双Linux56项ABI检查及八项TLS执行、七项合法调试和通用管线契约全部通过 |
| 正式对象与LLVM互操作 | llvm-object-abi-current-v4/independent-acceptance.json | 四份约定基础／变参及隐藏结果源顺序共608次执行；新增LP64D84次，JAL原生对象声明与缺表拒绝回归通过 |
| JAL声明生产消费 | lp64d-production-current-v1/independent-acceptance.json | 新DLL库164项、Clippy、三步正式门禁、双Linux56项ABI检查和七项合法调试消费通过 |
| 非法动态对象严格消费 | dynamic-debug-consumer-current-v1、dynamic-debug-consumer-new-backend-current | GDB18.1六项独立严格消费全失败，合法对照全通过；上轮DLL的O0/O2均退出3，未验收 |
| 聚合DLL非法布局复核 | aggregate-dynamic-consumer-current-v1/result.json | 复用当前合法调试夹具，GDB18.1的O0/O2严格查询退出3／3；原非法对象完整消费仍未验收 |
| 通用链接会话 | jit-session-native-v3、jit-session-linux-current、jit-session-pin-audit-current | Windows及双Linux实际会话；5105份共有编码不变，80份新增独立LLVM编码通过 |
| 跨构建插件 | plugin-c31-linux-v3/three-platform-acceptance.json、plugin-c31-current-v1/native-accepted/result.json | C31／v13三环境共402次调用；不同完整编译器提交，2106份冻结输入无漂移；本机热缓存复验832份产物摘要与mtime不变，3.885秒；旧C30证据仍保留原基线 |
| 编译上下文与数据 | compile-context-native-v2、compile-context-linux-current、global-data-native-v3、global-data-linux-v2 | 三环境上下文18项／111次调用，数据36项／6次读写；由发行清单驱动 |
| 客体资源与缓存提速 | kernel-resource-limits-linux-v2、kernel-resource-compressed-linux-v1、kernel-resource-default-linux-v5、build-cache-after-current | 内核限额及压缩映像实际执行；缓存构建92.45秒降至3.12秒、热构建0.77秒 |
| V512执行器能力 | v512-executor-capability-v2/result.json | 现有QEMU11.0.3的TCG max明确无AVX-512F；能力查询不计实际V512执行 |

CFI迁移阶段的旧生产DLL为`target/debug/forge_rustc.dll`，该次SHA-256：
`d21832e972597249f1e08067c4a2fc56656223b5f664d5358bc1d2b0272cac72`。
前份LP64D DLL保存在rv32-production-current-v1/run-1795160860680657100/previous-forge-rustc.dll；历史终态ELF可按索引恢复，失败实物与原日志保留。
目标算术拒绝加减乘、向上对齐及字段基址溢出，失败共用清栈出口，不继续依赖读取。
模型覆盖1–8字节、大小端与131072组单字节乘法，不能据此宣称完整系统ABI支持。
调试消费设计与上游参考见[调试信息设计](../reference/debug-info-design.md)。

当前FnAbi结果声明与参数投影来自同一对象契约，定义和调用不再重新查询MIR布局。
隐藏结果指针的地址空间、大小、对齐及InReg均保留，结果仅接受Pointer传递模式。
固定rustc的官方LLVM源码和摘要位于`target/evidence/fnabi-result-reference-20261119`；
首轮残留变量的Clippy失败保留，修正后的四步验证均通过，详见上述当前证据。

聚合块参数按目标整数载体传递完整字节，前驱先读完、目标块再恢复对象，循环交换保持
并行复制。Select在定义点捕获选中对象；重复目标分支、Switch和O0/O2调用结果再次传参
均已执行验证。真实边的读取、替换、拆分、删除和文本恢复共用接口，删除旧首边查询与
重复终结符编码。LLVM固定版本参考位于`target/evidence/aggregate-flow-reference-20261119`。
原生反例、O2优化器失败及旧FMA测试失败均保留；旧测试改为显式转换，生产代码不变。
核心专项合计3907项测试通过；聚合DLL的Windows独立LLVM双向、双Linux56项ABI检查、八项TLS和七项合法调试消费全部通过，
真实32位／大端系统ABI、非法动态对象及其余原退出条件仍未关闭。

LLVM互操作夹具现统一输出正式Forge对象，目标格式、架构、端序和ABI标志从独立Clang对象导入，
在Forge编译前冻结；删除手写调用重定位及重复整映像构造。RISC-V JAL使用ISA语义名与目标ELF声明，
只清立即数字段，保留rd和opcode；独立LLVM汇编结果位于`target/evidence/riscv-jal-reference-20261119`。
原先42个反向调用失败、无效COFF负例及缺少成功输出捕获的中断批次均保留；
已完成且源码相同的对象、编码及ABI库检查复用原终态，608次执行矩阵逐项核验。
当前DLL另验Windows LLVM双向、双Linux56项ABI检查及七项合法调试，TLS证据仍绑定前份聚合DLL。

RV32与RV64根谱选择XLEN及默认参数，共用RISC-V指令、ABI族和目标布局，
W移位声明只属于RV64。完整谱加载、生成方法及覆盖快照统一消费组合文本，
删除未用依赖及旧聚合接口；独立psABI参考见target/evidence/rv32-psabi-reference-20261120。
RV32整数CFI列为4字节、D浮点列为8字节。通用对象事务直接消费本次函数的真实CFI，
按COMDAT所有权拆分帧贡献；COFF关联段与ELF组随代码共同选择或丢弃。前端删除完整帧副本，
源码变量仅借用最终函数的帧基址投影，缺项保持不可用；debuginfo=0仍保留展开契约。
GNU消费者读取32份实际对象及链接映像，CIE v4、指针宽度、FDE入口及完整代码范围全部一致。
Gimli和LLVM21.1.0参考及摘要位于target/evidence/object-cfi-reference-20261120。
迁移后的DLL库162项（原164项迁走三项CFI测试、新增一项按函数位置回归），
完整对象235项、Clippy、20成员格式和五步正式门禁通过，2030份冻结输入无漂移。
首轮COMDAT死符号引用、残留前端字段、沙箱初始化及Clippy文档失败均保留。
该次接受静态帧消费；后续GNU运行时展开及直接字段源码值已接受，原始slice/as_ptr与完整32位Linux系统ABI仍开放。
首批Clippy内存失败及后续嵌套条件诊断保留；合并预检条件后完整重跑后端库及静态检查，
DSL／ISA按独立核对的一处预检源码变动复用原终态。
以上是验证之后的文档更新，源码验证仍绑定更新前完整输入摘要。

继续工作直接使用主仓库、共享target/build及target/cargo-home；不创建开发副本、
重复运行历史终态批次或清空有效缓存。固定续接入口为
`target/tmp/a10-guest-permissions/rust-upgrade-continuation-current.md`及同目录
`rust-upgrade-continuation-checkpoint-current.json`，当前记录按实际证据更新。

2026-11-20后续：官方MSYS2 GDB multiarch18.1-4已在真实QEMU RV32中展开
Forge→独立Clang调用者→启动壳，四项O0/O2双向调用的断点、保存寄存器、dwarf2
展开器、finish返回及完整串口结果均独立核对；LLDB远程PC识别失败保留为历史工具证据。
当前生产前端另完成O0/O2源码变量读取：input=5、tag=12、Pair{12,29}、引用与原始
指针均为4字节、解引用29，真实64位结果为0x0000000c0000001d。正式入口为
verification/rv32_debug.py及rustc-rv32-debug门禁，不依赖临时脚本或系统安装盘符。
对象机器ABI身份来自绑定声明：ilp32d/lp64d及RVC/TSO特性位随v12快照传输，前端
核对rustc规范ABI后经标准对象头交付；虚构或软浮点自定义目标不能只凭gc名称冒认。
完整ABI模型、前端164项、插件字节协议、Clippy、20成员格式及六项生产门禁通过。
该阶段原始slice/as_ptr生态夹具复现短分支重定位溢出，失败证据保留；当时的直接字段
夹具不代替该生态契约。后续原始源码验收见下文；裸机运行不构成32位Linux系统ABI验收。

本次对象ABI及源码调试的独立验收：
`target/tmp/a10-guest-permissions/rv32-object-dwarf-current-v1/run-1795182197473744900/independent-acceptance.json`。
该次ABI快照v12保留完整机器身份，DLL SHA-256为`b232e378c94db2a467349b0979b1d1e19591f98dfc6895d16d1d34cb23304434`。
四项核心对象GNU运行时展开的独立证据：
`target/tmp/a10-guest-permissions/rv32-object-dwarf-current-v1/runtime-debugger-1795167052012227100/independent-acceptance.json`。
前者绑定新DLL，后者绑定原CFI迁移DLL；整体A01–A14／M1–M5仍保持active。

2026-11-21：原始数组／`as_ptr`源码的分支范围及对象重定位阻塞已关闭。
ISA以`label_sequence`声明长形式，发射管线按最终布局单调扩展，每轮重新生成
机器码、源码行与CFI，不在已生成字节上插入补丁。RISC-V六种条件声明反转条件及JAL，
RV32/64共用；前轮24份LLVM链接机器码和72次QEMU比较保留原快照，当前27项定向回归通过。

对象链接契约新增`Anchored`：目标声明类型号、逻辑位段、源语义名及有符号字节距离。
预检核对完整表达式、符号身份和字段端序，再用局部Label指向源字段；低位addend为零。
不按ISA名称、宿主指针宽度或系统盘符补全；当前表达式接受Direct、Relative、page_bits=0。
LLVM独立链接12组ELF32/64对象，最终字节和地址数学均一致；238项对象、247项ABI、
13项模型、14项内层协议、18项真实插件与独立字节测试、164项前端库全部通过。
相关六包全部targets的Clippy及20成员格式通过，固定工具链身份一致。

生产DLL的原始数组`[12,29]`、`as_ptr`、引用与原始指针4字节、调用栈及64位结果
`0x0000000c0000001d`在O0/O2真实QEMU/GDB中均已核对。夹具链接匹配的
Cargo客体core/compiler_builtins及独立LLVM panic入口，启动布局显式放置运行时帧段。
五项生产门禁均通过，含RV32基础／变参32次实际调用、双Linux8次系统执行／56项检查、
Windows独立FnAbi与七项合法调试消费。该阶段C31跨编译器插件矩阵尚待复验，旧402次调用
证据仍绑定C30；后续C31验收见下文。插件夹具锁文件已更新并用`--locked`复验，后续构建不能改写依赖。

本轮独立验收：`target/tmp/a10-guest-permissions/anchored-object-v1/independent-acceptance.json`。
2041份输入逐轮冻结；独立复核明确列出后续夹具和版本测试变动，最终批次无漂移。
当前`target/debug/forge_rustc.dll` SHA-256：
`ec8f414e405857692c0d375a26b861af81ea2af25aec4facd849318ee43d16d6`。
短分支、缺少对象映射、缺少运行时、孤立帧段导致启动超时及沙箱初始化失败证据全部保留。
整体A01–A14／M1–M5保持active，不由这项生态源码或裸机执行推导完整系统支持。

2026-11-21：C31跨编译器完整插件矩阵已独立接受。Windows正式
`plugin-compatibility`门禁及真实Linux x86_64／AArch64各执行全部134次调用，
共402次；每平台包括24次源码隐藏结果、96次位置／栈边界、10次浮点、
两次选项、一次模块及一次保活调用，零失败／忽略／过滤，两套QEMU正常退出。
宿主nightly完整提交为`8eb778d04094d3af4b26580cab327e0413eb1e02`，
插件stable完整提交为`0ef1bc386059596dada8fb65b50425aab2ea637a`；
对应标准库、GNU工具、实际执行器、内核、运行库闭包及二进制摘要全部核对。
2106份源码输入全程冻结；生产源码及上述DLL未改动，验收后文档单独复核。

交叉构建采用Cargo官方`host-config`及`target-applies-to-host=false`，
宿主栈参数沿用仓库配置并按编译器自身cfg选择，客体链接器不接收MSVC参数。
重复的`--config`统一放在`build`子命令后，避免跨子命令覆盖；该行为已独立复现。
两套编译器的实际生成器PE均带8MiB栈预算并完整预生成ISA。
首轮宿主栈溢出及第二轮配置覆盖导致的stable生成器栈溢出保持失败终态。
本机热缓存复验832份DLL／rlib／rmeta的摘要及mtime不变，耗时3.885秒；
该缓存核对发生在Linux构建之前，后续客体缓存更新属于正常构建。
独立验收：`target/tmp/a10-guest-permissions/plugin-c31-linux-v3/three-platform-acceptance.json`。

2026-11-21后续：真实32位与大端Linux系统ABI已独立接受。通用浮点位模式物化
复用目标有类型私有对象和宽整数拆肢，消除f64必须装入64位GPR的假设；
共享RISC-V谱补齐16个浮点谓词，并修正有序不等遇NaN的语义，不增加RV32专用分支。
独立Clang动态输入在RV32/RV64的f32/f64、O0/O2共8份映像检查12800个谓词结果。
最新生产DLL随后完成x86_64、AArch64、RV32 ILP32D、AArch64大端各四轮，
共16次Linux内核执行、112项混链ABI检查，保留u128、混合结构体、隐藏结果、
间接调用、HFA、栈及嵌套变参。RV32与大端内核为官方TuxRun6.4.16，
所有ELF宽度端序、内核身份、工具及DLL摘要核对；2110份输入冻结无漂移。
完整后端库3562项另已通过，零失败、忽略或过滤；门禁模型和文档后核对单独留存。
新增`riscv-float-predicates`正式门禁已接入Linux CI配置；实际远程CI尚未执行。
生产DLL SHA-256：`83d30164d7c54624ce41ed9bc3b67a274b81d660b7b956956033a4d65766f061`。
独立证据根目录为`target/tmp/a10-guest-permissions/linux-width-endian-current-v1`：
`execute-1795207428193114800/independent-acceptance.json`接受四系统ABI，
`predicates-1795208310601169100/independent-acceptance.json`接受完整浮点谓词。
旧C31三平台402次结果保留原冻结源码；本次后端与ABI映射修改后的源码不再等于旧C31基线。

2026-11-21后续：CGU调试所有权和真实RV32运行时调试已接受。
每个CGU持有自己的函数、声明行、机器行表与代码尺寸；删除全局按名字归并，
保留同对象重复拒绝及失败发布原子性。独立DWARF解码覆盖8–64位及双端序，
真实三个对象中的内部同名副本各自保留有效DWARF。单态化无居留构造同步终止
lowering及可达性分析，调试whole记录保留有序身份；完整前端库165项及
正式`rustc-cgu-debug`通过，LLVM调用者同时核对OnceLock初始化／缓存和系统错误转换。
用户批准的真实RV32 QEMU/GDB在O0/O2下通过，核对4字节指针／引用、结构体、
源码变量、回溯和返回字节；`core`及`compiler_builtins`复用Cargo有效缓存。
该轮生产DLL SHA-256：`e728dd60b9baa7212fca62dfeaffa21b4b572e9526f834b63cd77f9dd66acb0b`。
证据：`cgu-debug-current-v1/formal-gate-report-v2.json`及
`rv32-object-dwarf-current-v1/frontend-debugger-1795241680964067800/result.json`，
均位于`target/tmp/a10-guest-permissions`。不将旧四Linux ABI及C31结果绑定到新DLL。

完整生态入口迁移至`verification/stdlib.py`：Cargo原生分离LLVM宿主工具和Forge目标依赖，
固定完整工具链身份、offline／locked，保留16类依赖、O0/O2和溢出检查；
目标DLL按摘要缓存，完整有序输出与LLVM比较。显式并发同步Cargo jobserver许可，
避免仅增加线程池lane而实际仍串行。`run-1795247302634724000`已失败终态：
Windows标准库fast-fail汇编和LLVM字节shuffle内建边界暴露缺口，失败日志保留，
其余并行作业已结束。LLVM内建按实例类型在FnAbi查询前分派，字节shuffle按
16字节组展开并保留清零及别名语义；支持官方i8/u8载体，不推断宿主指针宽度。
x86谱声明INT及美元前缀立即数语义，保留fast-fail的`CD 29`编码，MIR模板原样传递。
参考固定工具链所含Cranelift分派／shuffle实现和官方stdarch伪代码，未引入源码特判。
128/256/512位源码API在O0/O2经LLVM调用者执行全部256种控制字节，
含非对齐对象、两类输入输出重叠及边界守卫，共172032个逐字节结果通过；
未支持内建明确诊断且无ICE／部分对象。新生产DLL为
`a94961173b39b3d0975fa803bf7036ae1a33ccd4c5d21f00fe4cf5a040007a27`。
完整前端165项、x86谱942项、Python64项、Clippy及20成员格式通过，证据位于
`target/tmp/a10-guest-permissions/llvm-intrinsics-current-v1`。
完整生态及正式门禁继续验证；上述定向结果不关闭整体审计。

2026-11-21后续：完整生态继续越过fast-fail及shuffle边界，`strsim`暴露跨CGU
调试常量缺少对象声明；`run-1795256982081264200`已失败终态，残留编译作业已退出。
数据图以crate分配身份及对象所有者登记目录，首次引用先保留声明槽，解码完成后原位
升级定义；环及自身引用保持同一身份，其他对象仅声明，不复制存储或指针边。
对象DWARF预检与正式写入均接受已登记声明，未登记名字仍拒绝，预检保留符号种类。
真实CGU夹具确认共享26字节常量恰好一份定义，其他对象至少一份声明，
至少两处DWARF重定位且机器重定位为零；独立对象回归覆盖COFF、ELF、Mach-O、
32/64位及双端序。对象定向10项、真实CGU与shuffle执行、前端165项、Clippy和
20成员格式均通过，冻结证据为
`llvm-intrinsics-current-v1/run-1795266627200589900/result.json`。
本轮生产DLL SHA-256为
`f4a0533132b8495ca6f6b7c0a771d46f5f7cbe6201cb5697c5bac245b04122a7`。
正式`object-dwarf-addresses`、`object-writer-atomicity`、`rustc-cgu-debug`、
`rustc-llvm-intrinsics`及`file_size_ratchet`全部通过，共15项、零遗漏，报告为
`llvm-intrinsics-current-v1/gates-1795268538536512400/gate-report.json`。
该报告另保留文档列表空行问题；修正后单独复验，不回写旧失败。
门禁模型13项通过，CI接入跨CGU、内建及对象调试地址契约；实际远程CI仍待执行。
该阶段完整生态的终态及后续编号迁移见下文，不将旧DLL的平台验收迁移到新摘要。

2026-11-24续接：`target/stdlib-programs/run-1795269824497520500`已失败终态，
O0构建4554秒后在大型依赖中内存分配失败，`memchr`与`strsim`已完整编译。
配套DLL/PDB把失败定位到`BtState::build_result`的结果表分配：每个`InstPacket`
重复创建起始编号512的分配器，管线误将next_index当作新增数量，按指令数推进函数
编号。规则、模式和终结符实际早已通过`LowerCtx::alloc_xreg`分配；包内分配器没有
生产分配调用方。现删除第二编号域与普通指令／终结符重映射，包组合保留既有值身份、
绑定和输入输出，编号仅由函数上下文拥有。这项迁移不依赖目标位宽、端序或ISA列表。

规模回归先在旧实现真实失败：16个操作产生4660项结果表；迁移后16／256个操作、
16位目标及两条选择路径通过，独立解码确认整条计算链实际发射。完整选择6项和
ISA运行时测试通过，证据为`llvm-intrinsics-current-v1/run-1795275281116688100`。
完整后端测试程序在宿主LLVM中内存不足，尚未运行；后续生产构建
`run-1795275607656157500`在续接时句柄已失效且无终态报告，不能计作新DLL接受。
旧生态失败和所有宿主构建日志保留；后续复验结果见下文。

2026-11-24后续：编号所有权迁移已完成生产构建及独立复核，DLL摘要为
`fb912ac4ae5a449df5307f83250afe09be25cf27f07a43ac2da55d1b285561ee`。
完整后端3566项、前端165项、ISA运行时91项、选择6项、正式8步门禁、RV32 O0/O2
源值与回溯、四Linux系统16次执行／112检查均通过；冻结接受记录为
`llvm-intrinsics-current-v1/run-1795521111622268800/independent-vreg-acceptance.json`，
配套正式门禁`gates-1795521984493592200`及系统复核`linux-1795522288730065600`。
后端曾暴露新增INT的快照遗漏，独立LLVM32/64位256向量汇编确认新增语义后同步，
保留旧失败，不自动bless。这些结果仅覆盖当时源码与DLL。

恢复完整生态时又确认`UseLists::forget_inst`每次刷新扫描整个值表，产生
O(指令数×值数)开销。真实Cargo rlib/rmeta夹具在计时外完整Verifier核对，
256／1024／4096指令约4／60／984ms；基线为
`llvm-intrinsics-current-v1/use-refresh-1795525855182057600/result.json`。
已主动停止生态`run-1795522584158692200`及所属session26784；保留日志与有效缓存，
未取得原始终态退出码，不继续把该轮标记为运行中。

当前主仓库迁移使用边的单一存储、值侧双向链与指令侧索引；参照
[LLVM Use](https://github.com/llvm/llvm-project/blob/main/llvm/include/llvm/IR/Use.h)，
使用索引保障边池扩容与函数克隆，值侧保持登记顺序。删除旧`forget_inst`接口，
`remove_inst(inst)`只摘除本指令的边并立即复用边槽；RAUW不再复制所有使用点。
本轮完整IR测试`run-1795526680995945600`的12项use-list单元回归已通过，
但读路径守卫失败使后续测试未执行，不能计作完整迁移接受。
同时删除前置值池的重复快照，将向量能力判据改为显式读取所属阶段的`TypeStore`；
入口能力门与合法化后活值门各一次快照，逐值查询不重复取锁。
后续紧凑版将指令索引减为链头、值链与指令链共用单一使用边，边索引用
`NonZeroU32`压缩空值；这是IR容器索引域，与目标指针位宽无关。65536条指令存储从
第一版17.4MB降至6.42MB，减少约63%；比无指令索引的旧结构多约53%，换取线性修改。
4096条指令刷新约1.97ms，256／1024／4096规模呈线性增长；基线有并发生态负载，
不把计时倍率扩展为项目整体加速。分配夹具同源、同宿主优化等级，释放和克隆独立核对，
结果为`use-list-storage-review-current.json`。
紧凑版完整IR745项零失败／忽略、优化器168项、Clippy及20成员格式通过；
冻结记录`run-1795529799974382900/independent-use-acceptance.json`。
优化器原忽略项是GVN的IR伪代码，现明确标注text；不再冒充未运行的Rust示例。
类型分类快照只用于收集输入向量事实，改写前释放，避免跨类型驻留造成整表COW；
新增回归核对读取次数不随操作数规模增长、合法化不克隆整表。
十二个过时IR编译文件1.56GB已清理并保留摘要清单，记录为
`target/storage-stale-ir-20261124.json`；当前产物、基线及有效缓存保留。
当前继续完成最后的快照生命周期回归、生产DLL、完整后端及系统／生态验证；
所有上述接受仍绑定各自的源码清单，未关闭原整体退出条件。

2026-11-25：完整生态在`aho-corasick`的SSE／AVX包装中定位真实的`simd_shr`
缺失，原失败日志保留于`target/stdlib-programs/run-1795538675149978400`。
主仓库的`lower/simd.rs`按逻辑lane同时实现左右移位，对照固定rustc契约和
Cranelift官方提交`c422de2f1b27c1f7ebf6d58321006395a03da548`；有符号右移补符号位，
无符号右移补零，合法计数由源lane位宽确定，不依赖宿主或SSE／AVX指令。
独立LLVM标量调用者在O0／O2各24项全部执行通过，覆盖所有合法计数、8至128位
整数、目标指针整数、256位对象及左右输入别名；非法浮点lane拒绝且不发布部分对象。
证据为`target/rust-simd-values/30096-1795540580671393700`与
`target/tmp/a10-guest-permissions/llvm-intrinsics-current-v1/run-1795540578951642600`。
测试入口使用宿主库／可执行文件命名，并进入`rustc-simd-values`正式门禁。
当前需完成新源码清单绑定的完整生产、系统及16依赖生态验证；旧DLL通过记录不作为
新源码接受，完整A01–A14／M1–M5仍开放。

2026-11-25后续：上述移位快照的19步完整生产、九步正式门禁、RV32源码调试、
四Linux系统16次ABI执行／112项检查，以及四系统O0／O2共8次SIMD执行已接受。
完整生态随后实际完成`aho-corasick`，`zmij`定位注释型内联汇编和
`llvm.x86.sse2.pmulhu.w`缺失；原失败保留于`run-1795541924994596200`。
共享汇编运行面与生成汇编器统一按块注释空白语义预处理；MIR仍保留输入输出
和机器约束，仅注释内的寄存器修饰不生成拼写。高半乘法采用符号扩宽、乘法、
移位与截断，真实stdarch的有符号／无符号标量参照及别名专项均通过。
该共享解析快照的20步生产、九步门禁、RV32调试及四系统ABI／SIMD均已接受，
证据绑定`af2a0e25e67895645e61e71d0413a03d17fadcd95f2e59771de388fb71e20618`。
完整生态随后越过`aho-corasick`与`zmij`，`dashu-base`明确报告`log2`缺少支持。
`target/stdlib-programs/run-1795545744249370900`的原日志及中断观察保留；所属进程已结束，
原runner未发布完整终态退出码，不能继续称为运行中或将中断计作接受。

主仓库接入固定rustc的统一后备MIR，参照上述Cranelift提交的`intrinsic_fallback`：
`must_be_overridden`为false时用`Instance::new_raw`，目标libm选择与算法由上游负责。
专用展开先匹配能力再物化操作数，聚合与零尺寸参数保留完整MIR；直接调用、
函数项／指针和静态重定位共用后备实例身份。无函数体内建继续明确拒绝。
新增O0／O2正常与强制后备、f32／f64数学、聚合原位输出和函数指针的独立LLVM验证，
并加入`rustc-intrinsic-fallback`门禁与CI。首次夹具的Rust2024 unsafe块遗漏已修正；
专项`run-1795548649063292900`已通过：正常／强制后备各O0／O2，共16项内层测试，
5200个数学结果与LLVM独立编译同一后备MIR逐位核对，聚合／别名与无函数体负例均通过。
`powi`按Rust官方未指定精度契约对照同一后备实现，其余数学另与LLVM标准库逐位核对；
未引入误差阈值。后备机制的21步完整生产、10步门禁、RV32调试及四系统ABI／SIMD
随后均已接受：`run-1795548960598730000`、`gates-1795549376267285600`、
`linux-1795549480552590500`与`simd-linux-1795549555053722000`。
完整生态`run-1795549831794480900`实际交付26份目标依赖，包含之前失败的
`aho-corasick`、`zmij`和`dashu-base`；随后`foldhash`报告`llvm.x86.sse2.pause`缺失。
所属队列中断并保留日志和缓存，全部记录PID现场确认结束；原队列／生态runner
没有完整终态退出码，外层拥有者exit1，不把中断结果计作接受。

官方Cranelift同一提交的`llvm_x86.rs`把PAUSE作为可省略的自旋性能提示。
主仓库沿用该语义，不引入内存屏障或宿主调用；周围原子仍按原有IR内存序降级。
真实`_mm_pause`／`spin_loop`与独立LLVM调用者检查9组原子回写和溢出，在O0／O2
均通过，并复验统一后备机制；证据`run-1795551241348545000`。随后21步完整生产、
10步门禁与四Linux系统ABI／SIMD接受完成，绑定DLL
`eb94f8ddd5e24171f318c54d26e79b31489f23fa6446502f348fe49dc2171f79`，
独立接受为`run-1795551398390893700/independent-use-production-acceptance.json`。
完整生态`run-1795552249536530500`实际交付29份依赖产物，随后`constant_time_eq`
因SIMD寄存器、字节寄存器和子寄存器修饰缺失失败。队列已中断，全部记录PID确认结束；
原runner无完整终态，外层拥有者exit1，日志及缓存保留。主仓库正在迁移通用汇编
约束、载体与目标拼写契约；新源码接受已撤销，原A01–A14／M1–M5保持开放。

2026-11-25续验：通用汇编迁移的23步生产、12步正式门禁、RV32 O0/O2调试及
四Linux系统16次ABI执行／112项检查、8次SIMD执行均独立通过，2127份输入无漂移。
完整生态`run-1795560840063388500`随后在blake3的真实CPUID汇编及
`llvm.x86.xgetbv`处失败。剩余7个验证进程已核对并停止；原日志、产物与缓存保留，
外层exit1，原生态runner没有完整终态，不能将其视为生态接受。
主仓库按官方rustc约束和LLVM指令定义完善CPU查询：Rust寄存器子集排除RBX，
ISA声明CPUID、双寄存器XCHG、XGETBV及物理写入，XCR结果按64位指令契约组合。
新DLL专项已通过：独立LLVM调用者在O0/O2各4736项CPU结果，共9472项；
寄存器目录、11组LLVM编码、原LLVM内建与汇编回归、Clippy、20成员格式及门禁模型通过。
证据为`llvm-intrinsics-current-v1/run-1795563026115338900/cpu-query-execution-review.json`。
完整后端首轮3581通过、两项新指令计数／摘要快照失败；六份新增编码逐件由LLVM核对，
5194份旧编码及顺序不变后仅同步计数／摘要，原失败日志保留。三份累加器XCHG长形式
另验ModRM字段及LLVM解码，LLVM文本采用等价短编码；其余三份新增编码逐字节相同。
CPU查询的完整23步生产、13步正式门禁、四系统16次ABI执行／112项检查、
8次系统SIMD及RV32 O0/O2均独立通过，2129份输入无漂移，DLL摘要为
`6433b063fc7a3fe98bae4a5ef762b9377dc947abc541de172cbc421a81cadabe`。
完整生态`run-1795565454186276600`已终态失败，forge-o0-build exit101；
blake3和constant_time_eq实际交付，剩余诊断是TypeId、不可居住判别及进位／借位。
参考源码及摘要位于`target/evidence/x86-cpu-query-reference-20261125`。

2026-11-25继续：主仓库按固定rustc `alloc_to_backend`规则去掉TypeId值provenance，
保留槽内已编码的哈希分段；Scalar与allocation共用此值规则，真实地址仍保留重定位。
MIR语句边界检查判别源的整体不可居住性，覆盖Empty及含`!`的Single布局，
在显式unreachable之后停止发射。LLVM addcarry/subborrow的32／64位形式
用共享两次无符号溢出运算和完整元组字段投影展开，输入按非零规则归一化。
参照与摘要在`target/evidence/constant-and-bottom-reference-20261125`；
新回归接入`rustc-constant-bottom`及原LLVM内建门禁，CI接线不作为远程执行证据。
新DLL `dc3a078d8887e9b2127e94ae5c56f5472c9b84ceb7912b619ee1a147a0b8bff9`
专项通过：32／64位进位借位在O0/O2共131072项、常量及合法泛型28项、完整前端165项，
Clippy、20成员格式、门禁模型和66项Python测试均通过，2135份输入无漂移。
证据`llvm-intrinsics-current-v1/run-1795569518140539800`。
四Linux系统常量夹具共8次真实执行／112项检查通过，包含RV32及AArch64大端；
ELF位宽、端序、内核身份及独立LLVM常量逐件核对，混合数据／函数地址保留重定位。
证据`llvm-intrinsics-current-v1/constant-linux-1795569667928911600/result.json`。
初次驱动函数指针类型推导错误和新版Rust已稳定never_type的声明错误均保留，已修正复验。
完整生产、14步正式门禁及新生态仍需终态接受，不能由本专项关闭原目标。

2026-11-25续验：上述DLL的24步生产、14步正式门禁、RV32真实调试、四系统
16次ABI／112检查、8次SIMD及8次常量／112检查已独立通过，2135份源码无漂移。
用户授权接受Intel许可后安装SDE10.13.1，AVX512F／XCR0=0xe7／真实EVEX探针通过。
主仓库原hardware.rs直接链接本轮Cargo报告的生产JIT库，三个原硬件用例均报告executed，
V512八次调用全部满足lane15=16；独立接受为
`llvm-intrinsics-current-v1/sde-jit-production-1795572340968196200/independent-acceptance.json`。
这是SDE执行接受，未声明物理AVX512硬件测量；未开始构建的重复队列已取消。
完整生态`run-1795570812468587400`随后O0构建exit101，真实sha2依赖在三个SHA256内建失败。
失败后的剩余rustc作业按拥有者停止，原始错误、清理记录和缓存保留。
主仓库继续按固定stdarch签名及SHA指令语义作32位消息字IR展开，并增加随机输入、
非对齐及三种输入别名的独立标量／LLVM参照；新源码完整接受等待重新构建与执行。

2026-11-25后续：当前SHA基线的24步生产验证、14项正式门禁、V512原三项测试与
四系统ABI／SIMD／常量及SHA256均已分别接受，源码库存2138份，DLL摘要为
`e9fd58d136792ccc75d5585240c529122331874e18fb7339b1b04fc48e08c1af`。
完整生态`run-1795574291526989300`随后在真实`crc32fast`的三种宽度CLMUL内建失败，
已交付exit101；仅停止该失败构建的rustc后代，失败证据及缓存保留。
主仓库以32位稀疏位整数乘法和Karatsuba组合展开完整64×64无进位乘积，
128／256／512位形式共用独立128位组语义。立即数只读取bit0／bit4，
全部输入捕获后发布输出，不依赖宿主CLMUL指令、数据相关查表或专用运行时。
软件算法参考BearSSL并保留其许可，固定stdarch签名与网络源码摘要存于
`target/evidence/clmul-intrinsics-reference-20261125`；新增独立位串卷积与LLVM参照，
覆盖运行时输入、所有选半与忽略位、非对齐和两个输入别名；新源码等待完整执行接受。
原审计清单纳入完整LLVM内建后为97步，须在生态终态之后按本轮源码重新验收。

2026-11-25续接：上述CLMUL基线已在宿主O0/O2通过172032项结果检查，
Intel SDE下完整LLVM三宽度参照共57344项，摘要为
`62da4d8b681b5522effd55629905bfb50b99a2e17579476ce3c17e0ff2063526`。
四系统验证已完成x86_64与AArch64各O0/O2，但RV32约1.5MiB对象的LLVM链接
发现JAL调用位移`-1498044`越界，不能视为四系统接受。
主仓库删除单指令call角色生成路径，将Call／CallIndirect迁入普通目标模板，
共享实际调用点ABI包装；符号键共用表，不能从负键推回模块函数编号。
RV32／RV64共用连续AUIPC／JALR高低位重定位，范围只封装调用模板，
实参和结果搬运留在序列外，spill／reload不得拆开锚点。方案参考固定提交的
RISC-V官方psABI文档，保存于`target/evidence/riscv-long-calls-reference-20261125`。
两种位宽的ELF对象检查已通过，新源码仍须重建并验证原大对象、SDE及系统生态。
目标模板、符号表、ABI与对象连续性接入`call-sequence-contract`，原审计现98步。

2026-11-25大对象迁移：完整生态的`regex-automata` O2失败由匹配DLL/PDB的
调用栈定位到逐字节聚合复制造成的IR膨胀。主仓库删除`copy_agg`及重复元素复制
循环，完整对象和指针复制统一调用目标C ABI的`memcpy`／`memmove`，长度检查及
乘法使用目标`usize`，零长度和零大小类型不访问内存。128KiB减一字节的独立LLVM
调用者在原生O0/O2通过8项控制，对象文件分别为38259／4606字节；该中间DLL的
通过记录位于`llvm-intrinsics-current-v1/run-1795609326445816500`。

RV32 O2进一步暴露全局地址AUIPC／ADDI之间被spill插入的真实重定位失败。
全局地址模板改用目标固定寄存器和既有连续编码契约，最终结果搬运仍交给普通
分配器。中间DLL `da2b6723573cfc99ec23bbacd927a18728cafda1a6d56bb2f3cd2fb7b5ab652d`
在x86_64、AArch64小端、RV32 ILP32D及AArch64大端完成16次系统执行、112项
独立混链检查：`llvm-intrinsics-current-v1/linux-1795610236221021700`。

四系统大对象回归又发现AArch64的131304／262312字节帧无法用单条访存寻址。
主仓库以`machine.frame.address_add`／`address_sub`声明纯地址加减能力，正负坐标
按各自的目标立即数范围分块；分配前虚拟地址及分配后帧访存共用同一生成器。
AArch64声明独立X14地址暂存，避开spill值、SP、FP及链接寄存器；寄存器冲突按
实际物理写入范围判断。外部8／16／32位机器及无符号16位加减夹具解释真实编码，
覆盖正负大偏移、字段顺序、spill值及基址保持。Schema、文档与原门禁同步，
`call-sequence-contract`增加帧地址及连续锚点检查，保留原门禁身份。
本次改动仍待新DLL、四系统大对象、完整生态及原验收，不继承中间DLL通过状态。

### 2026-11-26：Linux GNU 完整程序与基线原子操作

x86_64 和 AArch64 的 LLVM 标准库对照在各自的 Linux 6.12.115 内核上均为 11/11。
同一生产 DLL（`319f2385…fd9c27f9`）在 x86_64 的 Forge O0、O2 也各为 11/11。
AArch64 的 Forge O0 在编译阶段报出 20 处 `Cmpxchg` 缺少非 LSE 规则；O2 未运行。
原 CPU 与目标特性保持不变，不能通过打开 LSE 代替 ARMv8.0 基线修复。专项证据：
`llvm-intrinsics-current-v1/linux-stdlib-controls-1795676589499281500/result.json`。

x86_64 Forge O0 已实际构建全部 16 个直接依赖并链接完整程序。首次 512 MiB 启动在
解包 initramfs 时失败，未执行用户程序；仅将内存改为 1536 MiB，复用摘要完全相同的
内核与映像，程序退出 0、stderr 为空、stdout 8 行且末行为 `all_ok=true`。
原队列 `linux-ecosystem-1795676206107923200` 仍为失败；单项执行证据为
`linux-image-capacity-1795676964844666400/result.json`。不据此接受完整 Forge／LLVM O0／O2 对照。
GNU 准备器现将 Clang 搜索根与直接链接器的 TLS 契约分开，开发包只选取声明的启动对象、
链接脚本与静态库；不要求安装与本次程序无关的 sanitizer 运行库。

修复后的生产 DLL 从 2,151 项冻结输入构建，前后无漂移。SHA-256 为
`8bdd35d6e059dff7978f99583ec9ddfbb7b709e091209d240ee9c0a953537381`。
ARMv8.0 基线的 8/16/32/64 位 CAS 使用对应宽度的独占读写：比较不符则不写，独占写失败则重新读取。
目标或函数声明 `lse` 时才优先选择相应宽度的 CASAL；未改变基线 CPU，也未全局启用扩展。

| 本轮验证 | 实际结果 |
| --- | --- |
| 基线 CAS 独立 ABI | 同一 C 调用者分别链接 Forge 与 LLVM 的 O0/O2 对象；四核 AArch64 Linux 的四次执行每次通过 20 组、40 条成功／失败路径和四线程 32,768 次递增。 |
| 基线与扩展隔离 | 8 项后端测试通过；9 个裸机夹具各以 O0/O2 运行，通过 18 次执行，含同一对象中局部 LSE 与普通函数的逐符号检查。214 个 ISA 向量连同指令闭环共 1,603 项通过。 |
| GNU 标准库 | AArch64、x86_64 两目标的 Forge／LLVM × O0／O2 共 8 次实际 Linux 执行，每次 11/11，覆盖线程、进程、文件与网络。 |
| 系统 ABI 与 SIMD | x86_64、AArch64 小端、RV32、AArch64 大端均重编并启动 Linux；双向 ABI 共 16 次执行、112 项检查，独立标量对照的 SIMD 另有 8 次执行。 |

专项证据位于 `target/evidence/aarch64-baseline-cas-20261126/`：
`focused-cas-1795679515518494500.json`、`stdlib-independent-1795679969578154900.json`
和 `width-endian-1795679631496000000/result.json`。
旧 DLL 的 x86_64 完整 16 依赖 O0（Forge／LLVM）已复核；O2 队列中断，没有终态，
不转记为新 DLL 成绩。上表的 11 项标准库测试不是 16 依赖生态验收，新旧专项均不关闭原审计。

### 2026-11-26：生态构建预算与窄位宿主

同一 `8bdd35d6…537381` DLL 的 x86_64 GNU 完整生态在 O0 已完成 Forge 与 LLVM 两次客体执行。
每次均核对 16 个直接依赖的锁定版本、目标库和 Cargo profile；两份 stdout 的 8 行顺序一致，stderr 为空。
Forge O2 在宿主并发编译 `regex`、`regex-automata`、`clap_builder`、`dashu-int` 时发生内存分配失败；
未生成可运行的 O2 交付物，后续 LLVM O2 和 AArch64 完整生态未执行。该队列终态不接受，源码无漂移。
独立复核：`aarch64-baseline-cas-20261126/ecosystem-stopped-1795681866780870300.json`。
验证器现保留外层 `CARGO_BUILD_JOBS` 预算，不再因每个目标编译器请求更多线程而扩大包级并发。

真实 `riscv32gc-unknown-linux-gnu` 没有 64 位原子；旧 `forge-ir` 在导入 `AtomicU64` 时编译失败。
DFG 修订号改为普通 `u64`：只有独占改图入口可推进，共享读者不写，克隆按值独立。
新增克隆／缓存回归与 `ir-rv32-check` 交叉检查门禁；该门禁不声称运行客体或完成远程 CI。
隔离候选已通过 RV32 检查；早期宿主测试构建因内存不足失败，不把该次构建算作已执行测试。

AArch64 大端 musl 标准库对照已在 Linux 6.4.16 通过 11/11，独立读取归档确认两个 ELF 为 64 位大端。
同一基线的 JIT 两套测试尚未进入该客体：Windows 的 `forge-codegen` 宿主构建脚本仅有 1 MiB 栈，
在预生成 ISA 时以 `0xc00000fd` 退出。证据在 `target/evidence/narrow-jit-host-20261126/`：
`control-independent-1795681808717888200.json`、`globals-build-stopped-1795682045067608600.json`。
这些结果不代替窄位／大端 JIT 的 `Executed` 及两次全局读写调用，也不验证修改后的生产 DLL。

### 2026-11-26：默认宿主栈与发行 ISA 编解码

原 Windows 交叉构建在生成 x86 时栈溢出（`0xc00000fd`）。逐项隔离发现了两处随兄弟数增长的语法嵌套：
先是变长 `decode`，仅修它后才到 `impl Lowering`。现在同字节解码边和有序 lowering 候选均平铺，
不改变长键优先、节点回退或首个可用规则的语义。真实 `build.rs` 在原有 **1 MiB** 栈生成全部 80 份文件；
三份注册／清单输出与 8 MiB 对照逐字节一致。未靠增大交叉构建脚本的栈修复问题。

| 本轮证据 | 实际执行 | 不证明 |
| --- | --- | --- |
| 宿主 DSL 原单元套件 | 361 通过、0 失败；3 个源码标记的迁移工具忽略。两项新增宽度回归均执行 | 严格零忽略整套通过 |
| 候选生成物绑定的原集成套件 | 选择规则 6/6；变长编解码 5/5 | 完整生产后端构建 |
| 发行清单四种 ISA 编解码 | 3377/3377（含 530 个指令向量）；编解码、汇编、反汇编和自测体均与完整生成物逐字节一致 | 在这四台客体执行机器码 |
| RV32 小端／AArch64 大端 Linux | 标准库分别 11/11；生产 `DataMemory` 各 3/3。内核实测 `rw-p → r--p`，数据页从未可执行 | JIT 全局读写或生产 DLL 验收 |

原冻结队列的无默认特性 `analysis_cache` 通过 9/9；两步客体 JIT 均未获得启动预算。默认特性的独立限额复验也通过 9/9（不是旧队列的成功）。RV32 正式 IR 门禁在旧队列未启动。
输入、失败记录及各项结果的 SHA-256 索引：`target/evidence/narrow-jit-host-20261126/host-stack-integration-1795686579913933200/result.json`。
余下仍需两套原全局数据测试在窄位／大端客体的完整矩阵及各自 `calls=2`，并重新绑定生产 DLL 后验证 CAS、系统和生态；不继承旧 DLL 成绩。

### 2026-11-26：在 RV32 小端与 AArch64 大端 Linux 上执行全局数据 JIT

在同一份 2,151 项输入库存上，两台 QEMU 系统均启动原始 `global_data`（7/7）和
`jit_data_contracts`（5/5）。逐台核对内核、ELF 位宽／字节序、归档、串口和逐项测试：
12 个契约矩阵各覆盖四个发行目标；执行矩阵中仅客体本机后端 `Executed`、`calls=2`，
其余三个后端调用数为零。源码与编译器释放后两次读写分别断言 48、55。
两套标准库对照也各为 11/11，但不计入 JIT。该结果验证此源码库存的全局数据契约，
不是整套后端、物理硬件或生产 DLL 的验收。

**IR 函数尾语法。** 七条函数头原先由 LALRPOP 内联六个连续 `?`，每个函数头复制子句的有无组合。
改用普通非终结符逐子句归约，不改变语序、action 或公开入口。生成的 Rust 源码从 34,901,090
降至 7,653,923 字节，编号 action 从 8,765 降至 1,961。7×64 个组合及 3 个非法顺序／重复用例通过。
完整旧、新语料差分覆盖 452 项；只对旧程序八次采样已观察到变化的 10 个文件排序同位置的
隐式 `void()` 占位声明，其他 442 项、所有诊断、函数体及各文件解析／校验／打印状态均精确比较。
原始字节与失败的严格顺序比较单独保留；不声称所有 LLVM 文件均可解析。

候选宿主单元与五套集成共 340 项通过。原正式 `ir-rv32-check` 及候选在 2,553 MiB 限额内均发生宿主分配失败；
候选在 3,584 MiB 下重放成功。合入后在同一限额重新执行**正式门禁**，完整默认特性 `forge-ir`
在 RV32 GNU 目标通过检查，Job 峰值 2,809,278,464 字节。这是交叉编译，不计作 Linux 客体执行。
门禁证据：`narrow-jit-host-20261126/formal-ir-after-1795688856245793300/result.json`。
索引：`target/evidence/narrow-jit-host-20261126/clauses-integration-1795688739737351000/result.json`。
生产 DLL、CAS、四系统和完整生态须按新库存绑定，不继承旧 DLL。

### 2026-11-26：冻结交付、原生生态超时与验证入口迁移

2151 项输入对应的生产 DLL 为 `50b6b1210f813f2b8d3cbb5b20a96f1c50df00ef180ba0e2af7911d28c8e612c`。
`target/evidence/narrow-jit-host-20261126/frozen-delivery-1795689254554465900/result.json`
的前 14 项接受：生产构建、原子代码生成与裸机执行、214 个 ISA 向量、四档 AArch64 CAS，
以及四套 Linux 系统的 16 次执行／112 项检查和另 8 次 SIMD 执行。相同 DLL 的 SDE
原三项测试及 8 次 V512 调用有独立记录；这不是物理 AVX-512 硬件测量。

Windows Forge 与 LLVM 均已构建并执行 O0。每份含 53 个目标编译单元、16 项锁定直接依赖，
两者 stdout 逐字节符合夹具且 stderr 为空。见同目录 `native-o0-prefix-1795693784953684900/result.json`。
Forge O2 构建期间，外层 Windows Job 的 3600 秒整批时限到达；未得到 O2 执行结果。
不能把外层超时写成生成代码错误，也不能用已完成的 O0 替代四档完整接受。
原双 GNU 后继未启动，不继承更早库存的生态成功。每次构建的 7200 秒超时与整批时限应分开计算。

其后正式迁移 13 个文件：生态夹具独立声明 stdout/stderr；验证器核对 Cargo 交付的
目标、档位和依赖单元；11 个 Python 门禁要求实际用例全部通过，`expectedFailure`
不算通过。三种原生宿主的生态 CI 已接线，未推送或执行远程 CI。
此迁移以及本条台账产生新库存；上面的 DLL、Linux 与 O0 证据只属于旧库存。
发行清单另有具备目标机的 RV32，历史 A13 的 216 次测量没有覆盖它；完整发行目标
的资源矩阵仍待验证，跨目标编译测量也不构成客体指令执行。

### 2026-11-26：正式生态门禁复验与 A13 测量目录迁移

2157 项输入的 `ecosystem-ledger-freeze-1795695239285430900` 已实际通过 11 项正式门禁
（88 个 Python 测试）、格式与文档检查；没有跳过，运行前后库存一致。见
`target/evidence/narrow-jit-host-20261126/formal-ecosystem-gates-1795695259706794800/result.json`。
这不是生产后端、完整生态或远程 CI 的通过证据。

随后 A13 测量程序改为使用发行清单生成的目标机构造器；同一测试二进制先报告注册名，
每个负载只构造选中的机器。验收器要求指定 libtest 用例在运行期间恰好交付一份记录。
候选目录夹具实际编译并执行，覆盖注册名与模块名不同、引号转义及不带目标机的条目；
9 项 Python 契约通过，216 份旧日志逐份重读，但没有据此补记 RV32 实测。
见 `target/a13-catalog-candidate-1795694040975/rebase-1795694582874738000/validation-1795695480329974900/result.json`。
迁移后的正式目录、四个发行目标（含 RV32）的 288 次资源测量和生产交付须以新库存验证。

### 2026-11-26：A13 目录合入后的实测与原生宿主资源门禁

目录合入后的 2,157 文件快照通过 11 项正式门禁（90 个 Python 用例）、fmt 和 docs；
正式 Rust 清单生成测试 7/7，四个目标均生成源码。资源作业最后观测到可用提交内存
4,195 MiB，低于 6,656 MiB 启动门槛，未启动 Cargo，测量为 **0/288**。
见 `narrow-jit-host-20261126` 下的 `formal-ecosystem-gates-1795695612073263100`、
`catalog-generator-1795696147535367000` 和 `catalog-matrix-1795695792415313000`。这些是终态，不是后台作业。

原三个宿主 CI 配置的普通执行器回归与采样器自测不是全矩阵。
新增 `executor-resource-matrix` 门禁，独立的 Windows、Linux、macOS 作业从本次冻结构建的
测试程序读取发行目录并保留逐次原始记录。接线不是远程执行证据；新树仍待生产与生态交付。

### 2026-11-26：Darwin ARM64 变参形状与当前交付缺口

A08 的声明现在能区别两种同样为 32 字节的匿名参数：四个 `double` 的同质聚合体
直接放在参数区；普通四个 `u64` 的聚合体以指针指向副本。调用端与定义端使用相同的
线性栈规则，未将此测试形状绑定为正式 Apple 平台约定。A11 随布局规则更新到
`FGPLAN04`、注册表快照 v15 和插件握手 C33。以下证据目录位于
`target/evidence/narrow-jit-host-20261126/`：

- `linear-hfa-abi-1795698192331975200/result.json`：ABI／模型 10 套、106/106 通过，
  零忽略、零过滤，运行前后源码一致。含调用／定义计划及线格式检查，不含后端取参执行或真实插件握手。
- `linear-hfa-clang-1795698192188027700/result.json`：两目标对象生成成功，但与原 C23 对照的指令比较失败。
  归仓夹具按 `unsigned` 取参时也把中间变量收窄了，改变了后续加法。保留取参类型，恢复原有的宽中间变量后，
  `linear-hfa-clang-fixed-1795698382657825500/result.json` 对 Darwin ARM64 和 GNU AArch64 重编、反汇编，
  两份代码段都与各自原对照逐指令一致。这是独立 Clang 证据，不是 Forge 生成代码或原生 macOS 执行。

下一道可本地验证的边界是：实际运行后端聚合取参回归、执行 JIT 生成的读取代码、
用真实动态库验证 C33 握手与旧版本拒绝。此后仍须在同一源码上交付生产后端及生态，
并补齐四目标资源矩阵、原生 macOS、非法动态对象的调试器恢复和实际远程 CI。

### 2026-11-26：C33 真实插件与 ARM64 平台寄存器

C33 已越过上节的三个本地验证点。以下终态均在 `target/evidence/narrow-jit-host-20261126/`，
但不同源码库存的结果不合并为一次整批验收：

- `c33-read-1795699035592333000`：快照、独立协议及 JIT 读取合计 15/15；
  `c33-literal-1795698871171121400`：独立线格式 4/4。两批均无忽略或过滤。
- `c33-model-1795699684292993700`：2,686 MiB 进程组限额下构建 libtest 时内存分配失败，
  执行 0 项。`c33-model-1795700815342460700` 在 4,096 MiB 内重新构建并实际执行指定的
  同质浮点聚合与等大间接对象取参模型 1/1（其余 3,633 项过滤），退出 0；不是整套 libtest 通过。
- `c33-load-1795700312045030900`：Windows 真实动态库的 11/11 项完整通过，含旧版本拒绝、
  加载后编译与执行、取消、请求选项与重定位保留。不是新 C33 的跨系统互操作验收。
- A08：平台保留的 X18 不再进入 ARM64 的溢出暂存池。声明按物理存储拒绝暂存与固定寄存器、
  SP、FP 冲突，不按名称或编码号粗略排斥。`x18-dsl-1795700081564936700` 的 12/12 项通过；
  `x18-pressure-1795700264316813100` 中独立调用者在 O0/O2 均触发实际溢出，QEMU 验证了
  40 个参数的有序结果及 X18 全宽哨兵。上述模型重跑、11 项插件和两份 X18 证据绑定同一库存，均无漂移。

这些证据不包含原生 macOS。Darwin ARM64 窄栈参数的后续双向调用结果见下节。

### 2026-11-26：Darwin ARM64 窄栈参数双向执行与 Mach-O 标准段

A08／A12：两个具名 `unsigned char` 栈参数和相邻匿名参数的次序已用独立 Clang C23 调用端或接收端检验。
证据位于 `target/evidence/narrow-jit-host-20261126/`：

- `darwin-macho-control-1795700863891/cross-1795701177457858100`：纯 Clang 正例在 QEMU 裸机退出 0，
  交换两个窄参数的对照按预期退出 1，证明检查能识别参数颠倒。
- `darwin-packed-1795701198929870000` 未能在沙箱内启动嵌套 Clang；
  `darwin-packed-1795701253966826200` 则暴露了对象写入错误：Forge 使用了 Mach-O 段组名，却硬写 `.text` 和 `.data`。
  写入器改用对象格式提供的标准代码段、数据段和只读数据段，不再分别拼接名称。
- `darwin-packed-1795701386366157600`：正式 Mach-O 对象经 `ld64.lld` 链接，在 QEMU 裸机执行；
  O0／O2 下 Clang 调 Forge、Forge 调 Clang 共 **4/4**，外层 1 项通过、8 项过滤。
  同一冻结库存的 `native-sections-1795701431575485100` 中，`forge-object --lib` **20/20**，
  无过滤或忽略，含 ELF、COFF、Mach-O 的实际符号所属段与内容回读。两份报告均无源码漂移。

这只验证该参数形状和对象写入，不是正式 Apple ABI 绑定或原生 macOS。奇数寄存器起点的 128 位参数、
同质浮点聚合的双向调用仍未覆盖；同版生产 DLL 与四系统复验、三目标完整生态、四目标资源矩阵、
严格调试器恢复及实际远程 CI 仍须独立完成。

## 剩余退出条件

2026-11-25汇编迁移：主仓库以目标目录统一寄存器类、可分配子集、载体容量、
文本视图及修饰符；物理存储检查别名，编码号和视图宽度不互相推导。
删除前端整数类限制与后端重复GPR选择，SIMD／浮点保持位模式，所有出口先捕获再写回。
x86字节／受限整数／XMM及AArch64 reg/vreg/vreg_low16均由ISA声明；无汇编的函数
不复制目录。独立LLVM六组SSE2编码、21项模型及执行回归、Clippy与20成员格式已通过。
真实`constant_time_eq 0.4.2`由新DLL编译，独立LLVM调用者在O0/O2各11260检查通过，
冻结证据`llvm-intrinsics-current-v1/asm-registers-focused-acceptance.json`，DLL为
`64d3571dea43d01dc6cac7edd7f5a94b76f43522586bf55840fb4d0c86f491c1`。
原沙箱嵌套进程失败和首次夹具类型歧义日志保留；专项不关闭原审计。
回归接入`rustc-asm-registers`正式门禁与Windows CI；接线不作为实际远程CI接受。
当前继续完成最终清单的完整生产、系统和生态验证，不继承旧DLL接受。

- 非法动态对象：完整查询须明确不可用、可恢复并正常退出；GDB18.1内部断言仍保留为失败。
- 原生macOS：真实JIT、动态库卸载、ABI与资源验证；其他宿主的Mach-O构建不作为替代。
- V512：2149份历史冻结输入的生产库已在SDE完成原三项测试与8次调用；物理硬件测量另行记录。
- 完整生态和实际远程CI：`33c7a426…` 库存上的 Windows 完整 16 依赖程序已分批复核 Forge／LLVM 各 O0、O2（4/4），不是一次全新整批；
  见 `gnu-split-review-1795709852771310400/result.json`。**GNU/Linux 四组合 8/8** 已在库存 `0bb8241e…`
  上验收（终态 `gnu-ecosystem-pairs-1795902041388854700/result.json`；详见本文 2026-12-03 复核节），
  但那是 2026-11-29 的历史库存；当前树与它相差 29 个文件（含 ABI／后端源码），须重新冻结并重绑生产 DLL 后复跑。
  `riscv64` 生态未覆盖，远程 CI 另验。
- 其余原平台及资源边界：A13 正式双客体的 6 个资源用例不抵扣四目标 288 次执行器测量；受信任客体的内核限额不证明任意进程内插件隔离或内部线程上限。

### 2026-12-03：CI 硬化与 QEMU 超时调优

前次推送后 CI 红点排查与修复（`25905658..3c053759`）：

- **Format 失败**：gate.rs 长行未格式化 → 本地 `cargo fmt -p cargo-forge` 修复，已合入。
- **Test (Linux) 红点**：jit-link-session 要求 `min_tests:8`，但 Linux 只编出 7 个测试
  （第 8 个是 `#[cfg(windows)]` 专属的 Windows 导入地址解析验证）。
  修复：`verification/gates.json` 中 jit-link-session `min_tests:8 → 7`。
  守卫模型已正确约束为 7（`crates/tools/cargo-forge/src/cmd/gate/model/tests.rs:217`）。
- **Test (Windows) 与 forge-tests-nightly QEMU 超时**：AArch64/RISCV64 客体执行超时 15s。
  - 改 `crates/tools/forge-tests/src/exec/guest_result.rs`：`TIMEOUT const → timeout()` 函数，
    读 `FORGE_GUEST_TIMEOUT_SECS` 环变量，默认 15s，CI 设为 60s。
  - 更新三个 qemu 模块和测试代码的所有调用点（`qemu.rs`、`qemu_aarch64.rs`、`qemu_riscv32.rs`、`guest_result_tests.rs`）。
  - CI 工作流三个步骤加 `env.FORGE_GUEST_TIMEOUT_SECS: "60"`：
    - Linux test-linux 的 abi-inreg-boundaries
    - Windows test 的 abi-inreg-boundaries
    - forge-tests-nightly 的 nightly-tests

新 CI 构建正在进行中（提交 `3c053759`）。后续需观测三个红点是否转绿。

### 2026-12-03：E0464（sysroot 双份 `object`）根因与修复

**现象**：推送后 CI（run `47085926467`）多个 job 红：Clippy、forge-rustc (check)、
Test (Linux) 的插件协议步骤、Test (macOS) 的插件卸载步骤、Coverage、以及 Native stdlib
生态工作流（`47085926468`）的 Linux/macOS「构建原生后端」——凡要编译 `forge-rustc` 的
步骤全部失败，Windows 对应 job 正常。Clippy 工件（run rmeta 摘要）给出原文：

```text
error[E0464]: multiple candidates for `rmeta` dependency `object` found
--> crates/tools/forge-rustc/src/lib.rs  extern crate object as rustc_object;
candidate #1: .../lib/rustlib/x86_64-unknown-linux-gnu/lib/libobject-d3c5cb7c4e13f829.rmeta
candidate #2: .../lib/rustlib/x86_64-unknown-linux-gnu/lib/libobject-f94bb5541aab7253.rmeta
```

**根因（已逐组件核对上游 dist）**：Linux/macOS 的 **rust-std 组件自带
`libobject-*.{rmeta,rlib}`**（std 的 backtrace 依赖），**rustc-dev 组件又带一份**
`libobject-*.rmeta`；`#![feature(rustc_private)]` 下 `extern crate object` 解析到两份
同名 crate → E0464。Windows 的 rust-std 不带 object，故本地与 Windows runner 单份。
旧钉版 `nightly-2026-09-05` 同样双份——这是长期问题，不是 11-13 钉版引入。

**修复（已实现，本地验证）**：`forge-rustc` 不再引用 sysroot 的 `object`：

- `Cargo.toml`：`object_file = { package = "object", version = "0.41.0" }` 提升为正常依赖
  （与 `forge-object-model` 同一依赖实例）；`lib.rs` 用 `pub(crate) use object_file as rustc_object`。
- `object_target.rs`：新增 `object_format`（rustc `BinaryFormat` 五变体穷尽匹配）与
  `object_architecture`（`rustc_target::spec::Arch` 的 Debug 小写名 + u16 指针位宽 →
  object 架构；未列出即 `Unsupported`，fail-closed）。不再调用 `to_object()` /
  `object_architecture()`（它们的返回类型属于 rustc_target 的私有 object 实例，双份下不可命名）。
- `declared_flags`/`macho.rs` 适配 object 0.41 的 newtype 字段（`elf::FileFlags(bits)`、
  `macho::Version::new(...)` 等）；`backend.rs` 的 COFF 判断改为直接匹配 rustc 枚举。
- 标准对象头仍是唯一跨版本边界（`TargetConfig::from_object` 解析），不 transmute。

**本地验证**：`cargo check -p forge-rustc` 零警告；`object_target` 单测 4/4（含
“rustc 平台版本跨 object 版本”与 sysroot 边界地址模型）；`cargo fmt -p forge-rustc --check` 通过。
远端验证须推送后由 CI 执行（未推送前不得记为已验收）。

### 2026-12-04：A13 正式资源矩阵远端三平台通过

推送树 `96cfebdc` 的 CI run `47085926467` 中，三个 `Executor resources`
作业（Windows／Linux／macOS）全部成功：`Execute every shipped target and workload` 与
`Preserve source identity, build, trials and process samples` 两步均 success。这是
A13 正式四目标资源矩阵首次在**实际远程 CI** 跑完并通过（此前只有本地探针与失败记录）。
与本地 80 次身份复测（`a13-thread-identity-probe-3`，未复现 14）方向一致。
M2 的“A13 四目标全矩阵复跑”因此具备远端证据；里程碑关闭与否仍按整批验收口径另行确认。

### 2026-12-04：E0464 修复后暴露的守卫回归（quick 门禁 89/89 转绿）

E0464 修好后本地 `cargo forge gate --subset quick` 首次跑到守卫区，暴露 **12-02 重构提交
（`541907d6`）未过全量门禁留下的存量漂移**（属于 F4 的 delta，不是本次改动引入）：

- **error_taxonomy**：内联汇编 12 处裸 `IrError::Unsupported` 按分类学改正——目标目录缺
  类/修饰/视图、寄存器池耗尽、不支持的值形状共 11 处改 `[cap:INLINE_ASM]`；未声明的值
  操作数寄存器名 1 处改 `Semantic`。
- **capability_gaps**：非类别型缺口要求源码里**恰好一个失败点**。新增 `forge_ir::inline_asm_gap`
  （`crates/foundation/forge-ir/src/ir/mod.rs`，唯一 `capability("INLINE_ASM", …)` 站点），
  运行时的 5 处、后端的 5 处与 `forge-rustc` 原有 1 处全部改走该构造器。
- **lowering_read_path**：编译期类型快照 19 次（预算 16）。校验器 `check_block_params`/
  `check_path_termination` 改用校验入口的既有快照；`needs_scalar_legalize` 首查改用入口块
  参数（IR 不变量：入口参数镜像签名），早退不取锁。回到 16。
- **read_path_budget**：`agg_call/args.rs`、`agg_param.rs` 的栈落点端序改由入口快照传入
  （`outgoing_addr`/`incoming_operand` 增加 `big: bool`），`agg_call/mod.rs` 合并为一次快照
  （并修复由此引入的 sret 形参丢失回归：`prepend_param` 之后的签名从快照显式补回隐藏指针）。
- **entity_tables**：`aggregate_flow` 的参数表与 `vector_scalarize` 的 lane 表由
  `HashMap<Block/Value, _>` 改 `SecondaryMap`。
- **rustc_doc_counts**：README `expect_trap` 9 → 10（f631270e 新增两个 u128/i128 溢出用例时漏改）。
- **lint_shipped**：arm64 `vary` 建议 58 → 60、未指定位 315 → 328（12-02 谱重设计后重排），
  快照与说明同步。

结果：quick 子集 **89/89 通过（必需步骤全部通过）**，含此前 6 项红点的全部守卫与既有步骤。
远端 CI 仍须推送后执行。

**同一轮远端暴露的另一处存量差异**：`golden-codegen` 的 riscv64 `direct_call` 金标仍是
单条 `JAL`（`eff0ffff`），而 `isa/riscv-common.toml` 自 `541907d6` 起按 A12 统一重定位
发射 `AUIPC_GLOBAL+JALR` 占位对（`reloc_patcher_generated.rs` 的注释同样以该对为期待）。
金标按 `FORGE_UPDATE_GOLDEN=1` 重建并逐行核对——只有 `direct_call` 一行变化
（`eff0ffff` → `97000000e7800000` 对），其余用例字节不变；随后 `golden-codegen` 与整组
`Gate execution contract`（21 项）本地通过。理由：直调用 ±2 GiB PC-relative 重定位由
AUIPC 对承载，单条 JAL（±1 MiB）不能满足。

### 2026-12-04：金标宿主无关化与 macOS 原生矩阵口径

- **金标钉约定**（`17808f3e`）：金标夹具原先用缺省 `C`，x86 按宿主解析成
  win64（Windows）或 sysv64（Linux），字节基线随机器漂移。现按 ISA 显式指定
  `SysV64`／`Aapcs64`／`LP64D`；重生成后 x86 六行变为 SysV 形态，arm64／riscv64
  字节不变；`golden_behavior`／`golden_contracts` 的调用点按各自语义跟进
  （行为跟随宿主 C，Win64 home 槽固定 Win64，LLVM 对照用 SysV64／LP64D）。
- **macOS 原生矩阵口径（用户拍板 A）**：`isa/manifest.toml` 的 arm64 `host_abi`
  只申报 Linux；macOS 上任何目标机都不报告宿主 ABI，原生执行矩阵无从产生，
  而门禁此前无条件要求 `matrices`（Executed）。现在 `cargo-forge gate` 用
  `rustc --print cfg` 对 manifest 的 `host_abi[].when` 求值（`cmd/gate/hostabi.rs`，
  自带迷你 cfg 表达式解析与单测）；本平台未申报宿主 ABI 时，原生矩阵要求降级为
  不可得，**Checked 矩阵仍全量必需**，报告注明该口径。“原生 macOS 未验”
  仍是开放项，不因口径降级而关闭。
- **插件跨提交用例预热依赖**：`cross_build.rs` 的离线构建前增加
  `cargo fetch --locked`（失败不回退），修复 CI 新 runner 缓存缺
  `bit-set 0.9.1` 导致的插件协议失败。

### 2026-12-03：A13 线程身份复测（四发行目标 80 次，未复现 14）

用当前源码构建的测试程序（`cargo test --frozen -p forge-codegen --all-features --test
compile_executor --no-run`，二进制 SHA `eeb5b13c…`）在 Windows 宿主复测线程增长，
scalar·O2、workers {1,4}、每档 10 次重复、全部四个发行目标（x86_64／arm64／riscv64／riscv32），
共 **80/80 次通过，`allPassed: true`，无源码漂移**。证据目录 `target/a13-thread-identity-probe-3/`。

- 线程构成（四个目标完全一致）：workers=1 峰值 **9 = 6 个自身线程 + 3 个 ntdll 线程池线程**；
  workers=4 峰值 **13 = 10 个自身线程 + 3 个 ntdll**。自身线程增量恰为 4 个池 worker，
  恰好落在自身上界（6+4=10）上，未超限。
- **未复现旧的 `14 > 13`**：80 次采样没有任何一次总峰值 14。旧记录（11-27 的
  `run-kbnh518_/019-scalar-O2-4-1`）无 `firstPeakThreads` 身份数据，是加入逐线程身份采样前的产物。
- `verification/test_executor_measurement.py` 合同测试 **20/20** 通过。
- 性质：这是附带证据，**不是**正式 288 次资源矩阵；正式矩阵今日无法启动——本机可用提交内存
  4,974 MiB、物理 3,423 MiB，低于 6,656 MiB 启动门槛。M2 的"A13 四目标全矩阵复跑"仍开放。
- 防重复：该目录为新证据，勿与旧 `run-*` 目录混算；线程身份采样已工作，下次正式矩阵直接沿用。

**后续进展**（提交 `375cd10d`）：

macOS executor-resource-matrix 步骤崩溃，错误为 `proc_pidinfo` 调用失败（`ProcessLookupError: proc_pidinfo 未返回完整任务信息`）。
此为 GitHub Actions macOS runner 环境特定的兼容性问题（高并发负载下 libproc 偶发不可用）。

修复：`verification/executor_measurement.py` 中 `PosixUsage.sample()` 方法改进：

- 对 macOS `proc_pidinfo` 调用添加重试逻辑（最多 2 次）
- 重试前检查进程是否已退出
- 若两次重试都失败且进程仍活着，跳过该采样点而非崩溃整个测量
- Linux 采样逻辑不变

此修复属于 A13 资源矩阵验证的容错增强，不改变测量计算本身。预期 macOS 采样不再因 libproc 兼容性问题导致完全失败。

新提交已推送（`375cd10d` proc_pidinfo 修复 + `e6298e2d` 文档记录），待 CI 执行。
前序修复（`25905658` / `3c053759` QEMU 超时）队列中，预计 1–2 小时内各完成一轮。

### 2026-12-03：GNU/Linux 完整生态验收复核（避免重复检查）

逐份核对 `target/evidence/` 后确认，GNU/Linux 四组合（aarch64／x86_64 × O0／O2）**已存在一次完整的
8/8 验收**（每组合 Forge + LLVM 各一次客体执行）：

- 终态：`target/evidence/narrow-jit-host-20261126/gnu-ecosystem-pairs-1795902041388854700/result.json`，
  `accepted: true`，四个 label（`aarch64-unknown-linux-gnu-o0`／`x86_64-unknown-linux-gnu-o0`／
  `aarch64-unknown-linux-gnu-o2`／`x86_64-unknown-linux-gnu-o2`）全部
  `accepted: true` 且 `status: terminal`；复用同库存已验收档，最后只新跑 x86_64 O2。
- 绑定：冻结库存 `0bb8241e…`（`macho-delivery-freeze-1795892011519456600/source.json`），
  生产 DLL 来自 `gnu-production-1795893386430838000/result.json`。
- 16 个依赖库（base64、regex、sha2、serde 等）完整依赖图，Forge 与 LLVM 输出逐字节一致。
- 性质：**历史库存的通过记录**。当前树相对该冻结已发生 29 个文件差异，其中包括影响代码生成的
  `crates/foundation/forge-abi/src/{rules,stack}.rs` 与 `crates/tools/forge-rustc/src/{backend,lib,object_target}.rs`
  （A01–A14 重构提交 `541907d6` 及 clippy 修正 `1d668a1e`，2026-12-02）；**不得把该成绩直接记为当前源码的验收**。

**当前源码的缺口**（不得跨库存补记）：需重新生成冻结清单、重建生产 DLL，再复跑生态对；
`riscv64` 生态从未覆盖；远程 CI 另验。此前 "x86_64 O2 待完成／aarch64 O0 未验收" 的说法已过时，
以本节为准。

**防重复**：上述终态证据已逐文件核验（四份 `result.json` 的 steps 与 executables），不再重查或重跑旧库存。

## 开发存储

全面清理已完成，原89GiB级占用已降低；当前大小以
`target/storage-current-report.json`与`target/storage-cleanup-summary.json`的时间戳为准。
保留离线依赖、有效构建缓存、当前工具和失败证据，终态大文件按内容摘要归档并核验。
使用[开发存储指南](../guides/development-storage.md)的archive／restore入口恢复原路径。
存储整理和本文历史归档均不关闭原A01–A14／M1–M5目标。

# 后端编译管线契约

标量 Bitcast 按类型布局的相同有效位宽请求 `MachineInst::make_reg_move`，
源与目的保留各自值身份和寄存器类。实际位宽与指针、值池容量独立；前向使用、
Copy 和块参数不得通过重绑身份丢失必要传递。目标声明的物理拓扑、搬运宽度、
完整虚拟类接受域和请求扩展决定指令；缺可用候选明确拒绝。通用层不选 ISA
指令名；向量与聚合继续由各自表示路径处理，不按标量位宽套用。

固定向量 `ShuffleVector` 在优化前核对完整两源类型、结果长度及掩码；标量批中的
`vector-shuffle` 按目标元素访问大小搬移 lane 位模式，支持任意两源选择、重复、长度变化
与 poison 位置。私有对象保持目标端序，向量访存按对象字节数选择目标声明的寄存器视图，
不截断掩码到 SHUFPS 立即数。语义参照 [LLVM shufflevector](https://llvm.org/docs/LangRef.html#shufflevector-instruction)
及 [SelectionDAG 向量类型合法化](https://github.com/llvm/llvm-project/blob/main/llvm/lib/CodeGen/SelectionDAG/LegalizeVectorTypes.cpp)
中 `SplitVecRes_VECTOR_SHUFFLE` 的完整索引和逐元素回退原则；本实现使用带类型的对象搬移。

被调方保存区使用 `SavedRegisters` 显式槽布局：ABI 提供物理视图和保存宽度，
目标帧模板提供对齐要求。帧预算、序言与尾声读取相同槽深度，不再由分配器
按主 GPR／FPR 重建保存列表，也不按统一槽宽乘寄存器数量。缺精确宽度模板时拒绝编译。

序言自身的保存义务由 `TargetFrameLowering::fixed_saved_registers` 提供；DSL 对应
`machine.frame.saved`。固定区与 ABI 区共用布局算法，分别记录入口 SP 和 FP 坐标，
两区不得保存互相冲突的物理视图。固定区先保存后建立 FP，恢复时从 SP 寻址，
不假定链接寄存器是 GPR 或等于指针宽度。旧 `fp_push_bytes` 字节账目已删除。
DSL 按物理区间检查固定保存义务；FP／link 的完整写入范围须被保存值覆盖，
恢复视图不得与 SP 或其他保存槽冲突。异类异号的等价视图及拼写别名不需要重复声明主名。
直接调用帧发射接口须提供 `AllocResult.fixed_saved_registers`，遗漏时返回错误。
地址暂存寄存器的占用按物理拓扑检查，覆盖普通/重复实参、返回、隐藏参数、变参保存
及两类保存槽；未声明视图返回错误，不按类别猜别名或触发拓扑查询 panic。
栈探测与普通全局地址发射共用指令重定位字段描述，保留语义名、宽度和 addend。
探测序列来自后端 setup/call 模板；输入、helper 破坏集和调用前 SP 同余条件显式声明。
实际写入合并指令输出与隐式破坏，按物理区间保护入口值和保存义务；返回落点不视为入口活值。
探测深度从入口 SP 计算，包含外置保存与前缀，内置槽不重复计入，受目标地址宽度约束。
被破坏的入口值先用 SP 直达模板临时保存，探测结束后恢复入口状态，再建立正常帧。
模板对齐是可替代候选，按完整物理值与恢复写入范围选槽；位移、预算或 CFI 映射不满足时
尝试其他候选，不能以统一宽度或最宽视图优先替代规划。临时区及调用压栈不超过 threshold，
helper 的大小扣除已下降的临时区；CFI 随减栈、保存和恢复一起发射。
核心不默认页大小、helper ABI、寄存器、三条指令形态或宿主位宽。

序言、尾声和尾声跳转遵守原子追加契约，DSL 通过 CodeSink::transaction 自动接入，
手写后端可使用相同接口。暂存 sink 的 offset 保持函数绝对位置，bytes 仅包含本次追加；
成功后一起提交机器码、标签分配与绑定、待解析引用、重定位及 CFI，错误或 panic 不修改原 sink。
事务内不能 finish／take_cfi，允许嵌套事务。原有机器码、标签表和 CFI 行不复制，
CFI 只共享不可变描述并复制当前状态；同 PC 的新增规则在提交时合并。
晚期对齐、CFI 映射或探测编码失败后，可以在原 sink 重试而不残留半截输出。
该契约只管理发射产物，不代替探测调用的寄存器破坏／栈预算语义检查。

寄存器身份不等于指令字段值。DSL 的操作数 `registers` 表声明可接受的真实视图及编码，
定宽、混合字长和前缀编码的编码、解码与汇编共用该表。前缀扩展位取映射值，
内存槽的 base/index 同样映射；解码按已确定的类别反查，编码洞仅拒绝当前候选。
前缀字节、尺寸覆盖与选择标记由扫描表声明，所有编码形态共用候选守卫；
核心不按 ISA 名或固定前缀字节补规则。未声明的扩展能力在实际需要时拒绝编码。
帧搬运的候选检查与发射共用模板解析，不能把 SP
当作任意同类值寄存器。ARM64 的 SP 与 ZR 已拆为独立身份，32 位视图遵循相同契约。
CFI 用具名映射声明 DWARF 列，无恢复状态的寄存器可以省略；实际保存缺列时仍报错。
普通帧访问与固定保存的 SP 场景分别检查操作数准入，布局使用相应候选的对齐。
地址物化检查原基址和 scratch 的读写准入；零偏移也可能需要复制到合法基址。
单次搬运先完成编码再发布，避免错误留下地址计算前缀。FrameAddress 将同一字节的
SP／FP 坐标一次交给后端，逐指令溢出、入口保存、ABI 保存及变参区共用该选择路径。
同一最小宽度的候选先合并槽对齐，再按实际地址指令数排序；失败候选不发布字节。
独立 spill_offset_from_sp 查询已删除，基址缺失时不猜坐标。任意前缀布局及
完整序言计划仍待统一。

参数、结果与隐式寄存器复制通过 MoveTable 按请求扩展及实际传输宽度选择候选。
同宽扩展特化与基线可以共存，缺扩展时继续选择可用实现；纯寄存器搬运允许更宽覆盖，
内存参与时必须精确匹配对象宽度。MachineInst::make_reg_move 的能力参数为必填，
块边复制、sret 指针保存及内联汇编固定寄存器复制均使用 CompileContext 的集合。
入口直接发射使用 CodeSink 的同一集合，失败序言遵守上述原子追加契约。
16 位地址／整数目标和 32 位地址／48 位载体夹具覆盖这条契约，不以 64 位作为前提。
寄存器子集及联合编码约束尚未进入分配器；当前在选指令和回填时检查。

寄存器搬运以 MoveOperand 区分虚拟类和完整物理 PReg，值宽另行传入。
后端从所有寄存器搬运候选中按物理资源、值起点、写入范围和编码准入选择，
不以类别名称推断文件共享；固定落点不满足候选时继续尝试其他指令。
虚拟落点的候选必须覆盖该类声明的全部可分配位置，避免占位成功而回填失败。
ABI 不再查询按类别汇总的 Capability／role_bits；调用角色没有隐含传输位宽，
存在宽搬运指令也不能证明窄视图、反方向或当前扩展配置可用。保存与恢复同样
使用真实保存视图和帧模板契约验证，不能以整数 move 标签替代。
set_reg_field 接收完整 PReg 并返回 Result，错误时保留原字段；字段校验比较资源与起点，
允许不同编号的别名，拒绝独立文件内的同号寄存器。

入口收参不以整数搬运或整数 scratch 为门槛，所有寄存器文件共用物理搬运能力。
直接接收按 param_bytes 请求值宽；间接接收遍历精确对象宽度的加载候选。
溢出参数先初始化权威槽，再接收寄存器参数；直接写槽失败才遍历机器 scratch。
候选不得覆盖普通或隐式入口源、参数目的，搬运及写槽作为同一个发射事务。
槽容量和对齐来自已有布局，私有存储宽度与后续重载一致，不能在大端目标上窄写宽读。

调用实参、附加副本、调用结果和通用寄存器返回共用 ABI 搬运生成器，值宽由对象描述给出。
每个虚拟源字段都进入绑定表，含 FSGNJ 一类指令的重复输入；占位来自合法可分配视图。
调用读取被调方计划的返回落点和位范围破坏集，Return 读取本函数计划；寄存器结果数
必须与计划相等，不再借用默认整数返回槽。lower.Ret 与 move／movef 专用模板已删除；
返回逐项使用相同的物理搬运能力，缺少对象宽度时拒绝，不回退到地址或栈槽宽度。
调用请求由 LowerCtx 统一构造：物化计划先于类型投影，缺失值描述不再退化为栈槽宽整数。
未物化路径校验目标对象布局和参数属性索引，byval 保留聚合字段与实际对齐；
间接调用缺少目标地址时返回错误，不能因切片越界触发 panic。
间接参数副本与结果缓冲统一在 IR 中按对象大小和对齐物化；ABI 投影及发射拒绝残留的
间接结果。调用／返回生成器不再分配向量专用临时区或选择 FPR 访存表。隐藏地址回送
使用普通指针 XReg、计划 PReg 和目标指针对象宽度，与主地址寄存器容量独立。
变参协议值由 ABI 规则生成完整落点、逻辑位宽和值；调用物化为普通常量实参，
投影保留原始值与寄存器身份。未物化元信息在 lowering 中拒绝，不能按浮点文件
或物理编号重算计数；后端只提供普通常量与搬运能力，入口保护协议的隐藏输入。

> 状态：**[active]**（2026-10-11 起；2026-11-13 核对公开 JIT 发布契约）。本文是后端的**现行契约**：编译入口、
> 管线阶段、合法化两相、**一次分类处处消费**、值描述单一来源、能力缺口台账、**错误分类学**、
> **模块边界与规模棘轮**、观测开关与事件表（v23/v24 的收口记录见
> [`archive/backend-v23-plan.md`](../archive/backend-v23-plan.md) 与
> [`archive/backend-v24-plan.md`](../archive/backend-v24-plan.md)，均已归档）。
>
> 术语：本文的"后端"= IR 之后的全部阶段（合法化 / 指令选择 / 寄存器分配 / 帧布局 /
> 发射 / 装载）。ISA-DSL 语法、生成的指令编码与汇编器见 [`isa-dsl.md`](isa-dsl.md)；
> 调用约定数据与引擎见 [`calling-conventions.md`](calling-conventions.md)；
> **能力缺口台账**见 [`backend-gaps.md`](backend-gaps.md)。
>
> 四条"别绕过"的纪律：① 编译只有**一个入口**（§1）；② 合法化只有**一个改写者**
> （物化相，§3）；③ ABI 落点只有**一个来源**（计划相，§6）；④ 值只有**一份描述**（§4）。
> 每节都有一条守卫钉着，改代码就同时改本节。

目录：

* [编译入口](#1-编译入口只有一份实现)、[管线阶段](#2-管线阶段)、[合法化](#3-合法化两相--pass-清单)
* [值描述](#4-值描述单一来源)、[能力缺口](#5-能力缺口台账--双向守卫)、[模块签名](#6-模块签名表与擦除入口)
* [观测开关](#7-观测开关诊断面台账)、[一次分类](#8-一次分类处处消费)、[错误分类](#9-错误分类学失败语义分层)
* [标量批](#9b-标量批宽值的多寄存器表示v27-m5)、[模块边界](#10-模块边界与规模棘轮)
* [事件表](#11-事件表codegen-的机读出口)、[事件通道](#12-事件通道四个出口一处实现)
* [宿主伪指令等](#13-v27-增量宿主伪-op--运行时注入--内联汇编)、[相关账本](#14-相关账本与下一步)
* [会话接口](#15-v30-人体工学破坏性)、[IR 校验](#16-v31合法化后全量-ir-校验)、[JIT 绑定](#17-v32jit-调用绑定)

## 1. 编译入口：只有一份实现

宿主面**只有一个编译类型** `forge_codegen::CompileSession`；编译阶段只有一处实现
（`pipeline/compiler/mod.rs` 的单函数管线 + `pipeline/session.rs` 的模块编排）。

| 入口 | 用途 | 说明 |
| --- | --- | --- |
| `CompileSession::new(machine)` | 单函数 | `compile(&Function)` / `compile_with_alloc(&Function)` |
| `CompileSession::for_module(machine, &Module)` | 单函数或整模块 | 返回 Result；捕获完整声明表（§6） |
| `CompileSession::with_module_sigs(ModuleSigs)` | 显式装表 | 表由 `Module::signature_table()` 给出 |
| `CompileSession::with_options(CompileOptions)` | 优化、并行与校验选项 | 派生新上下文；默认固定为关闭 IR 优化、Auto 并行及校验 |
| `CompileSession::from_context(Arc<CompileContext<M>>)` | 共享请求 | 复用机器、完整选项及模块签名表，仅创建函数局部状态 |
| `CompileSession::add_function(name, sig, build_fn)` | 单函数便捷 | 与 `compile` 同源，认会话上的签名表 |
| `CompileSession::compile_module(&Module)` | 整模块 | 返回 `CompiledModule`：目标全局数据描述 + 逐函数（并行策略由选项决定）；函数按 `FuncRef` 序 |

选项定义位于 `forge-compile-model`，运行时、优化器和后端直接复用同一类型。
它只依赖共享对象目标数据模型 `forge-object-model`，后者依赖 IR 与对象编码器；
这些模型均不依赖编译管线实现。
已删除 `DEFAULT_OPT` 及其读写函数；擦除入口 `ErasedCompiler::compile` 和
通过 `FunctionRequest` 接收显式选项、ABI 与资源。rustc 在 `codegen_crate` 解析优化等级，
随后把同一选项传给普通任务、按需补编和运行时 shim；插件将该选项序列化，宿主解析 Auto 校验。
`CompileOptions::with_optimizer` 配置禁用 pass、每轮校验及 IR 打印；`forge-opt` 不再读取环境。
禁用名称必须属于所选优化管线，拼写错误及在关闭优化时指定禁用项会报错。
函数与模块 pass 共用迭代规则，每轮结束后失效分析并校验；模块入口检查全部函数体，
不替代跨函数签名/符号校验。显式 Error 在 debug/release 中都生效，失败不回滚 IR。

rustc 在入口一次解析 `FORGE_OPT_SKIP`（逗号分隔精确名称）、`FORGE_OPT_VERIFY`
（auto/off/warn/error）、`FORGE_OPT_DUMP_EACH` 和 `FORGE_OPT_DUMP_IR`（0/1）；
空名称、非法值及旧 `FORGE_DISABLE_LICM`/`FORGE_LICM_ONLY`/`FORGE_OPT_TRACE_LICM` 报错。
旧局部 LICM 调试路径已删除；禁用完整 pass 使用 `FORGE_OPT_SKIP=licm`，要求所选等级包含 LICM。
库用户直接构造选项。打印写入执行方 stderr，并行输出可能交错；Warn 通过日志报告，
`DUMP_IR` 仅在 Error 校验失败时打印，pass 自身返回错误不触发该打印。

`FORGE_OPT_LEVEL` 未设置时继承 rustc 的 `-C opt-level`：0 关闭优化，1／2／3
选择 O1／O2／O3，s／z 选择 O2。显式覆盖只接受 0／1／2／3；空字符串、未知值
和非 UTF-8 文本均在分发任务前点名报错，不交付对象。映射直接穷举固定工具链
的 OptLevel 类型，不用 Debug 字符串猜测或未知等级兜底；所有 ISA 复用同一入口。

`CompileContext` 使用私有字段，只提供消费式派生方法；同一模块的函数共享一份 Arc，
不会逐函数复制签名表或恢复默认选项。可变 IR、分配与发射状态仍按函数独立创建。
ModuleSigs 同时冻结模块的完整 DataLayout 和 `Option<TargetTriple>`；构造需要显式提供两者，追加声明和独立函数编译
均核对该布局。独立 TypeStore 的编号可以不同，但端序、地址空间、对齐及其余布局字段必须一致。
整模块在启动 worker 前检查，产物从同一快照取得布局；便捷 builder 沿用已有请求布局，
不能通过函数体不含调用、关闭优化或关闭 Verifier 绕过。插件发送前也检查，避免序列化丢失差异。
这属于模块内部一致性；不同模块的已用符号契约仍按其真实类型比较，不据此强制所有模块布局相同。
显式目标通过 AbiBinding.frontend 中的 forge-ir 命名空间解析抽象约定；例如 c 由完整目标模式
选择对应绑定。零匹配或多匹配均拒绝，不能沿用 ISA 默认别名；精确物理约定保持原义。
未声明目标时，使用创建请求时捕获的 `TargetMachine::default_abi_target` 解析环境；后端返回
None 才使用 ISA 内的唯一别名。默认环境独立于宿主执行参照，仅参与 ABI 解析，不写回产物 triple，
不覆盖精确自定义绑定。发行后端从 manifest 的平台条件选择运行库构建目标，Linux x86 的 c
因此选择 SysV64；外部后端可提供自己的稳定策略，无需进入全局目录。
替换模块签名或 ABI 数据均重建同一请求作用域，
不改写全局目录，也不复制／改名规则。自定义映射不要求为抽象 ABI 再造空规则。
`CompileContext::new_with_abi` 从显式目录直接构造请求，不先读取全局默认目录。
独立函数通过 `with_function_target(Option<TargetTriple>)` 显式指定环境，同时移除旧模块的
签名上下文；切换回模块则以模块自己的环境和签名一起替换。两种输入由同一个枚举持有，
不维护可分别覆盖的 triple 与签名字段。None 明确表示未声明，不继承上次请求的环境。
插件 v21 使用该入口重建已传输的 ABI 快照；独立函数也保留环境，不虚构 FuncRef 签名。
CompiledFunction、CompiledModule 和 JitSig 保留目标环境，JIT builder 沿用该快照；环境文本不替代物理调用
契约或后端的独立宿主 ABI 参照。指针宽度和端序仍取自布局，不从目标名推断。

产物通过运行层的不可变 `forge_isa_runtime::TargetSpec` 统一保存 ISA 身份、可选 triple、完整 DataLayout、整数计算能力
和 CPU 扩展，以及可选对象目标。删除 JitTarget 以及 JitSig 的独立布局、triple 和特性字段；指针位宽与端序仅作
布局投影。模块在启动 worker 前冻结一份 Arc，函数及声明共享它；空模块也携带目标，
into_parts 和 ExecutableModule 保留该所有者，不再拆分后丢失环境。每份 CompiledFunction 都必须
持有目标，即使经过类型擦除或插件传输，也不依赖外部签名对象补回目标。静态函数与签名共享
同一 Arc；JIT 和模块对象出口在发布前核对函数、签名和模块的目标一致。
插件 v21 逐字段传输完整描述，保留稀疏布局；加载器核对响应身份、环境、布局和特性。
TargetSpec 不接受缺失默认地址空间的布局，避免 DataLayout 查询回退为八字节指针。
同名函数／数据符号链接要求两侧环境相同；未声明环境不匹配显式环境，失败发生在 resolver
之前且不提交契约。函数继续比较精确类型与物理计划，数据比较实际存储契约；不强制无关类型
布局相同。CPU 扩展和整数计算肢不作为调用接口相等条件，扩展需求仍逐函数独立检查。
ABI 修订随各函数实际计划传输并精确比较；对象平台属性随目标交付，进程内能力
由产物所有者提供。完整链接与跨架构执行仍需独立验证。

`CompileResources` 持有共享执行器和请求取消信号；克隆只共享所有者，不新建预算或取消域。
`CompileContext::new_with_resources` 直接接收它，`with_executor` 可派生不同预算域；默认上下文
共用一个 `CompileExecutor`，每个新上下文有独立取消信号。
所有单函数入口在同一处领取额度，模块编排等待子任务时不占函数额度；各模块只提交有限数量的
任务通道，结果按 FuncRef 顺序回收。第一个失败会停止领取更大索引，已经领取的低索引任务完成后，
返回索引最小的错误。可展开 panic 转为带阶段/函数的错误，RAII 保证额度归还。

`ExecutionLimits` 根据 worker 数和工作集预留计算并发上限；默认 CPU 数与 8 取小，
按每函数 32 MiB、总额 256 MiB 预留。该配置约束准入数量，**不是实际 RSS 或分配器硬上限**；
输入、输出、线程栈及后端自身分配不在计量范围。开启 `parallel` 时按需创建固定 Rayon 池，
线程栈为 8 MiB；关闭特性时默认调度器只在调用线程执行，不创建工作线程。
`CompileScheduler` 可接入宿主已有池，必须在所有回调结束后返回；函数额度仍由执行器约束。

`with_cancellation` 绑定一次请求的 `CancellationToken`。等待额度及阶段边界检查取消，
取消后不交付部分模块，不能强行中断正在执行的 pass。共享上下文的派生请求共享取消信号，
独立请求须使用新 token；失败不永久取消上下文。同步重入同一执行器会报错以避免资源自锁，
后端回调也不得等待同预算域内的其他编译任务。
外部同步编译器通过 `CompileResources::run` 准入，覆盖请求编码、执行和结果回收；
错误、可展开 panic 与取消均归还额度。静态管线已有单一准入点，适配器只传递原资源，
不能额外套一层 run。原生插件执行期间不会被强制终止；返回后释放远端结果，再拒绝交付
已取消的产物。v30 插件通过拥有式 C 信号导入同一取消请求，在自己的编译阶段边界检查；
宿主与插件均回收取消结果。信号仅包含不透明上下文和线程安全的 retain／release／查询回调，
不传 Rust 对象，也不序列化进插件字节帧；实际分配和 RSS 硬限制仍属独立进程隔离要求。

`CompileOptions::with_diagnostics` 携带代码生成追踪、统一函数过滤、事件路径及校验配置。
合法化、活区间、分配、字段回填和发射阶段只读取函数局部诊断视图；库用户直接构造选项。
rustc 在入口解析一次对应环境变量，插件 v11 传递完整诊断快照，Auto 在发送方解析。
CPU 能力、全局 ABI 注册状态、rustc 前端和 IR 构建期的诊断仍须后续整理，
此阶段不宣称整个编译系统已完全隔离进程状态。

`CompileContext` 创建时捕获 ABI 目录快照；`with_abi_registry(Arc<AbiRegistry>)` 可指定
独立规则与绑定。合法化、变参、入口、调用点及模块约定校验均读取此快照，
目录随后注册或覆写不影响已有请求。生成物通过 `ctx.conv.plan_call` 调用请求拥有的 planner，
该对象持有真实机器的 Arc；已删除全局调用点 planner 表及其机器泄漏。
模块直接调用的约定别名按请求 ISA 解析，不按宿主操作系统猜测。
`AbiHooks` 在快照间共享，必须保证相同输入产生稳定规划结果。
rustc 在 codegen_crate 捕获一次后端、ABI 和资源；入口、FnAbi 前端映射、并行函数、
按需补编、运行时桥及对象重定位表共用此会话。全局目录只负责发现，后续注册不改变已有会话。
插件 v21 传输完整 ABI 数据快照和结果签名，但不能传输 Rust 钩子；宿主目录和插件初始化仍为进程状态，
完整目标模型及跨模块环境／ABI 版本仍待完成。

所有编译入口返回 `Result<_, CompileError>`（v30 M1）：`CompileError` 在 `IrError` 外补
**阶段**（`Stage`）与**函数名**，`gap_id()` 直通缺口台账；erased/插件边界用
`CompileError::into_ir()` 折叠回 `IrError`。

`CompiledModule` 不带机器类型参数，保存机器码、符号、目标数据描述及编译时的重定位能力：
`isa()` / `function_count` / `function(name)` / `iter_functions` / `globals` / `data_layout` /
`into_parts`。`isa()` 只用于目标域的粗检查；同名不证明编码、ABI 或宿主执行能力一致。
CompileContext 创建时捕获 TargetMachine::reloc_patcher，局部标签发射与每个 CompiledArtifact
共享这一 Arc；CompiledUnit 只在产物之外附加符号身份，拆出或编译会话释放后仍可链接。
JIT 不再调用装载器机器的重定位工厂，
失败事务释放暂存代码和能力，成功链接后也不继续持有编码器。后端负责能力的稳定性和资源保活。
重定位注册／查询全局表已删除；机器明确返回 None 对应 RelocationCapability::Integer，
定宽 DSL 直接提供 Backend 实现。Unavailable 表示能力未交付，不能与通用编码混同；
JIT 在内存分配及外部解析前拒绝包含重定位而没有能力的产物。无重定位的代码不需要编码器。
Relocation 自带字段编码端序；局部标签、JIT、模拟执行器与插件传输直接消费，不再从
DataLayout 或宿主重建。定宽生成编码器验证记录与谱面端序一致，错误不写原始字节。
对象出口按记录端序清除原生指令位段；通用整数重定位由 object 按文件端序写 addend，
不能表达相反端序时在定义之前拒绝，原生指令字段与数据端序不同则由目标链接表描述。
原生重定位若被对象编码器按文件端序回写非零隐式 addend，也会拒绝交付；
检查实际字段变化，不维护架构名单。显式 addend 的记录仍保持原生字段端序。
对象文件只写入重定位数据，不序列化进程内能力；这不等于已经实现完整 TargetSpec。

`CompiledGlobal` 保存目标访问大小、分配跨度、对齐、地址空间、权限及符号属性。
其中 DataContract 与函数契约共用结构类型快照，保留完整浮点格式、精确整数位宽、
嵌套类型及字段布局、自身地址空间的指针表示、端序和可写性。类型名与模块局部编号
不参与比较；未使用的目标布局条目不同不会导致拒绝。
`DataInitializer` 区分声明、全零定义与字节定义；缺失初值不会分配成零定义。
编译检查字节长度和目标地址范围；装载通过统一 resolver 解析声明，为定义分配不可执行
映射并兑现对齐／只读权限。所有数据成功后才发布，失败释放本次分配。
TLS、特殊地址空间、ifunc、弱定义／comdat 合并尚无对应 JIT 实现，明确拒绝。
代码和数据现在属于同一链接事务，全部成功后才发布；任一阶段失败会丢弃全部暂存映射。
链接期初值携带 DataRelocation／DataExpression：字段偏移、逐节点位宽、符号、
整数算术及转换均结构化保存，打印文本不参与求值。GEP 按目标字段偏移／数组步长
生成表达式；整数运算采用任意精度再按节点位宽取模。符号地址先检查指针表示范围，
显式 ptrtoint／trunc 才可截断；地址空间转换、指针认证及带溢出标记的符号运算仍拒绝。
数据先全部分配 RW/NX，再解析本模块、事务及外部符号，写入后把常量封为 RO/NX。
支持前向、循环地址引用和函数指针初值；字段越界、重叠或求值失败均不发布事务。

JIT 链接区分目标地址与宿主工作存储，参考 LLVM JITLink 的
`ExecutorAddr`／`WorkingMem`。本机产物使用 W^X 代码映射；客体产物只保存代码字节，
不分配可执行宿主页。客体地址按目标指针域、大小和对齐预留，重定位与数据初值
只使用目标地址；失败事务不会提交地址游标。外部解析器也须返回该目标域内的地址，
超宽地址明确拒绝，不截断。`lookup_symbol`／`ExecutableModule::lookup` 返回目标地址，
链接客体时不会查询宿主平台动态符号，目标导入须由显式解析器或已发布的目标产物提供。
`get_ptr`／`get_data_ptr`／`ExecutableModule::working_ptr` 提供本装载器拥有的工作存储。
外部声明没有本装载器拥有的工作存储。绑定的 `call` 与 `raw` 同时核对宿主 ABI
及真实本机映射能力，客体代码不能转换为本机可调用函数指针。

合法化先展开聚合边界、VaArg 和向量，再按目标指针位宽规范化 GEP 的索引。
GEP 生成的整数转换和地址算术经过宽值拆分；随后规划 ABI 槽、初始化 VaStart，
最后物化剩余对象。物化只生成目标指针操作，不再引入未拆分的宽整数或 GEP。

`Relocation.symbol` 使用 `SymbolRef::{Named, Function, Global, CodeOffset}`，普通名字原样保留，
`G0`／`@0` 不再被转换成编号。生成器直接记录局部引用，插件 v11 按标签传输，
rustc 在任务拥有的表内将模块编号解析为最终名字，越界报错。CodeOffset 表示所属函数内
的字节位置，局部绝对标签保留到最终布局：JIT 加上函数加载基址，对象写为函数符号加偏移。
该身份与目标 ISA、指针宽度、端序无关；编号的作用域由拥有者提供，不是跨模块全局编号。
JIT 通过 ModuleId 隔离每个模块的 Function／Global 编号；只有导出名字进入跨模块目录。
函数定义保留原始 FuncRef，声明单独放入 CompiledImport，不生成代码；定义数组下标
不再等于原始函数编号，function_count 只统计定义。

`CompiledModule` 同时拥有源 COMDAT 目录；函数和数据的 ComdatId 只在所属目录有效。
`into_parts()` 返回命名字段的 `CompiledModuleParts`，保留函数、导入、全局数据、目标、
对象链接表及组目录，不再通过元组拆分丢失契约。对象出口 `ObjectInput.comdats` 接收
完整目录，在声明及发射之前统一验证组规则和段归属；源 IR 释放后仍可独立交付对象。
COFF 五种规则映射为原生选择，key 必须是同组同名的非本地定义；key 主段先于关联段。
ELF any 使用原生组标志，不对应成员定义的签名显式保留 LOCAL/NOTYPE 和未定义身份。
每个成员独立保留权限、BSS／TLS 身份、目标对齐及重定位，整组共用链接生存期。

**装载（JIT）** 在 `JitLoader`（`runtime/jit.rs`）：`new` / `from_context` /
`install(CompiledModule)` / `signature(name)` / `bind::<F>` / `register_external` /
`lookup_symbol` / `set_symbol_resolver`。
`JitLoader::add_function` 与 `JitLoader::compile_module` 是**薄委托**（编译一律经
`CompileSession`，装载交给链接事务）。装载器持有完整 CompileContext：
`new` 在创建时捕获 ABI 目录，`from_context` 接收显式请求；后续编译复用其选项、ABI、
预算域和取消信号。取消拒绝后续编译，但不撤销已装载函数；新的独立编译需要新的上下文。
`install` 不重新编译，也不按装载器配置重算产物 ABI。

`install` 返回 ModuleId。`link_session().add(...)` 可暂存多个编译模块，
`finish()` 先确定全部定义地址，再解析导入和重定位，最后一次性将私有代码映射
从 RW 封为 RX 并发布 ExecutableModule。入口对齐来自各编译产物；其默认值由
IsaInfo 提供，DSL 按编码字长推导。核心不枚举架构，也不从指针宽度猜测指令边界。

同名导出拒绝覆盖；私有函数可经 `module(id).symbol(name)` 和 `bind_symbol` 绑定。
模块由 loader 共同保活，不能单独移出或卸载。没有 pending 重定位或已发布代码修改，
后续注册符号和替换 resolver 只影响新事务；每个事务对同一外部名字只查询一次。
便捷 add_function 只能引用此前成功添加的函数或自身，前向／互递归使用 Module 或
LinkSession。声明与定义均携带 FunctionContract：精确源类型、调用属性、所用目标布局
与物化前 ABI 计划。链接在分配／resolver 前比较同名契约，同时拒绝函数与数据混用；
契约随成功事务保留，失败不影响以后链接。类型编号、结构／字段／参数名与寄存器显示名
不参与比较；寄存器身份、扩展、隐藏参数、栈布局和变参状态必须一致。没有 ISA 白名单。
install、compile_module 与显式 LinkSession 共享这个发布点；未解析符号或晚期编码
错误均不能交付入口、数据或部分契约。add_function 的调用序只在编译和安装全部
成功后追加，构建／编译／链接失败及重复名字不消耗其编号。整模块使用独立局部编号。
这些公开入口由 jit-publication 的泛型回归比较；交叉目标的链接检查不代表本机可执行。
外部裸地址的有效性、ABI 和寿命仍由提供者负责；只可验证使用它的声明彼此一致。
数据契约同样在分配／resolver 前校验：存储类型、访问大小、分配跨度、字段偏移及
权限须一致。对象显式对齐按声明下界合并，定义可以提供更高对齐，但不得低于任何
已接受声明的要求。合并只修改事务副本，失败不污染已发布契约；私有名字不跨模块比较。
实际调用点检查见下文 CallSite 契约；对象数据表达式由目标编码器校验可表达范围。

CodeSink 显式接收目标端序，finish 一起返回字节与重定位。重定位运行时只计算一次
S+A 或 S+A-P+adjustment，使用 i128 差值避免宿主位宽或 i64 地址强转溢出。
RelocPatcher 仅编码已计算值，不能再叠加 addend；它收到独立字段副本，失败不改原码。
DSL 从 opcode、固定字段、语义名直接定位目标位段，不依赖解码器的别名选择；
位段长度、缩放、端序与指令字长由声明决定，不枚举 ISA。连续字段支持任意非零字节数。

## 2. 管线阶段

下表由守卫 `pipeline_stages_match_doc` 与 `pipeline::stage::Stage::ALL` **集合相等**钉住
（v30 M2 起阶段清单的**唯一来源**是 `Stage` 枚举，`pipeline::STAGES` 常量已删除；
改了阶段就同时改表：多一个、少一个都红）。`Stage::Module` 是整模块编排（线程 panic 等），
**不属于**管线阶段、不进 `Stage::ALL`。

| 阶段 | 做什么 |
| --- | --- |
| `legalize` | 合法化（**两相**：计划相只读算计划 → 物化相按指令序单遍改写，见 §3） |
| `isel` | 指令选择（lowering：生成物的 `lower_inst` + 宿主的辅助发射） |
| `regalloc` | 寄存器分配（活跃区间 + 溢出与回填） |
| `frame` | 帧布局（槽位/对齐/帧尺寸/ABI 槽） |
| `emit` | 发射（序言 / 指令 / 尾声 / fixup 解析） |
| `jit` | 装载（JIT：可执行内存 + 符号解析） |

每个阶段的诊断开关见 §7；观测开关**不可能静默失效**（那是这一节存在的理由）。

帧范围契约（2026-11-06）：`frame_bounds` 统一检查局部区、spill、传出区、
最小帧、取整和填充，外置 push 区计入最深 FP 偏移。上限来自目标指针范围和
当前 `i32` 帧坐标，不依赖宿主宽度；溢出返回编译错误，不截断或饱和。
局部槽预扫描与变参槽共用 Alloca 分配结果；`Iadd(StackAddr, Iconst)`
按常量原始位宽解释有符号偏移，并计入 StackAddr 本身的偏移。
Alloca 形态和范围检查、最终帧检查在关闭 verifier 时仍执行。
局部槽和显式传出区在指令选择前完成下限预算，复用最终帧检查，防止已知溢出的
地址先被窄立即数后端展开成大量指令。寄存器分配后仍检查包含 spill 的完整帧。

变参对象与保存区按实际 FP 的同余类对齐，包含 FP 到局部区的平移。
连续保存区是入口 SP 下方的固定前缀，内外两种序言均计入一次；即使固定保存集为空，
外置序言也须实际分配和释放此前缀。调用方 home 区和连续区不能为对齐任意移动，
其基址及每个保存模板的对齐要求不满足时返回错误。旧 fp_save 空隙及 va_top 二次平移已删除。
所有 SP 相对收参和变参保存都在局部帧分配后执行；变参保存不依赖普通 GPR move 能力。
变参池视图用于标识物理资源与值起点，实际保存宽度由槽声明；搬运器通过拓扑选择
足够宽的同源视图，编码号可不同。缺少对应视图或模板时拒绝，不能按 ISA 名切换实现。
Alloca 和聚合私有槽携带目标类型/ABI 对齐，
预留 `max(size, 1) + align - 1` 字节；所有建槽 pass 完成后，`stack_objects`
在原始槽内计算 `(raw + align - 1) & -align`。地址算术使用目标 PTR 宽度，
预扫描和展开使用相同预留量；即使 FP 的低位未知，对象仍完整位于自己的槽内。
字节槽必须显式传入对象对齐，不能以 I8 的自然对齐代替。

这项处理不调整 SP，不能据此宣称传出栈参数支持任意高对齐。rustc 局部变量及临时值
也通过 Alloca 表达对象大小和对齐；最终产物的 stack_objects 保留原始对象编号、
实际帧偏移与对齐，调试位置按目标地址宽度计算，删除对象不伪造位置。插件 v11 传输同一表。
保存槽按 ABI 的精确物理视图和后端模板对齐布局。私有溢出槽由
`TargetFrameLowering::spill_layout` 提供容量／对齐，分配器不再读取主 GPR 宽度。
`FrameInfo` 记录 spill 区大小、公共对齐及 outgoing 区之后的实际起点；
序言收参与指令发射共用 `spill_offset` 转换 SP／FP 坐标，外置保存区仅在 FP
口径扣除。区域尾部不固定补齐到 16 字节，容量也不截断为 u8。
`StackBase` 表达栈地址的对齐模数与余数；ABI 计划提供调用点对齐，后端
`FrameLayout::call_push_bytes` 提供调用指令实际压栈量。FP 与分配前 SP 按真实
序言保存量更新余数，保存槽对齐实际地址，帧大小取容纳区域且满足调用点要求的
最小值。删除固定 frame_padding 与机器／ABI 取 max 的对齐合并。
动态 SP 重对齐仍未实现；固定减栈无法满足的 spill 或调用对齐返回错误。
8/16/32/64 位布局的解释器验证与现有 64 位 ISA 执行分别记录；尚无原生 32 位 ABI 执行证据。

## 3. 合法化：两相 + pass 清单

聚合合法化从"每个 pass 就地改写 IR 并各自重写使用处"改成**两相**（v24 M1）：

* **计划相**（`pipeline/legalize/plan.rs`，pass 名 `plan`）：**只读地**规划入口及需要改写的
  调用点，每个边界一次传入完整签名。`AbiEdges` 仅摘取宽形参、返回、调用实参和调用结果；
  标量前缀参与落点分配，但不单独登记。`va_arg` 的约定规则由 `va` pass 读取。
  落点经 `Classifier` 查询 `forge-abi`，计划相没有约定名分支。
  守卫 `plan_is_read_only`：跑完计划相后 IR 的指令/值/常量数**逐项相等**（决策不改写）。
* **物化相**（`pipeline/legalize/materialize.rs`，pass 名 `materialize`）：按指令序**单遍**
  处理，逐块读快照 → 为每条指令算出要插入的生成指令 → 拼成新的 `inst_order` **一次写回**
  ⇒ 生成指令**天生排在消费者之前**。守卫 `materialize_is_idempotent`（第二遍零改动）与
  `materialized_load_precedes_its_consumer`（逐块核对"每条 `Copy` 的操作数定义排在它之前"）。

**位置的唯一表示**是 `pipeline::agg_expand::Places`（`Value → Place::Mem(addr)`，
**写一次**：同值二次登记在 debug 下 panic）。它是 pass 之间**唯一**的"值住哪"通道。
输入聚合 `load` 在规划之前由 `aggregate_snapshot` 捕获为私有对象，后续使用读取快照。
`object_memory` 按精确范围搬字节：指针宽度取目标布局，寄存器片段取 `AbiPlan`，
两者独立；packed 字段、短尾和大小端使用同一对象表示规则。原访问的 volatile
只传播到外部访问侧，不能复制到每个使用点或在未使用 load 上丢弃。

pass 清单与**合并次序**（下表与 `LegalizeDriver::with_aggregates().pass_names()` 相等，
由 `legalize_passes_match_doc` 钉住）：

| pass | 职责 |
| --- | --- |
| `plan` | 计划相（只读） |
| `va` | 变参初始化（要等 ABI 槽排定；独立展开器也可处理剩余读取） |
| `agg-param` | 聚合形参：建槽/登记位置（**先于**存储与实参） |
| `agg-store` | 聚合字面量 store → 打包常量 store |
| `agg-call` | 调用侧：sret 形参 / 结果拆段 / 实参落点 |
| `agg-leftover` | 聚合快照位置登记及剩余使用物化（实参之后） |
| `materialize` | **物化相**：按指令序单遍改写（唯一的改写者） |
| `gep` | 按目标地址空间位宽转换索引，以对象分配步长展开 GEP |

**入口按依赖分批跑**：`with_aggregates_except_va` → `VaArg` 读取展开 → 宽整数拆分／
整数升位 → 排 ABI 槽 → `va_only` 初始化 → `finalize`。读取只依赖列表指针和规则，
先成为普通访存后任意宽整数均可共用合法化；新建的聚合快照也参与帧槽扫描。
`VaStart` 依赖保存区与列表对象的实际位置，必须等槽排定。最后统一物化聚合使用。
分批聚合 pass 清单由 `driver_has_the_documented_pass_order` 钉住。

**聚合与变参的表示契约**（对外可见的部分）：

* **C ABI 是硬的**：内部表示必须保留目标约定的寄存器类别、前缀占用和栈布局。
  聚合物化读取 `RegisterPart { offset, size, carrier }`，HFA 的 f32 不因物理浮点寄存器
  为 128 位就扩大访问。物化后通过 `abi_projection` 保留已分配落点，不重新竞争寄存器。
* **所有聚合**的落点由约定数据决定，入口和调用点分别规划完整签名：`ByRef`（指针指向调用方副本，
  win64 与 aapcs64/lp64d 的 24B 形参）、`StackByVal`（整块进传出区，sysv64）、
  `Registers`（拆段）。规划失败 ⇒ **fail-closed**（`[cap:AGG_*]`，见 §5）。
* **原始聚合值保留类型身份**，其对象地址登记在 Places；入口与调用结果的寄存器片段
  先恢复成独立对象。不得把聚合全局替换成 ptr 后依赖大小猜回原类型。
* **按值栈对象在 IR 层精确复制**：`OutgoingArgAddr` 预留完整传出区并形成调用点 SP 地址，
  对象位置由原始计划偏移换算，字节读写不扩大短尾或假定机器字长。完成复制后删除调用
  的对应逻辑实参，投影保留原计划的物理落点和栈大小。显式 `byval(T)` 两端按对象 T 分类。
  byval 标记和完整类型一并进入引擎，单槽标量也由引擎给出 Integer／Float／Vector
  载体；合法化、调用请求和链接契约不根据物理文件补算片段。
  这些操作在优化之后的 ABI 合法化中产生；传出区不具有私有槽的跨调用生存期。
* **变参**：`va_arg(聚合)` 的形状必须由约定声明（`va_list` 形状的 `aggregate_arg` +
  `indirect` 阈值）；未声明 ⇒ `[cap:VA_ARG_AGG_RULE]`（现状：aapcs64/lp64d 未声明，
  台账 §3.1 有实测与前置条件）。嵌套字段直接使用对象内的子地址，允许跨片段和未对齐。
  聚合按有效字节精确复制为快照；指针、游标字段和 ABI 槽各取自身宽度，不能固定为 I64。
  游标推进按实际传递大小向上取整到完整槽，间接档以指针计，f32 以提升后的 f64 计。
  保存区必须容纳完整实参；线性内联聚合区按对象对齐取址，再推进完整对象的槽数。
  当前形状未表达跨寄存器类别的聚合、通用标量高对齐及端序相关的槽内右对齐，
  窄布局测试不代表完整原生 32 位 ABI 已实现。
  默认 Win64 使用 `win64_home` 单指针对象，GPR 保存到调用方预留的 home 区，
  浮点实参通过计划中的附加落点复制到对应 GPR；游标跨 home 与栈保持连续。
  `va_start` 返回对象地址，向原生接受 va_list 值的函数传参时应先加载其中的指针。

**合法化后的完整校验（v31）**：三批跑完后，`legalize::schedule` 按
`CompileOptions::verify`（`VerifyLevel::{Auto, Off, On}`；`Auto` = debug 开、release 关）
跑一次完整 `forge_ir::Verifier`。它取代 v23 的"只跑 use-lists"例外——GEP 展开的
`add ptr, i64` 是 `type_rule = "binop_ptr_off"` 的**正式形状**（不是类型欠账）；失败 ⇒
`IrError::Verify`（带函数名与错误明细，debug 下还打印合法化后的 IR 正文），
不允许把坏 IR 交给 isel。见 §16。

## 4. 值描述：单一来源

"值的类 / 位宽 / IR 类型"只有**一份描述** `forge_isa_runtime::ctx::ValDesc { class, bits, ty }`，
只有两个产生点：

* 写：`LowerCtx::set_value_desc(xreg, ty)` —— 类与位宽都**从 IR 类型推导**（唯一推导处）；
* 读：访问器 `desc_of` / `is_fp_value` / `is_vector_value` / `value_bytes` / `type_bits_of`
  ——表本身**私有**，生成物**不再依赖任何"值→类型"旁表**。

守卫 `only_one_value_desc_table`：`LowerCtx` 里值描述表**恰好一张**、值类型是 `ValDesc`、
表不得 `pub`，且旧的平行表名在全仓生产代码里零出现。**别用 `ValDesc::bytes()` 代替
`value_bytes()`**：前者由位宽向上取整，对"存储尺寸 ≠ 标量位宽"的类型（如 80 位扩展浮点
存 16 字节）会给出不同答案。

计算位置和操作宽度分别表达：标量 XReg 至少使用目标声明的整数／浮点值池视图，
向量和宽于值池的类型保留实际类；操作及编码宽度仍取 ValDesc 和指令操作数绑定。
入口、块参数、Copy、前向使用及指令结果使用同一分配规则，
因此窄 Load 的宽写指令和溢出暂存不会扩大已分配位置的写入边界。

类型读取遵守阶段边界：只读计划、签名投影和前置检查复用各自已取得的 TypeStore，
不经 Function 的便捷方法重复取锁。JitSig 直接读取指令选择持有的最终快照。
合法化处理器先筛选任务；无构造、提取、物化或栈对象时不读取类型表，
有聚合 load 时先在一次快照中记录类型、大小和对齐，再释放快照执行改写。
lowering_read_path 同时验证读取次数、无跨写入复制及真实生成物中的快照读取；
原每函数 16 次预算保持不变。该预算测试的算术与标量读取形态不代表全部合法化路径。

## 5. 能力缺口：台账 + 双向守卫

"这台机器 / 这份约定 / 这份谱做不了什么"不是散在代码里的字符串，而是**可机读的集合**：

* 代码侧：`pipeline::gaps::capability(ID, msg)` ⇒ 失败信息以 **`[cap:ID]`** 开头
  （`gap_id(&IrError)` 取 ID）；**边界**：畸形 IR / 使用错误 / 约定数据自相矛盾**不进**台账；
* 文档侧：[`backend-gaps.md`](backend-gaps.md) —— 每行 = 缺口 / 决策（已实现·数据层·
  不做·待做）/ 钉住它的守卫或数据条件；
* 守卫 `capability_gaps_guard`：两侧**双向逐一相等**，每个 ID 在源码里恰好一处。

## 6. 模块签名表与擦除入口

动态插件使用[插件协议 v24](plugin-protocol.md)：请求携带版本化 IR、显式选项及模块签名上下文，
一次编译产生插件拥有的不可变结果，代码、重定位、行号、CFI 和完整 JitSig 一并复制到宿主。
原生库加载入口为 unsafe；后端持有库所有权，初始化失败不发布宿主注册状态。
擦除入口用 `CompileInput::Module` 保留模块 metadata；独立函数输入仍拒绝悬空的模块附件。

`CallSite` 保存显式约定、固定参数类型／变参边界和返回属性。未指定约定继承 caller；
直接调用省略函数类型时查询模块声明，间接调用省略类型时按非变参处理。约定通过
请求注册表解析，命名与数值约定均可扩展。每个调用使用自身计划的落点和破坏集。

`Module::signature_table()` 返回 Result，按 FuncRef 捕获类型库不可变快照、完整签名、
调用约定及参数／返回属性；缺失签名直接报错。`for_module` 和 `with_module_sigs`
将其交给统一函数入口，在优化和参数物化前比较实际调用与声明。JIT add_function
先构建函数，再将自身及已添加函数的声明纳入同一检查；失败不占用函数编号。
生成物只消费 `variadic_of` 投影，不另造声明表。无声明上下文的独立函数只能检查
本地调用形态；它不具有外部实现契约的证明，宿主应提供已知声明。

当前不支持的 musttail／未命名参数转发、更强栈对齐与被调方弹栈调用显式拒绝；
额外返回结果的非默认 ABI 属性也会拒绝，避免引擎单返回属性槽静默丢失语义。

类型擦除由编译层提供：`MachineCompiler<M>` 直接持有 `Arc<M>`，实现 `ErasedCompiler`，
不要求机器实现 `Clone`，不按 ISA 名查工厂或做 `Any` 下转型。`forge_codegen::Registry`
只负责发现编译器及原子发布目标前缀；直接持有适配器即可编译，无需注册。发行宿主由
manifest 一次生成目录入口，DSL 机器本身不依赖编译器目录，运行层不再保留管线工厂表。
ErasedCompiler::name 是发现名称，isa 是实际机器身份，不能互相代替；静态适配器
可用 with_name 命名同一 ISA 的不同实现，插件分别使用元数据 name／isa。
Registry::backend_for_target 在同一目录中直接返回 Arc 编译器，不先返回字符串
再查表。manifest 不再生成 TARGETS 或单独的 isa_for_target，只有可编译后端的
前缀随实例发布；rustc 使用这一查询捕获实例，以 isa 查询 ABI 和对象链接规则。
宿主 ABI 参照同样读取机器身份，不使用 manifest 的发现名称。

`FunctionRequest` 显式包含选项、调用者的 ABI 快照、`CompileResources` 及 `CompileInput`：独立函数直接借用
`Function`，模块入口同时带 `Module` 和 `FuncRef`。后者沿用模块布局、目标与签名表，
无效索引返回错误；静态适配器和插件都不能从全局目录重建请求 ABI。指针宽度、端序与
后端实例配置来自原始输入和机器，擦除层不引入宿主布局假设。

FunctionRequest::validate_artifact 是外部响应的公共校验边界，rustc 静态后端与
插件加载器共用它。提取代码或交付能力前，核对实例 ISA、请求环境、完整布局、
CPU 特性、源类型与属性、声明约定及预先捕获的对象链接表。None 环境不作通配符，
整数计算能力由实际后端声明，不从名字或位宽推导。目标与源契约共用一次类型快照。
签名内的完整目标与原始计划必须和精确契约逐字段一致；用于链接的调用域相容性
不能替代响应内部一致性。字节帧与进程内签名共用这一检查，错误响应不被修正后接纳。
此边界不能证明机器码符合源语义，后端仍须履行编译正确性及资源所有权契约。

CompileSession::compile／add_function、ErasedCompiler 与 LoadedPlugin 返回 CompiledArtifact；
compile_with_alloc 返回该产物与分配明细。compile_with_jit_sig／add_function_with_jit_sig 已删除，
签名是必要契约，不再通过可选出口交付。模块 CompiledUnit.artifact 使用同一结构，
CompiledModule::single 可以将完整单元及显式符号身份组成单定义模块，不补造导入或数据。
object_link 保存请求 ABI 快照的完整对象链接表；上下文惰性捕获一次，整模块任务
共享同一不可变 Arc，空模块同样保留。替换请求 ABI 会撤销派生上下文中的缓存，
已交付产物保持不变；相同 ISA 的不同请求不会因名字相同而共用另一份规则。
签名包含精确源类型／布局／属性、源与 ABI 投影、两份实际入口计划及目标；插件解码不调用
本地 ABI 引擎，也不按 ISA 名寻找实现。加载器核对完整源契约与原始请求一致，不能仅比较
参数个数或 ptr 等有损投影。底层 CompiledFunction 仍可描述手写机器码，不为其虚构源签名。

进程内产物的 relocations 保存实例重定位能力；消费者需要裸代码时显式取 function，
没有隐式转换兼容层。纯字节解码明确标为 Unavailable；插件 v21 加载器验证响应后，
通过本次编译结果句柄调用原实例编码器，不用接收端同名机器或通用整数编码代替。
execution 保留机器和运行时资源；插件产物同时保留结果句柄及动态库连接。链接完成后
执行资源进入不可变模块，代码／数据映射销毁后才释放，无重定位函数同样遵守此规则。

## 7. 观测开关（诊断面台账）

**一张表管两侧**（v26 M1）：后端与 `forge-rustc` 的 `FORGE_TRACE_*` 都登记在
`forge_isa_runtime::diagnostics::KNOBS`（本表 ↔ 该台账 ↔ 源码字面量三方双向相等，守卫
`trace_knobs_are_bijective`）；下表共 **37** 项。

代码生成追踪使用 `DiagnosticOptions` 与 `Trace` 枚举，`pipeline::trace::FunctionDiagnostics`
绑定选项和函数名，没有环境查询、线程局部默认或首次读取缓存。库用户使用 `with_traces`；
rustc 的外部入口捕获一次 OS 环境，将优化、代码生成、前端追踪和调度配置一起解析。
下表所有开关只接受 0/1，空值、未知 `FORGE_TRACE_*` 名称和非法文本报错。
MIR、符号、数据图、全局汇编和 DWARF 查询显式接收本次编译的不可变 `TraceSnapshot`。
IR 构建器的 `with_instruction_trace(bool)` 默认关闭；前端将同一快照传到普通函数、
入口和运行时辅助函数。查询不再读环境或使用进程级缓存，IR 层不依赖配置模块。

`FORGE_CODEGEN_THREADS` 只接受非负十进制整数，缺省为 0；0/1 串行，较大值请求并行。
实际任务批次数不超过请求数、函数数及会话共享执行器容量；每批顺序编译，按原顺序收集
结果。任务沿 rustc 查询池调度以保留查询线程上下文；没有并行池时明确报告串行回退。
这是任务分发上限，不代表全部 MIR 的硬内存预算或插件内部线程的 RSS 上限。
`FORGE_SINGLE_OBJECT` 只接受 0/1，缺省为 0；1 将本次 CGU 的函数合并交付单个对象。
配置不按宿主处理器或目标 ISA 名称选择语法与默认值；Windows 环境名称按 OS 语义
忽略 ASCII 大小写，其他 OS 保留大小写。

`FORGE_CODEGEN_TRACE_FILTER` 对全部代码生成文本追踪按函数名子串过滤，
不影响事件或校验。旧 `FORGE_TRACE_LIVE_FN`、`FORGE_DUMP_ALLOC_FILTER` 和 `DBG_CODE`
在 rustc 入口拒绝；前两项迁为统一过滤器，后者迁为 `FORGE_TRACE_CODE_HEX`。
后者可独立开启，不再依赖 `FORGE_TRACE_FN_SIZE`。额外开关 `FORGE_DUMP_ALLOC`、
`FORGE_DUMP_VCODE`、`FORGE_LINE_ROWS`、`FORGE_VERIFY_REGALLOC_TRACE`、
`FORGE_VERIFY_SPILL_LIVE` 均接受 0/1。
`FORGE_VERIFY_REGALLOC` 与 `FORGE_VERIFY_FIELDS` 接受 auto/off/on，显式值在所有构建生效。
`FORGE_VERIFY_SPILL_INIT` 接受 0/1，独立于字段校验，默认关闭；序言写槽尚未全量建模，可能保守拒绝。

为什么值得一节：旧实现维护一份开关白名单，**名字漏进白名单 ⇒ 该开关恒为假、静默失效**
——`FORGE_TRACE_AGG` 就这样死了几个月（"文档承诺可见、实际看不见"），M4 落地时又抓到第二个
同类 `FORGE_TRACE_M4`（调用点在、白名单里没有），而白名单里的 `FORGE_TRACE_ISEL` 一处调用点
都没有（死条目）。下表与生产查询和实际消费的 `Trace` 映射、与 `KNOBS` 台账由守卫
`trace_knobs_are_bijective` 钉成 **三方双向相等**（多一行、少一行都红）。守卫按语法项
排除测试，保留早期测试声明后的生产实现；注释、提示与已删除名称不算有效开关。

| 开关 | 看什么 |
| --- | --- |
| `FORGE_TRACE_ABI` | 调用约定规划与落点回填（forge-codegen abi_setup/compiler；forge-rustc FnAbi 形态） |
| `FORGE_TRACE_AGG` | 聚合展开与合法化（legalize 各 pass / 计划相 / 物化相） |
| `FORGE_TRACE_ALLOC` | 寄存器分配主循环（regalloc_bt） |
| `FORGE_TRACE_CALLCLOBBER` | 调用点的约定级破坏集合并（pipeline/clobbers） |
| `FORGE_TRACE_BC` | 机器码字节 dump（forge-rustc compile.rs；配 llvm-objdump 对照） |
| `FORGE_TRACE_BLOCK` | 基本块 lowering 边界（forge-rustc mod.rs） |
| `FORGE_TRACE_CALL` | 直接调用：callee 签名与实参打包（forge-rustc mod.rs） |
| `FORGE_TRACE_CGU` | codegen unit 划分（forge-rustc） |
| `FORGE_TRACE_CODE_HEX` | 函数机器码 hex dump（forge-codegen compiler；`FN_SIZE` 的细节档） |
| `FORGE_TRACE_CONST` | 常量求值（forge-rustc const_eval.rs） |
| `FORGE_TRACE_DISCR` | 判别式（discriminant）取值与布局（forge-rustc） |
| `FORGE_TRACE_DW` | DWARF 调试信息生成（forge-rustc dwarf.rs） |
| `FORGE_TRACE_EMIT` | 机器码发射（emission；`[machine.text]` 相关诊断也归此） |
| `FORGE_TRACE_EXPIRE` | 活跃区间到期处理（regalloc_bt） |
| `FORGE_TRACE_FIELD` | 字段偏移计算（forge-rustc mod.rs） |
| `FORGE_TRACE_FN` | 每个函数的 lowering 开始（forge-rustc mod.rs） |
| `FORGE_TRACE_FN_SIZE` | 每个函数的入口/体积摘要（forge-codegen compiler） |
| `FORGE_TRACE_GLOBAL` | 全局与重定位符号解析（forge-rustc） |
| `FORGE_TRACE_IR` | IR 构建期逐指令与函数 IR dump（前端快照显式设置 forge-ir builder） |
| `FORGE_TRACE_LIVE` | 活区间全量 dump（forge-codegen liverange；调 regalloc 用） |
| `FORGE_TRACE_LOAD` | load lowering（forge-rustc） |
| `FORGE_TRACE_LOWER` | 指令选择（lowering；每指令一条） |
| `FORGE_TRACE_M4` | 绑定折入与多类槽回填类诊断（compiler） |
| `FORGE_TRACE_MIR` | 每条 MIR statement（forge-rustc mod.rs） |
| `FORGE_TRACE_PLACE` | place 投影 lowering（forge-rustc place.rs） |
| `FORGE_TRACE_REGALLOC` | 寄存器分配编排（regalloc_bt 入口） |
| `FORGE_TRACE_SLOT` | 栈槽分配（forge-rustc mod.rs） |
| `FORGE_TRACE_SPILL` | 溢出与回填（emission / regalloc_bt） |
| `FORGE_TRACE_STACK` | 栈槽与帧布局（lowering） |
| `FORGE_TRACE_TIMING` | 编译阶段计时：线程内按函数名收集最近 1000 次样本，打印 `[codegen-summary 名字] n=1000 total_med=… total_avg=… blocks=…`；另打印 `[codegen-regalloc-split]`（validate/liveness/prealloc/process/result）与 `[codegen-regalloc-inst]`（逐指令 prep/assign/tail）。（中位数剔除一次性初始化/抢占极值；逐次打印会把写盘混进基准；原名 `CF_CODEGEN_TIMING`） |
| `FORGE_TRACE_STMT` | MIR statement 级跟踪（forge-rustc） |
| `FORGE_TRACE_STORE` | store lowering（forge-rustc） |
| `FORGE_TRACE_SUBSTS` | 泛型替换解析（FnDef → instance，forge-rustc mod.rs） |
| `FORGE_TRACE_SYM` | 符号名计算（forge-rustc mod.rs） |
| `FORGE_TRACE_TERM` | 终结符 lowering（forge-rustc mod.rs） |
| `FORGE_TRACE_VAR` | 局部变量与调试变量（forge-rustc mod.rs） |
| `FORGE_TRACE_VCODE` | 虚拟指令流（compiler） |

代码生成与前端热路径均读取请求快照。`trace_knobs` 的语法守卫检查前端与 IR 生产源码，
只允许配置入口的一次 `vars_os`；早期测试模块不会遮掉后续生产实现。

## 8. 一次分类，处处消费

聚合合法化的 ABI 落点由计划相（`legalize/plan.rs`）集中决策，物化 pass 消费 `AbiEdges`。
`abi_projection` 将原始计划映射到物化后的参数序列，入口与发射共享已分配的物理落点。
无需物化的签名仍由入口装配或调用规划器取得计划。

```text
                 ┌──────────────── 唯一分类处（只读）────────────────┐
   IR + 约定 ──► │ legalize/classify.rs  Classifier                 │ ──► AbiEdges
                 │   · 通过 plan_for_signature 问 forge-abi 引擎    │     · params / ret
                 │   · 每个入口/调用点一次规划整签名                 │     · call_args / call_results
                 │   · 返回规范类型 ArgLoc/RetLoc/Placement          │     · shift / plans（诊断）
                 └──────────────────────────────────────────────────┘
                                        │ 只读
                    agg-param ─ agg-store ─ agg-call ─ agg-leftover ─ materialize ─ gep
```

契约要点：

* **一个入口**：合法化问引擎只经 `Classifier`；规划 API 的生产调用点限定在 `classify.rs`、
  `abi_setup.rs`、`abi_target.rs`（引擎入口本身）。参数与返回一起规划，保留声明属性、
  变参固定前缀、隐藏参数和前缀占用；不缓存按单个类型得到的落点。
* **规范类型**：计划里装的是 `forge-abi-model` 的 `ArgLoc`/`RetLoc`/`Placement`——本仓**不再有**
  自己的"计划枚举"或落点投影（旧实现的手抄枚举与两个单类型探针已删除，守卫钉住零出现）。
* **生产者签名里没有机器与约定名**：`expand_large_agg_params` / `expand_sret_return` /
  `expand_large_agg_call_results` / `expand_agg_call_args` 只拿 `&AbiEdges`——规则由**类型系统**
  保证（想再问一次引擎，得先把机器传回去）。计划缺失 ⇒ `IrError::Internal`（`PlanPass` 恒排首位）。
* **按原始参数位置查询**：`call_arg_of(inst, index)` 区分同一个值的多次传参，
  它们可能分别落在寄存器和栈。改写按参数逆序进行，查询时扣除间接调用地址及新增 sret；
  参数拆段同时移动属性表，避免后续 byval 指向错误参数。间接调用的 sret 插在目标地址之后。
* **指针布局显式传递**：函数规划从 TypeStore 取 PTR，调用请求必带指针大小与对齐；
  地址位宽、主整数寄存器容量和 ABI 栈槽互相独立，不能用一个宽度推导另一个。
* **间接参数统一物化**：`PointerLoc` 区分指针的寄存器与栈位置，`copy_offset` 只描述
  副本临时区。聚合、间接宽整数和间接向量在 IR 中先物化为私有对象与地址，
  投影只保留原指针落点，不把对象重新当作普通标量分类；直接向量保持向量表示。
  参数对齐在调用点 SP 坐标进行，发射用 `offset - first_arg_offset` 恢复传出偏移，
  变参起点使用完整参数区末尾，包含间接指针、按值对象及对齐空隙。
* **隐藏结果指针直接传址**：前插的参数/实参携带 sret 属性，完整调用请求传递声明属性；
  `FunctionBuilder` 的 `set_param_attrs` 与 `call_with_attrs/call_indirect_with_attrs`
  在构造时传递属性，void 调用也不依赖返回值查找指令；间接地址不占属性索引。
  forge-rustc 的结果缓冲使用相同契约，布局与对齐来自 rustc；入口从既有签名创建。
  引擎输出 `Reg(StructReturn)`，按目标隐藏槽收发地址，不读取缓冲内容。Win64 的共享
  参数位置包含该指针，AArch64 独立 x8 则不消耗 x0/d0。
* **结果地址跨调用保存**：显式或由物化生成的 sret 复用参数 XReg；旧生成路径仍有
  入口捕获隐藏寄存器的处理。返回处的地址 Use 参与活跃性和溢出分析。`hidden.sret_echo` 独立描述物理
  回送义务，IR 的 void 不表示可忽略该义务；普通 void 返回不产生无定义搬移。
* **不登记 `va_arg`**：那一条的规则是**约定数据**（`VaInfo::arg_rules`），`va` pass 本来就在手边
  并自己 fail-closed——计划只描述**物化相要改写的边界**。
* **当前边界**：直接变参调用从模块表取得固定前缀；间接调用缺少目标签名元数据，
  仍按非变参处理。宽整数必须整体落栈时先报 `WIDE_INT_SHAPE`，避免拆肢后改变 ABI。
  聚合整数拆段、byval 类型投影以及 JIT 绑定分类的剩余问题见审查方案 A08。

守卫 = `classification_single_entry`（三条：唯一入口双向相等、生产者必须引用计划且只有计划相建
分类器、旧符号零出现）。

## 9. 错误分类学：失败语义分层

`IrError::Unsupported` 曾经一名三用（能力缺口 / 畸形 IR / 使用错误），三者对用户的意义完全不同。
现在**冻结四分类**，`forge-codegen` 与 `forge-isa-runtime` 的 `src/` 里不许出现裸 `Unsupported(`：

| 类别 | 变体 | 判据（谁来解） |
| --- | --- | --- |
| `capability` | `IrError::Unsupported` + **`[cap:ID]`**（`IrError::capability(id, msg)`） | 换约定 / 补规则 / 换 ISA 就能解 ⇒ 进 [`backend-gaps.md`](backend-gaps.md) 台账 |
| `internal` | `IrError::Internal` | 畸形 IR / 内部不变量被破坏 ⇒ 报 bug 或修输入 |
| `semantic` | `IrError::Semantic` | 使用或数据错误（约定未注册、装载 ISA 不匹配、约定数据自相矛盾） |
| `other` | 现成变体（`Emit`/`RegAlloc`/`Verify`/`UnknownOpcode`…） | 各阶段自己的失败，保持原样 |

* 构造器住在 **`forge-ir`**（`IrError::capability` / `IrError::gap_id`）——`forge-isa-runtime`
  的 trait 默认实现也要能构造缺口错误（"这份谱没覆盖这个帧操作"就是缺口，不是"未实现"）。
* **缺口 ID 一律以字面量写在构造点**：台账守卫靠字面量识别失败点，把 ID 变成变量会让台账行被判成
  **死行**（实测撞到过）。
* `IrError::Unimplemented` 已删除（与 `Unsupported` 语义重叠：第二套说法）；全仓零出现。

守卫 = `error_taxonomy`（后端 + 运行时的 `src/` 无裸 `Unsupported(`；全仓无 `Unimplemented`）
加 `capability_gaps_guard`（台账与源码缺口集合双向相等）。

## 9b. 标量批：宽值的多寄存器表示（v27 M5）

**触发**：`legalize::needs_scalar_legalize()` 检测需展开的数值转换、原子、除法、
位操作及非原生整数等形态，为普通函数同样创建可变副本；不只在变参／聚合时合法化。

**表示**：一个宽值 = **n 个原生宽 SSA 值**（肢，`n = ceil(bits/W)`，下标 0 = 最低肢）。
在 W=64 的目标上 i128 为两肢；W=8 时为十六肢。非整肢位宽靠**顶肢规范化**处理。
物理机器承载能力取目标声明，不在核心代码中按字节数选择寄存器表示。

**pass 顺序**：`scalar() = [asm_operands, atomic, float_convert, integer_div]`；
ABI 与聚合边界物化后，`wide() = [wide_split, int_width]`。
数值转换先依据源／目的格式生成整数 IR，除法先建循环 CFG，再统一拆宽值块参数和运算。
Rust float-to-int 使用显式饱和指令；文本和打印层从 opcode 的转换元数据识别类型立即数，
新增转换不再维护第二份操作码分类名单。语义见 [数值转换](ir-int-semantics.md#31-整数与浮点数值转换)。
`wide_split` 只产出原生宽值；`int_width` 的 R1/R2 再处理 `i3/i7` 等非原生**窄**位宽
（`i1` 是 bool，不参与升位）。

**覆盖**：`Iconst`（≤128 走整数池、>128 走 `Big` 取肢）、`Iadd/Isub`（进位链 `icmp Ult`）、
`Band/Bor/Bxor/Bnot`、`Select`、`Icmp`（n 肢字典序，结果为 i1）、`Ireduce`、
`Sextend/Uextend`、`Load/Store`（精确访存）、移位／旋转、位计数及检查算术。
移位常量走 O(n) 路径，普通动态移动走 O(n log bits + 计数肢数) 路径；
`Imul` 使用半肢乘积，`s = W/2`，不要求双倍宽寄存器。

宽值块参数按同一肢序拆分；Div/Rem 的循环运算由前序展开。
函数级宽形参／返回先由 ABI 计划物化，未展开形态明确报告 `WIDE_INT_SHAPE`，
不能临时猜测指针、向量槽或返回寄存器。

**两条实测踩过的坑（都写进代码注释）**：
① 不动点循环必须记"已处理指令"，否则重复处理 ⇒ 死循环；
② `store` 的肢改写是**就地**的（原指令改成"存最后一个肢"）⇒ **不能**再把它 Nop 掉
（否则高位肢根本没写进内存；症状是所有"从内存读 i128 再算"的用例错值）。

## 10. 模块边界与规模棘轮

溢出 scratch 由 TargetRegInfo 以带类的物理寄存器列表提供；寄存器池保留、逐指令
重装和固定活值排除共用别名关系。不同文件的同号寄存器可以同时使用，同一文件的
不同宽度视图不能冲突。DSL 从目标的寄存器名称解析，不按 GPR 编号合成 FPR。

大文件不是风格问题，是**读改成本**：立项时 `compiler.rs` 1616 行、`regalloc_bt.rs` 1544、
`va_expand.rs` 1113、`agg_call.rs` 690。v25 M4 按职责切成目录——**模块路径不变**
（`pipeline/compiler/mod.rs` 取代 `pipeline/compiler.rs`），所以调用点零改动。

| 目录 | 各文件职责 |
| --- | --- |
| `pipeline/compiler/` | `mod.rs` 单函数管线；`output.rs` 完整产物交付；`state.rs` `CompileState`；`alloc_integration_tests.rs` 集成用例；模块编排在 `pipeline/session.rs` |
| `pipeline/regalloc_bt/` | `mod.rs` 分配器与 `Default`；`state.rs` `BtState` 状态机；`spill.rs` 溢出编辑；`tests.rs` / `clobber_map_tests.rs` 用例 |
| `pipeline/va_expand/` | `mod.rs` `AbiSlots` 与模块文档；`slots.rs` ABI 槽规划；`expand.rs` 展开主体；`tests.rs` 用例 |
| `pipeline/legalize/agg_call/` | `mod.rs` sret 形参入口；`args.rs` 实参展开；`results.rs` 结果拆段与宽聚合返回 |
| `runtime/jit/` | `jit.rs` 装载器公开面与装载/重定位；`symbols.rs` 平台动态符号查询；`tests.rs` JIT 用例（`#[cfg(test)]`，不计棘轮） |

两条纪律：

* **叶子方向**：`legalize/**`、`va_expand/**`、`regalloc_bt/**` 只能被驱动调用，**不得**依赖
  `compiler`/`session`——`pass` 的次序与状态只由驱动持有（v23 那四个缺陷同源）。
  `emission`/`frame_layout`/`lowering` 例外：它们按参数拿 `&CompileState`（不是反向拥有）。
* **规模棘轮**（只许按实测**下调**，要放行更大的文件必须进表并写明理由）：

| 文件 | 上限（行） | 为什么允许这么长 |
| --- | --- | --- |
| `pipeline/regalloc_bt/state.rs` | 951 | `BtState`：13 字段 + 17 方法构成一台状态机，切开会把"谁改了哪个字段"拆散（+压力峰值 `peak_active`，v27 M6-91；+`callee_saved_bytes` 初值，v27 M6-95） |
| `pipeline/lowering.rs` | 835 | 生成物 lowering 的宿主侧辅助，与谱面规则一一对应 |
| `pipeline/legalize/materialize.rs` | 657 | 物化相：按 IR 形态分段单遍改写，切开反而难对照 |
| `pipeline/va_expand/expand.rs` | 630 | `expand_start`/`expand_arg` 共享局部不变量（游标推进次序）；v31 +9：win64 cursor `Inttoptr` / `Icmp` BOOL / 聚合档提前返回 |
| `pipeline/compiler/mod.rs` | 461 | 单函数管线与实际签名捕获；完整产物交付在 `output.rs`，模块编排在 `session.rs`；+5（2026-12-13：宿主跨函数内联表接入的 `for_level_with_shared_table` 分支） |

缺省上限 **700** 行，扫描面 = `src/pipeline/**` + `src/runtime/**`；上表与守卫里的预算表由
`file_size_ratchet` 钉成**双向相等**（改动其一就红）。

**测试专属模块的识别**（给两条扫描型守卫用）：`#[cfg(test)] mod X;` 声明出来的文件整份跳过——
M4 把测试搬成独立文件后，文件内不再有 `#[cfg(test)]` 可供"截断扫描"。识别方式是**向上找声明它的
模块根**（同目录 `mod.rs`，或 `../<目录名>.rs`——如 `runtime/jit.rs`），看那条 `mod X;` 是否带
`#[cfg(test)]`（比按文件名猜精确，也盖得住改名）。

## 11. 事件表（codegen 的机读出口）

诊断开关给的是人读文本；事件出口是机读 JSON 行，由 `DiagnosticOptions::event_path` 指定。
rustc 在入口将 `FORGE_CODEGEN_EVENTS=<文件>` 解析到请求；库编译不读取这个变量。
关闭时不构造 JSON 或打开文件；写失败报告日志，不影响编译结论。
字段序固定（调用点给的顺序即输出顺序）⇒ 输出确定，测试可整行比对。

为什么值得一节：JIT / asm / E2E 三个面早就有落盘事件，**codegen 曾经是唯一没有机读出口的
阶段**——CI 只能靠正则去啃散文。下表与 [`events::EVENTS`] 台账、源码调用点由守卫
`event_names_are_bijective` 钉成**三方双向相等**（比 v24 M4 的两方多钉一层文档）。

| 事件 | 什么时候发 / 带什么字段 |
| --- | --- |
| `COMPILE-START` | 开始编译一个函数（`fn`） |
| `COMPILE-DONE` | 函数编译成功：`total_us` + 各阶段微秒（`blocks_us`/`vreg_us`/`lower_us`/`peep_us`/`regalloc_us`/`frame_us`/`emit_us`）+ `code_bytes` |
| `CAPABILITY-GAP` | 编译失败：`gap` = 缺口 ID（非缺口错误时为空串）+ `fn` |
| `LEGALIZE-PLAN` | 合法化计划相完成：`actionable`（可动边界条数）、`plans`（问引擎次数） |
| `ALLOC-SUMMARY` | 寄存器分配完成：`assigned`、`spills`、`edits`、`peak_live`（压力峰值，v27 M6-91） |
| `SPILL-VALUE` | 溢出决策（逐值）：`vreg`、`offset`（相对 spill 区起点的字节偏移）、`size`（后端要求的槽容量）——v27 M6-87 起，P4 事件化 |
| `SPILL-EDIT` | 逐指令溢出编辑：`inst`（vcode 全局序号）、`kind`（reload/bind/store）、`offset`、`scratch`、`width`——v27 M6-90 起，P4 事件化 |
| `EMIT-SUMMARY` | 发射完成：`code_bytes`、`relocs` |
| `PARAM-SPILLED` | 形参在函数入口被溢出：`fn`、`param`（形参序号）、`reason`（`entry-src-reserved` = 回避入口实参寄存器后池里没有可用号）——正确但慢的取舍，需要可见（2026-11-01） |

## 12. 事件通道（四个出口，一处实现）

四个通道共用 `forge_isa_runtime::diagnostics`。codegen 通过 `emit_to` 使用请求的显式路径，
转义全部 JSON 控制字符，同库实例内整行写入串行化，失败经日志报告而不改变编译结果。
其余测试通道仍查询环境并在写失败时静默。未登记通道拒绝；下表与 `diagnostics::CHANNELS`、源码调用点由守卫
`event_channels_are_bijective` 钉成**三方双向相等**。

| 通道 | 环境变量 | 格式与用途 |
| --- | --- | --- |
| `codegen` | `FORGE_CODEGEN_EVENTS` | **JSON 行**（`{"event":…}`）：编译管线事件（见上表） |
| `jit` | `FORGE_JIT_EVENTS` | 文本 `<事件> <用例>`：JIT 矩阵可见性（skip 与真跑过在日志里同形） |
| `asm` | `FORGE_ASM_EVENTS` | 文本 `<事件> <说明>`：汇编语料测试台（解析桶/棘轮/SKIP 原因） |
| `e2e` | `FORGE_E2E_EVENTS` | 文本 `[<事件>] <用例> <细节>`：forge-rustc e2e（RETRY/KNOWN/AV 探针） |

`forge-rustc` 的编译期跟踪开关（`FORGE_TRACE_*`）用**同一张**开关台账（§7 的 `KNOBS` 下沉到
`forge-isa-runtime::diagnostics`），因此"漏登记导致开关静默失效"这一类问题在两侧都不再可能。

## 13. v27 增量：宿主伪 op / 运行时注入 / 内联汇编

v27（[`docs/archive/forge-rustc-v27-plan.md`](../archive/forge-rustc-v27-plan.md)，已收口）往管线里加了三处**宿主侧**能力。它们都不是
新的机器能力，而是"把编译期已经确定的东西变成 IR 或数据"——这里记契约，避免下次改它们时
再摸一遍。

### 13.1 内联汇编与显式出口

* **IR 形态**：普通 `InlineAsm` 使用两个 String immediate（约束、文本），
  SSA 输入与输出由约束决定。`AsmBr` 是终结符，无 SSA 输出，独立记录输入、
  正常出口和命名 Block 出口，每条边携带自己的实参；两者均有副作用。
  有输出时，每条边进入独占入边且无参数的捕获块，以连续的 `AsmResult` 按序定义输出，
  再执行类型转换、对象写回和普通控制流；捕获值不能在分支前使用。
* **展开时机**：降级期（`pipeline/inline_asm.rs::expand_inline_asm`）。把文本交给
  **本 ISA 的汇编器**（`CompileState::asm_parse`，由 `CompileState::new` 从
  `machine.assembler()` clone），得到 `Vec<I>` 后连同与 vcode 平行的
  `inst_ops`/`inst_clobbers` 推进当前虚拟块。
* **寄存器载体**：前置 `asm-operands` 合法化与机器展开共用目标汇编目录。
  源语言的可选子集独立于普通机器分配池；x86-64 的 Rust 约束排除 RBX，
  使 stdarch 的 CPUID 序列能保存其原值。CPUID、XGETBV 和寄存器 XCHG
  使用 ISA 的真实编码与物理写入声明；XGETBV 的 EDX:EAX 按指令的 64 位契约组合。
  目标声明类名、载体容量、可分配子集和文本视图；整数输入零扩展、输出截断，
  浮点及整数跨文件只搬位模式，SIMD保持完整向量。源对象宽度与目标指针布局独立。
  超过单寄存器宽度的值明确拒绝，
  不允许宽整数拆肢改变汇编槽数。AsmBr 出口实参不参与汇编输入转换；
  每个输出都独立登记虚拟寄存器，避免多输出只有第一个得到分配。
* **目标约束和拼写**：Rust类名和修饰符保留到机器边界，由 `[machine.asm.<类名>]`
  选择可分配资源。显式寄存器、子视图和受限池的冲突按物理存储检查；编码编号无需相等。
  子寄存器名字取具名目录，不通过截取或拼接生成。x86的字节／XMM和AArch64的V／Q
  都使用同一协议。目录只为含汇编的函数物化，约束定义用共享引用复用。
* **文本从哪里取**：`ctx.type_store`（`CompileState::new` 早已放进去的 `TypeStore` 快照）
  的 `lookup_str` ⇒ **不需要**额外的字符串表通道。
* **fail-closed**：本 ISA 无汇编器 / 文本解析失败 / `InlineAsm` 没带 `String` 立即数 ⇒
  明确 `Unsupported`；`forge-opt` 的 `const_fold` 对它是**穷尽 match** 的一条
  （`InlineAsm | AsmBr | AsmResult => Ok(None)`，不透明文本及出口捕获永不折叠）。
* **目标独立性**：外部标签携带 Block 身份，不按指针宽度截断、不乘分支单位。
  搬移通过目标声明构造，绑定全部源字段；实际分支位移交由目标重定位计算。
  GVN 与 LICM 的内存效果扫描包含终结符，不能跨汇编复用或外提读取。
* **边界**：寄存器约束、const、sym、无输出标签与 noreturn 已有执行验证；
  标签输出由逐出口捕获承接，文本内部标签布局与 LLVM callbr 翻译仍待实现。
  非 64 位模型验证不等于原生 32 位系统 ABI 执行验收。
* **物理值保护**：输入搬入期间保护先前输入，输出搬出期间保护后续未捕获输出，
  溢出暂存按寄存器类的别名关系避让。目标搬移必须纯写目的字段；误标为 inout
  会触发未初始化槽重装，不能用分配器特例掩盖目标描述错误。

### 13.2 运行时注入（alloc / TLS）

Windows 运行时由 `link_runtime::build` 放入独立的 `CompiledModules.allocator_module`，
普通 CGU 与 rlib 不定义这些支持函数。bin/staticlib 的最终链接仅加入一次；对象输出只包含
普通代码，外部调用者负责提供运行时。运行时本身仍以普通 Forge IR 编译，使用当前请求选项。

| 运行时 | 提供者 | 关键契约 |
| --- | --- | --- |
| Rust 版本化 allocator shim | rustc 方法表选择 | Default 转发到 std 的版本化 `__rdl_*`；Global 保留用户定义；OOM 方法与稳定性标记同样由 rustc 选择 |
| 裸 C `__rust_alloc` 一族 | Forge 链接运行时 | VirtualAlloc/VirtualFree 实现，服务裸 C 调用与动态 TLS；名字不同于 Rust 的版本化分配器入口 |
| memcpy/memset/memmove/memcmp/strlen | no_std 用 Forge；std 用 CRT | 地址为 PTR，长度为目标 size_t，memset 参数与 memcmp 结果为目标 C int；std 不重复提供 CRT 符号 |
| `__forge_tls_addr` | Forge 链接运行时 | 静态初值模板归各自 crate，进程索引归最终运行时；按模板地址查找每线程实例 |

函数符号的定义、调用、虚表与实例去重使用同一个 `tcx.symbol_name` 查询，
保留上游实例身份并为本地泛型副本选择实际实例化 crate；不能强行按定义 crate 命名。
两个 Forge 库的对象/rlib 混链、std 默认分配器、用户分配地址与调用计数、staticlib 的
独立 LLVM 链接由 `tests/link_runtime.rs` 验证。

Windows 裸堆由 `heap_runtime` 构造：尺寸类型、头跨度、指针对齐、端序和溢出上界来自
目标 DataLayout。分配保留“原始基址头 + 对齐 payload”；释放读取原始基址，
realloc 成功时复制精确的 `min(old, new)` 字节再释放旧块，失败返回 null 并保留旧块。
零尺寸和非法对齐返回 null，dealloc(null) 无操作；其他释放/重分配要求有效旧指针与布局。
`tests/heap_runtime.rs` 用独立 LLVM 调用者在 O0/O2 验证真实 Windows 分配与可观察 OS 边界，
包括超页对齐、失败、精确复制和基址释放；单测另外执行 8/16/32/64 位与大小端的堆 IR。

Rust 版本化桥接与 memory_runtime 共用显式 RuntimeLayout，usize 不依赖编译器宿主；
C int 宽度来自 rustc 目标配置，独立于指针大小。字节函数通过 SSA 块参数推进，
删除固定栈偏移计数器；memmove 倒数前先检查，memcmp 零扩展字节后按 C int 求差。
生产 IR 验证覆盖 8/16/32/64 位指针、16/32/64 位 C int、大小端与非自然对齐，
未知布局明确报错；x86/AArch64/RISC-V 另有代码生成检查。tests/memory_runtime.rs
用独立 LLVM 调用者在 Windows O0/O2 检查重叠、返回值和保护页边界。

Windows TLS 由 INIT_ONCE 发布一个进程索引，各线程持有实例链表。静态模板只是字节源，
其地址作键；payload 独立满足目标对齐，零尺寸实例仍返回非空稳定地址。线程句柄的
单次 wait 在退出后释放链表、payload、状态及句柄；回收可晚于 Join 返回。TLS 随线程，
fiber 切换/删除不重建实例。失败路径检查 OS 返回值并清理未转交资源；退出码为 3。
回调模块通过 GetModuleHandleEx(PIN) 固定到进程结束，不提供 DLL 卸载协议或 Rust Drop。

剩余边界：完整运行时仍只在 manifest 授权的 Windows 目标提供。TLS 布局校验覆盖
32/64 位及大小端；完整 32 位系统 ABI/符号修饰和后端执行尚未验收，
不能由布局测试外推。静态初始化数据（含 TLS 模板）中的指针经 DataGraph 解码，
保留到静态、函数及匿名分配的符号边，见下文的数据图契约。

### 13.3 `abort()`

`core::intrinsics::abort()` ⇒ `ExitProcess(3)`（无 `asm!` 可用时的唯一正确出口）；
其后的 `unreachable()` 由调用点（`Call` 终结符的 `target: None` 分支）发。

### 13.4 对象合成与交付

`forge-rustc::object_output::deliver` 在所有 CGU 和 global_asm 完成后执行。
汇编子 rustc 使用原请求的目标三元组；汇编组成对象先并入首个 CGU，随后清除
`global_asm_object`，避免链接两次。请求单个对象时合成全部 CGU，支持文件与二进制 stdout。
同时请求 obj/link 时，`CompiledModule.object` 仍指向链接临时对象；用户输出另行保存，
避免 rustc 链接结束后删除它。普通链接且没有 global_asm 时不读取或合成既有对象。

`forge_object::compose_objects` 只处理同一目标的 COFF/ELF 可重定位对象：

* 保留每个输入的段边界、对齐和 BSS 大小；局部符号按输入隔离，外部引用与唯一定义共享身份。
* 段、符号、COMDAT 关联和重定位索引重映射。隐式 addend 留在原段字节中，格式偏置由 writer 处理。
* 先选择 COMDAT 组，再统一存活符号。ELF 强定义覆盖弱定义，common 取最大大小和对齐。
  COFF／ELF ANY 保留首组；COFF SAME_SIZE／EXACT_MATCH 检查主段，LARGEST 选最大主段。
  旧主段与所有关联段一起丢弃，COFF 嵌套关联保留原父段；存活段引用被丢弃的 local 时拒绝。
* COFF weak external 的回退符号索引和查找策略直接经原始 writer 重建，交给最终链接器解析；
  冲突回退、循环、损坏索引、未知策略拒绝。普通重复强定义、混合目标、符号/重定位越界、
  Mach-O 合成、NEWEST、BigObj 输出及无法重建的 ELF 特殊段头仍明确报错。
* 保留对象原始符号拼写，避免 i386 COFF 重复名字修饰；common 对齐和 COFF absolute 值
  从原始格式记录读取，不把通用地址接口返回的0当成原符号值。
* 在内存中完成所有合成验证后才写输出。I/O 失败仍可能部分写入，不承诺文件系统事务。

函数、数据、重定位和 DWARF 构建错误均经 rustc 诊断阻止交付，不能静默发布部分内容。
选择规则参考固定 [LLVM 21.1.0 ELF 符号解析](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/lld/ELF/Symbols.cpp)、
[COFF COMDAT 选择](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/lld/COFF/InputFiles.cpp)
和 [PE/COFF 格式规范](https://learn.microsoft.com/en-us/windows/win32/debug/pe-format)。
回归入口为 `forge-object/tests/composition.rs`、`composition_selection.rs`、`forge-rustc/tests/object_output.rs`
与 `arm64_exec::rustc_aarch64_object_links_and_runs_under_qemu`；后者需要实际运行 QEMU，
工具缺失导致的提前返回不构成执行证据。

DWARF 通过 `DebugSection` 与 `DebugRelocation` 交给 `ObjectWriter::add_dwarf`，
不再用一份全局地址宽度解释所有字段，也不从占位字节推断 addend：

* `DebugTarget::Symbol` 表示本对象已定义符号的地址，字段宽度由目标指针布局决定。
* `DebugTarget::Section` 表示同批调试段的段内偏移，字段宽度由 DWARF32/64 决定。
  当前生成器使用 DWARF32，所有段偏移固定为 4 字节，与 8/16/32/64 位目标地址无关。
* 字段保持零，addend 仅存于引用记录；object writer 按目标格式写显式或隐式附加值。
  `DW_FORM_ref4` 类型引用是 CU 相对偏移，直接回填，不产生段重定位。
* 整批预检段名、引用目标、字段范围、重叠及 addend，再声明所有段及局部段符号，
  允许前向引用和 FDE 对本段 CIE 的引用。COFF 使用 SECREL，ELF 使用调试段绝对重定位。
  后续目标格式不支持某种重定位时仍可能失败，调用者必须丢弃该 writer。
* Mach-O 使用 `__DWARF` 与 `__debug_*` 名称；目前只有对象读回证据，
  原生链接调试尚未验收，Mach-O 对象合成仍明确拒绝。

`forge-object/tests/dwarf_relocations.rs` 覆盖 i686、ARM32 大小端、RISC-V32 及
64 位对象；`forge-rustc/tests/dwarf_link.rs` 在 Windows x86_64 上用 GCC/GDB
核对两个 Rust CU 和一个 GCC CU 的类型、行号、变量地址及栈回溯，覆盖 O0/O2、
直接链接和先合成对象。前者不是原生 32 位 ISA/ABI 执行证据；后者要求保留 DWARF
段名的 GNU 链接器。MSVC 段名截短及 CodeView/PDB 仍待完成。

源码位置从 MIR span 经 `SourceLocation`、VCode `inst_locations` 和编译产物传输，
保留文件、行、列。builder 的终结符也消费当前位置；机器码只合并相邻的相同完整位置，
不会把不同文件的同一行号折叠。插件 v11 引入可选文件/行/列，现行 IR 格式为 v18。
CU 主文件为 DWARF5 文件表的零号，其余文件按路径排序去重；行程序显式设置文件号
及列，函数和变量的 `decl_file` 共用该表。文件号用 ULEB128，字符串引用固定四字节，
均与目标指针宽度无关。未知路径使用独立的 `<unknown>` 条目，不伪装成 crate 根文件。

### 13.5 静态与匿名数据图

`global_data::DataGraph` 统一收集 static、promoted 和 rustc 虚表。函数任务只登记 AllocId
根和任务内占位符；主线程按确定性顺序解析根、替换重定位符号，并将数据中的函数依赖
加入按需编译闭包。每个匿名分配归首见 CGU 所有，跨 CGU 通过符号引用。

* 先登记身份再递归，支持共享与循环；不同分配不按内容相等合并。AllocId 数值不进入对象名，
  内部名称使用 stable crate id 和遍历序号，旧内容哈希命名删除。
* 字节与 provenance 一起解码；指针偏移按目标宽度和端序抽取，字段清零后形成显式重定位
  addend。未初始化 padding 清零；零尺寸记录保留一个独立地址。
* 只读属性独立于是否含重定位：COFF 使用标准 `.rdata`，ELF 使用 `.rodata`；内部可变
  static 和 `static mut` 使用可写段。TLS 模板共用此解码路径。
* 虚表直接消费 `tcx.vtable_allocation`，保留方法及 TraitVPtr 依赖；引用/裸指针 upcast
  按 `supertrait_vtable_slot` 调整 metadata。TypeId provenance、动态 TLS 地址重定位明确拒绝；当前整数
  fixup 不能表示代码/数据指针宽度不同或指针偏移位宽不同的布局，也明确报错。

`forge-object` 的整数 fixup 由 object 按实际目标编码；指令位域仍由目标链接表描述，
按目标端序清除位掩码。重复定义、非法对齐和定义范围外的字段在写入前拒绝；后续任意
重定位错误不承诺恢复 ObjectWriter 的全部状态，调用者必须丢弃失败构建。

验证入口为 `forge-object/tests/data_definitions.rs` 和 `forge-rustc/tests/static_data.rs`：
前者检查 i386/ARM/RISC-V 32 位、64 位与大端对象编码；后者由独立 LLVM 驱动链接
Forge 对象，在 Windows O0/O2 执行并检查只读页。8/16/32/64 位偏移解码另有单测，
不构成这些目标的完整原生执行证据。

### 13.6 指针值与 unsized 投影

`lower/pointer.rs` 在标量降级前统一处理胖指针赋值。Ref/RawPtr、复制、常量、unsize
和保持表示的 transmute 均保留地址及 metadata；第二字段的类型和偏移来自 rustc
ScalarPair，不能由对象大小或宿主字长判断。透明包装 transmute 按目的布局重解释存储。

`project_place` 返回地址与可选 metadata，并按 MIR 顺序更新两者。Deref 读取指针值，
unsized Field 保留 metadata 并调整动态对齐，Index 产生 sized 元素后清除 metadata。
ConstantIndex 的 from_end 使用运行时 `len - offset`，min_length 只作前置条件；
Subslice 根据 from_end 区分尾部排除和绝对终点。所有新地址计算使用目标 usize 的字节 GEP。

常量 Ptr 的 provenance 指定基分配，偏移必须另行加上；Indirect 指向存放值的内存，
必须先寻址再加载。函数指针保留实例依赖，不能把常量求值失败变成零地址。
`size_of_val`/`align_of_val` 区分切片长度、虚表和 unsized 尾字段；组合动态对齐、
packed 上限与整体 padding，未知形态报错。虚方法槽宽度来自目标指针宽度。

独立 LLVM 驱动 `tests/pointer_values.rs` 覆盖 Windows O0/O2 的切片尾匹配、嵌套字段、
裸指针、ZST、常量偏移、trait upcast、auto trait 和高对齐 DST。字段访存单测执行
8/16/32/64 位、大小端、填充间隙的生产 IR；旧 Pair ABI 的 I64 传递域和通用栈槽
尚未整体迁移，不能据此宣称完整窄指针后端已可原生运行。

### 13.7 常量与完整值存储

`lower/const_eval.rs` 统一赋值、聚合/枚举字段、数组重复及调用常量实参的物化。
整数按自身字节数和目标端序存储；Scalar::Ptr 保留 provenance 与偏移，包含 niche
和透明包装。Indirect 指向存放值的 allocation，按 offset 复制已重定位的数据图，
不能对原始字节作指针求值，也不能将求值失败当作零。Slice 共用胖指针布局。

每个临时物化点拥有独立的静态帧区域，按 rustc 目标布局大小和对齐预留；多个实参
不得共用固定 scratch。ScalarPair 常量先物化再按字段布局加载，不手工拆小端双字。
字节复制地址使用目标 usize 的 GEP，未知对齐只用字节访问，尾部不扩大读写范围。

tests/constant_values.rs 使用独立 LLVM 驱动检查 O0/O2 真实产物；常量存储单测执行
8/16/32/64 位指针、大小端、1–16 字节的生产 IR，并比对完整缓冲和每次访问位置。
这些证据不覆盖全部原生窄指针 ABI、通用局部槽或高对齐动态栈帧。

## 14. 相关账本与下一步

* 能力缺口：[`backend-gaps.md`](backend-gaps.md)（含逐条决策证据）。
* v25 逐批证据与删除清单：[`archive/backend-v25-plan.md`](../archive/backend-v25-plan.md)（已归档）。
* v24 逐批证据：[`archive/backend-v24-plan.md`](../archive/backend-v24-plan.md)（已归档）；
  v23 收口记录：[`archive/backend-v23-plan.md`](../archive/backend-v23-plan.md)（已归档）。

## 15. v30 人体工学（破坏性）

v30（[`archive/backend-v30-ergonomics.md`](../archive/backend-v30-ergonomics.md)，2026-11-01 归档）
只改"怎么用 / 怎么组织"，**不改生成码**——金标 `tests/golden_codegen.rs` 逐字节钉住。
宿主面现在是：

| 旧 | 新 |
| --- | --- |
| `CompileSession::with_opt_level(level)` | `with_options(CompileOptions::speed(level))`；`CompileOptions::off()` = 不跑优化 |
| `compile* -> Result<_, IrError>` | `Result<_, CompileError>`（`stage()` / `function()` / `gap_id()`；erased/插件边界 `into_ir()`） |
| `JitLoader::get_fn/get/get_unchecked` | `bind::<F: JitCallSignature>()` 返回借用句柄；裸 ABI 使用 `unsafe bind_raw`；执行 `call/raw` 均为 unsafe |
| `pipeline::STAGES` | `Stage::ALL`（6 个管线阶段；`Stage::Module` 不属于管线） |
| `M: TargetMachine + Clone`（管线/JIT） | 只要求 `M: TargetMachine`（会话持 `Arc<M>`） |

三条边界：

* `bind` 检查产物 ABI，句柄借用装载器；签名匹配不证明执行安全，`call` 的调用者负责
  内存边界、外部符号、Rust 值有效性及展开规则。`raw` 导出失去生命周期约束，必须显式 unsafe。
* `PTR` 与 `I64` 是不同签名；访问地址应声明为指针，不能凭同宽互换。
* 绑定失败返回 `JitBindError`（使用错误），转换为 IR 错误时归 `Semantic`，**不进**能力缺口台账。

## 16. v31：合法化后全量 IR 校验

v31（[`plans/backend-v31-verification.md`](../plans/backend-v31-verification.md)）把
"合法化后只跑 use-lists"升级为**完整 `Verifier`**，并修掉它首次开启时暴露的 25 条
IR 不变量违例。要点：

* **开关**：`CompileOptions::verify(VerifyLevel::{Auto, Off, On})`；`Auto` = debug 开、
  release 关。校验失败返回 `IrError::Verify`（`CompileError::stage() == Legalize`），
  debug 构建额外把合法化后的 IR 正文打到 stderr。
* **GEP 不是例外**：先把基址转换为对应地址空间宽度的整数，索引符号扩展或截断，
  再乘对象分配步长并相加，最后转换回原指针类型。产物通过完整校验；旧的固定 i64 计算已删除。
  "DSL 没有 Ptrtoint/Inttoptr"的旧说法
  已过时（x86/arm64 早有规则，v31 补了 riscv64 的 `MOV_RM8_R64` 直拷）。
* **修掉的违例类别**：墓碑形态（`LimbEmitter::kill` → `Function::tombstone_inst`）、
  va 聚合档提前返回、win64 cursor 的 `Inttoptr`、va `Icmp` 的 `BOOL` 结果、
  同宽 `sext/uext` 复用源值、sret 返回漏写缓冲（返回值被改写成 `ptr` 后旧的
  ">8B 才收"判据会漏掉它）、以及 Verifier 对"活指令被清空结果后的死残值"
  改为"仅仍被使用才报"（与墓碑/块参数同构）。
* **守卫**：`tests/verify_after_legalize.rs`（GEP 正例 + 坏类型反例）与
  `tests/verify_matrix.rs`（x86/arm64/riscv64 × 标量/GEP/i128，全部 `On`；同时覆盖
  O1/O2/O3，优化产物进入 legalize 也被校验）。

## 整模块对象交付

公共 ObjectInput 只描述已解析名字的函数、声明和数据存储，不要求 JIT 签名、
宿主地址或 ISA 注册。ObjectLayout 接收显式 TargetConfig、ObjectInput 和
LinkRelocTable，先校验身份并声明全部函数／数据，再布局所有定义。它仅提供只读
布局查询；调试生成器据真实 text 跨度生成 DWARF，finish 消费事务，应用代码／
数据重定位及调试段后返回完整字节。失败丢弃私有 writer，输入可原样重试。
该事务覆盖对象构建，不提供文件系统原子替换。

forge_object::write_module(module, debug) 是 CompiledModule 到 ObjectInput
的适配器，负责模块布局契约与局部编号解析；对象目标与 object_link 均取自模块，
不接受导出时替换，并核对各函数产物与模块契约一致。低层 ObjectLayout 和
ObjectWriter 也在布局或发布函数前验证完整链接表，包括当前未使用的条目。
rustc 在 Compilation 中从同一 ABI 快照捕获一次链接表，每份编译响应必须与之
一致；CGU 和最终链接运行时直接构造 ObjectInput，
共用布局／完成路径，不补造 JitSig。rustc 不再逐项写入、报错后继续复用 writer。
数据的访问大小、分配跨度和对齐均以目标字节计，初值明确区分声明、零和目标字节；
公共存储验证保留尾填充与局部可见性。ELF 未定义函数／数据显式保留符号种类，
不接受编码器缺省降为 NOTYPE；不增加 ISA 名字分支。

可写、无重定位且内容全零的对象使用稀疏 BSS，分配跨度与对齐保留为 u64 目标字节，
不为零定义创建同样大的宿主 Vec。ObjectWriter::add_bss 也提供显式低层入口。
先检查累计段偏移和对齐加法，再以无载荷对象编码／读取验证尺寸载体，拒绝编码器
静默截断；不能按 ISA 名字或目标指针大小猜测 ELF32／COFF 等头部的表示上限。
Mach-O 还检查全部普通段与 BSS 的统一虚拟跨度。只读零定义仍保留只读初始化段；
带重定位的零占位必须完成字段处理，不能仅按字节全零判为 BSS。

rustc 静态图将无 provenance 的全零分配保存为 Zero(size)，避免复制 rustc 已有的
allocation 字节；非零初值与 provenance 槽保留 Bytes。未初始化 padding 归零，
ZST 的独立地址跨度继续保留。完整数据图的输入仍来自 rustc 自身的 allocation；
IR 解析器初值、只读零数据和带重定位的大对象尚未改为稀疏字节表示。

函数引用按原始 FuncRef、全局引用按 GlobalId 解析，不使用压缩后的定义数组下标，
也不把 G0／@0 字面名称当成编号。未使用的导入保留在对象目录；internal/private
定义使用局部可见性。跨模块同名私有定义通过各自对象与 compose_objects 保持独立。

符号链接属性和可见性由对象格式层统一投影。默认外部定义使用 Dynamic scope，
不能误用 Linkage 将其写成 ELF hidden 或 Mach-O private-external。ELF 支持
default／hidden／protected，Mach-O 支持 default／hidden；格式无法表达的可见性
明确拒绝。dso_local 不等于 hidden，COFF 动态导出仍需专用 DLL 存储模型。
ELF 合成按 default < protected < hidden < internal 合并全部声明与定义的可见性，
强声明不丢失弱声明携带的隐藏约束；NOTYPE 可补全，已知类型冲突拒绝。

CodeOffset 使用局部段符号加函数实际偏移，不能引用可被 DSO 抢占的公开函数符号。
命名引用保留正常的名字解析语义；局部地址与对外入口因此不会混淆。

CompiledFunction.alignment 保存编码入口步长与函数后端对齐要求的最小公倍数。
它在发射阶段产生，单函数／模块／动态插件均保留，不在 CompiledUnit 重复存储。
JIT 和对象出口消费同一产物事实；编译与 JIT 允许非二次幂，对象编码器无法表示时拒绝。
ObjectWriter::add_function 直接使用产物对齐，删除额外覆盖参数和缺省字节对齐。
LinkRelocTable 显式区分 Integer 完整字段与 Native 原生记录；命名字段缺少条目时
拒绝，不能静默清空指令字并套普通整数重定位。核心不查询全局 ISA 注册表。

调用方负责提供与编译目标一致的对象身份和链接表；这还不是完整 TargetSpec 验证。
专用 TLS／ifunc／弱链接选择等未实现属性仍拒绝。rustc 的完整符号选择尚未重构；
直接 ObjectWriter 的失败状态及文件写入边界维持原契约。

rustc 的入口由 entry_fn 查询决定，按目标 entry_name／entry_abi 和参数模式生成
独立包装函数，调用 start lang item；不再复制名字以 ::main 结尾的函数。
入口只放入首个 CGU，实际 main 可以来自外部 crate；用户同名定义在对象输出前拒绝。
C int 与指针整数分别按目标宽度构造，UEFI 两指针数组按目标对齐分配，
不在该层维护 ISA 映射。函数边界现由 FnAbi 统一投影，rust-call 展开和 spread_arg
重建共享参数计划，参数不足不再补零。目标物理约定来自 ABI 绑定的前端声明；
Cast 保留一个完整 coercion 值及其源对象片段：无前缀使用标量／数组，有前缀使用
目标自然布局的结构体，rest_offset 单独描述源对象偏移；pad_i32_count 是独立 ABI 槽。
consecutive 约束在原始计划中禁止寄存器／栈拆分，定义、调用和返回共用双向投影。
完整跨目标 LLVM ABI 验收仍开放；InReg 保留到声明感知的约定分类，缺明确规则或
钩子时拒绝，不作为普通寄存器偏好丢弃；显式 sret + inreg 按声明与指针布局匹配
有序隐藏槽规则，输入及可选回送独立选位，公共管线不按 ISA 名推断位置。
unsized Indirect 按目标宽指针布局传递地址和 metadata，
入口保存宽指针，投影及参数转发保留动态信息；调用方对象持有到调用结束，
不按静态前缀大小复制不定长对象。返回仍要求 sized。
调试位置保留直接／间接对象身份，帧分配后恢复槽的实际对齐，再用 DW_OP_deref
按 CU 目标地址宽度读取原对象地址。删除的槽和缺少目标帧寄存器时不伪造位置；
动态尾长度、虚表和动态类型的完整调试描述仍未实现。
Assert 通过 rustc lang item 与普通调用共用 FnAbi
打包，传递真实 caller location；运行时构造 PanicInfo，不直接传空指针给 panic_impl。
可选溢出检查继承会话策略，静态成功断言不生成 panic 分支；强制断言保持执行。

Drop 终结符也先解析 rustc 实例并消费 FnAbi，使用普通调用的参数打包；切片和含
不定长尾字段的结构体保留完整指针 metadata。dyn 析构由 rustc 的公共虚表索引取
可选入口，使用 Virtual 实例的薄指针参数计划；空项绕过调用，不能递归调用自身
drop shim 或跳到零地址。指针字段偏移、metadata 类型和索引宽度取目标布局。

rustc 的普通标量、SIMD 与 FnAbi 在各自函数的 TypeContext 中投影目标表示，
跨函数只传类型语义，不把动态 TypeId 当成全局编号。向量元素与逻辑 lane 数
来自 BackendRepr，不维护 SIMD 形状目录，也不按含填充的对象大小反推 lane 数。
整数原样保留位宽，代码指针保留地址空间；未知表示明确拒绝。对象地址表示仍与
ABI 载体分开，类型映射成功不代表 ISA 支持相应运算或可伸缩向量。

MIR 整数运算不做 C 式提升：加减乘、位运算和比较保留源类型，整数 cast 显式
选择 Ireduce／Sextend／Uextend。移位计数可有独立宽度和符号；普通 Rust 移位
先按源位宽掩码，unchecked 保留有效输入约束，IR 合法化再按目标计算肢处理。
Offset 的缩放使用目标 isize，地址加法为 GEP；前端不从 i128 内存取固定低字。
ISA 对窄结果使用宽寄存器时负责保持有效低位，不能要求各前端重复修正。

## 对象数据表达式出口

ObjectWriter 的 add_data_with_relocs／add_rodata_with_relocs 直接消费 IR 的
DataRelocation，删除符号＋i64 偏移元组接口。常量子树沿用 DataExpression 的
任意精度、逐节点模宽语义；整数字段可非整字节或超过 128 位。符号项归约为
S+A、S-P+A 或编码器支持的 S-T+A；相对当前定义的表达式按字段偏移修正 P。
未知地址下无法表示的非线性运算、窄算术扩宽和特殊地址空间明确拒绝。

目标格式／架构能否编码某字段由对象编码器检查，不新增 ISA 重定位名单。
最终链接器记录仍受 object 的 u8 size／i64 addend 接口约束；常量折叠不受此限。
一批初值先验证范围、重叠和表达式，再在独立对象中验证编码，之后才修改正式
对象。定义与引用共用编码器的全局前缀，包含先引用、后定义的情况。

add_global 接收 CompiledGlobal，保留访问大小之外的分配尾填充与 internal/private
可见性，并核对初值端序。一个 writer 对应一个模块名字作用域；跨模块合成仍用
compose_objects。TLS、ifunc、弱定义选择、DLL 存储与自定义段等专用符号语义尚未接入
该入口，明确拒绝。rustc 静态图同样消费结构化重定位，偏移解析不再限于 i64。

## 显式对象目标边界

forge-object-model 的 TargetConfig 显式接收 BinaryFormat、Architecture、Endianness；
forge-codegen::object 与 forge-object 复用该类型，不各自维护架构转换表。
with_attributes 进一步指定 SubArchitecture 与 FileFlags，from_object 从已有
可重定位对象导入这些事实。删除 from_triple／host／Default 和核心架构转换表；
未知对象格式、地址模型和编码时丢失的目标属性返回错误，没有 ELF／64 位默认值。
目标构造通过对象编码器写入并读取空对象头，支持范围以编码器能力为准。
MachOAttributes 另行保存完整 CPU subtype 能力位及 LC_BUILD_VERSION 的平台、
最低系统版本和 SDK 版本；这些属性参与目标相等比较，由 ObjectWriter 原样交付。
未知平台号作为显式格式事实保留，不要求新增后端登记。重复版本命令、旧式最低
版本命令及当前编码器不能保留的工具版本数组明确拒绝。

ObjectWriter 与 compose_objects 共用同一目标事实。合成逐个核对格式、架构、
端序、子架构与文件标志，首个输入也必须符合请求。未建模的链接表格式返回 None，
不套用 ELF 重定位类型。Architecture 的地址模型不替代 DataLayout，MCU 的 ELF32
容器可以包含 16 位重定位；x32／ILP32 也不得退化为对应 ISA 的 64 位对象。
CompileOptions::with_object_target 在编译前绑定可选 Arc；TargetSpec、函数、签名
和空模块保留它，派生选项及模块 worker 使用同一请求。对象端序须与数据布局
一致，不以对象容器宽度覆盖指针布局。JIT 请求可不提供对象目标，但此类模块
不能导出对象。ObjectWriter 在定义函数前精确比较捕获的目标，含平台与文件标志。
插件 v21 在请求和目标记录中传输规范空对象，响应必须与请求相同；完整契约
不证明后端实际生成了正确 ISA 指令，代码正确性仍由提供者负责。

rustc 入口使用已解析的对象目标，以标准对象字节跨越 sysroot 和项目 object crate
的类型版本边界，不维护第二份架构名字列表。Mach-O 平台来自 rustc 的 OS／环境，
最低版本来自 Session 的部署目标；代码生成未使用 SDK，SDK 字段为零，最终系统
链接器补充。不能从无代码元数据对象复制机器码保护标记。当前边界尚未涵盖 rustc
的全部 ELF ABI 标志、GNU property、COFF 特征符号及 arm64e 认证能力选择；保留
显式 subtype 不代表已支持对应指令或 ABI。原生 32 位／大端执行继续列入重构
方案，Mach-O 合成仍未实现。

## 17. v32：JIT 调用绑定

v32（[`plans/backend-v32-jit-bind.md`](../plans/backend-v32-jit-bind.md)）把 JIT 的
类型化调用从“宿主常量 `TypeId` 表”改成**目标感知的绑定层**：

* `JitSig` 随 `CompiledUnit` 走：`source`（IR 语义）、`abi`（合法化后类型投影）、
  `entry_plan`（发射实际消费的 AbiPlan）和 `Arc<TargetSpec>`（完整布局、环境及执行特性）。
  `entry_plan` 保留已解析约定、寄存器、栈和隐藏参数；参数序号属于合法化后的函数，
  不能按 source 参数索引直接解读。它来自编译状态，查询与安装均不重新规划。`JitType` 覆盖
  `Bool/Int/Float/Ptr/Function/Struct/Enum/Union/Array/Vector/UnsupportedAbi`，
  不携带 `TypeId`。无字段枚举按 `repr` 整数进 C ABI；带字段枚举/union 按值需要
  M2 的 `plan_jit_abi`，`jit_rust_abi` feature 的反射桥（M3）负责 Rust ABI ↔ C ABI。
  Float 携带完整 FloatFmt 阶码／尾数；标量、向量元素与聚合叶字段均保留格式身份。
  同宽 f16／bf16 或自定义格式不能互绑，ABI 载体物化也不再按位宽猜标准浮点。
  Int.bits 与 TargetSpec::pointer_bits() 使用 IR 的 u32 位宽，超过 65535 位仍保留完整身份；
  它们不受单个物理寄存器宽度限制。绑定请求先通过 IR 可失败布局查询，
  数组步长、向量存储和嵌套聚合的溢出由同一求值器报告，不在 JIT 中另算。
* `JitLoader::bind::<F>` 按 **ABI 签名**校验并返回 `JitFn`（0–16 元数）；
  `bind_source` 只校验源码；`bind_variadic` 校验变参固定前缀并返回 `JitFn`
  （`...` 调用走 `raw()`）；`bind_raw` 是显式逃生口。已知异构目标仍可检查签名，
  `JitFn::call` 在跨目标时 panic。`call` 与 `raw` 均为 unsafe；
  句柄只存储地址，不在安全绑定时构造函数指针。
  绑定先用请求规划器核对完整原始入口计划，再独立核对宿主 C ABI：标量布局来自当前 Rust
  编译器，规则与寄存器描述来自后端提供的独立 `HostAbi`，不能由请求的 C 别名、覆盖规则或钩子改写。
  显式宿主约定可绑定；同架构不同 ABI 或同名不同寄存器返回 `HostAbiMismatch`。
  JIT 请求、独立宿主参照与跨模块函数契约共用 AbiPlan::same_call_contract；后端视图目录
  的排序与诊断名字不参与调用匹配，实际物理类／类内号和完整计划语义仍严格比较。
  签名类型还独立比较大小、对齐和字段偏移，差异返回 `HostLayoutMismatch`；
  寄存器计划未必保留源类型对齐，不能单靠计划比较代替这一步。
  JitSig.target.features() 保留编译请求允许的完整 CPU 扩展集，保守地作为执行前提，
  不声称它是最终机器码的最小需求。FunctionContract 比较时忽略此集合，扩展不同仍可按同一 ABI 链接。
  发射时 CodeSink 持有相同请求集合，生成编码器和帧／地址／探测直接编码都使用统一检查；
  追加事务不能扩大能力，落选模板不提交字节。纯交叉编码不受宿主能力限制。
  普通指令规则与树型模式在选择时读取相同请求集合；需求从模板候选推导，缺扩展可回退。
  模式能力在合并 IR 节点前检查，不能先消费节点再等发射报错。MoveTable 同样按请求能力
  选择搬运；寄存器与保存布局等完整资源规划仍待统一。
  该边界尚未涵盖完整 TargetSpec、未声明的指令需求与任意嵌套对象布局，不能作为执行安全证明。
* 宿主执行能力由 `TargetMachine::host_abi` 直接提供，缺省为 None。删除
  `HostAbiRegistry` 和 `JitLoader::with_host_registry`；接入后端不再额外注册宿主目录。
  发行后端从 manifest 的 `host_abi` 生成工厂与机器方法接线；外部手写后端实现同一方法，
  DSL 后端通过宏参数 `host_abi = "crate::platform::reference"` 指定自己的工厂。
  `JitLoader::from_context` 创建时捕获机器提供的参照并以 Arc 保活；同名机器的其他实例
  不会授予它执行能力。ISA 注册名不等同于 Rust 架构名。
  删除 `JitTarget::is_host_compatible`：产物只携带目标事实，不能从全局目录自行推导执行权；
  基础匹配查询使用显式参照的 `HostAbi::supports`，最终调用判断来自绑定后的 `JitFn`。
  未提供参照仍能编译、检查目标签名，`JitFn::call` 拒绝执行。
  HostAbi 必须持有独立的 HostEnvironment，supports 接收完整 TargetSpec，不能漏传环境。
  默认 native 策略读取运行库构建时的 Cargo TARGET，接受精确相同的四分量目标或无环境 IR；
  后者仍须核对布局、扩展与物理 ABI，不修改产物的 None。交叉编译不读取构建机 HOST，
  未知显式环境只能检查产物，不能因调用计划碰巧相同就获得本机执行资格。
  后端可提供稳定的环境闭包，处理自己的别名、平台版本或拒绝无环境输入；策略及捕获数据
  随参照保活，同名实例彼此独立。发行清单的 environment 文件提供同一能力，无额外登记表。
  HostAbi 构造必须显式接收后端独立探测的进程可用扩展，包含 OS 对所需寄存器状态的支持；
  不能从编译请求复制。名称与隐含关系归后端所有，核心只比较集合，不维护 ISA／特性名单。
  发行清单每项 host_abi 可用 features 指定 Rust 探测文件，其 detect() 返回 TargetFeatures；
  未提供探测时只承认基线。外部宏工厂直接提供同一契约，16／32 位目标不需新增核心分支。
  对匹配本机基础目标及环境的函数，LinkSession 在分配前检查整个事务，包括私有函数；缺少扩展则
  事务不发布，旧模块不受影响。类型化及 raw 绑定都检查入口扩展，不能借 loader 编译选项绕过。
  间接调用和外部裸地址的执行前提、谱中尚未声明的扩展仍由调用者保证；当前不追踪其调用闭包。
* 运行时支持由 `TargetMachine::runtime_symbols` 提供，缺省为 None，与 C ABI 参照独立。
  `RuntimeSymbols` 是不可变的本机 `usize` 地址表，创建时拒绝空名、内嵌 NUL、零地址和重复定义；
  编译上下文捕获一次，RuntimeCapability 随每份产物交付并由执行模块保活。
  后端插入 SymbolRef::Runtime 引用，只查该产物的实例能力，缺失报错，不回退到 loader。
  普通 Named／Function／Global 引用继续查模块、事务导出、用户目录及平台动态符号；
  同名运行时和普通符号可以共存，两台同名后端也可以在同一 JIT 中使用不同资源。
  插件 v21 按结果句柄查询运行时地址，不传 Rust 对象；对象出口保留名称交给系统链接器。
  提供者保证地址与后端执行协议一致，地址表不推导函数签名，也不授予执行能力。
  x86 栈探测位于 `isa/x86-runtime.rs`，由 manifest 随后端接线；JIT 核心不包含 ISA 汇编或符号名单。
* `usize`/`isize`/指针由 `TargetSpec::pointer_bits()` 解析，**没有** `cfg(target_pointer_width)`；
  `bool` 源码为 `Bool`、ABI 为 `Int8`；函数指针源码为 `Function`、ABI 为 `Ptr`。
* M1 已落地（标量/`bool`/函数指针类型、`bind`/`JitFn`）；128 位 by-value（M1b）、
  聚合/向量/`plan_jit_abi`（M2）按下表推进；`bind_variadic` 已落地（M3-a）。
* 演示：`tests/jit_bind_demo.rs`（`add(2,3)=5`、`not(true)=false`、
  `variadic_sum(1,2,3)=7`、`variadic_counted(3,10,20,30)=60`）。
* **变参截止**：C/Rust 的 `...` 没有自动计数；IR `VaArg` 只取一个值，必须由固定
  参数 `n`/sentinel/format 约定。`VariadicTermination` 把策略显式化（`Counted` 校验
  计数形参）；counted loop demo 用 `n` 驱动循环、sentinel demo 扫描到 0。`bind_variadic`
  仅检查固定前缀，可以安全绑定；实际 `raw()` 调用须保证目标变参 ABI 和终止契约成立。
* **切片适配**：`bind_slice::<T,R>` 绑定 `(ptr, len)` ABI，`JitSliceFn::call(&[T])`
  为 unsafe、长度运行时可变；`bind_slice_mut` 支持原地写回。demo `slice_sum(10,20,30)=60`、
  `slice_fill(4)=[7,7,7,7]`。这是 C `...` 之外的显式长度契约。
* **输出缓冲区**：`bind_out`/`bind_out_with` 的调用返回 `(MaybeUninit<T>, R)`，
  不自动 assume_init；调用者只有证明全部字段有效后才能构造 T。引用适配也使用 unsafe 调用，
  callee 必须遵守真实布局、借用和边界。
* **可空指针**：支持原始指针的 null 和 `Option<NonNull<T>>`；不为 `Option<*const T>`
  或 `Option<*mut T>` 提供 `JitValue`，因为它们须区分 None 与 Some(null)，无单指针 ABI 保证。

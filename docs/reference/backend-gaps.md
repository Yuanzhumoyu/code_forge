# 后端能力缺口台账（v24 M3）

> 状态：`[active]`（2026-10-11 建立；随缺口增删同步更新）
> 守卫：[`capability_gaps_guard`](../../crates/backend/forge-codegen/tests/capability_gaps.rs) ——
> 本表与**源码里的缺口集合逐一相等**（多一行、少一行都红）；扫描面 = `forge-codegen/src`
> 与 `forge-isa-runtime/src`（v25 M2 起，后者也构造缺口错误）。
> 分类学守卫：[`error_taxonomy`](../../crates/backend/forge-codegen/tests/error_taxonomy.rs) ——
> 后端/运行时的 `Unsupported` **必须**是缺口（畸形 IR ⇒ `Internal`，使用/数据错误 ⇒ `Semantic`）。
> 相关：[`backend-pipeline.md`](backend-pipeline.md)（管线契约）、
> [`calling-conventions.md`](calling-conventions.md)（约定层）、
> v24 收口记录 [`backend-v24-plan.md`](../archive/backend-v24-plan.md) §M3（已归档）。

## 1. 这张表解决什么问题

v24 立项时的侦察结论：能力缺口以 60+ 处 `Unsupported(...)` 的形态**散在代码里**——
没人知道"这台机器 / 这份约定 / 这份谱到底缺什么"，失败信息也只在触发那一刻可见。
后果是同一类问题被反复重新发现，而"其实已经支持了、只是没人试"的缺口也长期没人动。

现在每个"做不了"的失败点都用 `IrError::capability(ID, msg)` 构造（v25 M2 起住在 `forge-ir`：
`forge-isa-runtime` 的 trait 默认实现也要能构造缺口错误），消息以
**`[cap:ID]`** 开头：

* **失败信息自带身份**：用户/CI 可以按 `[cap:…]` 搜索、归类、按 ID 豁免；
* **台账可机读**：守卫把源码里的 ID 集合与本表的 ID 列**逐一相等**；
* **决策有落点**：每行必须写清"已实现 / 不做 / 待做"与**钉住它的守卫或数据条件**。

**边界（不进来）**：畸形 IR 与内部不变量（字段越界、常量池缺项…）、使用错误
（约定没注册、JIT 装载 ISA 不匹配）、约定/形状数据自相矛盾——三者都不是"这台机器做不了"，
混进来会让台账失去意义。

## 2. 台账

决策口径：**已实现** = 现在就能做（有守卫或真执行用例）；**数据层** = 机器做得到，缺的是
约定/谱/宿主的声明（改数据即可，不改代码）；**不做** = 明确不计划支持（写明理由）；
**待做** = 计划支持但尚未实现（写明前置条件）。

| ID | 缺口（谁在什么条件下撞到） | 决策 | 钉住它的守卫 / 数据条件 |
| --- | --- | --- | --- |
| `VALUE_POOL_TYPE` | ISA 值池承载不了该 IR 类型（值池 GPR/FPR 比类型窄） | 数据层 | 谱声明 `[meta].value_gpr_width` / `addr_width` / `value_fpr_width`；`forge-isa abi check` |
| `VECTOR_COMPARISON` | 向量 icmp/fcmp 的逐 lane 谓词尚无目标表示与 lowering | 待做 | IR 保留同形状 i1 向量；precheck 拒绝活向量比较，防止套用标量 GPR 比较；comparison_types 与 comparison_predicates 守护类型和能力边界 |
| `SIMD_WIDE_VECTOR_TIER` | 宽向量（>16B）字节数不在本 ISA 的宽向量档位里 | 数据层 | 谱声明 `[machine].vector_tiers`；`wide_vector_bytes()` 读它 |
| `SIMD_VECTOR_BYREF` | 该约定没声明向量 by-ref（`>16B` 向量参数/返回无处落） | 数据层 | 约定规则 `by_ref`；win64/sysv64 已声明，`forge-isa abi check <谱>` 逐条报告 |
| `VECTOR_BYTES_LOWERING` | IR 向量字节数既不是 32 也不是 64（没有 lowering 规则） | 不做 | 仅 V256/V512 有规则；其它宽度是 IR 层构造错误（v20 拍板） |
| `VECTOR_TIER_UNSUPPORTED` | IR 层出现了**宿主能力表**里没有的宽向量字节数（管线无法为它选指令） | 数据层 | 宿主 `wide_vector_bytes()` / 谱 `[machine].vector_tiers`（分工：`SIMD_WIDE_VECTOR_TIER` 是**谱**声明的档位表，这条是**宿主**交给管线的能力表） |
| `EXCEPTION_LANDINGPAD` | 异常处理 `landingpad` 无机器指令映射 | 不做 | P1.1 仅文本层解析/展示（见 `docs/reference/isa-dsl.md`） |
| `EXCEPTION_INVOKE_RESUME` | 异常处理 `invoke`/`resume` 同上 | 不做 | 同上 |
| `VA_SHAPE_MISSING` | 函数用了 `VaStart`/`VaArg`，但它这份约定没声明 `hidden.va_list` | 数据层 | 约定规则 `hidden.va_list`（形状数据） |
| `VA_INIT_MISSING` | 宿主没给 `LowerCtx::conv.va.init`（对象字段初值） | 数据层 | 宿主注册表给的 plan；`abi_setup` 填它 |
| `VA_CURSOR_FIELD_WIDTH` | `va_list` 游标字段宽度不是 1/2/4/8 | 不做 | 形状数据只应写这四档（写别的属数据错） |
| `VA_ARG_AGG_RULE` | 约定没声明聚合取参策略（`aggregate_arg`） | 待做 | SysV 已有分类取参，Win64 使用线性策略；AAPCS64/RISC-V 仍需按对象大小、对齐和寄存器规则分别建模，并提供外部调用证据，见 §3.1 |
| `VA_ARG_VECTOR_MEM` | `va_arg` 结果是向量：缺「内存→向量寄存器」取值能力 | **不做** | 见 §3.5：仓内**没有任何**构造 `va_arg(向量)` 的 IR 生产者（无真实用例）；x86 形态数据已具备（`SIMD_VECTOR_BYREF` 声明 by-ref），缺的是需求 |
| `VA_ARG_FLOAT_WIDTH` | `va_arg` 的浮点结果不是 f64/f32 | 不做 | 更窄浮点在变参里按默认提升走（f32→f64） |
| `SPEC_LOWERING_RULE_MISSING` | 这份谱没有该 op/树型匹配的降低规则（生成物的默认实现报错） | 数据层 | 谱里补 `[[lower.<op>]]`；`forge-isa lint --ops <宿主 op 表>` 逐条报告缺哪条 |
| `FRAME_EMIT_EPILOGUE_JUMP` | 这份谱没覆盖 `emit_epilogue_jump`（帧降低的默认实现报错，v25 M2 从 `Unimplemented` 收编） | 数据层 | 谱/生成器补该帧操作；默认实现 fail-closed |
| `SPEC_MOVE_TABLE_GAP` | 对象接收或标量位重解释缺少满足物理视图、值宽度和扩展要求的搬运候选，或有效位宽超出搬运接口表示；未物化调用的规划错误仍使用此标签 | 数据层 | 按 `data_width` 与真实源／目的视图提供能力；普通参数与标量 Bitcast 使用 `MachineInst::make_reg_move`，有效位宽独立于寄存器池容量。已删除按寄存器类别分派的旧通道；调用规划错误的标签归属仍待整理 |
| `SPEC_TERMINATOR_MISSING` | 这份谱没覆盖某个终结序列（`Jmp`/`Br`/`Ret`/trap/`Call`/`CallIndirect` 的指令缺失） | 数据层 | 谱面补 `[[lower.<终结>]]` 与对应指令（v21 W6：终结序列唯一来源 = 谱面；v26 M4 归并 10 个发射点） |
| `SPEC_FRAME_OP_MISSING` | 这份谱没覆盖某个帧/溢出操作，或没有 ABI 保存槽的精确宽度模板 | 数据层 | 谱面补 `[machine.spill]`/帧指令；变参保存不能用窄标量模板代替整向量槽 |
| `UNWIND` | `panic=unwind`：缺 SEH 展开表（`.pdata`/`.xdata`）、缺 `__rust_eh_personality`、缺 landing pad 降级 | **不做** | （v27 M2 决策）真做需要：CFI 描述每个函数的 prologue + 展开指令表 + personality 实现 + rustc 侧 `unwind` 表接线；当前 e2e 全部 `-C panic=abort`，拒绝点是 `codegen_crate` 的 panic 策略检查（带此 ID） |
| `TLS` | 线程局部静态（`#[thread_local]`） | **已实现** | Windows 动态 TLS 使用 INIT_ONCE 发布一个进程索引；模板地址区分静态实例，每线程链表保存值。线程句柄单次 wait 在退出后释放实例、状态和句柄，fiber 切换/删除保持线程身份。系统与分配失败明确终止；回调模块固定到进程结束。外部 Rust TLS 按 rustc 定义者 shim 与 FnAbi 调用，与 LLVM 共享真实地址。ELF TLS 存储、对齐、初始化及重定位已实现；x86 ELF LP64 后端四模型取址已执行真实 Linux 验证，GD/LD 在共享库中保留解析器调用，LLVM 消费者身份与并发隔离通过。AArch64 原生模型及 Linux rustc 入口仍待接入，rustc 继续明确拒绝，不能把 Windows 模板用于 Linux。入口 `__forge_tls_addr(template, size, align)`；无 Rust 析构与 DLL 卸载协议。32/64 位布局通过 IR 校验，完整原生 32 位系统 ABI 尚未验收；并发、失败注入和回收见 `tests/tls_runtime.rs`，跨编译器身份见 `tests/external_tls.rs`，原生对象与 Linux 取址证据见 `forge-object/tests/native_tls_addresses.rs` 和原审计计划 |
| `INLINE_ASM` | 内联汇编的指令、约束和控制流需要统一 IR 与机器语义 | **待做** | 无标签纯文本、in/out/inout、命名寄存器、const、sym 地址与 noreturn 已有执行用例。AsmBr 显式建模输入、正常出口、命名 Block 出口及边实参，Stage A 为 214/214。AsmResult 承接逐出口输出，先捕获再转换和写回，固定活值保护覆盖溢出暂存。目标目录统一受限寄存器池、载体、物理别名及子寄存器拼写；8/16/32/64位与大小端载体模型、x86字节／XMM真实O0/O2执行及LLVM独立编码已通过，AArch64 reg/vreg/vreg_low16按同源目录声明。文本内部标签布局及原生非64位完整汇编执行仍待完成 |
| `SHARE_GENERICS` | `-Zshare-generics=yes`：跨 crate 共享泛型实例会让链接期缺符号（LNK2019），错误离现场很远（`WA-04`） | **不做** | v27 M4-②：**编译期明确拒绝**（只拒用户显式指定的 `Some(true)`，rustc 内部默认决策不受影响）；根治（补辅助实例）需要对象层的实例导出/引用模型，见方案 M4 |
| `TARGET` | 没有 ISA 后端的目标：此前 `isa_name_for_target` **静默回落 x86_64**（给 riscv64 之类编出 x86 机器码） | **不做** | v27 M4-T1：改为返回 `Option` + 编译期明确拒绝（已支持 x86_64 / aarch64）；新增目标的代价见方案 M4-T2/T3 |
| `LINK_SECTION` | `#[link_section]` 会被**静默忽略**（只发 .text/.data/.rodata 三段） ⇒ 静态数据放错段既不报错也不生效 | **不做** | 明确拒绝（诊断点名段名 + 指向 M4-T4 的对象层任意段支持）；缺口 ID 只在 `backend.rs::reject_link_section` 出现一次 |
| `WIDE_INT_SHAPE` | 宽值剩余缺口：未先按 ABI 物化的边界、尚无拆分规则的操作、超过 4096 位实现上限及活宽值泄漏。整体栈值与寄存器边界已统一物化，内部宽 phi、宽整数间扩展/截断、整数位图指针转换、六种检查加减乘、短顶肢比较、位计数/反转、移位/旋转与整数除法已有路径 | 待做 | legalize 内单点 `wide_shape_unsupported()`；边界与算术模型以 8/16/32/64 位计算肢、独立地址布局与大小端验证。检查乘法双倍精度仅用局部肢数组，i2049 回归验证不减半输入上限；位计数、移位量和除法轮数独立于计算肢，必要时跨肢。除法为固定源位宽轮数循环，代码体积随肢数增长；专用硬件优化尚未接入。三发行 ISA 另有 O0/O2 执行矩阵；模型不代表原生 32 位/大端 ISA 执行支持，rustc 完整 FnAbi 仍须完成 |
| `MIR_TERMINATOR` | MIR 终结符里后端尚未支持的那些（协程的 `FalseEdge`/`FalseUnwind`/`CoroutineDrop` 等） | **不做** | 兜底必须**明确拒绝**、不许静默 `unreachable`： 未知终结符 ⇒ 编译期报错点名 kind；静默 `unreachable` 会把「没实现」伪装成「程序自己不可达」——`InlineAsm` 就是这么被藏了很久（v27 M2） |
| `ABI_PLACEMENT_UNEMITTED` | 调用布局仍含未物化的寄存器组、栈值或间接对象 | 数据层 | 寄存器对象拆成标量载体；栈值和栈上的间接指针先写入原始落点，再从调用序列移除 |
| `FRAME_SPILL_LOAD` | 同上：没覆盖溢出回填的 load | 数据层 | 同上 |
| `FRAME_SPILL_STORE` | 同上：没覆盖溢出回填的 store | 数据层 | 同上 |
| `AGG_RET_PLACEMENT` | 聚合返回的约定落点既不是 sret 也不是寄存器档 | 数据层 | 约定 `ret_classify` 必须覆盖该尺寸（否则 fail-closed） |
| `AGG_ARG_INSERTVALUE_CHAIN` | `insertvalue`/`undef` 链搭出来的聚合作为实参 | **已实现** | 见 §3.2（物化相的"沿定义链求地址"共享助手 + 真执行断言 `f2() == 11`） |
| `AGG_LOAD_USE` | 聚合值仍被未支持的整值使用点引用，或构造基值缺少表示 | **待做** | 输入 `load` 定义点快照、块参数整数片段合流及 `select` 定义点快照已实现；循环交换、重复目标边、Switch、调用结果再次传参均通过独立字节／原生执行。其他整值来源仍需逐项审查，不能删除仍被引用的定义或把未知基值补零。见 §3.3 |
| `RELOCATION_MODEL` | 非COFF的PIC产物仍含绝对地址重定位 | 数据层 | 产物出口按目标重定位模型与对象格式核对；发射方须提供相对取址或实际PIC链接协议，不能按宿主或ISA名放行绝对字段 |
| `VECTOR_NOT_LEGALIZED` | 合法化结束后仍有目标寄存器档位无法承载的向量 | 数据层 | 最终值池核对覆盖实际指令及块参数；必须完成标量表示或提供真实原生容量，退休值身份不计作机器值 |
| `VECTOR_SCALARIZE` | 向量操作尚无可保持语义的标量表示 | 待做 | 固定向量的lane及真实边共用拆分路径；volatile／原子不可观察性变化、可伸缩布局和未覆盖整值操作明确拒绝，不能补零或伪装ABI载体 |
| `AGG_ABI_PLAN_UNAVAILABLE` | 合法化 ABI 边界整签名规划失败 | 数据层 | 约定规则/绑定；`forge-isa abi check` |
| `ABI_PLAN_UNAVAILABLE` | 这台机器上的约定规划不出该函数的调用布局 | 数据层 | 约定数据 + 绑定；编译入口 fail-closed（无 plan 不继续） |
| `ABI_ENTRY_OBJECT_SIZE` | 入口参数对象超过现有 u16 字节数表示上限 | 待做 | 先拒绝截断；扩大参数搬运描述并验证大对象入口传递 |
| `GLOBAL_SCALABLE_STORAGE` | 全局对象没有固定分配跨度 | 待做 | 需要运行时大小与存储提供者，不能按可伸缩类型的最小大小分配 |
| `GEP_SUBBYTE_LANE` | 向量元素没有整字节地址 | 待做 | 需要位地址或明确拒绝该地址运算；不能按一字节 lane 计算 |
| `ABI_CALL_REALIGNMENT` | 被调方栈对齐强于入口保证 | 待做 | 动态重对齐与恢复协议；单纯增加减栈大小不能修复入口余数 |
| `ABI_CALLEE_POP_CALL` | 被调方弹栈后调用者尚无 SP 恢复协议 | 待做 | 以原调用计划恢复栈坐标，不能忽略 callee_pop_bytes |
| `ABI_LINK_SYMBOL_SELECTION` | 链接符号需要弱定义／COMDAT 裁决或 TLS 提供者 | 待做 | 完整选择和存储协议在发布前完成，不能当成普通强定义 |
| `ABI_ADDITIONAL_RETURN_ATTRS` | 多返回值的额外结果仍有非默认 ABI 属性 | 待做 | 引擎当前只建模首个结果属性，不能静默丢弃后续属性 |
| `ABI_JIT_DATA_PROVIDER` | JIT 数据需要非默认地址空间、TLS 或 ifunc 装载 | 待做 | 需要实际存储／符号提供者；不以普通宿主堆内存代替 |
| `ABI_DATA_EXPRESSION_PROVIDER` | 结构化数据表达式缺地址空间转换、指针认证或其他求值提供者 | 待做 | 存储及传输保留表达式和原因；执行出口必须拒绝零占位，直到提供实际目标语义 |
| `ABI_SCALABLE_CALL` | 调用对象的布局没有固定跨度 | 待做 | 先建立明确的动态对象 ABI 表示，不能按最小宽度投影 |
| `SPEC_REGISTER_FIELD_REWRITE` | 后端没有寄存器字段回填实现 | 数据层 | 提供物理视图与编码字段映射；默认实现拒绝无能力的回填 |
| `VCONST_NO_RULE` | 这份谱里没有 `Vconst` 的匹配规则 | 数据层 | 谱的 `[[lower.Vconst]]`（谓词 `rd_vec`/`elem` 等） |
| `EMIT_KINDS` | **要求 LLVM 侧产物的 `--emit` 种类**：`asm`（汇编文本）、`llvm-ir`/`llvm-as`、`llvm-bc`、`thin-link-bitcode` | **不做** | **编译期明确拒绝**（2026-10-19 实测：这三种此前是**静默什么都不生成**——退出码 0、用户要的文件根本不存在，而对拍/排查都会先卡在这里）。本后端直接产出**机器码对象**：`--emit=obj`/`--emit=link`/`--emit=metadata`/`--emit=mir` 正常；要汇编只能对产物反汇编（`llvm-objdump`/谱自带 decoder），不由后端伪造文本。e2e `flag_emit_asm` 钉住 |
| `CODEGEN_OPTS` | **靠 LLVM 管线实现的代码生成选项**：`-C lto`（要吃 bitcode）、`-C instrument-coverage`、`-Zsanitizer`、`-C profile-generate`/`profile-use`（PGO）、`-C control-flow-guard`、`-C prefer-dynamic`、`-Z instrument-mcount`、非默认 `-C relocation-model` | **不做** | **编译期明确拒绝**（2026-10-19 实测：此前这 8 类**全部静默接受**——最坏情况是用户以为开了 ASan/CFG 防护而实际没开）。本后端直达机器码/对象文件，没有 IR 插桩与 bitcode 管线；真做等于把 LLVM 的 pass 全重写一遍。**如实生效**的选项不在此列：`opt-level`（→ forge-opt）、`debuginfo`（→ DWARF5）、`codegen-units`、`panic=abort`、`overflow-checks`、`no-redzone`（本后端从不使用红区）、`force-frame-pointers`（恒维护 RBP 帧指针）、`split-debuginfo=packed`（调试信息本来就并进对象）；`target-cpu` 只接受 `generic`：没有 CPU 型号数据库，`native`/具体型号编译期明确拒绝（`unsupported target CPU`，2026-12-02 起；e2e `target_features.rs` 钉住），因此无法按型号选性能档位，需要逐个 `-Ctarget-feature`；`target-feature` 由 rustc 解析（含隐含关系与显式禁用）后按请求交付 `TargetFeatures`，谱里带 `requires` 的规则/指令族只在该特性存在时参与降低（如 x86 `avx`+`fma` 的 `FMADD213_SCALAR`、AArch64 的 `lse`/`dit`/`sb`），核心不探测宿主 CPU。e2e 负向用例 `flag_lto`/`flag_coverage`/`flag_sanitizer` 钉住 |
| `DYNAMIC_OUTPUT` | **动态产物**：`crate-type=cdylib/dylib/proc-macro`（动态库需要 PIC/GOT/PLT/导入表、`.dynsym/.rela.*` 与符号可见性；对象层尚未建模） | **不做** | **编译期明确拒绝**（v28 M5）：此前没有显式拒绝，可能产出非 PIC/缺动态段的坏对象。`prefer-dynamic` 由 `CODEGEN_OPTS` 另拒。见 `generality-audit.md` GEN-05 |
| `CALL_CONV` | rustc 规范 ABI 在选定 ISA／完整目标上没有唯一的前端绑定 | **数据层** | `AbiBinding.frontend` 随后端已有 ABI 数据发布；`abi::convention` 统一解析定义、直接／间接调用、虚方法和入口，无架构白名单或 C 回落。显式 SysV64 已接通；未声明 vectorcall 的三条负向路径由 abi_boundary 验证。映射不代表全部载体形式都已支持 |
| `VARARGS_DEF` | **C 变参函数定义**（`extern "C" fn f(n: i32, ...)`）与 `va_start`/`va_arg`/`va_end` intrinsic | **不做** | **编译期明确拒绝**（2026-10-19 实测：调用这种函数时 `check_arg_count_consistency` 的 `assert_eq!` 会**直接 panic 掉 rustc**——对合法用户代码 ICE 是最糟的失败方式；顺带 `VaList::drop` 只报裸 `unsupported intrinsic: va_end`）。真做需要在**被调方序言里建寄存器保存区**（4 GPR + 4 XMM home 到栈）+ 三处 intrinsic 联动；而 C 变参定义在 Rust 里是 nightly 特性、真实用法极少（**调用**变参函数是另一回事，已支持）。修复后：调用点跳过 arg-count 校验、定义侧按本 ID 拒绝、`va_*` 归同一 ID。e2e `neg_c_variadic` 钉住 |

## 3. 逐条决策的证据

2026-11-07 复核修正：上表 INLINE_ASM 的历史“label 全落地”结论不成立。
重构前 Stage A 214 项中 211 通过，inline_asm_label、inline_asm_label_cond、
inline_asm_label_cond_skip 三项触发支配关系校验失败。外部标签存在机器文本表，
却未作为 IR CFG 出边参与分析。本次 AsmBr 重构已表达目标、fallthrough 与边参数，
统一 CFG、支配、活跃性与发射，未放宽 Verifier；Stage A 恢复 214/214。
输出寄存器由 AsmResult 在独占入边的出口块中捕获，所有输出捕获完成后才转换和写回。
外部 Block 身份不乘标签槽 unit，不按目标指针宽度截断；真实位移由目标编码器计算。
文本内部标签仍沿用指令索引空间，后续需统一局部布局／修饰语义。
完整方案与窄位宽、大端模型和执行证据见项目审查计划的本轮实施记录。

### 3.1 aapcs64 / lp64d 的聚合变参（`VA_ARG_AGG_RULE`）

2026-11-19 状态：聚合取参策略已区分 `Linear`、`Eightbyte` 与 `Homogeneous`。
下表的 24 字节对象来自历史规划探针；它只覆盖一种尺寸，不能代表全部聚合 ABI。

| 约定 | 24B 聚合**形参**落点（实测） | `aggregate_arg` 现状 | 结论 |
| --- | --- | --- | --- |
| `win64` | `ByRef`（指针指向调用方副本） | `Linear`，间接阈值 8 | 已有真执行用例 |
| `sysv64` | `StackByVal { offset: 16, size: 24 }`（整块进传出区） | `Eightbyte`，此尺寸属于 MEMORY | O0/O2 外部调用；另覆盖小对象 INTEGER/SSE/SSEUP |
| `aapcs64` | `ByRef`（非 HFA；HFA 独立分类） | `Homogeneous`，最多 4 成员，间接阈值 16 | 独立 Clang 基础及变参双向 84 次执行 |
| `lp64d` | `ByRef` | `Linear`，间接阈值 16，对齐上限 16 | 独立 Clang 基础及变参双向 84 次执行 |

两份约定均已声明聚合取参规则。正式 Forge 对象与独立 Clang 对象经 LLVM 链接后，
在对应 QEMU 客体中执行；每份约定覆盖 O0/O2、两个调用方向、八种固定参数前缀，
包括整数／浮点交错、混合聚合、三成员 HFA、i128、24B 间接对象及其后的标量。
变参 64 次与基础调用 20 次均保留逐项 `Executed` 记录；正式门禁入口为
`clang-abi-aapcs64` 和 `clang-abi-lp64d`，本轮证据在
`target/tmp/a10-guest-permissions/llvm-object-abi-current-v4/independent-acceptance.json`。
未命名 RISC-V 实参按整数约定分类；AAPCS64 的 HFA 保存区与间接对象规则独立于 GP 路径。
保存区耗尽后的地址仍须越过命名栈参数，自然对齐 16 的整数组按目标要求选择偶数 GP 起点。
寄存器组规划交叉覆盖 8/16/32/64 位容量、独立指针及栈槽宽度；RV32 的裸机
ILP32D 已有独立执行矩阵，完整 32 位系统 ABI 与大端宽值顺序仍须独立验收。
整数能力现已显式声明并统一校验；缺失、无序、重复或不受支持的最大计算肢
在优化前拒绝，消费者不猜默认值。RV32 投影选择自己的计算列表，仍不包含完整原生 ABI。
这些执行覆盖上述形状，不证明任意 HVA、过对齐对象或全部系统 ABI 已完整支持。
自定义约定未声明聚合取参规则时仍以 `[cap:VA_ARG_AGG_RULE]` 拒绝；规则由目标数据提供，
公共合法化层不按 ISA 名补默认值。历史“聚合变参全按值展平”的概括不成立，大对象可以间接传递。

Win64 已删除内部双游标 `win64_reg_save`，使用 `win64_home` 单指针形状。
序言将 GPR 写入调用方 home 区，变参浮点按计划复制到对应 GPR；
O0/O2 测试覆盖原生与 Forge 调用者、整数/浮点交错、寄存器到栈边界及原生 va_list 消费。
不据此宣称 Win64 所有聚合尺寸、宽标量取参或间接变参调用签名均已完整支持。

入口栈参数已统一为按原计划定位的 `Load`/`Fload`：窄标量只读取有效对象字节，
间接指针使用目标地址宽度，宽整数整体落栈后再拆肢。固定宽度的序言收栈参数
路径及专用角色已删除。严格内存测试交叉覆盖 8/16/32/64 位指针、大小端和
不同栈槽宽度；完整 32 位系统 ABI、一般 spill 基址和完整 JIT 签名规划仍待完成。

### 3.6 AArch64 与 RISC-V 原子访问范围

AArch64 的 8／16／32／64 位 CAS 在 ARMv8.0 基线上使用精确宽度的独占读写。
比较失败只返回旧值，独占写失败则重读；读的 acquire 同时考虑成功序与失败序，
写的 release 来自成功序。只有带 `lse` 能力的请求才优先使用单条 CASAL。
最终机器码、相邻字节、同一对象内函数的特性隔离与真实四核 Linux 争用证据见[原审计计划](../plans/project-audit-redesign-2026-11.md#2026-11-26linux-gnu-完整程序与基线原子操作)。

RISC-V 的 AtomicLoad／AtomicStore 已实现自然对齐的 8／16／32／64 位访问，
按精确 atomic_width 选择 LBU／LHU／LW／LD 与 SB／SH／SW／SD；前后完整 FENCE
保守加强合法排序。普通 load/store 规则不要求 A 扩展。
32／64 位 CAS 使用 A 扩展的连续 LR／比较／SC／非零状态重试序列，失败时重新
读取并比较；32 位 expected 与 LR.W 的符号扩展一致。成功和失败内存序分别消费，
整数 RMW 通过共享强 CAS 合法化实现。请求必须显式提供 `a`，查询和发射共用裁决。
不足对齐、8／16 位 CAS、超出 XLEN 的访问及其它未交付类型继续拒绝，
不能拆成普通多次访问或扩大对象范围。
独立指令格式断言与 O0／O2 QEMU 实际执行分别检查编码、结果及相邻字节。
单线程 QEMU 测试不作为多线程排序的完整证明。

### 3.2 `insertvalue` 链作为聚合实参（`AGG_ARG_INSERTVALUE_CHAIN`）——本轮**实现**

v23 收尾时这条路径**回退成 fail-closed**（当时的助手编出了 `72198297058681447` 而非 11）。
M3 把它做通了，过程里两处值得记住：

1. **M1 的两相物化并不自动覆盖它**（立项方案的假设有误，实测纠正）：拦住它的是**调用实参
   pass** 自己的"值来源"分派（`load` / 段值 / 其它）。修法是**共享一份实现**——物化相导出
   `ensure_value_addr`（沿定义链求地址），实参 pass 复用它，拿到槽地址后与 `load` 来源走
   **同一条**逐段 load 路径（`load_segs_from_addr`）。
2. **"沿定义链"必须是递归的**：`%t1 = insertvalue undef, 4, 0` → `%t2 = insertvalue %t1, 7, 1`
   里 `%t2` 的**基值自己就是链**。只看一步会把 `%t1` 的字段按 0 处理——这正是 v23 那次
   "能编能跑、值不对"的根因形状。
3. **生成的指令必须被捕获并一起搬到调用点之前**：修好递归后测试**编译通过、运行
   `STATUS_ACCESS_VIOLATION`**——因为物化出来的开槽/搬字节/写字段指令留在块尾，而用它们的
   逐段 `load` 被搬到调用点前 ⇒ **又是 use-before-def**（地址是垃圾）。捕获方式与物化相同：
   比较处理前后块序长度取新增段。

真执行断言（v23 契约断言的**翻转**）：

```text
test_jit_va_arg_reads_unnamed_aggregate_arg  → f2() == 11
```

### 3.5 三条 `待做` 的收口决定（v26 M4）

计划要求「逐条落地或明确降级为**不做**，并把决定写回台账——决策必须离开 `待做`」。
本轮三条都**离开**了 `待做`，理由都是可复核的代码/数据事实：

1. **`VA_ARG_AGG_RULE` → 待做**（2026-11-07 更新）：SysV 的小聚合分类取参已接入；
   AAPCS64/RISC-V 须按各自规则建模，并用外部 C 调用者验证，详见 §3.1。
   单一大对象的 ByRef 规划和 Forge 自调用均不能替代跨类型、跨边界互操作证据。
2. **`VA_ARG_VECTOR_MEM` → 不做**：仓内**没有任何**构造 `va_arg(向量)` 的 IR 生产者（即没有真实用例）；
   x86 侧形态数据其实已具备（`SIMD_VECTOR_BYREF` 已声明 by-ref、mem→vec 搬移也在），缺的是需求。
   要落地时的步骤：`va_expand` 查搬移表取 mem→vec 搬移 + 在真执行用例上钉住。
3. **`AGG_LOAD_USE` → 待做**：2026-11-06 已引入定义点快照，外部对象仅读取一次，
   未使用的 volatile 聚合读取仍执行；后续使用不能重读可变源地址。对象访问采用精确字节范围，
   地址取目标指针宽度，段值按自身类型及目标端序恢复。2026-11-19 块参数按目标整数片段
   合流，前驱先取得完整片段、目标块再恢复对象，循环交换遵循并行复制；`select` 在定义点
   仅捕获选中的对象。独立模型覆盖4608组大小端／窄指针／短尾场景，原生31次调用通过。
   真实边读取与变换已统一，优化器不再只读取重复目标的首条边；其他整值来源仍需审查；
   ABI 生产者的 I64 分段、完整 32 位 ABI、HFA/混合载体仍待统一，不能据此宣称全架构支持。

### 3.4 生成器侧的 66 个发射点（v26 M4 收口）

**立项证据**：`forge-isa-dsl/src/dsl/codegen/**` 里有 **66 个发射型 `Unsupported`**（写在 `quote!`
里 ⇒ 使用者看得见），**零个**带 `[cap:]` 标记；而 v25 M2 只把这个构造器下沉到了宿主侧
（`forge-isa-runtime`/`forge-codegen`）。后果：谱/约定"做不了"的报错无法按类统计、也不进台账。

**做法**：按 v25 M2 的四分类逐站点判定，把 66 个点**归并成 5 个 `SPEC_*` 类**（谱侧能力），
再并上 **1 个新 `ABI_*`**（布局数据）与既有的 `ABI_PLAN_UNAVAILABLE`；畸形 IR 的 9 处改
`IrError::Internal`：

| ID | 发射点 | 说明 |
| --- | ---: | --- |
| `SPEC_MOVE_TABLE_GAP` | 19 | 没有覆盖 (目的 × 来源 × 位宽) 的搬运 |
| `SPEC_TERMINATOR_MISSING` | 10 | 终结序列/指令缺失 |
| `ABI_PLAN_UNAVAILABLE`（已有行） | 9 + 宿主侧 1 | 调用布局不可得 |
| `SPEC_ROLE_MISSING` | 2 | 语义角色未申报 |
| `SPEC_FRAME_OP_MISSING` | 5 | 帧/溢出操作未覆盖 |
| `ABI_RET_SLOT_MISSING`（新） | 4 | 返回落点/`hidden_sret` 缺 |
| `SPEC_LOWERING_RULE_MISSING`（已有行） | 2 + 宿主侧 | 没有 `[[lower.<op>]]` |
| `ABI_CLOBBERS_MISSING`（新） | 1 | 破坏集数据缺 |
| `ABI_PLACEMENT_UNEMITTED`（新） | 1 | 布局给了发射侧未接的落点 |

**判据（可复核）**：`rg 'Unsupported\(' crates/frontend/forge-isa-dsl/src/dsl` == **0**；
`capability_gaps_guard` 的扫描面扩到生成器，且**类别型 ID（`SPEC_*`/`ABI_*`）允许多触发点**
（它们说的是"这份谱/约定有没有这个能力"这一个**类**），其余 ID 仍守 v24 M3 的"一个决定点"。
验证靠**真的编译生成物**：`cargo test -p forge-isa-dsl`（三份发行谱 + 全部夹具）与
`cargo test -p forge-codegen`（x86/arm64/riscv64 三个宿主的生成模块）。

### 3.3 其它三条（一句话）

* `VECTOR_BYTES_LOWERING` / `EXCEPTION_*`：**不做**，理由在上表末列（v20 与 P1.1 的既有拍板）。
* `SIMD_WIDE_VECTOR_TIER` 的"宽向量第 5+ GPR 槽"：**不做**（v20 拍板；调用方/被调方/by-class
  三处 fail-closed，见 `crates/tools/forge-rustc/WORKAROUNDS.md` WA-37）。

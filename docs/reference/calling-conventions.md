# 调用约定层（forge-abi）

> **状态：active**（2026-11-13 更新声明感知的 InReg 分类）。代码为准：`crates/foundation/forge-abi`、
> `forge-ir` 的 `CallConvId`、`forge-codegen` 的 `pipeline::conv_registry`。
> A3–A7（管线按 plan 发射、删谱里 `[abi]`、异域钩子、文档一致性——**均已落地**）的设计与进度见
> [`docs/archive/calling-convention-redesign-plan.md`](../archive/calling-convention-redesign-plan.md)（已归档）。

调用约定在这套编译器里是**三层数据 + 一个通用引擎**，不是散在各处的 if-else：

Win64 与继承它的 Rust 约定显式声明 XMM6–XMM15 的低 128 位保存义务。
帧保存区按计划/机器能力确定寄存器名单与逐槽深度，包括目标模板要求的对齐填充；
S2.3 起 x86（fp-outside）在分配后只保留**实际用到**的 callee-saved 槽（依据
assignments 与 InstClobber 过滤 `SavedRegisters`），固定保存区与 ABI 保存义务不变；
leaf（VCode 无 call）优先 caller-saved。arm64/riscv 仍按整表保存。push 仅用于其声明的寄存器类及无填充槽，
其他槽通过精确宽度的目标 spill 模板保存／恢复。标量使用也不能只保存低 32／64 位。
该规则由约定与机器能力共同驱动，核心层不根据约定名称选择寄存器名单。

调用破坏集使用物理视图及半开位区间，位 0 是最低有效位，与目标端序无关。
引擎合并可分配视图的写入范围，再扣除被调方保存范围；例如保留低 64 位的 128 位寄存器，
其破坏区间为 `[64..128]`。调用上下文、指令包、分配器均保留此范围：
64 位活跃值可以留下，128 位活跃值必须另行安置。钩子不能制造无效范围或让
保存范围与破坏范围重叠。普通指令隐式写及内联汇编按完整寄存器约束处理，
不能仅凭操作数窄就假设高位保持。

物理别名由后端 `RegTopology` 提供：资源号、值区间与写入区间相互独立，
同号不表示别名，异号可以共享存储。FPR／VEC 和掩码可声明独立文件，
带偏移保存区间会从调用写入范围中精确扣除。未声明视图在绑定／分配入口拒绝。
保存与变参搬运按物理资源及精确槽宽选择模板，编码视图通过同一拓扑转换。
CFI 的部分列要求同起点完整视图；高位子视图不能冒充列的低位前缀。

ABI 绑定从后端 `TargetRegInfo::register_views` 取得完整具名视图目录，
DSL 生成器与 CLI 共用该目录投影，不再维护主 GPR／FP 两区。
`RegRef.index` 是目录下标，`slot` 是编码号，`class` 保留所选视图宽度；
例如 EAX 与 RAX 下标不同、编码号相同、容量分别为 4 和 8 字节。
新增宽视图、掩码名称和稀疏编码号无需修改 ABI 适配器。
整数绑定选择子随目录顺序变化，旧双区编号不再兼容，推荐使用名称。
目录可见性不授予分配或指令搬运能力；可分配类仍由后端单独声明，空表不再回填两类。

跨实例调用比较使用计划模型的 `AbiPlan::same_call_contract`，不能要求目录下标相同。
它忽略参数／寄存器显示名、备注及变参形状／字段显示名；物理类与类内号、值次序、
对象片段、隐藏值和栈／变参布局仍须一致。原始 Eq 保留全部字段供快照与引擎使用。
调用者先核对目标调用域和源类型；此比较还精确核对约定名称及 `revision`，不授予宿主执行资格。
修订属于每份调用计划，一个目标可混用多个约定，不能用目标级单一版本代替。
`revision` 是作者提供的非空令牌，不含空白或控制字符；不排序、不解析架构、不推导兼容范围。
未声明表示未版本化，只匹配另一份未版本化契约，不能匹配任意修订。相同修订也须核对完整物理计划。
内置 `forge-*-1` 标识当前 Forge 规则修订，不声称完整实现某版官方 psABI；作者改变 ABI 语义须升级标识。
它不是规则内容认证，伪造同名同版本仍不构成代码安全证明。

目录：[规则](#①-abirules--约定本身平台无关) · [寄存器绑定](#②-abibinding--isa-约定-的寄存器绑定) ·
[计划](#③-abiplan--引擎产物) · [发射](#④-发射侧plan-怎么进生成物) ·
[守卫索引](#现状总览与守卫索引) · [钩子](#数据表达不了的abihooks) ·
[已知缺口](#已知缺口诚实清单) · [自定义约定](#加自己的约定)。

rustc 的定义和调用共用 `abi::params` 的 FnAbi 投影。隐藏结果指针在相同投影中
保留地址空间、对象大小、对齐与 `InReg`，再附加 `sret` 的字节对象声明；MIR 仅提供
目的地地址。2026-11-19 已删除按 MIR 返回类型重新构造 `sret` 的重复路径，避免
覆盖 ABI 属性。间接返回仅接受 FnAbi 的 Pointer 模式，形参的 OnStack／byref
不继承到返回边界。参数片段布局与结果指针声明分别消费同一份权威对象信息。
依据为[固定 rustc 的 LLVM ABI 实现](https://github.com/rust-lang/rust/blob/8eb778d04094d3af4b26580cab327e0413eb1e02/compiler/rustc_codegen_llvm/src/abi.rs)，
原文和摘要保存在 `target/evidence/fnabi-result-reference-20261119`。
完整库 164 项、Windows 独立 LLVM 双向调用、双 Linux 的 56 项系统 ABI 检查通过；
这些证据不代替完整真实 32 位／大端系统 ABI 验收。

```text
使用者的数据                          平台无关
┌────────────────────────┐
│ AbiRules   约定规则     │  win64 / sysv64 / aapcs64 / lp64d / 你自己的
└───────────┬────────────┘
            │  ┌──────────────────────────┐
            ├─►│ AbiBinding (ISA, 约定)   │  池名 → 具体寄存器（这台机器）
            │  └──────────────────────────┘
            │  ┌──────────────────────────┐
            ├─►│ AbiTarget  ISA 能力视图  │  有哪些寄存器/宽度/能力（谱说了算）
            │  └──────────────────────────┘
            ▼
      forge_abi::plan_fn
            │
            ▼
      AbiPlan（纯数据：每个实参/形参的落点、返回值、栈布局、callee-saved、hidden 槽）
```

IR 侧只做一件事——**声明用哪份约定**（`CallConvId`），并把名字交给宿主注册表解析：

```text
FunctionSignature.calling_convention : CallConvId
   = Builtin(ConvName)  |  Named(ImmStr)  |  Index(u32)
        │  forge_codegen::pipeline::conv_registry::resolve()   ← 宿主数据，**未注册即报错**
        ▼
   ctx.conv.name（注册表键："win64"/"my_conv"/"cc42"）
        │  forge_abi::AbiRegistry::rules(name) / binding(isa, name)
        ▼
   AbiRules + AbiBinding → plan_fn → AbiPlan（A3 按它发射调用点/入口/序尾声）
```

**一条铁律**：引擎只认识注册表里注册过的约定名。没注册 ⇒ 明确报错，绝不退回
`Default`——旧设计里 IR 的 `CallConv::Default` 就是被这条"静默兜底"变成死值的。

`CompileContext` 创建时捕获宿主目录的 ABI 快照；`with_abi_registry(Arc<AbiRegistry>)`
可指定独立目标域的数据。入口、合法化、变参、调用点和模块别名检查共用它，后续注册不影响
已创建请求。`AbiRegistry` 克隆规则和绑定、共享钩子 Arc；钩子必须保证相同输入的结果稳定。
模块签名同时冻结目标三元组；请求用 `with_target` 绑定完整目标和 forge-ir 命名空间，
通过已有 `AbiBinding.frontend` 数据解析 c 等抽象名称，不增加后端注册入口。
精确 `(ISA, 约定)` 绑定优先；其他名称在显式目标下必须唯一匹配对应前端映射，
零匹配／多匹配报错，只有未声明目标时才沿用 ISA 内的唯一别名。映射到的规则与钩子
保持原身份，抽象名称不需要额外占位规则。目标字符串不用于推导数据布局或宿主执行能力。
全局调用点 planner 及其机器泄漏已删除，编译器直接持有机器，二次管线注册也已删除；目标与插件
擦除接口的完整请求仍在[重构方案](../plans/project-audit-redesign-2026-11.md)中推进。
插件请求传输显式 ABI 数据快照，包含展开后的规则和完整绑定；接收方独立重建，
不合并本地目录。快照 v8 在发送端展开 va_list 预置，完整字段／保存区／读取策略
随请求传输；接收方拒绝旧版本和未展开的预置名，不能借用自己的内置形状。
源目录保持不变，预置名的诊断差异不影响物理调用契约。Rust 钩子不能进入数据快照，
发送前明确拒绝；快照格式版本与所传输的 ABI 修订是两个独立概念。链接契约和宿主
类型化绑定使用计划中的修订，绑定原始地址的 unsafe 调用者仍承担完整 ABI 一致性责任。

`VaArea::start` 记录命名参数结束时的整数池、浮点池位置和参数栈字节数，
包含隐藏槽及共享位置；调用点即使列出全部未命名实参，也在同一边界快照。
`va_start` 不再根据最终落点计数。顶端相对游标初值为剩余保存区字节数的负值，
例如 AAPCS64 仅一个命名整数时为 GR=-56、VR=-128。线性保存区耗尽后指向
命名栈参数末尾；帧顶保存区的地址转换使用最终局部槽平移量。指针、寄存器、
保存槽和游标字段各自定宽，8/16/32/64 位规划测试不等于对应原生 ISA 已实现。

现行变参形状（由 `va_shapes_match_the_documented_table` 核对）：

| 约定 | 形状预置名 | 大小 | 对齐 | 未命名实参 | 元信息寄存器 |
| --- | --- | --- | --- | --- | --- |
| `win64` | `win64_home` | 8 | 8 | 继续用寄存器 | — |
| `sysv64` | `sysv_reg_save` | 24 | 8 | 继续用寄存器 | `AL` |
| `aapcs64` | `aapcs64_struct` | 32 | 8 | 继续用寄存器 | — |
| `lp64d` | `riscv_save_area` | 8 | 8 | 继续用寄存器 | — |

Win64 的单指针游标遍历 GPR home 槽和后续栈参数；保存区通过
`VaSaveDecl::frame_offset` 声明调用方已预留的区域，不计入本帧深度。
Win64 通过 `hidden.variadic_copies` 声明浮点池到整数池的按位复制：

```toml
[hidden]
variadic_copies = [{ from = "float", to = "int", when = { kind = "float" } }]
```

每项将源池第 N 个实际落点复制到目标池第 N 个视图。`when` 作用于原始参数，
省略时匹配全部直接载体；`unnamed = true` 只匹配未命名实参，默认包括命名参数。
规则只在变参签名生效，不要求共享位置模式，也不限制寄存器文件或使用默认参数池。
多个规则可为每个载体指定多个副本；副本不推进目标池的参数分配游标。

`ArgLoc::copies` 中的 `ArgumentCopy { part, reg }` 保留源载体序号和目的视图；
物化拆分后把副本归到对应标量，调用发射复用原值和后端搬运能力。
源池重叠位置、目标容量不足、目标与其他同时存活输入冲突均明确报错；
冲突检查使用物理读写范围，包含隐藏输入和其他副本。钩子不能改写必需副本。
home 保存区按实际视图容量与区域布局验证，精确宽度存储由后端模板验证。
旧 `va_float_duplicate`、`ArgLoc::duplicate` 与 `win64_reg_save` 已删除，无兼容层。

## 为什么要有这一层（旧设计的硬伤）

四条都有代码级证据，不是风格意见：

| 现象 | 证据（随迭代漂移，以符号名为准） |
| --- | --- |
| IR 里的调用约定是**死值** | `CallConv` 曾有 16 个变体 + `Custom(u32)`，全仓只有一处**写**它（`pipeline/compiler.rs` 里设 `ctx.call_conv`），**没有任何地方读**；连前端都没人填它（`forge-rustc` 从不引用这个类型） |
| 同一份约定在每个 ISA 里各写一遍、且各写各的 | x86 谱有 `push`/`pop`/`stack_arg_load`/`stack_arg_store`/`frame_addr`/`wide_vec_*` 角色，arm64 谱一个都没有 |
| 换 ISA 就错 | 间接结果指针（sret）被硬编码成"**首 int 参数槽**"= Windows x64 的 RCX；AAPCS64 其实是 **x8**，RISC-V 是 **a0** |
| 变参无处可写 | IR 有 `va_arg`、有 `variadic` 标志，但没有"未命名实参放哪、`va_list` 什么形状、`%al`/`LEN` 谁填"的模型 |
| 未知约定被折成不可还原的占位值 | 文本层曾把 `amdgpu_cs_chain` 这类未知名字编码成 `Custom(len ^ 0x8000_0000)`——既打印不回原样，也没有任何代码读它 |

本层把"约定"从 ISA 里拿出来、把"能力"从约定里拿出来，于是：

- 同一份 `win64` 规则能被**任何**"寄存器编号与 Windows x64 一致"的 ISA 复用（换机器只换绑定）；
- 同一台 x86 机器能同时挂 `win64` 与 `sysv64` 两份约定（差别只在数据）；
- ABI 规划记录边界义务；后端按实际物理视图、对象宽度和扩展验证搬运及保存，
  缺失实现明确报错，不用粗略能力标签授予编译能力。

LP64D 的 `cs_fpr` 绑定包含 F8、F9、F18–F27，每个保存视图为 64 位（ABI_FLEN），
规则同时引用 `cs_gpr` 和 `cs_fpr`；这些浮点物理值从调用 clobber 集排除。
完整浮点保存义务使用 `forge-lp64d-2` 修订标识，与先前遗漏浮点保存的计划区分。
`forge-tests/tests/golden_contracts.rs` 的独立 LLVM 调用者在关闭优化与 O2 下设置
十二个不同的完整位模式，被调方实际清零所有 FS 寄存器，返回后逐个核验保存值。

LP64D 与 ILP32D 共用 `conventions/riscv-d.rules.tmpl`，发行约定显式实例化 XLEN
槽宽和双寄存器对象阈值：分别为 8／16 与 4／8 字节。D 扩展的浮点格式容量仍为
64 位，不能随指针缩成 32 位；ILP32D 的混合字段允许一个 64 位浮点叶与一个
不超过 32 位的整数叶。当前共享规则修订为 `forge-lp64d-4`／`forge-ilp32d-4`。
变参双精度按两个整数槽传递，`va_list` 指针及保存槽为 4 字节，double 游标仍推进
8 字节；通用 ABI 计划记录对象片段，四个物化方向共用同一映射。
RV32 的独立 Clang／QEMU 矩阵包含基础与变参各 16 次真实执行；覆盖寄存器与栈、
偶数寄存器对齐空洞、混合字段、间接对象及隐藏结果指针。官方
[RISC-V psABI](https://github.com/riscv-non-isa/riscv-elf-psabi-doc/blob/master/riscv-cc.adoc)
与 Clang 的实际 DataLayout 共同约束规划，不由 ELF32 容器猜测类型对齐。

## ① AbiRules —— 约定本身（平台无关）

TOML 数据，可继承（`parent = "c"`，整字段覆写，不是深合并）。写错的键直接报错
（`deny_unknown_fields`）。

源文件解析为 `AbiRulesDecl`，由 `insert_rules_decl`／`insert_rules_toml` 查找已注册
父规则并展开；完整 `AbiRules` 不含 `parent`，可直接修改后通过 `insert_rules` 注册。
`AbiRules::from_toml` 仅解析独立规则，不接受带继承的源文件。内置与外部后端共用
相同的声明入口；父规则无需属于内置约定。

只有省略的顶层字段才继承。显式 `false`、`0`、默认枚举／池名、`[]`、`{}` 均覆盖
父字段；子表整体替换，表内省略成员使用该表自己的默认值。`name`、`revision`、`aliases` 和
`note` 不继承。`return_position`、`vector_pool`、`red_zone` 可用 `{ clear = true }`
清除父值，恢复完整规则中对应的 `None`；`clear = false` 和混杂其他键均拒绝。
程序构造声明用 `Some(value)` 表示赋值，可选规则字段用 `OptionalRule::Clear` 清除。

展开后统一校验字段间约束，再发布到注册表；失败不改变既有目录。快照只保存
展开结果，拒绝源声明中的 `parent`／`clear`。v3 统一空 `tail_calls = {}` 与省略表
的默认值：`allowed = false`、`must_match_stack = true`，旧快照直接拒绝。

### 键总览

| 键 | 含义 |
| --- | --- |
| `name` / `parent` / `note` | 名字、父约定、人类可读备注（出处/已知偏差） |
| `aliases` | 本约定**额外响应**的约定名（**不随 `parent` 继承**；见下方「抽象名 `c` 怎么落地」） |
| `position` | `by_class`（int/float 各自计数）或 `by_position`（共享位置游标；Windows x64） |
| `return_position` | 独立指定返回池计数；省略时继承父值，完整值为 None 时跟随 position；可显式 clear |
| `int_pool` / `float_pool` / `vector_pool` | 参数池的**抽象名**（默认 `int` / `float` / `float`） |
| `stack_align` / `red_zone` / `shadow_bytes` | 调用点对齐、红区、shadow space；固定 frame_padding 已删除，帧大小由后端实际压栈量和保存区计算 |
| `stack` | `slot_bytes` / `first_offset_slots`（被调方第一个栈参数相对 frame_base 的槽数）/ `right_to_left` |
| `classify` | **参数位**分类规则（顺序即优先级，首条命中者胜） |
| `ret_classify` | **返回位**分类规则（非空即**独占**，不落回参数位规则） |
| `variadic_classify` | **未命名（变参）实参**专属分类（空 = 与命名实参同一套）。psABI 允许"变参按另一套约定传"——RISC-V 的 `riscv-cc.adoc`：*"Variadic arguments are passed according to the integer calling convention"* ⇒ LP64D 上变参的浮点也走整数寄存器 |
| `fallback` | 没命中时的兜底（缺省 `stack {}`） |
| `callee_saved` | `pools` / `includes_fp` / `includes_link`；只声明保存义务，具体指令由目标帧契约决定 |
| `callee_pop` | `none` / `sum_stack_args`（stdcall）/ `fixed = 4`（thiscall） |
| `hidden` | sret / context / 变参元信息槽 + `va_list` 形态与尺寸 |
| `extensions` | `widen_to_bits`（AArch64 ≥32）/ `callee_ignores_upper_bits`（x86） |
| `variadic_stack_only` | 显式要求未命名实参只能走栈；四份内置约定均不启用 |
| `tail_calls` | `allowed` / `must_match_stack` |

### 分类规则：`when → do`

`when` 只看**类型形状**（族名/字节大小/同质浮点成员数）：

| `when` 键 | 判据 |
| --- | --- |
| `kind` | `int`/`ptr`/`float`/`vector`/`aggregate`/`other`/`scalar`（`scalar` = 非聚合非向量） |
| `size_le` / `size_gt` | 字节大小（**上下界都是闭/开区间，注意 `size_gt = N` 不含 N**） |
| `align_gt` | 对象 ABI 对齐大于给定字节数，与自然对齐及指针宽度独立 |
| `hfa_max` | 无填充的同质浮点聚合且成员数 ≤ N；向量不由此谓词处理 |
| `float_members_max` | 同格式、同对象大小的浮点叶字段数 ≤ N，允许对象填充 |
| `fields` | 按对象偏移依次匹配全部非零叶字段；每项使用类型谓词，数量必须一致，不接受嵌套 fields |

规则可声明 `requires_registers = true`：类型匹配后，在私有池游标上探查整个
`direct`／`pair`／`eightbyte` 动作。槽不足则继续下一条规则；探查不分配栈、不提交
游标，也不触发耗尽策略。隐藏槽、固定用途、共享位置和起点对齐均使用正式分配
的算法；不存在的池、无效映射和不足以承载对象的绑定仍报错，不能伪装成耗尽。
没有资源条件时仍采用第一条类型匹配规则。钩子返回动作不隐式增加资源回退。

LP64D 的命名浮点及一至两个浮点／混合叶字段使用该条件：成功时按字段格式和
偏移传递，不要求两个浮点字段同宽；池不足时继续整数规则，可使用剩余整数
寄存器及栈尾。失败的双浮点探查保留最后一个浮点槽给后续标量。未命名参数
仍选择独立整数分类表。快照 v8 传输字段模式、资源条件、通用变参表示及 ABI 修订，拒绝旧格式。

`do` 分类动作：

| `do` | 含义 |
| --- | --- |
| `direct = { pool = "int" }` | 从池里取 1 个槽 |
| `direct = { pool = "float", slots = 2 }` | 取 2 个**连续**槽（不够就整块走栈，绝不取一半） |
| `direct = { pool = "float", slots = "hfa", mapping = "fields" }` | 槽数**由类型决定**（HFA 成员数：`{f32}` 占 1、`{f32,f32,f32,f32}` 占 4），每个叶字段独占一槽 |
| `direct = { pool = "float", slots = "float_members", mapping = "fields" }` | 取同格式、同大小的浮点叶字段数，保留字段偏移而不要求对象无填充 |
| `direct = { pool = "float", slots = "hfa", mapping = "fields", on_exhaustion = "exhaust" }` | 参数整组取槽不足时，整体转栈并耗尽该池；默认 `preserve` 保留剩余槽 |
| `direct = { pool = "int", slots = "register" }` | 对象字节数除以绑定的寄存器容量，向上取整；不从指针宽度或栈槽大小推导 |
| `direct = { pool = "int", slots = "register", on_exhaustion = { split = { stack_align = 4 } } }` | 整数前缀使用剩余寄存器，栈尾按声明对齐；RegStack 分别记录对象分界和 ABI 栈坐标，不适用于 HFA |
| `direct = { pool = "int", slots = "register", start_align = { natural = { max_slots = 2 } } }` | 起点按 `ceil(natural_align / 寄存器字节容量)` 对齐，至多两槽；未声明时不增加起点对齐 |
| `pair = { lo = "int", hi = "float", mapping = "fields" }` | 两个池各取一槽，按两个叶字段的实际偏移和类型传递；缺省 mapping 时按容量分段 |
| `direct = { pool = "output", mapping = "vector" }` | 整对象以等宽向量位模式占一槽，例如 Win64 的 128 位整数返回 |
| `eightbyte = { int_pool = "int", float_pool = "float" }` | 按 AMD64 psABI 合并八字节内的字段，生成 INTEGER/SSE/SSEUP 对象片段；跨池整体分配 |
| `indirect = { via = "caller_stack_copy" }` | 仅参数方向：调用方做对象副本，副本地址复用目标指针的参数分类（含未命名规则和钩子） |
| `indirect = { via = "hidden_sret" }` | 仅返回方向：使用隐藏的间接结果指针；显式结果地址参数用 sret 属性 |
| `stack = { align = 8 }` | 强制走栈 |
| `ignore` | 不传递（例如返回值的"无"） |

SysV 的 `eightbyte` 是显式分类策略，名称只用于诊断，不按约定名称触发分支。
`{f32,f32}` 用一个 XMM，`{f32,f32,f32}` 用两个 XMM（第二段只读写四字节），
`{f64,i64}` 用 XMM 与 GPR，128 位向量包装用一个 SSE/SSEUP 载体。整数字段在同一
eightbyte 内优先于 SSE；未对齐字段（含中间聚合）走 MEMORY，返回通过隐藏缓冲。
纯填充不占寄存器；缺少字段布局、重叠布局及尚未支持的字段类型明确报错。
分类结果保留对象偏移与大小，hooks 只能改换可容纳载体的寄存器，不能更改字节映射。

八字节属于该 ABI 的规则，不是通用目标宽度。`slots = "register"` 仍按目标寄存器容量
拆分，指针来自目标布局、栈槽来自规则。测试独立组合 8/16/32/64 位指针和寄存器；
显式把 eightbyte 策略绑定到不足 64 位的整数池会报错。这些规划检查不代表新增原生 ISA。
浮点/向量位模式通过对齐的私有槽搬运，外部对象只访问实际字节，不要求同宽整数寄存器。
`direct` 和 `pair` 的 `mapping` 明确选择表示：缺省 `chunks` 按完整字节容量分段，
整数载体保留精确寄存器位数；单槽标量保持源类型与扩展语义。`fields` 按叶字段
的权威偏移和类型生成载体并跳过填充，`vector` 将整个对象作为等宽向量位模式。
取槽数与对象映射独立，`slots = "hfa"` 或 `"float_members"` 不暗含字段映射。
三种映射均不根据 GPR/FPR/VEC/KReg 或池名选择；更换绑定文件不会改变表示策略。
RegisterPart 描述对象映射与 IR 表示，
出口校验检查物理身份、可写性和容量，最终文件之间是否可搬运由后端能力检查。
字段与整对象向量在分配前分类一次，单返回与多值返回均消费这一结果。
AAPCS64 参数和返回绑定完整 Q 视图，标量、HFA 与短向量共享同一游标；
callee-saved 仍只绑定 V8-V15 的低 64 位，不因参数容量扩大保存义务。

**大端短向量的寄存器字节顺序**：
[AAPCS64 2025Q4：Short Vectors](https://github.com/ARM-software/abi-aa/blob/2025Q4/aapcs64/aapcs64.rst#short-vectors)
规定寄存器与内存之间的传递等效于对整个短向量执行一次 `LDR`／`STR`，不是分别装载或存储每个元素。
寄存器足够时，HVA 按成员分配连续 SIMD 寄存器（规则 C.2）；寄存器返回沿用参数分配。
例如两个 128 位短向量构成的 `Pair`，首成员仍在 `v0`，第二个仍在 `v1`。在大端，按 `v0.b[0]` 至 `v0.b[15]` 读取，得到首成员内存偏移 15 至 0 的字节；小端则为偏移 0 至 15。判断 C 互操作应分别检查生产者和消费者：同一编译器的写回可以恰好抵消其返回排列，自调用通过不足以证明符合规范。

`TyView.natural_align` 与内存对象的 `align` 分开：聚合自身过对齐不提高自然对齐，
成员类型的对齐会提高它，packed 布局可降低它。字段展开被截断时，IR 投影仍保留
自然对齐；提供不透明对象布局的前端须显式填入该信息。参数的额外 `DeclAttrs.align`
只影响内存落点，不能改变寄存器起点。`max_slots` 必须是非零的 2 的幂，
自然对齐策略还要求池等宽、非空，且容量与类型自然对齐均为非零的 2 的幂。

起点对齐作用于绑定池的顺序位置，不是物理寄存器编号；遇到隐藏/固定用途槽，
重新寻找完整且对齐的连续组。失败是否保留游标仍由 `on_exhaustion` 决定。
AAPCS64 的 i128 与自然对齐 16 的小聚合从偶数 GP 槽开始，i128 返回占 X0/X1；
自身过对齐而成员自然对齐只有 8 的聚合可从奇数槽开始。O0/O2 独立 AArch64
机器码验证双向调用、宽返回和命名对象后的标量 va_arg；这些证据只覆盖小端执行。
8/16/32/64 位寄存器、独立指针及栈槽宽度另有规划测试，不代表原生 32 位 ISA 支持。

规则与物化中需要区分的约束：

1. **`slots` 不能写死**：AAPCS64 的 `struct {f32}` 占 **1** 个浮点槽、`struct {f32;f32;f32;f32}`
   占 **4** 个。写死 `slots = 4` 会让单成员 HFA 白吃 3 个寄存器、把后面的参数挤到栈上；
   写死 `2` 更错。所以有 `slots = "hfa"`（`SlotsSpec::Named`，未知名字在 `validate` 期报错）。
2. **HFA 只认浮点成员**：`{i64,i64}` 是"16 字节整数聚合"，该走 2 个整数槽
   （RISC-V 的 a0:a1），**不是** HFA。把整数聚合当 HFA 会让它进浮点寄存器 —— 典型错值。
   `TyKind::Aggregate` 通过 `TyField { offset, ty }` 保存权威字段布局，递归展平嵌套字段；
   ZST 不占槽，重叠、越界和未展开字段不能识别为 HFA。自然布局构造 `TyView::agg` 包含
   字段与尾填充；真实语言布局应使用 `TyView::aggregate(size, align, fields)`。
   IR 投影保留目标指针及浮点的对齐，不能假设它们等于类型大小。
   HFA 还要求叶字段紧密排列且对象没有尾填充：三个 f32 对齐到 16 字节后不是 HFA，
    四个 f32 对齐到 16 字节仍是 HFA。RISC-V 使用独立的 `fields` 模式，允许
    填充及不同宽度的浮点字段，不能带入 AAPCS64 的无填充或同质条件。
   `slots = "register"` 要求整个绑定池由精确位数相等、至少八位的寄存器组成，
   可以来自不同物理文件；少于八位的余数不计入完整对象字节容量。
   对象为零尺寸时取零槽；`pair` 的两次取槽任一失败均恢复游标，后续实参不丢槽。
   AAPCS64 参数 `direct` 显式使用 `on_exhaustion = "exhaust"`：五个 f64 后的
   HFA4 整体上栈，后续 f64 也走栈，GP 池仍可用。命名边界快照记录耗尽后的 FP
   状态；返回值槽不足直接报错，不把参数回退规则用于返回位置。
3. **返回位与参数位可以不同**（`ret_classify`）：AAPCS64 的 >16B 聚合**当参数**是
   byval 指针、**当返回**是 x8 的 sret；Win64 同理（参数 byref、返回 RCX sret）。
   只写一份 `classify` 会把"返回值就是这个指针"当成事实。
4. **>8B 聚合的 IR 表示由约定规则决定**：`legalize/classify.rs` 按入口或调用点的整签名
   一次规划，包含前缀占用和隐藏返回参数；不得用单参探针复用栈偏移。根据计划变换成"调用方帧内副本 +
   传 `ptr`"（Win64 `aggregate size_gt 8 ⇒ indirect`）——机器码层就是 psABI 的"指向调用方
   副本的指针"。物化后的地址参数不再携带 `byval` 属性，ABI 投影保留原计划中的地址落点。
   间接对象的读写在 IR 中完成；发射若仍遇到 `Indirect` 会明确拒绝，不能再次复制或解引用。
   规则落在栈上的（如 SysV `aggregate size_gt 16 ⇒ stack`）使用 StackByVal：
   被调方按计划偏移读取，调用方在 IR 层将对象字节精确写入传出区；
   返回计划为 sret（`RetLoc::Indirect`）时，被调方由 `expand_sret_return`
   前插带 **`sret(结果类型)`** 属性的 `ptr` 形参，调用方同步前插带该属性的缓冲地址。
   引擎以 `Reg { purpose: StructReturn }` 表示指针本身，生成物不解引用输出缓冲。
   隐藏槽在用户参数之前预留：Win64 推进共享位置游标，AArch64 独立 x8 保留用户 x0/d0。
   手写 AArch64 指令与 Forge 的两个方向执行见 `forge-tests/tests/abi_sret.rs`。
   地址回送由选中的 `hidden.sret` 规则的 `echo` 位置独立声明，计划字段为 `hidden.sret_echo`。
   隐藏输入与回送各自按目标指针对象大小检查容量，不比较两端寄存器宽度，也不限制为整数文件。
   所有指针槽必须属于目标声明的可写视图；单槽地址保留指针类型，不因落入浮点／向量文件
   而变成向量载体。ABI 钩子调整后复验物理身份、容量和回送义务，禁止尾声保存覆盖输出。
   Win64/SysV64 内置绑定回送到 RAX；AAPCS64/RISC-V 不保证回送。显式 sret 的 IR 返回
   仍为 void，返回 lowering 从受寄存器分配器保护的地址值生成物理输出。
   间接对象的入口地址与结果写回均由普通 IR 表示；地址活区间跨越内部调用，交由分配器保护。
   独立调用者、嵌套调用和自定义 R9 回送见 forge-codegen 的 `abi_sret_echo` 测试。
   forge-rustc 的内存聚合结果也使用 PTR + sret：结果布局声明为等尺寸字节数组并显式对齐，
   缓冲内部保持 rustc 字段布局。定义与直接/间接/虚调用同步传属性；
   `forge-rustc/tests/cross_abi.rs` 用 LLVM 混链与独立汇编检查 Win64 双向 O0/O2。
   这项接线不等于完整 FnAbi 迁移：是否使用结果缓冲仍由 `is_agg_mem` 判定。
   后端聚合现按显式片段物化；rustc 的完整 FnAbi 投影仍须继续迁移。
5. **Stage 0.5 新建的 `Alloca` 必须用规范 immediate 形态** `Immediate::Type(elem)` +
   `Immediate::Uint(count)`：帧槽预扫描（`pipeline/frame_slots.rs`）只按这两个算字节数，
   写 `Immediate::Const(池 id)` 会让该槽**不进帧表**（没有偏移 ⇒ 取址落到帧基址一带，
   实测写 24 字节直接毁帧崩溃）。规范形态见 `FunctionBuilder::alloca`。
6. **`stack` 与 `stack_byval` 分工**（2026-10-08）：标量走栈仍是 `stack`（调用方存一个
   寄存器值、被调方 load 出来）；**聚合**整块走栈是 `stack_byval`——**两端都已接通**：
   被调方保留形参、值按 `StackAddr(+offset+shift)` 当 `[fp + offset]` 的内存读（DSL
   `move_args` 对该形参跳过收参）；调用方用 `OutgoingArgAddr(arg_area_bytes)` 取调用点 SP，
   加上 `offset - first_arg_offset`，以普通字节读写精确复制对象，并从调用操作数移除该参数。
   ABI 投影保持原始寄存器与栈落点，以及完整传出区大小；不按剩余实参重新分类。
   显式 `byval(T)` 的 IR 值是指针，两端均按对象 T 分类；复制时读取被指对象。
   传出区允许被后续调用覆盖，不能作为跨调用的私有快照。
   **注意 `StackAddr` 的位移换算**：lea 位移 = 立即数 −
   callee-saved 区平移，所以宿主发的是 `offset + shift`（`shift` 取自同源的
   `frame_layout_info`）——正立即数**同样**参与平移，别指望"正数免平移"。

### 抽象名 `c` 怎么落地（`aliases`）

IR 的缺省约定是 `CallConvId::Builtin(C)`——一个**抽象名**：Windows x64 / SysV / AAPCS64 /
LP64D 才是真身。规则里的 `aliases = ["c"]` 就是这条平台事实的数据形态："本约定在这台机器上
代答 `c`"。内置三份声明它（`win64` / `aapcs64` / `lp64d`），`sysv64` 刻意不声明。

```text
resolve_conv(isa, "c")
  ① 有显式 (isa, "c") 绑定        ⇒ 就用它（宿主覆写入口：连规则一起自己提供）
  ② 否则找"声称代答 c 且有本机绑定"的约定
       恰好一份                    ⇒ 用它（x86→win64、riscv→lp64d、arm64→aapcs64）
       多于一份                    ⇒ 报错（不按注册序猜）
       一份都没有                  ⇒ 原样返回，后续报"缺注册/缺绑定"
```

两条实测教训写在这里，别再走回去：

1. **必须"整套"代答（规则 + 绑定同源）**。只让**绑定**代答（拿 `c` 自己那份通用规则去配
   Win64 的寄存器）会得到 by_class 的槽位与 RCX 返回：混合 int/float 参数读错、
   `sret` + by-ref 的槽位错位——三个 JIT 用例当场红。
2. **别名唯一**。同一台机器上两份约定都声称代答 ⇒ 明确报错；要覆写就注册自己的 `c`
   规则（同名覆盖内置那份）+ `(isa, "c")` 绑定。挂 `AbiHooks` 时生效名与请求名都认
   （`insert_hooks("c", …)` 在解析成 `win64` 之后仍然触发）。

### 返回位为什么还要**独立池**

返回寄存器与参数寄存器不是同一批：Win64 的标量返回在 `RAX`，参数却从 `RCX` 起；
SysV 返回 `RAX`/`RAX:RDX`，参数从 `RDI` 起。所以内置绑定给出 `ret_int` / `ret_float`，
`ret_classify` 用它们；RISC-V/AAPCS64 的 `a0`/`x0` 恰好既是首个参数又是返回寄存器，
但**仍然是两套位置序列**（引擎里是两个独立的池游标，一个 2 槽返回不会把第一个参数挤走）。

## ② AbiBinding —— (ISA, 约定) 的寄存器绑定

```toml
isa = "x86_64"      # 与 [meta].name 一致
conv = "win64"          # 与 AbiRules::name 一致

[pools]
int = ["RCX", "RDX", "R8", "R9"]        # 名字，或该 ISA 的寄存器号（整数）
float = ["XMM0", "XMM1", "XMM2", "XMM3"]
cs_gpr = ["RBX", "RDI", "RSI", "R12", "R13", "R14", "R15"]
ret_int = ["RAX"]
ret_float = ["XMM0"]
```

- 池是**懒解析**的：没被任何签名用到的池可以不写；一旦规则要求它而绑定没有 ⇒
  `MissingPool`（消息点名"哪个约定引用了哪个池"）。
- 名字解析不到 ⇒ `UnresolvedReg`（带池名、第几项、选择子）。**不猜**。
- 整数选择子是**宿主寄存器号**（`TargetRegInfo` 的语义）。用 `forge-isa abi`
  （没有宿主，按 `abi_view` 的"GPR 区 + FP 区"编号）检查时，**优先用名字**。
- 帧指针不进 `cs_gpr`：x86 的 RBP、riscv 的 X8、arm64 的 X29 由帧件保存，
  规则侧用 `callee_saved.includes_fp` / `includes_link` 表达"它也被保存"（否则算两遍）。
- 绑定不定义分类策略；`(ISA, 约定)` 对不上就是 `BadRules`。前端到物理约定的
  目标映射随绑定声明，不改变通用 IR 的约定别名。

### 前端 ABI 的目标映射

`AbiBinding.frontend` 为前端提供规范 ABI 名称到本绑定的显式映射。例如在
Win64 绑定的 `[pools]` 之前声明：

```toml
frontend = [
  { frontend = "rustc", abi = "C", targets = ["x86_64-*-windows-msvc"] },
  { frontend = "rustc", abi = "win64", targets = ["x86_64-*"] },
]
```

`AbiRegistry::resolve_frontend(isa, target, frontend, abi)` 消费已选后端和完整目标。
名称大小写敏感；目标模式只有 `*` 表示任意长度文本，其余字符按字面完整匹配。
`targets` 不可为空，使用 `["*"]` 才显式允许所有目标。零匹配或不同绑定同时匹配
均报错，不按顺序或模式长度决定优先级，也不回落到 C／通用 IR 别名。

映射是绑定的组成部分，随现有插件 ABI 事务和注册表快照发布；没有第二份注册目录。
新增 ISA／前端／目标无需修改解析器枚举。rustc 使用 `CanonAbi::Display` 的规范名，
定义、直接调用、函数指针、虚方法和合成入口共用检查；未知映射报告 `CALL_CONV`。
平台默认 C 与显式外部约定分别声明，因此 Windows 目标也能选择 SysV64。

映射存在只证明约定选择明确，不代表全部类型、目标特性或物理调用形式都已实现。
FnAbi grouped Cast、动态 unsized 参数和原生 32 位／大端执行仍需独立验收。

### `[link.<format>]` —— 目标工具链的链接层重定位（v27 M6-98）

`AbiBinding` 还能声明**对象文件重定位类型**：这是"目标工具链事实"（LLVM 在
`*ELFObjectWriter::getRelocType` 里做、rustc 在 `Target`/`TargetOptions` 里放），
不是 ISA 编码事实，所以它属于约定数据，不属于通用库：

```toml
# conventions/aapcs64-arm64.toml
[link.elf]
# key = ISA `[asm.reloc.<名>]` 的语义名；值 = 链接器类型 + 需清零的位段
call26 = { encoding = "native", type = 283, clear_bits = [{ start = 0, width = 26 }] }
# 连续完整整数字段无需重复平台的重定位类型号：
address = { encoding = "integer" }
```

- `format` ∈ `elf` / `coff` / `macho`（一条重定位在每个格式里类型号不同时各写一份）；
- `encoding` 必须显式声明：integer 将完整字段交给对象编码器；native 提供原生记录；
  anchored 用另一条原生重定位的字段位置作为链接器局部符号。
- native 的 `type` = 链接器类型号（ELF `r_type`、COFF `typ`、MachO `r_type`）；
- `clear_bits` 必须显式填写；空数组表示不清零。每段是逻辑位号 `{ start, width }`，
  从字段最低有效位起算，width 非零，按 start 升序且不重叠。索引采用 u32，
  段末溢出或超出实际字段均拒绝；不再用 u32/u64 掩码限制可描述的指令位域。
  清零使用重定位自身的字段端序，保留其他位和字段外字节。ELF RELA 的 addend
  在记录中；隐式 addend 仍由对象编码器写回，不叠加原占位值。
- 查表键 `(格式, 语义名)`；命名字段缺少条目直接拒绝。未命名字段或显式 integer
  使用 `object` 的 Generic 映射，其位数载体为 u8，超界直接拒绝；原生格式记录
  使用各自的类型号／长度规则，不继承 Generic 的宽度限制。integer 禁止携带
  type/clear_bits，旧 clear_mask 和无 encoding 条目拒绝。名称不提供编码证明。

对于链接器要求低位字段引用高位指令位置的目标，可声明源语义名和有符号字节距离：

```toml
[link.elf]
pcrel_hi = { encoding = "native", type = 23, clear_bits = [{ start = 12, width = 20 }] }
pcrel_lo = { encoding = "anchored", type = 24, anchor = "pcrel_hi", offset = -4, clear_bits = [{ start = 20, width = 12 }] }
```

上述类型号属于RISC-V ELF；通用对象层只消费声明。锚点源必须是同格式的Native，
距离非零且源记录唯一；完整函数预检核对符号身份、字段端序及变换前的地址表达式。
低位对象记录使用局部Label和零addend，高位保留真正目标及addend，不受记录顺序影响。
当前表达式要求Direct、Relative、page_bits=0；其他寻址身份或分页表达式明确拒绝。
这一契约自 ABI 快照 v13／C31 起传输。v14／C32 另传输 `stack.named_slot_bytes`：
命名参数按该单位分配，保留对象对齐；省略时使用 `stack.slot_bytes`。未命名区起点按基准槽补齐，
即使定义中没有未命名实参，`va_start` 也取同一位置。帧基址与副本区仍使用基准槽。

- **`forge-object` 不按 ISA 名字分派编码**；新增后端提供同一契约即可。

AbiRegistry::link_tables 从实际绑定合并该 ISA 的全部格式，按格式与语义名排序，
跨约定冲突拒绝。CompileContext 捕获此表，CompiledArtifact.object_link 与
CompiledModule 保存同一请求契约；对象导出不再读取全局目录。插件 v20 完整传输
该表，并在宿主核对与请求相同；ABI 快照为 v8。对象目标及平台属性独立提供。

## IR 侧：`CallConvId`（声明用哪份约定）

`forge-ir` 只声明**用哪份**约定，不定义任何一份：

```rust
pub enum CallConvId {
    Builtin(ConvName),   // c / sysv64 / win64 / aapcs64 / lp64d
    Named(ImmStr),       // 使用者注册的名字（开放集合，如 "my_conv"）
    Index(u32),          // 数值约定（LLVM `cc N`；注册键是 "cc<N>"）
}
```

- **默认 = `Builtin(C)`**；文本层对 `c` **不写关键字**（与 LLVM 一致），其余按 LLVM 拼写
  （`win64cc`/`fastcc`/`cc 42`）或规范名（`sysv64`/`aapcs64`/`lp64d`）。
- **文本表只有一份**（`CallConvId::to_text` / `from_text` 互为逆）：不会出现"解析成一个、
  打印成另一个"的往返漂移；未知标识符 → `Named`（**原样保留**，不再折成
  `Custom(len ^ 0x8000_0000)` 这类无法还原的占位值）。
- **未注册即 fail-closed**：`forge_codegen::pipeline::conv_registry::resolve()` 在编译入口
  （`CompileState::new`）把标识解析成注册表键，查不到就报 `Unsupported` 并列出已注册的名字。
  宿主用 `register_rules_toml` / `register_binding_toml` 加自己的约定。
- 解析结果落在 `LowerCtx::conv.name`——**A3 就用这个名字查 `AbiRules`/`AbiBinding`**
  发射调用点/入口/序尾声。旧实现"只写不读"的那个字段，现在是一条活路径。
- 二进制格式跟着升到 **`IR_FORMAT_VERSION = 3`**：签名体里那 1 字节判别值改成 tag
  （`0..=4` = 内置、`5` = 命名（字符串表下标）、`6` = 数值（varint））。`c` 仍是 **1 字节**
  ——与旧格式同宽，字节偏移类的手工测试不受影响。破坏性更新、**无兼容读取**：
  旧流在头部就报版本不符。

## ③ AbiPlan —— 引擎产物

`plan_fn(target, rules, binding, sig, hooks)` 产出**调用方与被调方共用**的一份纯数据：

| 字段 | 用途 |
| --- | --- |
| `args[i].place` | 每个实参/形参的落点：`reg` / `pair` / `group`（≥3 连续槽）/ `stack`（标量：一格一个值）/ `stack_byval`（**聚合按值整块**：调用方从指向本地副本的指针逐段拷进传出区、被调方按偏移当内存读）/ `indirect` |
| `ret` | `reg` / `pair` / `group` / `indirect`（sret）/ `void` |
| `args[i].parts` / `ret_parts[i]` | 寄存器对象片段：`offset`、有效 `size`、`Carrier::Integer/Vector { bits }` 或 `Float { format }`；与物理落点的寄存器序对应，直接标量通常为空，byval 标量保留对象片段 |
| `stack` | 对齐、槽单位、shadow、`first_arg_offset`（被调方视角）、`arg_area_bytes`、`byval_area_bytes`、红区、帧填充；`caller_offset(k)` 给调用方视角 |
| `hidden` | `sret` / `sret_echo` / `context` / `variadic`（附加协议值，每项包含寄存器、显式载体与完整字节） |
| `callee_saved` | 机制 + 有序寄存器表 + `includes_fp` / `includes_link` |
| `clobbers` | 可分配物理视图减去保存义务，记录每项的半开位区间 |
| `va` | 变参信息（`None` = 非变参）：**`shape`（形状名，诊断用）+ `size`/`align`/`stack_only` + `fields`（对象字段布局）+ `save`（保存区：大小/对齐/槽表）+ `init`（逐字段初值）+ `arg_rules`（取参规则：游标/基址/溢出/上限/步长）**；被调方的 `va_start`/`va_arg` 由管线按这些**数据**展开（v20 V3/V6，管线里没有约定名） |
| `widen_to_bits` | 形参/实参至少扩到多少位 |

`AbiPlan::to_text()` 是**确定性**渲染（`forge-abi` 的黄金快照与 `forge-isa abi plan`
都用它）；同一输入两次必须逐字节相同。

`AbiPlan::encode_wire(limits)`／`decode_wire(bytes, limits)` 提供完整计划的独立字节格式，
定义于 forge-abi-model，不依赖引擎或后端目录。现行格式 v10 的魔数为 `FGPLAN10`，整数固定小端，
容器长度为 u32，模型中的 usize 索引编码为 u64，解码时检查接收进程能否表示；
传输字节序不改变目标对象端序。寄存器种类与位宽分别编码，指针位置的大小、对齐、
ABI 槽宽和对象片段分别保留，不由宿主机器字长派生。

格式包含修订、全部参数／返回落点、对象片段、附加副本、隐藏值、保存／破坏义务、
完整变参字段与取参规则，以及诊断名称。模型与格式共享类型，字段采用穷尽解构；
新增字段但未传输会导致编译失败。未知版本／标签、截断和尾随字节直接拒绝。
v10 单独传输 `stack.caller_copy_min_align`。Win64 的间接副本至少对齐到 16 字节；
更高的对象或声明对齐仍生效，不改变指针载体、源对象或其他约定的槽宽。规则修订为 `forge-win64-4`，快照 v21；拒绝 FGPLAN09。

当前 `forge-win64-5` 修订只修改普通 Win64 C 的参数分类：16 字节向量按调用方对齐副本传指针，返回仍在 XMM0；不需改变 v10 的线格式。

历史 v9 增加 `indirect_non_word`：非空对象仅在宽度是二次幂且不超过声明上限时直接传递。
Win64 C 对聚合参数、返回和匿名实参均取上限 8；其他线性约定原有的阈值策略不变。
零大小不强制新建指针，不等同于 MS C 的空记录布局。对应 `forge-win64-3`、快照 v20；不接收 FGPLAN08。

历史 v8 逐项传输未命名栈载体的帧偏移、实际宽度、游标步长与端序策略。另行传输命名槽单位及窄标量策略。
计划偏移指向预留区起点；取值与传值共同按目标数据端序定位载荷，间接实参按地址宽度访问。栈传聚合和寄存器拆分尾部保持内存顺序。
未命名载体的对齐取调用点 SP 和大小端有效地址共同能保证的值，不能继承间接对象副本的对齐。
AAPCS64 修订为 `forge-aapcs64-6`，注册表快照为 v19；拒绝 FGPLAN07。

历史 v6 为标量分别传输 `slot_placement` 与 `overflow_placement`。`start` 从槽首读取；
`least_significant` 在大端从槽尾读取不足一槽的载体，在小端仍从槽首读取。按默认提升或间接传递后的载体
计算位置，不移动游标基址，不平移内联复合对象。AAPCS64 规则修订为 `forge-aapcs64-4`，ABI 快照为 v17；拒绝旧 `FGPLAN05`。

历史 v5 用 `linear_with_inline_homogeneous` 替代仅面向 HFA 的策略。规则声明允许的向量成员字节数；
分散保存区还声明成员从槽首读取还是按最低有效字节对齐。大端短成员在后一种策略下位于槽尾，栈上对象不作同样平移。
AAPCS64 规则修订为 `forge-aapcs64-3`，ABI 快照为 v16；旧 FGPLAN04 不再解码。

历史 v4 新增 `linear_with_inline_hfa`：符合成员上限的同质浮点对象按值内联，其余沿用该线性规则的传递方式。旧 FGPLAN03 直接拒绝。此策略不依赖约定名，也不要求浮点寄存器保存区。
v2 增加同质聚合取参策略及其成员上限、间接阈值；旧 FGPLAN01 直接拒绝。
ABI 数据快照同步升级 v8；SysV64 与 AAPCS64 的规则修订分别为 forge-sysv64-2、
forge-aapcs64-2，避免新旧变参语义在链接或宿主检查中被当作相同契约。
内层计划版本独立于插件外层协议 21，策略不要求预置形状名称。
外层请求显式传入 PlanCodecLimits，分别限制帧大小和累计解码容器容量；后者按接收进程
元素大小计费，不含分配器自身开销。模型当前无递归边，嵌套层数不受帧内容控制。

成功解码只证明记录可还原，不证明计划适用于某个后端或机器码。完整产物还须交付
TargetSpec、精确源类型与声明属性，并保留编译时实际计划，不能按本地规则重新规划。
插件 v20 的完整编译响应已经携带这些数据，解码后保留原始及实际入口计划；加载器用精确
源契约核对请求，不重新规划。普通、模块与擦除编译出口已经统一，并保留进程内重定位能力；
插件通过编译结果句柄调用实际编码器，并将句柄与库资源保留到执行模块销毁。
纯字节签名不授予进程能力；运行时引用通过产物的 RuntimeCapability 解析，插件查询绑定到
编译结果句柄。地址有效性仍依赖实例及库所有权，不能用签名或同名外部定义替代。

变参协议输入通过 hidden.variadic 数组声明。每项指定目的 pool、池内 slot（默认 0）、
逻辑 carrier（非零整字节位宽）和 value。旧 va_meta_pool／va_len_pool 已删除，
只有寄存器而没有值语义的声明不再接受。例如 SysV 的规则为：

```toml
[[hidden.variadic]]
pool = "va_meta"
carrier = { integer = { bits = 8 } }
value = { kind = "register_span", pool = "float" }
```

value.kind 可选 constant（bytes）、argument_count（unnamed）、register_count（pool）
和 register_span（pool）。count 统计实际使用的池槽，span 取最后使用位置加一，
无使用时为零；编号来自绑定池顺序，不取编码编号，也不限定浮点或向量文件。
成对／成组／寄存器栈混合实参、间接地址与附加副本都参与物理统计，宽窄别名按存储范围
匹配。统计池含重叠视图、目的容量不足、值溢出或输入冲突均拒绝。钩子调整实参后重新计算。

规划结果记录每个协议值；调用物化生成普通 SSA 常量并追加实参，投影将其绑定到原始
物理落点。常量选择、寄存器分配与搬运共用现有能力，生成器不再计算 SysV 计数或
直接写固定整数寄存器。入口仍保护这些隐藏输入。SysV 绑定 AL，只交付 8 位值。
carrier 可选 integer、float 或 vector；integer／vector 显式声明 bits，
float 声明 format，例如 `{ float = { format = { exp_bits = 8, mant_bits = 7 } } }` 表示 bf16。
格式与对象大小、对齐、物理文件分别记录，同宽格式不能互换。
constant 使用非空 bytes 数组，低有效字节在前，高位不足时零扩展，数组超过载体
字节数直接拒绝。例如 128 位原始位模式可写为：

```toml
[[hidden.variadic]]
pool = "protocol"
carrier = { vector = { bits = 128 } }
value = { kind = "constant", bytes = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15] }
```

计划保存完整字节与载体。整数复用紧凑／任意精度常量，浮点按位构造，向量按目标
端序转换为对象字节，再复用 Vconst；不是把向量强转成整数来满足计算位宽。
统计值同样零扩展到完整载体。旧 bits 单字段及 constant.value 数值格式直接拒绝。
浮点载体保留 IR 的完整阶码／尾数格式，通用物化层不枚举硬件格式；完整编译仍要求后端
提供对应常量、分配类和搬运能力，宽整数计算拆分也不能自动改写一个物理协议槽。
TyView 的浮点对象允许尾填充，字段映射只搬运值字节；f16 与 bf16 的混合成员不是 HFA。

寄存器坐标同样必须分清：`RegRef.index` 是 ABI 引擎记账号，`RegRef.slot` 是
寄存器文件内的物理号。调用破坏集进入 lowering／分配器时使用 `(slot, class)`，
不能把后续文件的 ABI 编号当作物理号，也不能按整数文件大小自行推算。
调用破坏集按物理存储位范围表达，窄视图的宽写入同样参与输入冲突检查。

两个坐标系的区别（踩过）：

- `Placement::Stack.offset` = **被调方**视角，相对帧基址（`push rbp; mov rbp, rsp` 之后的
  `rbp`）：`first_offset_slots × slot_bytes`（返回地址 + 被调方保存的帧指针）
  **+ `shadow_bytes`** + 该参数在参数区里的位置。
  **shadow 必须算进来**：调用方先留 shadow，再按参数大小与对齐分配空间；被调方的
  `sp` 比调用点低"返回地址 + 保存的帧指针"——漏掉 shadow 就会去读 shadow 区里的垃圾。
  （2026-09-25 实测修掉：win64 第 5 个参数曾被算成 `off=16`，现有发射算式是 `48`。）
- **两个视角的固定关系**：调用方偏移 = `Stack.offset − first_arg_offset`
  （win64：`48 − 16 = 32`）。计划已包含对齐空隙，发射不能按已传参数个数重算；
- `Placement::Indirect.copy_offset` = **调用方 byval 临时区**里的偏移（`byval_area_bytes` 那么大，
  从 0 起）。副本是调用方**帧内**的临时量，跟"第几个栈参数"无关；混进传出参数区会让
  后面的栈参数与副本抢同一段内存。
- `Placement::Indirect.pointer` = `PointerLoc::Reg` 或 `PointerLoc::Stack`，明确指针
  自身的位置。指针按目标布局重新分类，选池、槽对齐和耗尽策略来自指针规则，
  不固定使用 int_pool。栈槽大小来自指针对象，对齐可由指针规则提高，与副本对齐独立。
  寄存器耗尽后分配指针栈槽，参数区计入该槽与对齐填充。地址不能被忽略或再次间接传递。
  未命名实参强制走栈时，间接对象仍保留副本，只把地址放入栈槽。

大小与范围契约（2026-11-06，破坏性更新）：

- 栈参数、按值对象、间接指针的 size/align，以及间接返回 align 均为 `u32`；
  不再通过 `u16` 截断大于 65535 字节的对象或对齐。JitType 聚合对齐同步保留 `u32`。
- 分配前合并声明对齐，起点同时满足槽单位和对象对齐；乘加及向上取整均检查溢出。
  可表示范围取目标地址空间与当前 `i32` 帧坐标的较小值，不依赖宿主 `usize`。
- 引擎出口及钩子调整后检查区域大小、相对偏移对齐、重叠、指针大小、变参字段和保存槽。
  无效布局返回 `AbiError::StackLayout`；变参零宽保存槽直接省略，不生成一字节伪槽。
- `caller_offset(k)` 返回 `Option<i32>`；乘加溢出或超出表示范围返回 None。
  k 是物理槽索引，不能替代逻辑参数落点，也不保证该槽已分配。

这些检查证明计划中的字节范围可表示；最终帧仍需合并局部变量、寄存器保存区和填充，
并落实区域基址对齐。相对偏移对齐不证明运行时 SP 满足任意高对齐，
窄目标布局测试也不代表原生 32 位 ISA/ABI 已完成。

## ④ 发射侧：plan 怎么进生成物

`AbiPlan` 定义于 `forge-abi-model`，引擎、运行时和生成物共用同一类型。
物化后的边界由 `abi_projection` 保留原始物理落点；无需翻译为另一份布局枚举。
间接参数和结果必须在该阶段成为明确的对象副本、指针参数及普通访存。投影拒绝
尚未物化的间接结果；调用发射不再分配向量临时区，Return 不再通过专用隐藏指针
占位符写缓冲。地址回送只消费计划 `hidden.sret_echo` 与目标指针值描述。

```text
AbiRegistry::plan → AbiPlan → abi_projection（需要物化的边界）
                         │
                         ├─ LowerCtx::conv.layout → AllocResult::call_layout
                         └─ 调用点原始计划 → 生成物参数搬运
```

计划用 `RegRef` 保留寄存器类别、编号与槽；生成物据此还原物理寄存器。
运行时只依赖模型 crate，规划算法由 `forge-abi` 提供。`call_layout` 模块仅保留变参初值外壳。

**这些读口子都收在 `LowerCtx::conv: CallConvCtx` 里**（人体工学，2026-09-30）：`id`（IR 声明的
标识）/ `name`（解析后的注册表键）/ `layout`（本函数布局，`conv.layout()` 取）/ `clobbers`
（约定级破坏集）/ `module_sigs`（模块级签名表，
`conv.variadic_of(f)` 按 `FuncRef` 查被调方是否变参）。生成物与管线里因此写得出
`ctx.conv.layout()`、`ctx.conv.variadic_of(f)` 这种自解释的调用——而不再是一堆散落在
`LowerCtx` 顶层的 `conv_*` 字段（哪些是 IR 声明的、哪些是宿主算好的，看不出来）。
调用参数、结果和破坏集只读该调用点的计划；函数 Return 只读函数计划。
不再保留约定级整数默认返回槽或 `TargetABI::ret_regs` 空接口。
`LowerCtx::call_plan` 优先返回当前指令的物化计划；没有物化计划时，校验值描述和
目标布局后构造请求。byval 使用所指对象的字段、大小和对齐，不按指针或栈槽宽度猜测。
缺失描述、非法或可伸缩对象布局明确报错；间接调用地址不占实参属性的位置。

当前落地程度（2026-11-06）：

- **收参与序/尾声都由生成器发射**：`@move_args`（v20 A3b-2b-2b）与
  `[emit.prologue]`/`[emit.epilogue]` + 四个伪指令（A4）**都已从谱面撤出**，写了会被
  **明确拒绝**。收参的来源寄存器取自计划；间接对象在物化后按指针的 Reg/Stack 接收。
  收参位置由生成器按帧机制决定（callee-saved 保存之后）。
- **序/尾声（A4）** 由生成器按机器事实 + **能力角色**生成：`frame_alloc`/`frame_free`
  （sp 调整）、`frame_set`（建立/恢复帧指针）、`push`/`pop` 或 `callee_save`/`callee_load`
  （保存/恢复）、`ret`（返回）。顺序：push 机制 = push fp → 建 fp → push callee-saved →
  收参 → 帧分配；帧内机制 = 帧分配 → 存 ra/fp → 建 fp → 存 callee-saved → 收参。
  三份发行谱的序/尾声**逐字节不变**（`FGE_DEBUG_GEN` 对照）。
- **收参的来源取自布局**：生成器消费物化后的 `Placement`，不按参数数量重排整数槽
  或 sret 偏移；尚未删除的向量生成分支仍消费原始间接寄存器落点。
- **一个参数未经物化就到达发射侧的复杂落点**（`Pair`/`Group`/栈指针 `Indirect`）⇒ **明确
  能力错误**（v20 A5-3 起 `[abi]` 已整节删除；错误消息在调用点
  或收参处直接点名那个落点）。序/尾声按约定发射（A4）；**栈参数**同样只在布局路径上
  （`Placement::Stack { offset, .. }`；谱面不再有 `[abi.stack_args]`，见
  `docs/reference/isa-dsl.md`）。
- **没有 plan 不再继续编译**（v20 A6）：编译入口一次报清楚（原因 + 三步修法 + 自查命令），
  而不是留个 note 继续编；`FORGE_TRACE_ABI=1` 打印该函数的 plan。
- 结构守卫在 `crates/frontend/forge-isa-dsl/tests/call_layout_emission.rs`（三份发行谱都
  发射了布局路径、排在旧路径之前；缺席模板的夹具同样发射收参）。

### 调用点 plan（v20 A5-3）——调用方按**被调方**的落点搬实参

调用点在 lowering 时只看得见**实参的形状**（大小/对齐/族/成员），看不见被调方的
`Function`；而"第 i 个实参进哪个寄存器/栈槽"只有引擎算得出来（规则 + 绑定 = 使用者的
数据）。谱里那套 `[abi].arg_class`/`ret_regs`（**已删除**）只是这份数据的**生成期近似**——按类还是按
位置计数、by-ref 阈值、sret 槽，引擎知道得比生成器多。

```text
生成物 lowering（调用点）
  │  CallRequest { conv, pointer, args, attrs, rets, variadic } ← TyView + DeclAttrs
  ▼
ctx.conv.plan_call(&request)                        ← 请求持有的 CallPlanner
  │  闭包拥有 CompileContext 的机器与 ABI 快照
  ▼
plan_for_shapes → Signature → AbiRegistry::plan → AbiPlan
```

- **中性形状**：`forge-abi-model::TyView` 由运行时和引擎共用，运行时 crate 不依赖 forge-abi。
- **一次调用用一个结构体描述（人体工学）**：调用点交给 `plan_call` 的是
  [`CallRequest`](../../crates/foundation/forge-isa-runtime/src/machine/call_plan.rs)（`conv` /
  `pointer` / `args` / `attrs` / `rets` / `variadic`，带 builder：
  `CallRequest::new(conv, pointer_layout).args(a).attrs(d).rets(r)`）。
  pointer 必须来自目标 TypeStore 的默认地址空间布局；即使签名没有指针类型也必须提供，
  因为间接对象传递会产生指针参数。禁止从宿主 usize 或首个 GPR 的宽度推断。
  为什么不散成 4 个位置参数：`args`/`rets` 顺序与 `variadic` 的含义都容易搞错，而且以后加字段
  （比如"按调用的 `CallConvId`"）不必再改所有调用方。`args`/`rets` 收
  `IntoIterator<Item: Into<TyView>>` ⇒ 数组、`Vec`、`&Vec`、`iter()` 都能直接传。
- **失败必须带诊断（人体工学）**：`plan_call` 返回 `Result<AbiPlan, CallPlanError>`，两类原因
  分得很清楚——`NoPlanner`（上下文未提供请求 planner，消息说明 CompileContext 接线责任）
  与 `Failed { conv, why }`（`why` 是**引擎原文**：池不够 / 缺绑定 /
  能力缺口，消息里带 `forge-isa abi check` 与本文路径）。早期版本返回 `Option`，把这些原因
  全丢了，用户只看到一句"布局不可得"。守卫
  `abi_target_real::call_plan_errors_carry_the_reason`。
- **形状必须摊开成员/lane**（v20 A6）：生成物调
  `TyView::from_ir_type(store, ty)`（递归到成员与元素，深度 4 / 成员 16 封顶，超限退化成
  "没有成员"由规则兜底）。为什么较真：**HFA/HVA 判定靠成员**——`{f64,f64}` 在 AAPCS64 上
  走浮点池（`V0:V1`），只报 size/align 会算成整数槽（`X0:X1`），于是**调用点**与
  **被调方**（函数级 plan，成员齐全）分叉，实参静默搬错寄存器。守卫
  `abi_target_real::hfa_aggregate_shape_matches_the_callee_plan` 连带反证"成员留空的投影
  必然分叉"。
- **默认解析环境**：输入未声明目标时，CompileContext 使用机器独立提供的
  `default_abi_target`，只影响抽象名称解析。显式输入优先，精确自定义绑定保留原义；
  后端未提供默认环境才使用 ISA 唯一别名。产物 triple 仍保留输入的 None，
  默认解析不授予宿主执行能力，实际计划仍由独立参照核对。
- **请求所有权**：CompileContext 提供捕获机器与 ABI 快照的 Arc planner；未提供 ⇒
  `plan_call` 返回 `Err(NoPlanner)`，生成物明确拒绝，不查询全局 planner 或泄漏机器。
- **守卫**（`crates/backend/forge-codegen/tests/abi_target_real.rs`）：
  `shape_plan_matches_the_function_plan`（形状算出的 plan 必须与函数算出的**逐项相同**：
  win64 六整数含栈参数、win64 混合按位置计数、lp64d 混合按类计数、aapcs64 整型）与
  `request_call_planner_serves_the_shape_plan`（请求路径 == 直接算；缺 planner ⇒ `NoPlanner`）。

### 变参：调用点怎么知道被调方是变参（v20 V1）、被调方怎么取未命名实参（v20 V2–V5）

**调用点**只看得见实参形状，判不出"未命名实参在只走栈的约定里要改判到栈"——这件事只在
**被调方的签名**里（LLVM：`declare i32 @printf(ptr, ...)` 的 `...`），也可由调用点
`CallSite.signature` 显式提供。调用点不能按实参类型猜固定前缀：

- **模块自述一张表**：[`Module::signature_table()`](../../crates/foundation/forge-ir/src/ir/function.rs)
  → `Result<ModuleSigs, IrError>`，下标 = `FuncRef::index()`；保留完整类型快照、签名、约定及属性。
  它读的是**每个函数自己的**类型上下文（`Function::types`）——`Module::add_function` 只做入表，
  不把签名并进模块 store，拿 `module.types` 去查 builder 建出来的函数会全部落空。
- **宿主侧默认写法**：`CompileSession::for_module(machine, &module)?`（编译模块中的
  函数）；`JitLoader::compile_module`、矩阵及 QEMU 逐函数编译同样捕获声明。
  自己循环编译且模块极大时，可以取一次表用 `with_module_sigs` 共享（并行路径就这么做）。
- **读口子**：生成物在调用点只写 `ctx.conv.variadic_of(f)`（查表 + 越界兜底收在
  `CallConvCtx::variadic_of`），再交给 `CallRequest::variadic`。
- **显式调用接口**：单函数或间接变参调用可通过 `CallSite.signature` 提供固定参数类型
  与 variadic 标记；缺省间接调用按非变参处理。已知直接声明须通过模块表交给编译器
  校验；缺表并不证明外部函数接口正确。

**被调方**取未命名实参：`va_start`（IR op，0 操作数 → 指针）。**契约（v20 V3）**：它**物化本约定的
`va_list` 对象**并返回**该对象的地址**——对象放帧槽，**偏移由管线分配**（管线的 ABI 槽排布把
`va_area.size/align` 排在前端局部槽之下并抬 `max_stack_bytes`）。

**实现只有一条路（v20 V6）**：管线在 lowering **之前**把 `VaStart`/`VaArg` 展开成显式 IR
（`pipeline/va_expand.rs`）——**没有生成器专用臂、谱也不申报变参能力**（V4 时代的
`ptr_load`/`ptr_store`/`add_imm`/`fpr_narrow` 已删除）。物化 = 按 `va.fields` 的偏移/宽度逐字段
`Store`，初值取自 `va.init`（三种来源：常量 / 帧内地址 / 保存区基址 + 静态偏移；常量按**字段
自己的宽度**写）。

未命名栈实参区起点（被调方视角、相对帧基址）：

```text
未命名栈区起点 = first_arg_offset + va_area.start.stack_bytes
Win64 未耗尽 home 时 = home.frame_offset + 命名参数共享位置 * 保存槽宽
```

`first_arg_offset` 是帧基址到调用点 SP 的距离；`start.stack_bytes` 已包含
shadow、命名对象、间接指针和对齐填充，不能再次加 shadow 或改数栈参数个数。
Win64 首四个位置可从 home 读取，寄存器耗尽后才使用上述栈区起点。

`VaArg` 在宽整数合法化前展开为普通访存，`VaStart` 在局部对象及保存槽确定后初始化。
二者依赖不同，不能为了初始化帧槽而把所有读取留到宽值拆分之后。
线性读取规则的 `passing` 声明 `inline`、`indirect` 或 `{ indirect_above = { bytes = N } }`。
阈值按默认提升后的对象字节数比较，等于阈值仍内联；间接对象先从槽中读目标指针再取值。
`align` 声明 `slot`、`natural` 或 `{ capped = { max = N } }`；间接传递取指针对齐，
内联取对象对齐。大小、对齐和槽宽分别声明，步长按实际传递的对象或指针向上取整。
未声明对齐时沿用槽地址。保存槽步长与栈对象对齐分别处理：无符号保存区索引保持槽序，
负偏移保存区在声明对象对齐时向上取整，栈区按实际传递对象或指针对齐。
SysV64 的 i128 栈取参以 16 字节对齐，GP 保存区仍逐 8 字节槽读取。

聚合规则 `homogeneous` 声明 `max_members` 与 `indirect_above`。同质浮点对象逐保存槽
重建成员；非同质对象走整数线性规则，超过阈值后间接读取。AAPCS64 预置分别为 4
与 16，但通用展开只消费策略数据。完整对象放不下时，负游标仍推进并耗尽剩余槽，
后续标量继续读取共享栈区；非负耗尽游标保持不变。
同质分类与游标策略相互独立，外部约定也可使用正向索引；保存槽宽不继承 AMD64
的 eightbyte 限制。可在显式 `va_list` 形状中声明：

```toml
aggregate_arg = { homogeneous = { max_members = 4, indirect_above = 16 } }
```

LP64D 的整数规则按寄存器容量拆分不超过双字的值，命名值允许最后一个寄存器加栈尾；
完全上栈时保留完整对象对齐。未命名双字值通过 `align_gt`、`start_align.slots` 与
`on_exhaustion` 表达成对起点和耗尽后禁止回填，线性读取的标量对齐上限为 16 字节。
这些数字属于 LP64D 规则，通用引擎支持独立的寄存器容量、指针位宽和槽宽。
超过双字的整数和聚合通过指针传递；浮点池耗尽回退整数规则。完整跨架构执行仍未验收。

**取值**用 `va_arg(ap, ty)`（IR op，1 操作数 → 1 结果，带 `SIDE_EFFECT`）：它读 `ap` 指向的
对象 → 取一个 `ty` → **原地推进**游标 → 返回该值。**唯一一套算法**（按类选 `va.arg_rules` 里的
一条规则，全部数字来自 plan）：

```text
cur    = load <游标字段宽> [ap + 游标偏移]         ; 宽度 = 字段自己的宽度；往下数式按有符号扩展
addr   = base ? load [ap + 基址偏移] + cur : cur   ; 没有基址 ⇒ 游标本身就是要取的地址
有溢出支时：
  in_reg = icmp <sle|ule> cur, limit - step        ; 完整实参都能放入保存区
  ov     = load [ap + 溢出字段偏移]
  p      = select in_reg, addr, ov
  advance = counts_down ? cur < 0 : in_reg
  cur'   = select advance, cur + step, cur         ; 保存区步长；负游标拒绝回填尾槽
  ov'    = select in_reg, ov, ov + 溢出步长
没有溢出支时：
  p = addr ; cur' = cur + step
val    = load/fload <结果类型> [p]                 ; f32 先取 f64 再窄回（默认提升）
写回游标（按字段宽度截断）与（有溢出支时的）溢出指针
```

四份内置约定都只是这张表上的**数据**（`forge_abi::rules::preset_va_shape`）：`sysv64` = 无符号
偏移游标（上限 = 本类区域字节数）+ 溢出区、基址 = `reg_save_area`；`win64` = 地址式单游标
（无基址、无溢出支）；`aapcs64` = **有符号**计数（`__gr_offs`/`__vr_offs` 从负值数到 0）+ 溢出区、
基址 = `__gr_top`/`__vr_top`；`lp64d` = 地址式游标 `area` + 保存区。**管线里没有任何约定名**——
换约定/换机器只改数据（预置名或显式形状表），代码不动。

只用既有 IR op（`Icmp`/`Select`/`Iadd`/`Uextend`/`Sextend`/`Ireduce`/`Load`/`Store`/`Fload`/
`Fptrunc`）⇒ **不需要新的 ISA 能力**。**按结果类型 fail-closed**：向量结果要"mem → 向量寄存器"
的取值能力（尚未申报）、比 `f32` 更窄的浮点没有能力声明——两者都在展开时报明确错误，不把
FPR/向量塞进 GPR 路径里静默编错。

**调用方所有栈实参统一在合法化阶段物化**：标量使用有类型的 `Store`/`Fstore`，
聚合精确复制对象字节，间接参数单独写入目标宽度指针。地址来自 `OutgoingArgAddr`
与原始 ABI 计划偏移；移除已写栈实参后保留整个传出区及对齐空隙。调用发射阶段
不再选固定宽度的 `stack_arg_store`。对象宽度、指针宽度和栈槽步长分别取值。

**被调方栈参数同样按原计划物化**：入口生成 `StackAddr` 与有类型的 `Load`/`Fload`，
聚合直接登记其传入对象地址，间接参数先读取目标宽度指针。宽整数整体从栈读取，
再按目标端序拆肢，不重新竞争参数寄存器。移除已物化形参时保留原始栈布局及
`va_start` 命名边界。旧 `stack_arg_load`/`stack_arg_store` 角色和固定宽度序言
读写路径已删除；普通指令选择决定实际访存指令，私有 spill 不扩大外部对象访问。

**覆盖范围（诚实清单）**：整数类 + **f64** + **f32** 已通。`f32` 走的是 **C/LLVM 的默认实参
提升**：调用方（前端）把 `float` 按默认提升传成 `double`，`va_arg(ap, f32)` 取 `f64` 后 `Fptrunc`
窄回——只按 f32 读 4 字节会读到 promoted double 的**低半**（垃圾位型）。
命名浮点形参使用其声明类型；默认实参提升仅适用于未命名变参。
**执行覆盖（2026-11-07）**：四份约定均有执行路径，AArch64/RISC-V 使用 QEMU。
Win64 O0/O2 互操作验证整数/浮点交错跨过 home 边界，并把单指针 va_list 交给独立
原生消费者。AArch64 独立机器码调用者覆盖 GP/FP 命名参数未耗尽、刚耗尽及已有命名
栈参数的边界，检查后续 i64/f64 取值。三架构矩阵结果与完整日志见
[项目审查执行记录](../plans/project-audit-redesign-2026-11.md)。
2026-11-13 新增独立 Clang 双向矩阵：AAPCS64、SysV64、Win64 合计 252 项，包含
HFA、混合聚合、i128、大对象与尾标量变参。AAPCS64 经 QEMU，另两份在 Windows
原生执行；完整 Linux 系统、RISC-V 聚合变参及其他浮点格式仍待独立执行。
8/16/32/64 位合成布局测试不代表原生窄位宽 ISA 执行支持。

### 无 plan = 编译错误（v20 A6）

编译入口（`CompileState::new`）对**函数本身**也算一份 plan；**算不出来就是编译错误**，
不再"留个 note 退回约定级数据继续编译"。理由：每条发射路径都按 plan 走，没有 plan 就只剩
各处的 fail-closed 分支——错误消息离现场远，而且真实的引擎缺口会被误当成"这条签名能编"。

代表性规划矩阵由 `abi_target_real::a6_gap_inventory` 钉住：包含三台目标、四份约定，
以及单聚合 HFA4 返回；该矩阵已有计划，不等于所有形状均能发射。物化后的入口和调用点
复用原始物理落点，`RegisterPart` 分离逻辑字段宽度、寄存器容量与指针大小。
例如 f32 在 128 位浮点寄存器中仍只搬四个对象字节，短整数尾段不得扩大内存访问范围。

宽整数跨多个寄存器或由向量位模式承载时，同样由引擎填充 `ArgLoc.parts` 与
`ret_parts`。入口、调用参数、调用结果和函数返回均按片段的对象偏移读写，
内部算术拆肢只处理低到高数值肢，不再参与 ABI 分类。片段顺序是对象内存顺序，
大端短尾在整数载体高位；最后一片仍只访问有效对象字节。向量载体按对象位数
创建字节向量，不把物理向量寄存器的额外容量算入对象。

JIT 绑定只由 `JitCallSignature::source` 声明语言类型，使用装载器请求的规划器
和产物保存的完整 `DataLayout` 生成请求计划；不使用宿主系统或固定 64 位阈值分类。
除载体类型外，还核对物化前计划中的栈位置、隐藏参数、扩展和字节片段。
类型面不能表达的联合体、字段枚举及显式字段偏移布局仍明确拒绝；基础宿主匹配
检查不等于完整目标 ABI／CPU 特性验证，执行仍遵守 unsafe 调用契约。

模型测试交叉覆盖 8/16/32/64 位指针、运算肢和寄存器容量及大小端。
它们证明通用物化与规划的宽度分离，不代表原生 i686、ARM32、RV32 或大端后端
已经实现；这些目标仍需各自的 ABI 规则、指令发射和独立调用者执行验收。

### 多值返回（v20 A6）

IR 的 `FunctionSignature.returns` 可以是**多个类型**（forge-rustc 的 ScalarPair、`(i64,i64,i64)`
这类），引擎按 `Signature::rets` **逐个分类、逐个占一个返回寄存器**：

```text
rets = [i64, i64]        → RetLoc::RegPair { RAX, RDX }     （绑定的 ret_int 池）
rets = [f32 × 4]         → RetLoc::RegGroup { V0..V3 }      （aapcs64 的 ret_float 池有 4 槽）
rets = [i64, i64, i64]   → 池不够 ⇒ PoolExhausted（编译入口 fail-closed）
rets = [i64, agg24]      → 分量是聚合（多槽）⇒ Unsupported（聚合返回走**单值**路径）
```

两条纪律：

- **落点全部来自绑定**：旧实现把"第二个返回寄存器"写死成类内号 1（x86 恰好是 RDX），
  换台机器就错（riscv 的类内号 1 是 X1 = ra，而返回槽是 X10/X11）。现在 win64 的 `ret_int`
  显式列出 `["RAX","RDX"]`、lp64d 是 `["X10","X11"]`。
- **发射侧按实际物理落点搬运**：第 k 个返回值与计划寄存器一一对应，统一通过
  MachineInst::make_reg_move 验证视图、对象宽度和扩展；调用方按同一计划读回。守卫：
  `forge-abi/tests/invariants.rs::multi_value_returns_take_one_register_each`、
  `forge-codegen/tests/abi_target_real.rs::two_value_return_is_plan_driven`、
  JIT 端到端 `forge-codegen::runtime::jit::tests::test_jit_multi_value_return_is_read_back`
  （`callee(5) -> (6,7)`，调用方算 `6*10+7`）。

### 聚合变参策略与保存槽宽度

`VaListShape.aggregate_arg` 明确区分两种取参方式；省略该字段表示尚未支持聚合取参。
SysV 使用 `aggregate_arg = "eightbyte"`，与普通参数共用对象分类器，按 INTEGER/SSE/SSEUP
片段计数。任一所需寄存器类不足，整个对象从共享 overflow 区读取，两类游标均不推进；
足够时分别推进实际使用的槽数。SSEUP 共用前一 XMM，三个 f32 则占两个 XMM。
MEMORY 对象直接从栈取出；先选择源地址再复制，避免读取未使用的候选区域。

线性对象策略使用下面的显式结构（例为 Win64 指针游标）：

```toml
[aggregate_arg.linear.rule]
cursor = "cursor"
step = 8
overflow_step = 8
passing = { indirect_above = { bytes = 8 } }
align = "slot"
```

旧的平铺规则、聚合专属 `indirect`／`indirect_size_gt`、形状顶层
`aggregate_indirect`／`aggregate_indirect_size_gt` 以及 `scalar_align` 已删除，不做兼容解析。
整数、浮点与线性聚合共用传递表示和对齐语义；只有聚合分类重建单独选择策略。

保存区的序言写入使用计划槽宽和对应物理资源的精确 spill 模板，
模板自行指定 SP/FP 基准；缺少精确宽度时报错。不能用默认标量存储指令保存整个向量槽。
指针宽度、游标字段宽度、寄存器保存槽宽度相互独立；内存测试交叉覆盖
8/16/32/64 位指针及游标、大小端、有符号负游标。该测试验证数据布局和展开，
不代表已支持原生 32 位 ISA/ABI；八字节分类仍仅是显式 AMD64 策略。

## 现状总览与守卫索引

一张表看完"这一层做到哪一步、由哪条守卫钉住"。**每个测试名都由守卫
`forge-abi/tests/doc_guard.rs::guard_index_names_exist` 检查"真的存在于仓库里"**——
文档不许引用不存在的守卫（同 `schema_guard` 对键表、`varargs-plan` 对 `va_list` 形状表的做法）。

| 能力 | 状态 | 守卫（测试名） |
| --- | --- | --- |
| 约定数据 → 计划（规则/绑定/引擎） | ✅ | `builtin_plans_match_goldens`、`plan_text_is_deterministic` |
| IR 的 `CallConvId` 读路径（未注册 ⇒ fail-closed） | ✅ | `rules_without_binding_fail_closed_at_the_compile_entry` |
| 真实后端 → 引擎（适配器 ↔ 合成黄金交叉核对） | ✅ | `real_machine_plan_matches_the_synthetic_goldens`、`adapter_exposes_the_real_register_file` |
| 调用点按**形状**算被调方落点 | ✅ | `shape_plan_matches_the_function_plan`、`request_call_planner_serves_the_shape_plan` |
| 间接指针布局与寄存器耗尽后的栈传递 | 规划矩阵与 Win64 双向执行通过 | `stack_pointer_layout_is_independent_of_object_register_and_slot_width`、`indirect_pointer_layout_comes_from_target_types_and_call_request`、`indirect_pointers_on_stack_interoperate_in_both_directions` |
| 调用发射保留栈对齐空隙 | SysV 独立被调者通过 | `stack_object_alignment_gap_is_preserved_at_call` |
| 调用点 API 的人体工学（`CallRequest` 结构体 + `CallPlanError` 带诊断） | ✅ | `call_plan_errors_carry_the_reason` |
| 约定级返回槽（`[abi].ret_regs` 删除后的替代） | ✅ | `convention_level_int_return_slot` |
| 无 plan = 编译错误（fail-closed） | ✅ | `rules_without_binding_fail_closed_at_the_compile_entry` |
| 多值返回（`rets` / `RegPair` / `RegGroup`） | ✅ | `multi_value_returns_take_one_register_each`、`multi_value_returns_fail_closed_on_gaps`、`two_value_return_is_plan_driven`、`test_jit_multi_value_return_is_read_back` |
| 调用点形状摊开成员（HFA 判定） | ✅ | `hfa_aggregate_shape_matches_the_callee_plan` |
| HFA 整体转栈后的 FP 池状态及命名栈对象取址 | AArch64 独立调用者/被调方 O0/O2 通过 | `hfa_stack_fallback_exhausts_fp_for_named_and_variadic_tails` |
| 标量栈实参对象宽度与原始布局 | 窄指针、独立槽宽、大小端及直接/间接调用通过 | `outgoing_scalars_keep_type_width_and_original_stack_plan` |
| 自定义约定（"约定是使用者的数据"） | ✅ | `test_jit_custom_convention_drives_argument_registers` |
| 异域钩子（Swift `self`/`error`、Go `g`） | ✅ | `swift_hooks_place_self_and_error`、`swift_error_return_uses_the_language_pool`、`go_hooks_keep_the_g_register_alive` |
| 变参：规划（`va_area`/`hidden.variadic`/未命名实参落点） | ✅ | `variadic_unnamed_arguments_follow_the_convention`、`va_shapes_match_the_documented_table` |
| 变参：调用方发未命名实参（win64） | ✅ | `call_site_variadic_hint_decides_unnamed_argument_placement`、`test_jit_variadic_unnamed_args_use_registers` |
| 变参状态上报（`abi check` 的 `ℹ 变参 …` 行 + 三种自相矛盾的硬错） | ✅ | `abi_check_reports_the_variadic_state` |
| 变参 V2 数据面：IR `VaStart` + `CallLayout.va` 镜像 | ✅ | `call_layout_mirrors_the_variadic_shape` |
| 变参 V3 对象物化：`va_start` 建 `va_list` 对象（管线给帧槽）+ win64 穿过对象读回 | ✅ | `test_jit_va_arg_reads_unnamed_stack_args`（真跑 `4*10+7 = 47`） |
| 变参 V4：`va_arg` 取值 + 原地推进（整数类 + `f64` + `f32` 提升，win64） | ✅ | `test_jit_va_arg_reads_unnamed_stack_args`（两次 `va_arg` → 4 / 7）、`test_jit_va_arg_reads_unnamed_float_args`（`4.5 + 7.0 → 11`）、`test_jit_va_arg_narrows_promoted_f32`（`2.5 + 3.25 → 5`） |
| 栈上的**浮点形参**（第 5+ 个，win64；经 spill 中转按位保留） | ✅ | `test_jit_float_params_beyond_xmm_registers_come_from_the_stack`、`test_jit_stack_float_param_is_received_into_a_register` |
| 变参：**架构无关矩阵**里的端到端用例（用例 `variadic_va_arg_int_and_float`；x86 真跑 `4*10 + 7 + (i64)2.5 = 49`，其余机器按能力门控 Skip） | ✅ | `jit_matrix_x86` |
| 变参 V3 计划面：`va_list` 字段布局 + 寄存器保存区槽表（四份内置约定的 psABI 数字） | ✅ | `va_object_layout_matches_the_psabi_numbers`、`call_layout_mirrors_the_variadic_shape` |
| 变参 V3 发射（sysv64）：序言 spill 参数寄存器 + `va_start` 物化对象（真跑读回未命名实参） | ✅ | `test_jit_va_start_materializes_the_sysv64_register_save_area` |
| 变参 V6：取参规则做成**约定数据**（形状/字段/保存区/规则），管线一套算法通吃四份约定；生成器变参臂与 4 个变参角色删除 | ✅ | `call_layout_mirrors_the_variadic_shape`、`va_object_layout_matches_the_psabi_numbers`、`test_jit_va_arg_reads_unnamed_stack_args`（win64 走 IR 展开） |
| 变参 V3 取值（sysv64）：`va_arg` 的 **IR 展开**（保存区支 / 溢出支各一条真跑） | ✅ | `test_jit_va_arg_sysv64_reads_the_register_save_area`、`test_jit_va_arg_sysv64_overflows_to_the_stack_arg_area` |
| SysV 聚合变参分类、整对象回退及 XMM 全宽保存 | O0/O2 外部调用验证 | `native_variadic_call_reconstructs_mixed_and_sse_objects`、`insufficient_sse_slots_leave_last_slot_for_following_float`、`sseup_va_arg_reads_all_lanes_from_one_saved_register` |
| sysv64 的栈实参落点（`first_offset_slots` = 2：本实现总是 push 帧指针） | ✅ | `test_jit_sysv64_seventh_integer_arg_comes_from_the_stack` |
| 变参：`va_start` 物化走 IR 展开 + ABI 槽排在前端局部槽之下（拆掉 gp/fp 打包与 `gpr_imm`） | ✅ | `abi_slots_sit_below_frontend_locals`、`test_jit_va_arg_sysv64_coexists_with_frontend_locals` |
| 前端局部槽深度扫描（lowering 与变参展开**共用同一份实现**：`pipeline/frame_slots.rs`） | ✅ | `abi_slots_sit_below_frontend_locals`（短路深度扫描即红） |
| 变参：AArch64/RISC-V 标量执行通道 | QEMU 执行通过 | `aapcs64_scalar_start_matches_independent_caller` 与三架构矩阵；聚合边界另见缺口表 |
| 变参 V2 前置：模块自述签名表 + 宿主接线 | ✅ | `forge_ir::test_signature_table_mirrors_function_order`、`setup_records_module_sigs` |
| 变参：声明式协议值与 SysV `%al` 写入 | 普通 SSA 常量、物理落点投影和原生独立观察者通过；rustc 变参定义与完整调用签名仍待完成 | `counts_pairs_alias_views_and_sparse_slots_without_using_pointer_width`、`native_observer_reads_zero_scalar_pair_and_exhausted_pool_counts` |
| 谱面 `[abi]` 整节删除后的文档一致性 | ✅ | `deleted_abi_keys_stay_deleted_and_their_destinations_exist` |
| 单个聚合要 ≥3 寄存器的返回 / 按成员拆 | 显式片段规划与物化 | `a6_gap_inventory`、`hfa_call_results_and_returns_match_independent_machine_code` |
| `callee_pop`（stdcall） | ⬜（缺调用点契约） | 见「已知缺口」表 |
| 红区 / 尾调用约束 | ⬜（无消费者） | — |

## 内置约定（四份 + 一个抽象基类）

| 约定 | 位置计数 | 参数寄存器（内置绑定） | 返回寄存器 | 栈/shadow/红区 | 宽返回（sret） | callee-saved 机制 | 变参 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `c` | by_class | ——（抽象基类，无绑定） | —— | 16 / 0 / 无 | 需自己声明 | 无 | 不支持（未声明 `va_list`） |
| `win64` | **by_position** | RCX-R9 / XMM0-3 | RAX / XMM0 | 16 / **32** / 无 | RCX（`int` 池 0 槽） | `push` | 首四位置使用寄存器，浮点复制到对应 GPR；单指针遍历 home 与栈实参 |
| `sysv64` | by_class | RDI,RSI,RDX,RCX,R8,R9 / XMM0-7 | RAX:RDX / XMM0:XMM1 | 16 / 0 / **128** | RDI | `push` | 未命名实参继续用寄存器；`%al` 报向量寄存器数 |
| `aapcs64` | by_class | X0-X7 / **V0-V7** | X0:X1 / V0-V3（HFA） | 16 / 0 / 无 | **X8（独立池）** | `store_to_frame` | 未命名实参继续使用 GP/FP，耗尽后走栈；结构化 va_list |
| `lp64d` | by_class | X10-X17 / F10-F17 | X10:X11 / F10:F11 | 16 / 0 / 无 | X10（`int` 池 0 槽） | `store_to_frame` | 未命名实参走**整数**寄存器（a0-a7；变参的浮点也按整数约定传），保存区紧贴入口 `sp` |

`c` 是给别的约定继承的抽象基类（`parent = "c"` 给出"通用 C 家族"的分类兜底），
**它自己没有绑定**——拿 `c` 直接规划时要靠别的约定**整套代答**（三份内置声明
`aliases = ["c"]`，见上）；一台机器上无人代答、又没有 `(isa, "c")` 绑定时报
"缺绑定"，这是刻意设计的 fail-closed，而不是让它退回某个"差不多能用"的约定。

> `lp64d` 的变参 2026-10-01 已按 RISC-V psABI 定本落地（此前是"未命名实参只走栈"的已知偏差）：
> 四件一起改——① `variadic_stack_only = false`；② `variadic_classify` 按**整数约定**分类
> （变参的浮点也走整数寄存器）；③ 保存区只装整数参数寄存器；④ 保存区**紧贴入口 `sp`**、
> 与栈上实参连续（形状上的 `contiguous` 数据），于是单指线性游标先走完寄存器里的变参、
> 再接着走栈上的变参。逐条守卫见 `forge-abi/tests/invariants.rs::lp64d_variadic_arguments_follow_the_psabi`，
> 真执行（QEMU）见矩阵用例 `variadic_va_arg_int_only` / `variadic_va_arg_int_and_float`。

## 声明属性（`byval`/`sret`/`inreg`/`zeroext`/`signext`/`align`）

前端在形参/返回值上写下的"按什么传"，经两条路进引擎，**真的改变规划**（不是装饰）：

```text
IR：Function.param_attrs[i] / ret_attrs（ParamAttributes）
        │  forge_codegen::pipeline::sig_view::decl_attrs()   ← A2b：这些字段以前没人读
        ▼
引擎：forge_abi::DeclAttrs（输入）
        │  plan_fn 把声明折进分类与落点
        ▼
plan：AbiPlan（产物；`ext`/`align`/`Indirect{..}` 都是可断言的结果）
```

| 声明 | 对 plan 的影响 |
| --- | --- |
| IR `byval(T)` | 参数形状投影为对象 T，实参值仍是对象地址；两端按正常对象规则分类，物化按计划加载寄存器片段、复制传出字节或传副本指针 |
| 引擎 `DeclAttrs::byval = true` | Signature 的 TyView 必须是完整对象类型；标记要求寄存器对象有完整物化载体，不强制传指针。旧 Some(N) 字节数接口删除，大小和对齐只取对象类型 |
| `sret` | 指针值落在约定声明的隐藏槽，计划为 `Reg { purpose: StructReturn }` 并保留 `hidden.sret`；先预留再分配用户参数，入口不读取输出缓冲。要求 void 返回；重复、非指针、与 byval 或隐式间接返回并存均拒绝；回送义务另记 `hidden.sret_echo` |
| `inreg` | 只匹配 `ClassRule::inreg = true` 的规则，或交由接收声明属性的 `AbiHooks::classify`；动作明确决定池、字段映射、分组和耗尽策略。没有匹配规则则拒绝，不使用普通规则或 fallback |
| `zeroext` / `signext` | 落点带 `Extension`（两个都写时 `signext` 胜，与 LLVM 一致） |
| `align(N)` | 栈落点对齐抬到 `N`（与类型自然对齐取大）；`0` = 未声明 |

类型投影（`sig_view::ty_view`）只摊开、不猜测：大小/对齐一律取自 `TypeStore`
（**带填充的结构体必须用权威大小**，按成员裸和会少算），摊不开的类型（可扩展向量）落到
`TyKind::Other` 交给规则兜底。

`AbiPlan::to_text()` 不打印"输入属性"——它只打印**产物**（`ext=ZeroExt`、`indirect
pointer=(reg RDX) copy_offset=Some(0)`、`align=32` 这些），因此"属性生效了没有"在快照里一眼可见。

InReg 的语义来自调用约定，不能统一解释成整数寄存器偏好。规则不带 `inreg`
或写 `false` 时只匹配普通值；`true` 本身可作条件，因此 `when = {}` 合法。
参数、返回和未命名实参分别使用既有分类表，钩子优先；钩子接手后必须返回能完整
承担声明含义的动作。标记值需要栈回退时须显式声明该动作。调用方对象副本的地址
按真实指针类型和默认属性另行分类，不把对象的声明隐式附到地址上。

```toml
[[classify]]
inreg = true
when = { kind = "float" }
do = { direct = { pool = "marked_fp" } }
```

`marked_fp` 由目标绑定选择实际寄存器，规则不依赖 ISA 名或指针宽度。混合对象
可以用 `pair` 和 `mapping = "fields"` 分配独立寄存器类，保留对象原始字段偏移。
`requires_registers` 的探查不消费游标；`consecutive` 继续要求完整组统一落在寄存器
或栈。`Signature::ret_attrs` 仅作用于首个结果，额外结果的非默认属性仍明确拒绝。
显式 `sret + inreg` 由 `hidden.sret` 的有序规则选择位置；普通隐藏地址规则只匹配未标记指针。
无匹配规则时拒绝，不能借用普通参数分类。无结果的 InReg 返回也拒绝。

```toml
[hidden]
sret = [
  { input = { pool = "int" }, echo = { pool = "ret_int" } },
  { inreg = true, when = { size_le = 4 }, input = { pool = "marked", slot = 1 } },
  { inreg = true, input = { pool = "wide_address" } },
]
```

首条同时匹配 `inreg` 和 `when` 的规则生效。`when` 检查指针本身的布局，
不读取结果对象大小或寄存器容量；输入与回送位置的 `slot` 默认 0，表示绑定池的位置。
物理视图必须可写且容纳完整目标指针；输入不能与同时存活的其他参数或隐藏值冲突。
`echo` 只属于选中的规则，不继承其他规则的回送，也不推进参数游标。
隐式间接返回使用目标指针布局与默认声明；结果对象的 InReg 已由返回分类消费，
不能再作为隐藏地址属性。显式地址可放在任意参数位置，规划总是先预留隐藏槽。

这些固定位置策略描述约定自身的行为。LLVM 系统约定可能按源参数位置分配标记地址；
`llvm_hidden_sret` 的独立双向验收限定在首参数，不能据此推广到其他位置。
任意参数位置的自定义固定策略由 `hidden_sret_declarations` 验证，
`hidden_sret_narrow` 独立解释 16 位地址的大小端存储与回送。
rustc 保留 FnAbi 的 InReg，完整目标约定必须提供相应规则或钩子才可接受。

独立 LLVM 23.1.5 verifier 只接受 `sret` 位于首、次参数；第三个及以后位置明确
拒绝。Clang 20.1.8 单独接受并生成汇编不能代替该校验。这是外部 LLVM IR 的
约束，Forge 的自定义固定槽契约仍允许任意参数位置，不增加公共参数位置名单。
有效第二参数位置也不能统一换成池 slot=1：前置浮点可能不消费整数池，前置
聚合可消费多个槽或整体上栈。独立参照还观察到地址在池耗尽后走栈，且不同约定的
地址回送不同；完整源顺序策略需保留实际池状态与指针栈落点，当前固定槽策略
尚未表达这些行为。对应汇编记录不计为机器码执行或 Forge 双向互操作通过。

后续独立 LLVM 调用方／被调方参照在 SysV64、Win64、AAPCS64 和 RV64 各完成
32 项实际执行，共 128 项；覆盖首、次参数、普通／InReg、整数／浮点及九元素数组、
O0／O2，核对结果缓冲与两侧哨兵。这些结果证明外部参照的执行行为，尚未计为
Forge 源顺序策略或双向互操作的实现验收。

## ISA 侧：布局与物理资源视图

`AbiTarget` 提供布局与寄存器资源。ABI 引擎规划边界义务，实际指令选择由后端完成：

```rust
pub trait AbiTarget {
    fn register_topology(&self) -> RegTopology; // 真实资源、值区间与写入区间
    fn pointer_layout(&self) -> TyView; // 目标指针大小与对齐，独立于寄存器容量
    fn isa_name(&self) -> &str;
    fn reg_count(&self) -> u32;
    fn reg_name(&self, index: u32) -> Option<String>;
    fn reg_class(&self, index: u32) -> RegClass;
    fn reg_slot(&self, index: u32) -> u32;
    fn reg_index(&self, name: &str) -> Option<u32>;
    fn pinned(&self, index: u32) -> bool;          // sp/fp/zero/platform
    fn allocatable(&self) -> Vec<u32>;
    fn allocatable_views(&self) -> Vec<PReg>;
    fn spill_scratch(&self) -> Vec<u32>;
    fn link_reg(&self) -> Option<u32>;             // ra / lr
}
```

没有宿主后端时（CLI、测试），资源视图由谱本身给出：
`forge_isa_dsl::abi_view::inspect(谱)` 通过统一寄存器清单构建 `MachineView`。
每个具名视图保留自己的类别、宽度与物理槽；例如 EAX 不会改写为 RAX 的容量。
视图编号是查询索引，物理别名关系由存储拓扑表达，不依赖 GPR／FPR 两区拼接。
分配池、固定用途、临时寄存器和链接寄存器也来自同一清单。
`RegisterView.pinned` 仅表示 ABI 不得占用的固定资源；`allocatable` 表示分配器可
长期持有值。scratch 与 `alloc_count` 只限制后者，不得跳过 ABI 参数池的位置。
两类限制均按物理存储拓扑投影到别名视图，不按编码号或寄存器类别猜测。
寄存器容量以 RegClass 的精确位数和已验证的物理值区间为准；旧 reg_width 方法
及静态 RegEntry.width 字节字段已删除，不再维护可截断的第二份容量。对象分槽
只计完整字节，例如 15 位视图容纳一个对象字节，整数载体仍保留 15 位。

`MachineView.instructions` 逐条保留指令名、角色、data_width、所需扩展与完整操作数约束，
包括寄存器子集、编码映射和立即数范围。没有数据宽度的控制流角色保持无宽度，
不再用地址宽度替代。不同位宽、方向、寄存器文件和扩展要求不会汇总成一个最大值。

旧 Capability、AbiTarget::cap、TargetMachine::role_bits 及派生能力名表已删除。
寄存器搬运通过 MachineInst::make_reg_move 按源／目的物理视图、对象宽度和扩展查询；
callee_saved.mechanism 与 CalleeSaveMechanism 也已删除，旧配置直接拒绝；
调用约定只声明保存义务，后端帧契约选择布局并验证成对的保存／恢复动作。
声明存在和 ABI 规划成功均不保证完整编译：操作数联合编码、帧地址可达范围、
具体扩展与完整物化链仍须在实际编译中验证。

## 数据表达不了的：AbiHooks

某些约定是**语言专属**的（Swift 的 `self`/`error`、Go 的 context 寄存器与 GC 安全点、
闭包 env、按语言规则改分类）。这类走宿主钩子，**不**塞进引擎：

```rust
pub trait AbiHooks: Send + Sync {
    /// `dir` 区分参数位/返回位（同一个类型可以两样）。
    fn classify(&self, rules: &AbiRules, ty: &TyView, dir: ClassDir,
                attrs: &DeclAttrs) -> Option<ClassAction> { None }
    /// plan 出锅后的最后调整（加上下文寄存器、改 callee-saved…）。
    fn adjust_plan(&self, plan: &mut AbiPlan) {}
}
```

`AbiRegistry::insert_hooks("swift", Arc::new(...))` 按约定名挂（别名解析前后两个名字都认，
见上文「抽象名 `c` 怎么落地」）。

**可抄的完整示例**（v20 A7）：`crates/foundation/forge-abi/tests/exotic_hooks.rs`——Swift 与
Go 各一份，连同各自的规则/绑定 TOML 与断言，跑在 `cargo test -p forge-abi --test exotic_hooks`。
三条"数据里没有"的事实各演示一个：

| 事实 | 为什么数据表达不了 | 钩子怎么写 |
| --- | --- | --- |
| **隐式上下文寄存器**（Swift `self` = X20、Go `g` = R14） | 它不在 `Signature::params` 里，任何池也表达不了"这是隐式参数"；`HiddenSlots::context` 只有钩子能填 | `adjust_plan` 填 `plan.hidden.context` |
| **语言专属类型**（Swift 的 errortype） | LLVM 用 `swifterror` 属性标识，类型本身与普通指针无异 | `classify(dir == Ret && Other/8)` → 语池 `swift_error`（X21） |
| **"保留"与"保存"不同**（X21 是 error **出参**，被调方可以改写它） | 绑定里的 `cs_gpr` 池只能说"保存这组"，说不了"这一份不保" | `adjust_plan` 把 X21 从 `callee_saved.regs` 摘掉、加进 `clobbers`（与 LLVM 的 `CSR_AArch64_AAPCS_SwiftError = AAPCS − X21` 同义） |

示例的值有出处（LLVM `AArch64CallingConvention.td` 的 `CCIfSwiftSelf → X20`、
`CCIfSwiftError → X21`，Go 内部 ABI 的 `g` 在 amd64 的 R14），不是编出来的数。

## CLI：`forge-isa abi`

```text
forge-isa abi list [--json]                    列出内置约定与绑定（含关键事实）
forge-isa abi check <谱.toml>... [--conv <名>] [--strict] [--json]
forge-isa abi plan  <谱.toml> --conv <名> --sig "i64, f64 -> i64" [--variadic <命名数>] [--json]
```

- **`abi check`** = 谱的资源视图 × 内置绑定 × 一组代表签名（15 条：整数/指针/浮点/
  向量/16B 与 24B 聚合/1、2、4 成员 HFA/参数多到溢出/变参）。
- **硬错**（`UnresolvedReg`/`BadRules`/`Parse` = 名字或约定写错）一律退出 1；
  **规划缺口**（`MissingPool`/`Unsupported`/`PoolExhausted` = 当前规则或资源无法表达）
  默认只报 `⚠ GAP`、退出 0，`--strict` 才让它决定退出码；不据此宣称所有签名都可编译。
- `--sig` 的类型表：`i8..i128` / `f16` / `bf16` / `f32` / `f64` / `f128` / `f<exp>_<mant>` /
  `ptr` / `v<N>`（N 字节、f32 元素）/
  `agg<N>`（不透明聚合，**不是 HFA**）/ `hfa<N>` / `hf64<N>`；参数可带名字 `a:i64`。

**三份发行谱的实测**（2026-11-07，`forge-isa abi check` 分别传入下面三份谱，含 `--strict`）：

| 谱 | `[meta].name` | 寄存器视图 | 结论 |
| --- | --- | --- | --- |
| `isa/x86.toml` | `x86_64` | GPR 16 + FP 16 | `win64` / `sysv64` 各 15 条代表签名**全部可规划**；硬错 0 |
| `isa/riscv64.toml` | `riscv64` | GPR 32 + FP 32 | `lp64d` 15 条**全部可规划**；链接寄存器 X1 |
| `isa/arm64.toml` | `arm64` | GPR 32 + FP 32 | `aapcs64` 15 条全部可规划，含 HFA4 返回；链接寄存器 X30 |

代表签名全部通过不代表任意类型都受支持。CLI 测试另外使用一字节 FP 槽的合成谱，
验证 HFA 无法容纳时报告具体缺口，默认退出 0、strict 退出 1，单签名规划直接拒绝。
代表签名与 `--sig ptr` 均从目标地址类读取指针宽度，独立于主整数寄存器容量。

## 已知缺口（诚实清单）

| 缺口 | 现状 | 关闭时机 |
| --- | --- | --- |
| arm64 的 HFA4 与前端 FnAbi 联通 | 后端已按 `RegGroup` 和四个 f32 片段物化；独立 x86 HFA 测试不能替代 AArch64 外部互操作验收 | 完整 FnAbi 投影与目标执行 |
| SysV 的扩展类型与前端联通 | 基础 INTEGER/SSE/SSEUP 小聚合及聚合 va_arg 已接入并验证 O0/O2；x87、AVX 宽向量、联合体布局及完整 rustc FnAbi 尚未接入 | 显式目标特性、完整类型投影与外部互操作验收 |
| AAPCS64 的聚合分配状态 | HFA 不足整体转栈并耗尽 FP 池、自然对齐偶数 GP 槽已接入；含填充对象不再误判 HFA。宽整数已按对象字节统一四个传递方向，大小端通过模型验证。AAPCS64 小端的三种源对象 HVA 已有 Clang↔Forge IR 双向 O0/O2 执行；rustc FnAbi 对不同 lane 与嵌套 HVA 的外部边界仍不匹配。同三种 HVA 作为未命名实参的小端矩阵已通过 48 次（剩余槽位充足、恰好够、部分可用、用尽；含后续浮点和整数哨兵）；大端源 IR 的未命名 HVA 尚未验收。Linux 独立对象 O0/O2 实测直接调用和两个实际回调：小端固定 rustc/LLVM ↔ Forge 为 36/36，Clang ↔ 两种 Rust 后端为 24/72；大端分别为 24/36、12/72。大端 `Pair` 的 Clang ↔ Forge 双向通过；与固定 LLVM 混用时实参正确、返回字节不符。两端序均不能据 Rust 自洽推断 C 互操作 | 统一对象分类与取参，继续外部互操作验证 |
| 多值返回的池不够 | **明确 `PoolExhausted`**（如 win64 只有 `RAX:RDX`，三个独立标量没有第三个返回寄存器）⇒ 编译入口 fail-closed | 由约定数据决定（不变） |
| 变参参数计数协议 | 自定义 hidden.variadic 可声明 argument_count，内置约定不附加 LEN | 按实际协议声明 |
| 变参类型与前端联通 | 四份约定的基础标量已执行；SysV 聚合、AAPCS64 同质／间接聚合和 Win64 对象变参已有 Clang 双向执行证据。RISC-V 聚合变参尚待独立执行，非标准对象与其他浮点格式未完整验收 | 各目标执行与 rustc 变参定义、完整 FnAbi 投影继续见项目审查计划 |
| 单函数编译的**变参调用点**（`forge-rustc` 逐函数后端 / `forge-object`） | 拿不到模块级签名表 ⇒ 调用点按**非变参**处理（未命名实参进寄存器）。整模块编译的入口（`JitCompiler::compile_module`、`FunctionCompiler::for_module`）没这个问题 | 需要时把模块签名表透到逐函数后端（rustc 的 `-C codegen-units` 下要额外通道） |
| riscv/arm64 的向量 by-value | 谱里没有向量寄存器组 ⇒ 走内存/byval（保守，不是错值） | A5/A6 |
| `callee_pop`（stdcall/thiscall 的 `ret N`） | 计划里算得出来（`AbiPlan::callee_pop_bytes`），**发射侧不消费**：本实现的传出参数区在**调用方帧内**（不是"push 上去"），被调方 `ret N` 会把调用方的 sp 抬高 N ⇒ 必须同时定"调用点契约"（调用方要知道 rsp 被抬高）才谈得上正确 | 待真有此 ABI 的宿主（且需要调用点侧契约） |
| 部分寄存器保存 | 内外帧的混合槽宽、对齐与精确保存已统一；旧的“全 volatile 是安全方向”说法错误，会破坏外部调用者。宽向量高位的独立破坏关系尚未验收 | 完善部分寄存器别名模型，增加跨编译器执行验证 |

### AArch64 大端：相同内存布局不保证相同返回约定

`Pair` 的两个 128 位向量在内存中连续，仍须区分源结构返回和 LLVM 的 `[2 x <4 x i32>]` 返回。在同一 LLVM 23.1.5
后端、相同实参 IR 和相同寄存器编号下，大端结构返回的接收方用 `ldp q3,q1` 装入返回值，数组返回用两条 `ld1 {vN.4s}`；
调用方观察返回的存储也相应不同。改变访存对齐与实参 `alignstack` 均未消除此差异；改变两侧返回载体的一致性即可在 QEMU 全系统
Linux 客体中使错误出现或消失。本例不能用于从指针位模式识别返回合同。不同 lane 及嵌套形状另有间接传参和隐藏结果问题。
显式入口的验证和适用条件见[验证指南](../guides/verification.md#aarch64-linux区分-hva-的-c-合同与固定-rustc-合同)。

## 加自己的约定

**第一步：写规则**（`rules.toml`）——从 `c` 继承，只写与父不同的字段：

```toml
name = "myconv"
parent = "c"
position = "by_class"
stack = { slot_bytes = 8, first_offset_slots = 1 }
classify = [
  { when = { kind = "float", size_le = 8 }, do = { direct = { pool = "float" } } },
  { when = { kind = "scalar", size_le = 8 }, do = { direct = { pool = "int" } } },
]
ret_classify = [
  { when = { kind = "scalar", size_le = 8 }, do = { direct = { pool = "ret_int" } } },
]
hidden = { sret = [{ input = { pool = "int" } }] }
callee_saved = { pools = ["cs_gpr"] }
```

**第二步：写绑定**（`binding.toml`）——`isa` = 目标谱的 `[meta].name`：

```toml
isa = "my_isa"
conv = "myconv"
[pools]
int = ["R1", "R2"]
float = ["F1", "F2"]
cs_gpr = ["R10"]
ret_int = ["R0"]
```

**第三步：注册并按需挂钩子**：

```rust
let mut reg = forge_abi::builtin::registry()?;     // 内置 + 内置绑定
reg.insert_rules_toml(include_str!("rules.toml"))?;
reg.insert_binding_toml(include_str!("binding.toml"))?;
let plan = reg.plan(&target, "myconv", &sig)?;
```

参考数据与"为什么这么绑"的说明在
[`crates/foundation/forge-abi/conventions/README.md`](../../crates/foundation/forge-abi/conventions/README.md)。

**端到端证据（v20 A8 起）**：`crates/backend/forge-codegen/src/runtime/jit.rs` 的
`test_jit_custom_convention_drives_argument_registers` 在**运行期**注册一份自定义约定
（参数走 `R8`/`R9`，返回 `RAX`），编译两个函数并 JIT 执行：`callee(20, 7)` 返回 13。
它同时断言实参落点是 `(GPR(8), 8)`/`(GPR(8), 9)`——**故意不是** C 的 `RCX`/`RDX`。

为什么这条最重要：内置四份约定恰好都是 C 家族，所以"某个寄存器被写死"在这四份身上看不出来
（旧实现真写过"第二个返回值 = 类内号 1 = RDX"）；换成一份自定义约定，写死就一定错值。
这就是"约定是使用者的数据、引擎不服务于个别指令集"的**可执行**证明。

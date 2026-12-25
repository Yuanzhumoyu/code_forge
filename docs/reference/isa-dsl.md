# ISA-DSL v23 — 语法规范（唯一 DSL 语法）

> 状态：[active]（2026-12-25 更新到 **v23**：在 v22 操作数内联声明基础上，完成字符串表达式谓词、
> 通用 `segments` 字节流编码、开放 `[reg.*]` 能力类、多标志组 `flags = { defs, uses }`、
> `@` 交换律 / `c:const` 常量捕获树模式与 `{expr}` 内联求值升级）。**这是 ISA 谱
> （`isa/*.toml`）的唯一现行规范**——写/改谱先看本文。
>
> | 想做什么 | 看哪里 |
> | --- | --- |
> | 30 分钟接入一个小 ISA | [`docs/guides/isa-dsl-tutorial.md`](../guides/isa-dsl-tutorial.md) |
> | 报错看不懂 / 常见修法 | [`docs/reference/isa-dsl-errors.md`](isa-dsl-errors.md) |
> | v12–v17 旧语法与 v18 删除总表 | [`docs/archive/isa-dsl-v12-v17.md`](../archive/isa-dsl-v12-v17.md) |
> | 为什么这样设计 / 逐节变更动机 | [`docs/archive/forge-dsl-v18-plan.md`](../archive/forge-dsl-v18-plan.md) |
>
> 实现自 v18 S7a 起拆成两个 crate：`forge-isa-dsl`（普通 lib = 编译器本体：模型/解析/
> 校验/诊断/代码生成/加载器）+ `forge-dsl`（薄 proc-macro：只解析 `isa_from_file!` 参数并调前者）。
> **命名说明**：生成器的 Rust 模块路径仍是 `dsl/`（`crates/frontend/forge-isa-dsl/src/dsl/`，
> 历史遗留命名，稳定不动）；`[meta].version` 是 ISA 自己的自由版本串，与 DSL 语法版本无关，
> 也不参与任何校验。
> **v11 语法层**（`encoding` 字符串 + `@原语`、紧凑 `fields` 串、`when` 谓词串、
> asm 隐式魔法名）已整体移除；更早的族/模板/别名写法同样无兼容层——
> 解析必然失败（`deny_unknown_fields`），迁移对照见归档文档。

## 目录

- [ISA-DSL v23 — 语法规范（唯一 DSL 语法）](#isa-dsl-v23--语法规范唯一-dsl-语法)
- [版本与现状（v23）](#版本与现状v23)
- [键总览（速查表）](#键总览速查表)
  - [帧展开契约](#帧展开契约)
- [单位速查表](#单位速查表)
- [快速开始](#快速开始)
  - [谱的书写约束：严格 TOML 1.0 子集](#谱的书写约束严格-toml-10-子集)
  - [宿主接入（**必须**：生成物由 build script 预生成）](#宿主接入必须生成物由-build-script-预生成)
- [`[meta]` — 元信息与寄存器组](#meta--元信息与寄存器组)
- [`[encoding]` — 指令宽度三态](#encoding--指令宽度三态)
- [宽度元数据（去「宽度写死」）](#宽度元数据去宽度写死)
  - [键与派生规则](#键与派生规则)
  - [指令字宽（`[encoding].bits` / 逐指令 `width`，**无白名单/上限**）](#指令字宽encodingbits--逐指令-width无白名单上限)
  - [生成的访问器](#生成的访问器)
  - [fail-closed 契约](#fail-closed-契约)
  - [`[machine.classes]` — 类型 → 类（ISA 数据，B2 接口通用化）](#machineclasses--类型--类isa-数据b2-接口通用化)
  - [最小示例](#最小示例)
- [`[conventions]` — ISA 约定](#conventions--isa-约定)
  - [`[enum.cond]` — 条件码表（三类表，三处用）](#enumcond--条件码表三类表三处用)
  - [`[asm.immfn.<名>]` — 立即数修饰（表头即修饰名）](#asmimmfn名--立即数修饰表头即修饰名)
  - [`[conventions.mem]` — 内存操作数的文本形态](#conventionsmem--内存操作数的文本形态)
- [写一条指令用哪几个键（决策树）](#写一条指令用哪几个键决策树)
- [紧凑字段声明](#紧凑字段声明)
- [操作数声明写进 `asm`（v22/v23）](#操作数声明写进-asmv22v23)
  - [lowering 占位符（v28 M1：数据化表达式）](#lowering-占位符v28-m1数据化表达式)
- [`[operand.<名字>]` — 操作数声明](#operand名字--操作数声明)
- [`[form.<名字>]` — 编码形式（可选预设）](#form名字--编码形式可选预设)
- [`[inst.<名字>]` — 指令](#inst名字--指令)
- [多文件组合（`include` / `[[override]]`）](#多文件组合include--override)
- [重定位表 `[asm.reloc.*]`](#重定位表-asmreloc)
- [`[asm.pseudo.<名>]` — 汇编器伪指令（表头即名字）](#asmpseudo名--汇编器伪指令表头即名字)
- [声明注释（`doc`，可选）](#声明注释doc可选)
- [`[family.<名>]` — 指令族（统一 ASM 模板宏）](#family名--指令族统一-asm-模板宏)
  - [参数与操作数各用一套边界](#参数与操作数各用一套边界)
  - [片段、类型和属性覆盖](#片段类型和属性覆盖)
  - [诊断与迁移](#诊断与迁移)
- [结构化谓词](#结构化谓词)
  - [`[pred.<名字>]` — 给谓词起名字](#pred名字--给谓词起名字)
- [`[[lower.<op>]]` — 指令选择与树模式](#lowerop--指令选择与树模式)
  - [固定物理片段的后期连续编码](#固定物理片段的后期连续编码)
  - [分支终结序列与 ABI 返回值交付](#分支终结序列与-abi-返回值交付)
  - [一条规则的形状：op + 条件 + 发射序列](#一条规则的形状op--条件--发射序列)
    - [树型多指令匹配（`match` 字符串）](#树型多指令匹配match-字符串)
- [花括号语法总表](#花括号语法总表)
- [`[machine]` — 机器事实](#machine--机器事实)
- [`[machine.frame]` — 帧布局](#machineframe--帧布局)
- [`[machine.text]` — 代码对齐与尾声标签](#machinetext--代码对齐与尾声标签)
- [`[machine.spill.<模板名>]` — 溢出模板](#machinespill模板名--溢出模板)
- [asm 模板](#asm-模板)
- [代码生成输出](#代码生成输出)
  - [生成代码依赖的运行面（generated-code runtime surface）](#生成代码依赖的运行面generated-code-runtime-surface)
  - [汇编器能力（`TargetAssembler::parse_insts`）](#汇编器能力targetassemblerparse_insts)
  - [解码器能力](#解码器能力)
  - [工具链：`forge-isa` CLI](#工具链forge-isa-cli)
  - [生成期自测（`__spec_tests`）](#生成期自测__spec_tests)
  - [谱内测试向量（`[[vectors]]`）](#谱内测试向量vectors)
  - [变体参数（`[meta].variants` / `only_variants`）](#变体参数metavariants--only_variants)
  - [静态体检（`forge-isa lint`）](#静态体检forge-isa-lint)
  - [字段值的按变体分派（`fields_variant`）](#字段值的按变体分派fields_variant)
- [已有 ISA 谱](#已有-isa-谱)

---

## 版本与现状（v23）

v23 是 v22 收口后的**语法净化与任意 ISA 通用性升级**（破坏性重写：不保留兼容层）。写谱时只需要记住这几条"唯一"：

| 唯一 | 本节 |
| --- | --- |
| `[family.<名>]`（共享 `asm` 宏 + `rows`）——指令族的唯一复用机制，`group` 必须显式声明 | [指令族](#family名--指令族统一-asm-模板宏) |
| 操作数声明**就地写在 `asm` 里**：`{名字:槽[:角色][@字段][#序号]}` 一次声明类型、角色与绑定 | [内联声明](#操作数声明写进-asmv22v23) |
| 谓词统一使用**字符串表达式**（`when = "rs1_width >= 32 && imm0 in -128..=127"`），移除 TOML 表式谓词 | [`[pred.<名字>]`](#pred名字--给谓词起名字) |
| 变长编码统一收口至 `segments = [...]` 通用段原语，指令约束支持 `clobbers`、`tied` 与 `flags = { defs, uses }` | [`[inst.<名字>]`](#inst名字--指令) |
| 树模式支持可交换 `@`、常量捕获 `c:const` 与模板内联常量表达式 `{1 << c}` | [`[[lower.<op>]]`](#lowerop--指令选择与树模式) |
| `[encoding]` 宽度三态：`fixed` / `mixed` / `prefix_scan` | [`[encoding]`](#encoding--指令宽度三态) |
| `[asm.reloc.<名>]` / `[asm.pseudo.<名>]` / `[asm.immfn.<名>]` / `[pred.<名字>]` | 各自小节 |
| `[enum.<表名>]`（条件码 / 位集合 / 命名立即数表）与 `[conventions.mem]`（数据表） | [`[enum.cond]`](#enumcond--条件码表三类表三处用)、[`[conventions]`](#conventions--isa-约定) |
| `include` + `[[override]]`（多文件组合） | [多文件组合](#多文件组合include--override) |
| `[[lower.<op>]]`（指令选择与树模式） | [指令选择](#lowerop--指令选择与树模式) |
| `[[vectors]]`（谱内测试向量）/ `[[override]]` | [测试向量](#谱内测试向量vectors) |
| 生成期自测 `__spec_tests` | [生成期自测](#生成期自测__spec_tests) |

谱还可以可选地声明它按哪一版写：`[meta].dsl = "v23"`（见 [`[meta]`](#meta--元信息与寄存器组)）——
声明不解锁任何旧写法，只让未知键的诊断带上"谱声明 vNN、现行 v23"的对照。

**v23 的关键承诺**（v18 起的那几条继续成立）：

1. **通用，不服务个别指令集**——生成器里不再有某个 ISA 的缺省（条件码表、前缀扫描、宽度类）：
   缺声明就 fail-closed 报错，而不是静默套别家形状；
2. **数据化**——条件码、重定位语义、伪指令、派生谓词、内存操作数文本、指令字宽都写在 TOML 里；
3. **作者面一致**——`asm` 里声明的名字同时是占位符名与生成的 `Inst` 字段名；位域名 / 语义角色名
   只做内部编码键；**声明与绑定只写一处**（模板本身）；
4. **一次列全的诊断** + 可点击的 `路径:行:列`（多文件谱指向真正写那一行的文件）；
5. **每条指令自动进回归网**（生成期自测），CLI 不接后端就能校验/查看展开结果/做规格 diff。

> 语法史（v12–v17 的删除/改名总表、v18–v21 的设计）都在 [`docs/archive/`](../archive/)。
> **本文只讲现行面**——看到 archive 里的旧键不要照抄。

## 键总览（速查表）

下表由 `forge-isa-dsl` 的 JSON Schema 表**生成**（`schema::markdown_table()`），并由
`crates/frontend/forge-isa-dsl/tests/schema_guard.rs` **逐字校验**：

- 表的每一行 ↔ schema（`[encoding].kind` 这类键的枚举值在 `forge-isa schema` 的
  输出里；本表列出**键**，不列取值域）；
- schema 的每一节 ↔ `dsl/model.rs` 的结构体 `pub` 字段（`#[serde(skip)]` 的内部字段
  除外，见守卫里的 `INTERNAL_FIELDS`）；
- 因此「模型改了忘了写 schema」「schema 写了模型不认的键」「文档没跟上」三类漂移都会
  让 `cargo test -p forge-isa-dsl --test schema_guard` 变红。

`†` = 编码键（`[form.<名字>]` 预设与 `[inst.<名字>]` **共用同一组**，指令逐键覆盖）。

<!-- BEGIN: schema-keys（由 tests/schema_guard.rs 校验，改 schema 时同步这一段）-->
| 节 | 必填 | 可选（`†` = 编码键，可直接写在指令/form 上） | 说明 |
| --- | --- | --- | --- |
| `<root>` | `meta` | `include` `override` `encoding` `reg` `conventions` `operand` `codec` `placeholder` `enum` `form` `inst` `family` `lower` `asm` `pred` `machine` `vectors` | ISA 谱根（`include`/`[[override]]` 为多文件组合键，由 loader 合并后才进模型） |
| `[meta]` | `name` | `version` `dsl` `variants` `variant_defaults` `endian` `mode` `case_insensitive_regs` `comment_char` `label_suffix` `mnemonic_case` `imm_prefix` `directive_prefix` `vector_tiers` | 元信息 + 文本约定（宽度只在 [reg.<名>] 表头里，见 [machine] 的类指针键） |
| `[encoding]` | `kind` | `bits` `widths` `max_len` `default_opsize` `bit_order` `inst_endian` `parcel_bits` `bundle_slots` | 指令宽度与位序：fixed \| mixed \| prefix_scan；支持 bit_order（lsb0/msb0）、inst_endian、parcel_bits 与 bundle_slots |
| `[reg.<name>]` | — | `names` `prefix` `base_index` `count` `alloc_count` `aliases` `storage` `views` `capabilities` `pair_of` | 寄存器组；组名的数字 = **位**宽（`gpr64` = 64 位）；aliases = { 别名 = 组内下标 } |
| `[reg.<name>.storage]` | `file` | `index` `offset` `write` | 物理资源文件、起始资源号、值位偏移与写入位区间；独立于编码号 |
| `[machine.stack]` | — | `slot` `align` | 栈槽单位/对齐（从 `[stack]` 迁入，**单位是位**，解析期 ÷8；固定保存义务由 machine.frame.saved 提供） |
| `[machine.classes]` | — | — | 类型 → 寄存器组名（或 "unsupported"）的显式映射（从 `[types]` 迁入）；键 = 类型名（允许额外键） |
| `[conventions.modrm]` | — | `reg_field` `rm_field` `force_disp_base` | ModRM 约定（表存在即启用）：reg/rm 位域名 + 强制位移的 base 寄存器号 |
| `[[conventions.prefix_scan]]` | — | `byte` `range` `effects` | 变长前缀扫描表（缺省为空）；效果清单 = `opsize<bits>` `marker` `addr<bits>` `rex` `rex2` |
| `[conventions.mem]` | `templates` | — | 内存操作数文本模板列表（第 0 条 = 渲染形态，其余解析专用备选；占位符 base/index/scale/disp/size） |
| `[enum.<表名>]` | — | `kind` | 命名取值表：kind = value（名字 = 值；带 `ir` 的那张是条件码表）\| bits（名字拼接、按位或）（键 = 条目名） |
| `[placeholder.<名字>]` | `expr` | — | 占位符表达式（v28 M1）：`{名字}` 在生成期求值，引用固定原语/函数 |
| `[codec.<名字>]` | `bits` `encode` `decode` | `guard` `decode_guard` `sample` | 声明式可逆操作数编解码器：以位运算表达式表达非线性立即数/掩码编码 |
| `[operand.<名字>]` | `kind` | `bits` `signed` `range` `unit` `value` `literal` `enum` `suffix` `symbol` `byte` `registers` `text` `size_words` `encode` `fields` `roles` `class` `cond_bank` `codec` | 操作数槽：kind = reg \| imm \| mem \| label \| cond |
| `[form.<名字>]` | — | `fields` `segments` `doc` | 编码形式：可选的键预设（指令可逐键覆盖）；**表头即形式名**（不写 `name`） |
| `[inst.<名字>]` | `asm` | `form` `opcode` `match` `fields` `segments` `when` `effect` `requires` `roles` `data_width` `word_size` `clobbers` `reloc` `label_sequence` `width` `only_variants` `fields_variant` `doc` `group` `tied` `flags` | 指令（**表头即指令名**，不写 `name`）：编码键可与 form 预设混用（指令优先）；width = 指令字长（位），data_width = 数据宽度（位，搬运族派生的唯一人写数据） |
| `[family.<名>]` | `asm` `rows` | `form` `opcode` `match` `fields` `segments` `when` `effect` `requires` `roles` `data_width` `word_size` `clobbers` `reloc` `label_sequence` `width` `only_variants` `fields_variant` `doc` `group` `tied` `flags` | 指令族：asm 是共享宏，rows 每行一条变体；${参数}、${参数=默认值} 与 ${inst.lower} 按行展开，其他公共属性直接声明，行内不覆盖 asm。 |
| `[asm.reloc.<名>]` | `semantics` `operand` | `addend` `via` `width` `fixup` `pc_relative` `page_bits` | 重定位（**表头即重定位名**）：地址或TLS位置语义；GOT槽的pc_relative显式选择寻址基准，普通相对地址的page_bits指定两端地址对齐粒度；operand绑定字段，via只投影已计算的数学值 |
| `label_sequence（内联子表）` | `insts` | `labels` | 条件分支的长形式；局部标签指向子指令边界，按完整布局单调松弛 |
| `[pred.<名字>]` | `expr` | — | 命名谓词（**表头即属性名**，不写 `name`） |
| `[asm.pseudo.<名>]` | `asm` `emit` | `only_variants` | 汇编器伪指令（**表头即名字**）：文本级多指令展开，分派按 `asm` 的前导字面，`{名字}` 就是 `emit` 用的参数 |
| `[asm.immfn.<名>]` | `texts` `expr` | — | 立即数修饰（**表头即修饰名**）：`texts` = 同一语义的等价写法列表（`{0}` 是内层表达式），`expr` = 值语义（`{0}` 是内层值） |
| `[lower.<名字>]` | `insts` | `match` `when` `vary` `dispatch` `temps` `priority` `only_variants` `fixed_sequence` | 选择层（**表头即名字、同名可多块**）。一块是哪一种按序判定：① 名字是终结 op（Jmp/Br/BrCmp/Switch/Unreachable/Invoke）⇒ 终结序列，接受 insts 与可选 when/priority（Jmp/Br 用 {true}/{false}/{target}；BrCmp 另用 {lhs}/{rhs}/{cc}/{cc_inv}；Br/BrCmp 的 when 属性：cond/rs1_width/rs2_width/cmp_width/iconst，按 priority 降、谓词叶子数降、声明序裁决，BrCmp 必须保留无 when 兜底；Ret 已删除，返回值由 ABI 计划与通用搬运交付）；② 写了 match ⇒ 树型匹配；③ 其余 ⇒ op 规则（名字就是 op 名） |
| `[machine]` | — | `fixed` `scratch` `link` `gpr` `fpr` `addr` `value_gpr` `value_fpr` `frame` `arg_place` `byref_bytes` `stack` `text` `classes` `spill` `int_widths` `int_widths_variant` `multiword_carry` `asm` | 机器事实：固定用途寄存器、溢出 scratch、链接寄存器、寄存器类、帧机制及指令能力；callee-saved 与栈对齐归 ABI 计划，固定 padding 已删除 |
| `[machine.asm.<类名>]` | `carrier` `spelling` | `max_bits` `registers` `modifiers` | 汇编寄存器约束：载体、文本视图、可分配子集及目标修饰符 |
| `[machine.frame]` | `sp` | `unwind` `call_push_bytes` `fp` `layout` `saved` `alloc_neg` `address_scratch` `address_add` `address_sub` `stack_probe` `stack_growth` `delay_slot` | 帧形状：栈指针/帧指针寄存器名 + 布局模式 + 帧指针保存槽 + 栈探测（唯一位置；`[abi.frame]` 已删除） |
| `[machine.frame.unwind]` | `return_register` `return_bytes` `cfa_offset` `registers` | `return_offset` | DWARF 入口规则；返回地址可位于寄存器或 CFA 相对栈槽 |
| `[machine.frame.unwind.registers.<类>]` | `columns` `register_bytes` | — | 具名寄存器到 DWARF 列号的映射及完整列宽；无需展开状态的寄存器可省略 |
| `[machine.frame.stack_probe]` | `threshold` `setup` | `inline` `call` | 完整下降深度超过 threshold 时先探测；inline 与 call 二选一。setup 物化具名寄存器、{symbol} 或含 {size} 的整数表达式；入口活值按物理位区间统一保存 |
| `[machine.frame.stack_probe.call]` | `symbol` `instruction` `inputs` `clobbers` `stack_align` `stack_residue` | — | 辅助函数的符号、调用指令、读写寄存器及调用前 SP 同余契约；不套用普通 C ABI，指令实际写入从元数据另行合并 |
| `[machine.text]` | — | `align_pad` `epilogue_label` `function_align` `loop_align` `align_fill` `align_budget` | 代码对齐填充与尾声标签（从 `[emit]` 迁入；序/尾声由生成器按约定生成，谱里不再写） |
| `[machine.spill.<模板名>]` | `class` `load` `store` | `base` `when` `offset_base` `bytes` `align` | 溢出/回填模板（表头 = 模板名，`class` = 它服务的寄存器类；`{N}` = 寄存器序号占位符；`offset_base` = `fp`/`sp` 偏移口径；`bytes` = 显式槽宽，覆盖类宽） |
| `roles 的条目（内联表）` | `role` | `class` | `roles = [ {{ role = …, class = … }}, … ]`：语义角色声明（生成器按角色查指令，取代旧的 `*_inst` 名指针）；无宽度语义的角色全 ISA 唯一，有宽度语义的按 (角色, 位宽) 唯一 |
| `[[vectors]]` | — | `asm` `bytes` `error` `partial` `comment` | 数据化测试向量：`{asm, bytes}` 正向 / `{asm, error}` 汇编错误 / `{bytes, error = "DECODE", partial}` 解码错误 / `{bytes}` 解码正向 |
| `enc / vex / evex / modrm（内联子表）` | — | `reg` `rm` | `modrm = { reg = <名\|整数>, rm = <名\|"[base]"> }` |
| `segments 的条目（内联表）` | `kind` | `fields` `bytes` `value` `width` `mode` `reg` `rm` `map` `pp` `w` `l` `b` `z` `disp_scale` | `segments = [ {{ kind = …, … }}, … ]`：指令流里的一段（段序即发射序）；`kind` 是闭集（prefix/escape/rex/opcode/opcode_reg/modrm/vex/evex/…），VEX/EVEX 段的头字段（map/pp/w/l/b/z/disp_scale）就写在这里 |
| `vex / evex（内联子表）` | — | `map` `pp` `w` `l` `b` `z` `disp_scale` | VEX/EVEX 结构键（map/pp/w/l + AVX-512 的 b/z/disp_scale） |
| `[[override]]` | `key` `value` | — | 多文件组合：显式覆盖被包含文件里的键（点分路径 + 新值；由 loader 消费） |
<!-- END: schema-keys -->

### 帧展开契约

`machine.frame.unwind` 声明函数入口的 CFA 和返回地址位置。
`cfa_offset` 为入口 SP 到 CFA 的有符号字节距离；`return_offset` 存在时，
返回地址位于 CFA 加该偏移的内存，缺省时仍在 `return_register` 指定的 DWARF 列中。
`return_bytes` 是返回地址寄存器的字节宽度，与宿主指针宽度无关。

`registers.<类>.columns` 用 `{ 寄存器名 = 列号 }` 声明 DWARF 列号，
不按物理编码或组顺序推算；`register_bytes` 为完整 DWARF 列的字节宽度。
相同物理寄存器的窄、宽视图可映射到同一列，生成器检查身份、宽度及列冲突。
不需要恢复的寄存器（例如常量零值）可以不声明列；SP/FP 必须声明，名字别名按身份解析。
后端随帧指令发射记录栈变化、保存和恢复，不需要公共层按 ISA 名称注册扫描器。
未声明此节时不生成 CFI；声明后遇到缺失的保存视图映射会明确报错。

当前 DWARF 输出只对完整保存的列生成内存恢复规则。部分保存的低位视图仍保留
精确宽度与地址在函数产物中，但 DWARF 将该列标为 unavailable，避免读取相邻槽。
这不影响 CFA 和返回地址恢复；部分向量列的调试展示能力仍待扩展。

## 单位速查表

宽度类键几乎全是**位**，少数是**字节**，而其中几个从名字看不出来。下表只列带单位的键，
由 `forge-isa-dsl` 的 `KEY_UNITS` / `INST_KEY_UNITS` 生成（`schema::markdown_units()`），
并由 `schema_guard.rs::docs_unit_table_matches_schema` **逐字校验**；同一份数据也写进了
schema 的键描述，编辑器悬停即可看到单位。加带单位的新键时两张表一起更新。

<!-- BEGIN: schema-units（由 tests/schema_guard.rs 校验，改 KEY_UNITS 时同步这一段）-->
| 键 | 单位 | 说明 |
| --- | --- | --- |
| `[meta].mode` | 位 | |
| `[meta].vector_tiers` | 字节 | 全谱唯一用**字节**的宽度档位键 |
| `[encoding].bits` | 位 | |
| `[encoding].widths` | 位 | 列表各元素 |
| `[encoding].max_len` | 字节 | prefix_scan 的最长指令 |
| `[encoding].default_opsize` | 位 | 生成代码里换算成字节 |
| `[encoding].parcel_bits` | 位 | 混合宽分片单元位宽（如 Thumb-2 为 16） |
| `[reg.<name>.storage].offset` | 位 | 值最低有效位的位置 |
| `[reg.<name>.storage].write` | 位 | 半开区间 |
| `[machine.stack].slot` | 位 | 解析期 ÷8 成字节 |
| `[machine.stack].align` | 位 | 解析期 ÷8 成字节 |
| `[codec.<名字>].bits` | 位 | 编解码器编码后的位宽 |
| `[operand.<名字>].bits` | 位 | |
| `[operand.<名字>].unit` | 字节 | 2 的幂；分支偏移的字节单位 |
| `[inst.<名字>].data_width` | 位 | 数据宽度 |
| `[inst.<名字>].word_size` | 位 | 降级重载的分派宽度 |
| `[inst.<名字>].width` | 位 | 指令字长 |
| `[family.<名>].data_width` | 位 | 数据宽度 |
| `[family.<名>].word_size` | 位 | 降级重载的分派宽度 |
| `[family.<名>].width` | 位 | 指令字长 |
| `[asm.reloc.<名>].width` | 字节 | 补丁宽度；指令上的 `width` 是位 |
| `[asm.reloc.<名>].page_bits` | 位 | 页粒度；0 = 字节基准 |
| `[machine].byref_bytes` | 字节 | |
| `[machine.asm.<类名>].max_bits` | 位 | |
| `[machine.frame].call_push_bytes` | 字节 | |
| `[machine.frame.unwind].return_bytes` | 字节 | 与宿主指针宽度无关 |
| `[machine.frame.unwind].cfa_offset` | 字节 | 有符号：入口 SP 到 CFA 的距离 |
| `[machine.frame.unwind.registers.<类>].register_bytes` | 字节 | |
| `[machine.frame.stack_probe].threshold` | 字节 | 下降深度；名字不带单位，别当位 |
| `[machine.frame.stack_probe.call].stack_align` | 字节 | 契约 SP % stack_align == stack_residue |
| `[machine.frame.stack_probe.call].stack_residue` | 字节 | |
| `[machine.spill.<模板名>].bytes` | 字节 | 显式槽宽，覆盖类宽 |
| `[machine.spill.<模板名>].align` | 字节 | 最低地址对齐；`[machine.stack].align` 是位 |
<!-- END: schema-units -->

## 快速开始

**发行后端**（生成在 `forge-codegen` 内部，`crate::` 即本 crate）：

```rust
// crates/backend/forge-codegen/src/arch/my_isa.rs
forge_dsl::isa_from_file!("isa/my_isa.toml");
pub use self::my_isa::*; // 模块名 = 文件 stem（小写、`-` → `_`）
```

**任意其它 crate / 测试**（生成物只依赖**运行时 crate**）：

```rust
// crates/backend/forge-codegen/tests/common/mod.rs（测试夹具示例）
forge_dsl::isa_from_file!("tests/isa/demo.toml", spec_tests = false);
```

最小可抄的**完整宿主** = `examples/isa-host-demo`（运行期只依赖 `forge-isa-runtime` +
build-dependency `forge-isa-dsl`，自带玩具谱与依赖面守卫；v19 V2 的 G1 实证）。

### 谱的书写约束：严格 TOML 1.0 子集

谱必须能被**严格 TOML 1.0** 解析器读出来。承载谱的 `toml` crate 是 **spec 1.1** 实现
（`toml-1.1.x+spec-1.1.0`），比 1.0 宽——"只在本仓库构建通过、编辑器与别的工具却报语法错"的
写法一律不写：

- **不允许多行内联表**：`{ … }` 必须在一行内闭合；跨行只允许出现在**数组**里
  （含内联表内部的数组）。映射类键（如 `[reg.<名>].aliases`）一律写成**子表**：

  ```toml
  [reg.gpr64.aliases]
  zero = 0
  ra = 1
  ```

  守卫：`crates/frontend/forge-isa-dsl/tests/schema_guard.rs::shipped_specs_are_strict_toml_1_0`
  （只钉这一条规则；扫描器口径由 `inline_table_scanner_is_not_a_liar` 自测钉住，假红为零）。

编辑器若报**未知键**（`Additional properties are not allowed (… was unexpected)`），先跑
`cargo test -p forge-isa-dsl --test schema_guard`：它钉住 `isa-dsl.schema.json` 与发射器**逐字相同**，
且三份发行谱里**每一个键**都在 schema 里。两边都绿 ⇒ 是编辑器侧的旧状态（重载窗口即可），
不是 schema 漏更新；真漏更新时那条守卫会直接红，重新生成用
`cargo run -p forge-isa -- schema --out isa-dsl.schema.json`。

### 宿主接入（**必须**：生成物由 build script 预生成）

生成物不是宏展开出来的，而是 `$OUT_DIR/forge_gen_<模块名>_<参数哈希>.rs` 这个**文件**，
`isa_from_file!` 只展开成一句 `include!(concat!(env!("OUT_DIR"), "/…"))`。原因见
`docs/guides/rust-analyzer-notes.md` §1（RA 只能在分析开始前加载那时已存在的文件；且
`TokenStream::to_string()` 在 proc 宏里与普通二进制里打印结果不同，因此只允许一个写者）。

宿主 crate 需要两处各三行：

```toml

# Cargo.toml

[build-dependencies]
forge-isa-dsl = { path = "../../frontend/forge-isa-dsl" }
```

```rust
// build.rs
fn main() {
    // 将 ISA 声明集中到独立文件；只跟踪声明和谱的全部 include 来源。
    // 也可传入声明目录，新增 .rs 文件会自动触发预生成。
    forge_isa_dsl::pregenerate_host(&["src/isa.rs"]).expect("ISA 预生成失败");
}
```

没接入时**编译期**就会明确报错（fail-closed，消息里给的是这两步），而不是悄悄让生成
模块变空——空模块会让下游几十个文件报 "unresolved import"，更难查。

`pregenerate_host` 的输入路径相对宿主包目录，可以混合文件与目录；目录递归收集
`.rs` 并跟踪新增或删除的文件。调用点应放在这些输入中，普通代码通过 `mod` 或
`include!` 引入。仓库测试使用 `tests/isa/declarations/`，每个测试仅引入自己的声明文件，
不把全部夹具编入每个测试。宏参数和谱路径只声明一次，没有中央架构名单。
不要将整个测试目录作为输入：Cargo 会把构建脚本失效传播给库和依赖它的包。
生成内容相同时保留原文件，内容变化时原子替换；生成物仍只由 build script 写入，
rust-analyzer 首次分析前就能加载。声明语法、参数或输入路径错误会在构建阶段报错。

**库内发行后端（v28 M2）**：`crates/backend/forge-codegen` 不再手写 `arch/*.rs`，而是由
[`isa/manifest.toml`](../../isa/manifest.toml) 驱动：每条 `[[isa]]` 给出
`name`/`module`/`spec`（可选 `parts`、`targets`、`alloc_shim`、`host_abi`、`runtime`），`build.rs` 预生成后写
`$OUT_DIR/arch_registry.rs`（模块 + 目标前缀表 + `ensure_all` + alloc shim 表）与
`$OUT_DIR/host_abi.rs`（宿主 ABI 参照工厂）。新增 ISA 只加谱 + 一条 manifest，
不改 `arch/mod.rs`、编译器适配器、`compile.rs` 或 JIT 核心；无需二次管线注册。

`host_abi` 的每项声明 `when`（Rust cfg 条件，不含外层 `cfg(...)`）与 `convention`。
可选 `rules`／`bindings` 是相对 workspace 根的 TOML 路径列表，在独立内置 ABI 数据上依序加载；
新增约定不需要修改内置约定表。条件由 rustc 的构建目标求值，可以声明 32 位、其他位宽、
端序或 ABI 环境；同一 ISA 同时命中多项会拒绝创建参照，不按声明顺序选择。
`HostAbi` 使用后端注册名，不要求与 Rust `target_arch` 相同。参照由
`TargetMachine::host_abi` 直接提供，装载器无需查另一份全局注册表。
外部 DSL 后端用宏参数 `host_abi = "crate::platform::reference"` 接线自己的工厂；
工厂签名为 `fn() -> Option<Arc<forge_isa_runtime::machine::host::HostAbi>>`，
路径相对生成模块解析，推荐使用 `crate::` 绝对路径。手写后端直接实现机器方法。
规则与 planner 必须独立于待验证的编译请求，构造机器时不应递归调用自己的参照工厂。
没有宿主声明仍可交叉编译、检查签名，但不授予本机调用能力。

默认 ABI 环境由 `TargetMachine::default_abi_target` 独立提供，签名为
`fn(&self) -> Option<forge_ir::TargetTriple>`；请求捕获一次，显式输入目标优先。
发行生成器复用 host_abi 的 cfg 条件，命中时返回运行库构建目标，不创建宿主 planner。
外部 DSL 后端使用 `default_abi_target = "crate::platform::compile_target"`，工厂为
`fn() -> Option<forge_ir::TargetTriple>`；没有宿主执行能力也可提供此工厂。
默认环境仅作用于抽象 ABI 名称解析，产物仍保留输入的 None；返回 None 则保留唯一别名语义。
完整目标仍须有绑定中的 forge-ir 映射，未知环境不得回退；自定义精确约定绑定优先。

每项 host_abi 的可选 `features` 指向相对 workspace 根的 Rust 探测文件；文件提供
`pub(super) fn detect() -> forge_isa_runtime::TargetFeatures`，只在该项 cfg 命中时编译。
缺省为空集，仅承认基线。探测须包含当前进程所需的 OS 状态支持，不得复制请求选项。
外部工厂调用 HostAbi::new 时同样显式提供独立能力集合；扩展名称与隐含关系由后端定义，
核心不增加特性名单。JIT 产物保留请求扩展作为保守执行前提，装载前检查事务内所有函数。
HostAbi::new 还必须接收 HostEnvironment；`native()` 接受运行库精确构建目标或未声明环境的 IR，
其余目标需后端策略明确接纳。该参照从 Cargo TARGET 捕获，不受构建机 HOST 或运行时环境变量影响。
每项 host_abi 可用 `environment` 指定相对 workspace 根的 Rust 文件，提供
`pub(super) fn environment() -> forge_isa_runtime::machine::host::HostEnvironment`；只在该 cfg 命中时编译。
文件可使用 `HostEnvironment::new` 捕获后端自有的稳定规则，支持别名或环境版本，不增加公共 ISA 名单。
省略此文件采用 native 策略；支持环境不替代实际 ABI、布局和 CPU 扩展检查。

栈探测由 `[machine.frame.stack_probe]` 声明：`threshold` 为无需探测的最大下降字节数，
`setup` 物化参数；`inline` 与嵌套 `call` 表二选一。内联程序可使用具名标签、分支、
只读内存指令和纯寄存器指令，不能写 SP 或调用；寄存器读取只承认 setup 初始化的值
和入口 SP。模板按汇编文本顺序绑定，编码槽的 `#0/#1` 重排不改变书写顺序。
入口活值按完整物理区间保存，临时保存须落在未探测预算内，完整深度包含外置保存和前缀。
x86 使用内联逐页读取并精确触及最终 SP，JIT 和对象输出共用同一序列，不需要平台探测符号。
内联与辅助调用的划分参考 [Cranelift v30.0.0 的 x64 栈探测实现](https://github.com/bytecodealliance/wasmtime/blob/v30.0.0/cranelift/codegen/src/isa/x64/abi.rs)；
这里的寄存器保存和 SP 契约由 ISA 声明决定，不沿用上游的固定寄存器假设。
辅助调用在 `[machine.frame.stack_probe.call]` 显式声明符号、指令、输入、破坏寄存器及
调用前 SP 同余条件；它是后端专用协议，其运行时对象交付由提供者负责。

可选 `runtime` 为相对 workspace 根的 Rust 实现文件，由生成器放进该后端的 `runtime` 模块。
文件提供 `fn symbols() -> Option<Arc<forge_isa_runtime::machine::runtime_symbols::RuntimeSymbols>>`；
实现自行根据构建平台选择可用地址，不支持的平台返回 None。它与 `host_abi` 独立，可提供
数据或专用调用协议的汇编入口；地址和依赖库／映射由不可变符号表一起保活。
外部 DSL 后端用 `runtime_symbols = "crate::platform::symbols"` 直接接线同签名工厂，
无需进入发行 manifest 或另设全局注册表；手写后端直接实现 `TargetMachine::runtime_symbols`。
工厂路径按生成模块解析，推荐 `crate::` 绝对路径。运行时符号表只校验结构，不推导执行权限。

**v19 V1b 起没有 `krate`**：生成物只依赖运行时 crate——`crate::…` 一律改写为
`forge_isa_runtime::…`、`forge_ir::…` 改写为 `forge_isa_runtime::ir::…`。因此承载谱的
crate 只需要依赖 `forge-isa-runtime`（+ build script 预生成），**不必**是 forge-codegen；
`parts` 含 `tm` 时可直接把机器交给编译请求；发行目录仅提供发现入口。运行面清单见
「生成代码依赖的运行面」一节。

**生成物文件的三条性质**（改生成管线前先看 `forge-isa-dsl/src/gen_file.rs` 模块头）：

1. 文件名 = **参数哈希**（谱路径、`spec_tests`/`name`/`parts`/`params`/`host_abi`/
   `default_abi_target`/`runtime_symbols`），与内容无关——
   同一调用点改谱后路径不变（RA/缓存才认得），同一份谱的不同变体落到**不同**文件；
2. 文件里带 `#[allow(warnings, clippy::all)]`：以前生成物是宏展开结果、rustc/clippy 一律
   不 lint 它；改成文件后必须显式恢复（否则实测多出 223 条风格类警告，`-D warnings`
   门禁直接红）；
3. 只有 build script 写它（单一写者），宏侧只读路径——两侧都写会互相覆盖并造成每轮重编。

`isa_from_file!` 的可选参数表：

| 参数 | 缺省 | 作用 |
| --- | --- | --- |
| `spec_tests = <bool>` | `true` | 是否生成 `#[cfg(test)] mod __spec_tests`（见「生成期自测」） |
| `name = "…"` | 文件 stem | 覆盖生成模块名（同一份谱展开多次时必须给，否则模块重名） |
| `parts = ["encode", …]` | 四块全开 | 只生成选中的部件：`encode`/`decode`/`asm`/`tm`（见下） |
| `params = { xlen = 32 }` | 空 | 选择谱声明的变体参数，参与生成物文件名哈希 |
| `host_abi = "crate::platform::reference"` | 无 | 为机器接线独立宿主 ABI 工厂；要求 `tm` 部件，参与文件名哈希 |
| `default_abi_target = "crate::platform::compile_target"` | 无 | 为机器接线默认 ABI 解析环境工厂；独立于执行参照，要求 `tm`，参与文件名哈希 |
| `runtime_symbols = "crate::platform::symbols"` | 无 | 为机器接线带资源所有者的运行时符号工厂；要求 `tm` 部件，参与文件名哈希 |

`parts` 用于**生成物减薄**：例如只要编解码器、不要 TargetMachine 集成层时写
`parts = ["encode", "decode"]`——`Inst` 枚举、`Reg` 枚举、寄存器名表与内存支撑是
任何部件的公共前提，恒定生成；`spec_tests` 要求 **encode/decode/asm 三块齐全**
（`tm` **不是**前提，v19 V2 起——`Parts::supports_spec_tests()` 是唯一判据；缺哪块
就编译期明确报错，而不是悄悄生成跑不过的测试）。
用例：`crates/frontend/forge-isa-dsl/tests/parts_selection.rs`（token 文本级断言）
与 `crates/backend/forge-codegen/tests/include_tests.rs`（同一份谱再展开一个
只有编码器的模块，真实编译并跑通）、`examples/isa-host-demo`（只有 encode/decode/asm
而开着自测的真实宿主）。

```rust
forge_dsl::isa_from_file!(
    "tests/isa/demo.toml",
    spec_tests = false,
    name = "demo_enc_only",
    parts = ["encode"]
);
```

`isa_from_file!` 生成 `pub mod <file_stem>` 自包含模块：`Reg` 物理寄存器枚举、
`Inst` 指令枚举、`encode` / `decode` / `disassemble` / `assemble` 自由函数，以及
TargetMachine 集成层（`TargetMachine` / `Encoder` / `Decoder` / `Disassembler` /
`Assembler` / `ABI` / `FrameLowering` / `Lowering` / `RegInfo` / `IsaInfo` /
`ensure_registered`）。生成代码仅依赖 std + **运行时 crate** `forge-isa-runtime`
（v19 V1b 起路径一律是 `forge_isa_runtime::…`，见「生成代码依赖的运行面」），
无 lalrpop / forge-asm 运行时。

**S1 起**：生成模块内嵌 `include_bytes!(<TOML 绝对路径>)`，rustc 把 TOML 当编译
依赖——改 `isa/*.toml` 直接触发重编译，**不再需要手动 `touch arch/<isa>.rs`**。
`FGE_DEBUG_GEN=1` 可 dump 生成代码到 `%TEMP%\forge_gen_*.rs`。
**S10d 起**（v18）这段模块代码住在 `$OUT_DIR/forge_gen_<模块名>_<参数哈希>.rs` 里，
由宿主 build script 写（见「宿主接入」；文件名稳定、内容变路径不变）。

## `[meta]` — 元信息与寄存器组

```toml
[meta]
name = "x86_64"          # Registry 注册名（ensure_registered 用它）
version = "13.0"             # 自由字符串：谱自己的版本号，与 DSL 语法版本无关
dsl = "v23"                  # 可选：按哪一版 ISA-DSL 写（缺省不写，见本节末）
endian = "little"            # 缺省 little
mode = 64                    # 缺省 64
case_insensitive_regs = true # 可选：寄存器解析大小写不敏感
mnemonic_case = "insensitive" # insensitive（缺省）/ sensitive
comment_char = "#"           # 行注释标记（1–4 个字符的**字符串**，缺省 "#"；A64 写 "//"）
label_suffix = ":"           # 标签定义后缀（缺省 ":"）
directive_prefix = "."       # 伪指令前缀（缺省 "."）
imm_prefix = "$"             # 可选：立即数前缀（x86 AT&T "$"、ARM "#"）

# ── 宽度元数据（v21 W1：**宽度只在 [reg.<名>] 表头里**）──
#
# 旧 `[meta].default_gpr_width` / `default_fpr_width` / `addr_width` /
# `value_gpr_width` / `value_fpr_width` 五个**字节**宽度键**已删除**：组名自己
# 承载宽度（`[reg.gpr64]` = 64 位），"哪个类是主类"由 `[machine]` 的**组名指针**
# 给出（见下），不再有第二处宽度声明。

vector_tiers = [16, 32, 64]  # 向量类字节档位（升序；缺省从显式向量视图派生）

# ── 寄存器类指针（`[machine]`；值是 `[reg.*]` 的组名）──

[machine]
gpr = "gpr64"                # 主 GPR 类（名字/索引锚点 + 整数值池）；缺省 = 最宽 GPR 组
fpr = "fpr128"               # 主 FPR 类（ABI/SSE 占位基准）；缺省 = 128 位组优先
addr = "gpr64"               # 地址/指针类；缺省 = gpr
value_gpr = "gpr64"          # 整数值池；缺省 = gpr
value_fpr = "fpr64"          # 浮点值池；缺省 = fpr64 组（f64 值池宽）

# ── 栈与帧（可选；缺省全部派生）──

[machine.stack]
slot = 64                    # 栈槽单位**位**（= 8 字节；alloca/聚合/spill 槽对齐）；缺省 = 地址类宽度
align = 128                  # 栈对齐**位**（= 16 字节）；缺省 = slot

[reg.gpr64]                   # 寄存器组（组名的数字 = **位**宽：gpr64 = 64 位；fpr128 = 128 位）
names = ["RAX", "RCX", "..."] # 显式名单；或 count + prefix 生成式声明
count = 16                    # 与 names 同时给出时必须等长
prefix = "XMM"                # 生成式：XMM0, XMM1, …
base_index = 4                # 物理编号偏移（如 gpr64h 高字节组）
alloc_count = 16              # **进分配池**的个数（缺省 = 全组；见下）
aliases = { a0 = 10, fp = 8 } # 别名表：`别名 = 组内下标`（可选）
```

**分配池 ≠ 寄存器文件（`alloc_count`）**：`names` 说"这台机器**能编码**哪些寄存器"，
`alloc_count` 说"后端**敢分配**哪些"。两者在 x86 上分了家：APX 让 GPR 文件有 32 个
（r16..r31 = EGPR，只有 REX2 能编码），但本后端不假设跑它的 CPU 支持 APX、ABI 也不认
它们——分配器一旦用了 r16+，JIT 产物在没有 APX 的机器上就是**非法指令**（实测
`STATUS_ILLEGAL_INSTRUCTION`）。于是 `[reg.gpr64]` 写 `names = [32 个]` +
`alloc_count = 16`：EGPR **能编码**（`mov r16d, eax` 这类写法成立，语料里的 APX 行
照编），但**不进分配池**。每组及其 `views` 共享本组的分配上限，
超过组大小报错；仅供显式编码的组使用 `alloc_count = 0`。
完整 ABI 名称目录独立保留全部声明组的视图与编码号，未进入分配池不等于名称不存在。

`views = ["gpr8", "gpr16"]` 声明无独立汇编名的值视图，其编码号和资源位置来自本组。
值类不能被多个来源重复声明；移除按主整数／浮点文件自动制造窄类和向量类的旧规则。
每个值类仍只能有一个编码组来源；多个相同类别与宽度的具名组尚需后续模型重构。

`storage = { file = "data", index = 0, offset = 8, write = [8, 24] }` 指定物理存储。
`file` 是目标自定义的不透明名字，`index` 随组内序号递增，与 `base_index` 编码号独立；
`offset` 为值最低有效位的位置，`write` 为写入影响的半开位区间，必须覆盖值区间及本组
全部 `views`。未写 `storage` 的组具有独立文件；未写 `write` 时仅写各视图自己的值区间。
分配器、ABI 破坏集、保存槽和 CFI 使用此拓扑，类别本身不决定共享存储。

**别名（`aliases`，v20 V9）**：真实汇编写法里的 ABI 名（riscv 的 `a0`/`s0`/`fp`…）与
我们反汇编输出的规范名（`x10`）是**两件事**——别名表就是这件事的唯一位置：

- **解析认别名**（`Reg::from_str`，与主名同样受 `[meta].case_insensitive_regs` 影响），
  **渲染只出主名**（反汇编 `X10`，不是 `A0`）；
- 与 `names` 的**位置无关**：`fp = 8, s0 = 8` 允许（同一寄存器多个别名），不必与主名对齐；

- 校验（`validate_regs`）：下标必须在组内、别名非空、不得与本组主名撞车、
  **跨组也不得重名**（重名会让 `Reg::from_str` 的 match 静默按声明序取第一个）。

指令字宽**不再**写在 `[meta]`——它是独立的 `[encoding]` 段（见下节）。

寄存器物理编号 = **组内索引**（`Reg::to_index()`），这是 现行与 v11
（`16+i` 浮点索引，产生非规范字节）的根本区别。`[reg.*]` 的**组名编码宽度**
（`gpr64`/`fpr32`/`vec64`/`kreg64` —— 数字是**位**），`RegClass` 四族
GPR/FPR/VEC/KReg 各带**位**宽（字节口径用 `bytes()` 派生）。

**语法版本声明（`dsl`，可选）**：谱可以声明它按哪一版 ISA-DSL 写，取值是 `v` + 版本号
（现行 `v23`）。不写不报错、不做任何推断；写了只改变诊断：

- 声明得比本工具链**新**（`dsl = "v23"`）⇒ 校验期报 `DSL-META`：谱可能用了这里还不认识的
  语法——升级工具链，或把谱改回现行语法；
- 声明得**旧**（`dsl = "v18"`）⇒ 合法，只要写法仍是现行语法就照常工作；一旦遇到未知键，
  该诊断追加"谱声明 dsl = \"v18\"，本工具链现行 v23"的对照（迁移对照见本页的
  [版本与现状](#版本与现状v23) 与 `CHANGELOG.md`）。

失败仍然是 fail-closed——声明不解锁任何旧写法，只是让消息说清"这多半是那一版的键"。

## `[encoding]` — 指令宽度三态

v18 把"一个 ISA 一个字长"的假设拆成**三态**，四个宽度散键从 `[meta]` 收敛到
独立段：模型决定**编码、解码、能力集**三条路径，而不是几个互斥布尔：

```toml
[encoding]
kind = "fixed"          # fixed | mixed | prefix_scan（必填）
bits = 32               # fixed：字长（位，任意 ≥ 1）

# ── kind = "mixed"（短编码与长编码共存，如 RVC/Thumb）──

# bits = 16             # 可选：逐指令 width 缺省时用它

# widths = [16, 32]     # 必填：允许的字长集（位；不得重复）

# ── kind = "prefix_scan"（x86：长度由前缀链决定）──

# max_len = 15          # 可选：最长指令字节数（缺省 15）

default_opsize = 32     # 可选：无显式 opsize 语义的 form 在 decode 时的
                        # `__opsize` 初值（**位**；生成代码里是字节）
```

| `kind` | 字长来源 | 编码 | 解码 | 能力集（`IsaCapabilities`） |
| --- | --- | --- | --- | --- |
| `fixed` | `bits`（全 ISA 一个） | 位域 → 字节数组 | 单棵位级 trie | `variable_length = false`，`fixed_inst_size` = `min_inst_len` = `max_inst_len` = `bits/8` |
| `mixed` | 逐指令 `width`（缺省 `bits`） | 按该指令字长发字节 | 按 `widths` **升序**分组，每组一棵 trie，"首个完整匹配即停" | `variable_length = true`，`fixed_inst_size = 0`，min/max = 最窄/最宽字长 |
| `prefix_scan` | 前缀链（逐指令变长） | `codegen/vlen.rs`（ModRM/REX/VEX…） | 变长切片 + 前缀扫描 | `variable_length = true`，`min_inst_len = 1`，`max_inst_len = max_len` |

- **逐指令 `width`**（`[inst.<名字>]` 与 `[family.<名>]` 的行；**位**）：
  `mixed` 下必填（或用 `[encoding].bits` 作缺省）、`fixed` 下允许显式重复 `bits`
  （自解释）但写别的值报错、`prefix_scan` 下不得写。
- **三态的键结构性互斥**：`fixed` 写 `widths`/`max_len`、`prefix_scan` 写 `bits`、
  `mixed` 写 `max_len` 都在校验期报错——"声明了却不生效"不会溜到生成期。
- **`mixed` 的分组判别位**由 ISA 自己保证：短编码与长编码必须在低位互斥
  （如 `[1:0] = 00` vs `11`，RVC/Thumb 同构），否则"首个匹配即停"会把长指令
  误判成短指令。夹具 `demo_mixed16_32.toml` 用低 2 位判别。
- **`decode_partial`**（部分匹配偏移，供 `DecodeError::InvalidBytes(n)`）：
  `fixed` = 短于字长 → `Err(len)`；`mixed` = 短于**最短**字长 → `Err(len)`，
  否则 `0`（完整长度但无匹配 = 非法字节流，不是截断）。
- **label/global fixup 宽度**：`fixed`/`mixed` = **该指令**字长；
  `prefix_scan` = 声明的立即数字节数。RelocPatcher 只编码共享运行时算出的值，
  位段、缩放和端序来自谱面，addend 只计算一次。绝对局部标签延迟到最终布局解析。
- **省略整个 `[encoding]`** = 缺省 `kind = "fixed"` 且不给 `bits` 的骨架文档：
  解析与校验通过，生成期在 `inst_bytes()` 处报"bits 缺失"——省略整段
  **不会**被静默当成定宽 32。此时逐指令 `width` 也不能替代 `bits`（报错）。

用例：`crates/backend/forge-codegen/tests/demo_mixed16_32_tests.rs`
（`kind = "mixed"` 的黄金字节、按宽度分组的解码、编解码往返、截断阈值、能力集）。

## 宽度元数据（去「宽度写死」）

寄存器分配类、物理存储和别名从后端声明派生，窄架构使用同一契约。
部分旧值池访问器仍有默认类，不能据此推断物理寄存器存在。历史问题包括：
历史实现在这种 ISA 上会"生成成功但语义错误"——主 GPR 组锚定
`GPR(64).or(GPR(32))` 取不到组 ⇒ 名字表为空 ⇒ `sp`/`fp`/`scratch`/`callee_saved`
与物理 clobber **静默丢弃**，或落回 `from_index(0, GPR64)` 构造一个该 ISA
根本不存在的类。

### 键与派生规则

优先级统一为 **显式键 > 派生 > 显式报错**（绝不静默兜底）：

| 键 | 单位 | 缺省派生 | 用途 |
| --- | --- | --- | --- |
| `[machine].gpr` | 组名 | 最宽已声明 GPR 组 | 主 GPR 类；GPR 名字/索引解析锚点 |
| `[machine].fpr` | 组名 | 128 位组优先，其次最宽 | 主 FPR 类（ABI/SSE 占位基准） |
| `[machine].addr` | 组名 | `gpr` | 地址类：MemRef base/index、`lea`、sp/fp、帧地址 |
| `[machine].value_gpr` | 组名 | `gpr` | 宿主整数值池（值 XReg / 零值 / 临时 vreg） |
| `[machine].value_fpr` | 组名或 views 类名 | 主 FPR 类 | 宿主浮点值池；独立于编码组宽度 |
| `[machine.stack].slot` | **位**（解析期 ÷8） | 地址类的**位**宽 | ABI 栈槽单位、alloca/聚合拆分、spill 槽对齐 |
| `[machine.stack].align` | **位**（解析期 ÷8） | `slot` | 栈对齐（prologue 帧分配对齐；x86 = 128 位 = 16 字节） |
| `[meta].vector_tiers` | 字节（升序） | 声明的向量组及 views | 向量类档位（`reg_class_for` 取最小 ≥ 请求值） |
| `[encoding].default_opsize` | **位** | 无（decode 初始化 4 字节 = 32 位） | 生成代码里 `__opsize`（**字节**）的缺省；1 字节寄存器 ISA 写 `8` |
| `[machine.frame].saved` | 物理寄存器名列表 | 空 | 序言固定保存义务，按栈顶向下排列；槽容量、对齐由物理视图与模板计算 |
| `[machine].byref_bytes` | 字节 | — | 向量 by-value 阈值（超过则 by-ref 传参），同时是收参侧 by-value 判定 |

**组名就是宽度**（v21 W1）：`[reg.gpr64]` = 64 位、`[reg.fpr128]` = 128 位、
`[reg.kreg64]` = 64 位掩码；`RegClass` 的 payload 也统一为**位**，字节口径一律由
`bytes()` 派生。`[machine]` 的组选择键不重复写宽度；`value_fpr` 还可引用显式
`views` 类。指向未声明来源或非法类名会在校验时点名。
`vector_tiers` 必须严格升序且非 0。

### 指令字宽（`[encoding].bits` / 逐指令 `width`，**无白名单/上限**）

定宽 ISA 的指令字宽是 ISA 数据，可写**任意 ≥ 1 位**（不只是 32）：

- 存储字节数 = `ceil(位 / 8)`（100 位 → 13 字节；12 位 → 2 字节）；

- 生成代码把字表示为**字节数组**（`[u8; n]`，LE 位序：bit 0 = 第 0 字节 LSB），
  位域读写走生成的 `__place` / `__bits` 助手，因此字长**不受 u64/u128 限制**，
  位域可以落在机器字之外（如 bit 92..100）、跨字节或非字节对齐；
- **大端 ISA**（`[meta].endian = "big"`）的内存序 = 该字节数组反转；

- `kind = "prefix_scan"` 是唯一的"无固定字长"形态（`bits` 与它互斥）；
  `mixed` 逐指令取 `width`，每一条指令的字长同样可以任意；
- 定宽/混合 label/global fixup 的 `RelocKind` 宽度 = **该指令**字长的字节数
  （历史实现写死 4）；
- 非 8 倍数位宽时，末字节的**填充位必须为 0**——各 arm 的"补集零 guard"按字节
  生成，填充位置 1 的字不匹配任何指令（`None`，不静默按低位解码）。

唯一与字长无关的边界：**单个位域 ≤ 64 位**（位域值承载在 u64 常量键与 `i64`
操作数上；> 64 位的单域需要一个更宽的值表示，会明确报错）。一个字里可以有任意
多个 ≤ 64 位的域，因此 100/128/4096 位的字都能表达。

夹具（`crates/backend/forge-codegen/tests/isa/`，均由
`tests/common/mod.rs` 用 `isa_from_file!` 宿住）：`demo_inst8.toml`
（8 位字，含字内 label 域 + `RelocPatcher`）、`demo_inst12.toml`（12 位字，
非 8 倍数 + 填充位拒绝）、`demo_inst100.toml`（100 位字：超机器字 +
位域在 bit 92..100）。用例分别在 `tests/demo_inst{8,12,100}_tests.rs`。

### 生成的访问器

- 生成模块常量：`__DEFAULT_GPR_CLASS` / `__DEFAULT_FPR_CLASS` / `__ADDR_CLASS` /
  `__VALUE_GPR_CLASS` / `__VALUE_FPR_CLASS` / `__SLOT_BYTES` /
  `__VECTOR_TIERS`（生成期代码用它们，不写类字面量）。
- 宿主 `TargetRegInfo`：`default_gpr_class` / `default_fpr_class` /
  `addr_class` / `value_gpr_class` / `value_fpr_class` / `slot_bytes` /
  `vector_tiers` / `class_for_type`。DSL 生成的 `RegInfo` 全部覆写；
  向量档位缺省为空，不从浮点组存在性推断向量能力；旧标量默认类接口仍待收敛。

### fail-closed 契约

1. **名字解析**：`[machine].fixed/scratch/link`、
   `[machine.frame].sp/fp`、
   `[machine.spill.*].base`、`[inst.<名字>].clobbers` 里的物理名必须能在某个
   已声明 `[reg.*]` 组内解析——否则生成期报错（历史实现 `filter_map` 静默丢弃：
   scratch/callee_saved 缺失 ⇒ regalloc 会分配被占用寄存器）。
   scratch 从全部寄存器组解析为 `PReg { num, class }`，各文件分别声明；
   整数、浮点和向量只可借用同文件的别名视图，没有对应 scratch 时明确拒绝。
   不会用某个 GPR 的编号自动保留或覆写同号 FPR，整数收参也不依赖列表首项。
2. **帧寄存器**：声明了 `[machine.frame]` 却没有可解析的 `sp`（或 `fp`）→ 报错；
   完全未声明的纯寄存器夹具保留"索引 0 占位"（类 = 主 GPR 类，
   不再是 x86 的 `GPR64`）。
3. **spill 基址**：`[machine.spill.*]` 模板未写 `base` 且无 `[machine.frame].fp` → 报错
   （历史实现回退字面量 `"RBP"`）。
4. **值池门**：函数里出现的每个值类型都必须被 `class_for_type` 承载，否则
   **编译期** `Unsupported`（点名类型与值池宽度）。判据 = **值池宽度 + 寄存器
   文件存在性**：整数族要求类宽 ≤ `value_gpr_width`（1 字节 ISA 上写 `i64`/
   指针即被拒）；浮点要求声明浮点值池；向量独立按声明的 `vector_tiers` 选择
   最小足够档位，超过最大档位拒绝。向量文件不要求存在浮点文件。
   **`[machine.classes]` 显式条目优先于以上全部规则**
   （软浮点 / 非常规宽度 / 1 字节地址都靠它）。被 DCE 墓碑化的值
   （`TypeId::VOID`，不承载寄存器）跳过。**不**按 8 字节池生成不存在的类。
5. **向量 by-value/by-ref**：超过 `[machine].byref_bytes` 的
   向量按引用传参；按值收参判定用同一阈值（不再写死 `VEC(128)`）。

### `[machine.classes]` — 类型 → 类（ISA 数据，B2 接口通用化）

值池门与 lowering 的"类型 → 寄存器类"推导**可以被 ISA 覆盖**——"非常规映射"是
数据，不是宿主代码：

```toml
[machine.classes]
f64 = "gpr64"        # 软浮点：没有 FPR 组的 ISA 也能声明 f64 走 GPR
ptr = "gpr8"        # 1 字节地址的 ISA（ptr 的健全性按 [meta].addr_width 判）
i64 = "unsupported" # 显式拒绝（等价于通用门拒绝，但写出来更清楚）
```

- 语义：**显式条目优先**于通用规则（族 + 值池宽 + 浮点文件存在性），未列出的类型
  走通用规则。`class_for_type`（编译入口的门）与 `type_map()`（lowering 的
  `reg_class_for`）读**同一份**数据，避免"门放行、lowering 按别的类分配"。
- 校验：类型名必须是 `bool/i8/i16/i32/i64/i128/f16/f32/f64/f128/ptr/v64/v128/
  v256/void`；目标必须已声明；类宽 ≥ 类型字节宽（`ptr` 按 `addr_width`，
  否则报"会静默截断"）；`void` 只能写 `"unsupported"`。
- 用例：`crates/backend/forge-codegen/tests/isa/demo8.toml`（`ptr = "gpr8"`）、
  `demo.toml`（`f32/f64 = "gpr64"` 软浮点演示）。

### 最小示例

`crates/backend/forge-codegen/tests/isa/demo8.toml`（**唯一 `[reg.gpr8]` 组**，`addr_width`/
`value_gpr_width` = 1、`[machine.stack] slot/align` = 8 位、`[encoding] default_opsize = 8`）是这条路径的
回归夹具：`tests/demo8_tests.rs` 断言元数据派生（`GPR(8)`、1 字节槽、
sp/fp/scratch 名字解析成功、`allocatable = A0..A3`）、值池门（`i8` 可承载；
`i16/i32/i64/ptr` 与 `f32/f64/v64/v128/v256` 全部 `None`）、编码布局、
汇编→编码→解码→反汇编往返，以及宿主编译 i8 函数（机器码反汇编为
`mov A3, A0` / `mov A2, A1` / `add A1, A3, A2` / `mov A0, A1` / `ret`）、
O1 开启后（含墓碑值）仍可编译、`i64` 的编译期拒绝。

> 指令字宽是**另一条轴**，且**没有白名单/上限**——见下节「指令字宽」。
>
> 间接 ABI 对象与结果缓冲已统一使用普通 IR 地址和访存；旧 `frame_addr` 角色、
> 向量临时槽和 byref/sret 专用发射路径已删除。新后端无需另行声明这些能力标签。

## `[conventions]` — ISA 约定

一次声明、指令引用，避免逐指令写位域。

```toml
# v21 W2：字段**就地声明在 form 里**（`[form.<名字>].fields`），不再有 [conventions.bitfields]
#   "rd[11:7]"                          连续位域（值低位对齐词低位）
#   "imm_b:i13[12:1->31,30:25,11:8,7]"     散射（值位段 -> 词位块，按值低位→高位）

[conventions.modrm]            # 表存在即启用 ModRM 语义
reg_field = "modrm_reg"        # （定宽 ISA；变长 x86 直接用 ModRM 字节）
rm_field = "modrm_rm"
force_disp_base = [5, 13]      # mod=00+rm=101 是 RIP-rel，须强制位移

# 可选：变长前缀扫描表；未声明表示空表
[[conventions.prefix_scan]]
byte = 0x66
effects = ["opsize16"]
[[conventions.prefix_scan]]
byte = 0x67
effects = ["addr32"]           # 地址尺寸覆盖：该前缀把地址换成 32 位（4 字节地址类）

[conventions.mem]              # 可选：内存操作数的文本模板列表（见下节；缺省 = x86 `[...]`）
templates = ["[{base}+{index}*{scale}+{disp}]"]  # 第 0 条 = 渲染形态

# `[conventions]` 只收上面三个子键。条件码表不在这里——它是顶层的**命名取值表**
# （`[enum.<表名>]`，见下节）。旧写法 `[conventions.cond]` / `[conventions.bitsets.<表>]` /
# `[conventions.imm_names.<表>]` 自 v21 W3b 起一律报未知键。

[enum.cond]                    # 整数条件的条件码表（约定名 cond，同类只此一张）；不写 = 没有条件码
o   = { code = 0 }             # 纯汇编名（不映射 IR 条件）：o/no/s/ns/p/pe/np/po 等
b   = { code = 2, ir = "ult" } # 汇编名 + 它实现的 IR 条件
c   = { code = 2 }             # 同码别名（反汇编取同码里字母序最小的名字 → "b"）
e   = { code = 4, ir = "eq" }
z   = { code = 4 }
eq  = 4                        # 简写 = { code = 4 }，且 ir 取键名（键名恰是 IR 条件名时）
```

**地址尺寸覆盖**（`effects = ["addr32"]` / `["addr16"]`）：内存的 base/index 寄存器宽度
≠ `[meta].addr_width` 时（x86 在 64 位模式下写 `[eax]`），**编码器自动发**这条前缀，
**解码器看到它就把 base/index 建成覆盖宽度的地址类**（`[eax]` 与 `[rax]` 是不同地址，
不能都建成 64 位）。一个 ISA 只支持一个覆盖宽度（声明两个不同宽度报错），且覆盖宽度
必须指向本谱已声明的寄存器组。内存 base/index 必须是**地址类**寄存器（`gpr64` 或覆盖类）：
`[al]`、`[xmm0]` 不能编码。覆盖能力是谱自己声明的数据，没有内置扫描集。

**效果清单**（`effects` 里的名字；取值域的唯一来源是 `dsl/model.rs::PrefixEffect` 枚举，
schema/诊断/生成器共用它，不另抄名单）：

| 效果 | 含义 |
| --- | --- |
| `opsize<位宽>` | 操作数尺寸覆盖，位宽是 8 的正整数倍；如 `opsize16`、`opsize24`。发射字节从声明查得 |
| `marker` | 指令选择标记，具体含义由各指令的前缀与语义表达。x86 的 LOCK/REP 使用此效果 |
| `addr<位宽>` | 地址尺寸覆盖（x86 `0x67`）：地址换成该位宽 —— `addr32`/`addr16` 是**同一支效果的两个参数**（8 的正整数倍；位宽要有对应的 GPR 组） |
| `rex` | 对齐的 16 字节范围，低四位为 W/R/X/B；如 x86 的 `0x40..=0x4F`。高四位来自声明 |
| `rex2` | APX 的 REX2（`0xD5` + 1 字节 payload）：**吃两个字节**，5 位寄存器字段（R4/X4/B4）+ `M0` 映射位（**取代 `0F` 字节**） |

2026-11-08：删除 `lock`／`repe`／`repne` 效果名，不提供兼容别名。前缀扫描、发射和
候选匹配共用声明，核心不再按 66/F0/F2/F3/D5 匹配字节。`prefix = "0"` 排除选择标记
及尺寸前缀，地址覆盖和寄存器扩展独立；未进扫描表的显式前缀按实际顺序逐字节匹配。
ModRM、opcode_reg、VEX/EVEX 都遵循相同前缀匹配。截断的多字节前缀不会消费缺失载荷，
`decode_partial` 的偏移不超过输入长度。范围 `a..b` 是半开区间，`a..=b` 是闭区间；
条目不允许字节重叠、重复效果、多个状态修改效果或同一效果有歧义发射字节。
这仍是 REX/VEX 等格式协议的声明化，并不表示任意寄存器扩展位布局已支持。

**REX2 什么时候发**：编码器看到任一 GPR 字段的编码值 ≥ 16 就改发声明的 REX2 字节，
未声明而实际需要时拒绝编码；物理编号与条目数不决定扩展位。第 4 位进 payload 的 R4/X4/B4；`M0` 由
指令的映射决定（`escape = [0x0F]` ⇒ 1，否则 0），因此**走 REX2 时不再发 `0F` 字节**。
解码侧对称：`M0=1` 时解码入口先补一个**虚拟 `0F`** 再走原来的派发树（返回的消费长度
减掉那一字节）——整棵派发树不用为 REX2 写第二份。两条 fail-closed：① **VEX/EVEX 与
0F38/0F3A** 表达不了 EGPR（本实现里它们的 GPR 字段只有 4 位）——寄存器槽装得下 EGPR 的
谱在**生成期**报错，内存**地址**是 EGPR 的在**编码期**报错（地址来自共享的地址类，不能
要求每条 VEX 指令换一个窄组）；② 高编号寄存器视图按同一能力封顶（编不出来就取到 15）。

> **S1 删除**：`[conventions.rex]`（`w_opsize`）与 `[conventions.opsize_prefix]`
> 已移除——它们 codegen 从不读取，66 前缀与 REX.W 在 `vlen.rs` 里按 `__opsize`
> 硬编码。写这两个表现在直接 `deny_unknown_fields` 报错。

### `[enum.cond]` — 条件码表（三类表，三处用）

条件码表是**命名取值表**（`[enum.<表名>]`）里带 `ir` 的那几张，不是 `[conventions]` 的子节；
整数表约定叫 `[enum.cond]`，浮点与标志位两张另起名字（见本节末）。

| 用途 | 怎么用 |
| --- | --- |
| **汇编** | `kind = "cond"` 的槽按**键名**（大小写不敏感）解析 |
| **反汇编** | 编码 → 该编码里**字母序最小**的名字（`b`/`c`/`nae` 同码 → 渲染 `b`） |
| **lowering `{cc}`** | 当前 IR 条件 → 本 ISA 编码，按条目的 `ir` 字段查（不是按名猜） |

- 键 = **本 ISA 汇编/反汇编可见的条件名**（`e`/`z`/`b`/…）；`code` ∈ `0..=15`
  （进 `cond` 槽 / opcode 低 4 位）。
- `ir` = 该名实现哪个 **IR 整数条件**（`eq` / `ne` / `slt` / `sle` / `sgt` / `sge` /
  `ult` / `ule` / `ugt` / `uge`）。省略时：键名恰是 IR 条件名 ⇒ 取键名，否则是
  **纯汇编别名**（不映射 IR）。
- **用到 `{cc}` 的 ISA 必须把 10 个 IR 条件映射全**——缺哪个编译期就点名哪个
  （运行期会静默退化成 0 = 溢出条件，是最难查的一类错）。`cond` 槽则需要表存在。
- v18 S3b 起**不再有 x86 缺省表**：不声明就没有条件码能力，用到即报错。
- v21 W6+：**条件码表固定三类**——整数条件一张（约定名 `[enum.cond]`）、浮点谓词一张
  （如 `[enum.fcond]`，条目写 `ir = "oeq"` / `"uno"` / `"ord"` …）、**标志位条件**一张
  （如 `[enum.flagcond]`，条目写 `ir = "o"` / `"c"` / `"s"` …）；**同类只能一张**，多了报错。
  `cond` 槽用 `cond_bank = "int" | "float" | "flag"`（缺省 `int`）选表 ⇒ **生成的字段类型随之定**：
  整数表 ⇒ `forge_ir::IntCC`，浮点表 ⇒ `forge_ir::FloatCC`，标志位表 ⇒ **生成物自己的 `FlagCC`**
  （**不是** IR 类型：见下）。
  表归哪一类由表的**内容**判定（只看各枚举**独有**的助记符；`ugt`/`uge`/`ult`/`ule` 在整数与
  浮点两边同名，不参与），多类混装 ⇒ **明确报错**（不猜）。
  为什么需要标志位这一银行，而且**为什么它不在 IR 里**：溢出/进位/符号/奇偶是**机器标志位**
  语义，`IntCC`/`FloatCC` 是**值的比较谓词** —— 两者相差很大，而且 **IR 层根本用不到标志
  条件**（IR 不产生"读 OF"这类操作）。所以 `FlagCC` **由 DSL 生成**（谱里的标志位表用
  `ir = "…"` 指到规范助记符，生成物里得到一个本 ISA 自己的枚举），只活在 lowering 与生成物里；
  x86 的 `seto`/`setc`/`sets` 与 arm64 的 `b.vs`/`b.mi`/`cself …` 这类 lowering 正是它的用武之地。
  规范助记符共 **10** 个：`o`/`no`/`c`/`nc`/`s`/`ns`/`p`/`np` **+ `al`/`nv`**（恒真/恒假 ——
  条件码空间里的退化成员，A64 的 16 个条件各占一个码 ⇒ 也**要能表达**，不能因为"整数比较
  形态用不到"就漏掉）。
  机器码只在**编码 / 解码 / 汇编文本**三个边界出现（生成的 `CondEnc` trait + `intcc_of` /
  `floatcc_of` / `flagcc_of`）；表里没有 `ir` 对应的码 **表达不了** ⇒ 汇编解析与解码对它
  fail-closed（定宽 ISA 写进**候选自己的条件**里，不能连坐同组的兄弟候选）。

**两种"条件出现在语法里"的写法**（都用这张表，不需要第二处声明）：

```toml

# 1) 条件当**操作数**：槽 kind = "cond"，汇编/反汇编按名解析与渲染

[inst.CSELX]
asm = "csel {dst:r64:out}, {src:r64}, {src2:r64}, {cc:cond4}"   # cond4 槽 kind = "cond"

# 2) 条件在**助记符里**（A64 `b.eq`）：条件码做成固定字段，助记符用行键插值

[family.BCOND]
form = "BCF"
opcode = 0x54
asm = "b.${cname} {target:off19}"
rows = [
  { inst = "B_EQ", cname = "eq", match = { bcond = 0 } },   # bcond = [3:0] 的固定位域
  { inst = "B_HS", cname = "hs", match = { bcond = 2 } },   # 同码别名各给一行
]
```

写法 2 里写下的别名拼写会原样往返（`b.hs` → `b.hs`）；**解码**后按同码首选名渲染
（`b.cs`）。写法 1 的别名直接由 `cond` 槽渲染成首选名（`csel …, hs` → `csel …, cs`）。

位域支持**散布位段**（`pieces`）：立即数分段放置（S/U/B/J 型）。编码
`word |= ((value >> shift) & mask) << offset`；解码 `value |= ((word >> offset)
& mask) << shift`（可逆）。

### `[asm.immfn.<名>]` — 立即数修饰（表头即修饰名）

各家的汇编器都有一批**立即数修饰写法**：GAS/RISC-V 的 `%hi(x)` / `%lo(x)`、GAS/ARM 的
`:lower16:x` / `:upper16:x`、MIPS 的 `hi(x)` / `lo(x)`……它们不是同一套拼写，值语义也不同
（带不带进位补偿、掩码多少位、按不按有符号读数）。

**DSL 里没有任何修饰名**——它只知道"有一张表"，每条声明两件事：

```toml
[asm.immfn.hi]                # 表头 = 修饰名（唯一的诊断名；不参与文本匹配）
texts = ["%hi({0})"]          # 源文本形态（可多条等价写法）
expr = "({0} + 0x800) >> 12"  # 值语义：`{0}` 处是内层表达式的**值**

[asm.immfn.lower16]           # 同机制换一种拼写与语义（ARM 风格：无括号、掩码）
texts = [":lower16:{0}"]
expr = "{0} & 0xffff"
```

| 要点 | 说明 |
| --- | --- |
| 匹配 | `texts` 里每条的两段是**字面 token**（`mnemonic_case = insensitive` 时 Ident 豁免大小写），中间的 `{0}` 递归解析成一个表达式；前缀/后缀/两侧都有字面都行（`{0}:lo` 也合法） |
| 多拼写 | 同一修饰的若干**等价写法**写在 `texts` 列表里（如 ARM 的 `#:abs_g0:{0}` 与 `:abs_g0:{0}`）：值语义共用同一个 `expr`，条数与下标无关 |
| 求值 | `expr` 用**既有表达式语言**求值：生成期把 `expr` 词法化，运行期把 `{0}` 换成数值 token 再走 `__expr`——任意算术、任意嵌套（`%hi(%lo(x))`、`expr` 里再用别的修饰）都天然成立，**不引入第二套表达式语言** |
| 作用域 | 只在**前缀位置**参与解析（`__unary`），逐个试、失败回滚；没声明的修饰名 ⇒ 那条写法不匹配（不猜语义、不当常量） |
| 缺省 | 没声明修饰的谱：生成物里根本没有修饰机制（与引入本能力之前逐字相同） |
| 校验 | 表头（名字）唯一——重复表头由 TOML 自身拒绝；`texts` **至少一条**，每条各含**恰好一个** `{0}` 且必须含**至少一个字面**（光一个 `{0}` 是通配，会吞掉任意表达式）；`expr` 恰含一个 `{0}` |

> **为什么是数据而不是内置**：把 `%hi`/`%lo` 写进求值器 = 让通用 DSL 变成"为 RISC-V 设计"
> 的系统。同一机制下，RISC-V 的 `%hi(x)`（带括号、进位补偿）、ARM 的 `:lower16:x`
> （无括号、掩码）、MIPS 的 `hi(x)` 只是各自谱里的两行；`isa/riscv64.toml` 声明前两者中的
> 一组，夹具 `demo.toml` 声明另一组，生成器一行都不用改。
>
> 未实现（如实记录）：需要**重定位/符号地址**的修饰（`%pcrel_hi(foo)` 且 `foo` 未定义）
> 仍不支持——那不是"值语义"能表达的，要有重定位记录（assembler 目前只产出具体立即数）。

### `[conventions.mem]` — 内存操作数的文本形态

`kind = "mem"` 的槽要回答两件事：**渲染成什么文本**、**能读哪些写法**。前者必须唯一
（`disassemble` 的输出不能随解析顺序漂移），后者恰恰常常不止一种。

```toml
[operand.mem]
kind = "mem"
class = "gpr64"
text = [
  "{size}[{base}+{index}*{scale}+{disp}]",  # 第 0 条 = 渲染形态（也是解析首选）
  "{size}{disp}[{base}]",                   # 解析专用备选：GAS Intel 的 disp[base]
  "{size}[{disp}]",                         # **无基址**写法：只写地址（绝对寻址）
]
size_words = ["byte ptr", "word ptr", "dword ptr", "qword ptr", "xmmword ptr"]
```

- **第 0 条 = 反汇编渲染形态**，其余只参与解析：按列表序逐条试，第一条整条走通的赢。
  同一份 `MemRef` 的几种合法写法各写一条，不必硬塞进同一条模板。列表不能为空。
- 组件：`{base}`（Reg）、`{index}`（Reg）、`{scale}`（1/2/4/8，**必须紧跟 `{index}`**）、
  `{disp}`（有符号 i64）、`{size}`（解析专用）。
- **基址的有无由模板形状声明**（v20 V10）——`MemRef.base` 是 `Option<Reg>`：
  **写了 `{base}`** ⇒ 这条写法必须有基址（缺了整条不匹配）；**没写 `{base}`** ⇒ 这条
  写法**没有基址**（`base = None`，x86 `mov rax, [0x1234]` 这类绝对地址），此时其余
  组件一律按**必需**处理（没有基址时位移/索引就是地址本身，不是可省的附加项，
  否则 `[0]` 会渲染成 `]`）。"要不要基址"因此只有一处声明，没有第二个开关可与之矛盾；
  模板最多一个 `{base}`；没写 `{base}` 的模板必须含 `{disp}` 或 `{index}`（否则它只能
  匹配 `[]`，是漏写而非意图）。
- 一个紧跟在**可选**组件前的字面量是该组件的"条件前缀"：只在组件出现时发出/消费
  （`{disp}` 的 `+` 前缀额外对非正位移抑制——`-8` 不写成 `+-8`）；紧跟在**必需**组件
  前、或位于末尾的字面量恒发出。**`{size}` 不再有例外**（v21 W7）：它按同一套规则处理。
- `{size}` 吃掉 `[operand.<mem>].size_words` 里的任一关键字（大小写按 `[meta].mnemonic_case`；
  v21 W7 起**唯一**的声明处——旧键 `[conventions.mem].size_keywords` 已撤，写了会被拒），
  **值不进 `MemRef`**：操作数宽度由槽 /`opsize` 决定，尺寸前缀只是给人读的冗余提示
  （`mov QWORD PTR [rsp-16], rax` 与 `mov [rsp-16], rax` 编出同样的字节）。渲染时它
  输出空串，所以 `disassemble → assemble` 仍然闭合。模板里用了 `{size}` 却没声明
  `size_words` ⇒ 生成期报错。
- **源宽度只有尺寸关键字能表达时，把关键字写成模板字面量**（v20 V10）：`movzx eax, byte ptr
  [rbx]` 与 `movzx eax, word ptr [rbx]` 的差别在**操作码**（`0F B6` / `0F B7`），没有任何
  寄存器能表达"源读几字节"——靠 `{size}` 提示的话两条写法文本完全一样（`{size}` 不进签名），
  只能算文本歧义。写成字面量（`asm = "movzx {dst}, byte ptr {mem}"`）之后：文本天然区分、
  候选各自命中，**渲染也带关键字** ⇒ `disassemble → assemble` 闭合；同族的 `inc dword ptr
  [rax]`（一元形态没有寄存器驱动宽度）用的也是这一招。代价是"每种宽度一条模板行"，
  换来的是"不会静默按别的宽度编出来"。
- **缺省**（整节不写）= 单条 `"[{base}+{index}*{scale}+{disp}]"`（x86 现行为）。

- **无基址在 x86 上是 `mod=00` + `rm=100` + `SIB.base=101` + disp32**：ModRM 的
  `mod=00/rm=101` 是 RIP 相对（本 DSL 仍明确拒绝），`SIB.base=101` 才是"没有基址"。
  编解码两侧对称（`gen_mem_modrm` / `gen_mem_decode`），测得的字节与上游一致
  （`movsd XMM5, QWORD PTR [-8]` → `f2 0f 10 2c 25 f8 ff ff ff`）。
  只写 `[base]` 的**简写**（`rm = "[槽名]"`，`reg` 槽当基址）表示不了无基址，解码时
  显式拒绝——不拒就会把绝对地址当成 `[RBP]` 解出来、还少读 4 字节 disp32。

## 写一条指令用哪几个键（决策树）

```text
一条新指令
├─ 编码形状与已有 form 相同？── 是 ─→ 只写 form + opcode + match（位域定值）+ asm
│                                    （同一形状还有别的指令 ⇒ 用 [family.<名>] 一次写掉，别手抄）
├─ 形状不同 ─→ 就地写那两三个编码键（modrm/rex/vex/evex/prefix/opsize…），或新开 [form.<名>]
├─ 操作数：写进 asm 内联声明 —— {名字:槽[:角色][@字段][#序号]}
│   └─ 出现序 ≠ 编码序（顺序敏感）⇒ 在每个操作数声明中显式写 #序号
├─ 搬运指令 ⇒ 另写 data_width（位）：方向 / 寄存器族 / 立即数 / 内存全由操作数结构派生
├─ 想在反汇编注释里说明 ⇒ doc（form/family 的 doc 会被继承）
└─ 语义标签 ⇒ effect（Pure/Branch…）、roles（调用约定查表用）
```

**最常见的形状（发行谱实测占 52%）**：`form + opcode + match + ops + asm`（操作数声明直接内联在 `asm` 中），
只剩 **`form` + `opcode` + `match` + `asm`** 四个键。

**不要写的**：`opcode_field` / `operand_fields`（由 `fields` 展开派生）、`[conventions.bitfields]`
（字段就地声明在 form 里）、v14 的位置引用 `"s0"`（已删，改用操作数名 / `"out"` / `"auto"`）、
`[abi]` 段（已整节删除）。

## 紧凑字段声明

字段由名称、可选的 `:类型`、成对的 `[位区间]` 和可选的 `=默认值` 组成。
方括号明确标出编码布局的起止；普通无符号字段的位宽从区间推导，不必重复写 `uN`。

```toml
[form.R]
fields = ["opcode[6:0]", "rd[11:7]", "rs1[19:15]", "rs2[24:20]", "funct3[14:12]", "funct7[31:25]"]
```

| 写法 | 含义 |
| --- | --- |
| `opcode[6:0]` | 7 位无符号字段；区间两端均包含 |
| `rd:gpr64[11:7]` | 显式寄存器类型；需要联合类型时写 `rd:gpr64\|gpr32[11:7]` |
| `imm:i12[31:20]` | 显式有符号类型 |
| `imm:i13[12:1->11:8,30:25,7,31]` | 值位 1..12 依次放入右侧位块；按值的低位到高位排列 |
| `w[3]=1` | 段内默认值，例如固定 REX.W |

连续字段将值的最低位放到区间最低位。散射字段中，箭头左侧是**值位区间**，
右侧是**指令位块**；两边位数必须相等，各指令位块不能重叠。
类型省略时推导的是实际编码位数，值的低位空缺仍由箭头左侧表达。

固定指令字的常量约束写在 `opcode` / `match` 中；字段的 `=默认值` 不替代
`match`，也不自动增加解码约束。form/指令的字段需要名字，`_` 只供支持匿名字段的内部消费方使用。
旧的 `类型[位区间]:名字` 写法已删除，可用 `forge-isa migrate` 转换。

## 操作数声明写进 `asm`（v22/v23）

操作数统一写成 `{名字:槽[:角色][@字段][#序号]}`，槽类型、读写角色和绑定目标只声明一次。
同一指令的其它汇编模板可用 `{名字}` 引用已声明的操作数；每个操作数在单个模板内
最多出现一次。`ops` / `bind` 已从 TOML 作者面删除。其它键里的花括号（lowering、`doc`、
族宏、伪指令…）各有各的含义，对照见[花括号语法总表](#花括号语法总表)。

```toml
[inst.MOV64_RR]
form = "RR"
opcode = 0x89
asm = "mov {dst:gprx:out@rm}, {src:gprx@reg}"
```

| 写法 | 含义 |
| --- | --- |
| `{src:gpr}` | 输入操作数；`in` 可省略 |
| `{dst:gpr:out@rd}` | 输出操作数，绑定到 `rd` |
| `{dst:gpr:inout@rm}` | 同时读取和写入 |
| `{mem:mem@rm}` | 内存槽自动使用内存形态 |
| `{base:gpr@[rm]}` | 寄存器作为内存地址，显式标记地址形态 |
| `{src:gpr@rs1#1}` | 编码顺序为 1；序号放在声明末尾 |

- 默认按声明出现顺序编码。打印顺序与编码顺序不同时，一条模板中的声明全部写 `#序号`，
  序号必须覆盖 `0..操作数个数-1`，不能重复、缺失或溢出。
- 定宽字段按显式 `@字段` → 同名 → 声明位置绑定；显式目标不存在时报错。
- 变长/分段编码按字段名绑定，一个编码字段不能同时绑定两个不同操作数；
  内存形态由槽类型推导，寄存器地址才需要 `@[字段]`。
- 多个汇编模板共享操作数声明，同名操作数的槽、角色、绑定和编码顺序必须一致。
- 独立的 `{@字段:槽}{名字:槽}` 写法已删除，迁移器会将它合并到同一个声明中。

### lowering 占位符（v28 M1：数据化表达式）

lowering 的 `insts` 里，除了操作数 `{N}`、临时 `{gN}`/`{fN}` 与固定原语，还可以用
**谱内定义的占位符**——不再需要改 `placeholder.rs`：

```toml
[placeholder.nibble_off]
expr = "off >> 4 & 0xF"

[placeholder.movn_imm16]
expr = "~iconst & 0xFFFF"
```

表达式语法：整数字面量（十进制/`0x`）、括号、一元 `- ~`、二元
`+ - * / & | ^ << >>`（**C 式优先级**：`* /` > `+ -` > `<< >>` > `&` > `^` > `|`，同档左结合——
与汇编文本的立即数表达式共用同一张运算符表，见「汇编器能力」）；引用固定**原语源**（`out/out2/g/f/off/alloca/global/iconst/
fconst/imm0/cc/cc_inv/cond/true/false/
target`）或其它定义；也可调用固定**原语函数**：`bits(v,shift,width)`、
`sext(v,width)`、`zext(v,width)`、`round(v,shift)`、`sat_sub(a,b)`、
`vconst_bytes(offset, bytes)`、
`mem(base)`、`scalar_bits(value)`。后者读取 `out` 或 `arg(N)` 的标量类型位宽，
指针按所属地址空间的目标布局取宽度；不使用物理寄存器容量或宿主位宽。
例如 `64 - scalar_bits(arg(0))` 可表达 A64/RV64 扩展时的移位量，
`32 - scalar_bits(out)` 可表达 32 位机器上的结果截断；容量常量由该 ISA 声明。
参数不是寄存器表达式时生成失败，执行 lowering 时缺失标量类型则报告内部错误。

`symbol("名字")` 和 `runtime("名字")` 注册同一函数的符号占位，分别保留普通命名
身份和产物所属运行时身份；不会覆盖当前 `global` 地址上下文。名称由目标声明，
字符串支持 Rust 字面量转义，空名称及 NUL 拒绝；字符串不能单独作为立即数使用。
例如 `TLS_CALL RDI, RAX, {runtime("__tls_get_addr")}` 同时引用 TLS 对象和解析器。
纯结构段没有 ModRM 时，语义寄存器槽必须用 `registers` 声明单一物理身份，
该身份不占编码字段，仍参与数据依赖与破坏分析；编码器拒绝表外寄存器。

`vconst_bytes` 的 offset 为非负常量字节偏移，bytes 为 1..=8；单片上限来自
表达式立即数容器，向量总宽度及片段数量不受此限制。结果按常量池端序解释，
不依赖元素类型；缺失常量、非向量句柄、片段越界均拒绝。
旧 vconst_half／vconst_raw_half／vconst_raw64／vconst_elem_bits 函数已删除，
旧交错拼装规则须迁移到显式片段与对应指令，不能继续套用默认元素宽度。

规则与失败模式：

- 表达式只做纯整数/位运算；`Mem`/`Cond` 参与算术 ⇒ 生成期报错。
- 未知名字、未知函数、参数越界、定义成环、覆盖原语名 ⇒ **加载期/生成期明确报错**，
  不会回退成字面量 0。
- v23 起全局内置别名表（原 `default_placeholders.toml`）已移除，所有架构特定占位符由各 ISA 谱按需就地声明 `[placeholder.<名字>]`（共享文件如 `isa/riscv-common.toml` 声明一次即可复用）。

## `[operand.<名字>]` — 操作数声明

**表头即槽名**（`asm` 里 `{名字:槽}` 的那个 `槽`）；宽度写在 `bits`，寄存器宽度在 `class` 引用的
`[reg.*]` 组名里。六种 `kind` 各给一个真实形态：

```toml
[operand.gpr]
kind = "reg"                   # reg / imm / mem / label / cond / bits
class = "gpr"                  # reg：所属 [reg.*] 组；省略 → 多态槽（宽度由实际寄存器推导）
# class = ["gpr64", "gpr16"]   # 多宽度/多类型集合（一个组名或一组组名；都不写 = 任意寄存器类）
byte = true                    # 可选：8 位寄存器操作数（spl/bpl/sil/dil 无 REX 时编码 ah/ch/dh/bh）
roles = "inout"                # 不写 = 不限制；一个 OperandRole 就够（inout 涵盖 in 与 out）

[operand.imm32]
kind = "imm"
signed = true
bits = 32
range = [-2147483648, 2147483647]   # 可选：值域约束（缺省按 bits/signed 推导）
literal = "bits"                    # 可选：字面量按 **32 位位模式**读（见下）
unit = 1                            # 可选：源值单位（字节）——见下「分支偏移是字节」

[operand.off26]
kind = "label"                 # 分支目标：数字是偏移，ident 是标签
signed = true
bits = 26
unit = 4                       # 源文本/Inst 字段是**字节**偏移（字段数的是 4 字节字）
```

2026-11-08：`kind = "reg"` 可以声明完整的 `registers` 表，把寄存器身份与指令字段值分离：

```toml
[operand.address]
kind = "reg"
class = "gpr16"
registers = { A = 0, Stack = 3 }

[operand.value]
kind = "reg"
class = "gpr16"
registers = { A = 0, Zero = 3 }
```

`A`、`Stack`、`Zero` 必须是 `reg` 中的名字或别名。表是完整准入集合：
未列出的寄存器不能用于该槽，直接构造 `Inst` 也必须遵守；没有表时采用原寄存器编号。
同一表不能重复身份；fixed／mixed 不能重复编码值，不同槽可以把不同身份映射到相同值。
生成器检查每个使用点的字段容量，编码、解码及汇编匹配共用表；编码洞使该解码候选失败，
继续尝试后续候选，不兜底为组内第一个寄存器。反汇编使用恢复后的真实身份。
prefix_scan 按前缀决定的数据类别或地址类别反查，所以允许不同类别复用编码值；
同类别内的编码仍须唯一。ModRM、opcode_reg、REX／REX2、VEX／EVEX 的扩展位与掩码
统一消费映射值；字段容量不足在声明期报错，不能截断高位。
prefix_scan 的 mem 槽也可声明 registers，用于 base 与 index；缺省地址类及覆盖类
来自机器和前缀声明，基址与索引必须同类。SIB 无索引的保留编码不能用作实际索引，
地址表未列出的身份与解码洞均拒绝。物理编号不决定强制位移或前缀选择。
地址角色由编码字段确定，不参与数据操作数的同宽检查；汇编和派生测试样本
使用相同角色，因此窄数据访问仍可使用目标的完整地址宽度。
内存形式的立即数从完整 SIB／位移之后读取；截断输入只拒绝当前候选，不越界读取。
旧 `zero`／`sp` 开关已删除，不提供兼容解释。ARM64 的 SP/ZR 语义由谱中各槽的表表达。

**一个值摊到多个字段（`encode` + `fields`）**：有些操作数在编码里不是"一段连续的位"，
而是被拆到几个不相邻的位域。声明 `encode` 方案 + 目标字段表后，槽的值 ↔ 那几个字段
由 DSL 统一换算（编码/解码/反汇编/生成期自测同源），谱里不写第二遍：

```toml
[operand.bitpos]               # A64 tbz/tbnz 的位序号 0..63
kind = "imm"
signed = false
bits = 6
codec = "split_imm"            # 自定义可逆位编解码器（声明在 [codec.<名字>]）
fields = ["b40", "b5"]         # b40(5 位)[23:19] + b5(1 位)[31]——两段不相邻
```

- **`slice`**：第 i 段 = 值右移(前面各段的宽度之和)，长度 = 该位域的宽度；解码反向拼回。
  校验期要求**各字段宽度之和 == 槽的 `bits`**（切完不剩也不缺）；
- **`reverse_unsigned`**：N 位无符号字段保存 `2ᴺ - x`，源值 `x` 必须在 `1..=2ᴺ`；
  解码先拼回字段，再从 `2ᴺ` 中减去它。例如 A64 `shrn v0.8b, v1.8h, #8` 的三位字段为零，
  但源立即数零非法。各分片总宽须等于 `bits`（1–62），不可与有符号、缩放或自定义值域混用；
- **`logical_imm`**：**位掩码立即数**（ARM 系逻辑运算的立即数）——值必须是"一段连续 1 循环
  填充整个宽度"的位模式，编码成三分量 `N`(1 位) / `immr`(6 位) / `imms`(6 位)
  （`fields` 按这个顺序给三个位域，校验期钉死宽度 1/6/6；槽的 `bits` = 元素宽度 32 或 64）。
  这是**非线性**映射，故不做位切片：不可编码的值（全 0、全 1、非"连续 1 段"）在编码期报错；
  可编码集不是区间 ⇒ 生成期自测不按 lo/hi 采样边界（代表值由方案给）；
- **`shift_imm_lsl` / `shift_imm_lsr` / `shift_imm_asr`**：**通用立即数移位编码**
  （ISA 无关的语义方案）。一个移位量 `k` 派生两个 6 位字段（`fields` 按派生序声明；
  校验期要求两个 6 位字段，槽的 `bits` = 数据宽度 32 或 64）：左移
  `((-k) mod w, w-1-k)`，逻辑/算术右移 `(k, w-1)`。`k >= w` 编码期报错（不截断）。
  解码对非规范位型返回 `None` 并**参与解码候选 guard**（`k=0` 时左移与逻辑右移同编码，
  约定归左移；不同 kind 若字段形态相同，由谱面 opcode 区分）。公式只依赖操作数值与槽宽；
  **固定位/操作码/字段名与别名汇编文本全部在谱面**——例如 A64 用
  `[inst.*].opcode/fields/asm` 把它编成 `lsl/lsr/asr #k`（UBFM/SBFM 别名），DSL 不感知 ISA；
  可编码集不是区间 ⇒ 生成期自测不按 lo/hi 采样边界；
- 多字段落点的操作数：`fields` 里**每个分片都声明**（各占一个名字），槽的 `encode` 指出怎么摊；
  （写别的会被校验期拒绝）；
- 方案由**谱按名字选择**、实现由 DSL 提供（与 `kind = "cond"`/`literal`/`unit` 同类）；
  只实现于定宽（含 `mixed`）编码/解码，变长（`prefix_scan`）ISA 写它会在校验期 fail-closed。

**符号链接标记（`encode = "marker"`）**：操作数关联符号，不参与机器指令的数值编码。

```toml
[operand.symbol]
kind = "imm"
encode = "marker"
symbol = { allow = true, require = true }
```

标记不声明 `bits`、`fields`、数值范围或变换，也不消耗 `operand_fields` 条目。
指令必须用 `reloc` 将此槽绑定到重定位声明；实际发射必须提供符号身份，否则报错。
纯字节解码返回零占位，真实符号保存在独立重定位目录；标记不会改变寄存器位。
fixed／mixed 按所属指令的完整字长记录边界，支持任意字长与端序；prefix_scan 尚不支持。
`tls_descriptor_call` 必须使用此形态；对象链接表的 `clear_bits = []` 保留调用指令。

**命名位集合（`kind = "bits"`）**：有些操作数在文本里是**若干名字的拼接**——RISC-V
`fence` 的 pred/succ 就是 `i`/`o`/`r`/`w` 的组合（`fence iorw, iorw`、`fence w, ir`）。表是**数据**，
写在 `[enum.<表名>]` 里（名字 → 位）；槽只声明用哪张表：

```toml
[enum.fence]
i = 8
o = 4
r = 2
w = 1

[operand.fence_set]
kind = "bits"
enum = "fence"
bits = 4
```

- 解析：取一个 ident，按表里的名字**贪心最长匹配**逐段吃掉，编码值 = 各位的**按位或**；
  整串必须吃干净（`iow` 里剩下的字符不是名字 ⇒ 这条写法不匹配，不静默当空集）；
- 渲染：按名字的**字典序**把置位的名字拼起来（确定性，与 `[enum.cond]` 的"同码取字母序最小名"
  同一口径）；

**命名立即数（`kind = "imm"` + `enum`）**：与上面的位集合表**相反**的一类——**一个名字 = 一个值**
（不是拼接、不按位或）。真实 ISA 里这类名字很多：RISC-V 的 CSR 名（`mstatus` = 0x300、
`mvendorid` = 0xF11）与浮点舍入模式（`rtz` = 1、`dyn` = 7）。表是**数据**，写在
`[enum.<表名>]` 里（名字 → 值）；槽只声明用哪张表：

```toml
[enum.csr]
mstatus = 0x300
mvendorid = 0xF11

# …（riscv64 这张表有 432 条，来自上游 LLVM 的 RISCVSystemOperands.td）

[operand.csr12]
kind = "imm"
signed = false
bits = 12
enum = "csr"
```

- 解析：这一格**既收名字、也收普通字面量**（真实语料两种都写：`csrrs t1, mvendorid, zero`
  与 `csrrs t2, 0xF11, zero` 是同一批测试里的相邻两行）。名字按**大小写不敏感**匹配
  （与寄存器名同一口径），没命中就落回原来的字面量/表达式路径；
- 渲染：值在表里 ⇒ 写**名字**（否则照旧十进制），因此 `disassemble → assemble` 仍然闭合；
  **同值多名取字典序最小者**（上游有 `stval`/`sbadaddr`、`satp`/`sptbr` 这类别名对），
  与 `cond` 的口径一致；
- 校验：表必须已声明且非空、名字必须是 ident、**每个值要落在槽的接受值域内**
  （写错值/名字在 `validate` 期就报，不留到运行期）；`enum` 只对 `kind = "imm"` 与
  `kind = "bits"` 有意义，变长（`prefix_scan`）ISA 写它会在校验期 fail-closed；
- 与 `symbol` 的分工：`symbol` 是"未定义 ident ⇒ **符号引用**（等回填）"，本表是
  "**已知名字 ⇒ 立即数值**"（名字优先命中，比符号引用先决）。

**立即数位置上的符号引用（`symbol`）**：真实汇编里立即数常常是**符号**——RISC-V 的
`lui a0, %hi(foo)`、`addi ra, sp, %lo(foo)`、`jal rd, .Lpcrel_hi0`。槽声明
`symbol = { allow = true }`（要**必须**是符号就再加 `require = true`）后：

- 解析：未定义的 ident（`.equ` 常量优先）被记成**符号引用 + 当前立即数修饰**，当 0 参与算术；

- 回填（两遍布局的第二遍）：符号解析成"该标签的**块下标**"（`.` = 本条指令自身的下标），
  再**过一遍修饰**——`%hi(foo)` 就是 `hi(foo 的块下标)`；未定义的符号报 `UndefinedLabel`
  （**准确的诊断**：不再说"没有这条指令"）；
- `symbols` 是**立即数槽**的能力开关，且只对它有意义；`label` 槽**天然**是符号引用
  （不用写、写了也无效）。**两类槽的值域条件不同，别混着看**：`symbols = true` 要求
  `unit == 1`（否则"修饰作用于块下标还是字节偏移"有歧义，校验期直接拒）；**label 槽不受
  此限**——A64 的 `b`/`cbz` 就是 label 槽 + `unit = 4`，回填值 = 块下标 × 4（见下面的 `unit` 节）。
- 未声明 `symbols` 的 **imm 槽**照旧"未知 ident 即不匹配"——能力是声明的，不是隐含的。

- **`imm_fns = ["abs_g0", …]`**（按槽**过滤**修饰表）：只接受列出的 `[asm.immfn.<名>]`。
  修饰表是**全局**的，但有些 ISA 里**修饰名决定字段值**：A64 的 `movz/movk/movn` 就是例子
  （`#:abs_g0:foo` ⇒ `hw = 0`、`#:abs_g1:foo` ⇒ `hw = 1`…），不按槽过滤的话
  `movz … #:abs_g2:foo` 会被 `hw = 0` 的变体接走、**静默写错 `hw`**。要求 `kind = "imm"`
  且同时声明 `symbols = true`；名字必须是已声明的修饰名（校验期点名）。省略 = 收全部修饰。
- **`require_symbol = true`**（重定位修饰形态专用）：本槽**只**接受符号/带修饰的引用，
  没记到符号就**直接不匹配**。为什么需要它：符号位置必须开在 `unit == 1` 的槽上（上一条），
  而立即数槽的候选**特异性按接受域**裁决——单位更细的槽接受域更窄 ⇒ 它会优先命中，
  把**数值写法**也接走（A64 实测：`ldr x0, [x1, #8]` 被带修饰的变体接走、编成字段 8
  而不是 1，静默错编码）。打开本开关后数值写法自然落回数值槽。要求 `kind = "imm"` 且
  同时声明 `symbols = true`（校验期）。
- 顺带：**点开头的局部标签名是一个 ident**（`.Lp`、`.Lpcrel_hi0`——`__lex` 只在 `.` 后面不跟
  字母时才当位置符号）。

- 校验：表必须已声明且非空、`width` 必填、每个位必须落在槽宽内、名字必须是 ident 片段；
  变长（`prefix_scan`）ISA 写它会在校验期 fail-closed。

**分支偏移是字节（`unit`）**：真实汇编器里 A64 的 `b #28` 是**字节**偏移，而编码字段
`imm26` 数的是 4 字节字（`28 / 4 = 7`）——`cbz`（imm19）/`tbz`（imm14）同理；x86 的
`jmp rel32` 是字节单位，故缺省 `unit = 1` 就够了。写 `unit = N`（2 的幂）后：

1. **值域按源单位**给（`imm_range` = 字段值域 × N），越界报错；

2. 源值不是 N 的整数倍 ⇒ 该条写法不匹配（与越界同处理，**不静默取整**）；

3. 编码把源值 `>> log2(N)` 写进字段，**解码乘回来** ⇒ `Inst` 字段与 `disassemble`
   渲染始终是源单位，`disassemble → assemble` 照旧闭合；
4. **符号标签**回填"块下标 × N"（= 该块的字节偏移），与数字写法同单位。

这与**生成的重定位补丁器**是同一口径（它把 `d` 按 `unit` 除回字段单位，等价于
`imm = offset >> log2(N)`；A64 的 imm26 就是 `offset >> 2`），
于是"汇编器里的数字写法"与"编译器打补丁"不再各说各话。`unit = N` 目前只实现于定宽
（含 `mixed`）编码/解码——变长（`prefix_scan`）ISA 写它会在校验期被明确拒绝（fail-closed）。

**立即数字面量的两种读数（`wrap`，v20 V10）**：立即数字段是 W 位**位模式**，
`0x90909090` 与 `-1869574000` 是同一批字节，两种写法在各家汇编器里都合法。缺省只收
`signed` 决定的那种读数；`wrap = true` 额外接受另一种读数，并**规范化**到 `signed` 的
读数再进编码：

| 槽 | 规范值域（`imm_range`） | `wrap` 后接受（`imm_accept_range`） | 规范化 |
| --- | --- | --- | --- |
| `signed = true, width = 32` | `-2^31 .. 2^31-1` | 再加 `2^31 .. 2^32-1` | `v > 2^31-1 ⇒ v - 2^32` |
| `signed` 缺省（无符号）, `width = 8` | `0 .. 255` | 再加 `-128 .. -1` | `v < 0 ⇒ v + 2^8` |

- **规范值域不变**：解码的符号扩展、反汇编渲染、生成期自测的 `min`/`max` 边界检查仍
  按 `imm_range()`——所以 `add rax, -12` 的文本与字节逐字节不变，打开 `wrap` 只放宽
  **汇编解析**能收下的字面量（x86 的 `add eax, 0x90909090` 就靠它）。
- 超出 W 位**仍然报错**（不静默截断/掩码）；`wrap` 只对 `kind = "imm"` 且
  `width < 64` 有意义（校验期报错）。
- 候选特异性与类型签名按**接受**值域计（"能接受多少输入"），规范值域只影响解码侧。

**十六进制/二进制字面量是位模式（不是值）**：`#0xfffffffffffffff0` 就是 `-16`，
`0x90909090` 与 `2427174416` 是同一批比特——词法器先按 `u64` 读、再按位重解释成 `i64`
（64 位槽因此写得下 `#0xfffffffffffffff0`、`#0x8000000000000000` 这类写法；十进制则仍是
**值**，超过 `i64` 直接报错）。这与上面 `wrap` 的口径一致：位模式先忠实读进来，再由**槽的
值域**决定收不收、要不要规范化。

`cond` 槽 = 条件码（x86 opcode 低 4 位）。

> **S1 删除 `field_width`**：v14 的 `operand_slots.field_width` 是死键（validate
> 强制要求、codegen 从不读取）。操作数宽度语义由**寄存器视图**推导（Reg 枚举多
> 宽度视图 gpr64/gpr16/gpr32/gpr64，`Reg::width()`），不再有显式 opsize 操作数
> 或 `field_width`。class 固定的槽 → 固定宽度；class 省略的槽（如 `gprx` 多态）
> → 宽度随分配到的寄存器。

## `[form.<名字>]` — 编码形式（可选预设）

形式 = 语义键组合（结构化配置，实现为生成器内部函数；开放可扩展集合）。

**S3 起 form 是可选预设**：`[form.<名字>]` 与 `[inst.<名字>]` **共用同一组编码键**
`opcode_reg`/`imm`/`escape`），指令可逐键覆盖
（v21 W2 起 `opcode_field`/`operand_fields` **不再是用户面键**：它们由
`[form.<名字>].fields` + `ops`/`bind` 展开派生，见「字段声明」节）
（`EncKeys::over`，指令优先），`form` 本身可省略——组合不再需要预先命名。

**`prefix` 键（固定前缀字节）**：`"field"` = 取 `fields.prefix` 的字节（SSE 的 66/F2/F3
与"无前缀"就这么表达）；`"opsize"` = 由操作数宽度驱动的 66（不在 `prefix` 处发字节）；
数字 = 固定字节。**也可以是列表**（`prefix = ["0xF2", "0xF0"]`）——按书写序发射，
解码侧逐个按**前缀扫描标志**判（顺序无关）：x86 的"锁 + 内存序提示"就是两条
（`acquire lock add [mem], r` = `F2` + `F0`）。单条来源的 **0 = 没有前缀**是一条**真断言**
（四个前缀标志全假），SSE 的 `66` 变体与无前缀变体同 opcode，靠它区分；列表里不允许出现
`"opsize"`（混进列表会让"到底发不发"含糊）与第二个 `"field"`，校验期直接拒。

```toml
[form.MRR]                     # @modrm：reg=op0, rm=op1, opsize auto
modrm = { reg = "dst", rm = "src" }

[form.MRR_0F]                  # @modrm + 0F escape
modrm = { reg = "dst", rm = "src" }
escape = [0x0F]

[form.VEX_RRV]                 # AVX 三操作数：reg=dest、rm=src2、vvvv=~src1
vex = { map = "field", pp = "field", w = "field", l = "field" }
modrm = { reg = "dst", rm = "src2" }

[form.R]                       # RISC-V R 型（定宽）
fields = [
  "opcode[6:0]",
  "rd[11:7]",
  "funct3[14:12]",
  "rs1[19:15]",
  "rs2[24:20]",
  "funct7[31:25]",
]
```

字段名即编码接口名：`asm` 操作数与字段同名时自动绑定，不同名时用
`{名字:槽[:角色]@字段}` 指明目标；省略绑定时按声明位置匹配（跳过主 opcode 字段）。
生成的 `Inst` 字段名由操作数声明中的名字决定。

`modrm` 的显式映射（S3）：`modrm = { reg = <操作数名 | 固定扩展码>, rm = <操作数名> }`
——哪个命名操作数进 `reg` 字段、哪个进 `rm` 字段直接写出来。`reg = 3` = 固定扩展码
（取代 v14 的 `"ext"` + `fields.ext` 两处声明）；`rm = "[名字]"` = 内存形式
（mod≠11，与 asm 里 `[{base}]` 同形）。两种内存风味由 `rm` 引用的槽 kind 区分：
`mem` 槽带 base/disp/index/scale、`reg` 槽仅 `[base]`（disp 恒 0）。取代 v14 的
六个魔法串（`rr`/`rr_rev`/`rr_src2`/`ext`/`rm_mem`/`rm_memref`）——它们是**位置
隐含**的：同一个 `"rr"` 在 ADD_RM_R 里 reg=源、在 MOV_R_RM 里 reg=目的。

> **S1 删除 `opcode_bytes`**（3 份谱 58 处，codegen 引用 0）；**S3 删除
> `forms.operand_slots`**。x86 forms 47 → 19；37 条指令直接内联编码键（不再有
> `MRR_0F_NOOS_MEM` 与 `MRR_MEM_0F_NOOS` 这种把 4 个事实编进名字、且只差
> `rex_w` 的并存命名）。

`opsize` 单位统一为**位**（S3）：`opsize = 64`（位宽整数）、`opsize = "dst"`
（命名操作数的寄存器宽度）、`opsize = "out"`（唯一 `out`/`inout` 角色的 Reg 操作数）、
`opsize = "auto"`（**第一个 Reg 操作数**驱动宽度——共享 `form` 上没法点名操作数时的写法）、
`opsize = "max"`（全部 Reg 操作数的最大宽度）。
v14 的 `"r8"` 是字节单位（= 64 位）、与 `[conventions]` 的位单位矛盾，旧写法
现在报错并给出迁移提示；**位置的 `"s<N>"` 已删除**（v21 W4/D4 #14：`s0` 在 `*_RM_R`
家族恰好是**源**，曾把 64 位指针截成 32 位）⇒ 改用上面三种自解释写法。
`opsize` 省略 → 唯一的 `out`/`inout` 操作数；无或多个则 `ops[0]` 并要求显式。

## `[inst.<名字>]` — 指令

指令可声明 `requires = ["扩展名称"]`，family 的共享属性和 rows 也能使用。实际名称只允许
非空 ASCII 字母、数字、下划线、短横线和点，不能以短横线开头，例如 `requires = ["lse"]`。
生成的 `MachineInst::required_features` 保留依赖，编译请求通过
`CompileOptions::with_target_features` 传入已解析的正向特性集合。
CodeSink 持有请求的不可变扩展集合；生成编码器、序言／尾声、spill、地址物化、
收参搬运和探测指令共用 check_instruction，不依赖可选 IR 验证开关。
嵌套发射事务继承同一集合；缺能力的模板可继续尝试其他候选，失败不能提交地址前缀或 CFI。
纯 encode／encode_to_bytes、汇编和解码仍可处理整个指令表，不表示宿主可执行。
扩展要求不由宿主 CPU 或目标位宽推导，8/16/32 位 ISA 与 64 位 ISA 使用同一契约。
手写编码器和直接写入字节的帧实现也必须遵守 sink 检查契约；字节缓冲不能反推遗漏声明。

普通 lower 规则与树型模式从实际模板候选推导扩展条件，不再手写第二份需求表。
整段模板的每行都至少有一个候选满足全部扩展时，规则才参与裁决；缺扩展会尝试后续规则。
同引用名的候选保持声明顺序，只在操作数角色、寄存器槽类别及数据宽度契约相同时作扩展回退。
树型模式先检查能力再消费子节点；直接 lower_pattern 入口也在改变上下文前检查。
死规则、死模式与严格重叠诊断同时考虑谓词域和扩展条件；扩展特化不会遮蔽基线规则。
这不等于所有机器资源已经按扩展规划：MoveTable、专用终结规则和寄存器分配仍有待统一，
最终发射校验继续覆盖这些路径；发行谱的扩展声明也尚未全面补齐。

```toml
[inst.MOV_R_RM]                # 指令名在**表头**（PascalCase；生成 Inst 枚举变体）
form = "MRR"                   # 可选；省略则全部编码键内联在本指令
opcode = 0x8B
modrm = { reg = "dst", rm = "src" }       # 指令级覆盖 form（见下）
asm = "movrr {dst:gprx:out}, {src:gprx}"  # 必填；声明就地写在这里
effect = ["Move"]              # 语义标签（见下）

[inst.ADD_RM_R]                # 源在前、目的在后的编码序 ⇒ 用 #序号 钉住
modrm = { reg = "src", rm = "dst" }
asm = "add {dst:gprx:inout#1}, {src:gprx#0}"

[inst.ADD_R_IMM32]             # 固定扩展码 /0（无操作数占 reg 字段）
modrm = { reg = 0, rm = "dst" }
asm = "add {dst:gpr:inout}, {imm:imm32}"

[inst.ADD]                     # riscv R-type（定宽位域绑定）
form = "R"
opcode = 0x33
match = { funct3 = 0, funct7 = 0 }   # 固定字段值，按位域名引用
asm = "add {dst:gpr:out}, {src:gpr}, {src2:gpr}"      # 名字 = asm 占位符 = 生成的 Inst 字段名
effect = ["Pure"]

[inst.CQO]                     # 隐式寄存器破坏声明（物理寄存器名）
form = "NOOP_REXW"
opcode = 0x99
clobbers = ["RDX"]             # cqo 写 RDX：regalloc 据此避开

[inst.RET]                     # 语义角色声明（见下）
roles = ["ret"]
asm = "ret"

[inst.MOVABS_GLOBAL]           # 全局地址重定位：只写引用名，语义在 [asm.reloc.<名>] 表里
reloc = "abs64"
asm = "movabs {dst:gprx:out}, {imm:imm64}"   # 操作数就地声明（裸 {0}/{1} 会直接报错）
```

**操作数声明就地写在 `asm` 里**（v22/v23）：`asm = "add {dst:r:out}, {src:r}"`——**出现序 = 编码序**
（modrm reg/rm、定宽位域绑定都按这个序；角色缺省 `in`），声明与打印在**同一处**。
`opsize` 因此能写 `opsize = "dst"`（自解释），取代 `"s1"` 这种"读者无法判断指哪个"的位置引用
（v14 那个把 64 位指针截成 32 位的 bug 就出在 `s0` 恰好是**源**）。`collect_inst_infos` 把
`{名字:槽}` 规范化成 `{序号}` 后交给下游，生成器（asm/machine/decode）只认索引、不感知命名。

**声明名 = 生成的 `Inst` 字段名**：`asm = "add {dst:r:out}, {src:r}"`
生成 `Inst::Iadd { dst, src }`——作者在 DSL 里写的名字就是用户面看到的字段名
（定宽与变长的指令一律如此）。**编码键名与之彻底分离**：定宽 ISA 的位域名
（`fields` 里声明的那些）与变长 ISA 的语义角色名（`dest`/`src`/
`cond`/`mem`/`imm`/`target`）只在生成器内部用于查字段表、
modrm 角色与立即数编码表，**不再冒充字段名**（历史实现把位域名当字段名，于是
声明里的 `dst`/`src` 在用户面毫无意义）。名字不能直接作标识符时按最小规则归一：
Rust 关键字 → 原始标识符（`type` → `r#type`）、数字开头 → 前缀 `_`（`8bit` → `_8bit`），
**不做语义改名**。守卫：`crates/frontend/forge-isa-dsl/tests/field_names.rs`。

**指令级编码键覆盖**（S3）：指令 `#[serde(flatten)]` 直接内联 `EncKeys`，逐键压过
`form` 预设。例如 `form = "MRR"` 但某条需要 `rex_w = "always"`——直接写在本指令，
不必新起一个 `MRR_FIX64` form 名。

**`effect` 语义标签**：`Instruction.effect: Vec<String>`，值域 `Pure` / `Read` /
`Write` / `Branch` / `Jump` / `Call` / `Ret` / `Trap` / `Move`（枚举，未知标签
serde 报错）。`MachineInst::is_branch/is_call/is_ret/is_move` 与 `effects()`
**全部从 effect 标签派生**——生成器**不以指令名作判断依据**。`Move` = 纯 reg→reg
copy（regalloc coalesce 依据）；`Trap` = 陷阱（ud2/ebreak）；缺省 `Pure`。

> **控制流指令必须写 effect**（v27 M6-111，踩过）：`is_branch`/`branch_targets` 只看
> `effect`，**不看 `roles`**。分支/跳转不写 `effect = ["Branch"]`/`["Jump"]` ⇒ 生成的
> `branch_targets()` 恒空 ⇒ 活区间的 CFG **没有分支边**（循环回边丢失）⇒ "定义在
> preheader、循环头使用"的值被当成已死、寄存器在循环体里被复用——`core::mem::swap`
> 实测因此把循环上界冲掉、指针越界 fault。调用/返回同理（`Call`/`Ret` 影响
> `is_call`/clobber 与尾声识别）。

**`roles` 语义角色**（S4）：指令声明自己担任的 ABI/帧/参数角色，生成器按角色查指令，
取代 `[abi]` 的 13 个 `*_inst` 名指针与 v14 的 `tags` 字符串标签。

**搬运族不再是角色**（v20 V8）：`gpr_mov`/`gpr_mov_imm`/`ret_mov`/`fpr_mov`/`vec_mov`/
`fpr_to_gpr_mov`/`gpr_to_fpr_mov`/`wide_vec_load`/`wide_vec_store` 九个手写角色**已删除**。
一条搬运指令的四个事实里，三个本来就在操作数结构里：

| 事实 | 来源 |
| --- | --- |
| 谁进谁出（方向） | 槽角色：`out`/`inout` = 目的，`in` = 来源 |
| 接受哪些寄存器 | 槽的 `class`／`registers` 及目标物理拓扑；允许跨文件联合槽 |
| 立即数 / 寄存器 / 内存 | 槽的 `kind` |
| **数据宽度** | **不在结构里 ⇒ 写 [`data_width`](#inst名字--指令)** |

所以只要在指令上写 `data_width = <位>`，生成器就把它当成"一条搬这么多位的搬运"，
按调用点的 **(目的形状 × 来源形状 × 位宽 × 请求扩展)** 选指令：

- 请求包含源／目的物理视图或虚拟值类、立即数／内存形态，加上"这次要搬多少位"
  （值的 IR 类型给出）及本次编译的 TargetFeatures；
- 来源是**寄存器或立即数**时取**最窄的覆盖者**（整寄存器搬移对更窄的值同样正确——
  x86 的 `mov rax, rcx` 搬 `i32` 实参不丢低位）；**涉及内存**时要求**精确**宽度
  （用 512 位的 load 取 256 位的槽会越过槽界）；
- 同宽候选先尝试 requires 条件更多的实现，其次保持声明序；每个候选的全部扩展都必须
  被请求启用。同宽纯搬运可以有多个等价编码；接受域互补或重叠都保留，
  由实际操作数与试编码选择，不按文件类别判断重复；
- 该形状一条都没有 ⇒ 生成物里 fail-closed `Unsupported`（不退化、不猜）。

整数返回、调用实参／结果、入口收参及间接对象搬运均在运行时选择；生成期仅判断形状存在。
MachineInst::make_reg_move 显式接收请求扩展，块参数、sret 指针保护及内联汇编复制同样传入。
其落点使用 MoveOperand::Virtual(RegClass) 或 Physical(PReg)，请求位宽独立传入；
不要求物理编号从零开始。寄存器候选按声明拓扑转换视图并试编码，编码失败继续尝试；
目的视图的写入范围不得超出原落点。虚拟落点要求候选覆盖该类全部可分配位置。
回填接口 set_reg_field 保留 PReg 的类别与编号，并返回 Result；多类槽选覆盖值宽的
最窄合法视图，不回退到默认 GPR。符号模板占位同样从槽的可编码集合中取得。
直接帧发射读取 CodeSink 的同一不可变集合，不读取宿主 CPU。向量搬运请求实际类型宽度，
隐藏指针请求地址宽度；间接收参用 param_bytes 精确访问，未知大小不能按固定向量档位猜测。
全部候选不可用时，诊断列出指令、数据宽度、扩展条件及实际请求宽度。

入口接收不要求存在 GPR 搬运；FPR、VEC、KReg 等独立文件均由实际物理候选决定。
私有溢出槽优先直接保存 ABI 来源，必要时遍历声明的 scratch，并保护普通及隐式输入。
每个暂存尝试包含寄存器复制和写槽，整体失败回滚后才尝试下一候选。槽的写入容量、
对齐及重载存储宽度必须一致；不以 scratch 的类别名称或列表位置决定资格。

当前 ABI 能力摘要、专用终结规则以及部分向量落点仍有独立限制；MoveTable 选择已接入扩展，
不代表寄存器文件、保存布局及所有 ABI 形态已经完成统一规划。

x86 的 `MOVSS`/`MOVSD`（共用 `fpr128` 槽）、riscv 的 `FSGNJ_S`/`FSGNJ_D`（共用 `fpr64` 槽）
正是"宽度只能写出来"的例子——槽分不出 32/64。三操作数形态（riscv `fsgnj.d rd, rs, rs`）
的**第三槽自动填成源**（额外的 `in` 寄存器槽都拿同一个源）；内存操作数当目的（store）也
自然成立（`mem:mem:out`）。守卫 `crates/frontend/forge-isa-dsl/tests/move_derive.rs`
（位宽是谱的数据 / 第三槽 / 缺搬运 fail-closed / 歧义报错 / 坏形状报错 / 发行谱零搬运角色）。

非搬运的角色条目有两种写法：

- `"call"` —— 裸声明：无限定，全 ISA 唯一（validate 强制）；

- `{ role = "callee_save", class = "fpr" }` —— **有寄存器类语义**的角色
  （v20 A6）：同一个能力在 GPR 与 FPR 上要用**不同指令**时分开申报，
  靠 `class`（`"gpr"`/`"fpr"`）区分，同类唯一。arm64 的帧内保存就是
  这种：`STURX` 裸声明管 GPR、`STURD` 声明 `class = "fpr"` 管 FPR（AAPCS64 的
  v8-v15 低 64 位必须由被调方保存）。**裸声明与该类的声明可以共存**——裸的那条是
  另一类的兜底，只有"同一个类声明了两条"才是冲突。

完整角色枚举（**语义角色**——操作数结构说不出来、必须人写的那部分）：

| 角色 | 语义 |
| --- | --- |
| `ret` / `jump` / `branch` | 返回 / 无条件跳转 / 条件分支 |
| `test` | 条件测试（Branch 的 test-cond 序列） |
| `push` / `pop` | 外置保存槽的可选实现；没有时用显式减栈与 spill 模板，布局仍由 `machine.frame.layout` 决定 |
| `frame_alloc` / `frame_free` | 帧分配 / 释放（`sp ∓ frame_size`；由生成器发射） |
| `frame_set` | 建立/恢复帧指针（`in`=源、`out`=目标，可带 imm） |
| `callee_save` / `callee_load` | 帧内保存/恢复寄存器（Reg[0]=值、Reg[1]=基址、Imm[0]=偏移）；可按寄存器类限定（`{ role = "callee_save", class = "fpr" }`：GPR/FPR 用不同指令时各申报一条，循环按寄存器类选） |
| `epilogue_jump` | 尾声跳转（缺省用 `jump`） |

直接和间接调用分别由 `[[lower.Call]]`、`[[lower.CallIndirect]]` 声明指令序列，
不再使用单指令 `call`／`call_indirect` 角色。`{callee}` 是当前函数符号的表键，
可放入标签或重定位立即数槽，不能参与整数运算；间接目标使用 `{0}`，不占 ABI 参数位置。
选中模板后，共享包装先搬运实际调用点的寄存器实参，再发射模板并搬运结果。
RISC-V 用连续 AUIPC／JALR 高低位重定位避免 JAL 的短调用范围；
`fixed_sequence` 范围只包含模板指令，普通调用的破坏集直接消费该调用点 ABI，
不得再用 `fixed_sequence.call` 指定另一份约定。辅助调用仍须显式声明自己的调用契约。

所有调用侧栈参数在 IR 合法化中物化，ISA 通过 `[[lower.OutgoingArgAddr]]`
形成调用点 SP 地址。标量使用有类型的 `Store`/`Fstore`，聚合用普通 `Load`/`Store`
精确复制对象字节，间接参数单独写目标宽度指针。旧 `arg_bytes_load`、
`arg_bytes_imm`、`arg_bytes_add` 三角色已删除；不保留固定 8 字节复制或角色别名。

> 入口和序言还需要角色描述保存操作；调用侧已经使用 IR 的类型与地址表达访存，
> 不再增加一套按角色挑选固定宽度指令的路径。
>
> **变参不再要角色**（v20 V6）：`va_start`/`va_arg` 由管线按约定数据展开成显式 IR
> （`forge-codegen/src/pipeline/va_expand.rs`），生成器没有变参专用臂、谱也不申报任何
> 变参能力（V4 时代的 `ptr_load`/`ptr_store`/`add_imm`/`fpr_narrow` 已删除）。

角色缺失 → 明确的 `Unsupported("<角色> 未声明")`，不再静默去查一个别的 ISA 的
指令名（v14 靠 `unwrap_or_else(|| "MOV_RM8_R64")` 兜底，共 16 处 x86 硬编码）。

byref/sret 的对象分配、复制和写回在合法化阶段完成，沿普通 Load/Store 及地址生成
规则发射；对象对齐和大小不由最大向量档位推导。`frame_addr` 角色已删除，旧声明报错。

**`reloc`**（引用名，v21 W8）：指令声明它用哪个 `[asm.reloc.<名>]` 表项；语义与绑定槽都在表里
（见下节）。生成器据此发 encoder 重定位臂，不按指令名特判。

**asm 占位符语法**：有 `ops` 时 `{名字}` 引用；助记符 = asm 首词（唯一事实来源，
无独立 `mnemonic` 字段）。`clobbers` 是显式隐式破坏寄存器声明（x86 shift 用 CL、
idiv 用 RAX:RDX、cqo 写 RDX），生成的 `MachineInst::clobbers()` 供 regalloc 避开。

## 多文件组合（`include` / `[[override]]`）

大 ISA（或"公共骨架 + 各扩展"）不必挤在一个文件里：

```toml

# riscv_fd.toml（根文件）

include = ["common/rv_base.toml"]        # 数组；相对**本文件**所在目录解析

[[override]]                             # 显式覆盖被包含文件里的某个键
key = "meta.version"
value = "18.0-fd"
```

合并规则（实现在 `forge_isa_dsl::loader`，单点、可测）：

- **include 序在前、根文件在后**：数组节（`[[lower.<op>]]`/`[[vectors]]`/`[[override]]`…）
  因此天然"先公共后扩展"；**表头即名字的节**（`[form.<名字>]`/`[inst.<名字>]`/`[pred.<名字>]`）
  的顺序按**合并文本里的出现位置**定（解析期按源文本序恢复声明序）；
- **表节合并**：`[meta]`/`[enum.<表名>]` 这类表跨文件合并，重复的
  `[表头]` 视为续写（同一节的键写在不同文件里是允许的）；
- **同名标量冲突报错**（消息带两个来源文件与 `include` 链），要用
  `[[override]]` 显式覆盖——取代"后出现的赢"这种隐式规则；
- **`[[override]]` 的 `key` 是点分路径**，逐层对应文本里真实出现的表头或键行
  （`meta.version`、`enum.csr.mstatus`），`value` 是新值；覆盖目标在所有文件里
  都不存在时报错（拼错的键不会静默生效）。要覆盖"写成内联表的条目"里的一项
  （如条件码的 `code`），把条目改写成子表：`[enum.cond.z]` 下 `code = 4` 才有
  可指的键行，`enum.cond.z.code` 才覆盖得到；
- **诊断指向真正写那一行的文件**：多文件谱的 `路径:行:列` 是合并后的来源映射，
  不是"合并文本里的第 N 行"；
- **递归深度上限 8**；同一文件被包含两次（含成环）报错；

- 生成物登记**所有来源文件**的 `include_bytes!`，改任一片段都触发重编译。

`include` 与 `[[override]]` 是**组合键**：合并后的文本里不再出现它们，因此模型
（`deny_unknown_fields`）看不到；若绕过加载器直接把裸文本交给解析器，校验会明确
报错而不是静默忽略（`forge-isa validate`/`isa_from_file!`/`expand_file` 都走加载器）。

`forge-isa fmt --merge <谱.toml>`（`--out <文件>`）打印/写出**合并后的单文件谱**——把
"多文件"折叠成一份可读、可继续编辑、可单文件分发的 TOML（夹具
`crates/backend/forge-codegen/tests/isa/include_root.toml` 就是活例子）。不带 `--merge` 的
`fmt` 是**规范形态**整理（只归一空白，见下文「工具链」）。

## 重定位表 `[asm.reloc.*]`

```toml
[asm.reloc.abs64]              # 表头 = 重定位名；指令引用：reloc = "abs64"
semantics = "absolute"         # 地址语义：absolute / pc_relative / got；TLS位置使用独立语义名
operand = "imm64"              # 绑定到哪个操作数槽（须是 imm 槽）
addend = 0                     # 可选：重定位值的链接期加减（缺省 0）

[asm.reloc.pcrel_hi]           # riscv 的 %pcrel_hi/%pcrel_lo 对（patcher 按 opcode 分写位段）
semantics = "pc_relative"
operand = "imm20"

[asm.reloc.call26]             # **仅命名形态**（v27 M6-98）：省略 operand = 只给该指令的
semantics = "pc_relative"      # **label 槽**的外部引用起语义名（arm64 BL）；
                               # 对象层按目标约定的 [link.<format>] 查链接器重定位类型

[asm.reloc.abs_g0]             # **指令字补丁**（v27 M6-112，A64 的 MOVW 族）：
semantics = "absolute"         # 16 位立即数嵌在 4 字节指令里 ⇒ 重定位项指向**指令起始**、
operand = "imm16g0"            # 补丁宽度 = 4（链接器按 MOVW 类型改写 [20:5] 位段）。
width = 4                      # 可省略；显式值必须与指令字长一致
fixup = "inst"
```

| 编码形态 | fixup 落点与宽度 | PC 基准 |
| --- | --- | --- |
| fixed／mixed | 指令起始，完整指令字长 | 指令起始 |
| prefix_scan | 尾部连续立即数字段，声明的字段字节数 | 字段末尾 |

width 与 fixup 均可省略，从编码形态推导；显式声明必须与编码一致。
例如 AArch64 的 16 位 MOVW 立即数嵌在 4 字节指令中，重定位宽度为 4；
x86 的连续 imm64 重定位宽度为 8。链接器类型号仍由目标约定的链接表提供。

- 省略 operand 时，该指令必须带 label 槽。内外部引用都保留语义名、via 与 addend，
  外部引用保存 Function 身份；函数内绝对标签保存 CodeOffset，最终布局后求值。
  对象层按目标约定的格式与语义名查链接器类型，不按 ISA 名特判。
- fixed／mixed 的 RelocPatcher 直接匹配 opcode、固定字段与语义名，按声明位段写入，
  不经过解码器。因此零立即数的 MOV／NOP 别名不影响重定位。框架先计算
  S+A 或 S+A-P+adjustment，addend 只计一次；补丁器只编码数学值，失败不修改原字节。
- via 先用声明的 immfn.expr 转换数学值，再检查槽的取值范围与 unit。
  例如 RISC-V 的 hi = ({0} + 0x800) >> 12、lo = (({0} & 0xfff) ^ 0x800) - 0x800；
  pcrel_lo 的 addend=4 将相邻 ADDI 的基准修正到 AUIPC。
  链接算术采用 checked i128，不把完整无符号地址强转为 i64。
- 指令侧只引用 reloc 名称。GlobalAddr 的机器操作数仍暂用负编号传递身份，
  进入字节编码前清为零，产物保存 Global 身份，不再制造 G{id} 字符串。
- 校验表项名字、槽、指令引用和语义；编码阶段检查字段范围、位段覆盖、缩放和对齐。
  GOT 地址槽通过 `got` 明确保留；TLS 的链接语义仍须目标独立提供。

`CompileOptions::with_relocation_model` 捕获 `Static` 或 `Pic`，默认使用 `Static`。
指令选择可写 `when = "relocation == \"pic\""` 或
`when = "format == \"elf\""`；集合比较同样接受具名值（`format in ["elf", "macho"]`）。
对象格式的名称为 `none`、`elf`、`coff`、`macho`、`xcoff`，不从 triple 猜测。

`semantics = "got"` 表示引用保存完整符号地址的 GOT 槽，必须同时声明
`pc_relative = true` 或 `false`；旧 `got_relative` 语法已删除。
对象出口使用链接器的 GOT 重定位；JIT 按目标指针字节数、对齐和数据端序创建槽，
再按所声明的基准计算字段。addend 修正引用位置，不重复加到槽内地址。
代码和槽在同一最终映射内完成链接并一起撤销写权限，失败不会发布部分模块。

普通相对地址可用 `page_bits` 指定两端地址的对齐粒度，缺省0，取值小于64。
先分别对齐 `目标+addend` 与 `字段地址-adjustment`，再求差；对差值再取页会
错误处理跨页借位。页粒度属于目标链接契约，与系统内存页大小无关。生成的
编码能力仅消费数学值，`via` 再选取字段位，不能重新计算目标地址或PC。
绝对地址与TLS位置拒绝非零 `page_bits`；普通对象Generic出口对页地址要求
原生类型映射，不能将其误写成普通Relative。

TLS 位置使用 `tls_thread_offset`、`tls_module_offset`、`tls_got_thread_offset`、
`tls_got_dynamic_index`、`tls_got_module_index`、`tls_got_descriptor` 和
`tls_descriptor_call`。四种 GOT 位置必须声明 `pc_relative = true` 或 `false`，
因为槽内容不能决定指令采用 PC 还是 GOT 基址寄存器。直接偏移和调用标记
只接受无 PC 基准；直接absolute／pc_relative语义已有基准，不接受重复声明。
TLS 位置进入独立 RelocKind，普通 JIT／guest 链接器在查询符号前拒绝；
ELF 对象必须引用已声明的 TLS 符号并提供目标 Native 链接类型表。
这些声明建立字段协议，目标仍须实现线程指针及完整动态调用序列。
当前 x86 ELF 及无对象目标的 JIT PIC 使用 RIP 相对 GOT 读取，static 使用 MOVABS；COFF 使用映像基址
重定位。AArch64 ELF LP64 PIC使用ADRP+LDR取同一GOT槽，页基准为12位，页内
LDR字段按完整槽地址投影；32位指针与其他格式须独立实现目标能力。其他目标必须
声明满足模式的取址能力，ELF／Mach-O PIC 的直接绝对代码引用被拒绝。

只读数据是否包含指针与可变性分别记录。对象出口在归约数据表达式后，按实际重定位
字段选择 `object::write::StandardSection::ReadOnlyDataWithRel`；ELF 使用 `.data.rel.ro`，
链接器将其收集进 `GNU_RELRO`，装载器应用重定位后撤销写权限。纯常量或符号抵消后
没有实际重定位的对象仍进入普通只读段。标准段映射由对象编码器提供，不按架构名分派。
COFF 保持 `.rdata`；JIT 数据在完成全部引用后统一封闭权限。

## `[asm.pseudo.<名>]` — 汇编器伪指令（表头即名字）

汇编期的**文本级**多指令展开（`.equ`/`.macro` 的结构化兄弟）：不碰编码器、不碰 lowering。

```toml
[asm.pseudo.li]
asm  = "li {rd}, {imm}"         # **书写规范**：首段首词是分派键，`{名字}` 就是参数
emit = [                        # 至少一行；每行都是普通汇编文本
  "lui {rd}, (({imm} + 0x800) >> 12)",
  "addi {rd}, {rd}, ((({imm} + 0x800) & 0xfff) - 0x800)",
]
```

**表头就是名字**（v21 W7）：非空、唯一即可——它不必出现在写法里，也**不参与匹配**。
分派看**写法**：`asm` 首段的首词是分派键，运行时按它选候选（同一分派键下可以有多条写法，
按声明序逐个试）。
**参数表就是 `asm` 里的 `{名字}`**（按首次出现序）——没有第二份 `params` 清单：
声明与引用只有一处事实源，名字对不上是**校验期错误**而不是运行期静默错替换。

汇编 `li x10, 0x1234` 时：按 `asm` 的**字面段**切实参（`,` 是模板写死的分隔符，
`li x10, (a + b)` 里的括号逗号不受影响）→ 逐行把 `{参数}` 换成实参文本 → 展开出的每
一行交给**同一套汇编器**装配。字面分隔符少一个 / 多一段 / 尾部多东西都**当场报错并
回显写法**（`伪指令写法 'li {rd}, {imm}'：缺 ','`）；展开行自己装配失败时，
错误里点名**是哪一行展开出来的**。

| 规则 | 说明 |
| --- | --- |
| 算术 | emit 行里的表达式由**既有表达式求值器**求值（`+ - * / % << >> & \| ^ ~`、括号、`.equ` 符号；**C 式优先级**）——本能力不引入新的表达式语言 |
| 括号 | 实参是**文本**：`{imm}` 参与算术时请自己加括号（`({imm} + 0x800)`），否则会撞上运算符优先级 |
| 嵌套 | emit 行可以是**别的伪指令**（递归展开，深度上限 16 防自引用成环） |
| 单条 API | `assemble()` 只接受展开成 **1 条**指令的伪指令；多条要用 `TargetAssembler::parse_insts`（整段汇编），错误消息会指引 |
| 校验 | **表头（名字）唯一**（v21 W7：`[asm.pseudo.<名>]` 重复表头由 TOML 自身拒绝）；`asm` 非空、**字面开头**、占位符之间要有字面分隔；**分派键不得与任何指令模板的前导字面重名**（伪指令展开先于指令扫描，重名会把那条指令的写法吃掉）、两条伪指令的 `asm` 不能完全相同（后者永远命中不到）；emit 行首必须**接得上某条指令模板**（比前导字面的 token，与扫描器同一份词法——不是"按空白切词查助记符"）、或是别的伪指令的写法、或 `[meta].directive_prefix` 开头的伪操作；`{…}` 必须是 `asm` 声明过的参数，且每个参数都得用到 |

零操作数的伪指令也合法（`asm = "pause"`，参数表就是空的）。同一个名字在 `asm` 里出现
两次表示**前后必须写成一样**（`li {x}, {x}` 这种对称写法，汇编期校验）。

未实现（如实记录，不做半成品）：按谓词分派同名多条（汇编期没有 IR 属性可判，
需要多种展开时用不同的伪指令名）；`pseudo_fold`（反汇编折叠回伪指令）——
那是指令级模式识别，与树型匹配（`match` 字符串）是同一类问题，另立片。

riscv 的 `li` 就是本能力的实际用例：`li x10, 0x1234` 展开成 `lui x10, 1`（0x00001537）
与 `addi x10, x10, 0x234`（0x23450513）两条指令，与 lowering 里 `Iconst` 用的
`{iconst_hi20}`/`{iconst_lo12}` 完全同一套算术。x86 用同一机制表达 SSE 的八个经典比较
谓词别名（`cmpltps XMM2, XMM1` → `cmpps XMM2, XMM1, 1`）——**一行别名换一行指令**，
不新增 32 条指令、也不引入第二套分派逻辑。

## 声明注释（`doc`，可选）

`[inst.<名>]`、`[form.<名>]` 以及 `[family.<名>]` 上都能写 `doc`。它进**生成物**
（`Inst` 变体上的 `#[doc = …]`，rustdoc 可见），也进 `forge-isa insts`/`explain` 的 `doc` 列。
三处都可以不写；都不写时生成物一字不加。

**继承顺序**（从高到低）：

1. `[inst.<名>].doc`——指令自己的；
2. family 的 `doc`——展开时写进**每一行**的 `doc`，宏参数使用 `${cc}`，不与文档派生占位符混用；
3. `[form.<名>].doc`——`form = "…"` 的指令**共享**那一份（少写重复注释就靠它）。

**插值**：下面这组是全部可用的键，写别的**报错**（注释没有第二个消费者，拼错必须当场暴露）。

| 占位符 | 含义 |
| --- | --- |
| `{name}` | 指令名（`[inst.<名>]` 的表头） |
| `{form}` / `{family}` | 编码形式名 / 族名；这条指令没有 ⇒ 报错 |
| `{width}` / `{data_width}` | 指令字长（位）/ 数据宽度（位）；没写 ⇒ 报错 |
| `{ops}` | 操作数名列表（逗号分隔） |
| `{<操作数名>.slot}` / `.width` / `.class` | 该操作数用的槽名 / 槽声明的宽度（位）/ 寄存器类 |

字面花括号写 `{{` / `}}`。多行注释在 TOML 字符串里写 `\n`（生成期按行拆成多条 `#[doc]`）。

```toml
[form.RR]
doc = "寄存器-寄存器形态：{ops}"

[family.ALU]
form = "RR"
doc = "{name}：{dst.width} 位 {family} 运算（{ops}）"
asm = "alu {dst:gpr:out}, {src:gpr}"
rows = [ { inst = "ADD_RM_R" }, { inst = "SUB_RM_R" } ]
```

## `[family.<名>]` — 指令族（统一 ASM 模板宏）

条件分支可用 `label_sequence` 声明超距时的完整长形式，族行同样支持。例如：

```toml
label_sequence = {
  insts = ["BNE {src}, {src2}, {skip}", "JAL X0, {target}"],
  labels = { skip = 2 }
}
```

`{src}` 等名字来自原指令的 `asm` 操作数声明；`labels` 的值是子指令边界编号，
末尾也是有效边界。局部偏移按实际编码长度计算，不使用固定字节数或宿主位宽。
编译器先发原始短形式，用正式重定位补丁器检查完整布局，再单调扩展无法编码的分支。
每轮同步生成源码行和 CFI，最终只交付收敛布局。数字汇编的 `encode` 保留原单指令。

原操作数必须只读转发且保留类型、寄存器准入目录、条件银行和立即数单位；子指令不能
添加内存、系统、返回、真实调用 ABI 或未声明的 CPU 扩展。显式物理写和子指令隐式写
提前合并进原指令的破坏集。RISC-V 的六种条件使用反转条件加 `JAL x0`；其长形式仍受
`JAL` 的 ±1 MiB 位域限制，超出时返回带实际位置的错误。参考
[LLVM 21 BranchRelaxation](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/CodeGen/BranchRelaxation.cpp)。

共享的 `asm` 只写一次，`rows` 为各个变体提供参数。公共指令属性直接放在族内，不再使用
`body`、`params` 或族级 `vary`；`lowering.vary` 不受影响。

```toml
[family.ALU_MR]
form = "MRR_MEMREF_SEG"
opsize = "auto"
asm = "${mn} {mem:mem:${role=inout}@rm#1}, {src:${ty=gprx}@reg#0}"
rows = [
  { inst = "ADD_MR", mn = "add", match = { opcode = 0x01 } },
  { inst = "SUB_MR", mn = "sub", match = { opcode = 0x29 } },
  { inst = "CMP_MR", mn = "cmp", role = "in", match = { opcode = 0x39 } },
]
```

一行生成一条指令，`inst` 必填且在整个 ISA 中唯一。**展开后的实例排在全部手写 `[inst.*]`
之后**；族与族之间、行与行之间保持源码顺序（`forge-isa insts` 里带 `template=` 的行就是
这个顺序）。所以解码分派先看手写指令、再看族实例：族与手写指令的编码重叠时，不论
`[family.*]` 写在文件的哪里，都是手写指令优先——要让族赢，把那条手写指令也并进族里
（或反过来），别靠挪动节的位置。
族名只用于组织和诊断，**不会自动成为 `group`**。需要多态引用时显式声明 `group`。

### 参数与操作数各用一套边界

| 写法 | 含义 |
| --- | --- |
| `${mn}` | 从当前行读取宏参数 |
| `${inst.lower}` | 当前实例名转小写；助记符同名时无需另写 `mn` |
| `${role=inout}` | 就地声明默认字面文本，当前行可以覆盖 |
| `{dst:${ty}:${role}@rd}` | 宏展开后再解析操作数声明 |
| `{rd}` | 操作数引用，不是宏参数 |

参数名使用字母或下划线开头的标识符，后续允许数字；唯一转换为字符串的 `.lower`。
名称、槽类型、角色、绑定字段及 `#序号` 都可参数化。默认值是 `=` 后到 `}` 前的字面文本，
不引用其他参数；同名参数在整个族内只能声明一次默认值，其他位置使用 `${参数}`。
默认值先统一收集，因此使用位置可以早于声明位置。

取值顺序为：**行内显式值 → 就地默认值 → 缺参报错**；空字符串是显式值。
默认值只用于宏求值，不自动增加指令属性。共享属性本身也不是隐式参数来源。

### 片段、类型和属性覆盖

```toml
[family.EXTRA]
form = "R"
opcode = 0x33
asm = "${mn} ${operands}"
rows = [
  { inst = "ONE", mn = "one", operands = "{rd:r32:out}" },
  { inst = "TWO", mn = "two", operands = "{rd:r32:out}, {rs1:r32}" },
]
```

上例假定 `R` 与 `r32` 已声明。插入片段不再执行宏，不提供循环、条件或递归语言；
最终文本仍须通过槽、角色、字段绑定、编码顺序和别名一致性校验。

- 公共属性中的字符串统一支持宏。整值 `opcode = "${op}"` 保留参数的 TOML 类型；
  混合文本只接收标量，不能把表或数组偷偷序列化成文本。
- 行内的合法指令属性**始终保留**，即使模板引用了它。例如 `word_size` 被引用后仍参与宽度分派。
- 其他行键必须被共享模板引用，否则报未知参数。无需额外参数表，也不根据 `body` 的键猜测身份。
- 行属性覆盖公共属性；表递归合并，数组及标量整体替换。行值是数据，不执行其中的宏。
- 行内不能覆盖 `asm`。形状差异用片段参数；`asm` 数组表示**同一变体的汇编别名**，
  不产生变体或排列组合。整值宏也可以提供这个数组。

`doc` 中的 `${参数}` 在族展开期处理；原有 `{name}`、`{ops}`、`{dst.width}`
仍由文档派生机制处理，互不混淆。

### 诊断与迁移

缺参、重复默认值、未知参数、非法转换及展开后的非法操作数都会报错；诊断包含族、
具体变体及模板来源。旧式 `{参数}` 不再参与族插值。

`forge-isa migrate <谱> --out <新谱>` 会提升旧公共属性、转换参数并提取共享 ASM。
相同形状优先共享助记符、名称、类型、角色及绑定；不同形状保留为
`asm = "${variant_asm}"` 加行内完整片段，不改指令顺序或编码语义。
迁移保留注释，对已经迁移的谱保持幂等。

**实测收益（三 ISA 统一迁移，2026-09-19）**：

| ISA | TOML 行数 | 三种机制 | 指令数 | 验证 |
| --- | ---: | --- | ---: | --- |
| arm64 | 871 → **891（+2.3%）** | families 0 / aliases 0 / 族 32 | 89 | 生成代码**逐字节相同**、黄金 12+6、矩阵 23/175/0 |
| riscv64 | 1,899 → **1,802（−5.1%）** | families 4 / 模板 15 → **族 19** | 116 | 每函数 token 多重集相同（只差顺序）、黄金 12+4、矩阵 131/67/0 |
| x86 | 3,887 → **3,678（−5.4%）** | families 10 / aliases 23 / 模板 1 → **族 11** | 197 | 每函数 token 多重集相同、黄金 61 例、矩阵 195/3/0 |

arm64 略增是**换来的**：原先 2 行指令用"平行数组按列 zip"（`params`）写得极紧凑，但列间
必须逐行对齐、加一条变体要改 3 个数组；现在一行一条指令自解释，代价是每条模板多 2 行。
riscv/x86 则是净减：原先的族变体块（每个 2–3 行、只能覆盖 `fields`/`opcode`/
`roles`）折成一行。

x86 只降 1% 的原因：x86 剩余的同 asm/同 ops 组差在**编码键**（`form` 预设有无、`opsize`、
内联 vs preset），那是不同编码而非可参数化的取值——统一它们属于语义重构。

## 结构化谓词

纯 TOML 数据的小型谓词语言（无字符串）：`and` / `or` / `not` / `eq` / `ne` /
`lt` / `le` / `gt` / `ge` / `in`，操作数属性引用，求值实现见
`crates/frontend/forge-isa-dsl/src/dsl/pred.rs`（lowering 经 `gen_lowering_attrs`
求值，谓词 false → 该规则不匹配，落入下一条或 Unsupported）。`in`（S2）=
集合成员：`in = [attr, [v1, v2, ...]]`。

可用属性（lowering 时由 IR 层求值）：

| 属性 | 语义 |
| --- | --- |
| `rd` / `rs1_width` / `rs2_width` | 结果/操作数 1/2 的宽度（标量 = `bits()`；向量 = `size_bytes()*8`） |
| `rd_vec` / `rs1_vec` | 结果/操作数 1 是向量时为字节数（`Some(size_bytes)`），标量无此属性 |
| `elem` | 元素类型 id（F32=1、F64=2、I32=3、I64=4、I8=5、I16=6；向量经 `element_type()`） |
| `cond` | 比较条件 id（Fcmp→fcmp_id、Icmp→icmp_id；setcc/cmovcc 与树型匹配的 `when` 用；模式中读子树内 Icmp/Fcmp） |
| `imm0` | `current_immediates[0]`（Vextract/Vinsert/Vsplit 的 lane 索引；**AtomicRmw 的 op 判别值**：Xchg=0/Add=1/Sub=2/...） |
| `iconst` | 当前指令常量池解析出的**真值**（signed i64；与 `imm0` 的"池索引"区分） |
| `atomic_width` | 当前原子整数/指针访问的精确位数，由目标 TypeStore 中的值类型给出；不足对齐、非整字节整数和浮点/向量为 None。与地址寄存器宽度无关 |
| `atomic_order` | 经 AtomicInfo 校验的内存序：unordered=1、monotonic=2、acquire=3、release=4、acq_rel=5、seq_cst=6；非原子为 None |
| `atomic_failure_order` | Cmpxchg 失败读取的独立内存序：monotonic=2、acquire=3、seq_cst=6；其它指令为 None，不能与成功序按编号比较强弱 |
| `atomic_acquire` | 成功或失败读取是否要求 acquire，值为 0／1；非原子为 None |
| `atomic_release` | 成功写入是否要求 release；任一路径 seq_cst 时保守加强成功写入，值为 0／1 |
| `atomic_seq_cst` | 成功或失败路径是否要求 seq_cst，值为 0／1；非原子为 None |
| `atomic_scope` | 经 AtomicInfo 校验的同步范围：跨线程=0、单线程=1；非原子为 None |
| `[pred.<名字>]` 声明的名字 | 见下节（值 = 1/0） |

### `[pred.<名字>]` — 给谓词起名字

同一个条件在多条规则里重复时，用 `[pred.<名字>]` 起个名字（一次声明、多处引用）：

```toml
[pred.is_64]
expr = "rs1_width == 64"

[[lower.Iadd]]
when = "is_64 == 1"
insts = ["ADD64 {out}, {0}, {1}"]
```

- `expr` 就是上面那套结构化谓词（同一份语法与校验）；派生属性取值为 **1（真）/0（假）**，
  所以用 `eq`/`ne`/`in` 引用它；
- **派生只能引用核心属性**（不支持派生引用派生）：属性名出现在值位置的代换语义
  （`eq = ["a", 0]` 该展开成什么？）并不唯一，故直接拒绝并给出提示；
- 名字**不得与核心属性重名**（否则静默遮蔽）；名字可以出现在 `vary` 里——与核心属性
  一样自动追加 `eq = [名字, 行值]` 到 `when`；
- 依赖属性缺失时该派生为**假**（与核心属性"未知即假"一致）；展开在解析期完成，
  生成期的谓词判定逻辑一行未改（没有 `[pred.<名字>]` 时生成的属性表与引入前逐字相同）。

## `[[lower.<op>]]` — 指令选择与树模式

> 现面：`[[lower.<名字>]]`（**表头即名字、同名可多块**） —— 名字是终结 op ⇒ 终结序列；
> 写了 `match` ⇒ 树模式；其余 ⇒ op 规则（名字就是 op 名）。
> **`op` 键与名单机制已删除**（口径：一个名字一块，复用交给 `[family.*]`/`vary`）。
> 下面的例子都是现行写法（一个名字一块；写了 `match` 就是树模式）。

### 固定物理片段的后期连续编码

某些链接松弛序列必须连续。参考 [LLVM 21.1 AArch64 TLS lowering](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/Target/AArch64/AArch64ISelLowering.cpp)
对 TLSDESC 的后期整体展开约束，op 规则可用 `fixed_sequence` 指定 `insts` 的非空半开范围。
该范围在分配前成为一条机器指令，编码器再连续发射其子指令；spill 和 reload 只出现在范围外。
范围按模板行从零编号；`insts` 内的注释和空行仍计入模板范围，但不发射机器指令。
校验与封装共同换算到实际指令索引，注释不会改变物理片段或吞入结果搬运。

```toml
[[lower.TlsAddr]]
insts = ["DESCRIPTOR R0, {global}", "RESOLVE R1, R0", "MOV {out}, R1"]
fixed_sequence = { range = [0, 2], call = { clobbers = ["R0", "R1"] } }
```

这是外部测试目标的声明示例。片段内的寄存器必须是已声明的物理身份；虚拟输入、
输出和临时值在片段外搬运。生成器拒绝虚拟绑定、未声明的控制流、返回、嵌套片段和无效范围。
访存可用显式固定基址的指令表达；当前片段不接受 `mem` 复合操作数。

包含调用时必须给出 `call`：普通解析器使用 `call = { abi = "实际被调方约定" }`，
特殊保存协议使用 `call = { clobbers = ["物理寄存器名"] }`。两者只能选择一项，
显式空 `clobbers = []` 表示完整保存契约，不能退回当前函数的破坏集。
序列自身的写入和隐式破坏另行保留；所有身份、位范围、字长和端序均来自目标声明。

原子预留循环可用 `branches = [[来源行, 目标边界], ...]` 声明局部分支。
来源必须是范围内具有唯一 label 的分支指令；目标可指向范围内或末尾边界。
模板 label 使用 `0` 占位，禁止外部符号及重定位。来源与目标同样按模板行投影，
实际偏移由分配后的各子指令编码长度计算；定宽与混合字长相对当前指令，
`prefix_scan` 相对该分支指令末尾。字段范围、编码单位及编码长度变化均会受检。
这一约束参考 [LLVM 21.1 RISC-V atomic expansion](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/Target/RISCV/RISCVExpandAtomicPseudoInsts.cpp)
的后期展开原则；具体 LR／SC、固定寄存器与内存序仍由目标声明提供。

编译发射逐条检查子指令需要的扩展。整个片段使用同一发射事务；任一子指令失败，
已有字节、重定位、标签和 CFI 均保持原状。纯编码与反汇编仍可展开各子指令。
片段发射通过不表示某个系统已经具备 TLS 解析或共享库互操作能力。

### 分支终结序列与 ABI 返回值交付

Jmp／Br 的指令序列写在终结层，因为目标块号只有该层可见：

```toml
[[lower.Jmp]]
insts = ["JMP_REL32 {target}"]                     # {target} = 目标块号

[[lower.Br]]
insts = ["TEST_RM_R {cond}, {cond}", "JCC_REL32 {cc}, {false}", "JMP_REL32 {true}"]
# {cond} = 条件寄存器（lowering 把 IR 条件值绑上去）；{cc}/{cc_inv} = [enum.cond] 反查；
# {true}/{false} = 两个后继块号

# 同名多块 = 候选序列，按 priority 降 → when 叶子数降 → 声明序裁决，首个命中者发射。
[[lower.BrCmp]]
when = "rs1_width >= 32 && iconst in -2147483648..=2147483647"
insts = ["CMP_R_IMM32 {lhs}, {iconst}", "JCC_REL32 {cc_inv}, {false}", "JMP_REL32 {true}"]

[[lower.BrCmp]]
insts = ["cmp {rhs}, {lhs}", "JCC_REL32 {cc_inv}, {false}", "JMP_REL32 {true}"]
# 条件值由同块单 use 的 Icmp 定义时，驱动跳过 Icmp 的常规 lowering，
# BrCmp 直接比较 {lhs}/{rhs}；{cc}/{cc_inv} 是 Icmp 条件及其逆；{true}/{false} 同上。
# 只融合比较操作数位宽 >= 16 的情况；窄宽度比较（如 i8）交回谱的专用窄规则。
# BrCmp 必须保留一条无 when 的兜底序列（融合时 Icmp 已跳过，不能回落普通 Br）。
# 终结 when 可用属性：cond（Icmp 条件码）、rs1_width / cmp_width（左操作数位宽）、
# rs2_width（右操作数位宽）、iconst（右操作数为 Iconst 时的池常量值）；
# 模板里的 {iconst} 直接读取该常量（每条终结符开始先重置常量索引，无右常量时为 None）。
```

返回分为值交付与尾声：值交付读取物化后的函数 ABI 计划，将每个 Return 操作数
与完整 PReg 一一对应。单值、多值、浮点、向量及指针均调用 MachineInst::make_reg_move；
源分配池、目的物理视图、实际对象位数和目标扩展共同决定可用的搬运指令。
后端沿已有搬运声明提供能力，无需另建返回模板或在核心登记寄存器文件。

每个对象的大小来自类型描述，向量使用总字节数，不以指针位宽或栈槽大小兜底。
Return 值数与计划寄存器数不一致、缺少描述或没有满足约束的搬运指令均报错。
间接结果必须先物化为普通访存与 void Return；发射不再构造对象副本或结果缓冲。
约定要求回送地址时，读取受分配器保护的指针值与 hidden.sret_echo，使用同一搬运能力。
尾声负责恢复寄存器及发射实际返回指令，其后端声明保持独立。

破坏性更新：删除 lower.Ret、RetWhen、move／movef 及 ret／retf／retN 系列占位符。
旧声明直接拒绝，不保留兼容分支。Switch／Unreachable／Invoke 的专用终结模板仍未开放。

### 一条规则的形状：op + 条件 + 发射序列

一条规则 = **op + 条件 + 发射序列**；同 op 的多条规则按
(`priority` 降, 谓词叶子数降, 声明序升) 裁决，第一条命中的赢（见下「裁决序与死规则」）。

```toml
[[lower.Copy]]
insts = ["mov {out}, {0}"]

# 同一序列要覆盖多条同形 op ⇒ **各写一块**（旧写法是 `op = ["Copy", "Uextend", …]` 名单，
# 已删除）；x86 用它给 Copy/Uextend/Freeze/Ptrtoint/Inttoptr 等 6 组去重。
[[lower.Uextend]]
insts = ["mov {out}, {0}"]
```

`op` 由**表名**给出（`[[lower.<Op>]]`）；同一 op 的多条规则就是**多个同名的块**（TOML 数组），
按 (`priority` 降, 谓词叶子数降, 声明序升) 裁决，第一条命中的赢（见下「裁决序与死规则」）。
多条同形 op 要共用一份序列时**各写一块**（旧写法 `op = [...]` 名单已删）。

> **为什么只有这一个新键**：方案里还提过 `lowering.emit` 表形式（`inst`/`let`/`select`/
> `switch`）与 `[[sequences]]` 共享序列。实测（2026-09-21，先按 `vary` 展开成具体规则再判定
> 等价）：结构化 emit 的表只值 ~5%（族式 op 的规则在**多个属性上**同时分派，表格并不会更短），
> `[[sequences]]` 的长序列**跨 op 复用为 0**（x86 88 条长序列里 0 条与别的 op 相同）。
> `vary` 已经覆盖"同一模板按行代入"的绝大多数形态，再加第二个参数化机制只会增加使用负担
> ——因此**不做**（结论与数据记在方案 §7 的 S5 进度里）。

```toml
[[lower.Iadd]]
insts = ["movrr {out}, {0}", "add {1}, {out}"]
```

**指令怎么引用**：`insts` 行首是**该指令的声明名（`[inst.<名字>]` 的表头）或它声明的
`group` 别名**（`ref_to_infos` 按这两个键建表）——**不是** asm 模板的首词：模板可以操作数
前置（`asm = "{dst} = {src}"`），DSL 也不按空白切词推助记符。发行谱里的 `group` 只是**恰好**
取了助记符风格的短名（x86 `ref = "mov"`）。同一引用名多条形状（如 `add reg,reg` 与
`add reg,imm`）由生成器按**操作数 token 签名**自动消歧（reg/imm/mem/cond/label；
`[n]` 剥括号为内存基址=reg；数字字面量兼容 imm/cond）；仍多候选时再按**字面段
一致性**（模板 vs asm 的内存括号）过滤。

**宽度分派**（`when` 谓词按 IR 类型选 32/64 位指令）：i32 操作数须用 32 位指令，
否则 64 位 load/store 会读写相邻 i32 栈槽（槽距 4 字节）——Load/Store/Icmp 均按
`rd`/`rs1_width` 分派：

```toml
[[lower.Load]]
when = "rd == 32"
insts = ["mov_mem32 {out}, [{0}]"]
[[lower.Icmp]]
when = "rs1_width == 32"
insts = ["xor {out}, {out}", "cmp32 {1}, {0}", "setcc {out}, {cc}"]
```

显式 `dispatch = "rs1_width"` 可按首条指令所属重载族的 `word_size` 展开规则。
同一序列中的所有重载族均选择对应宽度；某族缺少该档时报错，非重载指令保持原样。
匹配完整行首指令名，不按字符串前缀替换；没有 `dispatch` 或 `when` 已含该分派属性时不自动展开。
比较结果是 i1，浮点精度必须读取源操作数宽度，不能用结果 `elem` 判断 f32／f64。

**`vary` 参数化行表**（S2）：各列表**等长**，按下标 zip 成行展开成多条具体规则。
键在 `PRED_ATTRS` 里（`rd`/`rs1_width`/`rs2_width`/`rd_vec`/`rs1_vec`/`elem`/
`cond`/`imm0`）→ 该行自动追加 `eq = [键, 值]` 到 `when`，**且**可在模板里用
`{键}` 引用；否则是纯替换变量。消除"一个 op 一堆只差助记符的规则"：

```toml

# v14：8 条 Vadd（4 elem × 2 宽度）→ v15：2 条

[[lower.Vadd]]
vary = { elem = [1, 2, 3, 4], m = ["vaddps", "vaddpd", "vpaddd", "vpaddq"] }
insts = ["{m} {out}, {0}, {1}"]

[[lower.Vadd]]
vary = { elem = [1, 2, 3], m = ["addps", "addpd", "paddd"] }
insts = ["movaps {out}, {0}", "{m} {out}, {1}"]

# Fcmp 32 条（16 cond × 2 elem）→ 4 条

[[lower.Fcmp]]
vary = { cond = [1, 2, 4, 7, 8, 11, 14, 15], k = [11, 10, 5, 7, 3, 4, 2, 6] }
insts = ["xor {out}, {out}", "comiss {0}, {1}", "setcc {out}, {k}"]
```

`in` 集合谓词消掉 33 组纯重复：

```toml
[[lower.Cvtf2i]]
when = "rs1_width == 64 && elem in [3, 4]"
insts = ["cvttsd2si {out}, {0}"]
```

**特异性排序**（S2，去掉声明序依赖）：候选按 `(priority 降, 谓词叶子数降, 声明序
升)` 裁决（见 `IsaModel::lowering_by_op`）。`priority`（可选，缺省 0）只在"故意让
更宽的规则赢"时用（x86 `Vextract` 的 lane 0 快路径）。编译期报两类错：**重复**
（同 op 且规范化后谓词相同）；**死规则**（谓词被更靠前且更宽的规则完全包含，判定
域 = 每属性闭区间集合，含 `or`/`not` 记为 Opaque 跳过）。

符号化操作数（每条 `insts` 是直线指令序列，同 op 多规则用 `when` 谓词 if-else-if
链分派，无 when 的规则 = 无条件兜底）：

| token | 语义 |
| --- | --- |
| `{out}` / `{out2}` | 结果（out2 = 第二结果，如溢出 flag；rd2 预绑定） |
| `{N}` | 第 N+1 个 IR 操作数（`{0}`→rs1、`{N}`→rs{N+1}）——**动态编号，任意上限**，3+ 操作数指令照常支持（lowering 预绑定 rs1..=rsN 按模板实际最大编号生成） |
| `{g}`、`{gN}` | 临时 GPR XReg（模板级预分配，变量 `__g`/`__gN`） |
| `{f}`、`{fN}` | 临时 FPR XReg（变量 `__f`/`__fN`） |
| `{iconst}` / `{fconst}` | 常量池整数/浮点位模式（`current_const_index`） |
| `{iconst_f0}`..`{iconst_f3}` / `{fconst_f0}`..`{fconst_f3}` | 位模式的 16 位分片（低位序 f0=[15:0]…；A64 用 `movz+movk` 造任意 64 位常量，v27 M6-98/M6-102） |
| `{off}` | `ctx.current_offset`（StackAddr 帧偏移，已平移 callee_saved） |
| `{off_f0}`..`{off_f3}` | 同上偏移的 16 位分片（低位序 f0=[15:0]…；A64 用 `movz+movk` 造任意 64 位偏移，v27 M6-98） |
| `{alloca}` | `ctx.current_alloca_offset`（Alloca 栈槽偏移） |
| `{imm0}` / `{imm0_sub4}` | `current_immediates[0]`（lane 索引；sub4 = 值-4） |
| `{vconst_lo2}` / `{vconst_lo}` / `{vconst_hi}` / `{vconst_lo_hi}` / `{vconst_hi_hi}` | 连续 8 字节片段：依次为偏移 0／0／8／16／24，按常量池端序解释，不交错元素；更宽偏移使用 `vconst_bytes(offset, bytes)` |
| `{vconst_lo_f0}`..`{vconst_lo_f3}` / `{vconst_hi_f0}`..`{vconst_hi_f3}` | 连续 64 位片段的 16 位分片，f0 为最低有效位。lo／hi 分别读取字节 `[0,8)`／`[8,16)`，与元素类型无关 |
| `{cc}` | 当前 IR 比较条件 → 本 ISA 条件码（**查 `[enum.cond]` 的 `ir` 字段**；宿主函数 `intcc_name` 只做"IR 码 → 条件名"） |
| `{cc_inv}` | `{cc}` 的逻辑取反条件码（`IntCC::invert`；BrCmp 的条件为真跳 true，故用逆条件跳 false） |
| `{lhs}` / `{rhs}` | BrCmp 融合比较的两个操作数寄存器（条件值定义处 Icmp 的 operand 0／1） |
| `IntCC::X` / `FloatCC::X` / `FlagCC::X` | **条件枚举字面量**（可代替 `{cc}` 固定某个条件）。`FlagCC` 是生成物里的**本地枚举**（不在 forge-ir），legacy 的"裸机器码"写法仍接受 |
| `{global}` | `ctx.current_global` 的 GlobalId（**负编码 -(id+1)**，配 `MOVABS_GLOBAL` → ABS8 重定位） |

> **占位符单一注册表**：所有占位符的 token 分类、临时声明、xreg 绑定、ctor 表达式
> 统一收敛于 `dsl/codegen/placeholder.rs`——**新增占位符只改注册表一处**。临时命名
> `g`/`f` 与 `PhTemp::{Gpr,Fpr}` 一一对应，且与既有 token 无前缀冲突（`{g}`≠
> `{global}`、`{f}`≠`{fconst}`，精确匹配）。旧样式 `{t}`/`{tN}`/`{t_f}`/`{t_fN}`
> 已废弃（TOML 全量迁移，解析即报错）。

物理寄存器名（`RAX`/`RCX`/`XMM0` 等）直接写死为 `Reg::*` 并自动收集为 clobber
（regalloc 本点避开）；`opsize` 槽缺省 `ctx.default_opsize`（按 IR 类型 32/64）；
数字立即数/条件码直接写（如 `ROUNDSD_I {f1}, {f1}, 3`）。

**符号重定位（JIT）**：

- **Call**：`{callee}` 交付当前函数身份的负表键；标签或重定位立即数槽从同一符号表
  恢复 `SymbolRef::Function`，不将负键解释成函数编号。非负标签仍指向函数块。
- **GlobalAddr**：`{global}` 交付当前对象身份的负表键；生成器保留 `Global`、`Function`、
  `Named` 和 `Runtime` 的区别。编码只消费零占位，目标声明决定重定位字段及其语义。

#### 树型多指令匹配（`match` 字符串）

**裁决序与 `[[lower.<op>]]` 统一**：(`priority` 降, 匹配树 Op 节点数降, `when`
谓词叶子数降, 声明序升)——祖先匹配树、更具体的 `when` 先试；`priority` 用于"故意让更宽的
模式赢"（与 lowering 同语义，缺省 0）。判定序在 codegen（生成 `__PATTERNS` 表与分派臂）与
校验器之间**共读同一份**（`IsaModel::pattern_order()`），不会两边各排一次。

**死模式检测**（同片新增）：**匹配树结构相同**的两个模式，若裁决序里靠前的那个 `when`
覆盖靠后的那个，后者永远轮不到 → 编译期报错（"死模式"，消息给出两条规则的下标）。
不同树之间的覆盖关系**不推断**（保守：宁可漏报不误报）。

**树型多指令匹配（opt-in）**：在 `[[lower.<op>]]` 里声明一棵 IR **匹配树**与一段发射序列。
运行期 lowering 驱动在块内逆序预扫时，把命中整棵子树的 IR 值合并成一次 `lower_pattern`
发射（叶变量按 DFS 序绑定为 `{N}` 输入），跳过被 consumed 的内部节点。**没有任何 `match`
的 ISA 生成空匹配器 → 零行为变化、零开销**。

```toml
[[lower.FMA_F32]]
match = "Fadd(Fmul(a, b), c)"          # 匹配树：根必须是 Op 调用，变量是裸标识符
when  = { eq = ["elem", 1] }           # 根指令派生属性上的结构化谓词（同 lowering.when）
insts = ["MOVSS {out}, {a}", "MULSS {out}, {b}", "ADDSS {out}, {c}"]

[[lower.FMA_F64]]
match = "Fadd(Fmul(a, b), c)"
when  = { eq = ["elem", 2] }
insts = ["MOVSD {out}, {a}", "MULSD {out}, {b}", "ADDSD {out}, {c}"]
```

- **`match`**：递归下降小解析器（`dsl/match_tree.rs`）解析 `Op(a, Op(b, c))`，
  根必须是 Op 调用，叶子是裸标识符（变量）。`when` 与 `[[lower.<op>]].when` 同语法，
  两个结构相同、只差守卫（如 f32 vs f64）的模式靠它区分。
- **叶变量 DFS 序**：`insts` 里 `{a}`/`{b}`/`{c}` 按树 DFS 序编号为 `{0}`/`{1}`/
  `{2}`（codegen 改写后交给 lowering 发射器）。`{out}` = 结果。
- **内部节点单 use**：匹配要求内部节点（如上例的 `Fmul`）**单 use 且同块**——防止
  把一个还被别处引用的值错误融合掉。命中后整棵子树进 consumed 集合，前向主循环
  `continue` 跳过这些已发射的指令。`Icmp`/`Fcmp` 可作模式节点（`Copy`/`Nop` 不可）；
  模式 `when` 的 `cond` 属性读取子树内唯二比较指令的条件码（如
  `Iadd(x, Uextend(Icmp(a,b)))` 按 `ult=7`/`uge=10` 选择 ADC/SBB 进位序列；
  `cmp_width` 给出该比较操作数的标量位宽，用于避开窄宽度专用规则）。
- **裁决序**：块内逆序预扫，模式按（节点数降序）试匹配，最大树优先；`when` 对根
  指令的派生属性求值（与 `gen_lowering_attrs` 的 `__attr` 同语义）。
- **发射**：`TargetLowering::lower_pattern(name, &leaf_xregs, &results, ctx)`，
  复用现有 XReg/InstPacket 全管线，不改 IR、不 clone Function。默认实现返回
  Unsupported（不声明匹配树的 ISA 不生成该方法体）。

上例把 `Fadd(Fmul(a,b),c)` 融合成 3 条（movss/mulss/addss），比逐条 lowering
（Fmul 2 条 + Fadd 2 条 = 4 条，且各带一条 mov 拷贝）省 1 条 mov。

## 花括号语法总表

花括号在多处各有一套含义，**由所在的键决定，不由括号里的内容决定**。下表逐键对照，
每一行的完整规则见对应小节。

| 所在的键 | 写法 | 含义 | 详见 |
| --- | --- | --- | --- |
| `asm`（`[inst.<名>]`、族展开后的指令） | `{名字:槽[:角色][@字段][#序号]}` | **声明**一个操作数：槽、读写角色、绑定字段、编码序号 | [操作数声明写进 asm](#操作数声明写进-asmv22v23) |
| `asm`（同一指令的其它别名模板） | `{名字}` | **引用**本指令已声明的操作数；裸数字 `{0}` 报“占位符没有声明” | 同上 |
| `[asm.pseudo.<名>]` 的 `asm` / `emit` | `{名字}` | 伪指令的**参数**：`asm` 里按首次出现序声明，`emit` 行按名字做文本替换 | [`[asm.pseudo.<名>]`](#asmpseudo名--汇编器伪指令表头即名字) |
| `label_sequence.insts` | `{名字}` | 转发原指令 `asm` 里声明的操作数（只读） | [`[inst.<名字>]`](#inst名字--指令) |
| lowering `insts`（`[[lower.<op>]]`、`[machine.spill.*]`） | `{out}` / `{out2}` / `{N}` | IR 结果 / 第二结果 / 第 N+1 个 IR 操作数 | [`[[lower.<op>]]`](#lowerop--指令选择与树模式) |
| lowering `insts` | `{g}`、`{f}`、`{off}`、`{cc}`、`{true}` … | 固定原语与谱内 `[placeholder.<名>]`，同一张注册表 | [lowering 占位符](#lowering-占位符v28-m1数据化表达式) |
| 树型 `match` 配套的 `insts` | `{a}` / `{b}` | `match = "Op(a, b)"` 里的叶变量：`match` 里是裸标识符，`insts` 里才带花括号 | [树型多指令匹配](#树型多指令匹配match-字符串) |
| `[asm.immfn.<名>]` 的 `texts` / `expr` | `{0}` | 被修饰的内层表达式（文本洞 / 它的值） | [`[asm.immfn.<名>]`](#asmimmfn名--立即数修饰表头即修饰名) |
| `doc` | `{name}`、`{ops}`、`{dst.width}` | 文档派生占位符：键是固定的一组，写别的报错 | [声明注释](#声明注释doc可选) |
| `[family.<名>]` 的共享属性 | `${参数}`、`${参数=默认值}`、`${参数.lower}` | **族宏**：展开期先替换，结果再按上面对应的键解析 | [`[family.<名>]`](#family名--指令族统一-asm-模板宏) |

容易混淆的四处：

- **`$` 只属于族宏。** arm64 的 `csel {dst:${slot}:out#0}, …, {cc:cond4#2}` 一行里有两种边界：
  `${slot}` 在族展开期换成字面文本，`{cc:cond4#2}` 留给操作数解析。旧式 `{参数}` 不参与族插值。
- **`{0}` 的含义全看键。** `asm` 里不合法；lowering `insts` 里是第一个 IR 操作数；
  `[asm.immfn.<名>]` 里是被修饰的内层表达式。
- **`{out}` 与 `{dst}`。** lowering 用 `{out}` 指 IR 结果，`asm` 用作者起的操作数名。
  `label_sequence.insts` 是例外：它转发的是原指令的操作数，所以写 `{src}` 而不是 `{0}`。
- **同名的 `cc`。** lowering 的 `{cc}` 是“当前 IR 条件 → `[enum.cond]` 反查”；`asm` 里的
  `{cc:cond4#2}` 只是一个恰好叫 `cc` 的条件操作数声明，两者由所在的键区分。

条件枚举字面量（`IntCC::X`）、物理寄存器名（`RAX`/`X8`）与数字立即数在 lowering 里都是
不带花括号的裸 token。`doc` 里的字面花括号写 `{{` / `}}`。

## `[machine]` — 机器事实

> 2026-11-06：删除 `[machine].reg_move`。块参数及 sret 的寄存器搬移与 ABI 共用
> `data_width` 搬移表，按寄存器族和请求宽度选择；旧配置直接拒绝，无兼容别名。

整数计算能力必须由 `int_widths` 显式声明为非零、严格升序的位宽列表。省略或
空列表表示仅有汇编／解码等能力，生成器不再补 `[8, 16, 32, 64]`。编译入口在
IR 优化前拒绝空列表；当前合法化要求最大计算肢为 8/16/32/64 位且不超过值 GPR
载体容量。计算宽度独立于指针布局、寄存器容量、指令字长和宿主位宽。

变体可用 `int_widths_variant` 选择列表；未提供对应参数时保留 `int_widths`。
`param` 必须由 `[meta].variants` 声明，`by` 必须恰好覆盖其整个取值域，
全部列表均被校验，包括未选中的分支。例如 RV32 投影不继承 RV64 的 64 位计算能力：

```toml
[meta]
name = "example"
variants = { xlen = [32, 64] }
[machine]
int_widths = [8, 16, 32, 64]
int_widths_variant = { param = "xlen", by = { "32" = [8, 16, 32], "64" = [8, 16, 32, 64] } }
```

能力列表只描述计算合法化依据；完整 RV32 寄存器、ABI 和机器执行仍待实现。

**只描述"这台机器是什么样"**，不放任何约定内容（v20 A5-3 起是这些键的正式位置）：

```toml
[machine]
fixed = ["X0", "X1", "X3", "X4"]        # regalloc 不可分配（zero/ra/gp/tp 之类）
scratch = ["X5", "X6"]                  # 溢出与栈参数收参的临时寄存器
link = "X1"                             # call 写返回地址的寄存器（x86 写栈 ⇒ 不声明）
arg_place = "by-position"               # 位置计数：by-class（缺省）/ by-position（x86）
```

固定 `padding` 与 ABI 的 `frame_padding` 已删除。`[machine.frame].call_push_bytes`
声明调用指令实际压栈量（字节，缺省 0；x86 CALL 为 8），不随保存寄存器数量改变。
栈对齐由 ABI 计划提供；入口 SP、FP 与分配前 SP 的余数根据实际压栈量计算，
再选择容纳全部区域且满足调用点对齐的最小帧。仅增加固定减栈量不能增强入口保证。

`arg_slot`（A5-3 起在此，原 `[abi].arg_slot`）：`by-class` = int/float 各自独立推进
（riscv SysV / AAPCS64），`by-position` = 共享位置游标（Windows x64）。它是**这台机器的
谱面缺省约定怎么数位置**，由生成物 `TargetABI::arg_placement()` 暴露给没有约定数据的宿主
（手写后端）；约定侧的正式位置是
`AbiRules::position`（进 plan 的 `AbiPlan::position`，生成器优先读），守卫
`abi_target_real::convention_facts_probe!` 的 ②b 钉住"两者对 ISA 主约定同值"。
**注意 v20 A6 起管线侧没有"无 plan 继续编译"**：规划不出调用布局 = 编译错误，
所以这条缺省只服务于谱/手写后端自身的一致性，不再是一条并行的发射路径。

两条纪律：① 参数池 / 返回池 / callee-saved / sret 槽 / 栈参数布局**不在这里**——它们是
**约定事实**，属于 `AbiRules`（平台无关规则）与 `AbiBinding`（(ISA, 约定) 的寄存器）；
② 键名与旧键**不同名**（v21 W9 起统一收短：`scratch` ← `spill_scratch` ← `scratch`、
`fixed` ← `fixed_regs` ← `reserved`、`link` ← `link_reg` ← `call_ret_reg`），免得"两处都写、谁生效"含糊。
**迁移期已收尾（2026-09-27）**：`[abi]` 的同义旧键（`scratch`/`reserved`/`call_ret_reg`/
`frame`/`callee_saved`/`arg_slot`）**全部删除**——写旧键报未知键，本节就是这些事实的
唯一来源（`frame_padding`、`[abi.stack_args]` 与约定级的 `call_clobbers` 也在同一批
搬走/删除；后者改由宿主的 `LowerCtx::conv.clobbers` 提供）。

## `[machine.frame]` — 帧布局

v20 A5-3 起在 `[machine]` 下（`[abi.frame]` 已删除；读侧统一走 `machine_frame()`）：

```toml
[machine.frame]
sp = "X2"                  # 栈指针寄存器名
fp = "X8"                  # 帧指针寄存器名（None = 无帧指针）
layout = "fp-inside"       # 帧布局模式：fp-outside（缺省，x86/demo）/ fp-inside（riscv）
saved = ["X1", "X8"]      # 依次保存返回地址与旧 FP；不再手写两者的总字节数
alloc_neg = true           # 帧分配立即数取负（riscv addi sp,sp,-N；x86 SUB 语义不需要）
address_scratch = "X7"     # 大帧地址专用，必须列入 machine.fixed
address_add = "ADDI"       # 地址类 dst = src + 有符号字节立即数
```

这些键是**机器事实**（这台机器怎么建帧），不是约定内容；"保存谁、栈参数怎么排"
属于**调用约定层**（`forge-abi` 的绑定/规则）的内容，见
[`docs/reference/calling-conventions.md`](calling-conventions.md)。

`address_scratch` 与 `address_add` 成对声明。加法只接受无符号立即数的目标还须声明
`address_sub`，负坐标用减法的正立即数表达。两条指令都必须是地址类的纯 out/in 运算，
字节单位、编码范围和寄存器准入分别来自目标指令。生成器统一处理 callee 保存/恢复、
spill 和变参保存区：直接偏移越界或不满足槽的 `unit` 时，按加法立即数范围分块物化地址，
随后以零偏移访存。暂存寄存器须属于 `machine.addr`，不得与值暂存、SP、FP、link 或固定保存视图冲突；
冲突按物理资源和读写位范围判断，跨类别、异号别名也受约束，同号独立文件不冲突。
`machine.fixed` 可使用完整同源别名，但必须覆盖地址写入的全部位范围。
约定绑定也不得将其用作参数、返回或 callee-saved 寄存器。加法指令必须具有地址类的
独立输入/输出及字节立即数，且不修改隐式寄存器或标志。地址类可为 8/16/32 位，
不能将宿主帧坐标的 `i64` 表示误当成目标地址宽度。未声明此能力的谱仍由编码器拒绝越界位移。
普通 lowering 模板引用同一 `address_add` 时也按立即数范围展开，覆盖
`StackAddr` 与 `Alloca` 的大偏移。中间地址使用目标地址类的虚拟寄存器，
在正常寄存器分配中处理活跃区间；只有分配后的帧访问才使用固定地址暂存。
短偏移仍是一条指令，地址形成不改变 SP 或 FP。

栈探测的 `setup` 是完整指令模板列表，`call` 是调用模板；操作数顺序与指令一致，
不再使用固定的 `sym_inst/sym_reg/size_inst/size_reg/call_reg_inst/call_reg` 字段。
寄存器名支持声明别名并检查操作数准入；立即数支持字面值、`{symbol}` 及含 `{size}`
的整数表达式（如右移与掩码分片）。表达式使用 checked i128 求值，再检查目标操作数范围。
setup 仅允许纯寄存器运算，call 必须声明 Call；输入必须先由 setup 完整初始化，
helper 的 `inputs` 必须依赖大小，调用目标必须依赖符号。指令语义仍由后端负责。

每个 `{symbol}` 必须在对应立即数上声明绝对重定位。符号物化与普通全局
地址共享字段布局：定宽指令重定位完整指令字，变长编码重定位声明的连续字段；
输出保留语义名与 addend。地址位宽、指令字宽和重定位字段宽度彼此独立，
不能假定地址位于最后八个字节。缺少声明或使用相对语义时生成期报错。

`threshold` 是不需探测的最大下降量，必须显式声明为正值；总深度包含外置固定保存、
ABI 保存与前缀，内置保存已经包含在帧内，不再重复相加。`{size}` 从调用前 SP
计算，因此须扣除探测前临时保存区；返回后恢复入口 SP，再执行正常帧建立。
总深度不得超过目标地址范围。helper 必须逐页覆盖到最终 SP，返回时保持 SP，
不得依赖普通 ABI 的 shadow space 或在未探测区分配自身帧。
`stack_align/stack_residue` 描述调用前 `SP % stack_align == stack_residue`；
无要求时显式写 `1/0`，有要求时按实际 ABI 入口同余类为临时区增加填充；
固定减栈不能增强对齐保证，入口保证不足仍须动态重对齐能力。

helper 的 `clobbers` 与 setup/call 的显式输出和指令 `clobbers` 合并，按物理 write
区间保护入口参数、重复参数、间接指针、隐藏参数、变参保存来源以及两类保存义务。
SP 冲突在声明期拒绝；其余被破坏的入口值从拓扑和 spill 模板规划临时保存与恢复。
搬运必须完整覆盖入口值，恢复写入不得破坏未保存的活值，且不能借用尚未保护的地址暂存。
当前只接入无额外副作用的 SP 直达搬运及纯 SP 调整。候选逐项处理不同对齐要求，
在预算、位移或别名冲突下尝试替代视图和槽顺序；启用 CFI 时选取有映射的物理视图。
临时保存、对齐填充及调用指令压栈之和必须不超过 threshold，否则拒绝发射。
临时阶段发射 CFI 保存／恢复并用 RememberState／RestoreState 恢复正常入口规则。
返回值及 sret_echo 尚未产生，不属于入口活值。隐式写必须如实声明，
后端运行时实现须遵守自己的协议；原子发射不代替这些语义约束。

四种整数除法 `Udiv/Sdiv/Urem/Srem` 由宿主管线先建立语义循环，
不再在发行谱中维护按宽度分派的除法规则。对应机器指令保留供汇编使用；
IR 的除零和有符号溢出结果以整数语义参考为准，不能沿用目标硬件的不同约定。

**`layout` 模式**（S5）：决定 callee-saved 保存槽相对帧的位置，其余帧数值全部由
运行期推导（`pipeline/frame_layout.rs::frame_layout_info`），不再手写魔法数：

- `fp-outside`：固定保存区在建立的 FP 上方，ABI 保存槽在 FP 下方、局部帧之外。
  spill 槽 sp_base = -(frame) - callee_saved_bytes、栈槽基准 fp - callee_saved_bytes。
  固定保存区及其连续变参前缀不在 FP 下方重复留下空隙。
- `fp-inside`：FP 指向入口 SP；连续变参前缀、固定保存和 ABI 保存槽位于整帧顶部。
  spill 槽 sp_base = -(frame)，局部槽平移为顶部各区的总深度，包含真实地址对齐填充。

> **S5 删除** `min_frame_bytes`/`callee_saved_bytes_override`/`stack_slot_shift`
> 三个纯 riscv 旋钮——它们全部可从"`layout` + `saved` 物理视图 + callee_saved 表"
> 推导。槽宽来自物理视图，对齐来自实际搬运模板，不能用统一字宽乘寄存器数。
> `alloc_neg` 保留为布尔（帧分配/释放指令由 `frame_alloc`/`frame_free` 角色提供）。

## `[machine.text]` — 代码对齐与尾声标签

v20 A4 起**序言/尾声不再由谱写**：`[emit.prologue]`/`[emit.epilogue]` 与四个伪指令
（`@push_callee`/`@pop_callee`/`@frame_alloc`/`@frame_free`）**已全部删除**。
函数调用平衡（保存谁、帧多大、怎么建立帧指针）是**调用约定**的事，由生成器按机器事实
能力角色生成；谱里只剩下面两个事实：

```toml
[machine.text]
align_pad = 0x90            # `.align` 伪指令填充字节（缺省 0x00）
epilogue_label = true       # 是否生成独立尾声标签 + return block 的 epilogue 跳转
                            # （缺省 true；定宽 ISA 无 JMP 可设 false 走 fall-through）

# ── 通用文本对齐（ISA 数据，全部可选；缺省 = 现状、机器码不变）──
function_align = 64         # 函数入口对齐（字节）。与编码边界取 lcm，由对象/JIT 布局落实
loop_align = 16             # 热循环对齐（字节；0 = 关闭）。发射器在 CFG 回边识别出的
                            # 自然循环的所有块（头 + 循环体）之前填充到该对齐
align_fill = [0x90]         # 填充字节序列（一般是一条 NOP 的编码）。长度须整除
                            # loop_align；对齐填充前可能顺序落下执行，必须可执行
align_budget = 4096         # 每函数填充总字节预算；超出后按块发射序确定性停止
```

对齐是**与 ISA 无关的机制**：回边用 DFS 着色找（顺序由 `layout.block_order`/
后继表决定 ⇒ 确定性；不可规约残余只少对齐、不改语义）；每条回边 `tail → head`
的自然循环 = 头 ∪ 从 tail 反向可达且不经过头的块，多个循环取并集，**整个循环
足迹**（头 + 循环体）都对齐——只对齐头时，循环体仍可能被前序代码的收缩推过
缓存行边界而回归。填充字节来自谱面声明，生成器不识别任何助记符。缺省（不写或
`loop_align = 0`）完全回退到不填充的现状。各谱把 NOP 的**编码**写成数据，例如
x86 `[0x90]`、A64 `nop` 小端 `[0x1F,0x20,0x03,0xD5]`、RISC-V `nop`
（`addi x0,x0,0`）小端 `[0x13,0x00,0x00,0x00]`。`align_budget` 约束循环块填充的
**总字节数**；函数入口对齐由对象/JIT 布局落实，每函数至多 `function_align - 1`
字节填充，天然有界。

**生成器怎么拼序/尾声**（布局决定时序，模板决定搬运，固定保存义务缺能力时返回错误）：

| 步 | 角色 | 说明 |
| --- | --- | --- |
| 帧分配 / 释放 | `frame_alloc` / `frame_free` | `sp ∓ frame_size`（符号由 `[machine.frame].alloc_neg` 定）；`frame_size == 0` 不发 |
| 建立 / 恢复帧指针 | `frame_set` | 序言 `fp ← sp`（定宽 ISA 带 `+ frame_size`）、尾声 `sp ← fp`（push 机制） |
| 外置保存 / 恢复 | `push` / `pop` 或 spill 模板 | 使用 `AllocResult.saved_registers` 的槽位；push/pop 仅用于相同操作数类、无额外槽填充的情形 |
| 固定保存 / 恢复 | spill 模板或外置 push/pop | `machine.frame.saved` 生成物理视图列表；`fixed_saved_registers` 记录入口 SP 坐标，建立 FP 前及恢复时使用当前 SP 寻址 |
| 内置 ABI 保存 / 恢复 | spill 模板 | 完整消费 ABI 保存表；固定保存区、变参前缀与实际地址对齐共同决定槽位 |
| 返回 | `ret` | 尾声最后一条 |

顺序由 `machine.frame.layout` 决定，指令角色的存在不再暗中切换帧布局。
外置机制先预留连续变参前缀、保存固定列表、建立 FP，再保存 ABI 列表、分配局部帧；
内置机制先分配整帧、保存固定列表、建立 FP，再保存 ABI 列表。
两者随后保存变参寄存器并接收普通参数，SP 相对访问此时使用最终分配位置。
尾声逆序恢复各区。保存早于收参、先分配再写槽、布局与发射同源。

`saved` 中每项是明确的物理视图，不限定 GPR、地址宽度或返回地址宽度。
等价物理视图可以使用不同类别、编码号或声明的拼写别名。生成期按 storage 区间检查：
恢复写入不得与 SP、地址暂存或其他保存槽冲突；保存值须完整覆盖 FP／link 的写入范围，
包括窄写清除的高位。多个互不干扰的片段可以共同覆盖义务，缺失的位段不能靠名字相同豁免。
具体搬运和展开仍须有相应模板与 CFI 映射，义务覆盖本身不等于这些能力已经提供。
旧 `fp_push_bytes` 与 `machine.stack.fp_save` 键已删除；固定保存量仅来自槽表。
不能把未提供布局的空 `AllocResult` 直接交给帧发射器。
手工后端通过 `fixed_saved_registers` 与 `fixed_save_layout` 提供相同契约，
无需在核心维护后端名单。无法满足对齐、缺少精确模板或保存视图重叠时明确拒绝。

收参本身也是生成器的事（`AllocResult::call_layout`，见
[`calling-conventions.md`](calling-conventions.md) 的「④ 发射侧」）——谱里写
`@move_args` 会被明确拒绝并给出迁移提示。

**代价**：谱再也无法给函数插入"任意序言步骤"（vzeroupper、栈探测、GOT 建立等）。
真需要时**加角色**（上层能看见的能力），不回到自由模板——这是"指令保持裸的、
调用平衡交给约定层"的取舍。

## `[machine.spill.<模板名>]` — 溢出模板

callee-saved 保存/恢复与寄存器溢出用的 load/store 指令 + 基址寄存器。**表头 = 模板名**
（任意名字），`class` 指向已声明组或显式 `views` 类。模板只服务同一物理资源、
同一值起点的视图；FPR 与 VEC 不自动共享模板，KReg 可以声明自己的模板。
可选 `bytes` 指定实际搬运字节数，必须为正且不超过载体类宽；例如 RV64 的
FPR64 载体可以分别声明 4 字节 FLW/FSW 和 8 字节 FLD/FSD。
普通 spill 选择最小足够模板；`TargetFrameLowering::spill_layout` 汇总该类所有
物理落点所需容量和对齐，分配器据此建槽。没有完整模板覆盖则返回无能力，
实际溢出时报错；不会借用主 GPR 槽宽或把区域尾部固定补到 16 字节。
ABI 保存与变参保存要求精确宽度。
指令数据操作数从拓扑查找实际编码视图，允许值视图与指令载体编码号不同。
`SpillSlot.offset` 是 spill 区内部的非负偏移；序言和普通发射通过
`FrameInfo::spill_offset` 转换为模板基址坐标。SP 口径直接使用区域起点加槽偏移；
FP 口径还要扣除帧大小与外置保存区，不能把外置保存字节再次扣到 SP 偏移中。

两种写法形态：

```toml
# x86 式（Mem 槽）：
[machine.spill.gpr]
class = "gpr64"
load = "MOV64_RM {0}, {1}"     # {0}=目标寄存器、{1}=MemRef{base, __off}
store = "MOV64_MR {0}, {1}"    # {0}=源寄存器、{1}=MemRef{base, __off}
base = "RBP"

# riscv 式三操作数（reg + reg + imm，无 Mem 槽）：
[machine.spill.gpr]
class = "gpr64"
load = "LD {0}, X8, {1}"       # {0}=目标寄存器、字面 X8=基址、{1}=__off 立即数
store = "SD {0}, X8, {1}"
base = "X8"
```

> **spill 模板操作数绑定**：`{N}` 为**任意编号**（不限于 `{0}`/`{1}`——4+ 操作数
> spill 指令照常支持），按槽类型绑定语义：Reg 槽 → 数据寄存器的指令编码视图、
> Mem 槽 → MemRef{base, __off}、Imm/Label 槽 → `__off as i64`；字面物理寄存器 →
> 基址（riscv `X8`）；字面立即数 → 固定值。

模板必须完整绑定指令操作数；缺项不补零。每个模板有一个值寄存器，以及一个 Mem 槽
或一对基址／位移槽，load 的值槽必须为 out，store 必须为 in。基址字面量与 base
通过公共名字解析比较身份，允许 aliases 拼写；二者不一致时拒绝声明。
候选同时检查 load/store 的值槽准入、基址准入及地址物化能力；两个方向共用同一候选集
和槽布局。固定保存独立按 SP 场景选择和计算对齐；push/pop 也须双向接受该视图。
访存槽不接受原基址但接受地址暂存寄存器时，即使偏移为零也生成地址复制。
地址加法须接受原基址、scratch 回读和 scratch 写入；不具备这些能力时不选择该物化路径。
一次搬运全部编码成功后才向 CodeSink 发布，失败不留下地址计算前缀。
生成的序言、尾声与尾声跳转还以整段事务发射，覆盖字节、标签、重定位和 CFI。
后面的收参、变参对齐或 CFI 校验失败时，前面的减栈、保存和探测产物一起丢弃，
调用方已有函数体保持不变。事务保留绝对代码位置，成功提交不需要重算重定位站点。

`base` 的选取是递归安全的关键（见 riscv TOML 注释）：`base = fp`（帧指针）时
emission 的 sp_base = `-(frame) - callee_saved_bytes` 是**相对帧指针**的偏移，spill
槽落在 `[fp - frame + off] = [sp + off]` 帧内底部；`base = sp` 会双重减 frame（spill
槽落帧外更深处），递归时与 callee 帧重叠（ra 槽被覆盖 → ret 跳 0，实测 fault_fetch
epc=0）。

`align` 声明该模板访存的最低地址对齐（正整数字节，省略为 1），与搬运大小独立。
每个物理视图选择最小足够搬运宽度，该宽度的所有候选合并对齐；同一个值类的
私有槽容量取各落点最大值，对齐取最小公倍数。更大宽度不会仅为扩大寻址范围而越过槽预算。
可分配落点与 spill scratch 必须全部可搬运；可搬运的保留入口源也参与公共布局。
不可搬运的特殊保留视图不使整个类失效，但 ABI 若实际使用该源，搬运仍会报错。
整帧把 spill 区起点放在 outgoing 参数区之后单独对齐，填充不改变 ABI 参数大小。
如果已知栈基址不能保证模板对齐则拒绝；要求更强对齐的后端需提供动态栈对齐机制。
ABI 保存槽要求精确宽度模板，不允许通过普通 spill 的扩宽策略覆盖相邻槽。
内外帧使用同一 `SavedRegisters` 布局，保存区尺寸包含槽间填充；
序言和尾声读取同一槽表，不再以寄存器数量乘主 GPR 宽度推算。

**`offset_base`（v27 M6-106）**：偏移的**基准寄存器口径**（不是 `base` 那个"模板里
写的基址名"）。缺省 / `"fp"` = 发射侧传「相对帧指针」的**有符号**字节偏移（imm9 /
有符号 imm12 能直接表达）。`"sp"` = 发射侧改传「相对栈指针」的偏移
（fp-inside 布局下 = `frame + fp_offset`，**恒非负、按槽宽对齐**），模板必须用
SP 基址（如 A64 `load = "LDRX {0}, SP, {1}"`）。可使用宽寻址字段或声明的
地址物化机制处理大帧。base 必须与 offset_base 对应的声明寄存器身份一致，允许别名。
`spill_offset_from_sp` 已删除；load/store 接收完整 PReg、FrameAddress 和字节宽度。
FrameAddress 同时携带可用的 SP／FP 坐标，None 表示该基址尚未建立。后端按实际位移
和地址指令数量排序，同成本保持声明顺序；候选编码失败不发布字节，继续尝试下一项。
两个方向可以选不同指令，但访问同一栈字节且使用共同槽布局。地址成本先计算再展开，
不会为一个落选的远地址提前生成全部加法。未知坐标、不可达或缺模板返回能力错误。

```toml
[machine.spill.gpr]
class = "gpr64"
offset_base = "sp"          # 偏移按 sp 口径传入
load = "LDRX {0}, SP, {1}"  # scaled imm12（单位 8，覆盖 0..32760B）
store = "STRX {0}, SP, {1}"
base = "SP"
```

## asm 模板

asm 完整格式：**整条模板**由字面段与操作数占位交替而成（`Seg = Lit | Op`）。常见形态是
**首段为助记符字面**（`asm = "addi {dst}, {src}, {src2}"`），但**首字面不是必须的**——
v17 起允许**操作数前置**（`asm = "{dst} = {src}"`），首段也可以是**多 token 字面**
（如 x86 的 `lock cmpxchg [`）。因此"哪条指令"由**整模板左→右 token 扫描**判定，
**没有"取首词当助记符查表"这一步**——新增能力时别再加回按空白切词推断助记符的做法。
作者面只有两种占位：`{名字:槽[:角色]…}` 就地声明与 `{名字}` 引用（见
[操作数声明写进 `asm`](#操作数声明写进-asmv22v23)）。`{0}`/`{1}` 位置形态是 `collect_inst_infos`
规范化后的**内部形态**——TOML 里写裸数字占位符会报“占位符没有声明”。
操作数形状：simple（寄存器/立即数）、memory（`{I}({J})` 基址+位移，如 `8(X2)`）、
memory0（`({J})`）。寄存器名大小写不敏感（`xmm0` / `XMM0` 等价）。

## 代码生成输出

`pub mod <file_stem>`（生成模块名 = 文件 stem，非 meta.name）：

- **自包含部分**：`Reg` 枚举、`Inst` 枚举、`encode(&Inst) -> Result<Vec<u8>, String>`、
  `decode(&[u8]) -> Option<(Inst, usize)>`、`disassemble(&Inst) -> String`、
  `assemble(&str) -> Result<Inst, String>`、`could_be_instruction(&str) -> bool`
  ——仅依赖 std。最后一个只跑扫描的**第一步**（首段匹配）：`false` ⇒ 这段一定不是本 ISA
  的指令（**必要条件**，不是"能不能汇编"的判据），供宿主做诊断/分类；`[asm.pseudo.<名>]` 走
  `parse_insts` 的展开路径，探针不覆盖伪指令名。
- **Inst 字段类型化**：寄存器操作数为 `Reg` 枚举（x86 `MovRmR { src: Reg, dst: Reg }`、
  riscv `Add { dst: Reg, src: Reg, src2: Reg }`），opsize → `u8`、cond → `u8`、
  mem → `MemRef`、imm/label → `i64`；**字段名 = `ops` 里声明的操作数名**（v18 S7d，
  见「`[inst.<名字>]`」节的「声明名 = 生成的 `Inst` 字段名」），不再有裸 `u32`
  位置字段（op0/op1/op2）。regalloc 经 `Reg::from_index(phys, <槽位 RegClass>)` 回填。
- **集成层**：`TargetMachine`（组合 `IsaInfo`/`RegInfo`/`ABI`/`Lowering`/`Encoder`/
  `FrameLowering`/`Disassembler`/`Assembler`/`Decoder`）、`MachineInst`（uses/defs/
  reg_field/set_reg_field/effects/branch_targets/clobbers）、`ensure_registered()`
  （注册 Registry + reloc patcher）。
- **S6 起**：`TargetLowering` 增加 `patterns()`（返回 `__PATTERNS` 静态切片，无
  匹配树时为空）与 `lower_pattern(name, leaves, results, ctx)`（默认
  Unsupported）。**已删除** v14 的 `TargetMachine::pattern_matcher()` 挂点与
  `ext/pattern_isel.rs`（476 行死模块）。

### 生成代码依赖的运行面（generated-code runtime surface）

生成物（`isa_from_file!`）只引用**运行时 crate** `forge-isa-runtime`——v19 V1b 起
生成器一律发绝对路径（`crate::…` → `forge_isa_runtime::…`、`forge_ir::…` →
`forge_isa_runtime::ir::…`，见 `rewrite_path_roots`），因此承载谱的 crate 只需要
`[dependencies] forge-isa-runtime`。运行面清单（改它先动
`crates/foundation/forge-isa-runtime/tests/runtime_surface.rs` 的依赖白名单）：

- 顶层：`AllocResult`、`CodeSink`、`CompiledFunction`、`EncodeError`、`IrError`、
  `RelocKind`、`Registry`、`prelude`、`ir`（= `forge_ir` 的 re-export）、
  `impl_erased_target_machine!`（`#[macro_export]`，宏体用 `$crate` 引用运行时项）。
- `machine` 下：`abi::{FrameLayout, FrameLayoutKind, TargetABI}`、
  `assembler::{AsmError, TargetAssembler}`、`decoder::{DecodeError, TargetDecoder}`、
  `disasm::TargetDisassembler`、`encoder::TargetEncoder`、
  `frame::TargetFrameLowering`、`inst::{MachineInst, OperandConstraint}`、
  `isa_info::{IsaCapabilities, IsaInfo}`、`lowering::TargetLowering`、
  `reg_info::{TargetRegInfo, class_for_type_in_pool}`、
  `reloc_patcher::RelocPatcher`（由 TargetMachine 实例提供，无按 ISA 名注册的第二张表）、
  `target::TargetMachine`。

`forge-codegen` 全部 `pub use` 转发这些项（内部路径不变）；运行时侧的守卫是
`crates/foundation/forge-isa-runtime/tests/runtime_surface.rs`；"在**非**
forge-codegen 的 crate 里生成谱"这件事本身也是守卫（`tests/common/mod.rs`、
`examples/isa-host-demo`——少一个 `pub` 就编译不过）。

### 汇编器能力（`TargetAssembler::parse_insts`）

- **`.equ name, expr` / `.set name, expr`**：符号常量（两个名字等价；**顺序求值**，
  前向引用失败，同名后定义覆盖前定义）。引用它的地方与字面量走**同一套值语法**：
  立即数与**内存位移**都能写（`cmp eax, FOO`、`mov rax, FOO[rbx]`、`[rbx+FOO*2]`）。
- **立即数表达式**：`+ - * / % << >> & | ^ ~ ! ( )` 优先级爬升求值，二元运算符是
  **C 式优先级**（`* / %` > `+ -` > `<< >>` > `&` > `^` > `|`，同档左结合——与 GNU as / LLVM MC
  及 lowering 占位符表达式同一张运算符表；`isa/riscv64.toml` 的谱内向量钉住了它与一元 `!`）；
  一元 `+` 是恒等、`~` 是按位取反、`!` 是**逻辑非**——上游语料 `lh t1, !1(zero)` 期望位移 0 而不是 -2；
  label 槽（分支目标）同样支持表达式。**位移与立即数共用这一套**（不再有"位移只认
  字面量"的第二套读数）。
- **立即数修饰**（`[asm.immfn.<名>]`）：谱声明的**写法包裹**
  （`%hi(x)`、`:lower16:x`、`hi(x)`…）——DSL 不认识任何修饰名，见下节。
- **数据伪指令**：`.word`/`.hword`/`.dword`（按 meta.endian 写多字节）、
  `.ascii "..."`/`.asciz "..."`（`\n \t \r \" \\ \0` 转义）、`.zero n`。
- **`.macro name params` / `.endm`**：文本宏（参数引用 `\arg` 或 `%arg`；嵌套宏
  就地展开，深度上限 16 轮 / 64 行防递归）。
- **结构化错误带行号**：`line N:` 前缀（ParseError/UndefinedLabel/Other/Ambiguous/
  TypeMismatch 均带）。

### 解码器能力

- **decode 错误带部分匹配偏移**：`TargetDecoder::decode` 失败返回
  `DecodeError::InvalidBytes(n)`，n = 已消费的前缀字节数（x86 的 66/F0/F2/F3/REX
  前缀；定宽 ISA = 0）。生成 `decode_partial` 内部函数。
- **大端变长 imm**：`imm_read_ts` 按 `[meta].endian` 装配（little → `from_le_bytes`、
  big → `from_be_bytes`）。

### 工具链：`forge-isa` CLI

`crates/tools/forge-isa`（`cargo run -p forge-isa -- <子命令>`）对**谱文件**做只读检查，
不生成代码——写 TOML 时不必先接进后端就能看诊断与生效规格：

| 命令 | 作用 |
| --- | --- |
| `validate <谱.toml>…` | 解析 + 校验，打印**全部**诊断（`路径:行:列: 码: 消息` + 附注），有错退出 1；`--strict-overlap` 另报 lowering 部分重叠、`--params k=v` 走变体投影 |
| `insts <谱.toml>` | 列出**展开后**的指令与生效规格：字长（位/字节）、form、opcode、ops、编码键、`group`、`reloc`、来源模板与行号、asm；`--params k=v` 只列该变体的指令并打印**投影账目**（丢了哪些） |
| `explain <谱.toml> <指令名>` | 单条指令的完整来源：来自哪个模板的哪一行、该行参数与共享模板的属性、生效规格逐字段 |
| `diff <a> <b>` | 两份谱的**规格 diff**（增/删/改字段），逐字段列出 `字段: A → B` |
| `schema [--out <file>]` | 打印/写出 ISA-DSL 的 **JSON Schema**（仓库根的 `isa-dsl.schema.json` 由此生成） |
| `fmt <谱.toml> [--out <file>] [--check]` | **规范形态**（v28 P1-4）：只归一"只有一种合理写法"的空白——`键 = 值` 两侧各一个空格、点号与表头括号内不留空、键与表头不缩进、去行尾空白、文末补换行、行尾统一成原文件的主流风格。注释、键序、空行、数组排版、字符串原文**一律保留**（走 `toml_edit` 的无损语法树）；顺带守严格 TOML 1.0——多行内联表直接报错并指出行列。`--out` 与输入同路径即原地整理；`--check` 只核对，不规范的行逐条列出并退出 1（`isa/` 下的谱今天全部通过） |
| `fmt --merge <谱.toml> [--out <file>]` | 打印/写出**合并后的单文件谱**（多文件 `include` 折叠成一份；v18 S7d，v28 起须显式写 `--merge`） |
| `lint <谱.toml>` | 静态体检：报"写了却用不上 / 自相矛盾 / 宿主覆盖不到"的声明（v19 V4；各码与档位见下节），三份发行谱零结论 |
| `test <谱.toml>` | 零宿主临时 crate 里跑谱内测试向量（v19 V3；不起后端 crate） |

约定：默认人类可读，`--json` 给机读输出；退出码 `0` 成功 / `1` 诊断或失败 / `2` 用法错误。
`fmt` 的规范形态依赖 `toml_edit`（无损语法树）——只进工具 crate，`forge-isa-dsl` 库不引。

```bash
cargo run -p forge-isa -- validate isa/x86.toml
cargo run -p forge-isa -- insts isa/riscv64.toml
cargo run -p forge-isa -- explain isa/arm64.toml ADDREGW
cargo run -p forge-isa -- diff old.toml new.toml          # 迁移前后"展开后有效规格"对照
cargo run -p forge-isa -- schema --out isa-dsl.schema.json  # 重新生成编辑器补全用 schema
cargo run -p forge-isa -- fmt --merge tests/isa/include_root.toml   # 多文件 → 单文件（stdout）
cargo run -p forge-isa -- fmt isa/x86.toml --check   # 规范形态核对（CI 用；不规范的行逐条列出）
```

**编辑器补全（`#:schema`，v18 S7c）**：每份谱（3 个发行 ISA + 6 个夹具）顶部有一行
`#:schema <相对路径>` 注释——Taplo 等 TOML 语言服务据此加载仓库根的
`isa-dsl.schema.json`，给出键补全/类型提示。该 schema 由
`forge-isa-dsl::schema`（手写发射器）生成，**三方一致由守卫钉住**：

| 方向 | 守卫 | 抓什么 |
| --- | --- | --- |
| 模型 ↔ schema | `crates/frontend/forge-isa-dsl/tests/schema_guard.rs::schema_matches_model_structs` | schema 表与 `dsl/model.rs` 各结构体的 `pub` 字段**逐键相等**（`#[serde(skip)]` 的内部字段在 `INTERNAL_FIELDS` 里显式登记） |
| schema ↔ 文档 | 同文件 `docs_key_table_matches_schema` | 本文档上面的「键总览（速查表）」与该 schema **逐字相同**（改 schema 必须同步那段） |
| schema ↔ 仓库产物 | 同文件 `checked_in_schema_file_is_up_to_date` | `isa-dsl.schema.json` 与 `schema_json()` 逐字相同（防止签入的产物过期） |

实现要点：指令的"生效规格"直接取编译器的 `codegen::collect_inst_infos`（form 预设 ⊕
指令级覆盖的**同一份**判定），CLI 侧只做投影（`forge_isa_dsl::report`），**不重复实现**
编码键合并；编码键清单由 `EncKeys` 的 serde 序列化折出，**不维护第二份键名表**（新增
编码键自动出现在 `insts`/`explain`/`diff` 里）。集成测试跑真实二进制
（`crates/tools/forge-isa/tests/cli_tests.rs`），覆盖好/坏谱、JSON 合法性、模板
provenance、未知指令、用法错误退出码。

### 生成期自测（`__spec_tests`）

生成器在 ISA 模块里额外吐一个 `#[cfg(test)] pub(crate) mod __spec_tests`：**每条指令**
（含 `[family.<名>]` 展开出的实例）自动得到一条规格用例 + 一条覆盖率自检。写 TOML 的
人因此不必再手抄"这条指令编出来是不是这几个字节"——新指令进 TOML 就进回归网。

断言的**不是黄金字节**（那是各 ISA 编码参考文档与其测试的职责），而是**闭环不变式**：

| 断言 | 抓什么 |
| --- | --- |
| `encode` 成功 ∧ 长度 = 该指令字长（`prefix_scan` 除外） | 字长声明与编码不一致 |
| `decode(bytes)` 成功 ∧ 消费 `bytes.len()` | 解码少读/多读 |
| `encode(decode(bytes)) == bytes` | 编码/解码不对称 |
| `decode_partial` 与 `decode` 一致 | 两条解码入口分叉 |
| 解码字段**值**原样（立即数按位域语义、条件码、寄存器索引、内存 base/disp） | 对称的位序/槽位错位（reg/rm 互换、扩展位丢失） |
| `disassemble → assemble` 成功 ∧ 文本幂等 ∧ 再编码稳定；文本唯一的指令还要求字节相等 | 汇编/反汇编不对称、操作数序错、内存模板不闭合 |
| 立即数边界：`min`/`max` 可编码并原样解码，`min-1`/`max+1` 在 `encode` 处**报错** | 静默截断/掩码（判据与编码器共享 `imm_encode_checked`，不做假保证） |

覆盖维度：**宽度视图**（多类寄存器槽逐宽度各一条——x86 `gprx` 的 16/32/64 位分别走
66 前缀 / 无 REX.W / REX.W）+ **高编号寄存器视图**（每组最高几个索引：x86 的
REX.R/B/X、8 位寄存器的 REX 强制、EVEX 的 ZMM16-31）。

生成模块导出的常量（外部守卫 `src/spec_coverage_guard.rs` 读它们）：

| 常量 | 含义 |
| --- | --- |
| `SPEC_TOTAL` | 展开后的指令数（守卫里钉死：x86 197 / riscv64 116 / arm64 104） |
| `SPEC_COVERED` | 自动覆盖的指令数（= `SPEC_TOTAL` 才叫全指令覆盖） |
| `SPEC_CASES` | 用例数（指令 × 宽度/高寄存器视图） |
| `SPEC_SKIPPED` | 未能自动构造操作数的指令（名字 + 原因）——S6 判据：**必须为空** |
| `SPEC_TEXT_AMBIGUOUS` | 汇编文本不唯一的指令（同名同形、编码不同，如 x86 `89`/`8B` 两条 `mov r/m, r`）——只要求文本幂等与自洽 |
| `SPEC_INSTS` | 全部指令名（`[family.<名>]` 展开后）——派生枚举器的覆盖清点用 |
| `all_insts()` | **谱内派生的代表实例**（v19 V3d）：`Vec<(名字, Inst)>`，见下 |

**派生枚举器 `all_insts()`（v19 V3d）**：宿主侧"全指令编解码往返"不必再手抄一份
`all_insts()`——生成物按谱派生即可（取值规则与生成期自测**同源**，见
`sample_operands`）：

- 每条指令 × 每个宽度视图一条；

- 每个 imm 槽追加 `lo`/`hi` 两条（手抄清单里"负数/最大值"用例的替代）；

- 每个 mem 槽追加 `disp=8` / `disp=-8` / `index+scale=4` 三条（自测基线只用 `disp=0`）。

实测条目数（2026-09-24）：x86 **602** / riscv64 **327** / arm64 **332**（远多于指令总数，
因为视图与风味）。守卫 `crates/backend/forge-codegen/src/isa_roundtrip_guard.rs`：三谱
**全部**条目 `encode → decode → encode` 字节闭环 + `SPEC_INSTS` 里每条指令都在枚举器里
（漏一条就报哪条）。**为什么值得**：x86 曾手抄 650 行 `all_insts()`，谱加指令时那份清单
不会自动跟上（漏测且没人发现）——换成本枚举器后三个 ISA 测试文件从 1225 行降到 **557 行**
（相对 V3 前的 1832 行 = **−69.6%**）。`decode(encode(x)) == x` **不**在这条守卫里：
别名撞车时按声明序首匹配，本就不成立——那条断言仍由各 ISA 测试里的"规范指令"小清单守着。

**参数**：`spec_tests = <bool>`（缺省 `true`；`parts` 需含 encode/decode/asm，
见「宿主接入」的参数表）。

```rust
forge_dsl::isa_from_file!("isa/my_isa.toml");                     // 生成自测（缺省）
forge_dsl::isa_from_file!("tests/isa/demo.toml", spec_tests = false); // 关掉
```

关掉的理由只有一个：同一份谱被**多个测试二进制**反复展开（夹具谱住在
`tests/common/mod.rs`），生成的自测会在每个二进制里重复跑——那里关掉，由
`crates/backend/forge-codegen/tests/spec_tests.rs` 打开三个极端形状的夹具
（1 字节寄存器 / 12 位字 / 混合字长）。

自测跑在 `cargo test -p forge-codegen --lib`（生成在库内）或对应测试二进制里
（展开在测试 crate 里）。S6 落地时它当场抓到两处真缺陷：
riscv W 变体移位量 32..63 被静默掩码成 `n-32`、x86 EVEX 寄存器直寻址丢掉
ModRM.rm 的第 5 位（ZMM16-31 当 rm 时编成 ZMM0-15）——见
`docs/archive/forge-dsl-v18-plan.md` §7「S6 进度」。

### 谱内测试向量（`[[vectors]]`）

作者直接在谱里写"这条文本该编成这几个字节"或"这条必须报错"，生成期把它翻成
`__spec_tests` 里的用例（`spec_vector_<下标>`，与谱里顺序一一对应），因此**不再需要手抄
Rust 黄金值表**；`forge-isa test <谱>` 还能不起宿主 crate 直接跑一遍。

| 写法 | 断言 |
| --- | --- |
| `asm` + `bytes` | `assemble(asm)` → `encode` **逐字节等于** `bytes`；`decode(bytes)` 必须吃满且再编码一致 |
| `asm` + `error = "<子串>"` | `assemble` 或 `encode` 必须失败，且消息**包含**该子串（谁先拒绝由谱决定：立即数越界常常是汇编匹配器先拒） |
| `bytes` + `error = "DECODE"`（可带 `partial = N`） | `decode(bytes)` 必须失败；`partial` 额外要求 `decode_partial` 在吃掉 `N` 字节处返回 `Err(N)` |
| `bytes`（单独） | `decode(bytes)` 必须成功，且再编码逐字节等于 `bytes` |
| `asm`（单独） | **闭环向量**：`assemble → encode → decode → encode` 字节稳定 + `disassemble` 幂等；**不比黄金字节**（给"文本合法、字节由别处守"的清单用，文本歧义的指令也安全） |

```toml
[[vectors]]
asm = "add X1, X2, X3"
bytes = [0xB3, 0x00, 0x31, 0x00]

[[vectors]]
comment = "imm12 越界：汇编匹配器直接拒"
asm = "addi X1, X2, 4096"
error = "no matching instruction"

[[vectors]]
bytes = [0x13]
error = "DECODE"
partial = 1
```

形态**在解析期**就钉死（`validate_vectors`：缺 `asm`/`bytes`、正负同给、定宽字长不符、
字节越界、`partial` 用错、**同一段 `asm` 两种期望字节**、空子串都报错；完全相同的重复允许；
**解码负向允许截断输入**，不查整条字长）；**内容**（这条文本真能编出这些字节吗）由生成用例
在跑的时候判——`cargo test` 或 `forge-isa test`。迁移实例：三份发行谱共 **361 条**
（x86 138 / riscv64 134 / arm64 89；含从 Rust oracle 表与往返清单迁来的 golden 与闭环向量，
迁移前后字节集合的规范化 sha256 相同）。

### 变体参数（`[meta].variants` / `only_variants`）

**一份源谱 → 多个位宽/扩展变体**：把"哪些声明属于哪个变体"写成数据，投影出该变体的
指令清单，而不是为每个变体抄一份谱。

| 键 | 位置 | 含义 |
| --- | --- | --- |
| `variants = { xlen = [32, 64] }` | `[meta]` | 声明**参数名 → 取值域**（参数的唯一事实源；没声明的参数一律报错） |
| `variant_defaults = { xlen = 32 }` | `[meta]` | 根谱的默认选择；默认值必须在声明域内，显式宏／CLI 参数可覆盖选择 |
| `only_variants = { xlen = [64] }` | `[inst.<名字>]` / `[family.<名>]` 与行 / `[machine.spill.*]` / `[asm.pseudo.<名>]` / 树型匹配 | 该声明**只在**这些取值下存在（六处同一判定：`dsl::model::variants_keep`；spill 上叫 `when`） |

## 官方 ISA 标准全编码形态支持矩阵（v23 核验）

`forge-isa-dsl` v23 不在编译器本体中硬编码任何具体架构，以下为三大官方标准核心编码形态的声明式表达与端到端闭环覆盖（测试见 `crates/frontend/forge-isa-dsl/src/dsl/arbitrary_isa_tests.rs`）：

| 官方标准 | 代表性编码与约束形态 | ISA-DSL v23 通用表达机制 |
| --- | --- | --- |
| **Intel SDM / AMD APM (x86_64)** | 多前缀（`LOCK`/`REP`/`FS:`/`GS:`）、APX `REX2`、VEX/EVEX 嵌入式舍入与广播、x87 栈寄存器 `st0..st7`、两地址破坏性写入 | `encoding.kind = "prefix_scan"` + `[[conventions.prefix_scan]]` + `segments` 通用段 + 开放 `[reg.<name>]`（`capabilities = ["value", "special"]`）+ `tied` / `clobbers` |
| **ARM ARM (AArch64)** | SVE/SVE2 谓词寄存器 `p0..p15` 与 `/m`/`/z` 修饰、NEON 128 位向量与移位扩展寻址、系统寄存器 `MRS`/`MSR`、内存屏障域枚举、逻辑/移位立即数 | `encoding.kind = "fixed"` + 开放 `[reg.<name>]`（`capabilities = ["allocatable", "predicate"]`）+ `[enum.*]` + `[codec.*]` 可逆位变换 |
| **RISC-V Unprivileged / Privileged Spec** | RVC 16/32 位混宽与 3-bit 压缩寄存器子集（`x8..x15`）、RVV `vsetvli` 与 `v0.t` 掩码、A 扩展 `.aq`/`.rl` 原子指令、Zicsr 特权指令、Local Exec TLS | `encoding.kind = "mixed"` (`widths = [16, 32]`) + `base_index` 寄存器子集 + `only_variants = { xlen = [64] }` + `[asm.reloc.*]` (`tls_thread_offset`) |
| **任意其他架构（s390x / PowerPC / m68k / Thumb-2 / VLIW）** | 大端 + `msb0` 位序、多条件码寄存器组（CR0–CR7）、地址/数据寄存器分离、半字小端分片（`parcel_bits`）、向上增长栈、延迟槽与 VLIW 指令包 | `bit_order = "msb0"`、`inst_endian`/`parcel_bits`、`bundle_slots`、`stack_growth = "up"`、`delay_slot`、`flags = { defs, uses }`、`capabilities = ["address"]` |
| `params = { xlen = 32 }` | `isa_from_file!` 宏参数 | 生成期投影（参数进生成物文件名哈希：同一份谱的两个变体落到不同文件） |
| `--params xlen=32` | `forge-isa validate\|insts` | 工具期投影（`--params a=1,b=2` 可多次/逗号分隔） |

投影先验证根谱默认值，再合并显式参数；二者均为空时保留未投影视角：

1. **参数校验**：名字必须在 `[meta].variants` 里声明、取值必须落在声明域内，否则
   `DSL-META` 报错并列出已声明的名字（拼错参数名不会静默"什么都没发生"）；
2. **过滤**：对默认值和调用方合并后的参数做排除——`only_variants` 里提到 `xlen` 而本次只传
   `ext` 时，`xlen` 不构成排除；
3. **连带丢 lowering**：规则行首点了被投影掉的指令/`group` ⇒ 规则整条丢掉（这类依赖
   **可推断**：点名了 `ADDW` 的规则本身就只属于 `ADDW` 存在的变体）。**只认"投影前存在、
   投影后消失"的名字**，原本就写错的助记符照旧由校验器报错；
4. **文本替换**：`{参数名}` 在 `asm` 与 `[[lower.<op>]].insts` 里换成取值（宽度是数据）。
   模板里留着参数占位符却**没传值** ⇒ 明确报错（默认档不许留占位符，否则生成的汇编里会
   打印出字面 `{width}`）；
5. **其余引用 fail-closed**：`[machine.spill]`/`[asm.pseudo.<名>]`/树型匹配的 `insts` 引用了被投影掉的
   声明却**没标** `only_variants` ⇒ 校验期报"未知指令引用"。结构件必须由作者显式变体化
   （RV32 的帧件与 RV64 不同，自动猜是错的）。

`forge-isa insts --params xlen=32 isa/riscv64.toml` 的实测账目（2026-09-24）：

当前发行根谱为 `isa/riscv32.toml` 与 `isa/riscv64.toml`，二者包含同一份
`riscv-common.toml`。共享文件维护编码、浮点文件与通用降级；根谱明确声明 GPR
物理宽度、移位字段、保存指令、栈槽和 CFI。使用 RV32 根无需手工重复传 `xlen=32`。
对 RV64 根只传 `--params xlen=32` 仍是指令投影，不能代替 RV32 的真实机器事实。

```text

# riscv64 （version 13.0；encoding = fixed 32 位；104 条指令 / 19 条模板 / 96 条 lowering）

# 变体投影 xlen=32：指令 116 → 104（-12：LD, SD, SLLW, SRLW, SRAW, ADDW, SUBW, MULW,

#   DIVW, DIVUW, REMW, REMUW）；连带/逐节丢弃：

#   [machine.spill.gpr] ×1、lowering ×14；lowering 剩 96

```

**MVP 边界（如实记录）**：这是**只读投影**——不注册后端、不生成变体专属运行期表，
`insts`/`validate`/生成物命名都在范围内，"能跑"仍由 `tm` 部件与宿主负责（计划 §5 V5）。
RV32 投影后的帧件是空的（本谱没写 LW/SW 版本），因此它不是一份可运行的后端谱——
投影的用途是**看见变体依赖面**与让生成物正确分文件。

### 静态体检（`forge-isa lint`）

**不执行、不编译**，只回答"这份谱里有没有写了却用不上 / 自相矛盾 / 覆盖不到的东西"；
与 `validate` 的分工是"**对不对**"（错就编译不过）vs"**干不干净**"（合法但可疑）。
**零误报是硬判据**：三份发行谱必须零结论，快照守卫在
`crates/frontend/forge-isa-dsl/tests/lint_shipped.rs`（真阳性请**修谱**，别改快照）。
多文件谱的结论走 `lint_loaded`：行号经来源映射落回**真正写那一行的文件**，与 `validate`
同口径（不再指向合并文稿）。

| 码 | 判什么 | 档 |
| --- | --- | --- |
| `LINT-UNUSED-SLOT` | `[operand.<名字>]` 没被任何 `asm` 内联声明引用 | 默认 |
| `LINT-UNUSED-FORM` | `[form.<名字>]` 没被任何指令/模板 `form` 引用 | 默认 |
| `LINT-UNUSED-BITFIELD` | 位域名在整份谱里只出现在声明处（按标识符边界计数，`imm1` 不命中 `imm12`） | 默认 |
| `LINT-BITFIELD-OVERLAP` | **同一条指令的字段视图**里两个位域抢同一批位（视图 = form 预设 ⊕ 指令覆盖后的编码键 + 指令 `fields`） | 默认 |
| `LINT-OP-GAP` | 宿主 op 表里有、本谱既没有 `[[lower.<op>]]` 也没有树型匹配覆盖的**真缺口** | `--ops <宿主 op 表>` |
| `LINT-REF-UNUSED` | 指令声明了 `group`，却没有**任何** lowering/pattern/emit/pseudo/spill 模板行首引用它 | `--refs`（opt-in） |
| `LINT-UNASSIGNED-BITS` | 指令字里**没有任何位域覆盖**的位段（按缺省 0 发射）；只对 `kind = "fixed"` 的 ISA 判 | `--bits`（opt-in） |
| `LINT-VARY-CANDIDATE` | 同一 op 的多条 lowering 规则**发射形状相同**（只差助记符/立即数/寄存器）⇒ 可用 `vary` 合并 | `--suggest`（opt-in，**只建议**） |
| `LINT-FAMILY-CANDIDATE` | 三条以上**手写**指令同形状（同 form、同 `match` 键、同操作数声明、asm 只差助记符）⇒ 可合并为一个 `[family.<名>]`；族展开出来的实例不再建议 | `--suggest`（opt-in，**只建议**） |

后三档为什么默认关（都属"作者意图"，只有作者能判）：

- `--refs`：`group` 有"给还没写的 lowering 预留多态名"的合法用法（实测三谱 28 条）；

- `--bits`：变长 ISA 的前缀/REX/ModRM 由编码器发射、不在位域表里建模（按表判必成误报，
  所以该规则跳过 `prefix_scan`）；即便定宽谱，**保留位故意不声明**也是常见写法。
  实测：x86 0 / riscv64 3（`NOP`/`ECALL`/`EBREAK` 的固定位型）/ arm64 67（全是保留位，
  抽查 `BR`/`B.cond`/`LDUR` 的固定 0 段都对得上参考编码）。riscv 的 AMO/LR/SC 的
  `aq`/`rl` 原本也在这张清单里 ⇒ **已修谱**（显式声明 RV64A 的两位并写 0，逐字节不变）；
- `--suggest`：合并与否是风格取舍（有的谱故意写开、便于各自演进）。现行基线（2026-12-05）为
  `vary` 建议 x86 45 / riscv64 22 / riscv32 22 / arm64 60，族建议 x86 22 / riscv64 9 /
  riscv32 8 / arm64 23，都钉在 `asm/ratchet/pins.txt`（`lint.vary_candidates.*`、
  `lint.family_candidates.*`）。x86 常量连续片段合并删除了 V128／V256／V512 各一组重复候选；
  riscv 的 `FCVT` 系 32 条并成四个族后，四条族建议消失。

两条判据上的讲究（都来自实测，别按直觉改）：

- **重叠必须按"逐指令视图"判**：按整张字段表判会把 riscv 的
  `shamt5`/`shamt6`、`funct5`/`funct6`/`funct7`、arm64 的 `op6`+`imm26`、两边用于全字常量的
  `word` 这类"同一批位的多种解释"全判成错——它们不在同一条指令里共存，完全合法。
  首次落地即在 arm64 抓到 4 条真阳性（STP/LDP 的 X/W：`idx3` 的 bit24 与 `op8` 常量重复写
  同一位，取值恰好一致所以黄金字节没暴露）⇒ 修谱为 `idx2`（见计划 §5 V4c 进度）。
- **`group` 未引用默认不报**：`group` 有"给还没写的 lowering 预留多态名"的合法用法（实测三谱
  28 条：arm64 27 条预留 / x86 1 条疑似残留）。它是作者意图，只有作者能判，所以留在
  `--refs` 档；写新谱时打开它抓"名字拼错 ⇒ 多态分派永不命中"最有用。

**能力缺口三类分开报**（口径 = 计划 §10.3）：给 `--ops crates/foundation/forge-ir/ops.toml`
后，工具只把**真缺口**报成结论，另打印一行覆盖率口径：

```text

# isa/x86.toml: 宿主 op 覆盖 = lowering+树型匹配 65 / 终结指令 7（谱里不该有）/ 宿主管线 51（宿主直查）/ 真缺口 3

```

- **终结指令**（`Ret`/`Jmp`/`Br`/`Switch`/`Unreachable`/`Invoke`/`AsmBr`）由生成的
  `lower_terminator` 按 `TermKind` 分派，谱里**根本不该有** `[[lower.<op>]]`；
- **宿主管线直查**的 51 条按传入的宿主 op 表计数，包含检查／饱和算术、位操作、整数除法、数值转换、取整、精确浮点取余与 AsmResult；调用序列须由目标模板声明；
- 剩下才是真缺口（口径以 `crates/tools/forge-tests/asm/ratchet/pins.txt` 的
  `lint.op_gap.*` 为准，2026-11-25 调用迁移后）：x86 **3**（`AddrSpaceCast`/`Resume`/`VaArg`）、
  riscv32／riscv64 **18**、arm64 **6**；覆盖数分别为 **65/50/62**，均包含 `OutgoingArgAddr`。
  x86／AArch64 的 `TlsAddr` 当前规则限定 ELF LP64，覆盖统计不能替代其他格式、窄指针或系统执行验收。
  AArch64 四模型规则关闭了 `TlsAddr` 缺口；RISC-V 的未实现状态仍保留为可见缺口。
  2026-11-12 的 RISC-V AtomicLoad／AtomicStore 各减少一项真实缺口，四档精确宽度
  已通过独立编码与 QEMU 执行；vary 展开后的两组建议使该提示清单从 18 增至 20。
  这是 lint 输入表的分类统计，不等于完整编译管线能力；例如 `VaArg` 实际在后端展开。
  宿主 op 表是**宿主自己的数据**（DSL 侧不留第二份会漂移的清单），因此换宿主就换一份表。

### 字段值的按变体分派（`fields_variant`）

同一条指令在不同**变体参数**下可能需要不同的字段值。用例是 riscv64 的 `rev8`：RV64 的 `imm12 = 0x6b8`、
RV32 的 `imm12 = 0x698`（只差 imm12 的 bit5 = word bit 25 = `funct7[0]`，证据是语料 `rv32zbb-only-valid.s:13`）。

```toml
[inst.REV8]
form = "I"
opcode = 0x13
match = { funct3 = 5 }
fields_variant = { imm12 = { param = "xlen", by = { 32 = 0x698 }, default = 0x6b8 } }
asm = "rev8 {dst:gpr:out}, {src:gpr}"
```

语义与约束：

- **一条声明解决两种编码** —— 不新增/不删除声明 ⇒ 投影计数、歧义名单都不受影响；

- `param` 必须是 `[meta].variants` 里声明过的参数名；`by` 的键必须在该参数的声明域内；

- `default` **必填** —— 不传参数（原生视角）时取它（因此解析**无条件执行**，早于"空参数直接返回"）；

- **解析点唯一**：只读投影通路（`apply_variants`）里把 `fields_variant` 合并进 `fields`；
  解析后**下游只见常量** ⇒ 生成器 / 解码 / 渲染 / 生成期自测零改动；
- `fields` 里同名键若同时存在，**`fields_variant` 覆盖它**（写法上仍建议只留一处，别重复）。

## 已有 ISA 谱

**发行后端**（库本体，`crates/backend/forge-codegen/src/arch/`）：

- **`isa/x86.toml`**：203 条 `[inst.<名字>]` + 18 个 `[family.<名>]`、30 个 form 预设、
  20 个 `[operand.<名字>]`、**197 条 `[[lower.<op>]]`**、154 条 `[[vectors]]` 用例；
  变长语义键，接 TargetMachine。
- **`isa/riscv64.toml`**：92 条 `[inst.<名字>]` + 24 个 `[family.<名>]`、12 个 form 预设、
  12 个 `[operand.<名字>]`、106 条 `[[lower.<op>]]`、152 条 `[[vectors]]` 用例；定宽试点
  （QEMU 真执行验证），`[machine.frame] layout = "fp-inside"` 全推导。
- **`isa/arm64.toml`**：348 条 `[inst.<名字>]` + 74 个 `[family.<名>]`、38 个 form 预设、
  51 个 `[operand.<名字>]`、16 条 `[[lower.<op>]]`、199 条 `[[vectors]]` 用例；A64 定宽后端
  （golden 依据见 `docs/reference/aarch64-encoding-ref.md`）。

> 计数口径：`[inst.*]` 与 `[family.*]` 都是**声明点**（族的一行 = 一条指令）；上面的数字是
> 2026-10 本机实测，**随覆盖增长，以 `forge-isa insts` 为准**。

**测试夹具**（**不在库里**，`crates/backend/forge-codegen/tests/isa/`；由
`tests/common/mod.rs` 用 `isa_from_file!(…)` 宿住）：

- **`demo.toml`**：同助记符多宽度自动分发演示基线。

- **`demo8.toml`**：**1 字节寄存器**回归夹具（唯一 `[reg.gpr8]` 组，宽度
  元数据全 = 1）；用例见 `tests/demo8_tests.rs`。
- **`demo_mixed16_32.toml`**：**混合字长**夹具（`kind = "mixed"`、
  `widths = [16, 32]`，低 2 位判别短/长编码）；用例见
  `tests/demo_mixed16_32_tests.rs`。
- **`demo_inst8/12/100.toml`**：指令字宽夹具（8 / 12 / 100 位；100 位 = 13 字节，
  位域落在机器字之外）。
- **`include_root.toml` + `include_base.toml`**（v18 S7d）：**多文件组合**夹具
  （`include` 片段 + `[[override]]`）；同一份谱在 `tests/common/mod.rs` 里再用
  `name`/`parts = ["encode"]` 展开一个"只有编码器"的模块；用例见
  `tests/include_tests.rs`。
- 夹具清单与用途另见 `crates/backend/forge-codegen/tests/isa/README.md`；
  库表面守卫 `tests/library_surface.rs` 保证夹具谱不会回到 `src/` 或仓库根 `isa/`。

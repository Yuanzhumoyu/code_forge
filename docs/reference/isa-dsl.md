# ISA-DSL v22 — 语法规范（唯一 DSL 语法）

> 状态：[active]（2026-10-12 更新到 v22：v18 的 S0–S7、v21 的 W1–W11、v22 的
> 「操作数声明与字段绑定就地写进 `asm`」迁移与人体工学改造均已落地）。**这是 ISA 谱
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

- [ISA-DSL v22 — 语法规范（唯一 DSL 语法）](#isa-dsl-v22--语法规范唯一-dsl-语法)

- [版本与现状](#版本与现状v22)

- [键总览（速查表）](#键总览速查表)

- [快速开始](#快速开始)

  - [谱的书写约束：严格 TOML 1.0 子集](#谱的书写约束严格-toml-10-子集)

  - [宿主接入](#宿主接入必须生成物由-build-script-预生成)

- [`[meta]` — 元信息与寄存器组](#meta--元信息与寄存器组)

- [`[encoding]` — 指令宽度三态](#encoding--指令宽度三态)

- [宽度元数据（去「宽度写死」）](#宽度元数据去宽度写死)

  - [指令字宽](#指令字宽encodingbits--逐指令-width无白名单上限)

  - [fail-closed 契约](#fail-closed-契约)

- [`[conventions]` — ISA 约定](#conventions--isa-约定)

  - [`[conventions.cond]` — 条件码表](#conventionscond--条件码表三类表三处用)

  - [`[asm.immfn.<名>]` — 立即数修饰](#asmimmfn名--立即数修饰表头即修饰名)

  - [`[conventions.mem]` — 内存操作数文本](#conventionsmem--内存操作数的文本形态)

- [写一条指令用哪几个键（决策树）](#写一条指令用哪几个键决策树)

- [操作数声明写进 `asm`](#操作数声明写进-asmv22)

- [`[operand.<名字>]` — 操作数声明](#operand名字--操作数声明)

- [`[form.<名字>]` — 编码形式](#form名字--编码形式可选预设)

- [`[inst.<名字>]` — 指令](#inst名字--指令)

- [多文件组合](#多文件组合include--override)

- [重定位表 `[asm.reloc.*]`](#重定位表-asmreloc)

- [`[asm.pseudo.<名>]` — 汇编器伪指令](#asmpseudo名--汇编器伪指令表头即名字)

- [声明注释（`doc`）](#声明注释doc可选)

- [`[family.<名>]` — 指令族](#family名--指令族唯一复用机制)

- [结构化谓词](#结构化谓词)

  - [`[pred.<名字>]` — 给谓词起名字](#pred名字--给谓词起名字)

- [`[[lower.<op>]]` — 指令选择与树模式](#lowerop--指令选择与树模式)

  - [终结序列与 ABI 相对返回槽](#终结序列jmp--br--ret与-abi-相对返回槽)

- [`[machine]` — 机器事实](#machine--机器事实)

- [`[machine.frame]`](#machineframe--帧布局)

- [`[machine.text]`](#machinetext--代码对齐与尾声标签)

- [`[machine.spill.<模板名>]`](#machinespill模板名--溢出模板)

- [asm 模板](#asm-模板)

- [代码生成输出](#代码生成输出)

  - [生成代码依赖的运行面](#生成代码依赖的运行面generated-code-runtime-surface)

  - [工具链：`forge-isa` CLI](#工具链forge-isa-cli)

  - [生成期自测](#生成期自测__spec_tests)

  - [谱内测试向量](#谱内测试向量vectors)

  - [变体参数](#变体参数metavariants--only_variants)

  - [静态体检（lint）](#静态体检forge-isa-lint)

  - [字段值的按变体分派](#字段值的按变体分派fields_variant)

- [已有 ISA 谱](#已有-isa-谱)

  - [`[conventions]` — ISA 约定](#conventions--isa-约定)

  - [`[conventions.cond]` — 条件码表](#conventionscond--条件码表三类表三处用)

  - [`[asm.immfn.<名>]` — 立即数修饰](#asmimmfn名--立即数修饰表头即修饰名)

  - [`[conventions.mem]` — 内存操作数文本](#conventionsmem--内存操作数的文本形态)

- [写一条指令用哪几个键（决策树）](#写一条指令用哪几个键决策树)

- [操作数声明写进 `asm`](#操作数声明写进-asmv22)

- [`[operand.<名字>]` — 操作数声明](#operand名字--操作数声明)

- [`[form.<名字>]` — 编码形式](#form名字--编码形式可选预设)

- [`[inst.<名字>]` — 指令](#inst名字--指令)

- [多文件组合](#多文件组合include--override)

- [重定位表 `[asm.reloc.*]`](#重定位表-asmreloc)

- [`[asm.pseudo.<名>]` — 汇编器伪指令](#asmpseudo名--汇编器伪指令表头即名字)

- [声明注释（`doc`）](#声明注释doc可选)

- [`[family.<名>]` — 指令族](#family名--指令族唯一复用机制)

- [结构化谓词](#结构化谓词)

  - [`[pred.<名字>]` — 给谓词起名字](#pred名字--给谓词起名字)

- [`[[lower.<op>]]` — 指令选择与树模式](#lowerop--指令选择与树模式)

  - [终结序列与 ABI 相对返回槽](#终结序列jmp--br--ret与-abi-相对返回槽)

- [`[machine]` — 机器事实](#machine--机器事实)

- [`[machine.frame]`](#machineframe--帧布局)

- [`[machine.text]`](#machinetext--代码对齐与尾声标签)

- [`[machine.spill.<模板名>]`](#machinespill模板名--溢出模板)

- [asm 模板](#asm-模板)

- [代码生成输出](#代码生成输出)

  - [生成代码依赖的运行面](#生成代码依赖的运行面generated-code-runtime-surface)

  - [汇编器能力](#汇编器能力targetassemblerparse_insts)

  - [解码器能力](#解码器能力)

  - [工具链：`forge-isa` CLI](#工具链forge-isa-cli)

  - [生成期自测](#生成期自测__spec_tests)

  - [谱内测试向量](#谱内测试向量vectors)

  - [变体参数](#变体参数metavariants--only_variants)

  - [静态体检（lint）](#静态体检forge-isa-lint)

  - [字段值的按变体分派](#字段值的按变体分派fields_variant)

- [已有 ISA 谱](#已有-isa-谱)

---

## 版本与现状（v22）

v22 是 v21 收口后的**人体工学改造**（破坏性重写：不保留兼容层）。写谱时只需要记住这几条"唯一"：

| 唯一 | 本节 |
| --- | --- |
| `[family.<名>]`（`body` + `rows`/`vary`）——指令族的唯一复用机制，族名即默认 `group`/引用名 | [指令族](#family名--指令族唯一复用机制) |
| 操作数声明**就地写在 `asm` 里**：`{名字:槽[:角色]}` 声明、`{@字段:槽}` 绑字段、`#序号` 钉编码序 | [内联声明](#操作数声明写进-asmv22) |
| `[encoding]` 宽度三态：`fixed` / `mixed` / `prefix_scan` | [`[encoding]`](#encoding--指令宽度三态) |
| `[asm.reloc.<名>]` / `[asm.pseudo.<名>]` / `[asm.immfn.<名>]` / `[pred.<名字>]` | 各自小节 |
| `[conventions.cond]` / `[conventions.mem]`（数据表） | [`[conventions]`](#conventions--isa-约定) |
| `include` + `[[override]]`（多文件组合） | [多文件组合](#多文件组合include--override) |
| `[[lower.<op>]]`（指令选择与树模式） | [指令选择](#lowerop--指令选择与树模式) |
| `[[vectors]]`（谱内测试向量）/ `[[override]]` | [测试向量](#谱内测试向量vectors) |
| 生成期自测 `__spec_tests` | [生成期自测](#生成期自测__spec_tests) |

**v22 的关键承诺**（v18 起的那几条继续成立）：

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
| `<root>` | `meta` | `include` `override` `encoding` `reg` `conventions` `operand` `placeholder` `enum` `form` `inst` `family` `lower` `asm` `pred` `machine` `vectors` | ISA 谱根（`include`/`[[override]]` 为多文件组合键，由 loader 合并后才进模型） |
| `[meta]` | `name` | `version` `variants` `endian` `mode` `case_insensitive_regs` `comment_char` `label_suffix` `mnemonic_case` `imm_prefix` `directive_prefix` `vector_tiers` | 元信息 + 文本约定（宽度只在 [reg.<名>] 表头里，见 [machine] 的类指针键） |
| `[encoding]` | `kind` | `bits` `widths` `max_len` `default_opsize` | 指令宽度三态：fixed \| mixed \| prefix_scan |
| `[reg.<name>]` | — | `names` `prefix` `base_index` `count` `alloc_count` `aliases` | 寄存器组；组名的数字 = **位**宽（`gpr64` = 64 位）；aliases = { 别名 = 组内下标 } |
| `[machine.stack]` | — | `slot` `align` `fp_save` | 栈槽单位/对齐/帧指针保存槽（从 `[stack]` 迁入，**单位是位**，解析期 ÷8；缺省全部派生） |
| `[machine.classes]` | — | — | 类型 → 寄存器组名（或 "unsupported"）的显式映射（从 `[types]` 迁入）；键 = 类型名（允许额外键） |
| `[conventions.modrm]` | — | `reg_field` `rm_field` `force_disp_base` | ModRM 约定（表存在即启用）：reg/rm 位域名 + 强制位移的 base 寄存器号 |
| `[conventions.cond]` | `code` | `ir` | 条件码表：键 = 汇编可见的条件名（也允许 `名 = <整数>` 简写）（允许额外键） |
| `[[conventions.prefix_scan]]` | — | `byte` `range` `effects` | 变长前缀扫描表（缺省 = x86 集）；效果清单 = `opsize16` `lock` `repe` `repne` `addr32` `addr16` `rex` `rex2` |
| `[conventions.bitsets.<table>]` | — | — | 命名位集合表（kind = "bits" 的槽用）：表名 → （名字 → 位）——源文本是名字拼接，编码取位或（允许额外键） |
| `[conventions.imm_names.<table>]` | — | — | 命名立即数表（kind = "imm" 的槽用 `names` 指名）：表名 → （名字 → 值）——一个名字 = 一个值；解析认名字也认数字，渲染时值在表里就写名字（允许额外键） |
| `[conventions.mem]` | `templates` | — | 内存操作数文本模板列表（第 0 条 = 渲染形态，其余解析专用备选；占位符 base/index/scale/disp/size） |
| `[enum.<表名>]` | — | `kind` `entries`† | 命名取值表：kind = value（名字 = 值；带 `ir` 的那张是条件码表）\| bits（名字拼接、按位或）（允许额外键） |
| `[placeholder.<名字>]` | `expr` | — | 占位符表达式（v28 M1）：`{名字}` 在生成期求值，引用固定原语/函数 |
| `[operand.<名字>]` | `kind` | `bits` `signed` `range` `unit` `value` `literal` `enum` `suffix` `symbol` `byte` `zero` `sp` `text` `size_words` `encode` `fields` `roles` `class` `cond_bank` | 操作数槽：kind = reg \| imm \| mem \| label \| cond |
| `[form.<名字>]` | — | `fields` `segments` `doc` `modrm`† `modrm_fixed`† `rex`† `vex`† `evex`† `prefix`† `opsize`† `rex_w`† `opcode_reg`† `imm`† `escape`† | 编码形式：可选的键预设（指令可逐键覆盖）；**表头即形式名**（不写 `name`） |
| `[inst.<名字>]` | `asm` | `form` `opcode` `match` `fields` `segments` `when` `effect` `roles` `data_width` `word_size` `implicit_regs` `reloc` `width` `only_variants` `fields_variant` `doc` `group` `modrm`† `modrm_fixed`† `rex`† `vex`† `evex`† `prefix`† `opsize`† `rex_w`† `opcode_reg`† `imm`† `escape`† | 指令（**表头即指令名**，不写 `name`）：编码键可与 form 预设混用（指令优先）；width = 指令字长（位），data_width = 数据宽度（位，搬运族派生的唯一人写数据） |
| `[family.<名>]` | — | `body` `rows` `vary` | 指令族：`body` 是各行共享的指令字段默认值，`rows` 每行一条指令实例（`inst` 必填，其余键即指令字段、可就地插值 `{键}`/`{inst}`），`vary` 是等长列表 zip 成行的便捷写法（与 `rows` 互斥）；族名即 `ref` 多态名 |
| `[asm.reloc.<名>]` | `semantics` `operand` | `addend` `via` `width` `fixup` | 重定位（**表头即重定位名**）：`semantics` = 宿主语义（absolute/pc_relative）、`operand` = 绑定的 imm 槽名、`addend` = 链接期加减、`via` = 值变换（引用 `[asm.immfn.<名>]`）、`width` = 补丁宽度（字节，缺省 = 槽宽）、`fixup` = 落点（slot/inst；A64 MOVW 用 inst + width=4） |
| `[pred.<名字>]` | `expr` | — | 命名谓词（**表头即属性名**，不写 `name`） |
| `[asm.pseudo.<名>]` | `asm` `emit` | `only_variants` | 汇编器伪指令（**表头即名字**）：文本级多指令展开，分派按 `asm` 的前导字面，`{名字}` 就是 `emit` 用的参数 |
| `[asm.immfn.<名>]` | `texts` `expr` | — | 立即数修饰（**表头即修饰名**）：`texts` = 同一语义的等价写法列表（`{0}` 是内层表达式），`expr` = 值语义（`{0}` 是内层值） |
| `[lower.<名字>]` | `insts` | `match` `when` `vary` `dispatch` `temps` `priority` `only_variants` `move` `movef` | 选择层（**表头即名字、同名可多块**）——名字是终结 op（Ret/Jmp/Br/Switch/Unreachable/Invoke）⇒ 终结序列（可用 {true}/{false}/{target} 符号值，且只吃 `insts`）；写了 `match` ⇒ 树型多指令匹配（名字是作者起的模式名）；其余 ⇒ op 规则（**名字就是 op 名**；一个 op 多条规则就写多块） |
| `[machine]` | — | `fixed` `scratch` `link` `gpr` `fpr` `addr` `value_gpr` `value_fpr` `frame` `padding` `arg_place` `byref_bytes` `stack` `text` `classes` `spill` `int_widths` `multiword_carry` `reg_move` | 机器事实（固定用途寄存器 / 溢出 scratch / 链接寄存器 / 五个**寄存器类指针**（组名，宽度在组名里） / 帧形状 / 帧填充 / 位置计数规则；`fixed`/`scratch`/`link`/`padding`/`arg_place`/`byref_bytes` 由 `fixed_regs`/`spill_scratch`/`link_reg`/`frame_padding`/`arg_slot`/`vector_by_ref_bytes` 改名，接收从 `[stack]`/`[emit]`/`[types]` 迁入的 `stack`/`text`/`classes`，并删除 `callee_saved_gpr`/`callee_save_slots`——callee-saved 完全归约定数据） |
| `[machine.frame]` | `sp` | `fp` `layout` `fp_push_bytes` `alloc_neg` `stack_probe` | 帧形状：栈指针/帧指针寄存器名 + 布局模式 + 帧指针保存槽 + 栈探测（唯一位置；`[abi.frame]` 已删除） |
| `[machine.frame.stack_probe]` | `symbol` `sym_inst` `sym_reg` `size_inst` `size_reg` `call_reg_inst` `call_reg` | `threshold` | 栈探测（v27 M6-78/M6-80）：帧超过 `threshold`（缺省 4096）时，序言在**帧分配之前**发 `sym_inst`（把 `symbol` 的**绝对地址**装进 `sym_reg`）+ `size_inst`（把帧大小放进 `size_reg`）+ `call_reg_inst`（经 `call_reg` 间接调用）。Windows 上单条 `sub rsp, 帧大小` 会跳过 guard page ⇒ 随机 AV，必须逐页探测（`__chkstk` 从 RAX 取分配量、自身不改 RSP）。用绝对地址而非 rel32 是因为 JIT 代码页与可执行文件可能相距远超 ±2GB |
| `[machine.text]` | — | `align_pad` `epilogue_label` | 代码对齐填充与尾声标签（从 `[emit]` 迁入；序/尾声由生成器按约定生成，谱里不再写） |
| `[machine.spill.<模板名>]` | `class` `load` `store` | `base` `when` `offset_base` `bytes` | 溢出/回填模板（表头 = 模板名，`class` = 它服务的寄存器类；`{N}` = 寄存器序号占位符；`offset_base` = `fp`/`sp` 偏移口径；`bytes` = 显式槽宽，覆盖类宽） |
| `roles 的条目（内联表）` | `role` | `class` | `roles = [ {{ role = …, class = … }}, … ]`：语义角色声明（生成器按角色查指令，取代旧的 `*_inst` 名指针）；无宽度语义的角色全 ISA 唯一，有宽度语义的按 (角色, 位宽) 唯一 |
| `[[vectors]]` | — | `asm` `bytes` `error` `partial` `comment` | 数据化测试向量：`{asm, bytes}` 正向 / `{asm, error}` 汇编错误 / `{bytes, error = "DECODE", partial}` 解码错误 / `{bytes}` 解码正向 |
| `enc / vex / evex / modrm（内联子表）` | — | `reg` `rm` | `modrm = { reg = <名\|整数>, rm = <名\|"[base]"> }` |
| `segments 的条目（内联表）` | `kind` | `fields` `bytes` `value` `map` `pp` `w` `l` `b` `z` `disp_scale` | `segments = [ {{ kind = …, … }}, … ]`：指令流里的一段（段序即发射序）；`kind` 是闭集（prefix/escape/rex/opcode/opcode_reg/modrm/vex/evex/…），VEX/EVEX 段的头字段（map/pp/w/l/b/z/disp_scale）就写在这里 |
| `vex / evex（内联子表）` | — | `map` `pp` `w` `l` `b` `z` `disp_scale` | VEX/EVEX 结构键（map/pp/w/l + AVX-512 的 b/z/disp_scale） |
| `[[override]]` | `key` `value` | — | 多文件组合：显式覆盖被包含文件里的键（点分路径 + 新值；由 loader 消费） |

<!-- END: schema-keys -->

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
    // 扫 src/ tests/ benches/ examples/ 里每一处 isa_from_file!，预生成到 $OUT_DIR，
    // 并登记 cargo:rerun-if-changed（谱的全部来源文件 + 被扫描的源文件与目录）。
    forge_isa_dsl::pregenerate_host().expect("ISA 预生成失败");
}
```

没接入时**编译期**就会明确报错（fail-closed，消息里给的是这两步），而不是悄悄让生成
模块变空——空模块会让下游几十个文件报 "unresolved import"，更难查。

**库内发行后端（v28 M2）**：`crates/backend/forge-codegen` 不再手写 `arch/*.rs`，而是由
[`isa/manifest.toml`](../../isa/manifest.toml) 驱动：每条 `[[isa]]` 给出
`name`/`module`/`spec`（可选 `parts`、`targets`、`alloc_shim`），`build.rs` 预生成后写
`$OUT_DIR/arch_registry.rs`（模块 + 目标前缀表 + `ensure_all` + alloc shim 表）与
`$OUT_DIR/backend_hooks.rs`（管线工厂 + 调用点钩子）。新增 ISA 只加谱 + 一条 manifest，
不改 `arch/mod.rs`、`pipeline_hooks.rs`、`compile.rs`。

**v19 V1b 起没有 `krate`**：生成物只依赖运行时 crate——`crate::…` 一律改写为
`forge_isa_runtime::…`、`forge_ir::…` 改写为 `forge_isa_runtime::ir::…`。因此承载谱的
crate 只需要依赖 `forge-isa-runtime`（+ build script 预生成），**不必**是 forge-codegen；
`parts` 含 `tm` 时宿主还要在启动时注册编译管线（见下）。运行面清单见
「生成代码依赖的运行面」一节。

**生成物文件的三条性质**（改生成管线前先看 `forge-isa-dsl/src/gen_file.rs` 模块头）：

1. 文件名 = **参数哈希**（谱路径 + `spec_tests`/`name`/`parts`），与内容无关——
   同一调用点改谱后路径不变（RA/缓存才认得），同一份谱的不同变体落到**不同**文件；
2. 文件里带 `#[allow(warnings, clippy::all)]`：以前生成物是宏展开结果、rustc/clippy 一律
   不 lint 它；改成文件后必须显式恢复（否则实测多出 223 条风格类警告，`-D warnings`
   门禁直接红）；
3. 只有 build script 写它（单一写者），宏侧只读路径——两侧都写会互相覆盖并造成每轮重编。

`isa_from_file!` 的完整参数表（v18 S7d 起四个）：

| 参数 | 缺省 | 作用 |
| --- | --- | --- |
| `spec_tests = <bool>` | `true` | 是否生成 `#[cfg(test)] mod __spec_tests`（见「生成期自测」） |
| `name = "…"` | 文件 stem | 覆盖生成模块名（同一份谱展开多次时必须给，否则模块重名） |
| `parts = ["encode", …]` | 四块全开 | 只生成选中的部件：`encode`/`decode`/`asm`/`tm`（见下） |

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
version = "13.0"             # 自由字符串（与 DSL 语法版本 v18 无关）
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

vector_tiers = [16, 32, 64]  # 向量类字节档位（升序；缺省 = x86 XMM/YMM/ZMM）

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
fp_save = 64                 # 帧指针保存槽**位**（= 8 字节）；缺省 = 地址类宽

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
照编），但**不进分配池**。只对**主 GPR 组**（`[machine].gpr` 或最宽的 GPR 组）
有意义；超过组大小报错。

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
  `prefix_scan` 恒 4（x86 rel32）。位段重排仍由该 ISA 的 `RelocPatcher` 负责。
- **省略整个 `[encoding]`** = 缺省 `kind = "fixed"` 且不给 `bits` 的骨架文档：
  解析与校验通过，生成期在 `inst_bytes()` 处报"bits 缺失"——省略整段
  **不会**被静默当成定宽 32。此时逐指令 `width` 也不能替代 `bits`（报错）。

用例：`crates/backend/forge-codegen/tests/demo_mixed16_32_tests.rs`
（`kind = "mixed"` 的黄金字节、按宽度分组的解码、编解码往返、截断阈值、能力集）。

## 宽度元数据（去「宽度写死」）

寄存器类/宽度**全部**从元数据派生；生成期与宿主流水线里不存留任何 x86 的
8 字节缺省（2026-09-12 重构）。这使「1 字节寄存器」这类非常规 ISA 可用；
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
| `[machine].value_fpr` | 组名 | `fpr64` 组（f64 值池；**不按最宽 FPR 组推导**） | 宿主浮点值池 |
| `[machine.stack].slot` | **位**（解析期 ÷8） | 地址类的**位**宽 | ABI 栈槽单位、alloca/聚合拆分、spill 槽对齐 |
| `[machine.stack].align` | **位**（解析期 ÷8） | `slot` | 栈对齐（prologue 帧分配对齐；x86 = 128 位 = 16 字节） |
| `[machine.stack].fp_save` | **位**（解析期 ÷8） | 地址类的位宽 | `RegInfo::frame_pointer_overhead()` |
| `[meta].vector_tiers` | 字节（升序） | `[16, 32, 64]` | 向量类档位（`reg_class_for` 取最小 ≥ 请求值） |
| `[encoding].default_opsize` | **位** | 无（decode 初始化 4 字节 = 32 位） | 生成代码里 `__opsize`（**字节**）的缺省；1 字节寄存器 ISA 写 `8` |
| `[machine.frame].fp_push_bytes` | 字节 | 地址类的字节宽 | prologue 在帧指针上方 push 的字节数 |
| `[machine].byref_bytes` | 字节 | — | 向量 by-value 阈值（超过则 by-ref 传参），同时是收参侧 by-value 判定 |

**组名就是宽度**（v21 W1）：`[reg.gpr64]` = 64 位、`[reg.fpr128]` = 128 位、
`[reg.kreg64]` = 64 位掩码；`RegClass` 的 payload 也统一为**位**，字节口径一律由
`bytes()` 派生。`[machine]` 的五个指针键只指"哪一组"，不重复写宽度；指向未声明组
或非法组名 ⇒ `validate` 报错点名该键（如 `[machine].addr = "gpr16"` 要求存在 `[reg.gpr16]`）。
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
  `__FP_OVERHEAD_BYTES` / `__VECTOR_TIERS`（生成期代码用它们，不写类字面量）。
- 宿主 `TargetRegInfo`：`default_gpr_class` / `default_fpr_class` /
  `addr_class` / `value_gpr_class` / `value_fpr_class` / `slot_bytes` /
  `vector_tiers` / `class_for_type`。DSL 生成的 `RegInfo` 全部覆写；
  trait 缺省 = 历史 x86 值（`GPR64`/`FPR64`/8/`[16,32,64]`）。

### fail-closed 契约

1. **名字解析**：`[machine].fixed/scratch/link`、
   `[machine.frame].sp/fp`、
   `[machine.spill.*].base`、`[inst.<名字>].implicit_regs` 里的物理名必须能在某个
   已声明 `[reg.*]` 组内解析——否则生成期报错（历史实现 `filter_map` 静默丢弃：
   scratch/callee_saved 缺失 ⇒ regalloc 会分配被占用寄存器）。
2. **帧寄存器**：声明了 `[machine.frame]` 却没有可解析的 `sp`（或 `fp`）→ 报错；
   完全未声明的纯寄存器夹具保留"索引 0 占位"（类 = 主 GPR 类，
   不再是 x86 的 `GPR64`）。
3. **spill 基址**：`[machine.spill.*]` 模板未写 `base` 且无 `[machine.frame].fp` → 报错
   （历史实现回退字面量 `"RBP"`）。
4. **值池门**：函数里出现的每个值类型都必须被 `class_for_type` 承载，否则
   **编译期** `Unsupported`（点名类型与值池宽度）。判据 = **值池宽度 + 寄存器
   文件存在性**：整数族要求类宽 ≤ `value_gpr_width`（1 字节 ISA 上写 `i64`/
   指针即被拒）；浮点/向量族额外要求 ISA **声明了浮点寄存器组**（无 `[reg.fpr*]`
   的 ISA 上 `f32`/`f64`/`v128`… 一律被拒——它们没有可编码的寄存器文件），
   向量再按 `vector_tiers` 夹到档位。**`[machine.classes]` 显式条目优先于以上全部规则**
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
`value_gpr_width` = 1、`[machine.stack] slot/align/fp_save` = 8 位、`[encoding] default_opsize = 8`）是这条路径的
回归夹具：`tests/demo8_tests.rs` 断言元数据派生（`GPR(8)`、1 字节槽、
sp/fp/scratch 名字解析成功、`allocatable = A0..A3`）、值池门（`i8` 可承载；
`i16/i32/i64/ptr` 与 `f32/f64/v64/v128/v256` 全部 `None`）、编码布局、
汇编→编码→解码→反汇编往返，以及宿主编译 i8 函数（机器码反汇编为
`mov A3, A0` / `mov A2, A1` / `add A1, A3, A2` / `mov A0, A1` / `ret`）、
O1 开启后（含墓碑值）仍可编译、`i64` 的编译期拒绝。

> 指令字宽是**另一条轴**，且**没有白名单/上限**——见下节「指令字宽」。
>
> **残余（有意保留）**：`wide_vec_*`/
> `frame_rbp_addr`（宽向量 by-ref/sret）这几条路径的**指令角色**目前只有 x86
> 声明；它们的内存基址已改为从 `[machine.frame].fp` 派生（不再写死 `Reg::RBP`），
> 但 lowering 侧同角色路径仍假定 x86 的 fp/sp 形态——非 x86 ISA 声明这些角色
> 会得到生成期/生成模块编译错误（fail-loud），而非静默错码。

## `[conventions]` — ISA 约定

一次声明、指令引用，避免逐指令写位域。

```toml
# v21 W2：字段**就地声明在 form 里**（`[form.<名字>].fields`），不再有 [conventions.bitfields]
#   "u5[11:7]:rd"                          连续位域（值低位对齐词低位）
#   "i13[12:1 -> 31,30:25,11:8,7]:imm_b"     散射（值位段 -> 词位块，按值低位→高位）

[conventions.modrm]            # 表存在即启用 ModRM 语义
reg_field = "modrm_reg"        # （定宽 ISA；变长 x86 直接用 ModRM 字节）
rm_field = "modrm_rm"
force_disp_base = [5, 13]      # mod=00+rm=101 是 RIP-rel，须强制位移

[conventions.cond]             # 条件码表（**唯一一份**，见下节）；不写 = 本 ISA 没有条件码
o   = { code = 0 }             # 纯汇编名（不映射 IR 条件）：o/no/s/ns/p/pe/np/po 等
b   = { code = 2, ir = "ult" } # 汇编名 + 它实现的 IR 条件
c   = { code = 2 }             # 同码别名（反汇编取同码里字母序最小的名字 → "b"）
e   = { code = 4, ir = "eq" }
z   = { code = 4 }
eq  = 4                        # 简写 = { code = 4 }，且 ir 取键名（键名恰是 IR 条件名时）

[conventions.prefix_scan]      # 可选：变长解码前缀扫描表（缺省 = x86 扫描集）
[[conventions.prefix_scan]]
byte = 0x66
effects = ["opsize16"]
[[conventions.prefix_scan]]
byte = 0x67
effects = ["addr32"]           # 地址尺寸覆盖：该前缀把地址换成 32 位（4 字节地址类）

[conventions.mem]              # 可选：内存操作数的文本模板列表（见下节；缺省 = x86 `[...]`）
templates = ["[{base}+{index}*{scale}+{disp}]"]  # 第 0 条 = 渲染形态
```

**地址尺寸覆盖**（`effects = ["addr32"]` / `["addr16"]`）：内存的 base/index 寄存器宽度
≠ `[meta].addr_width` 时（x86 在 64 位模式下写 `[eax]`），**编码器自动发**这条前缀，
**解码器看到它就把 base/index 建成覆盖宽度的地址类**（`[eax]` 与 `[rax]` 是不同地址，
不能都建成 64 位）。一个 ISA 只支持一个覆盖宽度（声明两个不同宽度报错），且覆盖宽度
必须指向本谱已声明的寄存器组。内存 base/index 必须是**地址类**寄存器（`gpr64` 或覆盖类）：
`[al]`、`[xmm0]` 解析失败。缺省扫描集**不含**这条效果——它是谱自己声明的数据。

**效果清单**（`effects` 里的名字；取值域的唯一来源是 `dsl/model.rs::PrefixEffect` 枚举，
schema/诊断/生成器共用它，不另抄名单）：

| 效果 | 含义 |
| --- | --- |
| `opsize16` | 操作数尺寸前缀（x86 `0x66`）：`__opsize` 置 16 位 |
| `lock` | LOCK（x86 `0xF0`） |
| `repe` / `repne` | REP/REPE（`0xF3`）/ REPNE（`0xF2`） |
| `addr<位宽>` | 地址尺寸覆盖（x86 `0x67`）：地址换成该位宽 —— `addr32`/`addr16` 是**同一支效果的两个参数**（8 的正整数倍；位宽要有对应的 GPR 组） |
| `rex` | REX（`0x40..0x4F`）：3 位扩展 + W |
| `rex2` | APX 的 REX2（`0xD5` + 1 字节 payload）：**吃两个字节**，5 位寄存器字段（R4/X4/B4）+ `M0` 映射位（**取代 `0F` 字节**） |

**REX2 什么时候发**（x86，v20 A7）：编码器看到任一 GPR 字段的索引 ≥ 16（= 谱里那个 GPR
组超过 16 项，也就是 APX 的 EGPR）就改发 REX2，第 4 位进 payload 的 R4/X4/B4；`M0` 由
指令的映射决定（`escape = [0x0F]` ⇒ 1，否则 0），因此**走 REX2 时不再发 `0F` 字节**。
解码侧对称：`M0=1` 时解码入口先补一个**虚拟 `0F`** 再走原来的派发树（返回的消费长度
减掉那一字节）——整棵派发树不用为 REX2 写第二份。两条 fail-closed：① **VEX/EVEX 与
0F38/0F3A** 表达不了 EGPR（本实现里它们的 GPR 字段只有 4 位）——寄存器槽装得下 EGPR 的
谱在**生成期**报错，内存**地址**是 EGPR 的在**编码期**报错（地址来自共享的地址类，不能
要求每条 VEX 指令换一个窄组）；② 高编号寄存器视图按同一能力封顶（编不出来就取到 15）。

> **S1 删除**：`[conventions.rex]`（`w_opsize`）与 `[conventions.opsize_prefix]`
> 已移除——它们 codegen 从不读取，66 前缀与 REX.W 在 `vlen.rs` 里按 `__opsize`
> 硬编码。写这两个表现在直接 `deny_unknown_fields` 报错。

### `[conventions.cond]` — 条件码表（三类表，三处用）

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
body = { form = "BCF", opcode = 0x54, asm = "b.{cname} {target:off19}" }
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
├─ 操作数：写进 asm 内联声明 —— {名字:槽[:角色]} 声明、{@字段:槽} 绑定、{@[字段]:槽} 内存形态
│   └─ 出现序 ≠ 编码序（顺序敏感）⇒ 暂用 ops 键声明（显式 #序号 仍在定稿）
├─ 搬运指令 ⇒ 另写 data_width（位）：方向 / 寄存器族 / 立即数 / 内存全由操作数结构派生
├─ 想在反汇编注释里说明 ⇒ doc（form/family 的 doc 会被继承）
└─ 语义标签 ⇒ effect（Pure/Branch…）、roles（调用约定查表用）
```

**最常见的形状（发行谱实测占 52%）**：`form + opcode + match + ops + asm`；v22 起 `ops` 并进 `asm`，
只剩 **`form` + `opcode` + `match` + `asm`** 四个键。

**不要写的**：`opcode_field` / `operand_fields`（由 `fields` 展开派生）、`[conventions.bitfields]`
（字段就地声明在 form 里）、v14 的位置引用 `"s0"`（已删，改用操作数名 / `"out"` / `"auto"`）、
`[abi]` 段（已整节删除）。

## 操作数声明写进 `asm`（v22）

v22 起，操作数**就地声明在 `asm` 模板里**；`ops`/`bind` 两个旧键**已删除**（写了报未知键，
诊断里附"你是不是想写 X"的建议）：

```toml
[inst.MOV64_RR]
form = "RR"
opcode = 0x89
asm = "{@[rm]:gprx}{dst:gprx:out}, {@reg:gprx}{src:gprx}"
```

占位符三种形态：

| 形态 | 含义 |
| --- | --- |
| `{名字:槽[:角色]}` | 声明操作数：`名字` = 生成的 `Inst` 字段名、`槽` = `[operand.<名>]`、角色缺省 `in` |
| `{@字段:槽[:角色]}` | **绑定**：把紧随其后的那个操作数绑到 `字段`；自身不打印 |
| `{@[字段]:槽[:角色]}` | 同上，但该操作数按**内存形态（MemRef）**走（等价显式绑定到字段的**内存**写法） |

规则：

- 操作数声明的**出现序 = 编码序**（与旧 `ops` 数组序同义）；一条指令的多个 `asm` 模板是同一声明表的**子序列**。
- 打印序 ≠ 编码序时用 `{名字:槽#序号}` **显式钉编码序**（一条指令里**全标或全不标**；发行谱里
  x86 的内存形态族就是这么写的）。
- 绑定占位符的 `槽`/角色必须与它绑定的操作数**一致**——不一致即编译期报错：这条把"哪个参数进哪个字段"
  从"同名 → 位置回退"的隐式链，变成可查的显式事实。
- 字段名取值域 = 该指令生效的字段（`form.fields` 的名字 + modrm/VEX 位置名 `reg`/`rm`/`vvvv` 等）；
  未声明的字段名报错，不静默回退。
- 旧写法（`ops` + `bind` + `{名字}` 引用）**已删除**；迁移器 `spec_migrate`（`forge-isa migrate`）
  能把旧谱一键迁成内联写法，等价性由"迁移前后展开逐字节相同"守住（`tests/spec_migrate.rs`）。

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
`+ - * / & | ^ << >>`；引用固定**原语源**（`out/out2/g/f/off/alloca/global/iconst/
fconst/imm0/cc/cc_inv/cond/ret/ret_src/retf/retf_src/retN/retN_src/sret/true/false/
target`）或其它定义；也可调用固定**原语函数**：`bits(v,shift,width)`、
`sext(v,width)`、`zext(v,width)`、`round(v,shift)`、`sat_sub(a,b)`、`shufps(offset)`、
`vconst_raw64()`、`vconst_raw_half(hi)`、`vconst_half(half,hi)`、`vconst_elem_bits()`、
`mem(base)`。

规则与失败模式：

- 表达式只做纯整数/位运算；`Mem`/`Cond` 参与算术 ⇒ 生成期报错。
- 未知名字、未知函数、参数越界、定义成环、覆盖原语名 ⇒ **加载期/生成期明确报错**，
  不会回退成字面量 0。
- 旧 66 个名字（`{off_f*}`、`{iconst_*}`、`{fconst_*}`、`{vconst_*}`、`{shufps_*}` 等）
  已由 `crates/frontend/forge-isa-dsl/src/dsl/codegen/default_placeholders.toml`
  以同一语法提供（数据，不是代码）；旧谱无需改动。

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

**一个值摊到多个字段（`encode` + `fields`）**：有些操作数在编码里不是"一段连续的位"，
而是被拆到几个不相邻的位域。声明 `encode` 方案 + 目标字段表后，槽的值 ↔ 那几个字段
由 DSL 统一换算（编码/解码/反汇编/生成期自测同源），谱里不写第二遍：

```toml
[operand.bitpos]               # A64 tbz/tbnz 的位序号 0..63
kind = "imm"
signed = false
bits = 6
encode = "slice"               # 位切片：按 fields 声明序从值的最低位切起
fields = ["b40", "b5"]         # b40(5 位)[23:19] + b5(1 位)[31]——两段不相邻
```

- **`slice`**：第 i 段 = 值右移(前面各段的宽度之和)，长度 = 该位域的宽度；解码反向拼回。
  校验期要求**各字段宽度之和 == 槽的 `bits`**（切完不剩也不缺）；
- **`logical_imm`**：**位掩码立即数**（ARM 系逻辑运算的立即数）——值必须是"一段连续 1 循环
  填充整个宽度"的位模式，编码成三分量 `N`(1 位) / `immr`(6 位) / `imms`(6 位)
  （`fields` 按这个顺序给三个位域，校验期钉死宽度 1/6/6；槽的 `bits` = 元素宽度 32 或 64）。
  这是**非线性**映射，故不做位切片：不可编码的值（全 0、全 1、非"连续 1 段"）在编码期报错；
  可编码集不是区间 ⇒ 生成期自测不按 lo/hi 采样边界（代表值由方案给）；
- 多字段落点的操作数：`fields` 里**每个分片都声明**（各占一个名字），槽的 `encode` 指出怎么摊；
  （写别的会被校验期拒绝）；
- 方案由**谱按名字选择**、实现由 DSL 提供（与 `kind = "cond"`/`literal`/`unit` 同类）；
  只实现于定宽（含 `mixed`）编码/解码，变长（`prefix_scan`）ISA 写它会在校验期 fail-closed。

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
- 渲染：按名字的**字典序**把置位的名字拼起来（确定性，与 `[conventions.cond]` 的"同码取字母序最小名"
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

name = "R"                     # riscv R-type（定宽）
fields = [
  "u7[6:0]:opcode",
  "u5[11:7]:rd",
  "u3[14:12]:funct3",
  "u5[19:15]:rs1",
  "u5[24:20]:rs2",
  "u7[31:25]:funct7",
]
```

字段名即**接口名**：`asm` 里声明的操作数与字段**同名**即绑定；不同名时用 `{@字段:槽}`
显式改名，再否则按 `fields` 的**声明序**取第 i 个（跳过主 opcode 字段）——这就是 v18
`operand_fields` 的位置口径，所以三份发行谱迁移时**零 `bind`**（只有 arm64 向量排列族那
13 条"三个操作数绑同一个字段"需要显式写）。指令的生成字段名仍由 `ops` 的名字决定。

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
implicit_regs = ["RDX"]        # cqo 写 RDX：regalloc 据此避开

[inst.RET]                     # 语义角色声明（见下）
roles = ["ret"]
asm = "ret"

[inst.MOVABS_GLOBAL]           # 全局地址重定位：只写引用名，语义在 [asm.reloc.<名>] 表里
reloc = "abs64"
asm = "movabs {0}, {1}"
```

**操作数声明就地写在 `asm` 里**（v22）：`asm = "add {dst:r:out}, {src:r}"`——**出现序 = 编码序**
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
| 哪个寄存器族 | 槽的 `class`（`RegClass` 自身带 `GPR`/`FPR`/`VEC`/`KReg`） |
| 立即数 / 寄存器 / 内存 | 槽的 `kind` |
| **数据宽度** | **不在结构里 ⇒ 写 [`data_width`](#inst名字--指令)** |

所以只要在指令上写 `data_width = <位>`，生成器就把它当成"一条搬这么多位的搬运"，
按调用点的 **(目的形状 × 来源形状 × 位宽)** 选指令：

- 请求 = `Reg(GPR)` / `Reg(FPR)` / `Imm` / `Mem` 的组合，加上"这次要搬多少位"
  （值的 IR 类型给出）；
- 来源是**寄存器或立即数**时取**最窄的覆盖者**（整寄存器搬移对更窄的值同样正确——
  x86 的 `mov rax, rcx` 搬 `i32` 实参不丢低位）；**涉及内存**时要求**精确**宽度
  （用 512 位的 load 取 256 位的槽会越过槽界）；
- 同一形状 + 同一位宽有**多条候选** ⇒ 生成期报错并**列出候选**（歧义由作者消歧，
  不设"钉选"注解——那就是第二套机制）；
- 该形状一条都没有 ⇒ 生成物里 fail-closed `Unsupported`（不退化、不猜）。

x86 的 `MOVSS`/`MOVSD`（共用 `fpr128` 槽）、riscv 的 `FSGNJ_S`/`FSGNJ_D`（共用 `fpr32` 槽）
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
| `call` / `call_indirect` | 直接 / 间接调用 |
| `ret` / `jump` / `branch` | 返回 / 无条件跳转 / 条件分支 |
| `test` | 条件测试（Branch 的 test-cond 序列） |
| `push` / `pop` | 硬件 push / pop（push 机制的 callee-saved 保存/恢复；缺则整机走帧内机制） |
| `frame_alloc` / `frame_free` | 帧分配 / 释放（`sp ∓ frame_size`；由生成器发射） |
| `frame_set` | 建立/恢复帧指针（`in`=源、`out`=目标，可带 imm） |
| `callee_save` / `callee_load` | 帧内保存/恢复寄存器（Reg[0]=值、Reg[1]=基址、Imm[0]=偏移）；可按寄存器类限定（`{ role = "callee_save", class = "fpr" }`：GPR/FPR 用不同指令时各申报一条，循环按寄存器类选） |
| `epilogue_jump` | 尾声跳转（缺省用 `jump`） |
| `frame_addr` | 帧内 `[FP+disp]` 地址计算（sret/by-ref 临时槽） |
| `stack_arg_load` / `stack_arg_store` | 栈参数收参 load / 传参 store；**可按寄存器类限定**（`{ role = "stack_arg_store", class = "fpr" }`：整数 store 与浮点 store 是两条指令）。**两种形状都行**（v20 V6+）：`Reg+Mem`（x86 `MOV64_MR`/`MOV64_RM`，Mem 槽填 `MemRef{base, disp}`）或 `值Reg+基址Reg+位移Imm`（RISC-V S 形式 `SD {src}, {imm}({src2})`——没有 Mem 槽的定宽 ISA 用这种；基址填机器的帧/栈基址、位移填偏移） |
| `arg_bytes_load` / `arg_bytes_imm` / `arg_bytes_add` | **按值栈实参拷贝**（v21 A2′，SysV `>16B` 聚合的调用方一侧）用的三条能力：寄存器地址 load（形如 x86 `MOV_R_MEM`：`out`=目的、`in`=**寄存器**地址——注意与 `stack_arg_load` 分工：那条的地址是 `MemRef`（**物理**基址），读不了由 regalloc 分配的虚拟指针）、立即数→寄存器（地址步长）、寄存器加（推进地址）。三条齐 ⇔ 生成物发"从指向本地副本的指针逐 8 字节拷进传出区"；缺一条 ⇒ 生成期 fail-closed。x86 三者分别声明在 `MOV_R_MEM`/`MOV_REG_IMM64`/`ADD_RM_R` 上 |

> **为什么"存到栈"仍要角色、而"搬一个值"不要**：`stack_arg_store` 与 `callee_save`
> 的形状**一模一样**（都是"把寄存器写进内存"），只有**用途**不同——用途不在操作数结构里，
> 所以必须人写。搬运族没有这个问题：一条 `mov` 就是一条 `mov`。
>
> **变参不再要角色**（v20 V6）：`va_start`/`va_arg` 由管线按约定数据展开成显式 IR
> （`forge-codegen/src/pipeline/va_expand.rs`），生成器没有变参专用臂、谱也不申报任何
> 变参能力（V4 时代的 `ptr_load`/`ptr_store`/`add_imm`/`fpr_narrow` 已删除）。

角色缺失 → 明确的 `Unsupported("<角色> 未声明")`，不再静默去查一个别的 ISA 的
指令名（v14 靠 `unwrap_or_else(|| "MOV_RM8_R64")` 兜底，共 16 处 x86 硬编码）。

宽向量 by-ref/sret 的栈拷贝**不挑变体**：生成器按参数 IR 类型的字节宽向派生表要一条
（内存形状 ⇒ 精确宽度），ISA 把 `data_width` 打在自己选定的那条指令上即可（x86 打在非对齐
`VMOVUPS_RM`/`VMOVUPS_MR`/`VMOVUPS_ZMM_MEM`/`VMOVUPS_ZMM_MR` 上）——**不按指令名探测、
也不做"非对齐优先/对齐兜底"的隐式回退**（那样等于把某个 ISA 的指令名约定写进通用生成器）。

**`reloc`**（引用名，v21 W8）：指令声明它用哪个 `[asm.reloc.<名>]` 表项；语义与绑定槽都在表里
（见下节）。生成器据此发 encoder 重定位臂，不按指令名特判。

**asm 占位符语法**：有 `ops` 时 `{名字}` 引用；助记符 = asm 首词（唯一事实来源，
无独立 `mnemonic` 字段）。`implicit_regs` 是显式隐式寄存器声明（x86 shift 用 CL、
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
- **表节合并**：`[meta]`/`[conventions.cond]` 这类表跨文件合并，重复的
  `[表头]` 视为续写（同一节的键写在不同文件里是允许的）；
- **同名标量冲突报错**（消息带两个来源文件与 `include` 链），要用
  `[[override]]` 显式覆盖——取代"后出现的赢"这种隐式规则；
- **`[[override]]` 的 `key` 是点分路径**（`meta.version`、
  `conventions.cond.eq.code`），`value` 是新值；覆盖目标在所有文件里都不存在时报错
  （拼错的键不会静默生效）；
- **诊断指向真正写那一行的文件**：多文件谱的 `路径:行:列` 是合并后的来源映射，
  不是"合并文本里的第 N 行"；
- **递归深度上限 8**；同一文件被包含两次（含成环）报错；

- 生成物登记**所有来源文件**的 `include_bytes!`，改任一片段都触发重编译。

`include` 与 `[[override]]` 是**组合键**：合并后的文本里不再出现它们，因此模型
（`deny_unknown_fields`）看不到；若绕过加载器直接把裸文本交给解析器，校验会明确
报错而不是静默忽略（`forge-isa validate`/`isa_from_file!`/`expand_file` 都走加载器）。

`forge-isa fmt <谱.toml>`（`--out <文件>`）打印/写出**合并后的单文件谱**——把
"多文件"折叠成一份可读、可继续编辑、可单文件分发的 TOML（夹具
`crates/backend/forge-codegen/tests/isa/include_root.toml` 就是活例子）。

## 重定位表 `[asm.reloc.*]`

```toml
[asm.reloc.abs64]              # 表头 = 重定位名；指令引用：reloc = "abs64"
semantics = "absolute"         # 宿主语义（有限集合）：absolute / pc_relative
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
width = 4                      # 缺省：absolute 用槽宽、fixup 用指令末尾该槽区间
fixup = "inst"
```

| 语义 | fixup 落点 | 宿主 `RelocKind` |
| --- | --- | --- |
| `absolute`（缺省 `fixup = "slot"`） | 指令**末尾该槽的字节区间**（补丁宽度 = `width`，缺省 `ceil(槽宽/8)`） | `Absolute(width)` |
| `absolute` + `fixup = "inst"` | **指令起始**（补丁宽度 = `width`，须显式写） | `Absolute(width)` |
| `pc_relative` | **指令起始**（补丁宽度 = 指令字长） | `Relative(字长, 0)` |

> **`width`/`fixup` 的用途**（v27 M6-112）：AArch64 的 `MOVZ/MOVK` 用 16 位立即数位段承载
> 全局地址的分片，ELF 的 `R_AARCH64_MOVW_UABS_G0..G3` 是**整条指令字**的重定位（补丁宽度 4、
> 落点 = 指令起始），与 x86 `MOVABS_GLOBAL` 的"槽宽即补丁宽度"不同。置
> `fixup = "inst"` + `width = 4` 即可用同一条数据通路表达，无需宿主分支；链接器类型号
> 仍写在 `conventions/*.toml` 的 `[link.elf]`。

- **省略 `operand` = 仅命名**（v27 M6-98）：该指令必须自带 **label 槽**（分支/调用）；
  label 槽逃逸成**外部符号**（函数符号 `@N`）时，`Relocation` 带上这个名字，
  `forge-object` 按目标约定 `[link.<format>]` 的 `(格式, 名字)` 落链接器重定位类型
  （arm64 `BL` → `call26` → `R_AARCH64_CALL26`）。**函数内部**的 label 不受影响
  （仍走 `use_label_at` 的谱内补丁）。**注意**：对象层的具体类型号写在
  `conventions/*.toml`（见 `docs/reference/calling-conventions.md`），所以新增指令集
  只加 TOML，不改 `forge-object`/`forge-rustc`。

- **补丁器由谱面生成**（v21 W8，已落地）：定宽 ISA 的补丁器读回指令字 →
  `decode_partial` 还原指令 → 把 `d` 写进该变体的 **label 槽字段**（有 `reloc` 声明时
  用声明的 `operand`，否则用 `Label` 槽）→ `encode` 重放整字。散布位段用的是编码器
  **同一份字段放置代码**，因此"汇编器里的数字写法"与"编译器打补丁"必然同口径。
  生成物在 `impl TargetMachine` 里覆写 `reloc_patcher()` ⇒ **宿主没有按 ISA 名的分发，
  也没有手写补丁器**（变长 ISA 走通用路径：那边 label 槽是尾部连续 imm）。
  `addend` 经 `RelocKind::Relative` 的修正字段进来（因此它**参与**补丁值）。
- `via`（可选）：值先过该 `[asm.immfn.<名>]` 的 `expr` —— riscv 的 `pcrel_hi`/`pcrel_lo`
  就是这样复用已声明的 `hi = ({0} + 0x800) >> 12` 与 `lo = (({0} & 0xfff) ^ 0x800) - 0x800`，
  于是谱面不再需要宿主为它写代码。`pcrel_lo` 另写 `addend = 4`：`addi` 紧跟 `auipc`，
  偏移要相对 **auipc** 地址算。
- **已知边界**：识别靠解码，因此"解码先命中的变体没有该槽"的位模式（`imm = 0` 的 `addi`
  形状会命中 riscv 的 `MOV_RM8_R64`/`Nop`）会**明确报错**而不是静默不动。
- 指令侧只有 `reloc = "<名>"`：编码器对该指令发固定重定位（汇编期 imm 槽 < 0 时
  = 全局符号引用 `"G{id}"`，≥ 0 时是普通立即数），**不按指令名特判**。
- 校验：表项名非空唯一、`operand`（若写）已声明且是 imm 槽、指令引用的名字必须存在、
  该指令确实有那个槽的操作数（仅命名形态则要求指令带 label 槽）、语义名必须是宿主已知的两个之一。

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
| 算术 | emit 行里的表达式由**既有表达式求值器**求值（`+ - * / % << >> & \| ^ ~`、括号、`.equ` 符号）——本能力不引入新的表达式语言 |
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

`[inst.<名>]`、`[form.<名>]` 以及 family 的 `body` 上都能写 `doc`。它进**生成物**
（`Inst` 变体上的 `#[doc = …]`，rustdoc 可见），也进 `forge-isa insts`/`explain` 的 `doc` 列。
三处都可以不写；都不写时生成物一字不加。

**继承顺序**（从高到低）：

1. `[inst.<名>].doc`——指令自己的；
2. family 的 `body.doc`——展开时写进**每一行**的 `doc`，所以行键（`{cc}` 之类）在这里就能用；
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
body = { form = "RR", doc = "{name}：{dst.width} 位 {family} 运算（{ops}）", asm = "alu {dst}, {src}" }
rows = [ { inst = "ADD_RM_R" }, { inst = "SUB_RM_R" } ]
```

## `[family.<名>]` — 指令族（唯一复用机制）

> **状态**：这是**唯一**的指令复用机制（更早的族/模板/别名三种写法都已删除，不是并存）。两个旧场景各自变成一条普通规则：**多条指令共用一份声明** →
> 族的 `body` + `rows`；**一个引用名指向多条指令** → 指令属性 `group`（族名即默认 `group`）。

```toml
[family.ADDIMM]                       # 表头即族名（诊断名，也是默认 group/ref 名）
body = { form = "ALUIMM", opcode = "{opcode}",
         asm = "add {dst:{slot}:out}, {src:{slot}}, #{imm:imm12u}" }
rows = [                              # 每行一条指令：inst 必填，其余键是该行的取值/字段
  { inst = "ADDIMMX", slot = "r64", opcode = 0x91, roles = ["frame_free"] },
  { inst = "ADDIMMW", slot = "r32", opcode = 0x11 },
]
```

三句话讲完语义：

- **`rows` 是事实载体**：一行 = 一条指令，`inst` = 指令名（全 ISA 唯一）；
- **`body` 是共享默认值**：行里的同名字段覆盖它，表（`fields`/`modrm`/…）**递归合并**；
  不给 `body` 就是"一组各自独立的指令"；
- **插值**：字符串里的 `{键}` 取该行的值（`{inst}` = 实例名，`{键.lower}` 取小写）；
  整串恰为一个占位符时**保留类型**（`opcode = "{opcode}"` 得到的仍是整数）；不是本行键的
  `{…}`（如 asm 里的 `{dst:{slot}:out}` 里那层 `{slot}`）按内层先替换，最终交给内联声明/操作数校验。

行键分三类，规则**只由 `body` 决定**（不需要记额外语法）：

| 行键 | 含义 |
| --- | --- |
| `body` 里有同名键 | **覆盖**它（表递归合并，其余整体替换） |
| `body` 没有、但 body 字符串用 `{键}` 引用了它 | **纯参数**：只参与插值，不进指令字段（如 `slot`） |
| 其余 | **指令字段**（拼错被 `Instruction` 反序列化点名拒绝，错误消息带族名与实例名） |

`group` 就是普通指令字段：写在 `body` 里 = 全族共用（多态引用），写在行里 = 该行特有。
多条指令共用同一个 `group` 时，lowering/pattern/emit 的行首可写这个引用名，codegen 按操作数
签名（reg/imm/mem/cond）消歧。`group` 与指令名同池，故不得与任何指令名重名。

**写法要点**：

- `rows` 是 TOML 数组：`rows = [ { … }, … ]`（一行一条，推荐；字段多时数组元素可换行）；
  与 `rows` 互斥的紧凑写法是 `vary = { 键 = [...] }`（等长列表按下标 zip 成行）；
- 展开在**解析期**完成：下游（校验/代码生成）只看到普通指令，生成器一行未改；
- 诊断锚在**族声明**：消息前缀是 `[family.X]`（X = 族名），并在块内精准到出错的那一行/那个
  `inst`——不会指向源里根本不存在的段；
- `rows` 为空、`inst` 为空、行键拼错的参数名、`body` 非内联表都是编译期错误。

**迁移**：`forge-isa migrate <谱>` 把旧写法（`ops`/`bind` + 纯 `{名字}` 引用）一键迁成内联声明，
等价性由"迁移前后展开逐字节相同"守住（`crates/frontend/forge-isa-dsl/tests/spec_migrate.rs`）。
更早的族/模板/别名三种机制的对应关系见 [`docs/archive/isa-dsl-v12-v17.md`](../archive/isa-dsl-v12-v17.md)。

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
| `cond` | 比较条件 id（Fcmp→fcmp_id、Icmp→icmp_id；setcc/cmovcc 用） |
| `imm0` | `current_immediates[0]`（Vextract/Vinsert/Vsplit 的 lane 索引；**AtomicRmw 的 op 判别值**：Xchg=0/Add=1/Sub=2/...） |
| `iconst` | 当前指令常量池解析出的**真值**（signed i64；与 `imm0` 的"池索引"区分） |
| `[pred.<名字>]` 声明的名字 | 见下节（值 = 1/0） |

### `[pred.<名字>]` — 给谓词起名字

同一个条件在多条规则里重复时，用 `[pred.<名字>]` 起个名字（一次声明、多处引用）：

```toml
[pred.is_64]
expr = { eq = ["rs1_width", 64] }

[[lower.Iadd]]
when = { eq = ["is_64", 1] }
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

### 终结序列（`Jmp` / `Br` / `Ret`）与 **ABI 相对返回槽**

终结 op（`Jmp`/`Br`/`Ret`/`Switch`/`Unreachable`/`Invoke`）的序列写在**终结层**，
因为分支的 then/else 块号只有终结层拿得到：

```toml
[[lower.Jmp]]
insts = ["JMP_REL32 {target}"]                     # {target} = 目标块号

[[lower.Br]]
insts = ["TEST_RM_R {cond}, {cond}", "JCC_REL32 {cc}, {false}", "JMP_REL32 {true}"]
# {cond} = 条件寄存器（lowering 把 IR 条件值绑上去）；{cc}/{cc_inv} = [enum.cond] 反查；
# {true}/{false} = 两个后继块号

[[lower.Ret]]
when = { bank = "gpr" }                            # ← 按 **IR 语义** 分支（键是数据）
insts = ["MOV_RM8_R64 {ret_src}, {ret}"]

[[lower.Ret]]
when = { bank = "fpr", width = 32 }                # 32 位浮点：x86 是另一条指令
insts = ["MOVSS {retf}, {retf_src}"]

[[lower.Ret]]
when = { bank = "fpr", width = 64 }
insts = ["MOVSD {retf}, {retf_src}"]
```

**为什么 `return` 归 lowering 而不归汇编层**：`return` 是 **IR 语义**——汇编侧可能根本没有
对应指令（要靠 `mov`/`jmp`/`pop` 之类微指令拼），而 IR 语义在各 ISA 之间是**稳定的那一侧**
⇒ 形态多变的部分正应该在这里被吸收。于是谱面用**IR/ABI 相对**的名字，不用 ISA 寄存器名：

| 占位符 | 含义 | 谁绑定 |
| --- | --- | --- |
| `{ret}` / `{retf}` | **ABI 返回槽**（整数 / 浮点）——"返回值要去的那个槽" | 宿主约定（plan 的 `ret` 槽或 `conv.ret_gpr`；缺 ⇒ fail-closed） |
| `{ret_src}` / `{retf_src}` | 承载返回值的**虚拟**寄存器（像 `{cond}`：字段先填 0，由 `map_reg_field` 把 IR 返回值绑上去） | 终结 lowering |
| `{sret}` | **按引用返回的隐藏指针**（>16B 向量的落点）——是**内存操作数**占位符：`MemRef { base: Some(__sret), disp: 0 }` | 宿主约定（布局的 `hidden_sret`；缺 ⇒ fail-closed） |
| `{retN}` / `{retN_src}` | **多值返回的第 k 个分量**（循环内逐次绑定）：第 k 个返回槽 / 第 k 个结果值 | 终结 lowering（布局的 `Pair`/`Group` 第 k 项） |

**条件键是数据，不是枚举**（这是刻意的——`ret_kind = "f32"` 那种写法会把宽度写死，
f8/f16/f128、i8…i128、任意宽度指针都表达不了）：

| 键 | 取值 | 语义 |
| --- | --- | --- |
| `bank` | `"gpr"` / `"fpr"` / `"vec"` | 返回值落在哪个寄存器银行（**IR 侧封闭集**） |
| `width` | **任意位宽整数** | 值占多少位（不写 = 不限宽度） |
| `by_ref` | `true` / `false` | 是否按引用返回（ABI 的 sret 形态） |
| `multi` | `true` / `false` | 是否多值返回 |

银行/宽度/是否按引用都是**运行期**事实 ⇒ 规则编译成生成物里的 `if` 链；
**没有任何规则命中时**逐字回落到原来的四形态分派（行为不变）。
裁决 = **具体优先**：条件键多者赢，同键数按声明序 ⇒「一条宽的兜底 + 若干窄的特例」是自然写法。
`when` 是 `[lower.Ret]` **必需**的（不写就等于宣称所有形态都下放），
且未知键/未知银行会被拒（`ret_kind` 这类拼错不会静默）。
目前下放了 `bank = "gpr"`、`bank = "fpr"`（三谱）与 **`bank = "vec", by_ref = false`**
（≤16B 按值向量，x86 = `MOVAPS {retf}, {retf_src}` —— `bank = "vec"` **必须**写 `by_ref`，
否则分不清按值向量与 >16B 的 sret）；
`by_ref = true`（>16B 向量的 sret，**必须**配 `bank = "vec"`）也已下放——按**精确总位宽**分档（x86：`width = 256` → `VMOVUPS_MR
{retf_src}, {sret}`、`width = 512` → `VMOVUPS_ZMM_MR …`）。注意 `width` 对向量是**总位宽**（`type_bits_of`
对向量给的是**元素**位宽，生成器内部按 `size_bytes * 8` 折算）。
**多值返回**（`multi = true`）用**逐分量模板**表达——多值没有单一 `insts` 序列，`insts` 写空数组，搬运写在 `move`（整数分量）/`movef`（浮点分量）里
，对每个结果重复一次，里面的 `{retN}`/`{retN_src}` 指**第 k 个分量**：

```toml
[[lower.Ret]]
when = { multi = true }
insts = []
move = ["MOV_RM8_R64 {retN_src}, {retN}"]        # 整数分量（不限宽度）

[[lower.Ret]]
when = { multi = true, width = 32 }                # 浮点分量按**分量位宽**分档
insts = []
movef = ["MOVSS {retN}, {retN_src}"]
```

分量的银行由布局给的那一项决定（`is_int`/`is_fp`），位宽取该分量的 `type_bits_of`；缺对应模板 ⇒ 生成物里 fail-closed。
**至此 `[lower.Ret]` 的五类形态全部在谱面**：`bank = gpr` / `fpr`（任意宽度）/ `vec + by_ref = false` / `vec + by_ref =
true`（sret）/ `multi = true`。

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
when = { eq = ["rd", 32] }
insts = ["mov_mem32 {out}, [{0}]"]
[[lower.Icmp]]
when = { eq = ["rs1_width", 32] }
insts = ["xor {out}, {out}", "cmp32 {1}, {0}", "setcc {out}, {cc}"]
```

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
when = { and = [ { eq = ["rs1_width", 64] }, { in = ["elem", [3, 4]] } ] }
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
| `{shufps_imm8}` / `{shufps_imm8_hi}` | SHUFPS mask 常量（低/高 2 位字段） |
| `{vconst_lo2}` / `{vconst_lo}` / `{vconst_hi}` / `{vconst_lo_hi}` / `{vconst_hi_hi}` | 向量常量字节池拆分（V64/V128/V256 lane 位模式）。`{vconst_lo}`/`{vconst_hi}` 对 32 位元素是 **x86 `PUNPCK` 交错序**（`lane0 \| lane2 << 32` / `lane1 \| lane3 << 32`），供 SSE 拼装用 |
| `{vconst_lo_f0}`..`{vconst_lo_f3}` / `{vconst_hi_f0}`..`{vconst_hi_f3}` | 向量常量的 **16 位分片**（f0=[15:0] 低位序，与 `{iconst_f*}` 同序）；`lo`/`hi` = 128 位常量**内存序连续**的低/高 64 位（字节 `[0,8)`/`[8,16)`，端序按常量池记录解释）。A64 的 `Vconst` 用它拼 `movz+movk` → `fmov d` + `INS d[1]`（v27 KD-05）；**不改**上面 `{vconst_lo}`/`{vconst_hi}` 的交错序语义 |
| `{cc}` | 当前 IR 比较条件 → 本 ISA 条件码（**查 `[conventions.cond]` 的 `ir` 字段**；宿主函数 `intcc_name` 只做"IR 码 → 条件名"） |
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

- **Call**：`CALL_RIP_REL` 的 Label 槽 `rel<0` 编码函数符号 `-(FuncRef+1)` →
  encoder 转 `add_reloc(CALL, "@N")`（JIT 符号表按 FuncRef 序注册）；`rel>=0` 为
  块内 label（REL4）。
- **GlobalAddr**：`MOVABS_GLOBAL` 的 imm 槽 `<0` 编码 GlobalId `-(id+1)` →
  encoder 转 `add_reloc(ABS8, "G{id}")`（JIT 编译模块时按全局变量注册数据段符号
  并即时 patch）；imm≥0 为普通 64 位立即数。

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
  `continue` 跳过这些已发射的指令。
- **裁决序**：块内逆序预扫，模式按（节点数降序）试匹配，最大树优先；`when` 对根
  指令的派生属性求值（与 `gen_lowering_attrs` 的 `__attr` 同语义）。
- **发射**：`TargetLowering::lower_pattern(name, &leaf_xregs, &results, ctx)`，
  复用现有 XReg/InstPacket 全管线，不改 IR、不 clone Function。默认实现返回
  Unsupported（不声明匹配树的 ISA 不生成该方法体）。

上例把 `Fadd(Fmul(a,b),c)` 融合成 3 条（movss/mulss/addss），比逐条 lowering
（Fmul 2 条 + Fadd 2 条 = 4 条，且各带一条 mov 拷贝）省 1 条 mov。

## `[machine]` — 机器事实

**只描述"这台机器是什么样"**，不放任何约定内容（v20 A5-3 起是这些键的正式位置）：

```toml
[machine]
fixed = ["X0", "X1", "X3", "X4"]        # regalloc 不可分配（zero/ra/gp/tp 之类）
scratch = ["X5", "X6"]                  # 溢出与栈参数收参的临时寄存器
link = "X1"                             # call 写返回地址的寄存器（x86 写栈 ⇒ 不声明）
padding = 8                             # 帧填充字节（x86 = 8；riscv/arm64 = 0）
arg_place = "by-position"               # 位置计数：by-class（缺省）/ by-position（x86）
```

`frame_padding`（A5-3 起在此）：`sub rsp` 之外还要多减的字节数，使 call 点的 `rsp` 回到
`[machine.stack].align` 对齐。它是**机器事实**——由这台机器的帧机制（fp-outside 的 `push fp` +
推入 callee-saved 的次数）与入口 `rsp` 的模数共同决定：x86 = `push rbp` + 7 次 `push`
（8 次、偶数）而入口 `rsp ≡ 8 (mod 16)` ⇒ 补 8（缺省 0 会让系统 DLL 在未对齐栈上崩）；
riscv/arm64 用显式 `sub sp`，`fp-inside` ⇒ 0。约定侧的同名字段是
`AbiRules::frame_padding`（进 plan，管线优先读）。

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
fp_push_bytes = 16         # prologue 在帧指针上方 push 的字节数（x86 = 8）
alloc_neg = true           # 帧分配立即数取负（riscv addi sp,sp,-N；x86 SUB 语义不需要）
```

这五个键是**机器事实**（这台机器怎么建帧），不是约定内容；"保存谁、栈参数怎么排"
属于**调用约定层**（`forge-abi` 的绑定/规则）的内容，见
[`docs/reference/calling-conventions.md`](calling-conventions.md)。

**`layout` 模式**（S5）：决定 callee-saved 保存槽相对帧的位置，其余帧数值全部由
运行期推导（`pipeline/frame_layout.rs::frame_layout_info`），不再手写魔法数：

- `fp-outside`（缺省，x86/demo）：callee-saved 用硬件 push 在帧指针**上方**（帧外）。
  spill 槽 sp_base = -(frame) - callee_saved_bytes、栈槽基准 fp - callee_saved_bytes。
- `fp-inside`（riscv）：ra/fp/callee-saved 保存槽在帧**内顶部**（帧件的 `callee_save` SD
  到 `[sp+frame-fp_push-(k+1)*8]`，帧分配覆盖到固定最小帧）。spill 槽
  sp_base = -(frame)（帧内底部）、栈槽平移 = fp_push。

> **S5 删除** `min_frame_bytes`/`callee_saved_bytes_override`/`stack_slot_shift`
> 三个纯 riscv 旋钮——它们全部可从"`layout` + `fp_push_bytes` + callee_saved 表"
> 推导（已核对现值：fp-inside → 104 = 16 + 11×8、override 0、shift 16）。`alloc_neg`
> 保留为布尔（帧分配/释放**指令**已移到 `roles` 的 `frame_alloc`/`frame_free`；
> `frame_set`/`callee_save`/`callee_load` 是能力角色）。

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
```

**生成器怎么拼序/尾声**（同一份生成物、按能力角色选指令；缺角色 ⇒ 该步不发射）：

| 步 | 角色 | 说明 |
| --- | --- | --- |
| 帧分配 / 释放 | `frame_alloc` / `frame_free` | `sp ∓ frame_size`（符号由 `[machine.frame].alloc_neg` 定）；`frame_size == 0` 不发 |
| 建立 / 恢复帧指针 | `frame_set` | 序言 `fp ← sp`（定宽 ISA 带 `+ frame_size`）、尾声 `sp ← fp`（push 机制） |
| 保存 / 恢复 callee-saved（push 机制） | `push` / `pop` | 硬件压栈（x86）；保存哪些**只有约定数据一个来源**（`AbiPlan.callee_saved`），序言/尾声按 `AllocResult::callee_saved_to_save`（= plan 的整张表）运行期循环（v21 W9：谱面两键已删除） |
| 保存 / 恢复 callee-saved（帧内机制） | `callee_save` / `callee_load` | `Reg[0]=值、Reg[1]=基址、Imm[0]=偏移`；保存 plan 的整张表（同上），ra/fp 在帧顶 `fp_push_bytes` 区 |
| 返回 | `ret` | 尾声最后一条 |

顺序由**机制**决定（谱里声明了 `push`+`pop` ⇒ push 机制；否则帧内机制）：
push 机制 = `push fp` → `frame_set` → 逐 `push` → **收参** → `frame_alloc`；
帧内机制 = `frame_alloc` → 存 ra/fp → `frame_set` → 逐 `callee_save` → **收参**，
尾声镜像。三条不变量：**保存早于收参**、帧内保存槽只在 `frame_alloc` 之后写、
尾声与序言同源（同一份列表与偏移公式、逆序恢复）。

收参本身也是生成器的事（`AllocResult::call_layout`，见
[`calling-conventions.md`](calling-conventions.md) 的「④ 发射侧」）——谱里写
`@move_args` 会被明确拒绝并给出迁移提示。

**代价**：谱再也无法给函数插入"任意序言步骤"（vzeroupper、栈探测、GOT 建立等）。
真需要时**加角色**（上层能看见的能力），不回到自由模板——这是"指令保持裸的、
调用平衡交给约定层"的取舍。

## `[machine.spill.<模板名>]` — 溢出模板

callee-saved 保存/恢复与寄存器溢出用的 load/store 指令 + 基址寄存器。**表头 = 模板名**
（任意名字），`class` 说清它**服务**哪个寄存器类（已声明 `[reg.<名>]` 的组名，或
`[meta].vector_tiers` 里的向量档如 `vec512`）——生成器按 class 的**族与宽度**分派
（GPR 族取一份；浮点/向量族按宽度分档）。可选 `bytes` 显式给出槽宽（字节），
**覆盖由 class 推出的类宽**：同一寄存器类需要多档时写多条（例如 riscv `fpr32` 值池
用 `bytes = 8` 的 FLD/FSD 档覆盖 f64），不必再造一个同名寄存器组。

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
> spill 指令照常支持），按槽类型绑定语义：Reg 槽 → `__dst`（load 目标 / store 源）、
> Mem 槽 → MemRef{base, __off}、Imm/Label 槽 → `__off as i64`；字面物理寄存器 →
> 基址（riscv `X8`）；字面立即数 → 固定值。

`base` 的选取是递归安全的关键（见 riscv TOML 注释）：`base = fp`（帧指针）时
emission 的 sp_base = `-(frame) - callee_saved_bytes` 是**相对帧指针**的偏移，spill
槽落在 `[fp - frame + off] = [sp + off]` 帧内底部；`base = sp` 会双重减 frame（spill
槽落帧外更深处），递归时与 callee 帧重叠（ra 槽被覆盖 → ret 跳 0，实测 fault_fetch
epc=0）。

**`offset_base`（v27 M6-106）**：偏移的**基准寄存器口径**（不是 `base` 那个"模板里
写的基址名"）。缺省 / `"fp"` = 发射侧传「相对帧指针」的**有符号**字节偏移（imm9 /
有符号 imm12 能直接表达）。`"sp"` = 发射侧改传「相对栈指针」的偏移
（fp-inside 布局下 = `frame + fp_offset`，**恒非负、按槽宽对齐**），模板必须用
**无符号 scaled imm12** 形态（如 A64 `load = "LDRX {0}, SP, {1}"`）——这是大帧
（> ±256B）能继续溢出的唯一办法；生成物按寄存器类回答 `spill_offset_from_sp`，
未声明的类仍走 fp 口径。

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
占位支持 `{0}`/`{1}` 位置形态（无 `ops` 的旧式）与 `{名字}` 命名形态（有 `ops`）。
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
  `reloc_patcher::{register_reloc_patcher, reloc_patcher_for, RelocPatcher}`、
  `target::TargetMachine`。

`forge-codegen` 全部 `pub use` 转发这些项（内部路径不变）；运行时侧的守卫是
`crates/foundation/forge-isa-runtime/tests/runtime_surface.rs`；"在**非**
forge-codegen 的 crate 里生成谱"这件事本身也是守卫（`tests/common/mod.rs`、
`examples/isa-host-demo`——少一个 `pub` 就编译不过）。

### 汇编器能力（`TargetAssembler::parse_insts`）

- **`.equ name, expr` / `.set name, expr`**：符号常量（两个名字等价；**顺序求值**，
  前向引用失败，同名后定义覆盖前定义）。引用它的地方与字面量走**同一套值语法**：
  立即数与**内存位移**都能写（`cmp eax, FOO`、`mov rax, FOO[rbx]`、`[rbx+FOO*2]`）。
- **立即数表达式**：`+ - * / % << >> & | ^ ~ ! ( )` 递归下降求值（一元 `+` 是恒等、
  `~` 是按位取反、`!` 是**逻辑非**——上游语料 `lh t1, !1(zero)` 期望位移 0 而不是 -2）；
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
| `explain <谱.toml> <指令名>` | 单条指令的完整来源：来自哪个模板的哪一行、该行与模板 `body` 的键、生效规格逐字段 |
| `diff <a> <b>` | 两份谱的**规格 diff**（增/删/改字段），逐字段列出 `字段: A → B` |
| `schema [--out <file>]` | 打印/写出 ISA-DSL 的 **JSON Schema**（仓库根的 `isa-dsl.schema.json` 由此生成） |
| `fmt <谱.toml> [--out <file>]` | 打印/写出**合并后的单文件谱**（多文件 `include` 折叠成一份；v18 S7d） |
| `lint <谱.toml>` | 静态体检：报"写了却用不上 / 自相矛盾 / 宿主覆盖不到"的声明（v19 V4；八个码见下节），三份发行谱零结论 |
| `test <谱.toml>` | 零宿主临时 crate 里跑谱内测试向量（v19 V3；不起后端 crate） |

约定：默认人类可读，`--json` 给机读输出（手写发射器，不引 `serde_json`——与方案 §10.4
"不新增依赖"一致）；退出码 `0` 成功 / `1` 诊断或失败 / `2` 用法错误。

```bash
cargo run -p forge-isa -- validate isa/x86.toml
cargo run -p forge-isa -- insts isa/riscv64.toml
cargo run -p forge-isa -- explain isa/arm64.toml ADDREGW
cargo run -p forge-isa -- diff old.toml new.toml          # 迁移前后"展开后有效规格"对照
cargo run -p forge-isa -- schema --out isa-dsl.schema.json  # 重新生成编辑器补全用 schema
cargo run -p forge-isa -- fmt tests/isa/include_root.toml   # 多文件 → 单文件（stdout）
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
| `when = { xlen = [64] }` | `[inst.<名字>]` / `[family.<名>].body` 与行 / `[machine.spill.*]` / `[asm.pseudo.<名>]` / 树型匹配 | 该声明**只在**这些取值下存在（六处同一判定：`dsl::model::variants_keep`；spill 上叫 `when`） |
| `params = { xlen = 32 }` | `isa_from_file!` 宏参数 | 生成期投影（参数进生成物文件名哈希：同一份谱的两个变体落到不同文件） |
| `--params xlen=32` | `forge-isa validate\|insts` | 工具期投影（`--params a=1,b=2` 可多次/逗号分隔） |

投影语义（**默认档逐字节不变**：`params` 为空 ⇒ 不过滤、不替换）：

1. **参数校验**：名字必须在 `[meta].variants` 里声明、取值必须落在声明域内，否则
   `DSL-META` 报错并列出已声明的名字（拼错参数名不会静默"什么都没发生"）；
2. **过滤**：只对**调用方传了的**参数做排除——`only_variants` 里提到 `xlen` 而本次只传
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

后三档为什么默认关（都属"作者意图"，只有作者能判）：

- `--refs`：`group` 有"给还没写的 lowering 预留多态名"的合法用法（实测三谱 28 条）；

- `--bits`：变长 ISA 的前缀/REX/ModRM 由编码器发射、不在位域表里建模（按表判必成误报，
  所以该规则跳过 `prefix_scan`）；即便定宽谱，**保留位故意不声明**也是常见写法。
  实测：x86 0 / riscv64 3（`NOP`/`ECALL`/`EBREAK` 的固定位型）/ arm64 67（全是保留位，
  抽查 `BR`/`B.cond`/`LDUR` 的固定 0 段都对得上参考编码）。riscv 的 AMO/LR/SC 的
  `aq`/`rl` 原本也在这张清单里 ⇒ **已修谱**（显式声明 RV64A 的两位并写 0，逐字节不变）；
- `--suggest`：合并与否是风格取舍（有的谱故意写开、便于各自演进）。实测 x86 55 /
  riscv64 22 / arm64 7 组同形状规则。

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

# isa/x86.toml: 宿主 op 覆盖 = lowering+树型匹配 100 / 终结指令 6（谱里不该有）/ 宿主管线 7（宿主直查）/ 真缺口 3

```

- **终结指令**（`Ret`/`Jmp`/`Br`/`Switch`/`Unreachable`/`Invoke`）由生成的
  `lower_terminator` 按 `TermKind` 分派，谱里**根本不该有** `[[lower.<op>]]`；
- **宿主管线直查**的 7 条（`Bitcast`/`Call`/`CallIndirect`/`ExtractValue`/`InsertValue`/
  `GetElementPtr`/`LandingPad`）也不是谱侧缺口；
- 剩下才是真缺口（口径以 `crates/tools/forge-tests/asm/ratchet/pins.txt` 的
  `lint.op_gap.*` 为准，2026-10-30 实测）：x86 **3**（`AddrSpaceCast`/`Resume`/`VaArg`，
  宿主与谱都没有）、riscv64 **36**、arm64 **35**（后两者是各自的谱侧工作量）。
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

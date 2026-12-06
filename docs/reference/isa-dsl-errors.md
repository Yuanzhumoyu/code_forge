# ISA-DSL 错误码目录（v18）

> 状态：[active]（2026-09-19 起；2026-09-20 补 `DSL-ENCODING` 与 §3.7 `[encoding]` 三态；
> 2026-09-21 补 §3.8 多文件组合与 `parts`；**2026-10-11（v26 M1）补 `DSL-MACHINE`/`DSL-SLOT`
> 的缺失映射与两个 `LINT-*` 行，并由守卫 `error_codes_match_doc` 钉住「本表 ↔ 源码码集合」**）。
> 对应实现：
> `crates/frontend/forge-isa-dsl/src/dsl/diag.rs`（诊断收集与定位）、`validate.rs`（各节校验）、
> `model.rs`（模型级派生与 gate）、`src/loader.rs`（多文件组合的加载期错误）。
> 语法规范见 [`docs/reference/isa-dsl.md`](isa-dsl.md)，教程见
> [`docs/guides/isa-dsl-tutorial.md`](../guides/isa-dsl-tutorial.md)；
> 执行方案见 [`docs/archive/forge-dsl-v18-plan.md`](../archive/forge-dsl-v18-plan.md) §7。

## 1. 诊断长什么样

一条诊断 = `路径:行:列: 错误码: 消息`，**一行一条**，可直接点击跳到 ISA TOML 的出错处：

```text
<repo>/isa/x86.toml:1832:1: DSL-INST: [inst.SUB_RM_R]: form 'MRR_TYPO' is not declared in [form.<名字>]
<repo>/isa/x86.toml:2101:9: DSL-LOWER: [[lowering.Isub]].when: 未知属性 'rd_width'（可用：rd/rs1_width/…）——未知属性恒为假，规则永不命中
```

（上例是**示意**（把某条指令的 form 名写错、把谓词属性名写错后实测的输出形状）：路径与行号随
谱内容漂移，以符号名与消息文本为准。跑 `forge-isa validate <你的谱>` 得到的才是当前真实位置。）

- **行:列**：由**声明索引**给出（一次预扫建立"节 + 名字 → 块行范围"），不会像旧实现那样
  用 `source.find` 全局搜名字而指到别处；块内还能进一步精确定位到**出错的那个键行**
  （消息里用引号点名了出错的值，如 `'MRR_TYPO'`）。
- **一次列全**：校验不再 fail-fast，按"节 + 逐条声明"收集，最多 32 条，超出时末尾追加
  `（另有 N 条错误未列出；上限 32 条）`。
- **附注**：同一处声明被重复定义时，会额外给 `= 注：同名声明也出现在 行:列`。

## 2. 错误码 = 出错所在节

错误码是**节级的**（稳定、可用于过滤/统计），细粒度信息在消息里。

| 错误码 | 对应节 | 典型问题 |
| --- | --- | --- |
| `DSL-TOML` | TOML 语法/结构 | 键名打错（`deny_unknown_fields`）、表重复、缺必填字段 |
| `DSL-META` | `[meta]` | ISA 名非法、`comment_char` 不是单字符、宽度键指向未声明的组、**变体参数未声明或取值越界**（`--params`/`params` 传了 `[meta].variants` 里没有的名字，或取值不在声明域内，v19 V5）、`dsl` 声明格式非法或比本工具链现行版本新（v28 P1-6；声明得更旧则合法，只在未知键的诊断后追加版本对照） |
| `DSL-ENCODING` | `[encoding]`（v18 S4） | `kind` 与键结构不匹配（`fixed` 写 `widths`/`max_len`、`prefix_scan` 写 `bits`、`mixed` 写 `max_len`）、`widths` 为空/重复/含 0、`bits = 0`、`default_opsize = 0`、逐指令 `width` 不在 `widths` 里或与 `bits` 不一致、`prefix_scan` 下写 `width` |
| `DSL-REG` | `[reg.*]` | 缺 GPR 组、`names`/`count` 不一致、组名宽度非法、生成式声明参数不全 |
| `DSL-STACK` | `[machine.stack]`（v21 W9 前叫 `[stack]`，单位由字节改**位**） | `slot`/`align` 为 0、不是 8 的整数倍或未指向已声明组 |
| `DSL-TYPES` | `[machine.classes]`（v21 W9 前叫 `[types]`） | 类型名非法、目标寄存器组未声明、类宽 < 类型宽（会静默截断） |
| `DSL-CONV` | `[conventions.*]` | 位域越界/重叠、`modrm` 字段未声明、`prefix_scan` 条目非法（条件码表在 `[enum.<表名>]`，其诊断见 §3.6） |
| `DSL-SLOT` | `[operand.<名字>]` | 重名、`kind` 与字段不匹配、`imm` 宽为 0、`class` 未声明、`byte` 用错组 |
| `DSL-FORM` | `[form.<名字>]` | 位域未声明、既无 `opcode_field` 也无 `modrm`、`modrm` 引用不存在的操作数 |
| `DSL-INST` | `[inst.<名字>]` | `form` 未声明、**操作数槽未声明**、角色与槽 `roles` 不符、定宽字段未声明、操作数多于 `operand_fields`、缺少编码信息、`ref` 为空/与指令名冲突、`reloc` 名字未声明/绑定的槽不在操作数里、`asm` 里的 `{参数名}`（`[meta].variants`）**本次没传值**（v19 V5）；**重名表头由 TOML 自身拒绝**（`DSL-TOML`/`duplicate key`） |
| `DSL-RELOC` | `[asm.reloc.<名>]` | 名字为空/重复、`slot` 未声明或不是 `imm` 槽、`semantics` 不是宿主已知语义（由 serde 在反序列化期拒绝） |
| `DSL-DERIVE` | `[pred.<名字>]` | 名字与核心谓词属性重名（解析期）、`expr` 不是合法谓词、引用了未知属性或另一个派生（提示"派生不能引用派生"）；**重名表头由 TOML 自身拒绝**（`DSL-TOML`/`duplicate key`） |
| `DSL-PSEUDO` | `[asm.pseudo.<名>]` | 名字为空/重复/与某条指令模板的**前导字面**重名（比对前导字面 token，不按空白切词查助记符）、`params` 为空或重复、`emit` 为空或有空行、emit 行首**接不上**任何指令模板也不是别的伪指令/伪操作（`.` 开头）、`{…}` 不是声明的参数、参数没被用到 |
| `DSL-TEMPLATE` | `[family.<名>]` 展开出的实例 | 实例的 `form` 未声明、操作数槽未声明、缺少编码信息等——消息前缀是 `[family.X]`（X = 族名），族行本身的错误同样归这里 |
| `DSL-LOWER` | `[[lower.<op>]]` | 引用名未声明、占位符未知、**`when` 属性未知**（恒假 ⇒ 规则永不命中）、完全重复、死规则、树型匹配的死模式 |
| `DSL-OVERLAP` | `[[lower.<op>]]`（**仅 `validate --strict-overlap`**） | 同 op 两条规则的取值域**相交但互不包含**（部分重叠）：裁决序里前者先命中。**默认档不报**——真谱里"特化 + 兜底"遍地都是（实测三 ISA 共 61 条，全是合法写法）；该档是**评审清单**，不是错误判据 |
| `DSL-LOWER` | `[[lower.<op>]]` 的树模式（`match`） | 匹配树语法错、内部节点用 Fcmp/Icmp/Copy/Nop、叶变量重复、`when` 属性未知、死模式 |
| `DSL-MACHINE` | `[machine]`（v20 A5-3 前这一节叫 `[abi]`；码名随 v26 与节名对齐） | 寄存器名未在 `[reg.*]` 声明（`fixed`/`scratch`/`link`；v21 W9 前的 `fixed_regs`/`spill_scratch`/`link_reg` 已改名） |
| `DSL-EMIT` | `[machine.text]` / `[emit]` | 机器事实类（`[machine.text]` 的字段/模板）——**序/尾声键已随 v20 A4 删除**，该码本身仍在使用 |
| `DSL-SPILL` | `[machine.spill.<模板名>]`（v21 W9 前叫 `[spill.<名>]`） | 指令引用未声明、占位符不是 `{N}`、`base` 未在 `[reg.*]` 声明、`class` 未声明 |
| `LINT-*` | `forge-isa lint`（**静态体检，不是校验错误**） | `LINT-UNUSED-SLOT`/`LINT-UNUSED-FORM`/`LINT-UNUSED-BITFIELD`（默认档）、`LINT-BITFIELD-OVERLAP`（默认档）、`LINT-ASM-AMBIG`（`--strict-asm-ambig`：同助记符 + 同操作数类只能靠声明序兜）、`LINT-FORM-FIELD-UNUSED`（`[form.<名>]` 的字段没有任何指令绑定）、`LINT-OP-GAP`（`--ops`）、`LINT-REF-UNUSED`（`--refs`）、`LINT-UNASSIGNED-BITS`（`--bits`）、`LINT-VARY-CANDIDATE`（`--suggest`，只建议）、`LINT-FAMILY-CANDIDATE`（`--suggest`，只建议：三条以上**手写**指令同形状——同 form、同 `match` 键、同操作数声明、asm 只差助记符——可合并为一个 `[family.<名>]`）——判据与档位见 `docs/reference/isa-dsl.md`「静态体检」 |
| `DSL-INCLUDE` | `include` / `[[override]]`（v18 S7 组合层） | 文件缺失、循环 include、同名标量冲突、`[[override]]` 的目标键/表在合并结果里不存在（消息带「最接近：'…'？」建议）——CLI 渲染时带根文件路径，行列记 `1:1`（组合错误没有单一行可指） |
| `DSL-OTHER` | 无节可归 | 模型级错误（如缺 `[reg.*]` 顶层派生失败）——**出现即说明该消息缺节前缀，应报 bug** |

## 3. 常见修法与"为什么这样报"

### 3.1 `[inst.X]: operand slot 'Y' is not declared`

`asm` 里的 `{名字:Y}` 指向了不存在的槽。修法：为它写一张 `[operand.Y]` 表（`kind` 必填），
或改 `asm` 里引用的槽名。**为什么硬报**：v13 之前这里会静默生成一个空/零宽度
操作数，产出能编译但语义错的编码。

### 3.2 `[[lower.<op>]].when: 未知属性 'A'（可用：…）`

谓词属性拼错（`rd_width` vs `rd`）。**为什么硬报**：未知属性在求值时恒为假 ⇒ 规则**永不命中**，
既不报错也不生效，是历史上最难查的一类缺陷。v18 起可用命名谓词（v21 W10 起写 `[pred.<名字>]`）声明派生属性，
不必改 Rust（S3）。

### 3.3 `[[lower.<op>]]: 第 N 条规则是死规则`

按裁决序（`priority` 降 / 谓词叶子数降 / 声明序升）前面的规则已完全覆盖它 ⇒ 它永不生效。
修法：删掉，或给它更高的 `priority`；若本意是"更具体的先匹配"，把它写成更窄的谓词。

### 3.4 `[emit].prologue: unknown field` / `[emit].epilogue: unknown field`（v20 A4）

序言/尾声**不再由谱写**：`[emit.prologue]`/`[emit.epilogue]` 与四个伪指令
（`@push_callee` / `@pop_callee` / `@frame_alloc` / `@frame_free`）已全部删除，
`@move_args` 更早已删除。写了它们 ⇒ `DSL-TOML`（新键不存在），修法是**删掉整段**——
收参与调用平衡由生成器按约定 + 角色（`push`/`pop`/`frame_alloc`/`frame_free`/`frame_set`/
`callee_save`/`callee_load`/`ret`）生成，`[machine.text]` 只剩 `align_pad`/`epilogue_label`。

`[spill.*]` 的模板仍在校验（引用名 + `{N}` 占位符 + `base` 寄存器名）：**为什么硬报**
——S0 基线实测这些位置**完全不校验**，把 `MOV64_RR` 写成 `MOV64_R` 要等到生成代码编译
甚至运行时才暴露（见方案 §12.4）。

### 3.5 `[family.X]: …`

族展开发生在**解析期**，因此族自身的错误是 `DSL-TOML`（解析阶段，带 `[family.X]`
前缀与行号），展开出的指令若非法则报 `DSL-TEMPLATE`（消息前缀是 `[family.X]`）。
无论哪种，位置都落在**族声明**上（块内还会精准到出错的那一行 / 那个 `inst`），不会指向源里
不存在的实例。

常见消息与修法：

| 消息 | 修法 |
| --- | --- |
| `[family.X]: rows 不能为空（至少要一行）` | 模板至少要写一行 `{ inst = "…" }` |
| `[family.X].rows[N] 变体 NAME：inst 不能为空或重复` | 补上 `inst`（= 指令名，全 ISA 唯一） |
| `[family.X].rows[N] 变体 NAME：行内不能覆盖 asm，请使用共享 asm 的参数或片段` | 形状差异用 `${参数}` 片段或 `${参数=默认值}` 表达，行内只给参数值 |
| `[family.X].rows[N] 变体 NAME：未知宏参数或指令属性 K，共享模板没有引用该参数` | 行键写错了：共享模板用 `${k}` 引用的 = 参数，其余必须是合法指令属性；两样都不是 ⇒ 删掉 |
| `[family.X]：非法宏参数 EXPR，只支持 ${参数}、${参数.lower} 和 ${参数=默认值}` | 宏插值只有这三种形态；`.lower` 只对 `inst` 有意义（`${inst.lower}`） |
| `[family.X]：参数 K 重复声明默认值，首次声明在 …` / `[family.X]：内置参数 inst 由行提供，不能声明默认值` | 同名参数整个族只声明一次默认值；`inst` 是行键，不是可声明默认值的参数 |
| `[inst.X]: 指令缺少编码信息——至少要给 opcode/fields，或 opcode_reg/modrm/vex/evex/imm 之一` | 该指令没有任何编码来源（`form` 只给修饰键不算） |
| `[inst.X]: ref 不能为空` / `[inst.X]: ref X 与指令名冲突（引用名与指令名同池）` | `ref`（TOML 键名 `group`）要么省略，要么给一个不与任何指令名重名的非空名字 |
| `[inst.X]: duplicate instruction name X` | 模板实例名与别的指令/实例重名（模板之间、模板与手写指令之间同池） |
| `[family.X].rows[N] 变体 NAME：展开后的指令字段非法（模板位置：…）：…` | 展开后的实例没通过指令校验——按内层消息修（槽未声明、缺编码信息等），定位在族声明的对应行 |

### 3.6 条件码（`[enum.cond]`，v18 S3b；v21 W3b 起住进 `[enum.<表名>]`）

键 = 本 ISA 汇编/反汇编可见的条件名，`code` 是编码，`ir` 是它实现的 IR 整数条件。
整数表约定叫 `[enum.cond]`；浮点谓词表（如 `[enum.fcond]`）与标志位表（如
`[enum.flagcond]`）的消息同形，只是表名不同。旧节名 `[conventions.cond]` 已删除
（v21 W3b）——写它报 `unknown field`，见 §3.1 的模式。

| 消息 | 修法 |
| --- | --- |
| `[enum.cond]: 条件码表不能为空（要么整节不写，要么至少一条）` | 删掉空的 `[enum.cond]`，或补上条目 |
| `[enum.cond.<名>]: code M 超出条件字段宽度（4 位，0..=15）` | 条件码占 opcode 低 4 位（定宽 ISA 的 cond 位域同理），编码值改到 0..=15 |
| `[enum.cond.<名>].ir 'X' 不是 IR 整数条件名（可用：eq / ne / …）` | `ir` 只认那 10 个名字；纯汇编别名请省略 `ir`（键名不是 IR 条件名时自动视为别名） |
| `[enum.cond]: IR 条件 'eq' 被 'e' 与 'e2' 重复映射` | 一个 IR 条件只能映射到一个编码（否则 `{cc}` 取谁没有答案） |
| `[enum.cond]: 操作数槽 'X' 的 kind = "cond" 需要条件码表——声明 [enum.cond]（键 = 本 ISA 汇编可见的条件名）` | 声明 `[enum.cond]`（v18 S3b 起不再回退 x86 的 16 项表） |
| `[[lower.<op>]]: 用了 {cc}（当前 IR 条件 → 本 ISA 编码）但 [enum.cond] 没把所有 IR 整数条件映射全——缺 slt / uge（每条用 ir = "<条件名>" 指出它实现哪个条件）` | 给缺的条件各找一条汇编名加 `ir = "<条件名>"`（漏映射会在运行期静默退化成 0 = 溢出条件） |
| `[enum.<名>]：整数 类条件码表已经有一张了（固定两类，各一张）`（或"同时含…"） | 整数/浮点/标志位各一张：把混装的两类拆成 `[enum.cond]` + `[enum.fcond]`（+ `[enum.flagcond]`） |

### 3.7 指令宽度三态（`[encoding]`，v18 S4）

`[encoding]` 是**独立的段**（`[meta]` 不再有 `default_inst_width`/`variable_length`/
`max_inst_len`/`default_opsize`）。三态的键结构性互斥，在**校验期**就报，不会留到生成期。

| 消息 | 修法 |
| --- | --- |
| `[encoding].bits 缺失：kind = "fixed" 必须声明指令字宽` | 只出现在**完全省略 `[encoding]`** 的骨架文档上，且由生成期（`inst_bytes()`）报——补上 `[encoding] bits = <位>` |
| `[encoding].widths 只适用于 kind = "mixed"` | `fixed` 只有一个字长（写 `bits`）；要混合字长把 `kind` 改成 `"mixed"` |
| `[encoding].max_len 只适用于 kind = "prefix_scan"` | `max_len` 是前缀扫描式变长的上限；定宽/混合不需要 |
| `[encoding].bits 只适用于 kind = "fixed"/"mixed"` | `prefix_scan` 是逐指令变长，删掉 `bits`（最长长度写 `max_len`） |
| `[encoding].widths 不能为空` / `widths 里的字长必须 > 0` / `widths 里有重复字长` | `mixed` 必须给出非空、无重复、每项 > 0 的字长集 |
| `[encoding].bits 必须也在 widths 里（它是 width 缺省值）` | `bits` 是逐指令 `width` 的缺省，必须属于 `widths` |
| `[[instructions.X]]: width N 不在 [encoding].widths (…) 里` | 逐指令字长必须是 `widths` 的成员（解码按字长分组，成员外无法解码） |
| `[[instructions.X]]: width N 与 [encoding].bits (M) 不一致` | `fixed` 全 ISA 一个字长；`width` 只是自解释的重复，写别的值就是错的 |
| `[[instructions.X]]: width = N 不能替代 [encoding].bits` | `fixed` 且没写 `bits`：请在 `[encoding].bits` 声明一次，而不是逐条写 `width` |
| `[[instructions.X]]: prefix_scan ISA 不得写 width` | 前缀扫描式的字长由前缀链决定，删掉 `width` |

### 3.8 多文件组合与部件选择（v18 S7d）

`include` / `[[override]]` 在**加载期**（`forge-isa-dsl::loader`）处理，所以这类错误没有
可指的单一行（CLI 渲染为 `根文件:1:1: DSL-INCLUDE: …`），但一定点名**具体文件或键**——
`[[override]]` 拼错目标键时还会给出"最接近"的真实点分路径：

| 消息 | 修法 |
| --- | --- |
| `Cannot read ISA file 'nope.toml'` | `include` 里的路径相对**写这一行的文件**解析；检查拼写与相对位置 |
| `include 成环 / 同一文件被包含两次` | 公共片段只能被包含一次（A→B→A 也会被拒）；把公共部分再抽一层或改用 `[[override]]` |
| `同名标量冲突：<键> 在 <文件A> 与 <文件B> 都给了值` | 表节跨文件合并，但同一个**标量键**只能有一处给值；要覆盖就写 `[[override]]`（消息里 `<键>`/`<文件>` 是占位符，实际会填上键名与两个来源文件） |
| `[[override]] key = "…" 在任何文件里都没有对应的 \`… = …\` 行（最接近：'…'？）` | 覆盖只能改**已存在**的键（拼错了？还是要新增键？新增直接写在根文件里）；建议按编辑距离 ≤ 2 给出真实点分路径（`inst.ADDD.opcode` → `inst.ADD.opcode`） |
| `[[override]] key = "…" 缺少 \`value\`` | 显式覆盖必须给新值 |
| `[[override]] key = "…"：目标表 [节名] 在合并结果里不存在` | 被包含文件里没有这一节（先确认节名，或把该节写进根文件） |
| `include 需要经多文件加载器展开`（或 `[[override]]` 版本） | 用 `isa_from_file!` / `forge-isa` CLI / `forge_isa_dsl::expand_file` 这些入口（它们自动处理 include 与 override），不要绕过去把裸文本交给解析器 |

`isa_from_file!` 的 `parts` 参数是**编译期**错误（不是诊断）：

| 消息 | 修法 |
| --- | --- |
| `parts = [encode] 时不能生成生成期自测（\`__spec_tests\` 需要 encode/decode/asm 全部）——请显式写 \`spec_tests = false\`，或去掉 parts` | 关掉自测或放开部件 |
| `未知部件 \`encoder\`（可用：encode / decode / asm / tm）` | 部件名只有四个 |

### 3.9 选择层的 `op` 名从哪来

`op` 就是**表头名**（`[[lower.Iadd]]` ⇒ op = `Iadd`），不再有单独的 `op` 键、也没有名单机制
（同一序列要覆盖多条同形 op ⇒ 各写一块）。唯一相关的解析期错误：

| 消息 | 修法 |
| --- | --- |
| `[[lower.<op>]]: op 名不能为空` | 表头写成 `[[lower.]]` 了——补上 op 名 |

### 3.10 树型匹配的死模式

| 消息 | 修法 |
| --- | --- |
| `[[lower.A]] 是死模式——裁决序里靠前的 [[lower.B]]（同一匹配树，priority 降 / Op 节点数降 / when 叶子数降 / 声明序升）已覆盖它的全部取值域` | 两个模式**匹配树相同**、前者的 `when` 覆盖后者：删掉后者，或给它更高的 `priority`（与 op 规则的死规则同语义） |

不同匹配树之间的覆盖关系不做推断——若两个**不同**的树其实覆盖同一批输入，需要作者自己确认。

### 3.11 变体投影（`--params` / `only_variants`，v19 V5）

| 消息 | 修法 |
| --- | --- |
| `[meta].variants: 传了参数 \`x=1\`，但谱里没有声明它（已声明：…）` | 在 `[meta].variants` 里声明该参数（`variants = { xlen = [32, 64] }`），或检查参数名拼写；谱完全没有变体机制时消息会写"没有声明任何变体参数" |
| `[meta].variants: 参数 \`xlen = 128\` 不在声明域 [32, 64] 内` | 取值超出声明域——改参数值，或（确实需要）扩声明域 |
| `[[instructions.X]].asm: 占位符 '{width}' 是**变体参数**（\`[meta].variants\`）但本次没有传值` | 参数化模板必须显式传参：CLI `--params width=32`、宏 `params = { width = 32 }`。**默认档不许留参数占位符**——留着会让生成的汇编打印出字面 `{width}` |
| 投影后 `[machine.spill.GPR]` 等结构件引用了被投影掉的指令 | 给这个结构件补 `only_variants = { xlen = [64] }`（或为变体写一份自己的）。**不给静默通道**是故意的——RV32 的帧件确实与 RV64 不同 |
| 投影没丢东西（账目里 `-0`） | 检查 `only_variants` 是否写在了**被族展开的**声明上（`[family.<名>].body` / `rows` 都行），以及 `params` 是否真的传了 |

投影的"丢了什么"永远打印在 `forge-isa insts --params …` 的第一行（`--json` 里是
`projection` 字段）——**看不到账目就说明没投影**。

### 3.12 位置看起来不对？

- 诊断指向**声明行**（`name = …` / `op = …` / 节头）是正常的；
- 若消息里用引号点名了出错的值（`'MRR_TYPO'`、`'rd_width'`、`'{bogus}'`），定位会进一步
  收到**该值所在的行**（限制在同一个声明块内，不会跨声明乱指）；
- **多文件谱**：诊断里的 `路径:行:列` 是**来源文件**里的位置（合并前的行号），不是"合并文本的
  第 N 行"——直接点开就能看到出错的那一行；
- 完全抽不出节/名字时退化为 `1:1`——这种情况属于应当补节前缀的消息，欢迎报 bug。

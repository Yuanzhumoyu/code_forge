# 调用约定层（forge-abi）

> **状态：active**（v20 A1/A2，2026-09-24）。代码为准：`crates/foundation/forge-abi`、
> `forge-ir` 的 `CallConvId`、`forge-codegen` 的 `pipeline::conv_registry`。
> A3–A7（管线按 plan 发射、删谱里 `[abi]`、异域钩子、文档一致性——**均已落地**）的设计与进度见
> [`docs/archive/calling-convention-redesign-plan.md`](../archive/calling-convention-redesign-plan.md)（已归档）。

调用约定在这套编译器里是**三层数据 + 一个通用引擎**，不是散在各处的 if-else：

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
- ISA 只申报"我有没有这个能力"，缺了就在**规划期**报 `CapabilityGap`，而不是生成期炸。

## ① AbiRules —— 约定本身（平台无关）

TOML 数据，可继承（`parent = "c"`，整字段覆写，不是深合并）。写错的键直接报错
（`deny_unknown_fields`）。

### 键总览

| 键 | 含义 |
| --- | --- |
| `name` / `parent` / `note` | 名字、父约定、人类可读备注（出处/已知偏差） |
| `aliases` | 本约定**额外响应**的约定名（**不随 `parent` 继承**；见下方「抽象名 `c` 怎么落地」） |
| `position` | `by_class`（int/float 各自计数）或 `by_position`（共享位置游标；Windows x64） |
| `int_pool` / `float_pool` / `vector_pool` | 参数池的**抽象名**（默认 `int` / `float` / `float`） |
| `stack_align` / `frame_padding` / `red_zone` / `shadow_bytes` | 调用点对齐、帧填充、红区、shadow space |
| `stack` | `slot_bytes` / `first_offset_slots`（被调方第一个栈参数相对 frame_base 的槽数）/ `right_to_left` |
| `classify` | **参数位**分类规则（顺序即优先级，首条命中者胜） |
| `ret_classify` | **返回位**分类规则（非空即**独占**，不落回参数位规则） |
| `variadic_classify` | **未命名（变参）实参**专属分类（空 = 与命名实参同一套）。psABI 允许"变参按另一套约定传"——RISC-V 的 `riscv-cc.adoc`：*"Variadic arguments are passed according to the integer calling convention"* ⇒ LP64D 上变参的浮点也走整数寄存器 |
| `fallback` | 没命中时的兜底（缺省 `stack {}`） |
| `callee_saved` | `mechanism`（`none`/`push`/`store_to_frame`）/ `pools` / `includes_fp` / `includes_link` |
| `callee_pop` | `none` / `sum_stack_args`（stdcall）/ `fixed = 4`（thiscall） |
| `hidden` | sret / context / 变参元信息槽 + `va_list` 形态与尺寸 |
| `extensions` | `widen_to_bits`（AArch64 ≥32）/ `callee_ignores_upper_bits`（x86） |
| `variadic_stack_only` | 未命名实参**只能走栈**（Win64/AAPCS64/RISC-V） |
| `tail_calls` | `allowed` / `must_match_stack` |

### 分类规则：`when → do`

`when` 只看**类型形状**（族名/字节大小/同质浮点成员数）：

| `when` 键 | 判据 |
| --- | --- |
| `kind` | `int`/`ptr`/`float`/`vector`/`aggregate`/`other`/`scalar`（`scalar` = 非聚合非向量） |
| `size_le` / `size_gt` | 字节大小（**上下界都是闭/开区间，注意 `size_gt = N` 不含 N**） |
| `hfa_max` | "同质**浮点**聚合且成员数 ≤ N"（`{f32,f32}` 是 HFA；`{i64,i64}` **不是**——见下） |

`do` 五种动作：

| `do` | 含义 |
| --- | --- |
| `direct = { pool = "int" }` | 从池里取 1 个槽 |
| `direct = { pool = "float", slots = 2 }` | 取 2 个**连续**槽（不够就整块走栈，绝不取一半） |
| `direct = { pool = "float", slots = "hfa" }` | 槽数**由类型决定**（HFA 成员数：`{f32}` 占 1、`{f32,f32,f32,f32}` 占 4） |
| `pair = { lo = "int", hi = "float" }` | 两个池各取一槽（`(int,float)` 拆分） |
| `indirect = { via = "caller_stack_copy" }` | 调用方在自己栈上做副本、传指针（LLVM 的 `byval`） |
| `indirect = { via = "hidden_sret" }` | 隐藏的间接结果指针（占 hidden 槽） |
| `stack = { align = 8 }` | 强制走栈 |
| `ignore` | 不传递（例如返回值的"无"） |

三条容易写错、这里已经钉住的点：

1. **`slots` 不能写死**：AAPCS64 的 `struct {f32}` 占 **1** 个浮点槽、`struct {f32;f32;f32;f32}`
   占 **4** 个。写死 `slots = 4` 会让单成员 HFA 白吃 3 个寄存器、把后面的参数挤到栈上；
   写死 `2` 更错。所以有 `slots = "hfa"`（`SlotsSpec::Named`，未知名字在 `validate` 期报错）。
2. **HFA 只认浮点成员**：`{i64,i64}` 是"16 字节整数聚合"，该走 2 个整数槽
   （RISC-V 的 a0:a1），**不是** HFA。把整数聚合当 HFA 会让它进浮点寄存器 —— 典型错值。
3. **返回位与参数位可以不同**（`ret_classify`）：AAPCS64 的 >16B 聚合**当参数**是
   byval 指针、**当返回**是 x8 的 sret；Win64 同理（参数 byref、返回 RCX sret）。
   只写一份 `classify` 会把"返回值就是这个指针"当成事实。
4. **>8B 聚合的 IR 表示由约定规则决定**（2026-10-08，A1′）：`compile.rs::agg_arg_place`
   用单参 `plan_for_shapes` 探针问落点，据此把聚合**两端一致地**变换成"调用方帧内副本 +
   传 `ptr`"（Win64 `aggregate size_gt 8 ⇒ indirect`）——机器码层就是 psABI 的"指向调用方
   副本的指针"，因此**不给形参写 `byval` 属性**（引擎对 byval 落点给 `Indirect`，而生成物
   `move_args` 的 `Indirect` 收参是"从指针 load 出值"，要求值有寄存器表示；聚合没有）。
   规则落在栈上的（SysV `aggregate size_gt 16 ⇒ stack`）当前仍是明确 `Unsupported`；
   按值**返回** `>8B` 聚合走 sret（`RetLoc::Indirect`）：被调方由 `expand_sret_return`
   追加一个**普通 `ptr`** 形参承载调用方缓冲（不写 `sret` 属性——引擎对 sret/byval 落点给
   `Indirect`，而生成物 `move_args` 的 `Indirect` 收参是"从指针 **load** 出值"，
   要的是**指针本身**进寄存器），调用方在调用点建缓冲并作为**实参 0** 传（约定把隐藏
   返回槽放在首个整数槽）。
5. **Stage 0.5 新建的 `Alloca` 必须用规范 immediate 形态** `Immediate::Type(elem)` +
   `Immediate::Uint(count)`：帧槽预扫描（`pipeline/frame_slots.rs`）只按这两个算字节数，
   写 `Immediate::Const(池 id)` 会让该槽**不进帧表**（没有偏移 ⇒ 取址落到帧基址一带，
   实测写 24 字节直接毁帧崩溃）。规范形态见 `FunctionBuilder::alloca`。
6. **`stack` 与 `stack_byval` 分工**（2026-10-08）：标量走栈仍是 `stack`（调用方存一个
   寄存器值、被调方 load 出来）；**聚合**整块走栈是 `stack_byval`——**两端都已接通**：
   被调方保留形参、值按 `StackAddr(+offset+shift)` 当 `[fp + offset]` 的内存读（DSL
   `move_args` 对该形参跳过收参）；调用方在本地建副本、写 `byval(聚合类型)` 让调用点形状
   按聚合算（⇒ `StackByVal`），再由 `arg_bytes_load`/`arg_bytes_imm`/`arg_bytes_add`
   三角色逐 8 字节拷进传出区。**注意 `StackAddr` 的位移换算**：lea 位移 = 立即数 −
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
- 绑定**不定义约定**，只回答"这个约定的这些池在这台机器上是哪些寄存器"——
  它没有别名、没有策略；`(ISA, 约定)` 对不上就是 `BadRules`。

### `[link.<format>]` —— 目标工具链的链接层重定位（v27 M6-98）

`AbiBinding` 还能声明**对象文件重定位类型**：这是"目标工具链事实"（LLVM 在
`*ELFObjectWriter::getRelocType` 里做、rustc 在 `Target`/`TargetOptions` 里放），
不是 ISA 编码事实，所以它属于约定数据，不属于通用库：

```toml
# conventions/aapcs64-arm64.toml
[link.elf]
# key = ISA `[asm.reloc.<名>]` 的语义名；值 = 链接器类型 + 需清零的位段
call26 = { type = 283, clear_mask = 0x03FF_FFFF }   # R_AARCH64_CALL26 / BL 的 imm26
```

- `format` ∈ `elf` / `coff` / `macho`（一条重定位在每个格式里类型号不同时各写一份）；
- `type` = 链接器重定位类型号（ELF `r_type`、COFF `typ`、MachO `r_type`）；
- `clear_mask` = 链接器要重写的位段，写对象前 `word &= !clear_mask`。ELF 的 AArch64
  用 **RELA**（addend 在重定位项）⇒ 位段应清零；COFF/MachO 的 addend 在字段里，
  本仓的语义名条目统一按"字段已清零"处理。
- 查表键 `(格式, 语义名)`；表里没有 ⇒ 回退 `object` 的 Generic 映射（x86 现状）。
  **`forge-object` 里没有任何 `Architecture` 分支**——新增指令集只加 ISA/约定 TOML。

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
| `ret` | `reg` / `pair` / `indirect`（sret）/ `void` |
| `stack` | 对齐、槽单位、shadow、`first_arg_offset`（被调方视角）、`arg_area_bytes`、`byval_area_bytes`、红区、帧填充；`caller_offset(k)` 给调用方视角 |
| `hidden` | `sret` / `context` / `va_meta`（SysV `%al`）/ `va_len` |
| `callee_saved` | 机制 + 有序寄存器表 + `includes_fp` / `includes_link` |
| `clobbers` | 可分配寄存器 − callee-saved − 固定用途（调用方要假设被破坏的部分） |
| `va` | 变参信息（`None` = 非变参）：**`shape`（形状名，诊断用）+ `size`/`align`/`stack_only` + `fields`（对象字段布局）+ `save`（保存区：大小/对齐/槽表）+ `init`（逐字段初值）+ `arg_rules`（取参规则：游标/基址/溢出/上限/步长）**；被调方的 `va_start`/`va_arg` 由管线按这些**数据**展开（v20 V3/V6，管线里没有约定名） |
| `widen_to_bits` | 形参/实参至少扩到多少位 |

`AbiPlan::to_text()` 是**确定性**渲染（`forge-abi` 的黄金快照与 `forge-isa abi plan`
都用它）；同一输入两次必须逐字节相同。

两个坐标系的区别（踩过）：

- `Placement::Stack.offset` = **被调方**视角，相对帧基址（`push rbp; mov rbp, rsp` 之后的
  `rbp`）：`first_offset_slots × slot_bytes`（返回地址 + 被调方保存的帧指针）
  **+ `shadow_bytes`** + 该参数在参数区里的位置。
  **shadow 必须算进来**：调用方把第 k 个栈参数写在 `[sp + shadow + k×slot]`，被调方的
  `sp` 比调用点低"返回地址 + 保存的帧指针"——漏掉 shadow 就会去读 shadow 区里的垃圾。
  （2026-09-25 实测修掉：win64 第 5 个参数曾被算成 `off=16`，现有发射算式是 `48`。）
- **两个视角的固定关系**：`Stack.offset(k) − caller_offset(k) = first_arg_offset`
  （win64：`48 − 32 = 16`）——`caller_offset(k) = shadow + k×slot`；
- `Placement::Indirect.at` = **调用方 byval 临时区**里的偏移（`byval_area_bytes` 那么大，
  从 0 起）。副本是调用方**帧内**的临时量，跟"第几个栈参数"无关；混进传出参数区会让
  后面的栈参数与副本抢同一段内存。

## ④ 发射侧：plan 怎么进生成物

`AbiPlan` 是 forge-abi 的类型，而生成物只依赖 `forge-isa-runtime`（分层纪律），
所以中间有一层**中性镜像**：

```text
AbiPlan ──forge_codegen::pipeline::abi_target::call_layout()──► machine::call_layout::CallLayout
                                                                        │
                            AllocResult::call_layout ◄── LowerCtx::conv.layout（管线在编译入口填）
                                                                        │
                                          生成物的序言（收参）/ 序尾声（读 __rm.call_layout）
```

寄存器在 `CallLayout` 里是 **(类, 类内号)**（`RegClass` 是 forge-ir 的中性类型），
生成物用 `Reg::from_index(i, class)` 还原——运行时因此**不需要依赖 forge-abi**。

**这些读口子都收在 `LowerCtx::conv: CallConvCtx` 里**（人体工学，2026-09-30）：`id`（IR 声明的
标识）/ `name`（解析后的注册表键）/ `layout`（本函数布局，`conv.layout()` 取）/ `clobbers`
（约定级破坏集）/ `ret_gpr`（约定级整数返回槽）/ `module_sigs`（模块级签名表，
`conv.variadic_of(f)` 按 `FuncRef` 查被调方是否变参）。生成物与管线里因此写得出
`ctx.conv.layout()`、`ctx.conv.variadic_of(f)` 这种自解释的调用——而不再是一堆散落在
`LowerCtx` 顶层的 `conv_*` 字段（哪些是 IR 声明的、哪些是宿主算好的，看不出来）。

当前落地程度（A3b-2b-2a / 2b-2b，2026-09-25）：

- **收参与序/尾声都由生成器发射**：`@move_args`（v20 A3b-2b-2b）与
  `[emit.prologue]`/`[emit.epilogue]` + 四个伪指令（A4）**都已从谱面撤出**，写了会被
  **明确拒绝**。收参的来源寄存器取自布局（`__layout_ok` 入场判定 → `ArgPlace::Reg` /
  带指针的 `Indirect`），位置由生成器按机制钉死（callee-saved 保存**之后**）。
- **序/尾声（A4）** 由生成器按机器事实 + **能力角色**生成：`frame_alloc`/`frame_free`
  （sp 调整）、`frame_set`（建立/恢复帧指针）、`push`/`pop` 或 `callee_save`/`callee_load`
  （保存/恢复）、`ret`（返回）。顺序：push 机制 = push fp → 建 fp → push callee-saved →
  收参 → 帧分配；帧内机制 = 帧分配 → 存 ra/fp → 建 fp → 存 callee-saved → 收参。
  三份发行谱的序/尾声**逐字节不变**（`FGE_DEBUG_GEN` 对照）。
- **收参的来源取自布局**：`__layout_ok` 入场判定 → `ArgPlace::Reg`（类 + 类内号）/
  带指针的 `Indirect`，生成器不再数"第几个 int 槽"、不再做 `sret` 偏移。
- **一个参数落在发射侧还没接的落点**（`Pair`/`Group`/无指针的 `Indirect`）⇒ **明确
  `Unsupported`**（v20 A5-3 起 `[abi]` 已整节删除，**没有旧路径可退**；错误消息在调用点
  或收参处直接点名那个落点）。序/尾声按约定发射（A4）；**栈参数**同样只在布局路径上
  （`ArgPlace::Stack { offset }`；谱面不再有 `[abi.stack_args]`，见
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
  │  ArgShape = (size, align, kind, members)          ← machine::call_layout::ArgShape
  ▼
plan_call(isa, conv, args, ret)                       ← machine::call_plan（注册表）
  │  宿主注册的 CallPlanner：闭包捕获自己的 TargetMachine
  ▼
plan_for_shapes → Signature → AbiRegistry::plan → AbiPlan → CallLayout
```

- **中性形状**：`ArgShape`/`ShapeKind`（`Int`/`Ptr`/`Float`/`Vector{…}`/`Aggregate{members}`/
  `Other`）——运行时 crate **不依赖 forge-abi**，把形状摊成 `forge_abi::TyView` 是宿主的活。
- **一次调用用一个结构体描述（人体工学）**：调用点交给 `plan_call` 的是
  [`CallRequest`](../../crates/foundation/forge-isa-runtime/src/machine/call_plan.rs)（`conv` /
  `args` / `rets` / `variadic`，带 builder：`CallRequest::new(conv).args(a).rets(r).variadic(2)`）。
  为什么不散成 4 个位置参数：`args`/`rets` 顺序与 `variadic` 的含义都容易搞错，而且以后加字段
  （比如"按调用的 `CallConvId`"）不必再改所有调用方。`args`/`rets` 收
  `IntoIterator<Item: Into<ArgShape>>` ⇒ 数组、`Vec`、`&Vec`、`iter()` 都能直接传。
- **失败必须带诊断（人体工学）**：`plan_call` 返回 `Result<CallLayout, CallPlanError>`，两类原因
  分得很清楚——`NoPlanner { isa }`（宿主没接 planner，消息里给 `register_call_planner` /
  `ensure_registered` 两条出路）与 `Failed { conv, why }`（`why` 是**引擎原文**：池不够 / 缺绑定 /
  能力缺口，消息里带 `forge-isa abi check` 与本文路径）。早期版本返回 `Option`，把这些原因
  全丢了，用户只看到一句"布局不可得"。守卫
  `abi_target_real::call_plan_errors_carry_the_reason`。
- **形状必须摊开成员/lane**（v20 A6）：生成物调
  `ArgShape::from_ir_type(store, ty)`（递归到成员与元素，深度 4 / 成员 16 封顶，超限退化成
  "没有成员"由规则兜底）。为什么较真：**HFA/HVA 判定靠成员**——`{f64,f64}` 在 AAPCS64 上
  走浮点池（`V0:V1`），只报 size/align 会算成整数槽（`X0:X1`），于是**调用点**与
  **被调方**（函数级 plan，成员齐全）分叉，实参静默搬错寄存器。守卫
  `abi_target_real::hfa_aggregate_shape_matches_the_callee_plan` 连带反证"成员留空的投影
  必然分叉"。
- **注册**：宿主在 `forge_codegen::pipeline_hooks::ensure_registered()` 里为每个 ISA 注册
  一个钩子（`Box::leak` 持有机器，与管线工厂同一取舍）；未注册 ⇒ `plan_call` 返回
  `Err(NoPlanner)`，生成物 **fail-closed**（不猜落点）。
- **守卫**（`crates/backend/forge-codegen/tests/abi_target_real.rs`）：
  `shape_plan_matches_the_function_plan`（形状算出的 plan 必须与函数算出的**逐项相同**：
  win64 六整数含栈参数、win64 混合按位置计数、lp64d 混合按类计数、aapcs64 整型）与
  `call_planner_registry_serves_the_shape_plan`（注册表路径 == 直接算；未注册 ISA ⇒ `NoPlanner`）。

### 变参：调用点怎么知道被调方是变参（v20 V1）、被调方怎么取未命名实参（v20 V2–V5）

**调用点**只看得见实参形状，判不出"未命名实参在只走栈的约定里要改判到栈"——这件事只在
**被调方的签名**里（LLVM：`declare i32 @printf(ptr, ...)` 的 `...`），而调用指令只带一个
`FuncRef`。所以：

- **模块自述一张表**：[`Module::signature_table()`](../../crates/foundation/forge-ir/src/ir/function.rs)
  → `Vec<(bool, u32)>`，下标 = `FuncRef::index()`，值 = `(是否变参, 命名形参个数)`。
  它读的是**每个函数自己的**类型上下文（`Function::types`）——`Module::add_function` 只做入表，
  不把签名并进模块 store，拿 `module.types` 去查 builder 建出来的函数会全部落空。
- **宿主侧默认写法**：`FunctionCompiler::for_module(machine, &module)`（编译"住在某个模块里的
  函数"）——`JitCompiler::compile_module`、`forge-tests` 的矩阵/QEMU 逐函数编译路径都用它。
  自己循环编译且模块极大时，可以取一次表用 `with_module_sigs` 共享（并行路径就这么做）。
- **读口子**：生成物在调用点只写 `ctx.conv.variadic_of(f)`（查表 + 越界兜底收在
  `CallConvCtx::variadic_of`），再交给 `CallRequest::variadic`。
- **单函数编译没有这张表**（`forge-rustc` 逐函数后端 / `forge-object`）：调用点按**非变参**
  处理——这是**已知缺口**，见 §已知缺口。

**被调方**取未命名实参：`va_start`（IR op，0 操作数 → 指针）。**契约（v20 V3）**：它**物化本约定的
`va_list` 对象**并返回**该对象的地址**——对象放帧槽，**偏移由管线分配**（管线的 ABI 槽排布把
`va_area.size/align` 排在前端局部槽之下并抬 `max_stack_bytes`）。

**实现只有一条路（v20 V6）**：管线在 lowering **之前**把 `VaStart`/`VaArg` 展开成显式 IR
（`pipeline/va_expand.rs`）——**没有生成器专用臂、谱也不申报变参能力**（V4 时代的
`ptr_load`/`ptr_store`/`add_imm`/`fpr_narrow` 已删除）。物化 = 按 `va.fields` 的偏移/宽度逐字段
`Store`，初值取自 `va.init`（三种来源：常量 / 帧内地址 / 保存区基址 + 静态偏移；常量按**字段
自己的宽度**写）。

未命名实参区起点（被调方视角、相对帧基址，`FrameOff` 就是它）：

```text
未命名区起点
  = max(命名栈实参的 offset + size)                      # 有命名栈参数时（offset 已含 shadow）
  = first_arg_offset + shadow_bytes                       # 没有命名栈参数时（win64 = 16 + 32 = 48）
```

`first_arg_offset`（= `[abi.stack_args].first_offset_slots × slot`）是"**帧基址 → 调用方 sp**"
的距离，`shadow_bytes` 是调用方在 `sp` 之上预留的 scratch 区——**两个都要加**。引擎侧的不变量
是 `Stack.offset(k) = first_arg_offset + shadow_bytes + k×slot`：少加 shadow 会读到 shadow 区里的
垃圾（2026-10-01 实测：`va` 落在 shadow 内，算出 1.4e15 量级的地址）。

**取值**用 `va_arg(ap, ty)`（IR op，1 操作数 → 1 结果，带 `SIDE_EFFECT`）：它读 `ap` 指向的
对象 → 取一个 `ty` → **原地推进**游标 → 返回该值。**唯一一套算法**（按类选 `va.arg_rules` 里的
一条规则，全部数字来自 plan）：

```text
cur    = load <游标字段宽> [ap + 游标偏移]         ; 宽度 = 字段自己的宽度；往下数式按有符号扩展
addr   = base ? load [ap + 基址偏移] + cur : cur   ; 没有基址 ⇒ 游标本身就是要取的地址
有溢出支时：
  in_reg = icmp <slt|ult> cur, limit               ; 未超上限 ⇒ 实参还在保存区里
  ov     = load [ap + 溢出字段偏移]
  p      = select in_reg, addr, ov
  cur'   = select in_reg, cur + step, cur          ; 保存区步长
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

**调用方那一半同样按类分派**（否则浮点栈实参会被静默写坏）：栈实参 store 用
`stack_arg_store`（整数/指针，x86 = `MOV64_MR`）与
`{ role = "stack_arg_store", class = "fpr" }`（标量浮点，x86 = `MOVSD_MR`）两条，按实参的 IR
类型选。缺 fpr 版 ⇒ 浮点栈实参**明确 Unsupported**（不再拿整数 store 搬 XMM）。

**被调方收栈上的浮点**走的是"先收进 spill 槽"的中转
（`load 布局槽 → scratch(GPR) → store spill 槽`，**按位搬运**⇒ 浮点也对，FPR 溢出槽的 load
再按类还原），所以第 5+ 个**命名**浮点形参本来就正确（2026-10-01 用两条真跑用例钉住：
`test_jit_float_params_beyond_xmm_registers_come_from_the_stack`、
`test_jit_stack_float_param_is_received_into_a_register`）。`ArgPlace::Stack` 那一支里
"浮点直接收进寄存器"的路径仍是 **fail-closed 的防御分支**（当前到不了），要接它得声明
`{ role = "stack_arg_load", class = "fpr" }`。

**覆盖范围（诚实清单）**：整数类 + **f64** + **f32** 已通。`f32` 走的是 **C/LLVM 的默认实参
提升**：调用方（前端）把 `float` 按默认提升传成 `double`，`va_arg(ap, f32)` 取 `f64` 后 `Fptrunc`
窄回——只按 f32 读 4 字节会读到 promoted double 的**低半**（垃圾位型）。
（第 5+ 个**命名**浮点形参的收参见上一段：经 spill 中转按位保留，两条真跑用例钉住。）
**覆盖到哪一步（诚实清单）**：`win64`/`sysv64`（x86）与 **`lp64d`（riscv，QEMU 通道）真跑**——
矩阵 x86 197/3/0、riscv 133/67/0；lp64d 的**整数与浮点两条变参用例都真跑**（浮点支需要 `Fload`：
riscv 谱原有 `FLD` 指令却**没有 lowering**，已补 `Fload`/`Fstore`，并给 `FSD` 申报
`{ role = "stack_arg_store", class = "fpr" }`）。`lp64d` 的调用方/被调方都通：栈参数写指令按
**形状**取（`Reg+Mem` 的 x86 与 `值Reg+基址Reg+位移Imm` 的 RISC-V S 形式，生成器与 `move_args`
共用一份 `stack_mem_shape` 判据），riscv 的 `SD`/`FSD` 申报 `stack_arg_store`；同时修掉 `lp64d`
的 `first_offset_slots`（2 → 0：RISC-V 帧基址 = 入口 sp，不 push 返回地址）。
`aapcs64` 的**数据面**逐格钉住（`abi_target_real::aapcs64_variadic_shape_is_pure_data`），
**编译面**被 arm64 谱缺的 `Icmp`/`Select`/`StackAddr`/`Sextend`/`Ireduce` lowering 挡住（缺口由
`arm64_tm_tests::tm_aapcs64_varargs_are_blocked_by_missing_arm64_lowering` 钉住）。缺口与接法见
[`docs/archive/varargs-plan.md`](../archive/varargs-plan.md)。

### 无 plan = 编译错误（v20 A6）

编译入口（`CompileState::new`）对**函数本身**也算一份 plan；**算不出来就是编译错误**，
不再"留个 note 退回约定级数据继续编译"。理由：每条发射路径都按 plan 走，没有 plan 就只剩
各处的 fail-closed 分支——错误消息离现场远，而且真实的引擎缺口会被误当成"这条签名能编"。

已知的**规划缺口**由守卫 `abi_target_real::a6_gap_inventory` 精确钉住（16 组代表性形状 ×
三台真机 × 四份约定）：当前**只剩一条**——AAPCS64 的 4×f32 HFA **返回**（要 4 个连续浮点
寄存器槽，`RetLoc` 只有单/双寄存器形态，≥3 槽返回的搬运见方案 A6）。`Pair`（2 槽聚合）、
**无指针的 `Indirect`**（by-ref 指针本身溢出到栈）、按引用向量、参数/浮点溢出到栈这些形状
**都有 plan**。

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
- **发射侧按类分派**：第 k 个返回值按自己的寄存器类走 `gpr_mov`（整数）或 `fpr_mov32/64`
  （浮点）；调用方按 `CallLayout.ret` 的 `Pair`/`Group` 对称读回。守卫：
  `forge-abi/tests/invariants.rs::multi_value_returns_take_one_register_each`、
  `forge-codegen/tests/abi_target_real.rs::two_value_return_is_plan_driven`、
  JIT 端到端 `forge-codegen::runtime::jit::tests::test_jit_multi_value_return_is_read_back`
  （`callee(5) -> (6,7)`，调用方算 `6*10+7`）。

## 现状总览与守卫索引

一张表看完"这一层做到哪一步、由哪条守卫钉住"。**每个测试名都由守卫
`forge-abi/tests/doc_guard.rs::guard_index_names_exist` 检查"真的存在于仓库里"**——
文档不许引用不存在的守卫（同 `schema_guard` 对键表、`varargs-plan` 对 `va_list` 形状表的做法）。

| 能力 | 状态 | 守卫（测试名） |
| --- | --- | --- |
| 约定数据 → 计划（规则/绑定/引擎） | ✅ | `builtin_plans_match_goldens`、`plan_text_is_deterministic` |
| IR 的 `CallConvId` 读路径（未注册 ⇒ fail-closed） | ✅ | `rules_without_binding_fail_closed_at_the_compile_entry` |
| 真实后端 → 引擎（适配器 ↔ 合成黄金交叉核对） | ✅ | `real_machine_plan_matches_the_synthetic_goldens`、`adapter_exposes_the_real_register_file` |
| 调用点按**形状**算被调方落点 | ✅ | `shape_plan_matches_the_function_plan`、`call_planner_registry_serves_the_shape_plan` |
| 调用点 API 的人体工学（`CallRequest` 结构体 + `CallPlanError` 带诊断） | ✅ | `call_plan_errors_carry_the_reason` |
| 约定级返回槽（`[abi].ret_regs` 删除后的替代） | ✅ | `convention_level_int_return_slot` |
| 无 plan = 编译错误（fail-closed） | ✅ | `rules_without_binding_fail_closed_at_the_compile_entry` |
| 多值返回（`rets` / `RegPair` / `RegGroup`） | ✅ | `multi_value_returns_take_one_register_each`、`multi_value_returns_fail_closed_on_gaps`、`two_value_return_is_plan_driven`、`test_jit_multi_value_return_is_read_back` |
| 调用点形状摊开成员（HFA 判定） | ✅ | `hfa_aggregate_shape_matches_the_callee_plan` |
| 自定义约定（"约定是使用者的数据"） | ✅ | `test_jit_custom_convention_drives_argument_registers` |
| 异域钩子（Swift `self`/`error`、Go `g`） | ✅ | `swift_hooks_place_self_and_error`、`swift_error_return_uses_the_language_pool`、`go_hooks_keep_the_g_register_alive` |
| 变参：规划（`va_area`/`va_meta`/未命名实参落点） | ✅ | `variadic_unnamed_arguments_follow_the_convention`、`va_shapes_match_the_documented_table` |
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
| sysv64 的栈实参落点（`first_offset_slots` = 2：本实现总是 push 帧指针） | ✅ | `test_jit_sysv64_seventh_integer_arg_comes_from_the_stack` |
| 变参：`va_start` 物化走 IR 展开 + ABI 槽排在前端局部槽之下（拆掉 gp/fp 打包与 `gpr_imm`） | ✅ | `abi_slots_sit_below_frontend_locals`、`test_jit_va_arg_sysv64_coexists_with_frontend_locals` |
| 前端局部槽深度扫描（lowering 与变参展开**共用同一份实现**：`pipeline/frame_slots.rs`） | ✅ | `abi_slots_sit_below_frontend_locals`（短路深度扫描即红） |
| 变参：aapcs64/riscv 的**真跑通道**（形状/规则数据已就位，arm64 无 runner、riscv 需 QEMU 矩阵放行） | ⬜ | 方案见 [`docs/archive/varargs-plan.md`](../archive/varargs-plan.md) |
| 变参 V2 前置：模块自述签名表 + 宿主接线 | ✅ | `forge_ir::test_signature_table_mirrors_function_order`、`setup_records_module_sigs` |
| 变参：`%al`/`va_meta` 写入（SysV）与前端产出 `variadic` 签名 | ⬜ | 方案见 [`docs/archive/varargs-plan.md`](../archive/varargs-plan.md) |
| 谱面 `[abi]` 整节删除后的文档一致性 | ✅ | `deleted_abi_keys_stay_deleted_and_their_destinations_exist` |
| 单个聚合要 ≥3 寄存器的返回 / 按成员拆 | ⬜（无产出者） | `a6_gap_inventory` |
| `callee_pop`（stdcall） | ⬜（缺调用点契约） | 见「已知缺口」表 |
| 红区 / 尾调用约束 | ⬜（无消费者） | — |

## 内置约定（四份 + 一个抽象基类）

| 约定 | 位置计数 | 参数寄存器（内置绑定） | 返回寄存器 | 栈/shadow/红区 | 宽返回（sret） | callee-saved 机制 | 变参 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `c` | by_class | ——（抽象基类，无绑定） | —— | 16 / 0 / 无 | 需自己声明 | 无 | 不支持（未声明 `va_list`） |
| `win64` | **by_position** | RCX-R9 / XMM0-3 | RAX / XMM0 | 16 / **32** / 无 | RCX（`int` 池 0 槽） | `push` | 未命名实参走栈；`va_list` = 栈指针 |
| `sysv64` | by_class | RDI,RSI,RDX,RCX,R8,R9 / XMM0-7 | RAX:RDX / XMM0:XMM1 | 16 / 0 / **128** | RDI | `push` | 未命名实参继续用寄存器；`%al` 报向量寄存器数 |
| `aapcs64` | by_class | X0-X7 / **V0-V7** | X0:X1 / V0 | 16 / 0 / 无 | **X8（独立池）** | `store_to_frame` | 未命名实参走栈；形参 ≥32 位 |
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
| `byval(N)` | 该形参变 `Indirect{ ptr, on_stack: true }`（调用方栈上 N 字节副本），副本进 `byval_area_bytes`；指针按 int 池传 |
| `sret` | 该形参占约定声明的 **hidden sret 槽**（x86 RCX/RDI、AAPCS64 **x8**、riscv a0），并记进 `hidden.sret`；它**不再**按普通参数分类 |
| `inreg` | 分类说要走栈时再试一次寄存器池；**池空就仍走栈**（不硬凑） |
| `zeroext` / `signext` | 落点带 `Extension`（两个都写时 `signext` 胜，与 LLVM 一致） |
| `align(N)` | 栈落点对齐抬到 `N`（与类型自然对齐取大）；`0` = 未声明 |

类型投影（`sig_view::ty_view`）只摊开、不猜测：大小/对齐一律取自 `TypeStore`
（**带填充的结构体必须用权威大小**，按成员裸和会少算），摊不开的类型（可扩展向量）落到
`TyKind::Other` 交给规则兜底。

`AbiPlan::to_text()` 不打印"输入属性"——它只打印**产物**（`ext=ZeroExt`、`indirect
ptr=RDX at=Some(0) on_stack=true`、`align=32` 这些），因此"属性生效了没有"在快照里一眼可见。

## ISA 侧：能力视图（AbiTarget）

引擎只问"能不能"（`AbiTarget`），不问"约定了什么"：

```rust
pub trait AbiTarget {
    fn isa_name(&self) -> &str;
    fn reg_count(&self) -> u32;
    fn reg_name(&self, index: u32) -> Option<String>;
    fn reg_class_name(&self, index: u32) -> String;
    fn reg_index(&self, name: &str) -> Option<u32>;
    fn reg_width(&self, index: u32) -> u8;
    fn pinned(&self, index: u32) -> bool;          // sp/fp/zero/platform
    fn allocatable(&self) -> Vec<u32>;
    fn spill_scratch(&self) -> Vec<u32>;
    fn link_reg(&self) -> Option<u32>;             // ra / lr
    fn cap(&self, cap: Capability) -> Option<u16>; // 能力 → 可编码位宽
}
```

没有宿主后端时（CLI、测试），能力视图由**谱本身**给出：
`forge_isa_dsl::abi_view::inspect(谱)` 读 `[reg.*]` / `[machine]`（`fixed`/`scratch`/
`link`/`frame`）/ `[inst.<名字>].roles` 建出一份 `MachineView`：

```text
GPR 区 = 地址类组的成员，号 0..n_gpr-1          （x86: RAX..R15 = 0..15）
FP  区 = 主 FPR 组的成员，号 n_gpr..n_gpr+n_fp-1 （x86: XMM0..XMM15 = 16..31）
别名（EAX/W0/ZMM0…）解析到同一物理号；落到两区之外的别名（x86 的 ZMM16-31）不入表
```

编号与 `TargetRegInfo::num_gp_regs` / `num_fp_regs` 对齐；固定用途寄存器来自
`[machine].fixed` + `[machine.frame]` 的 sp/fp；链接寄存器来自 `[machine].link`
（v20 A5-3 前的写法 `[abi].reserved`/`[abi.frame]`/`[abi].call_ret_reg` 是迁移期回退）；
能力由 `[inst.<名字>].roles` 折算（`gpr_mov`/`fpr_mov`/`vec_mov`/`frame_alloc`
+`frame_free`→`sp_adjust`/`stack_arg_*`/`frame_addr`/`wide_vec_*`→`wide_vec_move`/
`call`/`call_indirect`/`ret`）。

**无宽度语义的角色按地址宽折算**（`roles = ["gpr_mov"]` → x86 记 `gpr_mov@64`）；
需要精确宽度就按 v18 S9 的写法声明 `{ role = "fpr_mov", bits = 32 }`。

## 数据表达不了的：AbiHooks

某些约定是**语言专属**的（Swift 的 `self`/`error`、Go 的 context 寄存器与 GC 安全点、
闭包 env、按语言规则改分类）。这类走宿主钩子，**不**塞进引擎：

```rust
pub trait AbiHooks: Send + Sync {
    /// `dir` 区分参数位/返回位（同一个类型可以两样）。
    fn classify(&self, rules: &AbiRules, ty: &TyView, dir: ClassDir) -> Option<ClassAction> { None }
    /// plan 出锅后的最后调整（加上下文寄存器、改 callee-saved…）。
    fn adjust_plan(&self, plan: &mut AbiPlan) {}
}
```

`AbiRegistry::insert_hooks("swift", Box::new(...))` 按约定名挂（别名解析前后两个名字都认，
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

- **`abi check`** = 谱的能力视图 × 内置绑定 × 一组代表签名（15 条：整数/指针/浮点/
  向量/16B 与 24B 聚合/1、2、4 成员 HFA/参数多到溢出/变参）。
- **硬错**（`UnresolvedReg`/`BadRules`/`Parse` = 名字或约定写错）一律退出 1；
  **缺口**（`MissingPool`/`Unsupported`/`CapabilityGap`/`PoolExhausted` = 这台机器做不了，
  fail-closed）默认只报 `⚠ GAP`、退出 0，`--strict` 才让它决定退出码。
- `--sig` 的类型表：`i8..i128` / `f32` / `f64` / `ptr` / `v<N>`（N 字节、f32 元素）/
  `agg<N>`（不透明聚合，**不是 HFA**）/ `hfa<N>` / `hf64<N>`；参数可带名字 `a:i64`。

**三份发行谱的实测**（2026-09-24，`forge-isa abi check isa/*.toml`）：

| 谱 | `[meta].name` | 寄存器视图 | 结论 |
| --- | --- | --- | --- |
| `isa/x86.toml` | `x86_64` | GPR 16 + FP 16 | `win64` / `sysv64` 各 15 条代表签名**全部可规划**；硬错 0 |
| `isa/riscv64.toml` | `riscv64` | GPR 32 + FP 32 | `lp64d` 15 条**全部可规划**；链接寄存器 X1 |
| `isa/arm64.toml` | `arm64` | GPR 32 + **FP 0** | `aapcs64` **6 条缺口**：谱里没有 FPR 寄存器组 ⇒ `float`/`ret_float` 池缺 ⇒ 浮点/HFA 无寄存器可落 |

arm64 那 6 条缺口正是矩阵里 175 条 skip 的同一件事，现在**在规划期**就说得清楚
（而不是等到生成/运行）。关闭它属于 A5：谱里加 `[reg.fpr8]`（`V0..V31`）+ 浮点搬运
指令的角色声明。

## 已知缺口（诚实清单）

| 缺口 | 现状 | 关闭时机 |
| --- | --- | --- |
| arm64 的 HFA4 **返回**搬运（单个 4×f32 聚合要 4 个浮点槽） | **规划期明确拒绝**（`Unsupported`）。做它要"按成员拆/合"，而**今天的 IR 没有"按值放在寄存器里的聚合"这种产出者**（forge-rustc 把 ScalarPair 拆成标量、内存聚合走间接；mini_c 没有结构体；全仓非测试代码构造 `Struct` 类型 0 处）——所以**暂不做**，等出现产出者再补发射 | 待有产出者（`RetLoc::RegGroup`/`ArgPlace::Group` 已能表达落点） |
| SysV 的 eightbyte（INT/SSE 混合）分类 | ≤16B 聚合统一按两个整数槽；真实 SysV 会按成员拆到 XMM | A6 |
| HFA 寄存器不足时"部分在寄存器" | 本片整块走栈（AAPCS64 允许部分在寄存器，需要按成员赋值的规则语言）；与上面那条同因，**暂不做** | 待有按值聚合的产出者 |
| 多值返回的池不够 | **明确 `PoolExhausted`**（如 win64 只有 `RAX:RDX`，三个独立标量没有第三个返回寄存器）⇒ 编译入口 fail-closed | 由约定数据决定（不变） |
| 变参 `LEN` 类元信息寄存器 | 模型有 `hidden.va_len_pool`，**没有内置约定启用**（psABI 现状以官方定本为准） | A6（核对后决定） |
| **变参**：调用方（V1）、被调方（V2–V6：物化 + `va_arg` 全在管线的**唯一一套**数据驱动展开里）都已通，`win64`/`sysv64` 真跑；仍缺 `%al`/`va_meta` 写入、`aapcs64`/`lp64d` 的**真跑通道**，以及前端的 `variadic` 产出 | 规划侧完整（`AbiPlan::va_area` = 形状名 + 字段布局 + 保存区槽表 + 逐字段初值 + 取参规则，四份内置约定有黄金快照）；未声明形状的约定**明确 fail-closed**；前端仍无 `variadic` 产出 | 方案与决策点见 [`docs/archive/varargs-plan.md`](../archive/varargs-plan.md)（触发条件：出现需要变参的宿主或前端） |
| 单函数编译的**变参调用点**（`forge-rustc` 逐函数后端 / `forge-object`） | 拿不到模块级签名表 ⇒ 调用点按**非变参**处理（未命名实参进寄存器）。整模块编译的入口（`JitCompiler::compile_module`、`FunctionCompiler::for_module`）没这个问题 | 需要时把模块签名表透到逐函数后端（rustc 的 `-C codegen-units` 下要额外通道） |
| riscv/arm64 的向量 by-value | 谱里没有向量寄存器组 ⇒ 走内存/byval（保守，不是错值） | A5/A6 |
| `callee_pop`（stdcall/thiscall 的 `ret N`） | 计划里算得出来（`AbiPlan::callee_pop_bytes`），**发射侧不消费**：本实现的传出参数区在**调用方帧内**（不是"push 上去"），被调方 `ret N` 会把调用方的 sp 抬高 N ⇒ 必须同时定"调用点契约"（调用方要知道 rsp 被抬高）才谈得上正确 | 待真有此 ABI 的宿主（且需要调用点侧契约） |
| Win64 的 XMM6-XMM15 | v21 W9 起谱面不再声明 callee-saved（归 `AbiPlan`/绑定），XMM 组同样不列 ⇒ `clobbers` 保守地把它们列为被破坏（安全方向） | A5（若要省寄存器再议） |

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
hidden = { sret_pool = "int", sret_slot = 0 }
callee_saved = { mechanism = "push", pools = ["cs_gpr"] }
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

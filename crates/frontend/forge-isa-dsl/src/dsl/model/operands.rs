//! `[operand.*]`、枚举/占位符声明、`OperandSlot`、`[form.*]` 与编码语义键。
use super::*;

// ──────────────────── [operand.<名字>]（v21 W3） ────────────────────

/// v21 W3：**值类别**（取代 `float = true` 这类一次性布尔开关）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueKind {
    /// 整数值（缺省）。
    Int,
    /// IEEE-754 位模式存储的浮点立即数。
    Float,
    /// 任意位模式（不解释符号）。
    Bits,
}

/// v21 W3：**字面量读法**（取代 `wrap = true`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiteralKind {
    /// 按 W 位**位模式**读：有符号槽也收无符号写法、反之亦然。
    Bits,
    /// 按槽的 `signed` 读（缺省）。
    Signed,
}

/// v21 W3：**符号引用**声明（合并原 `symbols` / `require_symbol` / `imm_fns`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SymbolDecl {
    /// 允许符号引用（原 `symbols`）。
    #[serde(default)]
    pub allow: Option<bool>,
    /// **必须**是符号引用（原 `require_symbol`）。
    #[serde(default)]
    pub require: Option<bool>,
    /// 只接受这些立即数修饰（原 `imm_fns`；空 = 全部）。
    #[serde(default)]
    pub modifiers: Option<Vec<String>>,
}

/// v21 W3b：**命名取值表的类别**。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EnumKind {
    /// 一个名字 = 一个值（原 `[conventions.imm_names.*]`；带 `ir` 的那张是条件码表）。
    Value,
    /// 若干名字的**拼接**，编码取按位或（原 `[conventions.bitsets.*]`）。
    Bits,
}

/// v21 W3b：命名取值表的一条。两种写法：`z = 4` 与 `e = { code = 4, ir = "eq" }`。
///
/// **手写 `Deserialize`，不用 `#[serde(untagged)]`**：条目内联表的键是闭集（`code`/`ir`），
/// 必须拒绝未知键。派生的 untagged 枚举走"逐变体试、失败换下一个"——条目里拼错的
/// `irr = "eq"` 在 `Table` 变体里被**静默忽略**（变体照样匹配成功），映射就此丢失；
/// 就算让它匹配失败，错误也只有"data did not match any variant"一句，不点名是哪个键。
/// 手写后：整数 ⇒ 简写；表 ⇒ 按闭集反序列化（未知键点名 `unknown field \`irr\``）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum EnumEntry {
    /// 简写：直接给值。
    Value(i64),
    /// 完整：值 + 可选 IR 条件（`ir` = 该名实现的 IR 整数条件，仅比较类需要）。
    Table {
        #[serde(default)]
        code: Option<i64>,
        #[serde(default)]
        ir: Option<String>,
    },
}

/// [`EnumEntry::Table`] 的内联表（键闭集）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnumEntryTable {
    #[serde(default)]
    pub code: Option<i64>,
    #[serde(default)]
    pub ir: Option<String>,
}

impl<'de> Deserialize<'de> for EnumEntry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct EntryVisitor;

        impl<'de> Visitor<'de> for EntryVisitor {
            type Value = EnumEntry;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("`名字 = <整数>` 或 `名字 = { code, ir }`")
            }

            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                i64::try_from(v)
                    .map(EnumEntry::Value)
                    .map_err(|_| E::custom(format!("命名取值表的条目值超出 i64：{v}")))
            }

            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(EnumEntry::Value(v))
            }

            fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let t =
                    EnumEntryTable::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                Ok(EnumEntry::Table {
                    code: t.code,
                    ir: t.ir,
                })
            }
        }

        deserializer.deserialize_any(EntryVisitor)
    }
}

/// v21 W3b：**`[enum.<表名>]` 声明**——统一原三张表（`cond` / `bitsets` / `imm_names`）。
///
/// 判定规则（见 `enum_decl::lower_enum_layer`）：`kind = "bits"` ⇒ 位集合表；条目里出现
/// `ir` ⇒ 条件码表（**全局只能有一张**）；否则 ⇒ 命名立即数表。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct EnumDecl {
    #[serde(default)]
    pub kind: Option<EnumKind>,
    /// 名字 → 条目（`deny_unknown_fields` 与 `flatten` 不能共存，故此处从宽）。
    #[serde(flatten)]
    pub entries: BTreeMap<String, EnumEntry>,
}

/// 槽的寄存器组：**一个组名或一组组名**共用 `class` 键（v21 W4 / D4 #16）。
///
/// ```toml
/// class = "gpr64"                     # 单一形态
/// class = ["gpr16", "gpr32", "gpr64"] # 联合形态（多宽度/多类型）
/// ```
///
/// `classes` 键**已删除**（写了会被 `deny_unknown_fields` 拒）——同一个事实两个键名，
/// 读者要先知道哪个优先；现在只有一个键、两种写法。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ClassField {
    One(RegClass),
    Many(Vec<RegClass>),
}

impl ClassField {
    /// 归一成集合：单一形态 = 单元素列表。
    pub fn to_vec(&self) -> Vec<RegClass> {
        match self {
            ClassField::One(c) => vec![*c],
            ClassField::Many(v) => v.clone(),
        }
    }
}

/// v28 M1：**占位符定义**（`[placeholder.<名字>]`）。
///
/// `expr` 是受限表达式（见 `codegen/placeholder.rs` 模块头）；表头名即模板里
/// `{名字}` 的 token。旧 66 个名字由内置数据文件提供，谱内定义不得覆盖原语名。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaceholderDecl {
    pub expr: String,
}

/// v21 W3：**操作数声明**（`[operand.<名字>]`）。
///
/// 键名即槽名；8 个一次性开关收敛成 5 个正交键 `bits`/`signed`/`range`/`unit`/`value`，
/// 外加语义子表 `enum`/`suffix`/`symbol`/`text`。由
/// [`crate::dsl::operand_decl::lower_operand_layer`] 降级成内部的 [`OperandSlot`]。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperandDecl {
    pub kind: OperandKind,
    /// **cond 槽用哪张条件表**（v21 W6+ 丙；`kind = "cond"` 才有意义）：
    /// `int`（缺省）⇒ 整数条件表，`float` ⇒ 浮点谓词表。字段类型随之定。
    #[serde(default)]
    pub cond_bank: Option<CondBank>,
    /// 值宽度（位）——原 `width`。
    #[serde(default)]
    pub bits: Option<u32>,
    #[serde(default)]
    pub signed: Option<bool>,
    /// 值域 `[lo, hi]`——原 `min` + `max` 合一。
    #[serde(default)]
    pub range: Option<(i64, i64)>,
    /// 源值单位（原 `unit`）。
    #[serde(default)]
    pub unit: Option<u32>,
    /// 值类别（原 `float`）。
    #[serde(default)]
    pub value: Option<ValueKind>,
    /// 字面量读法（原 `wrap`）。
    #[serde(default)]
    pub literal: Option<LiteralKind>,
    /// 命名取值表名——原 `table`（bits）/ `names`（imm）。见 `[enum.*]`（W3b）。
    #[serde(default, rename = "enum")]
    pub enum_table: Option<String>,
    /// 排列后缀 → 代码值（原 `arrangement`）。
    #[serde(default)]
    pub suffix: Option<BTreeMap<String, i64>>,
    /// 符号引用声明（原 `symbols` / `require_symbol` / `imm_fns`）。
    #[serde(default)]
    pub symbol: Option<SymbolDecl>,
    /// **8 位寄存器编码**（原 `byte_reg = true`）：索引 4-7 必须强制 REX。
    ///
    /// 设计文档原打算把它挂到 `[reg.*].rex_required`，但 x86 `setcc` 实证推翻：
    /// 它的 rm 用 64 位名字（`class = "gpr64"`）却按 8 位寄存器编码 ⇒ 这是**槽**的事实。
    #[serde(default)]
    pub byte: Option<bool>,
    /// 操作数接受的寄存器名字 → 指令字段值。显式表是完整集合，没有隐式回退。
    /// 物理身份与编码分离：不同槽可将不同资源映射到相同字段值。
    /// prefix_scan 还允许 mem 槽用此表映射 base/index；同码可在前缀决定的
    /// 不同类别间复用，扩展位必须从映射值而非物理编号提取。
    #[serde(default)]
    pub registers: Option<BTreeMap<String, u32>>,
    /// 内存文本形态（原 `[conventions.mem].templates`）：第 0 条 = 渲染形态。
    #[serde(default)]
    pub text: Option<Vec<String>>,
    /// 内存尺寸关键字（原 `[conventions.mem].size_keywords`）。
    #[serde(default)]
    pub size_words: Option<Vec<String>>,
    /// 多字段落点方案（`"slice"`）+ `fields` 声明序 = 取值序。
    #[serde(default)]
    pub encode: Option<SlotEncode>,
    #[serde(default)]
    pub fields: Option<Vec<String>>,
    #[serde(default)]
    pub roles: Option<OperandRole>,
    /// reg：所属寄存器组——**一个组名或一组组名**（v21 W4/D4 #16）。
    #[serde(default)]
    pub class: Option<ClassField>,
    /// 绑定声明式 `[codec.<名>]` 编解码器名称（用于任意非线性立即数/掩码编码）。
    #[serde(default)]
    pub codec: Option<String>,
}

// ──────────────────── 内部降级后的槽 ────────────────────

/// 操作数槽：指令操作数的抽象类别（v21 W3 起由 `[operand.<名字>]` 降级而来，
/// 用户面不再有 `[operand.<名字>]`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperandSlot {
    pub name: String,
    pub kind: OperandKind,
    /// 该 cond 槽的**银行**（v21 W6+ 丙）：由 `[operand.<名>].cond_bank` 归一而来。
    #[serde(skip)]
    pub cond_bank: CondBank,
    /// reg：可接纳的寄存器组集合（多宽度/多类型）。声明面只有一个 `class` 键
    /// （`class = "gpr64"` 或 `class = ["gpr16","gpr32"]`），归一后都落在这里。
    /// 空 = 任意寄存器类（不推荐，会吞掉更具体的重载形式）。
    #[serde(default)]
    pub classes: Option<Vec<RegClass>>,
    /// reg：**恰好一个**寄存器组时的快捷字段（内部规范化产物，与 `classes` 同源）。
    ///
    /// 老代码读 `slot.class` 的地方不少（"这个槽是不是固定 GPR 类"），保留它是为了
    /// 不改那些语义——但**声明面没有第二个键**：`class = [...]` 与 `class = "…"` 都写
    /// 在 `class` 上（v21 W4/D4 #16）。
    #[serde(default)]
    pub class: Option<RegClass>,
    /// 与声明同源的完整编码表；名字只在生成期解析，运行期匹配真实寄存器身份。
    #[serde(default)]
    pub registers: Option<BTreeMap<String, u32>>,
    /// reg：8 位寄存器操作数（spl/bpl/sil/dil 无 REX 时编码为 ah/ch/dh/bh，
    /// 索引 4-7 必须强制 REX 前缀）。
    #[serde(default)]
    pub byte_reg: Option<bool>,
    /// imm：值宽度（位）。
    #[serde(default)]
    pub width: Option<u32>,
    /// imm：有符号（缺省 false）。
    #[serde(default)]
    pub signed: Option<bool>,
    /// imm：允许浮点立即数（IEEE-754 位模式存储）。
    #[serde(default)]
    pub float: Option<bool>,
    /// imm：最小值约束（缺省 = 按 width/signed 推导）。
    #[serde(default)]
    pub min: Option<i64>,
    /// imm：最大值约束（缺省 = 按 width/signed 推导）。
    #[serde(default)]
    pub max: Option<i64>,
    /// imm：**字面量按 W 位位模式读**（缺省 false）。
    ///
    /// 打开后汇编器额外接受"另一种读数"里的字面量（有符号槽收无符号写法、无符号槽
    /// 收负数写法），并**规范化到 `signed` 指定的那种读数**再进编码。解码、反汇编
    /// 渲染与生成期自测的边界检查仍用 [`Self::imm_range`] 的**规范**值域——所以
    /// `add rax, -12` 的文本与字节逐字节不变。
    ///
    /// x86 `imm32` 是 32 位位模式：`0x90909090` 与 `-1869574000` 是同一批字节，
    /// GAS/LLVM 两种写法都收——打开后 `add eax, 0x90909090` 才能汇编。
    /// 超出 W 位**仍然报错**（不静默截断/掩码）。
    #[serde(default)]
    pub wrap: Option<bool>,
    /// imm/label：**源值单位**（缺省 1；只对 `imm`/`label` 槽有意义）。
    ///
    /// 源文本与 `Inst` 字段里的值以**字节**计，而编码字段以 `unit` 字节为 1 个单位
    /// （编码值 = 源值 / unit）。分支偏移就是这么定义的：A64 的 `b #28` 是**字节**偏移，
    /// 字段 `imm26` 数的是 4 字节字（`28 / 4 = 7`），`cbz`（imm19）/`tbz`（imm14）同理；
    /// x86 的 `jmp rel32` 是字节单位（缺省 1）。这也正是本仓库定宽 ISA 的
    /// 的口径（`imm = offset >> 2`）——于是"汇编器里的数字写法"与"编译器打补丁"同单位。
    ///
    /// 连带语义（全部由本字段派生，谱里不写第二遍）：
    /// ① 值域按源单位给（[`Self::imm_range`] = 字段值域 × unit），越界报错；
    /// ② 源值不是 `unit` 的整数倍 ⇒ 汇编不匹配（不静默取整）；
    /// ③ 解码把字段值**乘回** unit ⇒ `Inst` 字段与 `disassemble` 渲染始终是源单位，
    ///    `disassemble → assemble` 照旧闭合；
    /// ④ 符号标签回填 `块下标 × unit`（= 该块的字节偏移；unit = 1 时就是块下标本身）。
    #[serde(default)]
    pub unit: Option<u32>,
    /// 该槽可承担的角色；**不写 = 不限制**（任何方向的操作数都能用这个槽）。
    ///
    /// **一个 [`OperandRole`] 就够，不需要集合**：`inout`（读改写）在语义上已经涵盖
    /// `in` 与 `out`，旧的 `["in", "out"]` / `["in", "out", "inout"]` 与 `"inout"` 是
    /// 同一件事的三种拼法（前两种都得靠"把 inout 也列出来"才能接受读改写操作数）。
    /// 判定口径：声明 `inout` 的槽接受 `in`/`out`/`inout` 三种操作数声明，声明 `in` 的
    /// 槽只接受 `in`，声明 `out` 的槽只接受 `out`。
    #[serde(default)]
    pub roles: Option<OperandRole>,
    /// imm/label：**值的多字段编码方案**（缺省 None = 单字段，落 `operand_fields` 那一个）。
    ///
    /// 零位宽标记开关（仅 `SlotEncode::Marker`，表示符号标记操作数不占机器位域）。
    /// 多字段线性位切片直接由 `fields = [...]` 隐式启用，复杂非线性变换由 `codec = "..."` 声明。
    #[serde(default)]
    pub encode: Option<SlotEncode>,
    /// 绑定的声明式 `[codec.<名>]` 编解码器名（用于单字段任意可逆位变换）。
    #[serde(default)]
    pub codec: Option<String>,
    /// 多字段落点：目标位域名，**声明序 = 取值的顺序**（见 [`Self::encode`]）。
    /// 表单 `operand_fields` 里这一项仍写**首字段**（`fields[0]`，校验期一致）。
    #[serde(default)]
    pub fields: Option<Vec<String>>,
    /// imm/label：值可以是**符号引用**（`%hi(foo)` 这类；缺省 false）。
    ///
    /// 打开后：解析时未知 ident 被记成"符号引用 + 当前立即数修饰"，当 0 参与算术（`.equ`
    /// 常量仍然优先），整条命中后由两遍回填解析成"标签的块下标（或 `.` 的自引用）"并**过一遍
    /// 修饰**（`%hi(foo)` = `hi(foo 的块下标)`）。未打开的槽照旧"未知 ident 即不匹配"——能力是
    /// 声明的，不是隐含的。
    ///
    /// 只对 `imm`/`label` 槽有意义，且要求 `unit == 1`（否则"修饰作用于块下标还是字节偏移"
    /// 有歧义，校验期直接拒）。
    #[serde(default)]
    pub symbols: Option<bool>,
    /// **必须**是符号（或带修饰的）引用（`require_symbol`）：本槽**只**接受符号写法。
    ///
    /// 用途是**重定位修饰形态**（A64 的 `add x0, x0, #:lo12:sym`）：符号位置必须开在
    /// `unit == 1` 的槽上（见上一条），而"立即数槽"的候选特异性**按接受域**裁决——
    /// unit 更细的槽接受域更窄 ⇒ 它会**优先命中**，把数值写法也接走（`ldr x0, [x1, #8]`
    /// 会被编成字段 8 而不是 1，静默错编码）。打开本开关后该槽在"没记到符号"时**直接不匹配**，
    /// 数值写法自然落回数值槽。要求 `symbols = true`（校验期）。
    #[serde(default, rename = "require_symbol")]
    pub require_symbol: Option<bool>,
    /// **只接受这些立即数修饰**（`imm_fns` = `[asm.immfn.<名>].name` 的子集；空/省略 = 全部）。
    ///
    /// 为什么需要：修饰是**全局**的表（`[asm.immfn.<名>]`），但有些 ISA 里**修饰名决定字段值**——
    /// A64 的 `movz/movk/movn` 就是例子：`#:abs_g0:foo` 的 `hw = 0`、`#:abs_g1:foo` 的 `hw = 1`……
    /// 若不按槽过滤，`movz … #:abs_g2:foo` 会被 `hw = 0` 的变体接走、**静默写错 hw**。
    /// 要求 `symbols = true`（本键只是把该槽收窄到一部分修饰）。
    #[serde(default, rename = "imm_fns")]
    pub imm_fns: Option<Vec<String>>,
    /// **可选排列后缀**（NEON：`v0.16b` / `v1.8h`）——排列是**槽的参数**，不是指令的身份。
    ///
    /// 形状：`排列名 = 代码值`（**与既有的 `encode = "slice"` 机制对齐**，不引入第二张映射表）：
    ///
    /// ```toml
    /// [operand.<名字>]
    /// name = "v"
    /// kind = "reg"
    /// class = "fpr16"
    /// arrangement = { "8b" = 0, "16b" = 1, "4h" = 2, "8h" = 3, "2s" = 4, "4s" = 5, "2d" = 6 }
    /// encode = "slice"                 # 代码值按 fields 声明序从最低位切起
    /// fields = ["vq", "vsize"]         # 例：16b ⇒ vq=1, vsize=0（代码 1 = 0b001）
    /// ```
    ///
    /// **为什么这么设计**（2026-10-07 破坏性重设计）：此前把排列展开成"每族 × 每排列一条指令"
    /// （A64 NEON 约 100 条，彼此只差 `Q`/`size`）——既冗余，又**接不住语料主流写法**
    /// （`add v0.16b, v1.16b, v2.16b` 的助记符**不带**后缀）。改成槽参数后：**一条指令覆盖全排列**，
    /// 后缀真正进**编码依据**（不是被"吃掉"丢掉），且复用既有 `slice` 编解码，零新机制。
    ///
    /// 只对 `kind = "reg"` 有意义；键名必须是 `<数字><b|h|s|d>`；代码值必须**互不相同**
    /// 且能由 `fields` 的位宽装下（都在校验期钉死）。空/省略 = 本槽**不带**后缀（照旧行为）。
    #[serde(default)]
    pub arrangement: Option<std::collections::BTreeMap<String, i64>>,
    /// bits：本槽用的命名位集合表名（`[enum.<表名>]（`kind = \"bits\"`）`）。
    #[serde(default)]
    pub table: Option<String>,
    /// imm：本槽用的**命名立即数表**名（`[conventions.imm_names.<table>]`）。
    ///
    /// 打开后这一格既收表里的名字（`csrrs t1, mstatus, zero`）、也收普通字面量
    /// （`csrrs t2, 0xF11, zero`）；渲染时值在表里就写名字。只对 `kind = "imm"` 有意义。
    #[serde(default)]
    pub names: Option<String>,
    /// bits：**解析期从表里摊平出来的条目**（名字 → 位，按名字字典序）。
    /// 生成器与反汇编直接用这份，不再回头查表（见 [`IsaModel::resolve_bitset_tables`]）。
    #[serde(skip)]
    pub table_entries: Vec<(String, u64)>,
    /// imm：**解析期从命名立即数表里摊平出来的条目**（名字 → 值，按名字字典序）。
    /// 与 `table_entries` 同款：生成器与反汇编只读这份（见
    /// [`IsaModel::resolve_imm_name_tables`]）。
    #[serde(skip)]
    pub name_entries: Vec<(String, i64)>,
}

impl OperandSlot {
    /// 链接元数据不参与指令字段计数、位覆盖或数值编码。
    pub fn is_marker(&self) -> bool {
        self.encode == Some(SlotEncode::Marker)
    }

    /// 是否为隐式多字段线性位切片（声明了 `fields` 且未指定 `codec` / `marker`）。
    pub fn is_multi_field_slice(&self) -> bool {
        self.fields.is_some() && self.codec.is_none() && !self.is_marker()
    }
    /// 唯一寄存器组：恰好一个类时给出它，0 个或多个 → None
    /// （联合形态由 [`OperandSlot::classes`] 表达）。
    pub fn class(&self) -> Option<RegClass> {
        match &self.classes {
            Some(cs) if cs.len() == 1 => Some(cs[0]),
            _ => None,
        }
    }

    /// 规范化寄存器约束集：`classes`；只有 `class`（单类）时折成单元素；空 → None
    /// （任意寄存器类）。
    pub fn classes(&self) -> Option<Vec<RegClass>> {
        if let Some(cs) = &self.classes {
            return Some(cs.clone());
        }
        self.class.map(|c| vec![c])
    }

    /// 源值单位（缺省 1）。非 imm/label 槽恒为 1。
    pub fn unit(&self) -> i64 {
        match self.kind {
            OperandKind::Imm | OperandKind::Label => self.unit.unwrap_or(1) as i64,
            _ => 1,
        }
    }

    /// `unit` 是 2 的幂 ⇒ 编码值 = 源值 >> `unit_shift()`（校验期保证 2 的幂）。
    pub fn unit_shift(&self) -> u32 {
        self.unit().trailing_zeros()
    }

    /// 立即数/标签槽的值域：(min, max)，已按 `unit` 放大到**源单位**。
    pub fn imm_range(&self) -> Option<(i64, i64)> {
        if self.kind != OperandKind::Imm && self.kind != OperandKind::Label {
            return None;
        }
        let w = self.width.unwrap_or(64);
        let (lo, hi) = if self.signed.unwrap_or(false) && w < 64 {
            let half = 1i64 << (w - 1);
            (-half, half - 1)
        } else if w >= 64 {
            (i64::MIN, i64::MAX)
        } else {
            (0, (1i64 << w) - 1)
        };
        // 显式 `min`/`max` 与推导值域同一口径（都是**源单位**的约束）。
        let u = self.unit();
        Some((
            self.min
                .map(|v| v.saturating_mul(u))
                .unwrap_or_else(|| lo.saturating_mul(u)),
            self.max
                .map(|v| v.saturating_mul(u))
                .unwrap_or_else(|| hi.saturating_mul(u)),
        ))
    }

    /// 立即数槽的**接受**值域：`wrap` 打开时 = W 位位模式两种读数的并集。
    ///
    /// 用途分开：`imm_range()` 是**规范**值域（解码符号扩展、反汇编渲染、生成期
    /// 自测的 min/max 边界），本方法只放宽**汇编解析**能收下的字面量；规范化参数见
    /// [`Self::imm_wrap_modulus`]。未开 `wrap` ⇒ 与 `imm_range()` 相同。
    pub fn imm_accept_range(&self) -> Option<(i64, i64)> {
        let (lo, hi) = self.imm_range()?;
        if self.unit() != 1 {
            // `unit` 缩放与 `wrap`（x86 imm32 的位模式两读数）不是一回事，不叠加。
            return Some((lo, hi));
        }
        let Some(m) = self.imm_wrap_modulus() else {
            return Some((lo, hi));
        };
        Some((lo.min(-(m >> 1)), hi.max(m - 1)))
    }

    /// `wrap` 的回绕模 `2^W`（未开 `wrap`、或宽度 ≥ 64 ⇒ `None` = 不回绕）。
    ///
    /// 解析后按它规范化到 `signed` 的读数：`v > 规范上界 ⇒ v - 2^W`、
    /// `v < 规范下界 ⇒ v + 2^W`。
    pub fn imm_wrap_modulus(&self) -> Option<i64> {
        if !self.wrap.unwrap_or(false) {
            return None;
        }
        let w = self.width.unwrap_or(64);
        if w == 0 || w >= 64 {
            return None;
        }
        Some(1i64 << w)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OperandKind {
    Reg,
    Imm,
    Mem,
    Label,
    Cond,
    /// **命名位集合**：源文本 = `[enum.<表名>]（`kind = \"bits\"`）` 里若干名字的**拼接**
    /// （贪心最长匹配，整串吃干净才算命中），编码值 = 各位的按位或。
    /// 槽必须给 `table` 与 `width`。
    Bits,
}

/// 操作数的编码方案（`[operand.<名字>].encode`），包括不占位段的链接元数据。
///
/// 一个操作数的值 → 多个位域（反向亦然）。方案由**谱按名字选择**，实现由 DSL 提供——
/// 与 `kind = "cond"`/`wrap`/`unit` 同类：能力是声明的，不是隐含的；没声明的谱生成物
/// 逐字不变。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotEncode {
    /// 符号关联的链接标记：操作数只携带符号身份，不占指令位段。
    /// 字节解码无法恢复链接元数据，统一返回零占位；实际发射必须交付符号。
    /// 标记仍覆盖所属指令，字长和端序从目标编码声明推导。
    Marker,
}

impl SlotEncode {
    /// 人类可读名称（诊断用）。
    pub fn name(self) -> &'static str {
        match self {
            SlotEncode::Marker => "marker",
        }
    }

    /// 生成期自测的**代表值**：方案保证它一定可编码。
    pub fn sample_value(self) -> i64 {
        match self {
            SlotEncode::Marker => 0,
        }
    }

    /// 是否要生成"立即数边界"风味（lo/hi）：位切片是线性的，边界有意义。
    pub fn wants_boundary_flavors(self) -> bool {
        match self {
            SlotEncode::Marker => false,
        }
    }
}

impl OperandKind {
    /// 人类可读名称（错误消息用）。
    pub fn kind_name(self) -> &'static str {
        match self {
            OperandKind::Reg => "reg",
            OperandKind::Imm => "imm",
            OperandKind::Mem => "mem",
            OperandKind::Label => "label",
            OperandKind::Cond => "cond",
            OperandKind::Bits => "bits",
        }
    }
}

/// 操作数角色。
///
/// - `in`：只读源
/// - `out`：只写目标
/// - `inout`：读改写（同时是源与目标，如 x86 `ADD RM, R` 的 RM、`XCHG`）——
///   减少模板里同一操作数重复声明 in/out 的冗余。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OperandRole {
    In,
    Out,
    InOut,
}

// ──────────────────── [form.<名>] / 编码语义键 ────────────────────

/// 变长 ISA 的**固定前缀来源**（`prefix` 键）。
///
/// - `"field"`：取 `fields.prefix` 的字节（SSE 的 66/F2/F3/0 就是这么表达的）；
/// - `"opsize"`：由操作数宽度驱动的 66（不在 `prefix` 处发射，见 `has_opsize`）；
/// - 数字字符串：固定字节；
/// - **列表**：**多条前缀**，按书写顺序发射。x86 的"锁 + 内存序提示"就是两条
///   （`acquire lock add …` = `F2` + `F0`，`release lock …` = `F3` + `F0`）：
///   编码按序发，解码按各条对应的**前缀扫描标志**逐个判（顺序无关）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PrefixKey {
    /// 单个来源：`prefix = "field"` / `prefix = "0x66"` / `prefix = "opsize"`。
    One(String),
    /// 多个来源：`prefix = ["0xF2", "0xF0"]`。
    Many(Vec<String>),
}

impl PrefixKey {
    /// 各个来源（书写序）。
    pub fn parts(&self) -> &[String] {
        match self {
            Self::One(s) => std::slice::from_ref(s),
            Self::Many(v) => v,
        }
    }
}

/// 编码语义键集合——`[form.<名>]`（预设）与 `[inst.<名>]`（逐键覆盖）
/// **共用同一组字段**。
///
/// v14 之前 form 是"必须预先命名的组合点"，指令只能覆盖 opsize/rex_w/vex 三个
/// 键，于是每出现一个新组合就得新起一个 form 名——x86 47 个 form 里 17 个只被
/// 一条指令用，命名已到 `MRR_0F_NOOS_MEM` 与 `MRR_MEM_0F_NOOS` 并存（只差
/// `rex_w`）的程度。v15 起 form 退化为**可选混入的预设**，任意键都能在指令上
/// 覆盖，组合不再需要命名。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EncKeys {
    /// ModRM 结构映射（v15）：`{ reg = <操作数名 | 固定扩展码>, rm = <操作数名> }`；
    /// `rm` 加方括号（`"[base]"`）= 内存形式（mod≠11），与 asm 里 `[{base}]` 同形。
    ///
    /// 取代 v14 的六个魔法串（`rr`/`rr_rev`/`rr_src2`/`ext`/`rm_mem`/`rm_memref`）
    /// ——它们把"哪个操作数进 reg 字段、哪个进 rm 字段"编进了一个不透明的名字，
    /// 读者必须回查生成器才知道 `rr_src2` 是 reg=op0+rm=op2。现在直接写名字。
    /// 内存形式的两种风味由 `rm` 引用的槽 kind 区分：`mem` 槽 → 带
    /// base/disp/index/scale；`reg` 槽 → 仅 `[base]`（disp 恒 0）。
    #[serde(default)]
    pub modrm: Option<ModrmMap>,
    /// 固定 ModRM 字节（无操作数指令如 MFENCE 0F AE F0：mod=11/reg/rm 全固定）。
    #[serde(default)]
    pub modrm_fixed: Option<u64>,
    /// REX 发射策略（"auto" | "never" | ...）。
    #[serde(default)]
    pub rex: Option<String>,
    /// VEX 结构（map/pp/l 来源）。
    #[serde(default)]
    pub vex: Option<VexSpec>,
    /// EVEX 结构（AVX-512；复用 [`VexSpec`] 数据键 map/pp/w/l，l=0/1/2 →
    /// L'L=128/256/512 位）。
    #[serde(default)]
    pub evex: Option<VexSpec>,
    /// 变长：固定前缀来源（见 [`PrefixKey`]）。缺省无前缀。
    #[serde(default)]
    pub prefix: Option<PrefixKey>,
    /// 变长：编码宽度语义（见 [`Opsize`]）。
    #[serde(default)]
    pub opsize: Option<Opsize>,
    /// 变长：REX.W 位来源（枚举——未知值由 serde 报错并列出候选）。
    #[serde(default)]
    pub rex_w: Option<RexW>,
    /// 变长：opcode 含寄存器低 3 位（`+r` 形式：50+r/push、58+r/pop、
    /// B8+r/mov_imm64、C8+r/bswap）。opcode 字节 = 基值 | (op0 & 7)；
    /// REX.B = op0>>3；无 ModRM。
    #[serde(default)]
    pub opcode_reg: Option<u64>,
    /// 变长：尾部立即数宽度（位；如 32）。指令最后操作数（imm 槽）编码于此。
    #[serde(default)]
    pub imm: Option<u32>,
    /// 强制 escape 字节（x86：[0x0F]）。
    #[serde(default)]
    pub escape: Option<Vec<u8>>,
    /// 定宽：主 opcode 所在位域名。
    #[serde(skip)]
    pub opcode_field: Option<String>,
    /// 定宽：按操作数位置绑定位域名（第 i 个操作数 → bitfields[i]）。
    /// 操作数少于该列表时，多余位域取 `fields` 固定值或隐式 0。
    #[serde(skip)]
    pub operand_fields: Option<Vec<String>>,
}

impl EncKeys {
    /// 逐键覆盖：`self`（指令级）优先，缺省取 `base`（form 预设）。
    pub fn over(&self, base: &EncKeys) -> EncKeys {
        macro_rules! pick {
            ($f:ident) => {
                self.$f.clone().or_else(|| base.$f.clone())
            };
        }
        EncKeys {
            modrm: pick!(modrm),
            modrm_fixed: pick!(modrm_fixed),
            rex: pick!(rex),
            vex: pick!(vex),
            evex: pick!(evex),
            prefix: pick!(prefix),
            opsize: pick!(opsize),
            rex_w: pick!(rex_w),
            opcode_reg: pick!(opcode_reg),
            imm: pick!(imm),
            escape: pick!(escape),
            opcode_field: pick!(opcode_field),
            operand_fields: pick!(operand_fields),
        }
    }
}

/// 编码形式预设（v21 W10：TOML 面是 `[form.<名>]`，**表头即形式名**）：具名的
/// [`EncKeys`]，指令用 `form = "名字"` 混入。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Form {
    /// 形式名（**内部载体**：由 `[form.<名>]` 的表头填；TOML 里不再写 `name`）。
    #[serde(skip)]
    pub name: String,
    /// **v21 W2 字段声明列表**：就地声明位域（类型/位区间/接口名/默认值），
    /// 取代 `opcode_field` + `operand_fields` + `[conventions.bitfields]` 三处往返。
    /// 见 [`crate::dsl::field_decl`]。
    #[serde(default)]
    pub fields: Option<Vec<FieldDecl>>,
    /// **v21 W4 段（stream）形态**：有序段 = 发射序，每段自带 `kind` 与自己的字节布局。
    ///
    /// 与设计文档的偏离（记入执行清单）：段用**内联表数组**而不是"`segments = [名字…]`
    /// + 命名子表"——`[form.<名>]` 是数组元素，子表路径在 TOML 里有二义性；顺序即发射序
    ///   也免去"名字列表 + 子表"两处重复。段是闭集，见 [`SegKind`]。
    ///
    /// 只降级 `kind = "stream"` 的 form；`bits`（缺省）路径不看它。
    #[serde(default)]
    pub segments: Option<Vec<SegmentDecl>>,
    /// **声明注释**（v21，2026-10-08；可选）：这条 form 预设的共享注释，`form = "…"`
    /// 的指令**继承**它（指令自己写了 `doc` 则覆盖）。插值与报错规则同
    /// [`Instruction::doc`]（见 [`crate::dsl::doc`]）。
    #[serde(default)]
    pub doc: Option<String>,
    /// 变长 ISA 的内部降级编码键（v23 起仅由 `segments` 降级回填，TOML 面不再接受平铺编码键）。
    #[serde(skip)]
    pub keys: EncKeys,
}

/// **v21 W4 段 kind 闭集**：这堆字节在指令流里扮演什么角色。
///
/// 枚举而不是自由串——写错由 serde 直接报 "unknown variant" 并列出闭集；
/// 每段用 W2 的同一套字段语法声明自己的字节布局（`fields`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegKind {
    /// 前缀字节 → 效果名（`opsize`/`lock`/`repe`/`repne`/`addr16`…）。
    Prefix,
    /// 通用条件前缀段（与 `prefix` 同构，用于非 x86/通用变长指令流声明）。
    PrefixIf,
    /// 转义字节（x86 的 `0x0F` 等）。
    Escape,
    /// 通用固定常量字节段（语义同 `escape`，用于任意变长 ISA 的固定前导/转义字节）。
    Const,
    /// REX 字节（W/R/X/B 位）。
    Rex,
    /// 通用操作数宽度声明段（v23 取代平铺 `opsize = ...`）。
    Opsize,
    /// 通用位域拼装段（定宽字节位域组合，字段并入 `form.fields`）。
    Bitfield,
    /// 操作码字节。
    Opcode,
    /// 操作码内联寄存器低 3 位（`+r` 形式）。
    OpcodeReg,
    /// ModRM 字节。
    Modrm,
    /// SIB 字节。
    Sib,
    /// 位移。
    Disp,
    /// 立即数。
    Imm,
    /// VEX 头。
    Vex,
    /// EVEX 头。
    Evex,
}

/// v21 W4：**指令流里的一段**（`segments = [{ kind = …, … }, …]`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SegmentDecl {
    pub kind: SegKind,
    /// 段内位域（W2 的同一套语法：`"w[7]"`）。
    #[serde(default)]
    pub fields: Option<Vec<FieldDecl>>,
    /// 固定字节/字节 → 效果名（`prefix`：`{ "0x66" = "opsize" }`；`escape`：`["0x0F"]`）。
    #[serde(default)]
    pub bytes: Option<SegmentBytes>,
    /// `opcode_reg`：操作码基值（`+r` 形式）。
    #[serde(default)]
    pub value: Option<u64>,
    /// `opsize` 段：操作数宽度推导策略（`"auto"` / `"max"` / 操作数名 / 固定位宽整数）。
    #[serde(default)]
    pub width: Option<Opsize>,
    /// `rex` 段：W 位模式（`"auto"` / `"always"` / `"field"`）。
    #[serde(default)]
    pub mode: Option<RexW>,
    /// `modrm` 段：显式 `reg` 字段映射（操作数名或固定扩展码整数）。
    #[serde(default)]
    pub reg: Option<ModrmReg>,
    /// `modrm` 段：显式 `rm` 字段映射（操作数名或 `"[mem]"`）。
    #[serde(default)]
    pub rm: Option<String>,
    /// `vex`/`evex` 段：头字段来源（与 `[forms].vex` 是**同一组键**，降级后原样搬过去）。
    #[serde(default)]
    pub map: Option<String>,
    #[serde(default)]
    pub pp: Option<String>,
    #[serde(default)]
    pub w: Option<String>,
    #[serde(default)]
    pub l: Option<String>,
    #[serde(default)]
    pub b: Option<String>,
    #[serde(default)]
    pub z: Option<String>,
    #[serde(default)]
    pub disp_scale: Option<String>,
}

impl SegmentDecl {
    /// `vex`/`evex` 段的头字段（降级到既有 [`VexSpec`]）。
    pub fn vex_spec(&self) -> VexSpec {
        VexSpec {
            map: self.map.clone(),
            pp: self.pp.clone(),
            w: self.w.clone(),
            l: self.l.clone(),
            b: self.b.clone(),
            z: self.z.clone(),
            disp_scale: self.disp_scale.clone(),
        }
    }

    /// 是否是"只有布局、没有语义键"的段（`sib`/`disp`：字节由编码器按内存操作数派生）。
    pub fn is_layout_only(&self) -> bool {
        matches!(self.kind, SegKind::Sib | SegKind::Disp)
    }
}

/// 段的字节声明：效果名字典（前缀）或裸字节列表（转义）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SegmentBytes {
    /// 字节 → 效果名（`{ "0x66" = "opsize" }`）。
    Effects(BTreeMap<String, String>),
    /// 裸字节（`["0x0F"]`）。
    Raw(Vec<String>),
}

/// ModRM 映射：哪个操作数进 `reg` 字段、哪个进 `rm` 字段。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModrmMap {
    /// `reg` 字段来源：操作数名，或固定扩展码（`/digit` 形式的整数）。
    /// 缺省 = 首个操作数（`ops[0]`）——多数指令 reg 字段就是 op0（S3 约定
    /// "数组序 = 编码序"，reg 恒在 op0）。
    #[serde(default)]
    pub reg: Option<ModrmReg>,
    /// `rm` 字段来源：操作数名；`"[名字]"` = 内存形式（mod≠11）。
    /// 缺省 = 最后操作数（2 操作数→op1、3 操作数 VEX/EVEX→op2）。
    #[serde(default)]
    pub rm: Option<String>,
}

impl ModrmMap {
    /// `rm` 是否内存形式，以及去掉方括号后的操作数名；`None` = 缺省（最后操作数，
    /// 非内存形式）。
    pub fn rm_operand(&self) -> (bool, Option<&str>) {
        match &self.rm {
            None => (false, None),
            Some(t) => {
                let t = t.trim();
                match t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
                    Some(inner) => (true, Some(inner.trim())),
                    None => (false, Some(t)),
                }
            }
        }
    }
}

/// `modrm.reg` 的两种来源。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ModrmReg {
    /// 固定扩展码（x86 的 `/0`..`/7`）——无操作数占用 reg 字段。
    Ext(u64),
    /// 操作数名。
    Op(String),
}

/// REX.W 位来源（x86-64）。
///
/// v14 前是自由字符串 + 手写 validate 分支；改枚举后未知值由 serde 直接报
/// "unknown variant" 并列出候选，且带 TOML 行号。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RexW {
    /// opsize == 64 位时置 1（多数算术/传送）。
    Auto,
    /// 取指令 `fields.w`（SSE/VEX 系：W 位是 opcode 的一部分）。
    Field,
    /// 恒置 1（`+r` 形式的 mov_imm64 / bswap）。
    Always,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Opsize {
    Slot(u16),
    Reg(u16),
    /// `opsize = "<操作数名>"`：取该命名操作数的寄存器宽度。
    ///
    /// 自解释形态，取代 `"s<N>"` 的位置引用——`opsize = "dst"` 一眼看出取的是
    /// 目的操作数。`collect_inst_infos` 里按 `ops` 声明序解析成 [`Opsize::Slot`]，
    /// 下游只见索引。
    Named(String),
    /// `opsize = "max"`：宽度 = 全部 Reg 操作数宽度的**最大值**。
    ///
    /// 用于两个源槽都不是"结果"的同宽指令（x86 CMP/TEST：`cmp r/m, r` 两操作数
    /// 必须同宽，没有目的槽可取）。IR 层允许混宽（`TypeId::upcast`：
    /// `icmp(PTR, I32)`），取任一单槽宽度都会按较窄者编码——32 位 CMP 只比低半，
    /// 高半非 0 的指针与 0 判等为真。取宽者 = upcast 结果宽度 = 正确比较宽度。
    ///
    /// 汇编文本路径不受影响：多类 GPR 槽的宽度一致性检查同样对 `max` 生效
    /// （`cmp RAX, EBX` 仍拒绝），只有 IR 降级产生的混宽组合走取宽语义。
    Max,
    /// `opsize = "out"`：取**唯一** `out`/`inout` 角色的 Reg 操作数宽度。
    ///
    /// 目的操作数是"这条指令作用于目的宽度"的自然缺省——取代 `"s0"` 的位置引用
    /// （`s0` 在 `*_RM_R` 家族恰好是**源**，得靠 5 条指令逐一覆盖 `"dst"`）。
    /// 0 个或多个 out 操作数 → 编译期报错（改 `"max"` 或显式操作数名）。
    /// `collect_inst_infos` 里按角色解析成 [`Opsize::Slot`]，下游只见索引。
    Out,
    /// `opsize = "auto"`：宽度 = **第一个 Reg 操作数**的宽度（v21 W4 / D4 #14）。
    ///
    /// 自解释形态，取代 `"s<N>"`：**共享 form** 上没法点名某个操作数（`ops` 在用的指令上
    /// 声明），而"由寄存器操作数驱动宽度"才是这些 form 的真实语义（内存操作数不携带宽度）。
    /// 没有 Reg 操作数 → 编译期报错（显式写名字或位宽）。
    /// `collect_inst_infos` 里解析成 [`Opsize::Slot`]，下游只见索引。
    Auto,
}

impl Default for Opsize {
    fn default() -> Self {
        Self::Slot(0)
    }
}

impl FromStr for Opsize {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "max" {
            return Ok(Self::Max);
        }
        if s == "out" {
            return Ok(Self::Out);
        }
        if s == "auto" {
            return Ok(Self::Auto);
        }
        // v21 W4 / D4 #14：`"s<N>"` 的位置写法**已删除** —— 它靠"第几个操作数"决定语义
        // （历史事故：`s0` 在 `*_RM_R` 家族恰好是**源**，把 64 位指针截成 32 位）。
        // 改用 `"out"`（唯一 out/inout 角色）、操作数名，或共享 form 上的 `"auto"`。
        if s.starts_with('s') && s.len() > 1 && s[1..].chars().all(|c| c.is_ascii_digit()) {
            return Err(format!(
                "opsize = \"{s}\" 的位置写法已删除（v21 W4）：改写成 \"out\"（取唯一 out/inout 角色）、\
                 该操作数的**名字**，或共享 form 上的 \"auto\"（第一个 Reg 操作数驱动宽度）"
            ));
        }
        // "s<N>" / "r<N>" 是位置/字节形态；其余非空字符串 = 命名操作数引用
        let digits = s.get(1..).unwrap_or("");
        let n: u16 = match digits.parse() {
            Ok(n) if !digits.is_empty() => n,
            _ => {
                return if s.is_empty() {
                    Err("opsize must not be empty".to_string())
                } else {
                    Ok(Self::Named(s.to_string()))
                };
            }
        };
        match s.chars().next() {
            // "r<字节>" 是 v14 及以前的写法（r8 = 8 字节 = 64 位），与
            // `[conventions]` 的位单位互相矛盾。v15 起固定宽度写**裸整数位宽**
            // （`opsize = 64`），这里保留读旧值的能力只为给出明确的迁移提示。
            Some('r') => Err(format!(
                "opsize = \"r{n}\" 是字节单位的旧写法，改写成位宽整数 opsize = {}",
                n as u32 * 8
            )),
            _ => Ok(Self::Named(s.to_string())),
        }
    }
}

impl Opsize {
    /// 裸整数 → 固定宽度（**位**；内部按字节存，与 `PhysReg::width()` 同单位）。
    fn from_bits(bits: u64) -> Result<Self, String> {
        if bits == 0 || !bits.is_multiple_of(8) {
            return Err(format!("opsize = {bits} 必须是 8 的正整数倍（位宽）"));
        }
        Ok(Self::Reg((bits / 8) as u16))
    }
}

impl Display for Opsize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Opsize::Slot(idx) => write!(f, "s{}", idx),
            // 序列化回位宽整数形态（往返一致）
            Opsize::Reg(bytes) => write!(f, "{}", *bytes as u32 * 8),
            Opsize::Named(n) => write!(f, "{n}"),
            Opsize::Max => write!(f, "max"),
            Opsize::Out => write!(f, "out"),
            Opsize::Auto => write!(f, "auto"),
        }
    }
}

impl Serialize for Opsize {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        // 固定宽度序列化为整数位宽（与 TOML 写法一致，往返无损）
        match self {
            Opsize::Reg(bytes) => serializer.serialize_u64(*bytes as u64 * 8),
            other => serializer.serialize_str(&other.to_string()),
        }
    }
}

struct OpsizeVisitor;

impl<'de> Visitor<'de> for OpsizeVisitor {
    type Value = Opsize;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        write!(
            formatter,
            r#"an opsize: bit width integer (16/32/64), "out", "auto" or "max""#
        )
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Self::Value::from_str(v).map_err(|e| E::custom(format!("invalid opsize: {}", e)))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Opsize::from_bits(v).map_err(|e| E::custom(format!("invalid opsize: {e}")))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        if v < 0 {
            return Err(E::custom("invalid opsize: 位宽不能为负"));
        }
        self.visit_u64(v as u64)
    }
}

impl<'de> Deserialize<'de> for Opsize {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_any(OpsizeVisitor)
    }
}

/// VEX 字段来源声明（迭代 4）。
///
/// map/pp/w/l 每个值为：数字（固定）或 `"field"`（取指令 `fields.vex_map`/
/// `vex_pp`/`vex_w`/`vex_l`，缺省 0）。vvvv 语义由操作数数量决定：
/// 3 操作数（VEX_RRV 类）→ vvvv = ~op2；2 操作数 → vvvv = 0x0F（无源）。
/// EVEX 复用本结构（`form.evex`），额外键 b（broadcast）与 disp_scale
/// （压缩位移缩放 N）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VexSpec {
    /// VEX.mmmmm 来源（数字或 "field"）。
    #[serde(default)]
    pub map: Option<String>,
    /// VEX.pp 来源。
    #[serde(default)]
    pub pp: Option<String>,
    /// VEX.W 来源。
    #[serde(default)]
    pub w: Option<String>,
    /// VEX.L 来源（EVEX：L'L 值 0/1/2 → 128/256/512 位）。
    #[serde(default)]
    pub l: Option<String>,
    /// EVEX 专用：broadcast 位（"0"/"1" 或 "field" → fields.evex_b）。
    #[serde(default)]
    pub b: Option<String>,
    /// EVEX 专用：零掩码位 z（"0"/"1" 或 "field" → fields.evex_z；P2 bit7）。
    #[serde(default)]
    pub z: Option<String>,
    /// EVEX 专用：压缩位移缩放 N（"1"/"2"/"4"/"8"/"16"/"32"/"64"；
    /// "field" → fields.evex_disp_scale；缺省 1 = 不缩放）。
    #[serde(default)]
    pub disp_scale: Option<String>,
}

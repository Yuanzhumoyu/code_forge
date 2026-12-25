//! `[conventions.*]`、条件码表、前缀扫描、位域与内存模板数据结构。
use super::*;

// ─────────────────────── [conventions.*] ───────────────────────

/// ISA 约定。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Conventions {
    /// 命名位域（SLEIGH 风格），form/指令引用。
    #[serde(skip)]
    pub bitfields: BTreeMap<String, Bitfield>,
    /// ModRM 结构约定（x86 家族）。
    #[serde(default)]
    pub modrm: Option<ModrmConvention>,
    /// 条件码表：**键 = 本 ISA 汇编/反汇编可见的条件名**（`e`/`z`/`b`/…），
    /// 每条给出编码与它实现的 IR 条件（见 [`CondEntry`]）。
    ///
    /// 三种用途共用这一张表（不需要第二处声明）：
    ///
    /// 1. 汇编：`cond` 槽解析这些名字；
    /// 2. 反汇编：编码 → 该编码**字母序最小**的名字（渲染用）；
    /// 3. lowering：`{cc}` 占位符 = 当前 IR 条件 → 本 ISA 编码，按 `ir` 字段查表。
    ///
    /// 缺省（未声明）= 该 ISA 不能用 `cond` 槽、也不能在 lowering 里用 `{cc}`
    /// （**不再回退 x86 的 16 项表**；真的用到就报错）。
    /// v21 W3b：由 [enum.<表名>]（带 ir 的那张）降级而来。
    #[serde(skip)]
    pub cond: Option<BTreeMap<String, CondEntry>>,
    /// **命名位集合表**（`kind = "bits"` 的槽用）：表名 → （名字 → 位）。
    ///
    /// 源文本里一个操作数由**若干名字拼接**而成（RISC-V `fence` 的 `iorw` = i|o|r|w），
    /// 编码取各位的**按位或**；解码按名字的**字典序**把位复现成名字串（确定性渲染，
    /// 与 `cond` 的"同码取字母序最小名"同一口径）。
    ///
    /// 表是**数据**：DSL 不认识任何具体名字（i/o/r/w 只是某份谱里的一行）。
    /// v21 W3b：由 [enum.<表名>] kind = "bits" 降级而来。
    #[serde(skip)]
    pub bitsets: Option<BTreeMap<String, BTreeMap<String, u64>>>,
    /// **命名立即数表**（`kind = "imm"` + `names` 的槽用）：表名 → （名字 → 值）。
    ///
    /// 与 [`Self::bitsets`] 的分工：位集合是"**若干名字的拼接**、编码取按位或"（`iorw`），
    /// 本表是"**一个名字 = 一个值**"（RISC-V 的 CSR 名 `mstatus` = 0x300、浮点舍入模式
    /// `rtz` = 1）。源文本写表里的名字或普通字面量都行；渲染时值在表里就写名字
    /// （**同值多名取字典序最小者**，与 `cond` 的口径一致），保证 `disassemble → assemble`
    /// 闭合。
    ///
    /// 表是**数据**：DSL 不认识任何具体名字（`mstatus`/`rtz` 只是某份谱里的一行）。
    /// v21 W3b：由 [enum.<表名>]（值表）降级而来。
    #[serde(skip)]
    pub imm_names: Option<BTreeMap<String, BTreeMap<String, i64>>>,
    /// 变长解码前缀扫描表：条目 = 单字节或范围 + 效果集
    /// 尺寸、选择标记和寄存器扩展来自声明，缺省为空。
    #[serde(default)]
    pub prefix_scan: Option<Vec<PrefixScanEntry>>,
    /// 内存操作数文本模板（v16；v20 V10 起为**列表**）：
    /// `{base}`/`{index}`/`{scale}`/`{disp}`/`{size}` 占位符 + 字面标点。
    /// 第 0 条 = 反汇编渲染形态，其余是解析专用备选（按序尝试）。缺省 =
    /// 单条 `"[{base}+{index}*{scale}+{disp}]"`（x86 现行为）。
    #[serde(default)]
    pub mem: Option<MemTemplate>,
    /// **立即数修饰函数**（v20 V10；v21 W7 起 TOML 面是 `[asm.immfn.<名>]`）：谱自己声明的
    /// 表达式修饰，例 `%hi(x)`、`:lower16:x`、`hi(x)`。DSL 不认识任何具体修饰名——文本形态与
    /// 值语义全在这张表里（见 [`ImmFnDef`]）。缺省 = 没有任何修饰。
    ///
    /// **内部载体**：只由 [`AsmSection`] 降级时写入（表头 → `name`），旧键
    /// `[asm.immfn.<名>]` 已被拒。
    #[serde(default, skip)]
    pub imm_fn: Option<Vec<ImmFnDef>>,
}

/// 立即数**修饰函数**：汇编期表达式里的一种"包裹写法"
/// （`[asm.immfn.<名>]`）。
///
/// 一个修饰 = 两行数据（v21 W7 起 `text` 可为**多拼写** `texts` 列表）：
///
/// ```toml
/// [asm.immfn.<名>]
/// name = "hi"                  # 名字（诊断/文档用；不参与文本匹配）
/// text = "%hi({0})"            # 源文本形态：`{0}` 处是内层表达式
/// expr = "({0} + 0x800) >> 12" # 值语义：`{0}` 处是内层表达式的**值**
///
/// [asm.immfn.<名>]
/// name = "abs_g0"
/// texts = ["#:abs_g0:{0}", ":abs_g0:{0}"]  # 同一语义的多种写法（如带/不带 `#`）
/// expr = "{0}"
/// ```
///
/// `text` 与 `texts` **只能给一个**；`texts` 的非空列表 = 多条**等价**写法
/// （共同一个 `expr`、共同一个名字 ⇒ 值语义与诊断名唯一）。
///
/// 刻意**不带任何 ISA 知识**：GAS/RISC-V 的 `%hi`/`%lo`、GAS/ARM 的 `:lower16:`、
/// MIPS 的 `hi(x)` 都只是各自谱里的两行；`text` 允许前缀/后缀/两侧都有字面，
/// `expr` 用**既有表达式语言**求值（可含任意算术，也可再用别的修饰）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImmFnDef {
    /// 名字（唯一的诊断名；不参与文本匹配）。
    pub name: String,
    /// 源文本形态：`{0}` = 内层表达式的位置（其余是照原样匹配的字面 token）。
    #[serde(default)]
    pub text: Option<String>,
    /// **多拼写**（v21 W7）：同一语义的若干等价写法（与 `text` 互斥）。
    #[serde(default)]
    pub texts: Option<Vec<String>>,
    /// 值语义：`{0}` = 内层表达式的值，按既有表达式语言求值。
    pub expr: String,
}

impl ImmFnDef {
    /// 全部**等价写法**（`texts` 优先；都没有 ⇒ 空表，由校验报错）。
    pub fn all_texts(&self) -> Vec<&str> {
        match (&self.texts, &self.text) {
            (Some(v), _) => v.iter().map(|s| s.as_str()).collect(),
            (None, Some(t)) => vec![t.as_str()],
            (None, None) => Vec::new(),
        }
    }
}

/// 内存操作数文本模板（v16/S9；v20 V10 起为**列表**）：组件占位符序列，同时派生
/// 汇编解析器与反汇编渲染器（见 `codegen::mem` 模块文档）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemTemplate {
    /// 模板列表。**第 0 条用于反汇编渲染**（渲染必须唯一）；解析按列表序逐条尝试，
    /// 第一条整条走通的赢。真实汇编里同一操作数的几种合法写法（`[base+disp]` 与
    /// `disp[base]`）各写一条，不必塞进同一条模板。
    pub templates: Vec<String>,
    /// `{size}` 组件接受的关键字（如 `"qword ptr"`），大小写按 `[meta].mnemonic_case`。
    /// 解析时吃掉一个（缺席不算错）；**值不进 `MemRef`**——操作数宽度由槽/`opsize`
    /// 决定，尺寸前缀只是给人读的冗余提示，渲染时输出空串。
    ///
    /// **只由 `[operand.<mem>].size_words` 写入**（v21 W7）：TOML 里不再接受
    /// `[conventions.mem].size_keywords` 这个旧键——`operand_decl` 降级时填进来。
    #[serde(default, skip)]
    pub size_keywords: Vec<String>,
}

/// IR 整数条件的规范名（与 `forge_ir::INTCC_NAMES` / `IntCC::mnemonic()` 一一对应）。
///
/// 这是**宿主契约**、不是 ISA 数据：`[enum.cond]` 的 `ir` 字段用它作键空间。
/// forge-dsl 是 proc-macro crate（不依赖 forge-ir），故在此复述一份；两边的
/// 一致性由 x86 编译期校验 + 三架构 JIT 矩阵的比较用例端到端守着（若名字漂移，
/// 该 ISA 的 `{cc}` 会退化成 0 = 溢出条件，矩阵立刻红）。
pub const IR_INT_COND_NAMES: [&str; 10] = [
    "eq", "ne", "slt", "sle", "sgt", "sge", "ult", "ule", "ugt", "uge",
];

/// IR 的 16 个浮点比较谓词助记符（与 `FloatCC::mnemonic()` 同名；v21 W6+ 丙）。
///
/// 整数条件与浮点谓词是**两类固定的表**（不是任意命名）：条件槽的**银行**由它用的
/// 表决定——整数表 ⇒ 生成物字段类型 `IntCC`，浮点表 ⇒ `FloatCC`。
/// `ugt`/`uge`/`ult`/`ule` 两个枚举同名 ⇒ **不参与**银行判定（只按各自独有的名字判）。
pub const IR_FLOAT_COND_NAMES: [&str; 16] = [
    "ord", "uno", "oeq", "one", "olt", "ole", "ogt", "oge", "false", "true", "ueq", "ugt", "uge",
    "ult", "ule", "une",
];

/// **标志位条件**的规范助记符表（v21 W6+ 甲 ✗）——**这是 DSL 自己的词汇，不在 IR 里** ✗。
///
/// 为什么不属于 IR ✗：`IntCC`/`FloatCC` 是**值的比较谓词**（`a < b` 这类 ✗），而
/// 溢出/进位/符号/奇偶是**算术把标志位写成了什么** ✗ —— 两者语义差得远 ✗，而且 **IR 层
/// 根本用不到标志条件** ✗（它不产生"读 OF"这类操作 ✗）。所以标志条件由 **DSL 生成** ✗：
/// 谱里的标志位表用 `ir = "…"` 指到这里的名字 ✗，生成物里得到一个**本 ISA 自己的**
/// `FlagCC` 枚举（`forge_ir::FlagCC` **不存在** ✗）。
///
/// 变体名 = 助记符 = 谱里 `ir` 写的东西 ✗；`al`/`nv`（恒真/恒假 ✗）是条件码空间里的
/// **退化成员** ✗ —— A64 的 16 个条件各占一个码 ✗，所以也要能表达 ✗。
pub const FLAG_COND_NAMES: [&str; 10] = ["o", "no", "c", "nc", "s", "ns", "p", "np", "al", "nv"];

/// 条件码表的**银行**（v21 W6+）——固定三类，不用字符串键。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CondBank {
    /// 整数条件（`eq`/`slt`/…）⇒ 生成物字段类型 `IntCC`。
    #[default]
    Int,
    /// 浮点谓词（`oeq`/`uno`/…）⇒ 生成物字段类型 `FloatCC`。
    Float,
    /// **标志位条件**（`o`/`no`/`c`/`nc`/`s`/`ns`/`p`/`np`；v21 W6+ 甲）⇒ 字段类型 `FlagCC`。
    Flag,
}

impl CondBank {
    /// 诊断里用的名字（= TOML 键里写的值）。
    pub fn label(self) -> &'static str {
        match self {
            CondBank::Int => "int",
            CondBank::Float => "float",
            CondBank::Flag => "flag",
        }
    }

    /// **按表内容判定银行**：只看三个枚举**各自独有**的 IR 助记符
    ///（`ugt`/`uge`/`ult`/`ule` 在整数与浮点两边同名 ⇒ 不参与判定；标志位的 8 个名字
    /// 与另外两个枚举**都不重名** ⇒ 单独出现即定案）。
    pub fn detect(table: &BTreeMap<String, CondEntry>, name: &str) -> Result<Self, String> {
        let has = |ir: &str| {
            table
                .iter()
                .any(|(k, e)| e.ir_condition(k.as_str()) == Some(ir))
        };
        let int_only = IR_INT_COND_NAMES
            .iter()
            .any(|n| !IR_FLOAT_COND_NAMES.contains(n) && !FLAG_COND_NAMES.contains(n) && has(n));
        let fpr_only = IR_FLOAT_COND_NAMES
            .iter()
            .any(|n| !IR_INT_COND_NAMES.contains(n) && !FLAG_COND_NAMES.contains(n) && has(n));
        let flag_only = FLAG_COND_NAMES.iter().any(|n| has(n));
        let kinds = [int_only, fpr_only, flag_only]
            .iter()
            .filter(|x| **x)
            .count();
        match kinds {
            0 => {
                // 没有**定论**（空表、只有纯别名、或只出现两个枚举共有的助记符）⇒ 按约定名当
                // **整数**表：`[enum.cond]` 就是整数条件的约定名，而浮点/标志位表必然带独有名。
                Ok(CondBank::Int)
            }
            1 if int_only => Ok(CondBank::Int),
            1 if fpr_only => Ok(CondBank::Float),
            1 => Ok(CondBank::Flag),
            _ => Err(format!(
                "`[enum.{name}]` 同时含多类条件（整数 / 浮点谓词 / 标志位）——一张表只能一个银行，\
                 请拆开（如 `[enum.cond]` + `[enum.fcond]` + `[enum.flagcond]`）"
            )),
        }
    }
}

/// **三张条件码表**（v21 W6+）：每类最多一张，按银行取用。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CondTables {
    /// 整数条件表（约定名 `[enum.cond]`）。
    pub int: Option<BTreeMap<String, CondEntry>>,
    /// 浮点谓词表（如 `[enum.fcond]`）。
    pub float: Option<BTreeMap<String, CondEntry>>,
    /// **标志位条件表**（如 `[enum.flagcond]`；v21 W6+ 甲）。
    pub flag: Option<BTreeMap<String, CondEntry>>,
}

impl CondTables {
    /// 取某银行那张表。
    pub fn get(&self, bank: CondBank) -> Option<&BTreeMap<String, CondEntry>> {
        match bank {
            CondBank::Int => self.int.as_ref(),
            CondBank::Float => self.float.as_ref(),
            CondBank::Flag => self.flag.as_ref(),
        }
    }

    /// 放进某银行（返回**旧的**那张，非空 = 同类重复 ⇒ 调用方报错）。
    pub fn set(
        &mut self,
        bank: CondBank,
        t: BTreeMap<String, CondEntry>,
    ) -> Option<BTreeMap<String, CondEntry>> {
        match bank {
            CondBank::Int => self.int.replace(t),
            CondBank::Float => self.float.replace(t),
            CondBank::Flag => self.flag.replace(t),
        }
    }
}

/// 条件码表的一条：本 ISA 的条件名 → 编码（+ 它实现哪个 IR 条件）。
///
/// 允许两种写法（同一张表，值的长短写法）：
///
/// ```toml
/// [enum.cond]
/// eq  = 4                              # 简写 = { code = 4 }；`ir` 取键名
/// e   = { code = 4, ir = "eq" }        # 全写：汇编名 `e` 实现 IR 条件 `eq`
/// z   = { code = 4 }                   # 纯汇编别名（不映射 IR 条件）
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CondEntry {
    /// 本 ISA 的编码（进 `cond` 槽 / opcode 低 4 位）——**0..=15**（4 位字段）。
    pub code: u64,
    /// 该名对应的 IR 整数条件（[`IR_INT_COND_NAMES`] 之一）。
    ///
    /// 缺省 = 键名本身（键名恰是 IR 条件名时，如 `eq = 4`）；`ir = ""` 显式声明
    /// "纯汇编别名，不映射 IR 条件"。
    #[serde(default)]
    pub ir: Option<String>,
}

impl CondEntry {
    /// 该条目映射的 IR 条件名：显式 `ir`，或键名恰为规范名时的键名；纯别名 → `None`。
    pub fn ir_condition<'a>(&'a self, key: &'a str) -> Option<&'a str> {
        match self.ir.as_deref() {
            Some("") => None,
            Some(x) => Some(x),
            None if IR_INT_COND_NAMES.contains(&key) => Some(key),
            None => None,
        }
    }
}

/// `[enum.cond]` 的值：整数简写或 [`CondEntry`]（`untagged`）。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum CondEntryOrCode {
    Code(u64),
    Entry(CondEntry),
}

impl From<CondEntryOrCode> for CondEntry {
    fn from(v: CondEntryOrCode) -> Self {
        match v {
            CondEntryOrCode::Code(code) => CondEntry { code, ir: None },
            CondEntryOrCode::Entry(e) => e,
        }
    }
}

impl IsaModel {
    /// `[enum.cond]` 的"IR 条件 → 本 ISA 编码"有序表（按 [`IR_INT_COND_NAMES`]
    /// 的规范顺序，只含已映射的条件）。
    ///
    /// lowering 的 `{cc}` 占位符按这个顺序发 match 臂；校验器用"是否覆盖全部 10 个"
    /// 决定一个用到 `{cc}` 的 ISA 是否可以编译。
    /// 某银行的「IR 条件 → 机器码」有序表（按 IR 条件名序；纯别名不出现）。
    ///
    /// 短形式（`eq = 4`）的 `ir` 缺省为**键名本身** ⇒ 用 [`CondEntry::ir_condition`] 判。
    pub fn cond_ir_codes_of(&self, bank: CondBank) -> Vec<(&'static str, u64)> {
        let Some(table) = self.cond_tables.get(bank) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for ir in IR_INT_COND_NAMES
            .iter()
            .chain(IR_FLOAT_COND_NAMES.iter())
            .chain(FLAG_COND_NAMES.iter())
        {
            if let Some((_, e)) = table
                .iter()
                .find(|(k, e)| e.ir_condition(k.as_str()) == Some(*ir))
            {
                out.push((*ir, e.code));
            }
        }
        out
    }

    /// **整数**条件表的「IR 条件 → 机器码」（=`cond_ir_codes_of(CondBank::Int)`）。
    ///
    /// lower 的 `{cc}` 占位符按这个顺序发 match 臂；校验器用"是否覆盖全部 10 个"
    /// 决定一个用到 `{cc}` 的 ISA 是否可以编译。
    pub fn cond_ir_codes(&self) -> Vec<(&'static str, u64)> {
        self.cond_ir_codes_of(CondBank::Int)
    }
}

/// `[conventions.prefix_scan].effects` 的**效果**（谱里写成字符串，模型里是枚举）。
///
/// 为什么是枚举而不是 `Vec<String>`：效果是**闭集**，而"效果名"在生成器、校验器、
/// 模型查询里各比一次字符串——三处硬编码的名字集一旦不同步就是静默漏派发。枚举把
/// 取值域钉在类型上，穷尽匹配由编译器兜底。
///
/// **带值变体**表示"同一个效果、参数不同"的那一族（不是两个效果）：
/// `addr32`/`addr16` 都是"地址尺寸覆盖"，只有位宽不同 ⇒ [`PrefixEffect::AddrSize`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefixEffect {
    /// 操作数尺寸覆盖，位宽由声明给出；发射和解码共享这个值。
    Opsize(u16),
    /// 指令选择标记。具体含义由指令前缀声明表达，不在核心枚举助记符。
    Marker,
    /// 地址尺寸覆盖（x86 `0x67`）：地址改按该**位宽**解（32 或 16）。
    /// 值 = 位宽（与谱里的名字 `addr32`/`addr16` 同一口径；模型内部用**字节**，
    /// 两者在 [`IsaModel::addr_size_override`] 一处换算）。
    AddrSize(u16),
    /// REX 载荷：3 位扩展 + W；标识高位由条目的对齐范围决定。
    Rex,
    /// APX 的 REX2（`0xD5` + 1 字节 payload）：**吃两个字节**，5 位寄存器字段
    /// （R4/X4/B4）+ `M0` 映射位（取代 `0F` 字节）。
    Rex2,
}

impl PrefixEffect {
    /// 诊断与文档的语法摘要；带参数效果由 FromStr 解析，不把样例当作合法值穷举。
    pub const NAMES: [&'static str; 5] = ["opsize<bits>", "marker", "addr<bits>", "rex", "rex2"];

    /// 谱里的写法（`AddrSize(n)` ⇒ `addr<n>`，与解析同一套拼法）。
    pub fn name(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Opsize(bits) => format!("opsize{bits}").into(),
            Self::Marker => "marker".into(),
            Self::AddrSize(bits) => format!("addr{bits}").into(),
            Self::Rex => "rex".into(),
            Self::Rex2 => "rex2".into(),
        }
    }

    /// 这条效果**多吃几个字节**（除前缀字节本身）：只有 REX2 吃 1 个（它的 payload）。
    pub fn extra_bytes(self) -> usize {
        usize::from(self == Self::Rex2)
    }
}

impl FromStr for PrefixEffect {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(digits) = s.strip_prefix("opsize")
            && let Ok(bits) = digits.parse::<u16>()
        {
            if bits == 0 || bits % 8 != 0 {
                return Err(format!("invalid effect '{s}': 操作数位宽要是 8 的正整数倍"));
            }
            return Ok(Self::Opsize(bits));
        }
        // `addr<位宽>` 是**一支**效果（不是枚举里再加变体）：解析按"前缀 + 位宽"，
        // 位宽必须是 8 的整数倍（下面 `addr_size_override` 要把位换算成字节）；
        // 位宽有没有对应的寄存器组，由模型那边查组时 fail-closed。
        if let Some(digits) = s.strip_prefix("addr")
            && let Ok(bits) = digits.parse::<u16>()
        {
            if bits == 0 || bits % 8 != 0 {
                return Err(format!(
                    "invalid effect '{s}': 地址尺寸覆盖的位宽要是 8 的正整数倍"
                ));
            }
            return Ok(Self::AddrSize(bits));
        }
        match s {
            "marker" => Ok(Self::Marker),
            "rex" => Ok(Self::Rex),
            "rex2" => Ok(Self::Rex2),
            other => Err(format!(
                "unknown effect '{other}'（可选：{}）",
                Self::NAMES.join("/")
            )),
        }
    }
}

impl TryFrom<&str> for PrefixEffect {
    type Error = String;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl<'de> Deserialize<'de> for PrefixEffect {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

impl Serialize for PrefixEffect {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.name())
    }
}

/// 前缀扫描条目：`byte`（单字节）与 `range`（如 "0x40..0x4F"）二选一。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrefixScanEntry {
    #[serde(default)]
    pub byte: Option<u64>,
    /// "0x40..0x4F" / "0x40..=0x4F"（闭区间）。
    #[serde(default)]
    pub range: Option<String>,
    /// 效果（见 [`PrefixEffect`]）。
    pub effects: Vec<PrefixEffect>,
}

/// 命名位域：定宽 ISA 的编码单元。
///
/// 二选一（校验强制）：
/// - 单一位段：`{ offset, width }`；
/// - 散布位段：`{ pieces = [ { offset, width, shift }, ... ] }` —— 立即数分段
///   放置（S/U/B/J 型）。编码：`word |= ((value >> shift) & mask) << offset`；
///   解码：`value |= ((word >> offset) & mask) << shift`（可逆）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bitfield {
    #[serde(default)]
    pub offset: Option<u32>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub pieces: Option<Vec<BitfieldPiece>>,
}

/// 散布位段的一块：`value >> shift` 取 `width` 位，放置于 `offset`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BitfieldPiece {
    pub offset: u32,
    pub width: u32,
    /// 放置前的右移（缺省 0）。
    #[serde(default)]
    pub shift: u32,
}

/// ModRM 约定（表存在即启用）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModrmConvention {
    /// 持有 ModRM.reg（3 位）的位域名（定宽 ISA）。
    #[serde(default)]
    pub reg_field: Option<String>,
    /// 持有 ModRM.rm（3 位，+REX.X 扩展第 4 位）的位域名（定宽 ISA）。
    #[serde(default)]
    pub rm_field: Option<String>,
    /// 必须强制带位移的 base 寄存器号（mod=00+rm=101 是 RIP-relative，
    /// 无法表达 [base]；x86 = [5, 13]）。
    #[serde(default)]
    pub force_disp_base: Vec<u8>,
}

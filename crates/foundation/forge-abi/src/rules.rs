//! [`AbiRules`] — **约定本身**（平台无关的规则，可序列化成 TOML）。
//!
//! 每条字段都对应"某个真实约定里的一个事实"，而不是"某个 ISA 的实现细节"：
//! 规则里只出现**抽象的池名**（`int`/`float`/`vector`/`sret`…），具体寄存器由
//! [`crate::binding::AbiBinding`] 绑定。这样同一份 `win64` 规则可以被任何"寄存器编号
//! 与 Windows x64 一致"的 ISA 复用，而 ISA 换了名字/编号只改绑定。

use serde::{Deserialize, Serialize};

use crate::error::AbiError;

mod declaration;
pub use declaration::{AbiRulesDecl, OptionalRule};

// v23 M2：这两个枚举既是 `AbiRules` 的字段类型、也是 `AbiPlan` 的字段类型，因此定义在
// leaf crate `forge-abi-model` 里（产物 crate 不能反过来依赖规则加载层——那会把 toml
// 拖进运行时）。这里只做再导出，`forge_abi::PositionRule` / `forge_abi::CalleePop` 照旧。
pub use forge_abi_model::rules_pod::{
    CalleePop, PositionRule, SlotPlacement, VaArgAlign, VaArgPassing,
};

/// 同质向量聚合的几何由约定声明。列表中的单位是目标对象字节，不是寄存器个数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VectorAggregatePred {
    pub max_members: u32,
    pub member_bytes: Vec<u32>,
}

/// 类型形状谓词（分类规则的 `when`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct TyPred {
    /// 族：`int`/`ptr`/`float`/`vector`/`aggregate`/`other`/`scalar`（= 非聚合非向量）。
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub size_le: Option<u32>,
    #[serde(default)]
    pub size_gt: Option<u32>,
    /// 非空、且不能按单个幂二宽度整数承载的对象；上限由约定给出，不取宿主字长。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_non_word: Option<u32>,
    /// 对象 ABI 对齐大于该字节数；用于区分普通多槽值与必须对齐成组的值。
    /// 与自然字段对齐独立，例如前端可声明过对齐对象。
    #[serde(default)]
    pub align_gt: Option<u32>,
    /// 命中无填充的同质浮点聚合（HFA）且成员数 ≤ 该值；向量 HVA 不由此谓词表达。
    #[serde(default)]
    pub hfa_max: Option<u32>,
    /// 同宽叶向量的稠密聚合；不要求 lane 类型相同，不扩大 HFA 或 RISC-V 浮点展开。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homogeneous_vectors: Option<VectorAggregatePred>,
    /// 同宽浮点叶字段的数量上限，允许填充（RISC-V 字段展开，不是 AAPCS64 HFA）。
    #[serde(default)]
    pub float_members_max: Option<u32>,
    /// 展平后的非零叶字段按对象偏移逐项匹配；数量必须相等，允许字段间填充。
    /// 字段类型、宽度和顺序由规则声明，不把“两个浮点字段”误限定为同一格式。
    #[serde(default)]
    pub fields: Option<Vec<TyPred>>,
}

impl TyPred {
    /// 字段谓词匹配的是已经展平的叶字段，不能再嵌套字段模式或使用未知族名。
    fn validate_fields(&self) -> Result<(), String> {
        if let Some(v) = &self.homogeneous_vectors {
            if self.kind.as_deref().is_some_and(|k| k != "aggregate")
                || v.max_members == 0
                || v.member_bytes.is_empty()
                || !crate::TyView::valid_vector_widths(&v.member_bytes)
            {
                return Err(
                    "when.homogeneous_vectors 要求聚合、非零成员上限与不同的有效对象字节数".into(),
                );
            }
        }
        let Some(fields) = &self.fields else {
            return Ok(());
        };
        if fields.is_empty() {
            return Err("when.fields 不能是空表".into());
        }
        for field in fields {
            if field.fields.is_some() || field.homogeneous_vectors.is_some() {
                return Err("when.fields 只匹配展平叶字段，不接受嵌套 fields".into());
            }
            if field.kind.as_deref().is_some_and(|kind| {
                !matches!(
                    kind,
                    "int" | "ptr" | "float" | "vector" | "other" | "scalar"
                )
            }) {
                return Err("when.fields 包含无效叶字段族名".into());
            }
        }
        Ok(())
    }

    /// 谓词是否命中该类型视图。
    pub fn matches(&self, ty: &crate::ty::TyView) -> bool {
        if let Some(k) = &self.kind {
            let ok = match k.as_str() {
                "int" => ty.is_int_like(),
                "ptr" => matches!(ty.kind, crate::ty::TyKind::Ptr),
                "float" => ty.is_float(),
                "vector" => ty.is_vector(),
                "aggregate" => ty.is_aggregate(),
                "other" => matches!(ty.kind, crate::ty::TyKind::Other),
                "scalar" => !ty.is_aggregate() && !ty.is_vector(),
                _ => false, // 未知族名恒不命中（规则自洽性由 `validate` 报出）
            };
            if !ok {
                return false;
            }
        }
        if let Some(n) = self.size_le
            && ty.size > n
        {
            return false;
        }
        if let Some(n) = self.size_gt
            && ty.size <= n
        {
            return false;
        }
        if let Some(max_bytes) = self.size_non_word
            && !(VaArgPassing::IndirectNonWord { max_bytes }).is_indirect(u64::from(ty.size))
        {
            return false;
        }
        if let Some(n) = self.hfa_max
            && ty.homogeneous_float_agg(n).is_none()
        {
            return false;
        }
        if let Some(v) = &self.homogeneous_vectors
            && ty
                .homogeneous_vector_agg(v.max_members, &v.member_bytes)
                .is_none()
        {
            return false;
        }
        if self.align_gt.is_some_and(|align| ty.align <= align) {
            return false;
        }
        if let Some(n) = self.float_members_max
            && ty.homogeneous_float_members(n).is_none()
        {
            return false;
        }
        if let Some(patterns) = &self.fields {
            if !ty.is_aggregate() {
                return false;
            }
            let Some(fields) = ty.scalar_fields() else {
                return false;
            };
            if patterns.len() != fields.len()
                || !patterns
                    .iter()
                    .zip(fields)
                    .all(|(pattern, field)| pattern.matches(&field.ty))
            {
                return false;
            }
        }
        true
    }
}

/// 间接传递的落点。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndirectVia {
    /// 调用方在**自己的栈上**做副本并传指针（如 Win64 不能用单个整数槽直接传递的非空聚合、
    /// AAPCS64 的 >16B 聚合、RISC-V 的 >2×XLEN 聚合）；byval 标记本身不选择此动作。
    /// 仅参数方向可用；副本地址再次以真实目标指针分类，不固定使用整数池。
    CallerStackCopy,
    /// 走"隐藏的间接结果指针"（LLVM `sret`）：指针占一个 hidden 槽
    /// （x86 RCX / AAPCS64 x8 / riscv a0）。
    /// 仅返回方向可用；显式结果地址参数使用 sret 属性，不复用此分类动作。
    HiddenSret,
}

/// 连续槽的个数：**定数**或**由类型决定**。
///
/// 定数不够用：HFA/AAPCS64 的 `{f32}` 占 1 个浮点槽、`{f32,f32,f32,f32}` 占 4 个——
/// 写死 `slots = 4` 会让单成员 HFA 白白吃掉 4 个寄存器（并把后面的参数挤到栈上），
/// 写死 `2` 更错。`slots = "hfa"` 取浮点成员数；`slots = "register"` 按绑定的
/// 寄存器容量向上取整。后者与指针、栈槽或宿主 usize 的位宽均无关。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SlotsSpec {
    Fixed(u32),
    /// `"hfa"` / `"float_members"`（各自布局条件下的浮点成员数），
    /// `"field_count"`（非空聚合的已知叶字段数），或 `"register"`（按寄存器容量取数）。
    Named(String),
}

impl Default for SlotsSpec {
    fn default() -> Self {
        SlotsSpec::Fixed(1)
    }
}

impl SlotsSpec {
    /// 在给定类型上求槽数。槽宽由引擎核对整池后传入，不从类型对齐推导。
    /// HFA 的逻辑成员宽度不等于物理浮点寄存器宽度，不使用 register_bytes。
    pub fn resolve(&self, ty: &crate::ty::TyView, register_bytes: Option<u32>) -> Option<u32> {
        match self {
            SlotsSpec::Fixed(n) => Some(*n),
            SlotsSpec::Named(name) if name == "hfa" => ty.homogeneous_float_agg(u32::MAX),
            SlotsSpec::Named(name) if name == "float_members" => {
                ty.homogeneous_float_members(u32::MAX)
            }
            // 字段数不依赖池宽；与 when 的几何约束及 mapping 的对象片段分别声明。
            SlotsSpec::Named(name) if name == "field_count" && ty.is_aggregate() => {
                u32::try_from(ty.scalar_fields()?.len())
                    .ok()
                    .filter(|&n| n != 0)
            }
            SlotsSpec::Named(name) if name == "register" => {
                let bytes = register_bytes.filter(|bytes| *bytes > 0)?;
                Some(ty.size.div_ceil(bytes))
            }
            SlotsSpec::Named(_) => None,
        }
    }

    /// 具名取数规则的合法名字（`validate` 用；写错就报错，不做静默兜底）。
    pub const NAMES: &'static [&'static str] = &["hfa", "float_members", "field_count", "register"];
}

/// 整组寄存器无法容纳一个参数时的状态迁移与栈回退策略。
/// 这是约定事实：SysV 保留剩余槽，AAPCS64 关闭该类后续参数的寄存器路径。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PoolExhaustion {
    #[default]
    Preserve,
    Exhaust,
    /// 逐槽传递 chunks 映射的整数或聚合对象，允许前缀用完剩余寄存器。
    /// stack_align 只约束拆分后的栈尾；整对象落栈仍使用原始对象对齐。
    /// 尾部对齐是约定数据，与对象自然对齐、目标指针宽度均无必然关系。
    Split {
        stack_align: u32,
    },
}

/// 连续寄存器组的起始槽对齐；单位是池中的位置，不是物理号或栈字节。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SlotAlignment {
    #[default]
    None,
    /// 显式池位置对齐；用于规则已通过对象对齐条件选中的成组传递。
    Slots(u32),
    /// ceil(自然对齐 / 寄存器容量)，至多 max_slots 个槽。
    /// AAPCS64 使用上限 2；32 位目标的双字对象同样可以表达偶数槽起始。
    Natural { max_slots: u32 },
}

impl SlotAlignment {
    fn valid(self) -> bool {
        match self {
            Self::None => true,
            Self::Slots(slots) => slots.is_power_of_two(),
            Self::Natural { max_slots } => max_slots.is_power_of_two(),
        }
    }
}

/// 对象如何成为传递值；物理寄存器文件不参与选择此策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ObjectMapping {
    /// 聚合与多槽整数按完整字节分段，以精确寄存器位宽的整数载体传递。
    /// 单槽标量保留源类型及其扩展语义，不因落入别的文件而变成向量。
    #[default]
    Chunks,
    /// 聚合的每个非零叶字段占一槽；保留权威偏移和字段类型，跳过填充。
    /// 槽数仍独立声明；HFA/float_members 的取数条件不隐含对象映射。
    Fields,
    /// 整个对象以等宽位模式向量交付，例如 Win64 的 128 位整数返回。
    /// 这是调用约定的表示要求，不是 FPR/VEC/KReg 名称的推论。
    Vector,
}

/// 分类动作。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ClassAction {
    /// 直接从某个池取 `slots` 个**连续**槽（`slots` 缺省 1）。
    Direct {
        pool: String,
        #[serde(default = "one")]
        slots: SlotsSpec,
        #[serde(default)]
        mapping: ObjectMapping,
        /// 参数回退到栈后的池状态；返回值没有栈回退，槽不足仍报错。
        #[serde(default)]
        on_exhaustion: PoolExhaustion,
        /// 取槽前按目标对象的自然对齐调整游标；与耗尽策略独立。
        #[serde(default)]
        start_align: SlotAlignment,
    },
    /// 两个池各取一槽；对象按 mapping 描述，池名不决定字段种类。
    Pair {
        lo: String,
        hi: String,
        #[serde(default)]
        mapping: ObjectMapping,
    },
    /// AMD64 psABI 的 eightbyte 分类策略；池名仍由约定绑定提供。
    /// 八字节是该策略的分组单位，不是目标指针宽度或通用寄存器宽度。
    Eightbyte {
        int_pool: String,
        float_pool: String,
    },
    /// 间接。
    Indirect { via: IndirectVia },
    /// 强制走栈（含对齐）。
    Stack {
        #[serde(default)]
        align: Option<u32>,
    },
    /// 不传递（例如返回值的 `Ignore`）。
    Ignore,
}

fn one() -> SlotsSpec {
    SlotsSpec::Fixed(1)
}

/// 一条分类规则：顺序即优先级，首条同时满足类型及可选资源条件的规则胜出。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassRule {
    pub when: TyPred,
    /// 仅匹配带 inreg 声明的值；普通规则只匹配未声明 inreg 的值。
    /// 含义由约定的动作明确描述，不统一解释为整数寄存器偏好。
    #[serde(default)]
    pub inreg: bool,
    /// 整个动作所需寄存器均可用才采用，否则继续下一条类型匹配规则。
    /// 探查不提交池游标，也不触发栈分配或耗尽策略；适用于直接／双池／eightbyte 动作。
    #[serde(default)]
    pub requires_registers: bool,
    /// TOML 键是 `do`（`do` 是 Rust 关键字 → 字段名 `do_` + 显式 rename；
    /// 漏了这行 TOML 里写 `do` 会报 "unknown field `do`, expected `do_`"，
    /// 曾把内置约定的解析整片打挂）。
    #[serde(rename = "do")]
    pub do_: ClassAction,
}

/// callee-saved 保存义务；规则只声明需要保留的资源，不选择保存指令。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct CalleeSavedRules {
    /// 有序池名列表（按保存顺序，池内按绑定顺序）。
    #[serde(default)]
    pub pools: Vec<String>,
    /// 帧指针也在保存之列（x86：RBP 由 prologue 保存，但**不算**"被调用者保存的通用寄存器"，
    /// 因此这里缺省 false，帧指针的保存由帧布局单独表达）。
    #[serde(default)]
    pub includes_fp: bool,
    /// 链接寄存器（ra/lr）也在保存之列（riscv/arm64：fp-inside 帧顶部保存）。
    #[serde(default)]
    pub includes_link: bool,
}

/// 变参签名的附加输入：源池的第 N 个落点复制到目标池的第 N 个槽。
/// 类型条件作用于原始参数，副本逐载体生成；物理文件、位宽及池名均不预设。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariadicCopy {
    pub from: String,
    pub to: String,
    /// 不写条件表示任何直接寄存器参数；间接地址不属于对象载体。
    #[serde(default)]
    pub when: TyPred,
    /// true 仅复制未命名实参，false 包括命名参数。
    #[serde(default)]
    pub unnamed: bool,
}

/// 隐藏槽规则（sret 指针 / context / 变参元信息）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct HiddenRules {
    /// 附加寄存器输入，不推进池游标；冲突或容量不足明确报错。
    #[serde(default)]
    pub variadic_copies: Vec<VariadicCopy>,
    /// 隐藏结果地址的有序规则。首条同时匹配指针布局和声明的规则决定落点；
    /// 空表或无匹配表示未声明该能力，不能回退到普通参数分类。
    #[serde(default)]
    pub sret: Vec<SretRule>,
    /// context/env 指针（Swift `self`、Go context 寄存器、闭包 env）。
    #[serde(default)]
    pub context_pool: Option<String>,
    #[serde(default)]
    pub context_slot: u32,
    /// 变参协议的附加输入。每项独立声明落点、逻辑载体及计算规则；不按 ISA 名解释。
    #[serde(default)]
    pub variadic: Vec<VariadicRule>,
    /// **`va_list` 的形状**（`None` = 该约定不支持变参）：预置名或显式表，见 [`VaListDecl`]。
    /// 形状本身（字段布局/保存区/取参规则）是**约定数据**，引擎只按数据算。
    #[serde(default)]
    pub va_list: Option<VaListDecl>,
}

/// 约定池中的固定位置。池通过绑定解析成目标视图；slot 不是物理寄存器编号。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoolSlot {
    pub pool: String,
    #[serde(default)]
    pub slot: u32,
}

/// 隐藏地址的分配时机；源位置使用该池现有游标，而非参数序号。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SretInput {
    /// 在普通参数分配前预留声明的位置。
    Fixed(PoolSlot),
    /// 显式地址在源参数位置落栈；隐式地址先于普通参数落栈，不占寄存器池。
    /// 对齐只能提高目标指针的自然对齐，大小始终取实际指针布局。
    Stack {
        #[serde(default)]
        align: Option<u32>,
    },
    /// 显式地址在其源参数位置分配，隐式地址作为概念前缀分配。
    SourceParameter {
        pool: String,
        #[serde(default)]
        start_align: SlotAlignment,
        #[serde(default)]
        on_exhaustion: PoolExhaustion,
        #[serde(default)]
        fallback: SretFallback,
    },
}

impl From<PoolSlot> for SretInput {
    fn from(location: PoolSlot) -> Self {
        Self::Fixed(location)
    }
}

/// 整个指针无法在源位置取槽后的落点；回送仍由 SretRule.echo 独立声明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SretFallback {
    /// 对齐只能提高目标指针的自然对齐，大小始终取实际指针布局。
    Stack {
        #[serde(default)]
        align: Option<u32>,
    },
    /// 到达源位置时才选择；已占用的物理别名会明确报错。
    Fixed(PoolSlot),
    Reject,
}

impl Default for SretFallback {
    fn default() -> Self {
        Self::Stack { align: None }
    }
}

/// 隐藏结果指针的传递策略；与结果对象分类及普通参数分类独立。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SretRule {
    /// 普通规则只匹配未标记的指针；inreg 必须由约定明确声明。
    #[serde(default)]
    pub inreg: bool,
    /// 条件作用于指针本身的布局，不是结果对象或物理寄存器的大小。
    #[serde(default)]
    pub when: TyPred,
    pub input: SretInput,
    /// 可选地址回送，不改变语言层返回类型，也不推进参数游标。
    #[serde(default)]
    pub echo: Option<PoolSlot>,
}

impl HiddenRules {
    pub(crate) fn sret_rule(
        &self,
        pointer: &crate::TyView,
        attrs: &crate::DeclAttrs,
    ) -> Option<&SretRule> {
        self.sret
            .iter()
            .find(|rule| rule.inreg == attrs.inreg && rule.when.matches(pointer))
    }
}

/// 目的使用绑定池的显式位置，逻辑宽度不取目标指针宽度或物理视图容量。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VariadicRule {
    pub pool: String,
    #[serde(default)]
    pub slot: u32,
    /// 逻辑载体显式声明，与目的物理文件、地址宽度和编码宽度独立。
    pub carrier: crate::Carrier,
    pub value: VariadicSource,
}

/// 值源是 ABI 语义，寄存器统计按绑定池顺序及物理存储身份，不按类别或编码编号。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VariadicSource {
    Constant {
        /// 非空的低有效字节序列；高位不足时零扩展，超出载体容量则拒绝。
        bytes: Vec<u8>,
    },
    /// 实际使用的池槽数量；池内重叠的宽窄视图会造成位置歧义，必须拒绝。
    RegisterCount { pool: String },
    /// 最后一个使用的池位置加一，包含跳过的位置；无实参使用该池时为零。
    RegisterSpan { pool: String },
    /// 原始语言实参数量；可只统计固定前缀之后的未命名实参。
    ArgumentCount { unnamed: bool },
}

/// `va_list` 的形状声明：**预置名**（`va_list = "win64_stack"`）或**显式表**
/// （`va_list = { size = …, align = …, fields = […], int_arg = { … }, … }`）。
///
/// 这里刻意**没有"每份约定一个枚举变体"**这种东西——形状全是数据：
///
/// - 引擎按字段**名字**把取参规则解析成下标，上限/步长由保存区槽表推（显式键优先）；
/// - 加一份约定/一台机器，写个预置名或直接写显式表即可，**不改任何代码**；
/// - 形状对不上（例如自定义约定的某个字段名写错）⇒ 读取侧 fail-closed，而不是套别的形状。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum VaListDecl {
    /// 预置形状名（见 [`preset_va_shape`]）。
    Preset(String),
    /// 显式形状表（boxed：形状表比名字大得多，避免枚举本身被撑大）。
    Shape(Box<VaListShape>),
}

impl VaListDecl {
    /// 解析成形状。返回的引用借自 `self`（预置名查表命中时是 `'static`）。
    pub fn resolve(&self) -> Option<&VaListShape> {
        match self {
            VaListDecl::Preset(name) => preset_va_shape(name),
            VaListDecl::Shape(s) => Some(s),
        }
    }

    /// 诊断用的名字（预置名；显式表返回 `None`）。
    pub fn preset_name(&self) -> Option<&str> {
        match self {
            VaListDecl::Preset(name) => Some(name),
            VaListDecl::Shape(_) => None,
        }
    }
}

/// **`va_list` 的形状**（约定数据）：字段布局 + 保存区 + 取参规则。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaListShape {
    /// 对象字节数（`va_list_size`）。
    pub size: u32,
    /// 对象对齐（`size` 必须是它的整数倍）。
    pub align: u32,
    /// 对象字段（**名字是权威**：取参规则按名字引用字段）。
    pub fields: Vec<VaFieldDecl>,
    /// 寄存器保存区（`None` = 没有：未命名实参只在栈上，游标就是栈地址）。
    #[serde(default)]
    pub save: Option<VaSaveDecl>,
    /// 整数类实参的取参规则。
    pub int_arg: VaArgDecl,
    /// 浮点类实参的取参规则。
    pub float_arg: VaArgDecl,
    /// **聚合**实参的取参规则（`None` = 本约定不支持聚合变参 ⇒ 读取侧 fail-closed）。
    ///
    /// 明确区分连续对象与跨整数/浮点保存区的分类对象，不能用一个 limit 代替分类。
    #[serde(default)]
    pub aggregate_arg: Option<VaAggregateDecl>,
}

/// 聚合取参策略；连续对象复用通用的表示、对齐与游标规则。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum VaAggregateDecl {
    Linear {
        rule: VaArgDecl,
    },
    /// 同一游标上的 HFA 保持连续内联；其余对象按显式线性规则决定载体。
    LinearWithInlineHomogeneous {
        max_members: u32,
        vector_bytes: Vec<u32>,
        rule: VaArgDecl,
    },
    /// 基础 AMD64 psABI 分类；复用 int_arg/float_arg，要求共享溢出区。
    Eightbyte,
    /// 同质浮点成员单独占浮点槽，其余对象按大小决定整数槽或间接传址。
    Homogeneous {
        max_members: u32,
        vector_bytes: Vec<u32>,
        placement: SlotPlacement,
        indirect_above: u32,
    },
}

/// `va_list` 对象里的一个字段声明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaFieldDecl {
    pub name: String,
    pub offset: u32,
    pub size: u32,
}

/// 寄存器保存区声明：两类的**槽宽**（槽数与顺序由绑定的寄存器池给——那是 ISA 数据），
/// 以及**是否要求与入口 `sp` 连续**（v20 V7；见 [`VaSaveDecl::contiguous`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct VaSaveDecl {
    /// 已由调用方预留的 home 区，相对被调方 FP；None 使用本帧保存区。
    #[serde(default)]
    pub frame_offset: Option<i32>,
    /// 整数池每槽字节数（**0 = 该类不进保存区**：RISC-V LP64D 的保存区只有整数寄存器）。
    pub int_slot: u32,
    /// 浮点池每槽字节数（psABI 事实：SysV/AAPCS64 = 16，RISC-V = XLEN）。
    pub float_slot: u32,
    /// 保存区是否**必须紧贴入口 `sp`、与栈上实参连续**（缺省 false）。
    ///
    /// RISC-V 的 psABI 要求这个：它的 `va_list` 就是一个 `void*`、**线性递增**，要"先走完
    /// 寄存器里的变参、再接着走栈上的变参"——只有保存区落在 `[entry_sp - save_size, entry_sp)`
    /// 才可能（帧里其余东西——ra/fp、callee-saved、局部槽——都得排到它**下面**）。
    /// SysV/AAPCS64 **不要求**：它们的 `va_list` 自带区域指针（基址 + 溢出指针），保存区爱放哪放哪，
    /// 保持 false ⇒ 帧布局**逐字节不变**。
    #[serde(default)]
    pub contiguous: bool,
}

/// 一类实参的取参规则声明（字段用**名字**引用，引擎解析成下标）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaArgDecl {
    /// 标量或间接指针不足一槽时的取值位置；不改变游标语义。
    #[serde(default)]
    pub slot_placement: SlotPlacement,
    #[serde(default)]
    pub overflow_placement: SlotPlacement,
    /// 游标字段名。
    pub cursor: String,
    /// 偏移式游标的基准字段（地址 = 基准 + 游标）；缺省 = 游标本身就是要取的地址。
    #[serde(default)]
    pub base: Option<String>,
    /// 溢出/栈区字段；缺省 = 没有溢出支。
    #[serde(default)]
    pub overflow: Option<String>,
    /// 上限（缺省按保存区槽表推：有符号游标 = 0，否则 = 本类区域字节数）。
    #[serde(default)]
    pub limit: Option<u64>,
    /// 上限比较是否**按有符号**看（AAPCS64 的 `__gr_offs`/`__vr_offs` 是负数计数）。
    #[serde(default)]
    pub signed_limit: bool,
    /// 游标步长（缺省 = 本类槽宽）。
    #[serde(default)]
    pub step: Option<u32>,
    /// 溢出指针步长（缺省 = 整数槽宽）。
    #[serde(default)]
    pub overflow_step: Option<u32>,
    /// 区域里存对象字节还是对象指针；整数、浮点与聚合采用同一语义。
    #[serde(default)]
    pub passing: VaArgPassing,
    /// 实际传递值的对齐。间接对象用目标指针对齐，不用被指对象对齐。
    #[serde(default)]
    pub align: VaArgAlign,
}

/// **预置形状表**（`hidden.va_list = "…"` 引用的名字）。
///
/// 这是**数据**（psABI 事实的固化写法），不是引擎里的分支：引擎拿到的是解析后的
/// [`VaListShape`]，对形状名一无所知。要新的 psABI，加一条预置或直接写显式表。
pub fn preset_va_shape(name: &str) -> Option<&'static VaListShape> {
    use std::sync::OnceLock;
    static PRESETS: OnceLock<Vec<(String, VaListShape)>> = OnceLock::new();
    let table = PRESETS.get_or_init(|| {
        let f = |n: &str, o: u32, s: u32| VaFieldDecl {
            name: n.to_string(),
            offset: o,
            size: s,
        };
        let a =
            |cursor: &str, base: Option<&str>, overflow: Option<&str>, signed: bool| VaArgDecl {
                slot_placement: SlotPlacement::Start,
                overflow_placement: SlotPlacement::Start,
                cursor: cursor.to_string(),
                base: base.map(str::to_string),
                overflow: overflow.map(str::to_string),
                limit: None,
                signed_limit: signed,
                step: None,
                overflow_step: None,
                passing: VaArgPassing::Inline,
                align: VaArgAlign::Slot,
            };
        let mut shapes = vec![
            // Win64 单指针 va_list：GPR home 槽与后续栈参数连续。
            // frame_offset 属于该后端的 FP 坐标；8 字节仅为此 ABI 的事实。
            (
                "win64_home".to_string(),
                VaListShape {
                    size: 8,
                    align: 8,
                    fields: vec![f("cursor", 0, 8)],
                    save: Some(VaSaveDecl {
                        int_slot: 8,
                        float_slot: 0,
                        contiguous: false,
                        frame_offset: Some(16),
                    }),
                    int_arg: VaArgDecl {
                        step: Some(8),
                        passing: VaArgPassing::IndirectAbove { bytes: 8 },
                        ..a("cursor", None, None, false)
                    },
                    float_arg: VaArgDecl {
                        step: Some(8),
                        ..a("cursor", None, None, false)
                    },
                    aggregate_arg: Some(VaAggregateDecl::Linear {
                        rule: VaArgDecl {
                            passing: VaArgPassing::IndirectNonWord { max_bytes: 8 },
                            ..a("cursor", None, None, false)
                        },
                    }),
                },
            ),
            // Win64：`va_list` = 一个指向栈上实参槽的游标（没有保存区、没有溢出支）。
            (
                "win64_stack".to_string(),
                VaListShape {
                    size: 8,
                    align: 8,
                    fields: vec![f("cursor", 0, 8)],
                    save: None,
                    int_arg: VaArgDecl {
                        passing: VaArgPassing::IndirectAbove { bytes: 8 },
                        ..a("cursor", None, None, false)
                    },
                    float_arg: a("cursor", None, None, false),
                    // 与调用分类的单整数宽度集合一致；槽中只占一个指针，副本大小不参与游标推进。
                    aggregate_arg: Some(VaAggregateDecl::Linear {
                        rule: VaArgDecl {
                            passing: VaArgPassing::IndirectNonWord { max_bytes: 8 },
                            ..a("cursor", None, None, false)
                        },
                    }),
                },
            ),
            // Apple arm64 的匿名参数直接位于调用方栈区，没有寄存器保存区。
            // 此处 8 字节是该目标的指针和参数槽宽，不是所有线性游标的默认值。
            // i128 自然对齐；HFA 占完整对象，其余超过两槽的聚合仅占一个指针。
            ("darwin_arm64_stack".into(), {
                let scalar = VaArgDecl {
                    align: VaArgAlign::Natural,
                    step: Some(8),
                    overflow_step: Some(8),
                    ..a("cursor", None, None, false)
                };
                VaListShape {
                    size: 8,
                    align: 8,
                    fields: vec![f("cursor", 0, 8)],
                    save: None,
                    int_arg: scalar.clone(),
                    float_arg: scalar.clone(),
                    aggregate_arg: Some(VaAggregateDecl::LinearWithInlineHomogeneous {
                        max_members: 4,
                        vector_bytes: vec![8, 16],
                        rule: VaArgDecl {
                            passing: VaArgPassing::IndirectAbove { bytes: 16 },
                            ..scalar
                        },
                    }),
                }
            }),
            // SysV AMD64：gp/fp 偏移游标 + 溢出指针 + 保存区（6×8B GP + 8×16B XMM）。
            (
                "sysv_reg_save".to_string(),
                VaListShape {
                    size: 24,
                    align: 8,
                    fields: vec![
                        f("gp_offset", 0, 4),
                        f("fp_offset", 4, 4),
                        f("overflow_arg_area", 8, 8),
                        f("reg_save_area", 16, 8),
                    ],
                    save: Some(VaSaveDecl {
                        int_slot: 8,
                        float_slot: 16,
                        contiguous: false,
                        frame_offset: None,
                    }),
                    int_arg: VaArgDecl {
                        // i128 栈对象必须 16 字节对齐；寄存器保存槽仍逐八字节使用。
                        align: VaArgAlign::Capped { max: 16 },
                        ..a(
                            "gp_offset",
                            Some("reg_save_area"),
                            Some("overflow_arg_area"),
                            false,
                        )
                    },
                    float_arg: a(
                        "fp_offset",
                        Some("reg_save_area"),
                        Some("overflow_arg_area"),
                        false,
                    ),
                    // MEMORY 整体从溢出区读取；寄存器类按 INTEGER/SSE/SSEUP 重建。
                    aggregate_arg: Some(VaAggregateDecl::Eightbyte),
                },
            ),
            // AAPCS64：`{ __stack, __gr_top, __vr_top, __gr_offs, __vr_offs }`，两个游标都是
            // **有符号**计数（从负值数到 0；0 ⇒ 寄存器用完，改取 `__stack`）。
            //
            // contiguous=true 是当前后端的帧布局选择，AAPCS64 本身不要求连续。
            // __stack 指向命名栈参数之后；两个 top 独立指向各自保存区末尾。
            // 帧顶保存区可保持序言 spill 在可编码偏移内，不能据此改变栈参数地址。
            (
                "aapcs64_struct".to_string(),
                VaListShape {
                    size: 32,
                    align: 8,
                    fields: vec![
                        f("__stack", 0, 8),
                        f("__gr_top", 8, 8),
                        f("__vr_top", 16, 8),
                        f("__gr_offs", 24, 4),
                        f("__vr_offs", 28, 4),
                    ],
                    save: Some(VaSaveDecl {
                        int_slot: 8,
                        float_slot: 16,
                        contiguous: true,
                        frame_offset: None,
                    }),
                    int_arg: VaArgDecl {
                        align: VaArgAlign::Capped { max: 16 },
                        slot_placement: SlotPlacement::LeastSignificant,
                        overflow_placement: SlotPlacement::LeastSignificant,
                        ..a("__gr_offs", Some("__gr_top"), Some("__stack"), true)
                    },
                    float_arg: VaArgDecl {
                        slot_placement: SlotPlacement::LeastSignificant,
                        overflow_placement: SlotPlacement::LeastSignificant,
                        ..a("__vr_offs", Some("__vr_top"), Some("__stack"), true)
                    },
                    aggregate_arg: Some(VaAggregateDecl::Homogeneous {
                        max_members: 4,
                        vector_bytes: vec![8, 16],
                        placement: SlotPlacement::LeastSignificant,
                        indirect_above: 16,
                    }),
                },
            ),
        ];
        // ILP32D 与 LP64D 共用单游标保存区算法；指针／GP 槽与对象阈值按各约定实例化。
        for (name, slot) in [("riscv_save_area", 8), ("riscv32_save_area", 4)] {
            shapes.push((
                name.to_string(),
                VaListShape {
                    size: slot,
                    align: slot,
                    fields: vec![f("area", 0, slot)],
                    save: Some(VaSaveDecl {
                        int_slot: slot,
                        float_slot: 0,
                        contiguous: true,
                        frame_offset: None,
                    }),
                    int_arg: VaArgDecl {
                        align: VaArgAlign::Capped { max: slot * 2 },
                        passing: VaArgPassing::IndirectAbove { bytes: slot * 2 },
                        ..a("area", None, None, false)
                    },
                    float_arg: VaArgDecl {
                        step: Some(8),
                        align: VaArgAlign::Capped { max: slot * 2 },
                        ..a("area", None, None, false)
                    },
                    aggregate_arg: Some(VaAggregateDecl::Linear {
                        rule: VaArgDecl {
                            align: VaArgAlign::Capped { max: slot * 2 },
                            passing: VaArgPassing::IndirectAbove { bytes: slot * 2 },
                            ..a("area", None, None, false)
                        },
                    }),
                },
            ));
        }
        shapes
    });
    table.iter().find(|(n, _)| n == name).map(|(_, s)| s)
}

/// 扩展/符号性规则。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ExtensionRules {
    /// 形参/实参至少要扩展到多少位（AArch64 硬性 ≥32 位）。
    #[serde(default)]
    pub widen_to_bits: Option<u16>,
    /// 被叫方可以忽略高位（x86 SysV：调用方负责把 <64 位的值扩到 64 位；
    /// 而 Win64 要求调用方零/符号扩展，被叫方可只读低位）。
    #[serde(default)]
    pub callee_ignores_upper_bits: bool,
}

/// 尾调用规则。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TailCallRules {
    pub allowed: bool,
    /// `musttail` 语义：栈布局必须严格一致（否则拒绝）。
    pub must_match_stack: bool,
}

impl Default for TailCallRules {
    fn default() -> Self {
        Self {
            allowed: false,
            must_match_stack: true,
        }
    }
}

/// 栈参数的布置（被叫方视角）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StackRules {
    /// 仅调用方新建的间接对象副本受此下限约束；不改变原对象、地址载体或栈槽的布局。
    #[serde(default = "no_extra_alignment")]
    pub caller_copy_min_align: u32,
    /// 基准槽单位：帧基址、shadow、副本与未命名参数使用此单位。
    #[serde(default = "eight")]
    pub slot_bytes: u32,
    /// 命名参数在栈上的分配单位；省略时与基准槽相同，不改变对象的自然对齐。
    #[serde(default)]
    pub named_slot_bytes: Option<u32>,
    /// 只描述命名窄标量在槽内的位置，聚合或寄存器拆分尾仍按内存顺序。
    #[serde(default)]
    pub named_scalar_placement: SlotPlacement,
    /// 被叫方第一个栈参数相对 `frame_base` 的槽数（x86 = 2：返回地址 + 保存的 fp）。
    #[serde(default)]
    pub first_offset_slots: u32,
    /// 参数从右往左入栈（stdcall/pascal）。
    #[serde(default)]
    pub right_to_left: bool,
}

fn no_extra_alignment() -> u32 {
    1
}

fn eight() -> u32 {
    8
}

impl StackRules {
    pub(crate) fn named_slot(&self) -> u32 {
        self.named_slot_bytes.unwrap_or(self.slot_bytes)
    }
}

impl Default for StackRules {
    fn default() -> Self {
        Self {
            caller_copy_min_align: no_extra_alignment(),
            slot_bytes: 8,
            named_slot_bytes: None,
            named_scalar_placement: SlotPlacement::Start,
            first_offset_slots: 0,
            right_to_left: false,
        }
    }
}

/// 已展开的调用约定（可序列化 TOML）。继承只能存在于 [`AbiRulesDecl`] 中。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AbiRules {
    pub name: String,
    /// 作者声明的精确修订。None 是未版本化契约，只与 None 匹配，不兼容任意版本。
    /// 它不认证规则内容；改变 ABI 的作者必须同步修改修订，物理计划仍逐项核对。
    #[serde(default)]
    pub revision: Option<forge_abi_model::AbiRevision>,
    /// 本约定**额外响应**的约定名（缺省空；**不随 `parent` 继承**）。
    ///
    /// 用途：IR 的缺省 `CallConvId::Builtin(C)` 只是一个**抽象名**——"这台机器上的 C
    /// 就是 Win64 / AAPCS64 / LP64D"是平台事实。声明 `aliases = ["c"]` 即"本约定在这台
    /// 机器上代答 `c`"，于是 `c` 解析成**整套**约定（规则 + 该机器的绑定），而不是
    /// 拿 `c` 的抽象规则去配别家的寄存器（那样 by_class/by_position、返回池、sret 槽
    /// 全会错——这是实测踩过的坑）。
    ///
    /// 纪律：同一 ISA 上最多一份**有绑定的**约定能代答同一别名，多于一份 ⇒
    /// 明确报错（不按注册序猜）；宿主想覆写某台机器的 C，就注册自己的 `c` 规则
    /// （覆盖内置那份）+ `(ISA, "c")` 绑定——**显式绑定优先于别名**。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,

    // ── 位置与池 ──
    /// 位置计数规则。
    #[serde(default)]
    pub position: PositionRule,
    /// 返回值池可使用与参数不同的计数协议；None 表示继承参数协议。
    #[serde(default)]
    pub return_position: Option<PositionRule>,
    /// 整数/指针池名。
    #[serde(default = "pool_int")]
    pub int_pool: String,
    /// 浮点池名。
    #[serde(default = "pool_float")]
    pub float_pool: String,
    /// 向量池名（缺省 = 浮点池）。
    #[serde(default)]
    pub vector_pool: Option<String>,

    // ── 栈与帧（调用方视角的强制要求 + 被叫方视角的取参偏移）──
    /// 调用点栈对齐（字节）。
    #[serde(default = "sixteen")]
    pub stack_align: u32,
    /// 红区字节数（SysV AMD64 = 128；Win64 无）。
    #[serde(default)]
    pub red_zone: Option<u32>,
    /// 调用方为被叫方预留的 shadow space（Win64 = 32）。
    #[serde(default)]
    pub shadow_bytes: u32,
    #[serde(default)]
    pub stack: StackRules,

    // ── 分类 ──
    /// **参数位**分类规则（顺序即优先级）。
    #[serde(default)]
    pub classify: Vec<ClassRule>,
    /// **返回位**专属规则（同样按序，**先于** `classify` 判定）。
    ///
    /// 为什么必须分方向：同一个类型形状在两个方向的落点可以不同——AAPCS64 的
    /// 超 16B 聚合**当参数**是"调用方栈上副本的指针"（byval），**当返回**却是
    /// 隐藏的间接结果寄存器 **x8**；Win64 同理（参数 byref，返回 RCX sret）。
    /// 只写一份 `classify` 会把 x8/RCX 的 sret 语义错当成"返回值就是那个指针"。
    #[serde(default)]
    pub ret_classify: Vec<ClassRule>,
    /// **未命名（变参）实参**专属分类（同序；**空 = 用 `classify`**）。
    ///
    /// 为什么必须单独一份：psABI 允许"变参实参按**另一套**约定传"。RISC-V 的 `riscv-cc.adoc`
    /// 在硬件浮点调用约定一节明确写着 *"The remainder of this section applies only to **named**
    /// arguments. **Variadic arguments are passed according to the integer calling convention.**"*
    /// ⇒ LP64D 上变参的**浮点也走整数寄存器**（`double` 的位模式进 a0-a7），这正是"单一线性
    /// 游标"能成立的前提。用一份分类表表达这件事，而不是在引擎里给某个 ISA 开洞。
    ///
    /// 只对**未命名**实参生效（`i >= fixed_count`）；命名实参仍走 `classify`。
    #[serde(default)]
    pub variadic_classify: Vec<ClassRule>,
    /// 没有规则命中时的兜底（缺省 = 强制走栈；写不出就 fail-closed）。
    #[serde(default = "fallback_default")]
    pub fallback: ClassAction,

    // ── 保存/弹栈/hidden/扩展 ──
    #[serde(default)]
    pub callee_saved: CalleeSavedRules,
    #[serde(default)]
    pub callee_pop: CalleePop,
    #[serde(default)]
    pub hidden: HiddenRules,
    #[serde(default)]
    pub extensions: ExtensionRules,

    // ── 变参与尾调用 ──
    /// 变参实参**只能走栈**（Win64/AAPCS64/RISC-V 的未命名参数）。
    #[serde(default)]
    pub variadic_stack_only: bool,
    #[serde(default)]
    pub tail_calls: TailCallRules,
    /// 备注（人类可读：出处/已知偏差）。
    #[serde(default)]
    pub note: Option<String>,
}

fn pool_int() -> String {
    "int".into()
}
fn pool_float() -> String {
    "float".into()
}
fn sixteen() -> u32 {
    16
}
fn fallback_default() -> ClassAction {
    ClassAction::Stack { align: None }
}

impl AbiRules {
    /// 解析独立规则；含 parent 的源声明应通过 AbiRulesDecl 或注册表展开。
    /// 此处仅解析，注册时统一检查值之间的约束。
    pub fn from_toml(text: &str) -> Result<Self, AbiError> {
        toml::from_str(text).map_err(|e| AbiError::Parse(e.to_string()))
    }

    /// 规则自洽性检查（结构化解析不做的那部分）。
    pub fn validate(&self) -> Result<(), AbiError> {
        let bad = |why: String| AbiError::BadRules {
            name: self.name.clone(),
            why,
        };
        if self.name.trim().is_empty() {
            return Err(bad("name 不能为空".into()));
        }
        for (i, a) in self.aliases.iter().enumerate() {
            if a.trim().is_empty() {
                return Err(bad(format!("aliases[{i}] 为空——要么删掉它，要么写约定名")));
            }
            if *a == self.name {
                return Err(bad(format!(
                    "aliases[{i}] = `{a}` 与自身 name 同名——别名是给**别的**约定名用的"
                )));
            }
            if self.aliases[..i].contains(a) {
                return Err(bad(format!("aliases 里 `{a}` 重复")));
            }
        }
        if !self.stack.caller_copy_min_align.is_power_of_two() {
            return Err(bad("stack.caller_copy_min_align 必须是非零的 2 的幂".into()));
        }
        if self.stack.slot_bytes == 0 || self.stack.named_slot() == 0 {
            return Err(bad("stack.slot_bytes 与命名参数槽单位不能为 0".into()));
        }
        // shadow space（调用方在 call 前预留）必须是槽单位的整数倍——这条校验原先在
        // 谱面（`[abi.stack_args].shadow_bytes`，v20 A5-3 已删），现在归规则：
        // 它是**约定事实**，谱里没有可校验的键了。
        if self.shadow_bytes != 0 {
            let unit = self.stack.slot_bytes;
            if unit > 1 && !self.shadow_bytes.is_multiple_of(unit) {
                return Err(bad(format!(
                    "shadow_bytes = {} 必须是槽单位（{} 字节）的正整数倍",
                    self.shadow_bytes, unit
                )));
            }
        }
        if self.stack_align == 0 || !self.stack_align.is_power_of_two() {
            return Err(bad(format!(
                "stack_align = {} 必须是 2 的幂",
                self.stack_align
            )));
        }
        if let Some(shape) = self.hidden.va_list.as_ref().and_then(VaListDecl::resolve) {
            if let Some(
                VaAggregateDecl::Homogeneous { vector_bytes, .. }
                | VaAggregateDecl::LinearWithInlineHomogeneous { vector_bytes, .. },
            ) = &shape.aggregate_arg
                && !crate::TyView::valid_vector_widths(vector_bytes)
            {
                return Err(bad("同质向量成员宽度必须非零、可表示且不重复".into()));
            }
            if let Some(VaAggregateDecl::Homogeneous {
                max_members,
                indirect_above,
                ..
            }) = shape.aggregate_arg
                && (max_members == 0 || indirect_above == 0)
            {
                return Err(bad("同质对象取参阈值必须非零".into()));
            }
            let aggregate = match &shape.aggregate_arg {
                Some(VaAggregateDecl::LinearWithInlineHomogeneous { max_members: 0, .. }) => {
                    return Err(bad("线性同质对象取参的成员上限必须非零".into()));
                }
                Some(VaAggregateDecl::Linear { rule })
                | Some(VaAggregateDecl::LinearWithInlineHomogeneous { rule, .. }) => Some(rule),
                _ => None,
            };
            for rule in [&shape.int_arg, &shape.float_arg]
                .into_iter()
                .chain(aggregate)
            {
                if !rule.align.is_valid() {
                    return Err(bad("va_list.align 上限必须是非零的 2 的幂".into()));
                }
            }
        }
        for (index, rule) in self.hidden.sret.iter().enumerate() {
            rule.when.validate_fields().map_err(bad)?;
            let input_pool = match &rule.input {
                SretInput::Fixed(location) => Some(&location.pool),
                SretInput::Stack { align } => {
                    if align.is_some_and(|align| !align.is_power_of_two()) {
                        return Err(bad(format!("hidden.sret[{index}] 栈对齐无效")));
                    }
                    None
                }
                SretInput::SourceParameter {
                    pool,
                    start_align,
                    on_exhaustion,
                    fallback,
                } => {
                    if !start_align.valid() || matches!(on_exhaustion, PoolExhaustion::Split { .. })
                    {
                        return Err(bad(format!(
                            "hidden.sret[{index}] 必须按有效起始对齐分配完整指针"
                        )));
                    }
                    match fallback {
                        SretFallback::Stack { align: Some(align) } if !align.is_power_of_two() => {
                            return Err(bad(format!("hidden.sret[{index}] 栈对齐无效")));
                        }
                        SretFallback::Fixed(location) if location.pool.trim().is_empty() => {
                            return Err(bad(format!("hidden.sret[{index}] 缺少回退池")));
                        }
                        _ => {}
                    }
                    Some(pool)
                }
            };
            if input_pool.is_some_and(|pool| pool.trim().is_empty())
                || rule
                    .echo
                    .as_ref()
                    .is_some_and(|echo| echo.pool.trim().is_empty())
            {
                return Err(bad(format!("hidden.sret[{index}] 缺少输入或回送池")));
            }
            if rule.when.kind.as_deref().is_some_and(|kind| {
                !matches!(
                    kind,
                    "int" | "ptr" | "float" | "vector" | "aggregate" | "other" | "scalar"
                )
            }) {
                return Err(bad(format!("hidden.sret[{index}] 的指针类型条件无效")));
            }
        }
        for (index, copy) in self.hidden.variadic_copies.iter().enumerate() {
            copy.when.validate_fields().map_err(bad)?;
            if copy.from.trim().is_empty() || copy.to.trim().is_empty() {
                return Err(bad(format!(
                    "hidden.variadic_copies[{index}] 缺少源池或目标池"
                )));
            }
            if let Some(kind) = &copy.when.kind
                && !matches!(
                    kind.as_str(),
                    "int" | "ptr" | "float" | "vector" | "aggregate" | "other" | "scalar"
                )
            {
                return Err(bad(format!(
                    "hidden.variadic_copies[{index}] 的类型条件无效"
                )));
            }
        }
        for (index, meta) in self.hidden.variadic.iter().enumerate() {
            let bits = meta.carrier.bits();
            if let crate::Carrier::Float { format } = meta.carrier
                && format.checked_total_bits().is_none()
            {
                return Err(bad(format!("hidden.variadic[{index}] 浮点格式无效")));
            }
            if meta.pool.trim().is_empty() || bits == 0 || !bits.is_multiple_of(8) {
                return Err(bad(format!(
                    "hidden.variadic[{index}] 必须有目的池和非零整字节位宽"
                )));
            }
            if let VariadicSource::Constant { bytes } = &meta.value
                && (bytes.is_empty() || bytes.len() as u64 > u64::from(bits / 8))
            {
                return Err(bad(format!(
                    "hidden.variadic[{index}] 常量字节数超出载体或为空"
                )));
            }
            if let VariadicSource::RegisterCount { pool } | VariadicSource::RegisterSpan { pool } =
                &meta.value
                && pool.trim().is_empty()
            {
                return Err(bad(format!("hidden.variadic[{index}] 缺少统计池")));
            }
        }
        for (side, list) in [
            ("classify", &self.classify),
            ("ret_classify", &self.ret_classify),
            ("variadic_classify", &self.variadic_classify),
        ] {
            for (i, r) in list.iter().enumerate() {
                r.when.validate_fields().map_err(bad)?;
                if r.requires_registers
                    && !matches!(
                        r.do_,
                        ClassAction::Direct { .. }
                            | ClassAction::Pair { .. }
                            | ClassAction::Eightbyte { .. }
                    )
                {
                    return Err(bad(format!(
                        "{side}[{i}]: requires_registers 需要寄存器分配动作"
                    )));
                }
                if let ClassAction::Direct {
                    on_exhaustion: PoolExhaustion::Split { stack_align },
                    ..
                } = &r.do_
                    && (!stack_align.is_power_of_two() || side == "ret_classify")
                {
                    return Err(bad(format!(
                        "{side}[{i}]: split 仅适用于参数，stack_align 必须为非零 2 的幂"
                    )));
                }
                if let ClassAction::Direct { start_align, .. } = &r.do_
                    && !start_align.valid()
                {
                    return Err(bad(format!(
                        "{side}[{i}].do.direct.start_align.max_slots 必须是非零的 2 的幂"
                    )));
                }
                if let Some(k) = &r.when.kind
                    && !matches!(
                        k.as_str(),
                        "int" | "ptr" | "float" | "vector" | "aggregate" | "other" | "scalar"
                    )
                {
                    return Err(bad(format!("{side}[{i}].when.kind = `{k}` 不是已知族名")));
                }
                if r.when.size_le.is_none()
                    && r.when.size_gt.is_none()
                    && r.when.size_non_word.is_none()
                    && r.when.align_gt.is_none()
                    && r.when.kind.is_none()
                    && r.when.hfa_max.is_none()
                    && r.when.homogeneous_vectors.is_none()
                    && r.when.float_members_max.is_none()
                    && r.when.fields.is_none()
                    && !r.inreg
                {
                    return Err(bad(format!(
                        "{side}[{i}] 的 when 没有任何条件——它会吃掉后面所有规则（要么写条件，要么用 fallback）"
                    )));
                }
                if let ClassAction::Direct { slots, .. } = &r.do_
                    && let SlotsSpec::Named(n) = slots
                    && !SlotsSpec::NAMES.contains(&n.as_str())
                {
                    return Err(bad(format!(
                        "{side}[{i}].do.direct.slots = `{n}` 不是已知的取数规则（已知：{}）",
                        SlotsSpec::NAMES.join(", ")
                    )));
                }
            }
        }
        if let ClassAction::Direct { slots, .. } = &self.fallback
            && let SlotsSpec::Named(n) = slots
            && !SlotsSpec::NAMES.contains(&n.as_str())
        {
            return Err(bad(format!(
                "fallback.direct.slots = `{n}` 不是已知的取数规则（已知：{}）",
                SlotsSpec::NAMES.join(", ")
            )));
        }
        if let ClassAction::Direct { start_align, .. } = &self.fallback
            && !start_align.valid()
        {
            return Err(bad(
                "fallback.direct.start_align.max_slots 必须是非零的 2 的幂".into(),
            ));
        }
        if let ClassAction::Direct {
            on_exhaustion: PoolExhaustion::Split { stack_align },
            ..
        } = &self.fallback
            && !stack_align.is_power_of_two()
        {
            return Err(bad(
                "fallback.direct.split.stack_align 必须是非零 2 的幂".into()
            ));
        }
        Ok(())
    }
}

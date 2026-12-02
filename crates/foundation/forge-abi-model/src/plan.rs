//! [`AbiPlan`] — 引擎产物：**调用方与被调方共用的纯数据描述**。
//!
//! 管线不再"自己知道约定"：它按 plan 发射调用点、入口、序/尾声（A3–A4）。
//! plan 是确定性的，`to_text()` 用作**快照**（防漂移），也是 `forge-isa abi dump` 的输出。

use crate::rules_pod::PositionRule;
pub use crate::rules_pod::{SlotPlacement, VaArgAlign, VaArgPassing};
use crate::ty::TyView;
use forge_ir::PReg;

mod contract;
mod stack_operand;
mod variadic_operand;
pub use stack_operand::StackOperand;
pub use variadic_operand::{VariadicAccess, VariadicStackRule, VariadicStackSlot};
#[cfg(test)]
mod named_stack_tests;
mod wire;
pub use wire::{PlanCodecError, PlanCodecLimits};

/// 物理寄存器引用：**两个坐标系 + 有类型的类 + 名字**（v23 M2）。
///
/// - [`index`](Self::index) = 后端具名视图目录下标，用于目标查询与池选择；
///   同一存储的宽窄视图可有不同下标，物理冲突不能仅比较 index；
/// - [`slot`](Self::slot) = **类内号**——发射侧要的那个（`Reg::from_index(slot, class)`）；
///   由目标在造 plan 时一次性填好（`AbiTarget::reg_slot`），下游不能从目录位置
///   或寄存器数量推导这个编号；
/// - [`class`](Self::class) = `forge_ir::RegClass`（**不是**字符串）：消费端拿到就能直接
///   构造物理寄存器、判 FP/VEC 族。此前这里是无人读的 `String`（v23 M2 删过一轮，
///   现在以**有类型**的形态回来）；
/// - [`name`](Self::name) 只给诊断与黄金快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegRef {
    /// 本后端实例的具名视图目录下标，仅供引擎记账和目标查询。
    /// 跨实例调用契约比较须用 slot/class，不能要求目录排序相同。
    pub index: u32,
    /// **类内号**（发射侧用）。
    pub slot: u32,
    /// 寄存器类（IR 的中性类型）。
    pub class: forge_ir::RegClass,
    /// ISA 谱里的寄存器名（`RCX`/`X10`/`f0`…）。
    pub name: String,
}

impl RegRef {
    pub fn new(index: u32, slot: u32, class: forge_ir::RegClass, name: impl Into<String>) -> Self {
        Self {
            index,
            slot,
            class,
            name: name.into(),
        }
    }

    pub const fn preg(&self) -> PReg {
        PReg::new(self.slot, self.class)
    }
}

/// 调用只破坏指定半开位区间；保存窄视图不能隐式保住宽视图的高位。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clobber {
    pub reg: PReg,
    pub start: u16,
    pub end: u16,
}

impl Clobber {
    pub fn whole(reg: PReg) -> Self {
        let end = reg.class.bits();
        Self { reg, start: 0, end }
    }

    pub fn physical(&self) -> forge_ir::RegClobber {
        forge_ir::RegClobber::Bits {
            reg: self.reg,
            start: self.start,
            end: self.end,
        }
    }
}

/// 实参/返回值的符号扩展约定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Extension {
    /// 原样（宽度已足够）。
    #[default]
    None,
    /// 高位清零（无符号/指针）。
    ZeroExt,
    /// 高位按符号填充。
    SignExt,
}

/// 槽的用途（LLVM 的 `sret`/`inreg`/… 对位）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Purpose {
    #[default]
    Normal,
    /// 间接结果指针（`sret`）。
    StructReturn,
    /// 语言运行时上下文（Swift `self`/Go context/闭包 env）。
    Context,
    /// 变参元信息（SysV `%al`、RISC-V `LEN`）。
    VariadicMeta,
    /// ABI 间接对象的副本地址；与前端 byval 对象取值标记相互独立。
    ByVal,
}

/// 一个参数的落点。
/// 内存大小与对齐保留 u32 字节范围，不受整数寄存器宽度限制；
/// 引擎另按目标指针与当前 i32 帧坐标检查可表示范围。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placement {
    /// 单寄存器（含扩展与用途）。
    Reg {
        reg: RegRef,
        ext: Extension,
        purpose: Purpose,
    },
    /// 两个寄存器（`(int,int)`、`(float,float)`、`(int,float)` 拆分）。
    RegPair { lo: RegRef, hi: RegRef },
    /// **三个以上**连续寄存器（AAPCS64 的 4×f32 HFA → s0-s3；RVV 的 HVA）。
    ///
    /// 不并进 `RegPair` 是因为"两个"是拆分语义（`(int,float)` 各取一池），而这里是
    /// "同一个池里的 N 个连续槽"。管线按成员逐个搬运；顺序即成员顺序。
    RegGroup { regs: Vec<RegRef> },
    /// 对象前缀在寄存器，剩余字节在栈；split 是对象内偏移，offset 是 ABI 帧坐标。
    /// 两种坐标必须分开，不能把栈尾当作整个对象重新分类或重新对齐。
    RegStack {
        regs: Vec<RegRef>,
        split: u32,
        offset: i32,
        size: u32,
        align: u32,
    },
    /// 栈上（被调方视角：相对 `abi.stack.frame_base` 的字节偏移）。
    /// 减去 `StackLayout::first_arg_offset` 得到调用点 SP 偏移，保留对齐填充。
    ///
    /// **标量**语义：一格一个值（调用方把一个寄存器值存进去、被调方 load 出来）。
    Stack { offset: i32, size: u32, align: u32 },
    /// 栈上、**按值整块**（聚合；SysV `aggregate size_gt 16 ⇒ stack`）。
    ///
    /// 与 [`Placement::Stack`] 分开是因为**发射形态不同**：聚合没有寄存器值 ⇒ 调用方要
    /// 从"指向本地副本的指针"逐段拷 `size` 字节进传出区，被调方按 `offset` 当内存读
    /// （没有入场寄存器、也不走 spill 槽）。`offset` 坐标系与 `Stack` 一致（被调方视角）。
    StackByVal { offset: i32, size: u32, align: u32 },
    /// 对象按引用传递。指针的寄存器/栈落点与对象副本独立建模，二者不能共用偏移。
    Indirect {
        pointer: PointerLoc,
        /// 调用方 byval 临时区的副本偏移；None 表示不要求调用方另建副本。
        copy_offset: Option<u32>,
    },
    /// 不传递。
    Ignore,
}

/// 间接参数的指针自身如何传递；栈偏移与 Placement::Stack 使用相同的被调方坐标。
/// size/align 描述指针，不能取对象大小、GPR 容量或 ABI 栈槽大小代替。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointerLoc {
    Reg(RegRef),
    Stack { offset: i32, size: u32, align: u32 },
}

impl PointerLoc {
    pub fn as_reg(&self) -> Option<&RegRef> {
        match self {
            Self::Reg(reg) => Some(reg),
            Self::Stack { .. } => None,
        }
    }

    /// 对象已在 IR 中物化后，接口只传指针标量，保持原始物理位置。
    pub fn as_placement(&self) -> Placement {
        match self {
            Self::Reg(reg) => Placement::Reg {
                reg: reg.clone(),
                ext: Extension::None,
                purpose: Purpose::Normal,
            },
            Self::Stack {
                offset,
                size,
                align,
            } => Placement::Stack {
                offset: *offset,
                size: *size,
                align: *align,
            },
        }
    }
}

/// 寄存器中承载对象片段的逻辑类型。
///
/// 载体是逻辑值类型，不是物理寄存器宽度：例如 f32 使用 128 位浮点寄存器时
/// 仍只读写四个对象字节。地址位宽也不决定 Integer 的 bits。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Carrier {
    Integer {
        bits: u32,
    },
    Float {
        #[serde(with = "FloatFormat")]
        format: crate::ty::FloatFmt,
    },
    /// 单个向量寄存器中的原始位模式，例如 SSE + SSEUP 的一个 128 位片段。
    Vector {
        bits: u32,
    },
}

impl Carrier {
    pub fn bits(self) -> u32 {
        match self {
            Self::Integer { bits } | Self::Vector { bits } => bits,
            Self::Float { format } => 1 + u32::from(format.exp_bits) + u32::from(format.mant_bits),
        }
    }
}

// 序列化属于 ABI 规则，不要求底层 IR 依赖 serde；远程派生仍复用同一个格式类型。
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(remote = "crate::ty::FloatFmt", deny_unknown_fields)]
struct FloatFormat {
    exp_bits: u8,
    mant_bits: u16,
}

/// 一个寄存器承载的对象片段，与 Placement/RetLoc 的寄存器序列逐项对应。
/// size 是实际搬运的对象字节数，可小于整数载体；尾段不能因此扩大对象访问范围。
/// 浮点字段的对象尾填充不进入载体，后续字段仍使用原始对象偏移。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegisterPart {
    pub offset: u32,
    pub size: u32,
    pub carrier: Carrier,
}

/// 已分类载体的附加物理输入，不占新的逻辑参数位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgumentCopy {
    /// 对应 parts／place.reg_refs 的序号；未拆分标量使用 0。
    /// 投影到物化后的单载体参数时归零，不能把同一聚合的副本全附到首段。
    pub part: usize,
    pub reg: RegRef,
}

/// 一个实参/形参的完整落点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgLoc {
    /// 形参名（或 `<sret>` / `<variadic>` 等仅供诊断的隐藏参数名）。
    pub what: String,
    /// 参数序号（0 基；hidden 槽用 `None`）。
    pub index: Option<usize>,
    pub size: u32,
    pub place: Placement,
    /// 规则声明的载体副本；每个载体可以具有多个目的，不按物理文件猜测。
    pub copies: Vec<ArgumentCopy>,
    /// 寄存器聚合、多寄存器整数及整数的向量位模式有片段；
    /// 普通单寄存器标量与内存落点为空。片段按对象内存偏移解释，不按数值肢号解释。
    pub parts: Vec<RegisterPart>,
}

impl Placement {
    /// **消费者面：寄存器**（v23 M2 统一访问器）。
    ///
    /// 发射端只关心三件事——"落在哪个寄存器 / 指针在哪个寄存器 / 在栈上哪个偏移"，
    /// 而 `Placement` 的变体划分（单个/成对/成组）是**引擎的分类细节**。给这三问
    /// 各一个访问器后，生成物不必再穷举枚举（漏一个变体就是"少写一条 match ⇒ 静默
    /// 走错分支"），也**不再需要**运行时那份手抄的 `ArgPlace` 镜像。
    pub fn as_reg(&self) -> Option<&RegRef> {
        match self {
            Self::Reg { reg, .. } => Some(reg),
            _ => None,
        }
    }

    /// 落点里的**指针**寄存器（`Indirect`）；`None` = 不是间接落点或指针在栈上。
    pub fn indirect_ptr(&self) -> Option<&RegRef> {
        match self {
            Self::Indirect { pointer, .. } => pointer.as_reg(),
            _ => None,
        }
    }

    /// 栈落点的字节偏移（`Stack` / `StackByVal`，被调方视角）。
    pub fn stack_offset(&self) -> Option<i32> {
        match self {
            Self::Stack { offset, .. } | Self::StackByVal { offset, .. } => Some(*offset),
            _ => None,
        }
    }

    /// 是否**按值整块**进传出区（聚合；与标量 `Stack` 的发射形态不同）。
    pub fn is_stack_byval(&self) -> bool {
        matches!(self, Self::StackByVal { .. })
    }

    /// 落点占用的全部寄存器（`Reg` → 1 个、`RegPair` → 2 个、`RegGroup` → N 个；
    /// 其余为空）。顺序 = 值序。
    pub fn reg_refs(&self) -> impl Iterator<Item = &RegRef> {
        let (one, two, many) = match self {
            Self::Reg { reg, .. } => (Some(reg), None, None),
            Self::RegPair { lo, hi } => (Some(lo), Some(hi), None),
            Self::RegGroup { regs } | Self::RegStack { regs, .. } => {
                (None, None, Some(regs.as_slice()))
            }
            _ => (None, None, None),
        };
        one.into_iter().chain(two).chain(many.into_iter().flatten())
    }
}

/// 返回值落点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetLoc {
    /// 寄存器（单个或一对）。
    Reg {
        reg: RegRef,
    },
    RegPair {
        lo: RegRef,
        hi: RegRef,
    },
    /// **≥3 个返回寄存器**（v20 A6 的多值返回：`(i64, i64, i64)` 这类）。
    /// 顺序即返回值的顺序（第 k 个值在 `regs[k]`）。
    RegGroup {
        regs: Vec<RegRef>,
    },
    /// 通过隐藏指针写回（`sret`）；指针本身在 [`HiddenSlots::sret`]。
    Indirect {
        size: u32,
        align: u32,
    },
    /// 无返回值。
    Void,
}

impl RetLoc {
    /// **消费者面：单个返回寄存器**（`Reg`）；成对/成组的用 [`RetLoc::reg_refs`]。
    pub fn as_reg(&self) -> Option<&RegRef> {
        match self {
            Self::Reg { reg } => Some(reg),
            _ => None,
        }
    }

    /// 返回寄存器序列（`Reg` → 1、`RegPair` → 2、`RegGroup` → N；`Indirect`/`Void` 为空）。
    /// 顺序 = 返回值顺序。惰性、无分配。
    pub fn reg_refs(&self) -> impl Iterator<Item = &RegRef> {
        let (one, two, many) = match self {
            Self::Reg { reg } => (Some(reg), None, None),
            Self::RegPair { lo, hi } => (Some(lo), Some(hi), None),
            Self::RegGroup { regs } => (None, None, Some(regs.as_slice())),
            _ => (None, None, None),
        };
        one.into_iter().chain(two).chain(many.into_iter().flatten())
    }
}
/// 栈布局（调用点强制要求 + 被叫方取参基准）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackLayout {
    /// 调用点栈对齐。
    pub align: u32,
    /// 槽单位。
    pub slot_bytes: u32,
    /// 命名区的实际分配单位与窄标量的位置策略；不得拿基准槽替代。
    pub named_slot_bytes: u32,
    pub named_scalar_placement: SlotPlacement,
    /// 调用方预留的 shadow space。
    pub shadow_bytes: u32,
    /// 调用点 SP 相对被调方 frame_base 的基址差（`first_offset_slots × slot_bytes`）。
    /// 不包含 shadow 或首参数对齐填充；具体参数位置以 Placement 为准。
    pub first_arg_offset: i32,
    /// 参数区总字节（含 shadow；调用方要求的最小 OUTGOING 区）。
    pub arg_area_bytes: u32,
    /// 调用方需要预留的 **byval 临时区**字节数（`Placement::Indirect` 里
    /// `copy_offset` 的坐标系；0 = 本签名没有按引用传的实参）。
    ///
    /// 与 `arg_area_bytes` 分开记：副本是**调用方帧内**的临时量（放在传出参数区**下方**），
    /// 混进参数区会让后面的栈参数与副本抢同一段内存。
    pub byval_area_bytes: u32,
    /// 调用约定对间接实参副本施加的下限，不是指针载体或整个传出区的对齐。
    pub caller_copy_min_align: u32,
    /// 红区（调用方可用的 sp 以下字节数；`None` = 无）。
    pub red_zone: Option<u32>,
}

impl AbiPlan {
    /// 访问载体而不是槽首。间接对象只传其地址；拆分对象栈尾与按值聚合保持内存顺序。
    pub fn stack_operand(&self, place: &Placement, big_endian: bool) -> Option<StackOperand> {
        let (offset, bytes, scalar) = match place {
            Placement::Stack { offset, size, .. } => (*offset, *size, true),
            Placement::Indirect {
                pointer: PointerLoc::Stack { offset, size, .. },
                ..
            } => (*offset, *size, true),
            Placement::RegStack { offset, size, .. }
            | Placement::StackByVal { offset, size, .. } => (*offset, *size, false),
            _ => return None,
        };
        let layout = &self.stack;
        let start = u32::try_from(offset.checked_sub(layout.first_arg_offset)?).ok()?;
        let boundary = self
            .va_area
            .as_ref()
            .map_or(layout.arg_area_bytes, |v| v.start.stack_bytes);
        if boundary < layout.shadow_bytes || boundary > layout.arg_area_bytes {
            return None;
        }
        // 未命名区不继承具名标量策略；va_arg 保存区与溢出区仍由各自声明解释。
        let (region, slot, policy) = if start < boundary {
            (
                layout.shadow_bytes..boundary,
                layout.named_slot_bytes,
                if scalar {
                    layout.named_scalar_placement
                } else {
                    SlotPlacement::Start
                },
            )
        } else {
            let entry = self.va_area.as_ref()?.stack_slot(offset)?;
            if entry.bytes != bytes {
                return None;
            }
            return stack_operand::within(
                layout.first_arg_offset,
                offset,
                boundary..layout.arg_area_bytes,
                entry.unit,
                bytes,
                entry.placement,
                big_endian,
            );
        };
        stack_operand::operand(
            layout.first_arg_offset,
            offset,
            region,
            slot,
            bytes,
            policy,
            big_endian,
        )
    }
}

/// 在规划与物化时使用相同的单位（目标字节）；未声明额外对齐时，声明项不提高下限。
/// 调用者已检查布局及声明。该函数不改变源对象对齐，也不替指针选择寄存器或栈槽。
#[inline]
pub fn caller_copy_alignment(minimum: u32, natural: u32, declared: u32) -> u32 {
    minimum.max(natural).max(declared)
}

impl StackLayout {
    /// 调用方视角：第 k 个栈槽的字节偏移（从 `sp` 起，已含 shadow）。
    /// k 是物理槽索引，不能传逻辑参数序号；参数大小及填充须从计划读取。
    /// 乘加溢出或无法表示为 i32 时返回 None；不保证该槽属于已分配参数区。
    pub fn caller_offset(&self, slot_index: u32) -> Option<i32> {
        let offset = self
            .shadow_bytes
            .checked_add(slot_index.checked_mul(self.slot_bytes)?)?;
        i32::try_from(offset).ok()
    }
}

/// **声明属性**：前端在形参/返回值上写下的"按什么传"（LLVM 的 `byval`/`sret`/`inreg`/
/// `zeroext`/`signext`/`align`）。
///
/// 与 [`Extension`] 的分工：`DeclAttrs` 是**输入**（前端声明），`Extension` 是**产物**
/// （plan 里那条落点带的符号扩展要求）。引擎把前者折进分类与落点，后者出现在 `AbiPlan` 里。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DeclAttrs {
    /// 前端通过地址提供按值对象；Signature 中对应 TyView 必须是完整对象类型。
    /// 落点仍由对象分类决定，不能把 byval 等同于 ABI 间接传递或另给一份字节数。
    pub byval: bool,
    /// `sret`：这个指针是**返回缓冲**（间接结果指针），走约定声明的 hidden sret 槽。
    pub sret: bool,
    /// `inreg`：由当前约定的明确声明分类解释，不能当作通用寄存器偏好。
    pub inreg: bool,
    /// 完整值必须全寄存器或全栈；覆盖允许寄存器／栈拆分的普通分类策略。
    pub consecutive: bool,
    /// 高位清零（无符号/指针）。
    pub zeroext: bool,
    /// 高位按符号填充。
    pub signext: bool,
    /// 声明的对齐（`None` = 用类型自然对齐）。
    pub align: Option<u32>,
}

impl DeclAttrs {
    /// 没有任何声明属性（引擎走纯分类路径）。
    pub fn is_empty(&self) -> bool {
        !self.byval
            && !self.sret
            && !self.inreg
            && !self.consecutive
            && !self.zeroext
            && !self.signext
            && self.align.is_none()
    }

    /// 折成 plan 里的符号扩展要求（`signext` 优先于 `zeroext`，与 LLVM 一致）。
    pub fn extension(&self) -> Extension {
        if self.signext {
            Extension::SignExt
        } else if self.zeroext {
            Extension::ZeroExt
        } else {
            Extension::None
        }
    }

    /// 声明的对齐（`None`/`Some(0)` → `None`）。
    pub fn declared_align(&self) -> Option<u32> {
        self.align.filter(|a| *a > 0)
    }
}

/// callee-saved 保存义务；具体指令与栈布局由目标的帧契约选择并验证。
/// 同一计划可以涉及不同物理文件，不能用一个 push/store 标签代表全部实现。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CalleeSavedPlan {
    /// 按保存顺序。
    pub regs: Vec<RegRef>,
    /// 帧指针是否也被保存（x86 prologue 的 `push rbp`）。
    pub includes_fp: bool,
    /// 链接寄存器是否也被保存（riscv/arm64 的 ra/lr）。
    pub includes_link: bool,
}

/// 隐藏槽（不占用户可见参数序号）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HiddenSlots {
    /// 地址载体的实际落点；隐式与显式结果地址使用同一计划。
    pub sret: Option<PointerLoc>,
    /// 若存在，每条正常返回都必须向此寄存器写入原始 sret 地址。
    /// 即使 RetLoc 为 Void（显式 sret 参数），这一物理输出义务仍然成立。
    pub sret_echo: Option<RegRef>,
    pub context: Option<RegRef>,
    /// 调用时必须交付的变参元信息，值与位宽均由原始 ABI 规划确定。
    /// 入口用它保护物理输入；调用侧先将它物化为普通常量实参。
    pub variadic: Vec<VariadicValue>,
}

/// 一个变参协议值；逻辑位宽独立于指针与寄存器容量，目的可属于任意寄存器文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariadicValue {
    pub reg: RegRef,
    pub carrier: Carrier,
    /// 完整位模式，低有效字节在前，长度严格等于载体字节数。
    /// 这是数值表示顺序；向量物化时再按目标端序构造对象字节。
    pub bytes: Vec<u8>,
}

/// 变参区域（`va_list` 的内存形态）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaArea {
    /// **形状名**（引用预置形状时；显式形状表 = `None`）——**只用于诊断与快照**，
    /// 语义全在下面几项数据里（引擎与管线都不按名字分支）。
    pub shape: Option<String>,
    pub size: u32,
    pub align: u32,
    /// 未命名实参是否只能走栈，由约定显式声明。
    pub stack_only: bool,
    /// 命名参数结束处的分配状态；调用点含未命名实参时也在同一边界快照。
    pub start: VaStart,
    /// **`va_list` 对象的字段布局**（v20 变参 V3）：由形状定的 psABI 事实——
    /// 物化对象（`va_start`）与取值（`va_arg`）时按这些偏移算。
    ///
    /// 例（sysv64）：`gp_offset@0:u32` / `fp_offset@4:u32` /
    /// `overflow_arg_area@8:ptr` / `reg_save_area@16:ptr`。
    pub fields: Vec<VaField>,
    /// **寄存器保存区**（v20 变参 V3）：形状声明了才有；槽表由绑定的寄存器池给（ISA 数据）。
    pub save: Option<VaSaveArea>,
    /// **保存区是否必须紧贴入口 `sp`、与栈上实参连续**（v20 V7；形状数据）。
    ///
    /// true ⇒ 帧布局把保存区放**帧顶**（`[entry_sp - save_size, entry_sp)`），其余（ra/fp、
    /// callee-saved、局部槽）整体下移一个 `save_size`——只有这样"单一线性游标"才能从寄存器
    /// 那一串继续走进栈上的实参（RISC-V 的 `va_list` 就是一个 `void*`，线性递增）。
    /// false ⇒ 布局与历史行为逐字节一致。
    pub save_contiguous: bool,
    /// **取参规则**（v20 V6）：`va_arg` 怎么从对象里取一个实参——按**实参类**（整数/浮点）各一条。
    /// 引擎从形状数据解析出来（字段名→下标、上限/步长由保存区槽表推），管线只按它跑同一套算法。
    pub arg_rules: VaArgRules,
    /// 依实参顺序登记实际占用的栈载体；仅含未命名参数，定义侧为空。
    pub stack_operands: Vec<VariadicStackSlot>,
}

/// `va_start` 的权威起点，来自参数分配器而不是最终落点计数。
/// 隐藏参数、共享位置和分配时跳过的槽都必须包含在游标中。
/// 槽数与字节偏移分开保存，不假定指针、整数寄存器或保存槽同宽。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VaStart {
    /// 整数参数池的下一个位置（按位置约定与浮点池共享）。
    pub int_slots: u32,
    /// 浮点参数池的下一个位置。
    pub float_slots: u32,
    /// 命名参数栈区末尾，相对调用点 SP，含 shadow 与对齐填充，不含对象副本。
    pub stack_bytes: u32,
}

/// 一类实参（整数/浮点）的**取参规则**：从对象里取一个实参的全部信息。
///
/// 算法（管线里的唯一实现，见 `forge-codegen/src/pipeline/va_expand/expand.rs`）：
///
/// ```text
/// cur    = load <字段宽> [ap + cursor.offset]          ; 游标
/// addr   = base ? load [ap + base.offset] + cur : cur  ; base 缺省 ⇒ 游标本身就是地址
/// stride = round_up(passed_size, step)                ; 实际传递大小，间接档为指针
/// in_reg = icmp <sle|ule> cur, limit - stride          ; 保存区能容纳完整实参
/// p      = select in_reg, addr, overflow               ; 否则取溢出区指针
/// val    = load/fload <ty> [p]
/// advance = counts_down ? cur < 0 : in_reg
/// custom : cur += advance ? stride : 0 ; overflow += in_reg ? 0 : overflow_stride
/// ```
///
/// 四份内置约定都落在这套数据上：`sysv64` = 无符号偏移游标（`gp_offset`/`fp_offset`，上限 =
/// 本类保存区字节数，基址 = `reg_save_area`，溢出 = `overflow_arg_area`）；`win64` = 没有基址
/// 也没有溢出（游标就是"下一个实参槽的地址"）；`aapcs64` = **有符号**偏移游标
/// （`__gr_offs`/`__vr_offs` 从负值数到 0，基址 = `__gr_top`/`__vr_top`，溢出 = `__stack`）；
/// `lp64d` = 单指针栈游标 + 保存区。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VaArgRule {
    /// 小于一个常规槽的标量或间接指针在槽内的位置；内联复合对象从槽首开始。
    pub slot_placement: SlotPlacement,
    /// 溢出区可有不同的槽宽和位置；不能用保存区的偏移平移栈对象。
    pub overflow_placement: SlotPlacement,
    /// 先决定存对象还是存指针，再据此计算对齐与槽占用。
    pub passing: VaArgPassing,
    pub align: VaArgAlign,
    /// 游标字段在 `VaArea::fields` 里的下标。
    pub cursor: usize,
    /// 偏移式游标的基准字段（地址 = `base` + 游标）；`None` = 游标本身就是要取的地址。
    pub base: Option<usize>,
    /// 溢出/栈区字段；`None` = 没有溢出支（游标就是地址）。
    pub overflow: Option<usize>,
    /// 保存区末尾（不含）；只有完整实参都能放入时才使用保存区。
    pub limit: u64,
    /// 上限比较是否**按有符号**看（aapcs64 的 `__gr_offs`/`__vr_offs` 是负数计数）。
    pub signed_limit: bool,
    /// 游标槽单位（字节）：按实际传递大小向上取整到完整槽，f32 以默认提升后的 f64 计。
    pub step: u32,
    /// 溢出区槽单位（字节）：内联聚合先按对象对齐取址，再推进完整对象所占的槽。
    pub overflow_step: u32,
    /// 无符号式游标的**区域起点**（字节）：初值 = 这里 + 步长 × 已用槽数
    /// （SysV 的浮点游标从 GP 区之后起算 ⇒ 48；整数类 = 0）。
    pub cursor_origin: u32,
    /// 游标是否相对区域顶端（AAPCS64 式）：初值 = −剩余保存区字节数，
    /// 基准字段的值 = 本类保存区的**顶端**；否则（SysV/Win64 式）基准字段 = 保存区**起点**、
    /// 初值从 `cursor_origin` 正着数。
    pub cursor_counts_down: bool,
}

/// 聚合取参策略：连续区域的内联/间接对象，或跨保存区的分类对象。
///
/// 单一连续区域复用标量取参模型；跨保存区的对象需要单独的分类重建策略。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaAggregateArgRule {
    /// 单一连续区域：内联对象或指向调用方副本的指针。
    Linear { rule: VaArgRule },
    /// 连续参数区：符合声明的同质浮点对象按值内联；其他对象使用 rule.passing。
    /// 与 Homogeneous 不同，不从分散的浮点寄存器保存槽重建对象。
    LinearWithInlineHomogeneous {
        max_members: u32,
        vector_bytes: Vec<u32>,
        rule: VaArgRule,
    },
    /// 使用同一 psABI 对象分类器，按 int/float 两条规则重建对象。
    /// 两类保存区须同时容纳整个对象，否则只推进共享溢出指针。
    Eightbyte,
    /// 同质浮点对象从浮点保存槽重建，其余对象走整数槽；大对象传指针。
    Homogeneous {
        max_members: u32,
        vector_bytes: Vec<u32>,
        placement: SlotPlacement,
        indirect_above: u32,
    },
}

/// 取参规则：整数类、浮点类各一条，**聚合一条（可选）**（按实参类型选）。
///
/// `aggregate = None` ⇒ 本约定不支持聚合变参，读取侧**fail-closed**（不猜、也不按标量 load）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaArgRules {
    pub int: VaArgRule,
    pub float: VaArgRule,
    pub aggregate: Option<VaAggregateArgRule>,
}

/// `va_list` 对象里的一个字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaField {
    /// 字段名（psABI 里的叫法，只用于诊断与快照）。
    pub name: String,
    /// 相对对象起点的字节偏移。
    pub offset: u32,
    /// 字段字节数。
    pub size: u32,
}

/// 寄存器保存区（v20 变参 V3）：被调方在序言里把**参数寄存器**存进帧内的一段区，
/// `va_list` 的保存区指针字段指向它。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaSaveArea {
    /// 区字节数（GP 块 + FP 块）。
    pub size: u32,
    pub align: u32,
    /// 调用方已预留的保存区，相对被调方 FP；None 表示由本帧分配。
    /// Win64 home 区在返回地址和保存的 FP 之后，不占局部槽深度。
    pub frame_offset: Option<i32>,
    /// 槽：寄存器 + 区内偏移 + 字节数（GP 块在前、FP 块在后，各自按池序）。
    pub slots: Vec<VaSaveSlot>,
}

/// 保存区里的一个槽。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaSaveSlot {
    pub reg: RegRef,
    pub offset: u32,
    pub size: u32,
}

/// **一份调用计划的完整描述**。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiPlan {
    /// 生效的约定名。
    pub conv: String,
    /// 生效约定的修订，与 conv 共同参与链接和宿主调用检查。
    /// None 明确表示未版本化，不可充当任意版本的匹配条件。
    pub revision: Option<crate::AbiRevision>,
    /// 签名是否变参。
    pub variadic: bool,
    /// **寄存器位置的计数规则**（约定级事实，v20 A5-3）：`by_class` = int/float 各自独立
    /// 推进（riscv SysV），`by_position` = int/float 共用位置游标（Windows x64）。
    ///
    /// 放在 plan 里是因为调用方要按**被调方**的落点搬实参：这条规则决定"第 i 个实参落在
    /// 哪"，而它随约定而变。生成器把它镜像进 `CallLayout`，从此不必在谱里写 `arg_slot`。
    pub position: PositionRule,
    /// 用户可见实参（含被拆成两槽的聚合，仍是一条 `ArgLoc`）。
    pub args: Vec<ArgLoc>,
    pub ret: RetLoc,
    /// 每个语言返回值一项；寄存器聚合、多寄存器整数和整数向量载体记录对象片段，
    /// 普通单寄存器标量与间接返回为空。
    pub ret_parts: Vec<Vec<RegisterPart>>,
    pub stack: StackLayout,
    pub callee_saved: CalleeSavedPlan,
    pub hidden: HiddenSlots,
    /// 调用点被破坏的寄存器（callee-saved 之外的全部可用池 = 调用方需假设被破坏）。
    pub clobbers: Vec<Clobber>,
    /// 被叫方弹栈字节数（`CalleePop` 展开后的值）。
    pub callee_pop_bytes: u32,
    pub va_area: Option<VaArea>,
    /// 形参/实参至少要扩展到多少位（AArch64 = 32；`None` = 无要求）。
    pub widen_to_bits: Option<u16>,
    /// 人类可读备注（出处/已知偏差）。
    pub note: Option<String>,
}

impl RegisterPart {
    /// 按源类型而非寄存器文件投影一个非零叶字段。浮点对象的存储填充不属于值。
    pub fn from_leaf(offset: u32, ty: &TyView) -> Option<Self> {
        use crate::TyKind;
        let bits = ty.size.checked_mul(8).filter(|&b| b != 0)?;
        let (size, carrier) = match ty.kind {
            TyKind::Float { format } => {
                let size = u32::from(format.checked_total_bits()?).div_ceil(8);
                if size > ty.size {
                    return None;
                }
                (size, Carrier::Float { format })
            }
            TyKind::Vector { .. } => (ty.size, Carrier::Vector { bits }),
            TyKind::Int | TyKind::Ptr | TyKind::Other => (ty.size, Carrier::Integer { bits }),
            TyKind::Aggregate { .. } => return None,
        };
        offset.checked_add(size)?;
        Some(Self {
            offset,
            size,
            carrier,
        })
    }

    /// 使用权威对象偏移展开字段；重复、重叠或不透明的非零对象不能合成片段。
    pub fn from_fields(ty: &TyView) -> Option<Vec<Self>> {
        if !ty.is_aggregate() {
            return None;
        }
        ty.scalar_fields()?
            .iter()
            .map(|f| Self::from_leaf(f.offset, &f.ty))
            .collect()
    }
}

impl AbiPlan {
    /// 第 `index` 个实参的落点（`None` = 没有这个序号）。
    ///
    /// 消费端（生成物）只按序号取，不必知道 `args` 是 `Vec` 还是别的容器。
    pub fn arg(&self, index: u32) -> Option<&ArgLoc> {
        self.args.iter().find(|a| a.index == Some(index as usize))
    }

    /// 调用方视角：第 `slot` 个栈槽相对 `sp` 的字节偏移（已含 shadow）。
    pub fn caller_offset(&self, slot: u32) -> Option<i32> {
        self.stack.caller_offset(slot)
    }

    /// 槽单位（栈参数步长）。
    pub fn slot_bytes(&self) -> u32 {
        self.stack.slot_bytes
    }

    /// 调用方要预留的 shadow space。
    pub fn shadow_bytes(&self) -> u32 {
        self.stack.shadow_bytes
    }

    /// 隐藏的间接结果指针寄存器（`sret`）——发射侧只要"类 + 类内号"这两个数。
    pub fn hidden_sret_slot(&self) -> Option<(forge_ir::RegClass, u32)> {
        self.hidden
            .sret
            .as_ref()
            .and_then(PointerLoc::as_reg)
            .map(|r| (r.class, r.slot))
    }

    /// 确定性文本渲染（快照/CLI 用；**同一 plan 必须逐字节稳定**）。
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("conv {}\n", self.conv));
        if let Some(revision) = &self.revision {
            out.push_str(&format!("revision {revision}\n"));
        }
        out.push_str(&format!(
            "stack align={} slot={} shadow={} first_arg_off={} arg_area={} byval_area={} red_zone={:?}\n",
            self.stack.align,
            self.stack.slot_bytes,
            self.stack.shadow_bytes,
            self.stack.first_arg_offset,
            self.stack.arg_area_bytes,
            self.stack.byval_area_bytes,
            self.stack.red_zone,
        ));
        if self.stack.caller_copy_min_align != 1 {
            out.push_str(&format!(
                "caller_copy_min_align={}\n",
                self.stack.caller_copy_min_align
            ));
        }
        out.push_str(&format!(
            "variadic {} position {}\n",
            self.variadic,
            match self.position {
                PositionRule::ByClass => "by_class",
                PositionRule::ByPosition => "by_position",
            }
        ));
        for a in &self.args {
            out.push_str(&format!(
                "arg {} size={} -> {}\n",
                a.what,
                a.size,
                place_text(&a.place)
            ));
            for copy in &a.copies {
                out.push_str(&format!(
                    "arg_copy {} part={} -> {}\n",
                    a.what, copy.part, copy.reg.name
                ));
            }
        }
        out.push_str(&format!("ret {}\n", ret_text(&self.ret)));
        out.push_str(&format!(
            "hidden sret={} context={}\n",
            self.hidden.sret.as_ref().map_or_else(
                || "-".into(),
                |loc| match loc {
                    PointerLoc::Reg(reg) => reg.name.clone(),
                    PointerLoc::Stack { .. } => place_text(&loc.as_placement()),
                },
            ),
            opt_reg(&self.hidden.context),
        ));
        for meta in &self.hidden.variadic {
            out.push_str(&format!(
                "variadic_value {} carrier={:?} bytes={:02x?}\n",
                meta.reg.name, meta.carrier, meta.bytes
            ));
        }
        if let Some(reg) = &self.hidden.sret_echo {
            out.push_str(&format!("sret_echo {}\n", reg.name));
        }
        out.push_str(&format!(
            "callee_saved [{}] fp={} link={}\n",
            self.callee_saved
                .regs
                .iter()
                .map(|r| r.name.clone())
                .collect::<Vec<_>>()
                .join(" "),
            self.callee_saved.includes_fp,
            self.callee_saved.includes_link
        ));
        out.push_str(&format!(
            "clobbers [{}]\n",
            self.clobbers
                .iter()
                .map(|c| format!("{:?}:{}[{}..{}]", c.reg.class, c.reg.num, c.start, c.end))
                .collect::<Vec<_>>()
                .join(" ")
        ));
        if self.callee_pop_bytes > 0 {
            out.push_str(&format!("callee_pop {}\n", self.callee_pop_bytes));
        }
        if let Some(va) = &self.va_area {
            out.push_str(&format!(
                "va_area {} size={} align={} stack_only={}\n",
                va.shape.as_deref().unwrap_or("<explicit>"),
                va.size,
                va.align,
                va.stack_only
            ));
            out.push_str(&format!(
                "va_start int_slots={} float_slots={} stack_bytes={}\n",
                va.start.int_slots, va.start.float_slots, va.start.stack_bytes,
            ));
            // 保存区"必须与栈实参连续"（v20 V7）是**形状数据**，而且它改变帧布局 ⇒ 进快照，
            // 但**只在为真时**打一行（其余三份约定的黄金逐字节不变）。
            if va.save_contiguous {
                out.push_str("va_save_contiguous true\n");
            }
            // 字段布局（v20 V3）：对象怎么物化由它定——逐字段列出（顺序即声明序）。
            for f in &va.fields {
                out.push_str(&format!("va_field {} @{} +{}\n", f.name, f.offset, f.size));
            }
            // 寄存器保存区：槽表是"序言要存谁、存到哪"的权威。
            if let Some(save) = &va.save {
                if let Some(offset) = save.frame_offset {
                    out.push_str(&format!("va_save_frame_offset {offset}\n"));
                }
                out.push_str(&format!(
                    "va_save size={} align={}\n",
                    save.size, save.align
                ));
                for s in &save.slots {
                    out.push_str(&format!(
                        "va_save_slot {} @{} +{}\n",
                        s.reg.name, s.offset, s.size
                    ));
                }
            }
            // 取参规则（v20 V6）：`va_arg` 的唯一算法按它跑（类 → 游标/基址/溢出/上限/步长），
            // 因此它也进黄金快照（改了约定数据就必须显式改快照，不会悄悄漂）。
            {
                let r = &va.arg_rules;
                let idx = |i: Option<usize>| i.map(|v| v.to_string()).unwrap_or_else(|| "-".into());
                let aggregate = match &r.aggregate {
                    Some(VaAggregateArgRule::Linear { rule }) => Some(("aggregate", rule)),
                    Some(VaAggregateArgRule::LinearWithInlineHomogeneous {
                        max_members,
                        vector_bytes,
                        rule,
                    }) => {
                        out.push_str(&format!(
                            "va_aggregate linear_with_inline_homogeneous max={max_members} vector_bytes={vector_bytes:?}\n"
                        ));
                        Some(("aggregate", rule))
                    }
                    Some(VaAggregateArgRule::Eightbyte) => {
                        out.push_str("va_aggregate eightbyte\n");
                        None
                    }
                    Some(VaAggregateArgRule::Homogeneous {
                        max_members,
                        vector_bytes,
                        placement,
                        indirect_above,
                    }) => {
                        out.push_str(&format!("va_aggregate homogeneous max={max_members} vector_bytes={vector_bytes:?} placement={placement:?} indirect_above={indirect_above}\n"));
                        None
                    }
                    None => None,
                };
                for (cls, rule) in [("int", &r.int), ("float", &r.float)]
                    .into_iter()
                    .chain(aggregate)
                {
                    out.push_str(&format!(
                        "va_passing {cls} {:?} align={:?} slot_placement={:?} overflow_placement={:?}\n",
                        rule.passing, rule.align, rule.slot_placement, rule.overflow_placement
                    ));
                    out.push_str(&format!(
                        "va_rule {cls} cursor={} base={} overflow={} limit={} signed={} \
                         step={} ov_step={} origin={} counts_down={}\n",
                        rule.cursor,
                        idx(rule.base),
                        idx(rule.overflow),
                        rule.limit,
                        rule.signed_limit,
                        rule.step,
                        rule.overflow_step,
                        rule.cursor_origin,
                        rule.cursor_counts_down,
                    ));
                }
            }
        }
        if let Some(bits) = self.widen_to_bits {
            out.push_str(&format!("widen_to_bits {bits}\n"));
        }
        out
    }
}

fn place_text(p: &Placement) -> String {
    match p {
        Placement::Reg { reg, ext, purpose } => {
            let mut s = format!("reg {}", reg.name);
            if *ext != Extension::None {
                s.push_str(&format!(" ext={ext:?}"));
            }
            if *purpose != Purpose::Normal {
                s.push_str(&format!(" purpose={purpose:?}"));
            }
            s
        }
        Placement::RegPair { lo, hi } => format!("pair {}:{}", lo.name, hi.name),
        Placement::RegStack {
            regs,
            split,
            offset,
            size,
            align,
        } => format!(
            "split {} at {split}, stack {offset} size {size} align {align}",
            regs.iter()
                .map(|reg| reg.name.as_str())
                .collect::<Vec<_>>()
                .join(":")
        ),
        Placement::RegGroup { regs } => format!(
            "group [{}]",
            regs.iter()
                .map(|r| r.name.clone())
                .collect::<Vec<_>>()
                .join(" ")
        ),
        Placement::Stack {
            offset,
            size,
            align,
        } => format!("stack off={offset} size={size} align={align}"),
        Placement::StackByVal {
            offset,
            size,
            align,
        } => format!("stack_byval off={offset} size={size} align={align}"),
        Placement::Indirect {
            pointer,
            copy_offset,
        } => format!(
            "indirect pointer=({}) copy_offset={copy_offset:?}",
            place_text(&pointer.as_placement())
        ),
        Placement::Ignore => "ignore".into(),
    }
}

fn ret_text(r: &RetLoc) -> String {
    match r {
        RetLoc::Reg { reg } => format!("reg {}", reg.name),
        RetLoc::RegPair { lo, hi } => format!("pair {}:{}", lo.name, hi.name),
        RetLoc::RegGroup { regs } => format!(
            "group {}",
            regs.iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>()
                .join(":")
        ),
        RetLoc::Indirect { size, align } => format!("indirect size={size} align={align}"),
        RetLoc::Void => "void".into(),
    }
}

fn opt_reg(r: &Option<RegRef>) -> String {
    r.as_ref()
        .map(|r| r.name.clone())
        .unwrap_or_else(|| "-".into())
}

impl Default for StackLayout {
    fn default() -> Self {
        Self {
            align: 16,
            slot_bytes: 8,
            named_slot_bytes: 8,
            named_scalar_placement: SlotPlacement::Start,
            shadow_bytes: 0,
            first_arg_offset: 0,
            arg_area_bytes: 0,
            byval_area_bytes: 0,
            caller_copy_min_align: 1,
            red_zone: None,
        }
    }
}

/// 便捷构造：`TyView` 的显示名（快照可读性）。
pub fn ty_text(ty: &TyView) -> String {
    match &ty.kind {
        crate::ty::TyKind::Int => format!("i{}", ty.size * 8),
        crate::ty::TyKind::Ptr => "ptr".into(),
        crate::ty::TyKind::Float { format } => format.name(),
        crate::ty::TyKind::Vector { lanes, .. } => format!("v{lanes}"),
        crate::ty::TyKind::Aggregate { fields } => {
            format!("agg({})", fields.len())
        }
        crate::ty::TyKind::Other => format!("other{}", ty.size),
    }
}

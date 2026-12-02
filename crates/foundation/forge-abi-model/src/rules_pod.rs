//! **规则侧的小枚举**（v23 M2）：它们既是 `AbiRules`（TOML 数据）的字段类型，也是
//! `AbiPlan`（产物）的字段类型——所以放在模型 crate 里，规则层 `pub use` 回去。
//!
//! 放在这里而不是 `rules.rs`：`AbiPlan` 携带它们（`position` / `callee_pop` 的解析结果），
//! 而产物 crate 不能反过来依赖规则加载层（那会把 toml 拖进运行时）。

use serde::{Deserialize, Serialize};

/// 线性变参区实际存放的表示；标量和聚合共用，不由 ISA 名称决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum VaArgPassing {
    #[default]
    Inline,
    /// 所有对象都通过指向调用方副本的指针传递，包括零尺寸对象。
    Indirect,
    /// 阈值按默认提升后的对象字节数比较，等于阈值仍内联。
    IndirectAbove { bytes: u32 },
    /// 非空对象仅在大小为二次幂且不超过声明上限时内联。零大小不凭空增加副本指针。
    IndirectNonWord { max_bytes: u32 },
}

impl VaArgPassing {
    pub fn is_indirect(self, object_bytes: u64) -> bool {
        match self {
            Self::Inline => false,
            Self::Indirect => true,
            Self::IndirectAbove { bytes } => object_bytes > u64::from(bytes),
            Self::IndirectNonWord { max_bytes } => {
                object_bytes != 0
                    && (!object_bytes.is_power_of_two() || object_bytes > u64::from(max_bytes))
            }
        }
    }
}

/// 实际传递值的地址对齐；间接传递时取目标指针对齐，与被指对象对齐无关。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum VaArgAlign {
    /// 槽布局已满足要求，不额外调整游标。
    #[default]
    Slot,
    Natural,
    /// ABI 对自然对齐施加的上限，必须为非零的二次幂。
    Capped {
        max: u32,
    },
}

impl VaArgAlign {
    pub fn is_valid(self) -> bool {
        !matches!(self, Self::Capped { max } if !max.is_power_of_two())
    }

    pub fn resolve(self, natural: u32) -> u32 {
        match self {
            Self::Slot => 1,
            Self::Natural => natural,
            Self::Capped { max } => natural.min(max),
        }
    }
}

/// 单个槽内的载荷位置；决定读取的地址，不改变槽本身的步长。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SlotPlacement {
    #[default]
    Start,
    LeastSignificant,
}

impl SlotPlacement {
    /// 返回内存地址偏移：最低有效字节在大端槽尾，在小端槽首。成员不能越过槽边界。
    pub fn payload_offset(self, big_endian: bool, step: u32, bytes: u32) -> Option<u32> {
        let spare = step.checked_sub(bytes)?;
        (bytes != 0).then_some(if self == Self::LeastSignificant && big_endian {
            spare
        } else {
            0
        })
    }
}

/// 寄存器位置的计数规则。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PositionRule {
    /// 按类各自计数（riscv SysV：整数与浮点序列独立推进）。
    #[default]
    ByClass,
    /// 按**位置**计数：第 i 个参数用第 i 个槽（Windows x64：第 2 个参数即使第 1 个是整数，
    /// 浮点也走 XMM1）——int/float 共用同一个位置游标。
    ByPosition,
}

/// 被叫方弹栈规则（stdcall/fastcall/pascal）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CalleePop {
    /// 调用方弹栈（cdecl/SysV/AAPCS64/RISC-V…）。
    #[default]
    None,
    /// 被叫方按实际栈参数字节数弹栈（stdcall/pascal）。
    SumStackArgs,
    /// 固定字节数（thiscall 的 `ret 4` 等）。
    Fixed(u32),
}

/// 把规则的弹栈方式展开成**字节数**（产物里只留结果）。
pub fn resolve_callee_pop(pop: CalleePop, stack_args_bytes: u32) -> u32 {
    match pop {
        CalleePop::None => 0,
        CalleePop::SumStackArgs => stack_args_bytes,
        CalleePop::Fixed(n) => n,
    }
}

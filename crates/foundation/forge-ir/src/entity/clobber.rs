//! 写入破坏范围与寄存器值视图区分：窄指令可能清高位，窄保存则只承诺低位。
use super::{PReg, RegClass};

/// 指令或调用的物理寄存器破坏范围。位坐标与端序无关，0 表示最低有效位。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RegClobber {
    /// 完整写入影响取目标拓扑的 write 区间，普通指令不能自行假设保留高位。
    All(PReg),
    /// ABI 等已知契约给出的半开位区间。
    Bits { reg: PReg, start: u16, end: u16 },
}

impl RegClobber {
    pub const fn all(num: u32, class: RegClass) -> Self {
        Self::All(PReg::new(num, class))
    }

    pub const fn reg(self) -> PReg {
        match self {
            Self::All(reg) | Self::Bits { reg, .. } => reg,
        }
    }
}

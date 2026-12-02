//! 整数计算能力的统一准入点。空集合和非法声明均不能由消费者补默认值。
use crate::{IrError, TargetMachine};

/// 仅由校验构造；最大计算肢与源类型、地址布局、物理载体容量分别建模。
pub(crate) struct IntegerCaps<'a> {
    widths: &'a [u16],
    limb: u32,
}

impl<'a> IntegerCaps<'a> {
    pub(crate) fn for_machine(machine: &'a impl TargetMachine) -> Result<Self, IrError> {
        Self::new(
            machine.int_widths(),
            machine.reg_info().value_gpr_class().bits(),
        )
    }

    fn new(widths: &'a [u16], carrier: u16) -> Result<Self, IrError> {
        let invalid = || {
            IrError::Semantic(format!(
                "invalid integer capabilities: int_widths={widths:?}, value GPR={carrier} bits; \
             require a nonempty strictly ascending list, nonzero widths, and a power-of-two \
             computation limb in 8..=64 no wider than its value carrier"
            ))
        };
        let Some(&limb) = widths.last() else {
            return Err(invalid());
        };
        // 目前分肢发射器使用 u64 位图、半肢乘法与整字节访问；这是实现边界，
        // 不是对任意 ISA 的推断。更宽／非二幂原生肢在实现以前明确拒绝。
        if widths[0] == 0
            || widths.windows(2).any(|w| w[0] >= w[1])
            || !(8..=64).contains(&limb)
            || !limb.is_power_of_two()
            || limb > carrier
        {
            return Err(invalid());
        }
        Ok(Self {
            widths,
            limb: u32::from(limb),
        })
    }

    pub(crate) fn widths(&self) -> &[u16] {
        self.widths
    }
    pub(crate) fn limb_bits(&self) -> u32 {
        self.limb
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn computation_width_is_explicit_and_independent_of_carrier() {
        for limb in [8u16, 16, 32, 64] {
            for carrier in [8u16, 16, 32, 64, 128] {
                let widths = [limb];
                let caps = IntegerCaps::new(&widths, carrier);
                assert_eq!(caps.is_ok(), limb <= carrier);
                if let Ok(caps) = caps {
                    assert_eq!(caps.limb_bits(), u32::from(limb));
                    assert_eq!(caps.widths(), widths);
                }
            }
        }
    }
    #[test]
    fn missing_or_unusable_capabilities_are_rejected() {
        for widths in [&[][..], &[0, 8], &[16, 8], &[8, 8], &[1], &[24], &[128]] {
            assert!(IntegerCaps::new(widths, 256).is_err(), "{widths:?}");
        }
    }
}

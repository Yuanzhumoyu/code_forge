//! 栈基址是一个同余类：所有可能地址满足 address % modulus == residue。
//! 固定减栈只能改变余数，不能增强入口对齐保证；与 ISA 名称和宿主位宽无关。
use forge_ir::IrError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackBase {
    modulus: u32,
    residue: u32,
}

impl StackBase {
    pub fn congruent(modulus: u32, residue: u32) -> Result<Self, IrError> {
        if modulus == 0 || modulus > i32::MAX as u32 || residue >= modulus {
            return Err(IrError::Semantic("invalid stack congruence".into()));
        }
        Ok(Self { modulus, residue })
    }

    /// 固定减栈不能加强入口保证；只选择满足目标余数的最小下降量。
    pub fn depth_for(self, minimum: u64, target: Self) -> Result<u32, IrError> {
        self.subtract(target.residue)
            .aligned_depth(minimum, target.modulus)
    }

    pub fn aligned(align: u32) -> Result<Self, IrError> {
        if align == 0 || align > i32::MAX as u32 {
            return Err(IrError::Semantic(
                "invalid stack alignment guarantee".into(),
            ));
        }
        Ok(Self {
            modulus: align,
            residue: 0,
        })
    }

    pub fn alignment(self) -> u32 {
        self.modulus
    }

    /// 固定位置的对象不能移动来补齐，必须验证 base+offset 本身满足对齐。
    pub fn require_alignment(self, offset: i64, align: u32) -> Result<(), IrError> {
        if align == 0
            || !self.modulus.is_multiple_of(align)
            || (i64::from(self.residue) + offset.rem_euclid(i64::from(align)))
                .rem_euclid(i64::from(align))
                != 0
        {
            return Err(IrError::Semantic(
                "fixed stack address does not satisfy alignment".into(),
            ));
        }
        Ok(())
    }

    /// 按实际调用／序言的减栈字节更新余数，不假设保存槽等宽或数量为奇数。
    pub fn subtract(self, bytes: u32) -> Self {
        let residue = (u64::from(self.residue) + u64::from(self.modulus)
            - u64::from(bytes % self.modulus))
            % u64::from(self.modulus);
        Self {
            residue: residue as u32,
            ..self
        }
    }

    /// 求最小 depth >= minimum，使 base - depth 对齐。可以处理非二次幂对齐，
    /// 但入口模数必须包含所需因子；否则需要真正的动态重对齐能力。
    pub fn aligned_depth(self, minimum: u64, align: u32) -> Result<u32, IrError> {
        if align == 0 || !self.modulus.is_multiple_of(align) {
            return Err(IrError::Semantic(
                "stack alignment requires dynamic realignment".into(),
            ));
        }
        let align = u64::from(align);
        let extra = (u64::from(self.residue) % align + align - minimum % align) % align;
        minimum
            .checked_add(extra)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n <= i32::MAX as u32)
            .ok_or_else(|| IrError::Semantic("stack depth exceeds frame range".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_frames_obey_real_entry_residues_for_narrow_and_wide_addresses() {
        for pointer_bytes in [1, 2, 4, 8] {
            for align in [1, 3, 8, 12, 16] {
                for call_push in [0, pointer_bytes] {
                    for saved in [0, pointer_bytes, 2 * pointer_bytes, 3 * pointer_bytes] {
                        let base = StackBase::aligned(align)
                            .unwrap()
                            .subtract(call_push)
                            .subtract(saved);
                        for occupied in [0, 1, 7, 16, 21, 50] {
                            let depth = base.aligned_depth(occupied, align).unwrap();
                            assert!(u64::from(depth) >= occupied);
                            assert!(u64::from(depth) - occupied < u64::from(align));
                            // 调用前 SP 为任意足够大的对齐地址；独立核对最终地址。
                            let caller_sp = 1000 * align;
                            assert_eq!((caller_sp - call_push - saved - depth) % align, 0);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn fixed_adjustment_never_invents_a_stronger_guarantee() {
        assert!(StackBase::aligned(0).is_err());
        let base = StackBase::aligned(8).unwrap().subtract(3);
        for align in [0, 3, 16] {
            assert!(base.aligned_depth(0, align).is_err());
        }
        assert!(base.aligned_depth(u64::MAX, 8).is_err());
        assert!(base.aligned_depth(i32::MAX as u64, 8).is_err());
    }

    #[test]
    fn fixed_offsets_validate_actual_addresses_without_signed_overflow() {
        for modulus in [1, 3, 8, 12, 16] {
            for consumed in [0, 1, 5, 19, u32::MAX] {
                let base = StackBase::aligned(modulus).unwrap().subtract(consumed);
                for align in [0, 1, 2, 3, 4, 8, 12, 16, 32, u32::MAX] {
                    for offset in [i64::MIN, -31, -1, 0, 5, 36, i64::MAX] {
                        // 以更宽整数独立计算，极端偏移不能先与余数相加而溢出。
                        let expected = align != 0
                            && modulus.is_multiple_of(align)
                            && (-i128::from(consumed) + i128::from(offset))
                                .rem_euclid(i128::from(align))
                                == 0;
                        assert_eq!(base.require_alignment(offset, align).is_ok(), expected);
                    }
                }
            }
        }
    }
}

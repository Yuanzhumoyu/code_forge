//! 按源浮点格式实现取整，不把浮点数值转换为有限宽度整数，也不读取环境舍入模式。
//!
//! 将幅值分成三类：小于 1 的数直接选择 0 或 1；仍含小数的数清除低位尾数，
//! 再按方向／偶数规则决定是否进位；已经是整数、无穷或 NaN 的数保持原位模式。
//! 符号单独保存并在末尾合回，因此负数取整为零时仍得到负零。
use super::emit::Emit;
use super::{ChangeSet, IrSize, LegalizeCtx, LegalizePass};
use crate::TargetMachine;
use forge_ir::*;

#[cfg(test)]
mod tests;

pub(crate) fn handles(op: Opcode) -> bool {
    matches!(
        op,
        Opcode::Ffloor | Opcode::Fceil | Opcode::Ftrunc | Opcode::Fround
    )
}

pub(crate) struct FloatRoundingPass;
impl<M: TargetMachine> LegalizePass<M> for FloatRoundingPass {
    fn name(&self) -> &'static str {
        "float-rounding"
    }
    fn run(&self, f: &mut Function, _: &mut LegalizeCtx<'_, M>) -> Result<ChangeSet, IrError> {
        expand(f)
    }
}

pub(super) fn expand(f: &mut Function) -> Result<ChangeSet, IrError> {
    let before = IrSize::of(f);
    let jobs: Vec<_> = f
        .dfg
        .insts()
        .filter(|(_, d)| !d.is_tombstone() && handles(d.opcode))
        .map(|(id, _)| id)
        .collect();
    for at in jobs {
        let d = f.dfg.inst_data(at).clone();
        let ([input], [output]) = (d.operands.as_slice(), d.results.as_slice()) else {
            return Err(IrError::Semantic(
                "float rounding requires one operand and one result".into(),
            ));
        };
        let ty = f
            .dfg
            .value_type(*output)
            .ok_or_else(|| IrError::Semantic("untyped float rounding result".into()))?;
        if f.dfg.value_type(*input) != Some(ty) {
            return Err(IrError::Semantic(
                "float rounding requires matching types".into(),
            ));
        }
        let fmt = match f.types.borrow().get(ty) {
            TypeEntry::Float { fmt } => *fmt,
            _ => {
                return Err(IrError::Semantic(
                    "float rounding requires scalar floats".into(),
                ));
            }
        };
        let bits = u32::from(
            fmt.checked_total_bits()
                .ok_or_else(|| IrError::Semantic("invalid float rounding format".into()))?,
        );
        if bits > super::wide_split::MAX_WIDE_BITS {
            return Err(super::wide_shape_unsupported(
                "float rounding format exceeds the integer carrier",
            ));
        }
        let mut e = Emit::before(f, at);
        let raw_ty = e.f.types.int_ty(bits);
        let raw = e.reinterpret(*input, raw_ty);
        let zero = e.constant(0, raw_ty);
        let one = e.constant(1, raw_ty);
        let mantissa = u32::from(fmt.mant_bits);
        let bias_value = (Big::from_u64(1) << usize::from(fmt.exp_bits - 1)) - Big::from_u64(1);
        let bias = e.big(bias_value.clone(), raw_ty);
        let limit = e.big(
            bias_value.clone() + Big::from_u64(u64::from(mantissa)),
            raw_ty,
        );
        let exponent_mask = e.mask(u32::from(fmt.exp_bits), raw_ty);
        let sign_mask = e.pow2(bits - 1, raw_ty);
        let magnitude_mask = e.mask(bits - 1, raw_ty);
        let magnitude = e.binary(Opcode::Band, raw, magnitude_mask, raw_ty);
        let sign = e.binary(Opcode::Band, raw, sign_mask, raw_ty);
        let negative = e.compare(IntCC::Ne, sign, zero);
        let shift = e.constant(mantissa, raw_ty);
        let exponent = e.binary(Opcode::Ushr, magnitude, shift, raw_ty);
        let small = e.compare(IntCC::Ult, exponent, bias);
        let integral = e.compare(IntCC::Uge, exponent, limit);
        // 自定义格式的尾数位数可能大于最大指数，不能靠“指数足够大、已无小数”
        // 来识别无穷和 NaN；特殊值必须独立检测，避免被误当作有限数取整。
        let special = e.compare(IntCC::Eq, exponent, exponent_mask);
        let unchanged = e.binary(Opcode::Bor, integral, special, TypeId::BOOL);
        let outside = e.binary(Opcode::Bor, small, unchanged, TypeId::BOOL);
        let fraction_bits = e.binary(Opcode::Isub, limit, exponent, raw_ty);
        // Select 的两侧都会求值，被丢弃的表达式也必须合法。对小于 1、整数及
        // 特殊值，把候选移位量夹到合法非零值，避免指数减法回绕后形成越界移位。
        let fraction_bits = e.select(outside, one, fraction_bits, raw_ty);
        let unit = e.binary(Opcode::Ishl, one, fraction_bits, raw_ty);
        let fraction_mask = e.binary(Opcode::Isub, unit, one, raw_ty);
        let fraction = e.binary(Opcode::Band, magnitude, fraction_mask, raw_ty);
        let truncated = e.binary(Opcode::Isub, magnitude, fraction, raw_ty);
        let nonzero = e.compare(IntCC::Ne, fraction, zero);
        let increment = match d.opcode {
            Opcode::Ffloor => e.binary(Opcode::Band, negative, nonzero, TypeId::BOOL),
            Opcode::Fceil => {
                let positive = e.compare(IntCC::Eq, sign, zero);
                e.binary(Opcode::Band, positive, nonzero, TypeId::BOOL)
            }
            Opcode::Fround => {
                // 比较被丢弃的尾数与半个整数单位；恰好相等时，仅当保留部分
                // 的最低整数位为 1 才进位，使最终整数为偶数。
                let half = e.binary(Opcode::Ushr, unit, one, raw_ty);
                let above = e.compare(IntCC::Ugt, fraction, half);
                let tie = e.compare(IntCC::Eq, fraction, half);
                let last = e.binary(Opcode::Band, truncated, unit, raw_ty);
                let odd = e.compare(IntCC::Ne, last, zero);
                let odd_tie = e.binary(Opcode::Band, tie, odd, TypeId::BOOL);
                e.binary(Opcode::Bor, above, odd_tie, TypeId::BOOL)
            }
            Opcode::Ftrunc => e.constant(0, TypeId::BOOL),
            _ => unreachable!(),
        };
        let increment = e.select(increment, unit, zero, raw_ty);
        let rounded = e.binary(Opcode::Iadd, truncated, increment, raw_ty);
        let one_float = e.big(bias_value.clone() << mantissa as usize, raw_ty);
        let small_nonzero = e.compare(IntCC::Ne, magnitude, zero);
        let small_increment = match d.opcode {
            Opcode::Ffloor => e.binary(Opcode::Band, negative, small_nonzero, TypeId::BOOL),
            Opcode::Fceil => {
                let positive = e.compare(IntCC::Eq, sign, zero);
                e.binary(Opcode::Band, positive, small_nonzero, TypeId::BOOL)
            }
            Opcode::Fround => {
                // 只有两个指数位时，0.5 是次正规数：通常隐含的首位需要存进
                // 尾数字段，不能套用正规数的“偏置减一”编码。
                let half = if fmt.exp_bits == 2 {
                    e.pow2(mantissa - 1, raw_ty)
                } else {
                    e.big((bias_value - Big::from_u64(1)) << mantissa as usize, raw_ty)
                };
                // 恰好 0.5 取偶数零；符号在最后恢复，-0.5 因此得到负零。
                e.compare(IntCC::Ugt, magnitude, half)
            }
            Opcode::Ftrunc => e.constant(0, TypeId::BOOL),
            _ => unreachable!(),
        };
        let small_value = e.select(small_increment, one_float, zero, raw_ty);
        let magnitude = e.select(unchanged, magnitude, rounded, raw_ty);
        let magnitude = e.select(small, small_value, magnitude, raw_ty);
        let result = e.binary(Opcode::Bor, sign, magnitude, raw_ty);
        let result = e.reinterpret(result, ty);
        e.f.replace_all_uses(*output, result);
        e.f.tombstone_inst(at);
    }
    Ok(IrSize::of(f).delta_to(before, false))
}

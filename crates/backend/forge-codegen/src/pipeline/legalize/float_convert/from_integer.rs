use super::*;

/// 只在最终有效位处舍入一次（nearest, ties-to-even），避免先转 f64 再转 f32
/// 的二次舍入。舍弃区所有低位参与 sticky，不只读取首个机器字。
pub(super) fn lower(
    e: &mut Emit<'_>,
    input: Value,
    target: TypeId,
    work: TypeId,
    fmt: FloatFmt,
    signed: bool,
) -> Value {
    let m = u32::from(fmt.mant_bits);
    let n = e.f.types.scalar_bits(work).unwrap();
    let x = e.resize(input, work, signed);
    let zero = e.constant(0, work);
    let one = e.constant(1, work);
    let sign = if signed {
        e.compare(IntCC::Slt, x, zero)
    } else {
        e.compare(IntCC::Ne, zero, zero)
    };
    let neg = e.binary(Opcode::Isub, zero, x, work);
    let x = e.select(sign, neg, x, work);
    let empty = e.compare(IntCC::Eq, x, zero);
    let leading = e.value(Opcode::Clz, &[x], &[], work);
    let top = e.constant(n - 1, work);
    let exponent = e.binary(Opcode::Isub, top, leading, work);
    let mantissa_bits = e.constant(m, work);
    let right = e.compare(IntCC::Ugt, exponent, mantissa_bits);
    let count = e.binary(Opcode::Isub, exponent, mantissa_bits, work);
    let count = e.select(right, count, zero, work);
    let significant = e.binary(Opcode::Ushr, x, count, work);
    let unit = e.binary(Opcode::Ishl, one, count, work);
    let mask = e.binary(Opcode::Isub, unit, one, work);
    let remainder = e.binary(Opcode::Band, x, mask, work);
    let half = e.binary(Opcode::Ushr, unit, one, work);
    let greater = e.compare(IntCC::Ugt, remainder, half);
    let equal = e.compare(IntCC::Eq, remainder, half);
    let odd = e.binary(Opcode::Band, significant, one, work);
    let odd = e.resize(odd, TypeId::BOOL, false);
    let tie = e.binary(Opcode::Band, equal, odd, TypeId::BOOL);
    let round = e.binary(Opcode::Bor, greater, tie, TypeId::BOOL);
    let round = e.binary(Opcode::Band, round, right, TypeId::BOOL);
    let round = e.resize(round, work, false);
    let significant = e.binary(Opcode::Iadd, significant, round, work);
    let precision = e.constant(m + 1, work);
    let carry = e.binary(Opcode::Ushr, significant, precision, work);
    let exponent = e.binary(Opcode::Iadd, exponent, carry, work);
    let significant = e.binary(Opcode::Ushr, significant, carry, work);
    let left = e.compare(IntCC::Ult, exponent, mantissa_bits);
    let left_count = e.binary(Opcode::Isub, mantissa_bits, exponent, work);
    let shifted = e.binary(Opcode::Ishl, significant, left_count, work);
    let significant = e.select(left, shifted, significant, work);
    let bias = e.mask(u32::from(fmt.exp_bits) - 1, work);
    let exponent = e.binary(Opcode::Iadd, exponent, bias, work);
    let max_exp = e.mask(u32::from(fmt.exp_bits), work);
    let overflow = e.compare(IntCC::Uge, exponent, max_exp);
    let exponent = e.binary(Opcode::Ishl, exponent, mantissa_bits, work);
    let mask = e.mask(m, work);
    let fraction = e.binary(Opcode::Band, significant, mask, work);
    let value = e.binary(Opcode::Bor, exponent, fraction, work);
    let infinity = e.binary(Opcode::Ishl, max_exp, mantissa_bits, work);
    let value = e.select(overflow, infinity, value, work);
    let raw_ty = e.f.types.int_ty(u32::from(fmt.total_bits()));
    let value = e.resize(value, raw_ty, false);
    let sign_mask = e.pow2(u32::from(fmt.total_bits()) - 1, raw_ty);
    let raw_zero = e.constant(0, raw_ty);
    let sign_mask = e.select(sign, sign_mask, raw_zero, raw_ty);
    let value = e.binary(Opcode::Bor, value, sign_mask, raw_ty);
    let value = e.select(empty, raw_zero, value, raw_ty);
    e.reinterpret(value, target)
}

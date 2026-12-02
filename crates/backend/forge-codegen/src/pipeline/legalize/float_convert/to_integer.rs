use super::*;

/// 无饱和指令在有效输入域使用同一截断；越界仍不赋予可移植结果保证。
/// 饱和在拆肢前表达，避免机器转换指令的 NaN／溢出差异泄露到源语言。
pub(super) fn lower(
    e: &mut Emit<'_>,
    input: Value,
    target: TypeId,
    work: TypeId,
    fmt: FloatFmt,
    bits: u32,
    signed: bool,
) -> Value {
    let m = u32::from(fmt.mant_bits);
    let raw_ty = e.f.types.int_ty(u32::from(fmt.total_bits()));
    let raw = e.reinterpret(input, raw_ty);
    let sign_bit = e.constant(u32::from(fmt.total_bits()) - 1, raw_ty);
    let sign = e.binary(Opcode::Ushr, raw, sign_bit, raw_ty);
    let sign = e.resize(sign, TypeId::BOOL, false);
    let shift = e.constant(m, raw_ty);
    let exponent = e.binary(Opcode::Ushr, raw, shift, raw_ty);
    let mask = e.mask(u32::from(fmt.exp_bits), raw_ty);
    let exponent = e.binary(Opcode::Band, exponent, mask, raw_ty);
    let exponent = e.resize(exponent, work, false);
    let max_exp = e.mask(u32::from(fmt.exp_bits), work);
    let special = e.compare(IntCC::Eq, exponent, max_exp);
    let fraction_mask = e.mask(m, raw_ty);
    let fraction = e.binary(Opcode::Band, raw, fraction_mask, raw_ty);
    let fraction = e.resize(fraction, work, false);
    let zero = e.constant(0, work);
    let one = e.constant(1, work);
    let normal = e.compare(IntCC::Ne, exponent, zero);
    let implicit = e.pow2(m, work);
    let implicit = e.select(normal, implicit, zero, work);
    let mantissa = e.binary(Opcode::Bor, fraction, implicit, work);
    let exponent = e.select(normal, exponent, one, work);
    let bias = (Big::from_u64(1) << (fmt.exp_bits - 1) as usize) - Big::from_u64(1);
    let pivot = e.big(bias.clone() + Big::from_u64(u64::from(m)), work);
    let left = e.compare(IntCC::Uge, exponent, pivot);
    let left_count = e.binary(Opcode::Isub, exponent, pivot, work);
    let right_count = e.binary(Opcode::Isub, pivot, exponent, work);
    let a = e.binary(Opcode::Ishl, mantissa, left_count, work);
    let b = e.binary(Opcode::Ushr, mantissa, right_count, work);
    let magnitude = e.select(left, a, b, work);
    let limit = if signed { bits - 1 } else { bits };
    let threshold = e.big(bias + Big::from_u64(u64::from(limit)), work);
    let overflow = e.compare(IntCC::Uge, exponent, threshold);
    // 最小阶码格式的 subnormal 也小于 1；隐含位为零时不能仅靠有效阶码判溢出。
    let overflow = e.binary(Opcode::Band, normal, overflow, TypeId::BOOL);
    // 小阶码格式的无穷大阶码可能低于整数溢出阈值；特殊编码必须独立判定。
    let overflow = e.binary(Opcode::Bor, overflow, special, TypeId::BOOL);
    let max = e.mask(limit, work);
    let positive = e.select(overflow, max, magnitude, work);
    let negative = if signed {
        let neg = e.binary(Opcode::Isub, zero, magnitude, work);
        let min = e.pow2(bits - 1, work);
        let min = e.binary(Opcode::Isub, zero, min, work);
        e.select(overflow, min, neg, work)
    } else {
        zero
    };
    let value = e.select(sign, negative, positive, work);
    let payload = e.compare(IntCC::Ne, fraction, zero);
    let nan = e.binary(Opcode::Band, special, payload, TypeId::BOOL);
    let value = e.select(nan, zero, value, work);
    e.resize(value, target, false)
}

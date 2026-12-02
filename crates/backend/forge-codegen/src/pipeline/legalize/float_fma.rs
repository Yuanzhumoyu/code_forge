//! 精确的融合乘加：完整整数乘积、指数对齐、抵消及最终一次偶数舍入。
//!
//! 算法参考 LLVM libc 21.1.0 FPUtil/generic/FMA.h：累加项保留 p+1 个
//! 额外低位，对齐丢弃位保存 sticky；异号减法向上调整被截断的减数，
//! 使残差始终为正。规范化后合入 sticky，避免抵消或二次舍入丢失信息。
//! 宽整数由共享拆肢处理，浮点与整数按目标对象布局交换位模式。
use super::emit::Emit;
use super::{ChangeSet, IrSize, LegalizeCtx, LegalizePass};
use crate::TargetMachine;
use forge_ir::*;
use forge_isa_runtime::ctx::LowerCtx;

#[cfg(test)]
mod tests;

pub(crate) struct FloatFmaPass;
impl<M: TargetMachine> LegalizePass<M> for FloatFmaPass {
    fn name(&self) -> &'static str {
        "float-fma"
    }
    fn run(&self, f: &mut Function, ctx: &mut LegalizeCtx<'_, M>) -> Result<ChangeSet, IrError> {
        let before = IrSize::of(f);
        let jobs: Vec<_> = f
            .dfg
            .insts()
            .filter(|(_, d)| !d.is_tombstone() && d.opcode == Opcode::Fma)
            .map(|(id, _)| id)
            .collect();
        for at in jobs {
            let d = f.dfg.inst_data(at).clone();
            let ([x, y, z], [out]) = (d.operands.as_slice(), d.results.as_slice()) else {
                return Err(IrError::Semantic(
                    "Fma requires three operands and one result".into(),
                ));
            };
            let ty = f
                .dfg
                .value_type(*out)
                .ok_or_else(|| IrError::Semantic("untyped Fma".into()))?;
            if [x, y, z].iter().any(|v| f.dfg.value_type(**v) != Some(ty)) {
                return Err(IrError::Semantic(
                    "Fma requires matching float types".into(),
                ));
            }
            let fmt = match f.types.borrow().get(ty) {
                TypeEntry::Float { fmt } => *fmt,
                _ => return Err(IrError::Semantic("Fma requires scalar floats".into())),
            };
            let bits = u32::from(
                fmt.checked_total_bits()
                    .ok_or_else(|| IrError::Semantic("invalid Fma float format".into()))?,
            );
            if native_rule(f, ty, ctx) {
                continue;
            }
            // 同时容纳精确乘积、累加进位和有符号指数运算；不借用宿主 usize。
            let width = (2 * (u32::from(fmt.mant_bits) + 1) + 2)
                .max(bits + 2)
                .next_power_of_two();
            if width > super::wide_split::MAX_WIDE_BITS {
                return Err(super::wide_shape_unsupported(
                    "Fma exact carrier exceeds integer limit",
                ));
            }
            let mut e = Emit::before(f, at);
            let work = e.f.types.int_ty(width);
            let raw = e.f.types.int_ty(bits);
            let result = lower(&mut e, [*x, *y, *z], ty, raw, work, fmt);
            e.f.replace_all_uses(*out, result);
            e.f.tombstone_inst(at);
        }
        Ok(IrSize::of(f).delta_to(before, false))
    }
}

/// 使用与实际选择相同的类型描述及请求扩展；查询本身不改变发射上下文。
fn native_rule<M: TargetMachine>(f: &Function, ty: TypeId, ctx: &LegalizeCtx<'_, M>) -> bool {
    let mut query = LowerCtx::new();
    query.target_features = ctx.target_features.clone();
    query.relocation_model = ctx.relocation_model;
    query.object_format = ctx.object_format;
    query.type_store = Some(f.types.borrow().clone());
    query.type_map = ctx.machine.reg_info().type_map().to_vec();
    query.value_gpr_class = ctx.machine.reg_info().value_gpr_class();
    query.value_fpr_class = ctx.machine.reg_info().value_fpr_class();
    let class = query.reg_class_for(&ty);
    let values: Vec<_> = (0..4)
        .map(|_| {
            let x = query.alloc_xreg(class);
            query.set_value_desc(x, ty);
            x
        })
        .collect();
    ctx.machine
        .lowering()
        .has_declared_rule(&Opcode::Fma, &values[..3], &values[3..], &query)
}

struct Parts {
    mantissa: Value,
    exponent: Value,
    sign: Value,
    zero: Value,
    inf: Value,
    nan: Value,
}

/// 有限和以“幅值乘以 2 的指数次方”表示；sticky 记录最低位以下的正残差。
struct FiniteSum {
    magnitude: Value,
    exponent: Value,
    sticky: Value,
    sign: Value,
}

fn parts(e: &mut Emit<'_>, input: Value, raw: TypeId, work: TypeId, fmt: FloatFmt) -> Parts {
    let bits = e.reinterpret(input, raw);
    let n = e.f.types.scalar_bits(work).unwrap();
    let m = u32::from(fmt.mant_bits);
    let raw_zero = e.constant(0, raw);
    let magnitude_mask = e.mask(u32::from(fmt.total_bits()) - 1, raw);
    let magnitude = e.binary(Opcode::Band, bits, magnitude_mask, raw);
    let zero = e.compare(IntCC::Eq, magnitude, raw_zero);
    let sign_mask = e.pow2(u32::from(fmt.total_bits()) - 1, raw);
    let sign = e.binary(Opcode::Band, bits, sign_mask, raw);
    let sign = e.compare(IntCC::Ne, sign, raw_zero);
    let bits = e.resize(magnitude, work, false);
    let shift = e.constant(m, work);
    let exponent = e.binary(Opcode::Ushr, bits, shift, work);
    let max_exp = e.mask(u32::from(fmt.exp_bits), work);
    let special = e.compare(IntCC::Eq, exponent, max_exp);
    let mask = e.mask(m, work);
    let fraction = e.binary(Opcode::Band, bits, mask, work);
    let nil = e.constant(0, work);
    let fraction_zero = e.compare(IntCC::Eq, fraction, nil);
    let fraction_nonzero = e.compare(IntCC::Ne, fraction, nil);
    let inf = e.binary(Opcode::Band, special, fraction_zero, TypeId::BOOL);
    let nan = e.binary(Opcode::Band, special, fraction_nonzero, TypeId::BOOL);
    let normal = e.compare(IntCC::Ne, exponent, nil);
    let hidden = e.pow2(m, work);
    let hidden = e.select(normal, hidden, nil, work);
    let mantissa = e.binary(Opcode::Bor, fraction, hidden, work);
    let one = e.constant(1, work);
    let exponent = e.select(normal, exponent, one, work);
    let bias = e.mask(u32::from(fmt.exp_bits) - 1, work);
    let exponent = e.binary(Opcode::Isub, exponent, bias, work);
    let leading = e.value(Opcode::Clz, &[mantissa], &[], work);
    let offset = e.constant(n - 1 - m, work);
    let leading = e.binary(Opcode::Isub, leading, offset, work);
    let mantissa = e.binary(Opcode::Ishl, mantissa, leading, work);
    let exponent = e.binary(Opcode::Isub, exponent, leading, work);
    Parts {
        mantissa,
        exponent,
        sign,
        zero,
        inf,
        nan,
    }
}

/// 所有候选移位均合法，包括 Select 丢弃的一侧和超过计算肢宽度的指数差。
fn shift_right(e: &mut Emit<'_>, value: Value, count: Value, work: TypeId) -> (Value, Value) {
    let n = e.f.types.scalar_bits(work).unwrap();
    let width = e.constant(n, work);
    let outside = e.compare(IntCC::Uge, count, width);
    let limit = e.constant(n - 1, work);
    let safe = e.select(outside, limit, count, work);
    let one = e.constant(1, work);
    let unit = e.binary(Opcode::Ishl, one, safe, work);
    let mask = e.binary(Opcode::Isub, unit, one, work);
    let remainder = e.binary(Opcode::Band, value, mask, work);
    let remainder = e.select(outside, value, remainder, work);
    let zero = e.constant(0, work);
    let sticky = e.compare(IntCC::Ne, remainder, zero);
    let shifted = e.binary(Opcode::Ushr, value, safe, work);
    (e.select(outside, zero, shifted, work), sticky)
}

fn lower(
    e: &mut Emit<'_>,
    args: [Value; 3],
    target: TypeId,
    raw: TypeId,
    work: TypeId,
    fmt: FloatFmt,
) -> Value {
    let [x, y, z] = args.map(|input| parts(e, input, raw, work, fmt));
    let m = u32::from(fmt.mant_bits);
    let zero = e.constant(0, work);
    let prod_sign = e.binary(Opcode::Bxor, x.sign, y.sign, TypeId::BOOL);
    let same_sign = e.compare(IntCC::Eq, prod_sign, z.sign);
    let product = e.binary(Opcode::Imul, x.mantissa, y.mantissa, work);
    let prod_exp = e.binary(Opcode::Iadd, x.exponent, y.exponent, work);
    let two_m = e.constant(2 * m, work);
    let prod_exp = e.binary(Opcode::Isub, prod_exp, two_m, work);
    let extra = e.constant(m + 2, work);
    let z_mantissa = e.binary(Opcode::Ishl, z.mantissa, extra, work);
    let z_exp = e.binary(Opcode::Isub, z.exponent, extra, work);
    let mantissa_bits = e.constant(m, work);
    let z_exp = e.binary(Opcode::Isub, z_exp, mantissa_bits, work);
    // 零不应把非零项对齐到一个虚构指数，尤其是结果将下溢为带符号零时。
    let prod_zero = e.binary(Opcode::Bor, x.zero, y.zero, TypeId::BOOL);
    let prod_exp = e.select(prod_zero, z_exp, prod_exp, work);
    let z_exp = e.select(z.zero, prod_exp, z_exp, work);
    let prod_shifted = e.compare(IntCC::Slt, prod_exp, z_exp);
    let z_shifted = e.compare(IntCC::Slt, z_exp, prod_exp);
    let prod_count = e.binary(Opcode::Isub, z_exp, prod_exp, work);
    let prod_count = e.select(prod_shifted, prod_count, zero, work);
    let z_count = e.binary(Opcode::Isub, prod_exp, z_exp, work);
    let z_count = e.select(z_shifted, z_count, zero, work);
    let exponent = e.select(prod_shifted, z_exp, prod_exp, work);
    let (product, prod_sticky) = shift_right(e, product, prod_count, work);
    let (z_mantissa, z_sticky) = shift_right(e, z_mantissa, z_count, work);
    let sticky = e.binary(Opcode::Bor, prod_sticky, z_sticky, TypeId::BOOL);
    let dominant = e.compare(IntCC::Uge, product, z_mantissa);
    let corrected_z = e.resize(z_sticky, work, false);
    let corrected_z = e.binary(Opcode::Iadd, z_mantissa, corrected_z, work);
    let corrected_prod = e.resize(prod_sticky, work, false);
    let corrected_prod = e.binary(Opcode::Iadd, product, corrected_prod, work);
    let positive = e.binary(Opcode::Isub, product, corrected_z, work);
    let negative = e.binary(Opcode::Isub, z_mantissa, corrected_prod, work);
    let difference = e.select(dominant, positive, negative, work);
    let sum = e.binary(Opcode::Iadd, product, z_mantissa, work);
    let magnitude = e.select(same_sign, sum, difference, work);
    let sign = e.select(dominant, prod_sign, z.sign, TypeId::BOOL);
    let sign = e.select(same_sign, prod_sign, sign, TypeId::BOOL);
    let empty = e.compare(IntCC::Eq, magnitude, zero);
    let both_negative = e.binary(Opcode::Band, prod_sign, z.sign, TypeId::BOOL);
    let sign = e.select(empty, both_negative, sign, TypeId::BOOL);
    let result = pack(
        e,
        FiniteSum {
            magnitude,
            exponent,
            sticky,
            sign,
        },
        raw,
        work,
        fmt,
    );
    let prod_inf = e.binary(Opcode::Bor, x.inf, y.inf, TypeId::BOOL);
    let prod_invalid = e.binary(Opcode::Band, prod_inf, prod_zero, TypeId::BOOL);
    let opposite = e.compare(IntCC::Ne, prod_sign, z.sign);
    let inf_cancel = e.binary(Opcode::Band, prod_inf, z.inf, TypeId::BOOL);
    let inf_cancel = e.binary(Opcode::Band, inf_cancel, opposite, TypeId::BOOL);
    let nan = e.binary(Opcode::Bor, x.nan, y.nan, TypeId::BOOL);
    let nan = e.binary(Opcode::Bor, nan, z.nan, TypeId::BOOL);
    let nan = e.binary(Opcode::Bor, nan, prod_invalid, TypeId::BOOL);
    let nan = e.binary(Opcode::Bor, nan, inf_cancel, TypeId::BOOL);
    let max_exp = e.mask(u32::from(fmt.exp_bits), raw);
    let shift = e.constant(m, raw);
    let infinity = e.binary(Opcode::Ishl, max_exp, shift, raw);
    let quiet = e.pow2(m - 1, raw);
    let quiet_nan = e.binary(Opcode::Bor, infinity, quiet, raw);
    let inf_sign = e.select(prod_inf, prod_sign, z.sign, TypeId::BOOL);
    let signed_inf = signed(e, infinity, inf_sign, raw, fmt);
    let any_inf = e.binary(Opcode::Bor, prod_inf, z.inf, TypeId::BOOL);
    let result = e.select(any_inf, signed_inf, result, raw);
    let result = e.select(nan, quiet_nan, result, raw);
    e.reinterpret(result, target)
}

fn signed(e: &mut Emit<'_>, value: Value, sign: Value, raw: TypeId, fmt: FloatFmt) -> Value {
    let zero = e.constant(0, raw);
    let mask = e.pow2(u32::from(fmt.total_bits()) - 1, raw);
    let mask = e.select(sign, mask, zero, raw);
    e.binary(Opcode::Bor, value, mask, raw)
}

/// 正规数和次正规数共享同一个舍入出口；在次正规边界进位可以形成最小正规数。
fn pack(e: &mut Emit<'_>, sum: FiniteSum, raw: TypeId, work: TypeId, fmt: FloatFmt) -> Value {
    let FiniteSum {
        magnitude,
        exponent,
        sticky,
        sign,
    } = sum;
    let n = e.f.types.scalar_bits(work).unwrap();
    let m = u32::from(fmt.mant_bits);
    let zero = e.constant(0, work);
    let one = e.constant(1, work);
    let empty = e.compare(IntCC::Eq, magnitude, zero);
    let leading = e.value(Opcode::Clz, &[magnitude], &[], work);
    let leading = e.select(empty, zero, leading, work);
    let normalized = e.binary(Opcode::Ishl, magnitude, leading, work);
    let sticky = e.resize(sticky, work, false);
    let normalized = e.binary(Opcode::Bor, normalized, sticky, work);
    let top = e.constant(n - 1, work);
    let exponent = e.binary(Opcode::Iadd, exponent, top, work);
    let exponent = e.binary(Opcode::Isub, exponent, leading, work);
    let bias = e.mask(u32::from(fmt.exp_bits) - 1, work);
    let min_exp = e.binary(Opcode::Isub, one, bias, work);
    let subnormal = e.compare(IntCC::Slt, exponent, min_exp);
    let extra = e.binary(Opcode::Isub, min_exp, exponent, work);
    let extra = e.select(subnormal, extra, zero, work);
    let base = e.constant(n - 1 - m, work);
    let count = e.binary(Opcode::Iadd, base, extra, work);
    let (significant, _) = shift_right(e, normalized, count, work);
    let width = e.constant(n, work);
    let outside = e.compare(IntCC::Uge, count, width);
    let beyond = e.compare(IntCC::Ugt, count, width);
    let last = e.constant(n - 1, work);
    let safe = e.select(outside, last, count, work);
    let unit = e.binary(Opcode::Ishl, one, safe, work);
    let mask = e.binary(Opcode::Isub, unit, one, work);
    let remainder = e.binary(Opcode::Band, normalized, mask, work);
    let remainder = e.select(outside, normalized, remainder, work);
    let half_count = e.binary(Opcode::Isub, count, one, work);
    let half_count = e.select(outside, last, half_count, work);
    let half = e.binary(Opcode::Ishl, one, half_count, work);
    let above = e.compare(IntCC::Ugt, remainder, half);
    let tie = e.compare(IntCC::Eq, remainder, half);
    let odd = e.binary(Opcode::Band, significant, one, work);
    let odd = e.compare(IntCC::Ne, odd, zero);
    let tie = e.binary(Opcode::Band, tie, odd, TypeId::BOOL);
    let increment = e.binary(Opcode::Bor, above, tie, TypeId::BOOL);
    let no_increment = e.constant(0, TypeId::BOOL);
    let increment = e.select(beyond, no_increment, increment, TypeId::BOOL);
    let increment = e.resize(increment, work, false);
    let significant = e.binary(Opcode::Iadd, significant, increment, work);
    let p = e.constant(m + 1, work);
    let carry = e.binary(Opcode::Ushr, significant, p, work);
    let rounded = e.binary(Opcode::Ushr, significant, carry, work);
    let normal_exp = e.binary(Opcode::Iadd, exponent, bias, work);
    let normal_exp = e.binary(Opcode::Iadd, normal_exp, carry, work);
    let mantissa_bits = e.constant(m, work);
    let sub_exp = e.binary(Opcode::Ushr, significant, mantissa_bits, work);
    let encoded_exp = e.select(subnormal, sub_exp, normal_exp, work);
    let max_exp = e.mask(u32::from(fmt.exp_bits), work);
    let overflow = e.compare(IntCC::Sge, encoded_exp, max_exp);
    let encoded_exp = e.binary(Opcode::Ishl, encoded_exp, mantissa_bits, work);
    let fraction_mask = e.mask(m, work);
    let fraction = e.binary(Opcode::Band, rounded, fraction_mask, work);
    let result = e.binary(Opcode::Bor, encoded_exp, fraction, work);
    let infinity = e.binary(Opcode::Ishl, max_exp, mantissa_bits, work);
    let result = e.select(overflow, infinity, result, work);
    let result = e.select(empty, zero, result, work);
    let result = e.resize(result, raw, false);
    signed(e, result, sign, raw, fmt)
}

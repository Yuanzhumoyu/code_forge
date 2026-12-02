//! 精确的二进制 fmod：在整数有效数上求余，避免浮点商溢出及乘回时的舍入。
//!
//! 每轮先至多减一次除数，再左移余数并降低指数。余数始终小于两倍除数，
//! 因而只需尾数位数加二个工作位；源格式至少有两个指数位，原始位载体足够。
//! 零、无穷和 NaN 在进入循环前分流，有限结果的符号始终来自被除数。
use super::emit::Emit;
use super::{ChangeSet, IrSize, LegalizeCtx, LegalizePass};
use crate::TargetMachine;
use forge_ir::*;

#[cfg(test)]
mod tests;

pub(crate) fn handles(op: Opcode) -> bool {
    op == Opcode::Frem
}

pub(crate) struct FloatRemainderPass;
impl<M: TargetMachine> LegalizePass<M> for FloatRemainderPass {
    fn name(&self) -> &'static str {
        "float-remainder"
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
        lower(f, at)?;
    }
    Ok(IrSize::of(f).delta_to(before, false))
}

fn lower(f: &mut Function, at: Inst) -> Result<(), IrError> {
    let d = f.dfg.inst_data(at).clone();
    let ([a, b], [output]) = (d.operands.as_slice(), d.results.as_slice()) else {
        return Err(IrError::Semantic(
            "float remainder requires two operands and one result".into(),
        ));
    };
    let ty = f
        .dfg
        .value_type(*output)
        .ok_or_else(|| IrError::Semantic("untyped float remainder result".into()))?;
    if d.operands.iter().any(|v| f.dfg.value_type(*v) != Some(ty)) {
        return Err(IrError::Semantic(
            "float remainder requires matching types".into(),
        ));
    }
    let fmt = match f.types.borrow().get(ty) {
        TypeEntry::Float { fmt } => *fmt,
        _ => {
            return Err(IrError::Semantic(
                "float remainder requires scalar floats".into(),
            ));
        }
    };
    let bits = u32::from(
        fmt.checked_total_bits()
            .ok_or_else(|| IrError::Semantic("invalid float remainder format".into()))?,
    );
    if bits > super::wide_split::MAX_WIDE_BITS {
        return Err(super::wide_shape_unsupported(
            "float remainder format exceeds the integer carrier",
        ));
    }
    let m = u32::from(fmt.mant_bits);
    let raw_ty = f.types.int_ty(bits);
    // 指数可能因次正规化变负；计数位宽既能容纳源指数，也能容纳尾数位数。
    // 它独立于指针和物理计算肢，后续同样通过 WideSplit 拆分。
    let count_bits = (u32::from(fmt.exp_bits) + 2).max(u32::BITS - m.leading_zeros() + 2);
    let count_ty = f.types.int_ty(count_bits);
    let continuation = f.split_block_before(at);
    let (start, _) = f.insert_block_before(continuation, &[]);
    let (body, p) = f.insert_block_before(continuation, &[raw_ty, count_ty]);
    let (finish, r) = f.insert_block_before(continuation, &[raw_ty]);
    let (pack, _) = f.insert_block_before(continuation, &[]);
    let (join, result) = f.insert_block_before(continuation, &[raw_ty]);
    let mut e = Emit::end(f, d.block, at);
    let zero = e.constant(0, raw_ty);
    let one = e.constant(1, raw_ty);
    let sign_mask = e.pow2(bits - 1, raw_ty);
    let magnitude_mask = e.mask(bits - 1, raw_ty);
    let raw_a = e.reinterpret(*a, raw_ty);
    let raw_b = e.reinterpret(*b, raw_ty);
    let sign = e.binary(Opcode::Band, raw_a, sign_mask, raw_ty);
    let a = e.binary(Opcode::Band, raw_a, magnitude_mask, raw_ty);
    let b = e.binary(Opcode::Band, raw_b, magnitude_mask, raw_ty);
    let infinity = e.big(
        ((Big::from_u64(1) << usize::from(fmt.exp_bits)) - Big::from_u64(1)) << m as usize,
        raw_ty,
    );
    let nan_bit = e.pow2(m - 1, raw_ty);
    let nan = e.binary(Opcode::Bor, infinity, nan_bit, raw_ty);
    let a_special = e.compare(IntCC::Uge, a, infinity);
    let b_nan = e.compare(IntCC::Ugt, b, infinity);
    let b_zero = e.compare(IntCC::Eq, b, zero);
    let invalid = e.binary(Opcode::Bor, a_special, b_nan, TypeId::BOOL);
    let invalid = e.binary(Opcode::Bor, invalid, b_zero, TypeId::BOOL);
    let less = e.compare(IntCC::Ult, a, b);
    let equal = e.compare(IntCC::Eq, a, b);
    let small = e.binary(Opcode::Bor, less, equal, TypeId::BOOL);
    let bypass = e.binary(Opcode::Bor, invalid, small, TypeId::BOOL);
    let quick = e.select(equal, sign, raw_a, raw_ty);
    let quick = e.select(invalid, nan, quick, raw_ty);
    e.branch(bypass, join, [quick], start, []);

    e.set_block(start);
    let mantissa_shift = e.constant(m, raw_ty);
    let fraction_mask = e.mask(m, raw_ty);
    let hidden = e.pow2(m, raw_ty);
    let excess = e.constant(bits - 1 - m, raw_ty);
    let count_one = e.constant(1, count_ty);
    let count_zero = e.constant(0, count_ty);
    let mut normalize = |value| {
        let exponent = e.binary(Opcode::Ushr, value, mantissa_shift, raw_ty);
        let fraction = e.binary(Opcode::Band, value, fraction_mask, raw_ty);
        let subnormal = e.compare(IntCC::Eq, exponent, zero);
        let leading = e.select(subnormal, zero, hidden, raw_ty);
        let significand = e.binary(Opcode::Bor, fraction, leading, raw_ty);
        let leading_zeros = e.value(Opcode::Clz, &[significand], &[], raw_ty);
        let shift = e.binary(Opcode::Isub, leading_zeros, excess, raw_ty);
        let normalized = e.binary(Opcode::Ishl, significand, shift, raw_ty);
        let exponent = e.select(subnormal, one, exponent, raw_ty);
        let exponent = e.resize(exponent, count_ty, false);
        let shift = e.resize(shift, count_ty, false);
        let exponent = e.binary(Opcode::Isub, exponent, shift, count_ty);
        (normalized, exponent)
    };
    let (a_sig, a_exp) = normalize(a);
    let (b_sig, b_exp) = normalize(b);
    e.jump(body, [a_sig, a_exp]);

    e.set_block(body);
    let ge = e.compare(IntCC::Uge, p[0], b_sig);
    let difference = e.binary(Opcode::Isub, p[0], b_sig, raw_ty);
    let remainder = e.select(ge, difference, p[0], raw_ty);
    let shifted = e.binary(Opcode::Ishl, remainder, one, raw_ty);
    let next_exp = e.binary(Opcode::Isub, p[1], count_one, count_ty);
    let more = e.compare(IntCC::Sgt, p[1], b_exp);
    let nonzero = e.compare(IntCC::Ne, remainder, zero);
    // 余数已经为零时可以立即结束；否则每轮指数下降，直到与除数对齐。
    let again = e.binary(Opcode::Band, more, nonzero, TypeId::BOOL);
    e.branch(again, body, [shifted, next_exp], finish, [remainder]);

    e.set_block(finish);
    let is_zero = e.compare(IntCC::Eq, r[0], zero);
    e.branch(is_zero, join, [sign], pack, []);
    e.set_block(pack);
    let leading_zeros = e.value(Opcode::Clz, &[r[0]], &[], raw_ty);
    let shift = e.binary(Opcode::Isub, leading_zeros, excess, raw_ty);
    let significand = e.binary(Opcode::Ishl, r[0], shift, raw_ty);
    let shift = e.resize(shift, count_ty, false);
    let exponent = e.binary(Opcode::Isub, b_exp, shift, count_ty);
    let normal = e.compare(IntCC::Sgt, exponent, count_zero);
    let fraction = e.binary(Opcode::Band, significand, fraction_mask, raw_ty);
    let encoded_exp = e.resize(exponent, raw_ty, false);
    let encoded_exp = e.binary(Opcode::Ishl, encoded_exp, mantissa_shift, raw_ty);
    let normal_bits = e.binary(Opcode::Bor, encoded_exp, fraction, raw_ty);
    // 精确余数仍是最小次正规单位的整数倍，因此重新编码不丢失有效位。
    // Select 两侧均会求值：正规分支把无关的右移量置零，避免负指数回绕。
    let sub_shift = e.binary(Opcode::Isub, count_one, exponent, count_ty);
    let sub_shift = e.select(normal, count_zero, sub_shift, count_ty);
    let sub_bits = e.binary(Opcode::Ushr, significand, sub_shift, raw_ty);
    let magnitude = e.select(normal, normal_bits, sub_bits, raw_ty);
    let packed = e.binary(Opcode::Bor, sign, magnitude, raw_ty);
    e.jump(join, [packed]);

    e.set_block(join);
    let value = e.reinterpret(result[0], ty);
    e.jump(continuation, []);
    e.f.replace_all_uses(*output, value);
    e.f.tombstone_inst(at);
    Ok(())
}

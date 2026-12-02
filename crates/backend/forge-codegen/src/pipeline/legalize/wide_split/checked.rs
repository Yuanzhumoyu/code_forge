//! 检查算术与普通算术共享目标计算肢；不使用宿主位宽或 ISA 的隐式标志。
use super::*;

pub(crate) fn is_checked(op: Opcode) -> bool {
    matches!(
        op,
        Opcode::UaddOverflow
            | Opcode::SaddOverflow
            | Opcode::UsubOverflow
            | Opcode::SsubOverflow
            | Opcode::UmulOverflow
            | Opcode::SmulOverflow
    )
}

/// 返回 (模 2^bits 的数值, 精确数学结果是否超出表示区间)。
pub(super) fn lower(
    e: &mut LimbEmitter<'_>,
    anchor: Inst,
    a: &Limbs,
    b: &Limbs,
    w: u32,
    bits: u32,
    op: Opcode,
) -> (Limbs, Value) {
    let signed = matches!(
        op,
        Opcode::SaddOverflow | Opcode::SsubOverflow | Opcode::SmulOverflow
    );
    if matches!(op, Opcode::UmulOverflow | Opcode::SmulOverflow) {
        // N 位输入的精确乘积装进 2N 位。2N 仅决定局部肢数组大小，
        // 不创建双倍宽的 IR 类型，也不把合法输入上限从 4096 减半。
        let full_bits = 2 * bits;
        let a = arith::resize_limbs(e, anchor, a, w, bits, full_bits, signed);
        let b = arith::resize_limbs(e, anchor, b, w, bits, full_bits, signed);
        let full = mul_limbs(e, anchor, &a, &b, w, full_bits);
        let low = arith::resize_limbs(e, anchor, &full, w, full_bits, bits, false);
        // 低 N 位按原符号性恢复后等于完整乘积，当且仅当精确结果可表示。
        // 同样适用于 i1（有符号区间 [-1,0]）和不足一肢的源类型。
        let restored = arith::resize_limbs(e, anchor, &low, w, bits, full_bits, signed);
        let flag = compare(e, anchor, &full, &restored, IntCC::Ne, w, full_bits);
        return (low, flag);
    }
    let add = matches!(op, Opcode::UaddOverflow | Opcode::SaddOverflow);
    let result = add_sub(e, anchor, a, b, w, bits, add);
    let flag = if signed {
        // 加法仅在输入同号而结果异号时溢出；减法仅在输入异号且结果与 a 异号时溢出。
        // 只需观察顶肢的有效符号位，不能用补零载体的最高位。
        let top = result.len() - 1;
        let ty = e.limb_ty(w);
        let (first_a, first_b, second_a) = if add {
            (a[top], result[top], b[top])
        } else {
            (a[top], b[top], a[top])
        };
        let first = e.emit_before(anchor, Opcode::Bxor, &[first_a, first_b], &[], ty);
        let second = e.emit_before(anchor, Opcode::Bxor, &[second_a, result[top]], &[], ty);
        let both = e.emit_before(anchor, Opcode::Band, &[first, second], &[], ty);
        let sign = e.iconst_in(anchor, u64::from(arith::top_valid_bits(bits, w) - 1), w);
        let bit = e.emit_before(anchor, Opcode::Ushr, &[both, sign], &[], ty);
        e.emit_before(anchor, Opcode::Ireduce, &[bit], &[], TypeId::BOOL)
    } else {
        let (x, y) = if add { (&result, a) } else { (a, b) };
        compare(e, anchor, x, y, IntCC::Ult, w, bits)
    };
    (result, flag)
}

//! 饱和算术复用检查算术的精确溢出条件，边界由源整数位宽逐肢构造。
use super::*;

pub(crate) fn handles(op: Opcode) -> bool {
    matches!(
        op,
        Opcode::SaddSat | Opcode::SsubSat | Opcode::UaddSat | Opcode::UsubSat
    )
}

pub(super) fn lower(
    e: &mut LimbEmitter<'_>,
    anchor: Inst,
    a: &Limbs,
    b: &Limbs,
    w: u32,
    bits: u32,
    op: Opcode,
) -> Limbs {
    let checked_op = match op {
        Opcode::SaddSat => Opcode::SaddOverflow,
        Opcode::SsubSat => Opcode::SsubOverflow,
        Opcode::UaddSat => Opcode::UaddOverflow,
        Opcode::UsubSat => Opcode::UsubOverflow,
        _ => unreachable!(),
    };
    let (result, overflow) = checked::lower(e, anchor, a, b, w, bits, checked_op);
    let signed = matches!(op, Opcode::SaddSat | Opcode::SsubSat);
    let ty = e.limb_ty(w);
    let top_bits = arith::top_valid_bits(bits, w);
    let top = result.len() - 1;
    let negative = if signed {
        let shift = e.iconst_in(anchor, u64::from(top_bits - 1), w);
        let sign = e.emit_before(anchor, Opcode::Ushr, &[a[top], shift], &[], ty);
        Some(e.emit_before(anchor, Opcode::Ireduce, &[sign], &[], TypeId::BOOL))
    } else {
        None
    };
    let mut boundary = Limbs::new();
    for k in 0..result.len() {
        let valid = if k == top { top_bits } else { w };
        let max = mask_of(valid);
        let limb = if let Some(negative) = negative {
            // 最小有符号值仅符号位为一，最大值是其在源位宽内的补码。
            // 包括 i1 的 [-1, 0]，不依赖宿主、指针或对象端序。
            let min = if k == top { 1u64 << (valid - 1) } else { 0 };
            let lo = e.iconst_in(anchor, min, w);
            let hi = e.iconst_in(anchor, max ^ min, w);
            e.select(anchor, negative, lo, hi, ty)
        } else {
            e.iconst_in(anchor, if op == Opcode::UaddSat { max } else { 0 }, w)
        };
        boundary.push(limb);
    }
    select_wide(e, anchor, overflow, &boundary, &result, w, bits)
}

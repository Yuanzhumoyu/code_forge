//! 位计数使用计算肢的基本位运算；累加器独立按最大计数选肢数。
use super::*;

/// 一肢置位计数。每级合并相邻 bit 分组，部分分组补零，不依赖 Popcnt 指令。
fn popcount(e: &mut LimbEmitter<'_>, at: Inst, mut value: Value, w: u32) -> Value {
    let ty = e.limb_ty(w);
    let mut step = 1;
    while step < w {
        let mut mask = 0u64;
        for bit in 0..w {
            if bit % (2 * step) < step {
                mask |= 1u64 << bit;
            }
        }
        let mask = e.iconst_in(at, mask, w);
        let amount = e.iconst_in(at, u64::from(step), w);
        let lo = e.emit_before(at, Opcode::Band, &[value, mask], &[], ty);
        let hi = e.emit_before(at, Opcode::Ushr, &[value, amount], &[], ty);
        let hi = e.emit_before(at, Opcode::Band, &[hi, mask], &[], ty);
        value = e.emit_before(at, Opcode::Iadd, &[lo, hi], &[], ty);
        step *= 2;
    }
    value
}

/// 当前肢只数 valid 个有效位；短顶肢的补零不得进入计数。
fn local_count(
    e: &mut LimbEmitter<'_>,
    at: Inst,
    mut value: Value,
    w: u32,
    valid: u32,
    op: Opcode,
) -> Value {
    let ty = e.limb_ty(w);
    if op != Opcode::Popcnt {
        // Clz 把最高置位以下全部填 1；Ctz 把最低置位以上全部填 1。
        // valid - popcount 即零的连续前缀长度，零输入自然返回 valid。
        let shift = if op == Opcode::Clz {
            Opcode::Ushr
        } else {
            Opcode::Ishl
        };
        let mut step = 1;
        while step < valid {
            let amount = e.iconst_in(at, u64::from(step), w);
            let other = e.emit_before(at, shift, &[value, amount], &[], ty);
            value = e.emit_before(at, Opcode::Bor, &[value, other], &[], ty);
            step *= 2;
        }
    }
    value = arith::normalize_top(e, at, value, valid, w);
    let count = popcount(e, at, value, w);
    if op == Opcode::Popcnt {
        count
    } else {
        let limit = e.iconst_in(at, u64::from(valid), w);
        e.emit_before(at, Opcode::Isub, &[limit, count], &[], ty)
    }
}

pub(super) fn lower(
    e: &mut LimbEmitter<'_>,
    at: Inst,
    a: &Limbs,
    w: u32,
    bits: u32,
    op: Opcode,
) -> Limbs {
    // 最大结果是 bits，需要 floor(log2(bits))+1 位。W=8、i1024 的计数可达
    // 1024，必须跨肢进位；不能因单肢装不下而截断或借用固定 i32/i64。
    let count_bits = u32::BITS - bits.leading_zeros();
    let count_len = limb_count(count_bits, w);
    let zero = e.iconst_in(at, 0, w);
    let mut result: Limbs = std::iter::repeat_n(zero, count_len).collect();
    let mut prefix_zero = e.emit_before(
        at,
        Opcode::Icmp,
        &[zero, zero],
        &[Immediate::IntCC(IntCC::Eq)],
        TypeId::BOOL,
    );
    for position in 0..a.len() {
        let k = if op == Opcode::Clz {
            a.len() - 1 - position
        } else {
            position
        };
        let valid = if k + 1 == a.len() {
            arith::top_valid_bits(bits, w)
        } else {
            w
        };
        let local = local_count(e, at, a[k], w, valid, op);
        let mut term: Limbs = std::iter::repeat_n(zero, count_len).collect();
        term[0] = local;
        let sum = add_sub(e, at, &result, &term, w, count_bits, true);
        if op == Opcode::Popcnt {
            result = sum;
        } else {
            result = select_wide(e, at, prefix_zero, &sum, &result, w, count_bits);
            let this_zero = e.emit_before(
                at,
                Opcode::Icmp,
                &[a[k], zero],
                &[Immediate::IntCC(IntCC::Eq)],
                TypeId::BOOL,
            );
            prefix_zero = e.emit_before(
                at,
                Opcode::Band,
                &[prefix_zero, this_zero],
                &[],
                TypeId::BOOL,
            );
        }
    }
    arith::resize_limbs(e, at, &result, w, count_bits, bits, false)
}

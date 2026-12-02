//! `Icmp` 的 n 肢字典序比较。
//!
//! 布尔中间值扩为目标计算肢再组合，末尾还原成 i1；通道宽度随 W 变化。

use super::*;
use forge_ir::IntCC;

/// 字典序比较：`Eq/Ne` 全部肢相等；`< <= > >=` 从顶肢往下定胜负。
pub(super) fn compare(
    e: &mut LimbEmitter<'_>,
    anchor: Inst,
    a: &Limbs,
    b: &Limbs,
    cc: IntCC,
    w: u32,
    bits: u32,
) -> Value {
    let n = limb_count(bits, w);
    let t = e.limb_ty(w);
    let zero = e.iconst_in(anchor, 0, w);
    let eq_of = |e: &mut LimbEmitter<'_>, k: usize| -> Value {
        let eq = e.emit_before(
            anchor,
            Opcode::Icmp,
            &[a[k], b[k]],
            &[Immediate::IntCC(IntCC::Eq)],
            TypeId::BOOL,
        );
        e.zext_bool(anchor, eq, w)
    };

    if matches!(cc, IntCC::Eq | IntCC::Ne) {
        let mut acc = eq_of(e, 0);
        for k in 1..n {
            let f = eq_of(e, k);
            acc = e.emit_before(anchor, Opcode::Band, &[acc, f], &[], t);
        }
        let fin = if cc == IntCC::Eq {
            IntCC::Ne
        } else {
            IntCC::Eq
        };
        return e.emit_before(
            anchor,
            Opcode::Icmp,
            &[acc, zero],
            &[Immediate::IntCC(fin)],
            TypeId::BOOL,
        );
    }

    // 严格大于 = OR_k (eq_higher(k) & (a_k > b_k))。高肢相等时必须继续比较低肢，
    // 不能用 >= 提前决定结果；例如 5 与 7 的高肢都为 0。
    // 全部关系由 gt 和全肢相等 eq 派生：
    //   > → gt；>= → gt|eq；< → !(gt|eq)；<= → !gt。
    let signed = matches!(cc, IntCC::Sgt | IntCC::Sge | IntCC::Slt | IntCC::Sle);
    // 翻转有效符号位后，负数区间排在非负数之前，两个区间内部的无符号顺序不变。
    // 顶肢按有效位数补零，符号位是 valid - 1，未必是 W - 1；直接用 W 位
    // 有符号比较会把短顶肢中的负数当作正数。此变换也不要求更宽的原生寄存器。
    let sign_mask =
        signed.then(|| e.iconst_in(anchor, 1u64 << (arith::top_valid_bits(bits, w) - 1), w));
    let mut gt: Option<Value> = None; // 严格大于（W 位标志 0/1）
    let mut alleq: Option<Value> = None; // 更高肢是否全相等
    for k in (0..n).rev() {
        let (mut lhs, mut rhs) = (a[k], b[k]);
        if k == n - 1
            && let Some(mask) = sign_mask
        {
            lhs = e.emit_before(anchor, Opcode::Bxor, &[lhs, mask], &[], t);
            rhs = e.emit_before(anchor, Opcode::Bxor, &[rhs, mask], &[], t);
        }
        let ck = e.emit_before(
            anchor,
            Opcode::Icmp,
            &[lhs, rhs],
            &[Immediate::IntCC(IntCC::Ugt)],
            TypeId::BOOL,
        );
        let fk = e.zext_bool(anchor, ck, w);
        let feq = eq_of(e, k);
        gt = Some(match (gt, alleq) {
            (None, None) => fk,
            (Some(r), Some(q)) => {
                let term = e.emit_before(anchor, Opcode::Band, &[q, fk], &[], t);
                e.emit_before(anchor, Opcode::Bor, &[r, term], &[], t)
            }
            _ => unreachable!(),
        });
        alleq = Some(match alleq {
            None => feq,
            Some(q) => e.emit_before(anchor, Opcode::Band, &[q, feq], &[], t),
        });
    }
    let gt_v = gt.expect("n ≥ 1");
    let eq_all = alleq.expect("n ≥ 1");
    let out = match cc {
        IntCC::Sgt | IntCC::Ugt => gt_v,
        IntCC::Sge | IntCC::Uge => e.emit_before(anchor, Opcode::Bor, &[gt_v, eq_all], &[], t),
        IntCC::Slt | IntCC::Ult => {
            // a < b ⟺ !(a >= b)
            let o = e.emit_before(anchor, Opcode::Bor, &[gt_v, eq_all], &[], t);
            let nz = e.emit_before(
                anchor,
                Opcode::Icmp,
                &[o, zero],
                &[Immediate::IntCC(IntCC::Eq)],
                TypeId::BOOL,
            );
            return nz;
        }
        IntCC::Sle | IntCC::Ule => {
            // a <= b ⟺ !(a > b)
            let nz = e.emit_before(
                anchor,
                Opcode::Icmp,
                &[gt_v, zero],
                &[Immediate::IntCC(IntCC::Eq)],
                TypeId::BOOL,
            );
            return nz;
        }
        _ => unreachable!("Eq/Ne 已在上面处理"),
    };
    e.emit_before(
        anchor,
        Opcode::Icmp,
        &[out, zero],
        &[Immediate::IntCC(IntCC::Ne)],
        TypeId::BOOL,
    )
}

//! 宽值乘法：半肢基数的逐行乘加（任意肢数 n）。
//!
//! 关键点：取子肢宽度 `s = W/2`，两个 `s` 位子肢之积 < `2^(2s) = 2^W`，所以一条 `imul`
//! 的结果寄存器里**同时**装着低半与高半（`lo = p & mask_s`、`hi = p >> s`）——
//! 不需要"乘法高位"指令，也不需要 libcall。
//!
//! 复杂度 `O(n²)`：把 a、b 各展开成 `2n` 个子肢，每次乘加立即保存低半与进位，
//! 最后把相邻两个子肢拼回一个 `W` 位肢。不能累完整列再提取进位：
//! 列长随 n 增长，在 8/16 位计算肢上尤其容易超过累加器容量。

use super::arith::{normalize_top, top_valid_bits};
use super::*;

/// 两肢模乘：最高两项交叉积只取低 W 位，不为已经截断的列生成 IR。
/// 以半肢基数 B=2^(W/2) 求 a[0]*b[0] 的高字，再加上两个交叉积。
/// 两次半肢乘加至多为 (B-1)²+(B-1)，不需要双宽类型或 ISA 的乘高指令。
fn mul_two_limbs(
    e: &mut LimbEmitter<'_>,
    anchor: Inst,
    a: &Limbs,
    b: &Limbs,
    w: u32,
    bits: u32,
) -> Limbs {
    let ty = e.limb_ty(w);
    let mask = e.iconst_in(anchor, mask_of(w / 2), w);
    let half = e.iconst_in(anchor, u64::from(w / 2), w);
    let mut emit = |op, x, y| e.emit_before(anchor, op, &[x, y], &[], ty);
    let al = emit(Opcode::Band, a[0], mask);
    let ah = emit(Opcode::Ushr, a[0], half);
    let bl = emit(Opcode::Band, b[0], mask);
    let bh = emit(Opcode::Ushr, b[0], half);
    let low = emit(Opcode::Imul, a[0], b[0]);
    let ll = emit(Opcode::Imul, al, bl);
    let ll_carry = emit(Opcode::Ushr, ll, half);
    let hl = emit(Opcode::Imul, ah, bl);
    let t = emit(Opcode::Iadd, hl, ll_carry);
    let t_low = emit(Opcode::Band, t, mask);
    let t_high = emit(Opcode::Ushr, t, half);
    let lh = emit(Opcode::Imul, al, bh);
    let u = emit(Opcode::Iadd, lh, t_low);
    let u_high = emit(Opcode::Ushr, u, half);
    let hh = emit(Opcode::Imul, ah, bh);
    let high = emit(Opcode::Iadd, hh, t_high);
    let high = emit(Opcode::Iadd, high, u_high);
    let cross_a = emit(Opcode::Imul, a[1], b[0]);
    let cross_b = emit(Opcode::Imul, a[0], b[1]);
    let high = emit(Opcode::Iadd, high, cross_a);
    let high = emit(Opcode::Iadd, high, cross_b);
    smallvec::smallvec![
        low,
        normalize_top(e, anchor, high, top_valid_bits(bits, w), w)
    ]
}

/// `Imul`：`a * b`，wrapping 到 `bits` 位。
pub(super) fn mul_limbs(
    e: &mut LimbEmitter<'_>,
    anchor: Inst,
    a: &Limbs,
    b: &Limbs,
    w: u32,
    bits: u32,
) -> Limbs {
    let n = limb_count(bits, w);
    if n == 2 {
        return mul_two_limbs(e, anchor, a, b, w, bits);
    }
    let ty = e.limb_ty(w);
    let s = w / 2; // 子肢宽度
    let m_s = mask_of(s);
    let m_c = e.iconst_in(anchor, m_s, w);
    let sh_s = e.iconst_in(anchor, s as u64, w);
    let zero = e.iconst_in(anchor, 0, w);

    // 每个肢拆成 (低子肢, 高子肢)，拼成 2n 项的子肢数组
    let mut sa: smallvec::SmallVec<[Value; 8]> = smallvec::SmallVec::new();
    let mut sb: smallvec::SmallVec<[Value; 8]> = smallvec::SmallVec::new();
    for k in 0..n {
        let (alo, ahi) = (
            e.emit_before(anchor, Opcode::Band, &[a[k], m_c], &[], ty),
            e.emit_before(anchor, Opcode::Ushr, &[a[k], sh_s], &[], ty),
        );
        sa.push(alo);
        sa.push(ahi);
        let (blo, bhi) = (
            e.emit_before(anchor, Opcode::Band, &[b[k], m_c], &[], ty),
            e.emit_before(anchor, Opcode::Ushr, &[b[k], sh_s], &[], ty),
        );
        sb.push(blo);
        sb.push(bhi);
    }

    // 只保留低 2n 个子肢 = 结果的 n 个肢。每一行把 sa[i] * b 加入已有结果。
    // 令 B=2^s，所有子肢与 carry 均 ≤B-1，则
    // acc ≤ (B-1)^2 + (B-1) + (B-1) = B²-1，恰好装进 W 位。
    // 此界限与肢数无关，不借用宿主或目标上的双倍宽度整数。
    let sn = 2 * n;
    let mut out_subs: smallvec::SmallVec<[Value; 8]> = smallvec::smallvec![zero; sn];
    for (i, &a) in sa.iter().enumerate() {
        let mut carry = zero;
        for (j, &b) in sb.iter().take(sn - i).enumerate() {
            let p = e.emit_before(anchor, Opcode::Imul, &[a, b], &[], ty);
            let acc = e.emit_before(anchor, Opcode::Iadd, &[p, out_subs[i + j]], &[], ty);
            let acc = e.emit_before(anchor, Opcode::Iadd, &[acc, carry], &[], ty);
            out_subs[i + j] = e.emit_before(anchor, Opcode::Band, &[acc, m_c], &[], ty);
            carry = e.emit_before(anchor, Opcode::Ushr, &[acc, sh_s], &[], ty);
        }
        // 行末 carry 已超出结果位宽，wrapping 乘法直接丢弃。
    }

    // 相邻两个子肢拼回一个 W 位肢
    let mut out = Limbs::new();
    for k in 0..n {
        let hi = e.emit_before(anchor, Opcode::Ishl, &[out_subs[2 * k + 1], sh_s], &[], ty);
        out.push(e.emit_before(anchor, Opcode::Bor, &[out_subs[2 * k], hi], &[], ty));
    }

    // 顶肢规范化（乘积可能写进顶肢无效应位）
    let valid = top_valid_bits(bits, w);
    if valid < w {
        let top = out[n - 1];
        out[n - 1] = normalize_top(e, anchor, top, valid, w);
    }
    out
}

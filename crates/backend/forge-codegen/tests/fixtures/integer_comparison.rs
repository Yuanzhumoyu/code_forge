//! 比较的独立字节 oracle；低字节在前，符号性仅由条件码指定。
use super::IntCC;

pub const CONDITIONS: [IntCC; 10] = [
    IntCC::Eq,
    IntCC::Ne,
    IntCC::Slt,
    IntCC::Sle,
    IntCC::Sgt,
    IntCC::Sge,
    IntCC::Ult,
    IntCC::Ule,
    IntCC::Ugt,
    IntCC::Uge,
];

pub fn cases(bits: u32) -> Vec<(Vec<u8>, Vec<u8>)> {
    let size = bits.div_ceil(8) as usize;
    let top_mask = (u16::from(u8::MAX) >> (size as u32 * 8 - bits)) as u8;
    let zero = vec![0; size];
    let mut one = zero.clone();
    one[0] = 1;
    let mut max = vec![255; size];
    max[size - 1] = top_mask;
    let mut min_signed = zero.clone();
    min_signed[size - 1] = 1 << ((bits - 1) % 8);
    let mut max_signed = max.clone();
    max_signed[size - 1] >>= 1;
    let mut patterned: Vec<_> = (0..size).map(|i| (i * 37 + 0x5b) as u8).collect();
    patterned[size - 1] &= top_mask;
    let mut out = vec![
        (zero.clone(), one.clone()),
        (zero.clone(), max.clone()),
        (min_signed.clone(), max_signed.clone()),
        (min_signed.clone(), max.clone()),
        (patterned.clone(), max.clone()),
        (patterned.clone(), min_signed.clone()),
    ];
    // 只改变低肢：高肢相等不能提前决定 >= 或 <=，也不能反转低肢无符号顺序。
    for bit in [0, 7, 8, 15, 16, 31, 32, 63, 64, 127, 128] {
        if bit < bits - 1 {
            let mut next = min_signed.clone();
            next[(bit / 8) as usize] |= 1 << (bit % 8);
            out.push((min_signed.clone(), next));
        }
    }
    out.extend(out.clone().into_iter().map(|(a, b)| (b, a)));
    for value in [zero, one, min_signed, max_signed, max, patterned] {
        out.push((value.clone(), value));
    }
    out
}

pub fn expected(a: &[u8], b: &[u8], bits: u32, cc: IntCC) -> bool {
    use std::cmp::Ordering;
    let negative = |v: &[u8]| v[v.len() - 1] & (1 << ((bits - 1) % 8)) != 0;
    let signed = matches!(cc, IntCC::Slt | IntCC::Sle | IntCC::Sgt | IntCC::Sge);
    let order = if signed && negative(a) != negative(b) {
        if negative(a) {
            Ordering::Less
        } else {
            Ordering::Greater
        }
    } else {
        a.iter().rev().cmp(b.iter().rev())
    };
    match cc {
        IntCC::Eq => order.is_eq(),
        IntCC::Ne => !order.is_eq(),
        IntCC::Slt | IntCC::Ult => order.is_lt(),
        IntCC::Sle | IntCC::Ule => !order.is_gt(),
        IntCC::Sgt | IntCC::Ugt => order.is_gt(),
        IntCC::Sge | IntCC::Uge => !order.is_lt(),
    }
}

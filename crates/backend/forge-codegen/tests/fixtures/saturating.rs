//! 独立大整数参考：精确加减后裁到数学区间，不复用被测溢出算法。
use super::{Big, Opcode};

pub const OPS: [Opcode; 4] = [
    Opcode::SaddSat,
    Opcode::SsubSat,
    Opcode::UaddSat,
    Opcode::UsubSat,
];

pub fn expected(a: &Big, b: &Big, bits: u32, op: Opcode) -> Vec<u8> {
    let signed = matches!(op, Opcode::SaddSat | Opcode::SsubSat);
    let (a, b, low, high) = if signed {
        let sign = Big::from_u64(1) << (bits - 1) as usize;
        (
            a.truncate_to_bits_signed(bits),
            b.truncate_to_bits_signed(bits),
            Big::from_u64(0) - sign.clone(),
            sign - Big::from_u64(1),
        )
    } else {
        (
            a.clone(),
            b.clone(),
            Big::from_u64(0),
            (Big::from_u64(1) << bits as usize) - Big::from_u64(1),
        )
    };
    let exact = if matches!(op, Opcode::SaddSat | Opcode::UaddSat) {
        a + b
    } else {
        a - b
    };
    let value = exact.clamp(low, high).truncate_to_bits(bits);
    (0..bits.div_ceil(8))
        .map(|i| (value.clone() >> (i * 8) as usize).trunc_to_u64() as u8)
        .collect()
}

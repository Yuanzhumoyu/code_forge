//! 数学序与绝对值的独立大整数期望，不调用被测比较或选择展开器。
use super::{Big, Opcode};

pub const OPS: [Opcode; 6] = [
    Opcode::Smin,
    Opcode::Smax,
    Opcode::Umin,
    Opcode::Umax,
    Opcode::Abs,
    Opcode::Freeze,
];

pub fn expected(a: &Big, b: &Big, bits: u32, op: Opcode) -> Vec<u8> {
    let signed = matches!(op, Opcode::Smin | Opcode::Smax | Opcode::Abs);
    let a = if signed {
        a.truncate_to_bits_signed(bits)
    } else {
        a.clone()
    };
    let b = if signed {
        b.truncate_to_bits_signed(bits)
    } else {
        b.clone()
    };
    let value = match op {
        Opcode::Smin | Opcode::Umin => std::cmp::min(a, b),
        Opcode::Smax | Opcode::Umax => std::cmp::max(a, b),
        Opcode::Abs if a < Big::from_u64(0) => Big::from_u64(0) - a,
        Opcode::Abs | Opcode::Freeze => a,
        _ => unreachable!(),
    }
    .truncate_to_bits(bits);
    (0..bits.div_ceil(8))
        .map(|i| (value.clone() >> (i * 8) as usize).trunc_to_u64() as u8)
        .collect()
}

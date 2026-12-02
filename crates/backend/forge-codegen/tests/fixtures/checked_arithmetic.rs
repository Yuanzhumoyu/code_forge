//! 两个测试入口共享的数据与大整数期望；不依赖被测合法化算法。
use super::{Big, Opcode};

pub const OPS: [Opcode; 6] = [
    Opcode::UaddOverflow,
    Opcode::UsubOverflow,
    Opcode::UmulOverflow,
    Opcode::SaddOverflow,
    Opcode::SsubOverflow,
    Opcode::SmulOverflow,
];

pub fn cases(bits: u32) -> Vec<(Big, Big)> {
    let zero = Big::from_u64(0);
    let one = Big::from_u64(1);
    let limit = one.clone() << bits as usize;
    let sign = one.clone() << (bits - 1) as usize;
    let max = limit - one.clone();
    let signed_max = sign.clone() - one.clone();
    vec![
        (zero.clone(), zero.clone()),
        (zero.clone(), max.clone()),
        (one.clone(), one.clone()),
        (max.clone(), one.clone()),
        (max.clone(), max.clone()),
        (sign.clone(), max.clone()),
        (sign.clone(), sign.clone()),
        (signed_max.clone(), one.clone()),
        (signed_max, max.clone()),
        (sign, one),
        (max, Big::from_u64(3).truncate_to_bits(bits)),
        // 乘积回绕后大于原值，击中旧 x86 用 result<a 猜测乘法溢出的漏洞。
        (
            (Big::from_u64(3) << (bits.saturating_sub(2)) as usize).truncate_to_bits(bits),
            Big::from_u64(7).truncate_to_bits(bits),
        ),
    ]
}

pub fn bytes(value: &Big, bits: u32) -> Vec<u8> {
    let value = value.truncate_to_bits(bits);
    (0..bits.div_ceil(8))
        .map(|i| (value.clone() >> (i * 8) as usize).trunc_to_u64() as u8)
        .collect()
}

pub fn expected(a: &Big, b: &Big, bits: u32, op: Opcode) -> (Vec<u8>, bool) {
    let signed = matches!(
        op,
        Opcode::SaddOverflow | Opcode::SsubOverflow | Opcode::SmulOverflow
    );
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
    let exact = match op {
        Opcode::UaddOverflow | Opcode::SaddOverflow => a + b,
        Opcode::UsubOverflow | Opcode::SsubOverflow => a - b,
        Opcode::UmulOverflow | Opcode::SmulOverflow => a * b,
        _ => unreachable!(),
    };
    let representable = if signed {
        exact.truncate_to_bits_signed(bits)
    } else {
        exact.truncate_to_bits(bits)
    };
    (bytes(&exact, bits), exact != representable)
}

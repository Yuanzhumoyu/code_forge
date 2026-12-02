//! 独立逐位参考；输入和输出都以低字节在前表达，与目标内存端序分离。
use super::Opcode;

pub const OPS: [Opcode; 5] = [
    Opcode::Clz,
    Opcode::Ctz,
    Opcode::Popcnt,
    Opcode::Bitreverse,
    Opcode::Bswap,
];

pub fn cases(bits: u32) -> Vec<Vec<u8>> {
    let size = bits.div_ceil(8) as usize;
    let mut out = vec![
        vec![0; size],
        vec![255; size],
        (0..size).map(|i| (i * 37 + 0x53) as u8).collect(),
    ];
    for at in [
        0,
        1,
        7,
        8,
        15,
        16,
        31,
        32,
        63,
        64,
        127,
        128,
        255,
        256,
        bits - 1,
    ] {
        if at < bits {
            let mut value = vec![0; size];
            value[at as usize / 8] = 1 << (at % 8);
            out.push(value);
        }
    }
    for value in &mut out {
        value[size - 1] &= u8::MAX >> (size as u32 * 8 - bits);
    }
    out.sort();
    out.dedup();
    out
}

pub fn expected(input: &[u8], bits: u32, op: Opcode) -> Vec<u8> {
    let bit = |i: u32| input[i as usize / 8] & (1 << (i % 8)) != 0;
    let mut out = vec![0; bits.div_ceil(8) as usize];
    match op {
        Opcode::Clz | Opcode::Ctz | Opcode::Popcnt => {
            let count = match op {
                Opcode::Clz => (0..bits).rev().take_while(|&i| !bit(i)).count(),
                Opcode::Ctz => (0..bits).take_while(|&i| !bit(i)).count(),
                _ => (0..bits).filter(|&i| bit(i)).count(),
            };
            for (dst, src) in out.iter_mut().zip((count as u32).to_le_bytes()) {
                *dst = src;
            }
        }
        Opcode::Bitreverse => {
            for i in 0..bits {
                if bit(i) {
                    let at = bits - 1 - i;
                    out[at as usize / 8] |= 1 << (at % 8);
                }
            }
        }
        Opcode::Bswap => {
            assert!(bits.is_multiple_of(8));
            out.copy_from_slice(input);
            out.reverse();
        }
        _ => unreachable!(),
    }
    out
}

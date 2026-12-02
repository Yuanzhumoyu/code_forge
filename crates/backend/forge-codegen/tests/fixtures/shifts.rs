//! 独立逐位参考：移位量按自己的完整位图解析，旋转才对源位宽取模。
use super::Opcode;
pub const OPS: [Opcode; 5] = [
    Opcode::Ishl,
    Opcode::Ushr,
    Opcode::Sshr,
    Opcode::Rotl,
    Opcode::Rotr,
];

pub fn inputs(bits: u32) -> Vec<Vec<u8>> {
    let size = bits.div_ceil(8) as usize;
    let mut sign = vec![0; size];
    sign[((bits - 1) / 8) as usize] = 1 << ((bits - 1) % 8);
    let mut out = vec![
        vec![0; size],
        vec![255; size],
        sign,
        (0..size).map(|i| (i * 37 + 0x53) as u8).collect(),
    ];
    for a in &mut out {
        a[size - 1] &= 255 >> (size as u32 * 8 - bits);
    }
    out
}

pub fn amounts(bits: u32, count_bits: u32) -> Vec<Vec<u8>> {
    let size = count_bits.div_ceil(8) as usize;
    let mut out = Vec::new();
    for n in [
        0u64,
        1,
        7,
        8,
        15,
        16,
        31,
        32,
        63,
        64,
        u64::from(bits - 1),
        u64::from(bits),
        u64::from(bits) + 1,
        256,
        511,
        1024,
    ] {
        if count_bits < 64 && n >= 1 << count_bits {
            continue;
        }
        let mut bytes = vec![0; size];
        for (b, v) in bytes.iter_mut().zip(n.to_le_bytes()) {
            *b = v;
        }
        out.push(bytes);
    }
    let mut high = vec![0; size];
    high[((count_bits - 1) / 8) as usize] = 1 << ((count_bits - 1) % 8);
    out.push(high);
    let mut ones = vec![255; size];
    ones[size - 1] &= 255 >> (size as u32 * 8 - count_bits);
    out.push(ones);
    out.sort();
    out.dedup();
    out
}

pub fn expected(input: &[u8], count: &[u8], bits: u32, op: Opcode) -> Vec<u8> {
    let rotate = matches!(op, Opcode::Rotl | Opcode::Rotr);
    let mut n = 0u64;
    for &byte in count.iter().rev() {
        n = if rotate {
            (n * 256 + u64::from(byte)) % u64::from(bits)
        } else {
            (n * 256 + u64::from(byte)).min(u64::from(bits))
        };
    }
    let mut out = vec![0; input.len()];
    let sign = input[((bits - 1) / 8) as usize] & (1 << ((bits - 1) % 8)) != 0;
    for dst in 0..bits {
        let src = match op {
            Opcode::Rotl => Some((u64::from(dst) + u64::from(bits) - n) % u64::from(bits)),
            Opcode::Rotr => Some((u64::from(dst) + n) % u64::from(bits)),
            Opcode::Ishl => u64::from(dst).checked_sub(n),
            _ => Some(u64::from(dst) + n),
        };
        let set = src.is_some_and(|i| {
            if i < u64::from(bits) {
                input[i as usize / 8] & (1 << (i % 8)) != 0
            } else {
                op == Opcode::Sshr && sign
            }
        });
        if set {
            out[(dst / 8) as usize] |= 1 << (dst % 8);
        }
    }
    out
}

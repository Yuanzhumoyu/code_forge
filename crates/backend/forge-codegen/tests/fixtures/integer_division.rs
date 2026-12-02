//! 独立参考：逐次减去可容纳的最大移位除数，操作逻辑位串，不复用生产恢复余数循环。
use super::Opcode;
pub const OPS: [Opcode; 4] = [Opcode::Udiv, Opcode::Urem, Opcode::Sdiv, Opcode::Srem];

fn negate(a: &mut [bool]) {
    let mut carry = true;
    for bit in a {
        let inverted = !*bit;
        *bit = inverted ^ carry;
        carry &= inverted;
    }
}
pub fn expected(a: &[u8], b: &[u8], bits: u32, op: Opcode) -> Vec<u8> {
    let unpack = |bytes: &[u8]| {
        (0..bits as usize)
            .map(|i| bytes[i / 8] >> (i % 8) & 1 != 0)
            .collect::<Vec<_>>()
    };
    let mut a = unpack(a);
    let mut b = unpack(b);
    let signed = matches!(op, Opcode::Sdiv | Opcode::Srem);
    let rem = matches!(op, Opcode::Urem | Opcode::Srem);
    let sa = signed && *a.last().unwrap();
    let sb = signed && *b.last().unwrap();
    let zero = !b.iter().any(|&v| v);
    let mut result = if zero {
        if rem { a.clone() } else { vec![true; a.len()] }
    } else {
        if sa {
            negate(&mut a);
        }
        if sb {
            negate(&mut b);
        }
        let mut q = vec![false; a.len()];
        let top = b.iter().rposition(|&v| v).unwrap();
        for shift in (0..a.len() - top).rev() {
            let mut divisor = vec![false; a.len()];
            divisor[shift..].copy_from_slice(&b[..b.len() - shift]);
            if a.iter().rev().cmp(divisor.iter().rev()).is_lt() {
                continue;
            }
            let mut borrow = false;
            for (x, y) in a.iter_mut().zip(divisor) {
                let result = *x ^ y ^ borrow;
                borrow = (!*x && (y || borrow)) || (y && borrow);
                *x = result;
            }
            assert!(!borrow);
            q[shift] = true;
        }
        let mut result = if rem { a } else { q };
        if if rem { sa } else { sa ^ sb } {
            negate(&mut result);
        }
        result
    };
    let mut bytes = vec![0; bits.div_ceil(8) as usize];
    for (i, value) in result.drain(..).enumerate() {
        bytes[i / 8] |= u8::from(value) << (i % 8);
    }
    bytes
}

pub fn inputs(bits: u32) -> Vec<(Vec<u8>, Vec<u8>)> {
    let size = bits.div_ceil(8) as usize;
    let mut one = vec![0; size];
    one[0] = 1;
    let zero = vec![0; size];
    let ones = vec![255; size];
    let mut sign = zero.clone();
    sign[(bits as usize - 1) / 8] = 1 << ((bits - 1) % 8);
    let mut cases = vec![
        (zero.clone(), zero.clone()),
        (one.clone(), zero.clone()),
        (ones.clone(), zero),
        (sign.clone(), ones.clone()),
        (sign.clone(), one.clone()),
        (ones.clone(), sign.clone()),
        (ones.clone(), ones.clone()),
        (one, ones),
    ];
    let mut seed = 0x89ab_cdefu32;
    for _ in 0..4 {
        let mut next = || {
            (0..size)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    seed as u8
                })
                .collect::<Vec<_>>()
        };
        cases.push((next(), next()));
    }
    for (a, b) in &mut cases {
        if !bits.is_multiple_of(8) {
            let mask = (1u16 << (bits % 8)) as u8 - 1;
            *a.last_mut().unwrap() &= mask;
            *b.last_mut().unwrap() &= mask;
        }
    }
    cases
}

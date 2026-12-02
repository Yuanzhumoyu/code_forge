//! 宽算术的独立位串期望。计算肢宽与指针宽独立，内存对象只映射实际字节范围。
use super::*;
use std::collections::HashMap;

/// 二进制全加器；减法使用补码，乘法逐位移位相加，不依赖待测的半肢乘法算法。
fn sum(a: &[bool], b: &[bool], subtract: bool) -> Vec<bool> {
    let mut carry = subtract;
    a.iter()
        .zip(b)
        .map(|(&a, &b)| {
            let b = b ^ subtract;
            let value = a ^ b ^ carry;
            carry = (a && b) || ((a ^ b) && carry);
            value
        })
        .collect()
}

fn expected(a: &[u8], b: &[u8], bits: u32, op: Opcode) -> Vec<u8> {
    let unpack = |bytes: &[u8]| {
        (0..bits as usize)
            .map(|i| bytes[i / 8] & (1 << (i % 8)) != 0)
            .collect::<Vec<_>>()
    };
    let a = unpack(a);
    let b = unpack(b);
    let result = if op == Opcode::Imul {
        let mut product = vec![false; bits as usize];
        for (i, &set) in b.iter().enumerate() {
            if set {
                let mut shifted = vec![false; bits as usize];
                shifted[i..].copy_from_slice(&a[..a.len() - i]);
                product = sum(&product, &shifted, false);
            }
        }
        product
    } else {
        sum(&a, &b, op == Opcode::Isub)
    };
    let mut bytes = vec![0; bits.div_ceil(8) as usize];
    for (i, set) in result.into_iter().enumerate() {
        bytes[i / 8] |= u8::from(set) << (i % 8);
    }
    bytes
}

fn inputs(bits: u32, w: u32) -> Vec<(Vec<u8>, Vec<u8>)> {
    let size = bits.div_ceil(8) as usize;
    let mut one = vec![0; size];
    one[0] = 1;
    let ones = vec![0xff; size];
    let mut cases = vec![
        (vec![0; size], one.clone()),
        (ones.clone(), one.clone()),
        (ones.clone(), ones),
    ];
    // 恰好跨过多个完整计算肢：分别击中传入进位和借位的再次传播。
    for boundary in [2 * w, 3 * w] {
        if boundary >= bits {
            continue;
        }
        let mut low_ones = vec![0; size];
        low_ones[..(boundary / 8) as usize].fill(0xff);
        cases.push((low_ones, one.clone()));
        let mut high_one = vec![0; size];
        high_one[(boundary / 8) as usize] = 1;
        cases.push((high_one, one.clone()));
    }
    // 正负边界及不同密度；固定 PRNG 种子确保失败可复现。
    let mut sign = vec![0; size];
    sign[((bits - 1) / 8) as usize] = 1 << ((bits - 1) % 8);
    cases.push((sign.clone(), sign));
    let mut seed = 0x9e37_79b9u32;
    for _ in 0..8 {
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
            let mask = ((1u16 << (bits % 8)) - 1) as u8;
            *a.last_mut().unwrap() &= mask;
            *b.last_mut().unwrap() &= mask;
        }
    }
    cases
}

fn check(w: u32, bits: u32, endian: Endianness, op: Opcode) {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let mut b = FunctionBuilder::new(
        "arithmetic",
        types,
        FunctionSignature::new(
            &[(TypeId::PTR, "a"), (TypeId::PTR, "b"), (TypeId::PTR, "out")],
            &[],
        ),
    );
    let mut layout = DataLayout {
        endianness: endian,
        ..Default::default()
    };
    layout.pointer_layout.insert(0, (4, 4));
    b.set_data_layout(layout);
    let (_, p) = b.create_entry_block();
    let a = b.load(p[0], ty);
    let c = b.load(p[1], ty);
    let value = match op {
        Opcode::Iadd => b.iadd(a, c),
        Opcode::Isub => b.isub(a, c),
        Opcode::Imul => b.imul(a, c),
        _ => unreachable!(),
    };
    b.store(value, p[2]);
    b.ret(&[]);
    let mut f = b.finish().unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    split(&mut f, w).unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    assert_eq!(split(&mut f, w).unwrap().total(), 0);
    for (case, (a, b)) in inputs(bits, w).into_iter().enumerate() {
        let expected = expected(&a, &b, bits, op);
        let mut memory = HashMap::new();
        let offset = |i: usize| {
            if endian == Endianness::Little {
                i
            } else {
                a.len() - i - 1
            }
        };
        for (base, bytes) in [(0x1000, &a), (0x3000, &b)] {
            for (i, &byte) in bytes.iter().enumerate() {
                memory.insert(base + offset(i) as u64, byte);
            }
        }
        for i in 0..a.len() {
            memory.insert(0x5000 + i as u64, 0xcc);
        }
        super::conversion_tests::execute(&f, &mut memory, &[0x1000, 0x3000, 0x5000]);
        let actual: Vec<_> = (0..a.len())
            .map(|i| memory[&(0x5000 + offset(i) as u64)])
            .collect();
        assert_eq!(
            actual, expected,
            "W={w} i{bits} {endian:?} {op:?} case={case}"
        );
        for (base, bytes) in [(0x1000, &a), (0x3000, &b)] {
            for (i, &byte) in bytes.iter().enumerate() {
                assert_eq!(
                    memory[&(base + offset(i) as u64)],
                    byte,
                    "input was modified"
                );
            }
        }
    }
}

#[test]
fn carry_and_borrow_cross_all_limbs() {
    for w in [8, 16, 32, 64] {
        for bits in [2 * w + 1, 3 * w - 1, 4 * w, 8 * w + 3, 257] {
            for endian in [Endianness::Little, Endianness::Big] {
                for op in [Opcode::Iadd, Opcode::Isub] {
                    check(w, bits, endian, op);
                }
            }
        }
    }
}

#[test]
fn multiply_does_not_overflow_narrow_accumulators() {
    for w in [8, 16, 32, 64] {
        for bits in [2 * w + 1, 3 * w - 1, 4 * w, 8 * w + 3, 257] {
            for endian in [Endianness::Little, Endianness::Big] {
                check(w, bits, endian, Opcode::Imul);
            }
        }
    }
}

#[test]
fn two_limb_multiply_matches_independent_bit_sum() {
    // 对每个计算宽度覆盖刚跨字、非整字节和整双字，不把 RV32 的 i64 写成特例。
    for w in [8, 16, 32, 64] {
        for bits in [w + 1, 2 * w - 1, 2 * w] {
            for endian in [Endianness::Little, Endianness::Big] {
                check(w, bits, endian, Opcode::Imul);
            }
        }
    }
}

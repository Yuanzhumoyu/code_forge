//! 移位参考直接按逻辑位索引取源，不复用拆肢或移位量归约算法。
use super::*;
use std::collections::HashMap;
#[path = "../../../../tests/fixtures/shifts.rs"]
mod fixtures;

fn check(w: u32, bits: u32, amount: u64, constant: bool, op: Opcode) {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let mut b = FunctionBuilder::new(
        "shift",
        types,
        FunctionSignature::new(
            &[
                (TypeId::PTR, "a"),
                (TypeId::PTR, "amount"),
                (TypeId::PTR, "out"),
            ],
            &[],
        ),
    );
    let (_, p) = b.create_entry_block();
    let a = b.load(p[0], ty);
    let n = if constant {
        b.const_int(amount as i64, ty)
    } else {
        b.load(p[1], ty)
    };
    let value = b.emit1(op, vec![a, n], vec![], ty, InstFlags::NONE);
    b.store(value, p[2]);
    b.ret(&[]);
    let mut f = b.finish().unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    split(&mut f, w).unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    let bytes = bits.div_ceil(8) as usize;
    let mut memory = HashMap::new();
    for i in 0..bytes {
        memory.insert(
            0x1000 + i as u64,
            if i + 1 == bytes {
                1 << ((bits - 1) % 8)
            } else {
                0
            },
        );
        memory.insert(
            0x3000 + i as u64,
            amount.checked_shr(i as u32 * 8).unwrap_or(0) as u8,
        );
        memory.insert(0x5000 + i as u64, 0xcc);
    }
    conversion_tests::execute(&f, &mut memory, &[0x1000, 0x3000, 0x5000]);
    for dst in 0..bits {
        let source = match op {
            Opcode::Ishl => (dst as u64).checked_sub(amount),
            _ => Some(dst as u64 + amount),
        };
        let expected = source.is_some_and(|i| {
            i == u64::from(bits - 1) || (i >= u64::from(bits) && op == Opcode::Sshr)
        });
        let actual = memory[&(0x5000 + u64::from(dst / 8))] & (1 << (dst % 8)) != 0;
        assert_eq!(
            actual, expected,
            "W={w} i{bits} {op:?} amount={amount} const={constant} bit={dst}"
        );
    }
}

#[test]
fn short_top_arithmetic_shift_uses_the_effective_sign_bit() {
    check(8, 9, 1, true, Opcode::Sshr);
}

#[test]
fn shift_count_high_limb_can_still_be_in_range() {
    check(8, 1024, 256, false, Opcode::Ushr);
}

#[test]
fn constant_count_uses_its_own_unsigned_width() {
    for w in [8, 16, 32, 64] {
        for bits in [31, 129] {
            for count_bits in [8, 32, 64, 128] {
                for raw in [1u128 << (count_bits - 1), u128::MAX >> (128 - count_bits)] {
                    for op in fixtures::OPS {
                        let types = TypeContext::new();
                        let ty = types.int_ty(bits);
                        let count_ty = types.int_ty(count_bits);
                        let mut b = FunctionBuilder::new(
                            "constant_count",
                            types,
                            FunctionSignature::new(
                                &[(TypeId::PTR, "a"), (TypeId::PTR, "out")],
                                &[],
                            ),
                        );
                        let (_, p) = b.create_entry_block();
                        let a = b.load(p[0], ty);
                        let n = b.const_int(raw as i128, count_ty);
                        let out = b.emit1(op, vec![a, n], vec![], ty, InstFlags::NONE);
                        b.store(out, p[1]);
                        b.ret(&[]);
                        let mut f = b.finish().unwrap();
                        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                        split(&mut f, w).unwrap();
                        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                        assert_eq!(split(&mut f, w).unwrap().total(), 0);
                        let count = &raw.to_le_bytes()[..(count_bits / 8) as usize];
                        for a in fixtures::inputs(bits) {
                            let mut memory = HashMap::new();
                            for (i, &v) in a.iter().enumerate() {
                                memory.insert(0x1000 + i as u64, v);
                            }
                            for i in 0..=a.len() {
                                memory.insert(0x5000 + i as u64, 0xa5);
                            }
                            conversion_tests::execute(&f, &mut memory, &[0x1000, 0x5000]);
                            let actual: Vec<_> =
                                (0..a.len()).map(|i| memory[&(0x5000 + i as u64)]).collect();
                            assert_eq!(
                                actual,
                                fixtures::expected(&a, count, bits, op),
                                "W={w} i{bits} count=i{count_bits} {op:?} a={a:x?} n={raw:x}"
                            );
                            assert_eq!(memory[&(0x5000 + a.len() as u64)], 0xa5);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn big_constant_count_keeps_bits_above_u128() {
    for w in [8, 16, 32, 64] {
        for op in fixtures::OPS {
            let types = TypeContext::new();
            let ty = types.int_ty(31);
            let count_ty = types.int_ty(129);
            let mut b = FunctionBuilder::new(
                "big_constant_count",
                types,
                FunctionSignature::new(&[(TypeId::PTR, "a"), (TypeId::PTR, "out")], &[]),
            );
            let (_, p) = b.create_entry_block();
            let a = b.load(p[0], ty);
            // 2^128 不能被 u128 常量快路径表示；对 31 取模的高位贡献为 8。
            let n = b.const_big(forge_ir::Big::from_u64(1) << 128usize, count_ty);
            let out = b.emit1(op, vec![a, n], vec![], ty, InstFlags::NONE);
            b.store(out, p[1]);
            b.ret(&[]);
            let mut f = b.finish().unwrap();
            Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
            split(&mut f, w).unwrap();
            Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
            assert_eq!(split(&mut f, w).unwrap().total(), 0);
            let mut count = [0u8; 17];
            count[16] = 1;
            for a in fixtures::inputs(31) {
                let mut memory = HashMap::new();
                for (i, &v) in a.iter().enumerate() {
                    memory.insert(0x1000 + i as u64, v);
                }
                for i in 0..=a.len() {
                    memory.insert(0x5000 + i as u64, 0xa5);
                }
                conversion_tests::execute(&f, &mut memory, &[0x1000, 0x5000]);
                let actual: Vec<_> = (0..a.len()).map(|i| memory[&(0x5000 + i as u64)]).collect();
                assert_eq!(
                    actual,
                    fixtures::expected(&a, &count, 31, op),
                    "W={w} {op:?} a={a:x?}"
                );
                assert_eq!(memory[&(0x5000 + a.len() as u64)], 0xa5);
            }
        }
    }
}

#[test]
fn shifts_and_rotations_cross_value_and_count_widths() {
    for w in [8, 16, 32, 64] {
        for bits in [
            1, 3, 7, 8, 9, 16, 24, 31, 32, 48, 63, 64, 65, 127, 128, 129, 257, 1024,
        ] {
            for count_bits in [8, 32, 129] {
                for endian in [Endianness::Little, Endianness::Big] {
                    for op in fixtures::OPS {
                        let types = TypeContext::new();
                        let ty = types.int_ty(bits);
                        let count_ty = types.int_ty(count_bits);
                        let mut b = FunctionBuilder::new(
                            "shift_matrix",
                            types,
                            FunctionSignature::new(
                                &[(TypeId::PTR, "a"), (TypeId::PTR, "n"), (TypeId::PTR, "out")],
                                &[],
                            ),
                        );
                        let mut layout = DataLayout {
                            endianness: endian,
                            ..Default::default()
                        };
                        layout.pointer_layout.insert(0, (4, 4));
                        b.set_data_layout(layout);
                        b.set_current_loc(Some(
                            forge_ir::analysis::debug_info::SourceLocation::new("shifts.rs", 7, 1),
                        ));
                        let (_, p) = b.create_entry_block();
                        let a = b.load(p[0], ty);
                        let n = b.load(p[1], count_ty);
                        let value = b.emit1(op, vec![a, n], vec![], ty, InstFlags::NONE);
                        b.store(value, p[2]);
                        b.ret(&[]);
                        let mut f = b.finish().unwrap();
                        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                        split(&mut f, w).unwrap();
                        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                        assert_eq!(split(&mut f, w).unwrap().total(), 0);
                        assert!(
                            f.dfg
                                .insts()
                                .filter(|(_, i)| !i.is_tombstone())
                                .all(|(_, i)| i.loc.is_some())
                        );
                        // 129 位计数对非幂宽旋转贡献全部高位，不能只读取最低计算肢。
                        for a in fixtures::inputs(bits) {
                            for count in fixtures::amounts(bits, count_bits) {
                                let mut memory = HashMap::new();
                                let index = |i, size| {
                                    if endian == Endianness::Little {
                                        i
                                    } else {
                                        size - 1 - i
                                    }
                                };
                                for (base, bytes) in [(0x1000, &a), (0x3000, &count)] {
                                    for (i, &v) in bytes.iter().enumerate() {
                                        memory.insert(base + index(i, bytes.len()) as u64, v);
                                    }
                                }
                                for i in 0..=a.len() {
                                    memory.insert(0x5000 + i as u64, 0xa5);
                                }
                                conversion_tests::execute(
                                    &f,
                                    &mut memory,
                                    &[0x1000, 0x3000, 0x5000],
                                );
                                let actual: Vec<_> = (0..a.len())
                                    .map(|i| memory[&(0x5000 + index(i, a.len()) as u64)])
                                    .collect();
                                assert_eq!(
                                    actual,
                                    fixtures::expected(&a, &count, bits, op),
                                    "W={w} i{bits} count=i{count_bits} {op:?} {endian:?} a={a:x?} n={count:x?}"
                                );
                                assert_eq!(memory[&(0x5000 + a.len() as u64)], 0xa5);
                            }
                        }
                    }
                }
            }
        }
    }
}

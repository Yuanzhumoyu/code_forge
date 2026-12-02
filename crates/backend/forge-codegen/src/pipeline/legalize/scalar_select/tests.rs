use super::super::wide_split::{
    checked_tests::fixtures as inputs, conversion_tests::execute, split,
};
use super::*;
use std::collections::HashMap;
#[path = "../../../../tests/fixtures/scalar_select.rs"]
mod fixtures;

#[test]
fn scalar_selection_matches_mathematical_order_across_widths_and_endian() {
    for w in [8, 16, 32, 64] {
        for bits in [1, 3, 7, 8, 16, 24, 31, 32, 63, 64, 65, 127, 128, 191, 257] {
            for endian in [Endianness::Little, Endianness::Big] {
                for op in fixtures::OPS {
                    check(bits, w, endian, op);
                }
            }
        }
    }
}

fn check(bits: u32, w: u32, endian: Endianness, op: Opcode) {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let mut b = FunctionBuilder::new(
        "selection",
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
    let args = if matches!(op, Opcode::Abs | Opcode::Freeze) {
        vec![a]
    } else {
        vec![a, c]
    };
    let value = b.emit1(op, args, vec![], ty, InstFlags::NONE);
    b.store(value, p[2]);
    b.ret(&[]);
    let mut f = b.finish().unwrap();
    expand(&mut f).unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    assert_eq!(expand(&mut f).unwrap().total(), 0);
    assert!(
        f.dfg
            .insts()
            .all(|(_, i)| i.is_tombstone() || !handles(i.opcode))
    );
    split(&mut f, w).unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    for (a, c) in inputs::cases(bits) {
        for (a, c) in [(&a, &c), (&c, &a)] {
            let expected = fixtures::expected(a, c, bits, op);
            let size = expected.len();
            let offset = |i| {
                if endian == Endianness::Little {
                    i
                } else {
                    size - 1 - i
                }
            };
            let mut memory = HashMap::from([(0x5000 + size as u64, 0xcc)]);
            for (base, bytes) in [
                (0x1000, inputs::bytes(a, bits)),
                (0x3000, inputs::bytes(c, bits)),
                (0x5000, vec![0xcc; size]),
            ] {
                for (i, byte) in bytes.into_iter().enumerate() {
                    memory.insert(base + offset(i) as u64, byte);
                }
            }
            execute(&f, &mut memory, &[0x1000, 0x3000, 0x5000]);
            let actual: Vec<_> = (0..size)
                .map(|i| memory[&(0x5000 + offset(i) as u64)])
                .collect();
            assert_eq!(
                actual, expected,
                "W={w} i{bits} {op:?} {endian:?} a={a:?} b={c:?}"
            );
            assert_eq!(memory[&(0x5000 + size as u64)], 0xcc);
        }
    }
}

#[test]
fn null_checks_use_the_pointer_address_space_width() {
    for w in [8, 16, 32, 64] {
        for bytes in [1, 2, 3, 4, 8] {
            for endian in [Endianness::Little, Endianness::Big] {
                let types = TypeContext::new();
                let pointer = types.pointer_ty(7);
                let mut b = FunctionBuilder::new(
                    "null",
                    types,
                    FunctionSignature::new(&[(TypeId::PTR, "input"), (TypeId::PTR, "out")], &[]),
                );
                let mut layout = DataLayout {
                    endianness: endian,
                    ..Default::default()
                };
                layout.pointer_layout.insert(0, (4, 4));
                layout.pointer_layout.insert(7, (bytes, 1));
                b.set_data_layout(layout);
                let (_, p) = b.create_entry_block();
                let value = b.load(p[0], pointer);
                let yes = b.is_null(value);
                let no = b.is_not_null(value);
                let yes = b.uextend(yes, TypeId::I8);
                let no = b.uextend(no, TypeId::I8);
                let shift = b.constant(1u8);
                let no = b.ishl(no, shift);
                let result = b.bor(yes, no);
                b.store(result, p[1]);
                b.ret(&[]);
                let mut f = b.finish().unwrap();
                expand(&mut f).unwrap();
                split(&mut f, w).unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                for value in [0u64, 1, 1 << (bytes * 8 - 1), u64::MAX] {
                    let mut memory = HashMap::from([(192, 0xcc)]);
                    for i in 0..bytes {
                        let offset = if endian == Endianness::Little {
                            i
                        } else {
                            bytes - 1 - i
                        };
                        memory.insert(160 + u64::from(offset), (value >> (i * 8)) as u8);
                    }
                    execute(&f, &mut memory, &[160, 192]);
                    assert_eq!(
                        memory[&192],
                        if value == 0 { 1 } else { 2 },
                        "W={w} p{bytes} {endian:?}"
                    );
                }
            }
        }
    }
}

//! 位操作覆盖短顶肢、窄计数载体、零输入以及两个方向的端序。
use super::*;
use std::collections::HashMap;
#[path = "../../../../tests/fixtures/bit_operations.rs"]
mod fixtures;

fn build(bits: u32, endian: Endianness, op: Opcode) -> Function {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let mut b = FunctionBuilder::new(
        "bit_ops",
        types,
        FunctionSignature::new(&[(TypeId::PTR, "src"), (TypeId::PTR, "dst")], &[]),
    );
    let mut layout = DataLayout {
        endianness: endian,
        ..Default::default()
    };
    layout.pointer_layout.insert(0, (4, 4));
    b.set_data_layout(layout);
    b.set_current_loc(Some(forge_ir::analysis::debug_info::SourceLocation::new(
        "bits.rs", 9, 2,
    )));
    let (_, p) = b.create_entry_block();
    let input = b.load(p[0], ty);
    let output = b.emit1(op, vec![input], vec![], ty, InstFlags::NONE);
    b.store(output, p[1]);
    b.ret(&[]);
    b.finish().unwrap()
}

#[test]
fn bit_operations_follow_source_width_and_endianness() {
    for w in [8, 16, 32, 64] {
        for bits in [
            1u32, 3, 7, 8, 16, 24, 31, 32, 48, 63, 64, 65, 127, 128, 129, 191, 256, 257, 1024,
        ] {
            for endian in [Endianness::Little, Endianness::Big] {
                for op in fixtures::OPS {
                    if op == Opcode::Bswap && !bits.is_multiple_of(8) {
                        continue;
                    }
                    let mut f = build(bits, endian, op);
                    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                    split(&mut f, w).unwrap_or_else(|e| panic!("W={w} i{bits} {op:?}: {e}"));
                    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                    assert_eq!(split(&mut f, w).unwrap().total(), 0);
                    for input in fixtures::cases(bits) {
                        let mut memory = HashMap::new();
                        let index = |i: usize| {
                            if endian == Endianness::Little {
                                i
                            } else {
                                input.len() - 1 - i
                            }
                        };
                        for (i, &v) in input.iter().enumerate() {
                            memory.insert(0x1000 + index(i) as u64, v);
                            memory.insert(0x3000 + i as u64, 0xcc);
                        }
                        memory.insert(0x3000 + input.len() as u64, 0xa5);
                        conversion_tests::execute(&f, &mut memory, &[0x1000, 0x3000]);
                        let actual: Vec<_> = (0..input.len())
                            .map(|i| memory[&(0x3000 + index(i) as u64)])
                            .collect();
                        assert_eq!(
                            actual,
                            fixtures::expected(&input, bits, op),
                            "W={w} i{bits} {endian:?} {op:?}: {input:x?}"
                        );
                        assert_eq!(memory[&(0x3000 + input.len() as u64)], 0xa5);
                    }
                    assert!(
                        f.dfg
                            .insts()
                            .filter(|(_, i)| !i.is_tombstone())
                            .all(|(_, i)| i.loc.is_some())
                    );
                }
            }
        }
    }
}

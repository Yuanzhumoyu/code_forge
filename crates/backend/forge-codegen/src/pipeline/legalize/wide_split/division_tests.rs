//! 原生／非原生源位宽、计数跨肢、短顶肢、大小端和完整对象字节的除法模型。
use super::*;
use std::collections::HashMap;
#[path = "../../../../tests/fixtures/integer_division.rs"]
mod fixtures;

fn check(w: u32, bits: u32, endian: Endianness) {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let mut b = FunctionBuilder::new(
        "divide",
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
    b.set_current_loc(Some(forge_ir::analysis::debug_info::SourceLocation::new(
        "division.rs",
        7,
        1,
    )));
    let (_, p) = b.create_entry_block();
    let a = b.load(p[0], ty);
    let c = b.load(p[1], ty);
    let size = bits.div_ceil(8) as usize;
    for (i, op) in fixtures::OPS.into_iter().enumerate() {
        let value = b.emit1(op, vec![a, c], vec![], ty, InstFlags::NONE);
        let offset = b.const_int((i * size) as i64, TypeId::PTR);
        let address = b.iadd(p[2], offset);
        b.store(value, address);
    }
    b.ret(&[]);
    let mut f = b.finish().unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    super::super::integer_div::expand(&mut f, w).unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    assert_eq!(
        super::super::integer_div::expand(&mut f, w)
            .unwrap()
            .total(),
        0
    );
    split(&mut f, w).unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    for (i, d) in f.dfg.insts().filter(|(_, d)| !d.is_tombstone()) {
        assert!(
            d.loc.is_some(),
            "W={w} i{bits}: missing location on {i:?} {d:?}"
        );
    }
    assert_eq!(split(&mut f, w).unwrap().total(), 0);
    for (case, (a, b)) in fixtures::inputs(bits).into_iter().enumerate() {
        let offset = |i| {
            if endian == Endianness::Little {
                i
            } else {
                size - 1 - i
            }
        };
        let mut memory = HashMap::new();
        for (base, bytes) in [(0x1000, &a), (0x3000, &b)] {
            for (i, &byte) in bytes.iter().enumerate() {
                memory.insert(base + offset(i) as u64, byte);
            }
        }
        for i in 0..size * 4 {
            memory.insert(0x5000 + i as u64, 0xcc);
        }
        memory.insert(0x4fff, 0xa5);
        memory.insert(0x5000 + (size * 4) as u64, 0x5a);
        conversion_tests::execute(&f, &mut memory, &[0x1000, 0x3000, 0x5000]);
        for (i, op) in fixtures::OPS.into_iter().enumerate() {
            let actual: Vec<_> = (0..size)
                .map(|j| memory[&(0x5000 + (i * size + offset(j)) as u64)])
                .collect();
            assert_eq!(
                actual,
                fixtures::expected(&a, &b, bits, op),
                "W={w} i{bits} {endian:?} {op:?} case={case}"
            );
        }
        assert_eq!(memory[&0x4fff], 0xa5);
        assert_eq!(memory[&(0x5000 + (size * 4) as u64)], 0x5a);
        for (base, input) in [(0x1000, &a), (0x3000, &b)] {
            for (i, &byte) in input.iter().enumerate() {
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
fn division_covers_source_widths_and_endian() {
    for w in [8, 16, 32, 64] {
        for bits in [
            1, 3, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 257,
        ] {
            for endian in [Endianness::Little, Endianness::Big] {
                check(w, bits, endian);
            }
        }
    }
}

#[test]
fn division_round_count_can_exceed_one_computation_limb() {
    check(8, 256, Endianness::Little);
    check(8, 1024, Endianness::Big);
}

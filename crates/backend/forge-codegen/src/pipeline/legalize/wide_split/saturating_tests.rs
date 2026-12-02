use super::checked_tests::fixtures as inputs;
use super::*;
use std::collections::HashMap;
#[path = "../../../../tests/fixtures/saturating.rs"]
mod fixtures;

#[test]
fn saturation_uses_source_width_across_limbs_and_endian() {
    for w in [8, 16, 32, 64] {
        for bits in [1, 3, 7, 8, 16, 32, 64, 65, 127, 128, 191, 257] {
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
        "saturating",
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
        Opcode::SaddSat => b.sadd_sat(a, c),
        Opcode::SsubSat => b.ssub_sat(a, c),
        Opcode::UaddSat => b.uadd_sat(a, c),
        Opcode::UsubSat => b.usub_sat(a, c),
        _ => unreachable!(),
    };
    b.store(value, p[2]);
    b.ret(&[]);
    let mut f = b.finish().unwrap();
    split(&mut f, w).unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    assert_eq!(split(&mut f, w).unwrap().total(), 0);
    assert!(
        f.dfg
            .insts()
            .all(|(_, i)| i.is_tombstone() || !saturating::handles(i.opcode))
    );
    for (case, (a, c)) in inputs::cases(bits).into_iter().enumerate() {
        let expected = fixtures::expected(&a, &c, bits, op);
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
            (0x1000, inputs::bytes(&a, bits)),
            (0x3000, inputs::bytes(&c, bits)),
            (0x5000, vec![0xcc; size]),
        ] {
            for (i, byte) in bytes.into_iter().enumerate() {
                memory.insert(base + offset(i) as u64, byte);
            }
        }
        super::conversion_tests::execute(&f, &mut memory, &[0x1000, 0x3000, 0x5000]);
        let actual: Vec<_> = (0..size)
            .map(|i| memory[&(0x5000 + offset(i) as u64)])
            .collect();
        assert_eq!(
            actual, expected,
            "W={w} i{bits} {op:?} {endian:?} case={case}"
        );
        assert_eq!(memory[&(0x5000 + size as u64)], 0xcc);
    }
}

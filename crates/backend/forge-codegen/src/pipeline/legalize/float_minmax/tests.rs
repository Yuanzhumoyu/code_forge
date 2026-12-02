use super::*;
use std::collections::HashMap;

#[test]
fn minmax_preserves_number_order_nan_and_zero_across_layouts() {
    for word in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for fmt in [
                FloatFmt::new(3, 4),
                FloatFmt::new(5, 10),
                FloatFmt::F32,
                FloatFmt::F64,
            ] {
                for op in [Opcode::Fmin, Opcode::Fmax] {
                    check(word, endian, fmt, op);
                }
            }
        }
    }
}

fn check(word: u32, endian: Endianness, fmt: FloatFmt, op: Opcode) {
    let types = TypeContext::new();
    let ty = types.float_ty_fmt(fmt);
    let mut builder = FunctionBuilder::new(
        "minmax",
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
    layout.pointer_layout.insert(0, (word / 8, word / 8));
    builder.set_data_layout(layout);
    let (_, p) = builder.create_entry_block();
    let a = builder.fload(p[0], ty);
    let b = builder.fload(p[1], ty);
    let result = builder.emit1(op, vec![a, b], vec![], ty, InstFlags::NONE);
    builder.fstore(result, p[2]);
    builder.ret(&[]);
    let mut f = builder.finish().unwrap();
    expand(&mut f).unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    assert_eq!(expand(&mut f).unwrap().total(), 0);
    super::super::wide_split::split(&mut f, word).unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();

    let bits = u32::from(fmt.total_bits());
    let sign = 1u64 << (bits - 1);
    let infinity = ((1u64 << fmt.exp_bits) - 1) << fmt.mant_bits;
    let one = ((1u64 << (fmt.exp_bits - 1)) - 1) << fmt.mant_bits;
    // A mathematical ordering of named values, rather than the lowering's
    // sign/magnitude comparison. Zero signs have their required min/max order.
    let ordered = [
        sign | infinity,
        sign | (infinity - 1),
        sign | one,
        sign | 1,
        sign,
        0,
        1,
        one,
        infinity - 1,
        infinity,
    ];
    for (i, &a) in ordered.iter().enumerate() {
        for (j, &b) in ordered.iter().enumerate() {
            let expected = ordered[if op == Opcode::Fmin {
                i.min(j)
            } else {
                i.max(j)
            }];
            assert_eq!(
                execute(&f, bits, a, b),
                expected,
                "{word}/{endian:?}/{fmt:?}/{op:?}/{i}/{j}"
            );
        }
        for nan in [
            infinity | 1,
            infinity | (1 << (fmt.mant_bits - 1)),
            sign | infinity | 1,
        ] {
            assert_eq!(execute(&f, bits, nan, a), a);
            assert_eq!(execute(&f, bits, a, nan), a);
            assert!(execute(&f, bits, nan, nan) & !sign > infinity);
        }
    }
}

fn execute(f: &Function, bits: u32, a: u64, b: u64) -> u64 {
    let size = bits.div_ceil(8);
    let endian = f.types.borrow().data_layout.endianness;
    let offset = |i| {
        if endian == Endianness::Little {
            i
        } else {
            size - 1 - i
        }
    };
    let mut memory = HashMap::new();
    for (base, value) in [(160, a), (192, b), (224, 0)] {
        for i in 0..size {
            memory.insert(base + u64::from(offset(i)), (value >> (i * 8)) as u8);
        }
        memory.insert(base + u64::from(size), 0xcc);
    }
    super::super::wide_split::conversion_tests::execute(f, &mut memory, &[160, 192, 224]);
    for base in [160, 192, 224] {
        assert_eq!(memory[&(base + u64::from(size))], 0xcc);
    }
    (0..size).fold(0, |result, i| {
        result | (u64::from(memory[&(224 + u64::from(offset(i)))]) << (i * 8))
    })
}

#[test]
fn malformed_minmax_formats_are_input_errors_before_expansion() {
    for fmt in [
        FloatFmt::new(1, 4),
        FloatFmt::new(3, 0),
        FloatFmt::new(u8::MAX, u16::MAX),
    ] {
        let types = TypeContext::new();
        let ty = types.float_ty_fmt(fmt);
        let mut b = FunctionBuilder::new(
            "invalid",
            types,
            FunctionSignature::new(&[(ty, "a"), (ty, "b")], &[ty]),
        );
        let (_, p) = b.create_entry_block();
        let result = b.emit1(Opcode::Fmin, p.to_vec(), vec![], ty, InstFlags::NONE);
        b.ret(&[result]);
        assert!(matches!(
            expand(&mut b.finish().unwrap()),
            Err(IrError::Semantic(_))
        ));
    }
}

#[test]
fn valid_minmax_format_beyond_carrier_limit_keeps_capability_identity() {
    let types = TypeContext::new();
    let ty = types.float_ty_fmt(FloatFmt::new(15, 4096));
    let mut b = FunctionBuilder::new(
        "large",
        types,
        FunctionSignature::new(&[(ty, "a"), (ty, "b")], &[ty]),
    );
    let (_, p) = b.create_entry_block();
    let result = b.emit1(Opcode::Fmax, p.to_vec(), vec![], ty, InstFlags::NONE);
    b.ret(&[result]);
    let error = expand(&mut b.finish().unwrap()).unwrap_err();
    assert!(matches!(&error, IrError::Unsupported(_)));
    assert!(error.to_string().contains("[cap:WIDE_INT_SHAPE]"));
}

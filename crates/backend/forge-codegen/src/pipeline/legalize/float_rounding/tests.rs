use super::*;
use std::collections::HashMap;

fn build(word: u32, endian: Endianness, fmt: FloatFmt, op: Opcode) -> Function {
    let types = TypeContext::new();
    let ty = types.float_ty_fmt(fmt);
    let mut b = FunctionBuilder::new(
        "rounding",
        types,
        FunctionSignature::new(&[(TypeId::PTR, "in"), (TypeId::PTR, "out")], &[]),
    );
    let mut layout = DataLayout {
        endianness: endian,
        ..Default::default()
    };
    layout.pointer_layout.insert(0, (word / 8, word / 8));
    b.set_data_layout(layout);
    let (_, p) = b.create_entry_block();
    let x = b.fload(p[0], ty);
    let r = b.emit1(op, vec![x], vec![], ty, InstFlags::NONE);
    b.fstore(r, p[1]);
    b.ret(&[]);
    b.finish().unwrap()
}

// 独立数值模型按“有效数 × 2^指数”解码，并区分次正规数的隐含首位规则。
// 所选格式的每个有限值都能被 f64 精确表示；这里不复制合法化的位截断算法。
fn number(raw: u64, fmt: FloatFmt) -> f64 {
    // 标准格式直接使用宿主解码，避免 powi 在最小 f64 次正规数处先行下溢。
    if fmt == FloatFmt::F64 {
        return f64::from_bits(raw);
    }
    if fmt == FloatFmt::F32 {
        return f64::from(f32::from_bits(raw as u32));
    }
    let m = u32::from(fmt.mant_bits);
    let sign = 1u64 << (fmt.total_bits() - 1);
    let exp_mask = (1u64 << fmt.exp_bits) - 1;
    let exp = (raw >> m) & exp_mask;
    let fraction = raw & ((1u64 << m) - 1);
    let magnitude = if exp == exp_mask {
        if fraction == 0 {
            f64::INFINITY
        } else {
            f64::NAN
        }
    } else {
        let significand = fraction + if exp == 0 { 0 } else { 1u64 << m };
        let bias = (1i32 << (fmt.exp_bits - 1)) - 1;
        (significand as f64) * 2f64.powi(exp.max(1) as i32 - bias - m as i32)
    };
    if raw & sign != 0 {
        -magnitude
    } else {
        magnitude
    }
}

fn execute(f: &Function, bits: u32, input: u64) -> u64 {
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
    for (base, value) in [(160, input), (192, 0)] {
        for i in 0..size {
            memory.insert(base + u64::from(offset(i)), (value >> (i * 8)) as u8);
        }
        memory.insert(base + u64::from(size), 0xcc);
    }
    super::super::wide_split::conversion_tests::execute(f, &mut memory, &[160, 192]);
    for base in [160, 192] {
        assert_eq!(memory[&(base + u64::from(size))], 0xcc);
    }
    (0..size).fold(0, |r, i| {
        r | (u64::from(memory[&(192 + u64::from(offset(i)))]) << (i * 8))
    })
}

#[test]
fn rounding_matches_numbers_across_formats_widths_and_endianness() {
    for fmt in [
        FloatFmt::new(2, 5),
        FloatFmt::new(3, 4),
        FloatFmt::new(3, 5),
        FloatFmt::new(5, 10),
        FloatFmt::F32,
        FloatFmt::F64,
    ] {
        let bits = u32::from(fmt.total_bits());
        let sign = 1u64 << (bits - 1);
        let infinity = ((1u64 << fmt.exp_bits) - 1) << fmt.mant_bits;
        let maximum = number(infinity - 1, fmt);
        let mut inputs = vec![0, 1, infinity - 1, infinity, infinity + 1];
        if bits <= 9 {
            inputs.extend(0..sign);
        } else {
            let bias = (1u64 << (fmt.exp_bits - 1)) - 1;
            for exponent in [
                bias - 1,
                bias,
                bias + 1,
                bias + 2,
                bias + u64::from(fmt.mant_bits),
            ] {
                for fraction in [
                    0,
                    1,
                    1u64 << (fmt.mant_bits - 1),
                    (1u64 << fmt.mant_bits) - 1,
                ] {
                    let x = (exponent << fmt.mant_bits) | fraction;
                    inputs.extend([x - 1, x, x + 1]);
                }
            }
        }
        inputs.sort_unstable();
        inputs.dedup();
        for word in [8, 16, 32, 64] {
            for endian in [Endianness::Little, Endianness::Big] {
                for op in [
                    Opcode::Ffloor,
                    Opcode::Fceil,
                    Opcode::Ftrunc,
                    Opcode::Fround,
                ] {
                    let mut f = build(word, endian, fmt, op);
                    expand(&mut f).unwrap();
                    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                    assert_eq!(expand(&mut f).unwrap().total(), 0);
                    super::super::wide_split::split(&mut f, word).unwrap();
                    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                    for raw in inputs.iter().flat_map(|&x| [x, x | sign]) {
                        let x = number(raw, fmt);
                        let mut expected = match op {
                            Opcode::Ffloor => x.floor(),
                            Opcode::Fceil => x.ceil(),
                            Opcode::Ftrunc => x.trunc(),
                            Opcode::Fround => x.round_ties_even(),
                            _ => unreachable!(),
                        };
                        // 小指数格式向上取整也可能溢出，例如 e2m5 的最大有限值。
                        // 期望值还需遵守目标格式的范围，不能直接使用宿主范围。
                        if expected.abs() > maximum {
                            expected = f64::INFINITY.copysign(expected);
                        }
                        let actual = number(execute(&f, bits, raw), fmt);
                        assert!(
                            if expected.is_nan() {
                                actual.is_nan()
                            } else {
                                actual.to_bits() == expected.to_bits()
                            },
                            "{word}/{endian:?}/{fmt:?}/{op:?}/{raw:x}: {actual} != {expected}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn format_errors_keep_input_and_capability_classes_separate() {
    for fmt in [
        FloatFmt::new(1, 4),
        FloatFmt::new(3, 0),
        FloatFmt::new(u8::MAX, u16::MAX),
    ] {
        let mut f = build(64, Endianness::Little, fmt, Opcode::Fround);
        assert!(matches!(expand(&mut f), Err(IrError::Semantic(_))));
    }
    let mut f = build(
        64,
        Endianness::Little,
        FloatFmt::new(15, 4096),
        Opcode::Fround,
    );
    let error = expand(&mut f).unwrap_err();
    assert!(matches!(&error, IrError::Unsupported(_)));
    assert!(error.to_string().contains("[cap:WIDE_INT_SHAPE]"));
}

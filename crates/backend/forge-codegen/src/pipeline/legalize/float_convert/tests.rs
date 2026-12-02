use super::*;
use std::collections::HashMap;

#[test]
fn oversized_float_format_is_rejected_before_width_arithmetic() {
    let types = TypeContext::new();
    let float = types.float_ty_fmt(FloatFmt::new(u8::MAX, u16::MAX));
    let mut b = FunctionBuilder::new(
        "oversized",
        types,
        FunctionSignature::new(&[(float, "value")], &[TypeId::I8]),
    );
    let (_, args) = b.create_entry_block();
    let result = b.fptosi_sat(args[0], TypeId::I8);
    b.ret(&[result]);
    let mut f = b.finish().unwrap();
    assert!(expand(&mut f).is_err());
}

fn build(
    op: Opcode,
    from: TypeId,
    to: TypeId,
    types: TypeContext,
    w: u32,
    endian: Endianness,
) -> Function {
    let mut b = FunctionBuilder::new(
        "convert",
        types,
        FunctionSignature::new(&[(TypeId::PTR, "in"), (TypeId::PTR, "out")], &[]),
    );
    let mut layout = DataLayout {
        endianness: endian,
        ..Default::default()
    };
    layout.pointer_layout.insert(0, (w / 8, w / 8));
    b.set_data_layout(layout);
    let (_, p) = b.create_entry_block();
    let value = if b.type_ctx().is_float(from) {
        b.fload(p[0], from)
    } else {
        b.load(p[0], from)
    };
    let result = b.emit1(
        op,
        vec![value],
        vec![Immediate::Type(to)],
        to,
        InstFlags::NONE,
    );
    if b.type_ctx().is_float(to) {
        b.fstore(result, p[1]);
    } else {
        b.store(result, p[1]);
    }
    b.ret(&[]);
    let mut f = b.finish().unwrap();
    expand(&mut f).unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    assert_eq!(expand(&mut f).unwrap().total(), 0);
    super::super::wide_split::split(&mut f, w).unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    f
}

fn run(f: &Function, input: u128, src: u32, dst: u32) -> u128 {
    // 地址放在 i8 也可表示的范围；输入/输出/私有槽互不重叠。
    let endian = f.types.borrow().data_layout.endianness;
    let mut memory = HashMap::new();
    for i in 0..src.div_ceil(8) {
        let offset = if endian == Endianness::Little {
            i
        } else {
            src.div_ceil(8) - 1 - i
        };
        memory.insert(160 + u64::from(offset), (input >> (i * 8)) as u8);
    }
    for i in 0..dst.div_ceil(8) {
        memory.insert(192 + u64::from(i), 0xcc);
    }
    super::super::wide_split::conversion_tests::execute(f, &mut memory, &[160, 192]);
    let mut result = 0u128;
    for i in 0..dst.div_ceil(8) {
        let offset = if endian == Endianness::Little {
            i
        } else {
            dst.div_ceil(8) - 1 - i
        };
        result |= u128::from(memory[&(192 + u64::from(offset))]) << (i * 8);
    }
    result & (u128::MAX >> (128 - dst))
}

#[test]
fn integer_to_float_rounds_once_across_word_sizes_and_endian() {
    for w in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for bits in [1, 8, 16, 24, 32, 48, 64, 128] {
                for signed in [false, true] {
                    for (float, width) in [(TypeId::F32, 32), (TypeId::F64, 64)] {
                        let types = TypeContext::new();
                        let int = types.int_ty(bits);
                        let f = build(
                            if signed {
                                Opcode::Sitofp
                            } else {
                                Opcode::Uitofp
                            },
                            int,
                            float,
                            types,
                            w,
                            endian,
                        );
                        let mask = u128::MAX >> (128 - bits);
                        for value in [
                            0,
                            1,
                            mask,
                            mask >> 1,
                            1 << (bits - 1),
                            (1 << 54) + (1 << 30) + 1,
                            (1 << 100) + (1 << 76) + 1,
                        ] {
                            let value = value & mask;
                            let s = ((value << (128 - bits)) as i128) >> (128 - bits);
                            let expected = if width == 32 {
                                u128::from(if signed { s as f32 } else { value as f32 }.to_bits())
                            } else {
                                u128::from(if signed { s as f64 } else { value as f64 }.to_bits())
                            };
                            assert_eq!(
                                run(&f, value, bits, width),
                                expected,
                                "W={w} bits={bits} signed={signed} float={width} value={value:x}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn float_to_integer_saturates_nan_and_extremes_across_layouts() {
    for w in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for bits in [1, 8, 16, 24, 32, 48, 64, 128] {
                for signed in [false, true] {
                    for (float, width) in [(TypeId::F32, 32), (TypeId::F64, 64)] {
                        let types = TypeContext::new();
                        let int = types.int_ty(bits);
                        let f = build(
                            if signed {
                                Opcode::FptosiSat
                            } else {
                                Opcode::FptouiSat
                            },
                            float,
                            int,
                            types,
                            w,
                            endian,
                        );
                        for value in [
                            0.0,
                            -0.0,
                            0.75,
                            -0.75,
                            1.0,
                            -1.0,
                            127.99,
                            -129.0,
                            65535.9,
                            f64::MIN_POSITIVE,
                            f64::from_bits(1),
                            f64::NAN,
                            f64::INFINITY,
                            f64::NEG_INFINITY,
                            2.0f64.powi(bits as i32),
                            -2.0f64.powi(bits as i32 - 1),
                            2.0f64.powi(bits as i32 - 1),
                        ] {
                            let (raw, value) = if width == 32 {
                                (u128::from((value as f32).to_bits()), (value as f32) as f64)
                            } else {
                                (u128::from(value.to_bits()), value)
                            };
                            let mask = u128::MAX >> (128 - bits);
                            let expected = if signed {
                                let min = i128::MIN >> (128 - bits);
                                let max = i128::MAX >> (128 - bits);
                                (value as i128).clamp(min, max) as u128 & mask
                            } else {
                                (value as u128).min(mask)
                            };
                            assert_eq!(
                                run(&f, raw, width, bits),
                                expected,
                                "W={w} bits={bits} signed={signed} float={width} value={value}"
                            );
                        }
                    }
                }
            }
        }
    }
}

/// 穷举小格式的所有位图，以实数值和相邻候选距离为参照；同宽不同格式不能混用。
#[test]
fn custom_float_formats_use_exponent_and_significand() {
    for fmt in [
        FloatFmt::new(2, 5),
        FloatFmt::new(3, 4),
        FloatFmt::new(4, 3),
        FloatFmt::new(5, 2),
    ] {
        let m = u32::from(fmt.mant_bits);
        let exponent_mask = (1u32 << fmt.exp_bits) - 1;
        let bias = (1i32 << (fmt.exp_bits - 1)) - 1;
        let decode = |raw: u32| {
            let exponent = (raw >> m) & exponent_mask;
            let fraction = raw & ((1 << m) - 1);
            let magnitude = if exponent == exponent_mask {
                if fraction == 0 {
                    f64::INFINITY
                } else {
                    f64::NAN
                }
            } else if exponent == 0 {
                f64::from(fraction) * 2.0f64.powi(1 - bias - m as i32)
            } else {
                f64::from((1 << m) + fraction) * 2.0f64.powi(exponent as i32 - bias - m as i32)
            };
            if raw & 128 != 0 {
                -magnitude
            } else {
                magnitude
            }
        };
        for w in [8, 32] {
            for endian in [Endianness::Little, Endianness::Big] {
                for signed in [false, true] {
                    let types = TypeContext::new();
                    let float = types.float_ty_fmt(fmt);
                    let f = build(
                        if signed {
                            Opcode::FptosiSat
                        } else {
                            Opcode::FptouiSat
                        },
                        float,
                        TypeId::I8,
                        types,
                        w,
                        endian,
                    );
                    for raw in 0u32..256 {
                        let expected = if signed {
                            (decode(raw) as i8) as u8
                        } else {
                            decode(raw) as u8
                        };
                        assert_eq!(
                            run(&f, raw.into(), 8, 8),
                            expected.into(),
                            "{fmt:?} raw={raw}"
                        );
                    }
                    let types = TypeContext::new();
                    let float = types.float_ty_fmt(fmt);
                    let f = build(
                        if signed {
                            Opcode::Sitofp
                        } else {
                            Opcode::Uitofp
                        },
                        TypeId::I8,
                        float,
                        types,
                        w,
                        endian,
                    );
                    for raw in 0u8..=255 {
                        let value = if signed {
                            f64::from(raw as i8)
                        } else {
                            f64::from(raw)
                        };
                        let magnitude = value.abs();
                        let infinity = exponent_mask << m;
                        let last = decode(infinity - 1);
                        let step = last - decode(infinity - 2);
                        let mut expected = infinity;
                        if magnitude < last + step / 2.0 {
                            let mut distance = f64::INFINITY;
                            for candidate in 0..infinity {
                                let next = (decode(candidate) - magnitude).abs();
                                if next < distance || (next == distance && candidate & 1 == 0) {
                                    distance = next;
                                    expected = candidate;
                                }
                            }
                        }
                        if value < 0.0 {
                            expected |= 128;
                        }
                        assert_eq!(
                            run(&f, raw.into(), 8, 8),
                            expected.into(),
                            "{fmt:?} signed={signed} value={value}"
                        );
                    }
                }
            }
        }
    }
}

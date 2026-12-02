use super::*;
use std::collections::HashMap;

fn build(word: u32, endian: Endianness, fmt: FloatFmt) -> Function {
    let types = TypeContext::new();
    let ty = types.float_ty_fmt(fmt);
    let mut b = FunctionBuilder::new(
        "remainder",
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
    b.set_data_layout(layout);
    let (_, p) = b.create_entry_block();
    let a = b.fload(p[0], ty);
    let divisor = b.fload(p[1], ty);
    // 简便构造器只识别内建浮点 TypeId；自定义格式通过有类型的通用入口构造。
    let r = b.emit1(Opcode::Frem, vec![a, divisor], vec![], ty, InstFlags::NONE);
    b.fstore(r, p[2]);
    b.ret(&[]);
    b.finish().unwrap()
}

// 所选小格式都可在 f64 中精确表示；期望值直接调用宿主 fmod，不复制移位求余。
// f64 本身用 from_bits 解码，避免先计算 2^-1074 时发生中间下溢。
fn number(raw: u64, fmt: FloatFmt) -> f64 {
    if fmt == FloatFmt::F64 {
        return f64::from_bits(raw);
    }
    if fmt == FloatFmt::F32 {
        return f64::from(f32::from_bits(raw as u32));
    }
    let m = u32::from(fmt.mant_bits);
    let mask = (1u64 << fmt.exp_bits) - 1;
    let exponent = (raw >> m) & mask;
    let fraction = raw & ((1u64 << m) - 1);
    let magnitude = if exponent == mask {
        if fraction == 0 {
            f64::INFINITY
        } else {
            f64::NAN
        }
    } else {
        let significand = fraction + if exponent == 0 { 0 } else { 1u64 << m };
        let bias = (1i32 << (fmt.exp_bits - 1)) - 1;
        (significand as f64) * 2f64.powi(exponent.max(1) as i32 - bias - m as i32)
    };
    if raw & (1u64 << (fmt.total_bits() - 1)) != 0 {
        -magnitude
    } else {
        magnitude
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
    for (base, value) in [(144, a), (168, b), (192, 0)] {
        for i in 0..size {
            memory.insert(base + u64::from(offset(i)), (value >> (i * 8)) as u8);
        }
        memory.insert(base - 1, 0xcc);
        memory.insert(base + u64::from(size), 0xcc);
    }
    super::super::wide_split::conversion_tests::execute(f, &mut memory, &[144, 168, 192]);
    // 两侧哨兵同时检查非字节对齐格式，避免宽载体访存越过浮点对象边界。
    for base in [144, 168, 192] {
        assert_eq!(memory[&(base - 1)], 0xcc);
        assert_eq!(memory[&(base + u64::from(size))], 0xcc);
    }
    (0..size).fold(0, |r, i| {
        r | (u64::from(memory[&(192 + u64::from(offset(i)))]) << (i * 8))
    })
}

#[test]
fn remainder_matches_independent_numbers_across_formats_and_layouts() {
    for fmt in [
        FloatFmt::new(2, 2),
        FloatFmt::new(2, 5),
        FloatFmt::new(3, 5),
        FloatFmt::new(5, 10),
        FloatFmt::F32,
        FloatFmt::F64,
    ] {
        let bits = u32::from(fmt.total_bits());
        let sign = 1u64 << (bits - 1);
        let infinity = ((1u64 << fmt.exp_bits) - 1) << fmt.mant_bits;
        let one = ((1u64 << (fmt.exp_bits - 1)) - 1) << fmt.mant_bits;
        let normal = 1u64 << fmt.mant_bits;
        let mut pairs = vec![
            (0, one),
            (one, 0),
            (one, infinity),
            (infinity, one),
            (infinity, infinity),
            (infinity + 1, one),
            (one, infinity + 1),
            (one, one),
            (one - 1, one),
            (one + 1, one),
            (one, one - 1),
            (1, 3),
            (3, 2),
            (normal - 1, 3),
            (normal, 3),
            (normal + 1, normal - 1),
            (infinity - 1, 3),
            (infinity - 1, one + 1),
            (one, 3),
            (infinity - 1, infinity - 2),
        ];
        if bits <= 5 {
            // 最小格式穷举全部幅值组合；四种符号组合由下方公共路径补齐。
            pairs.extend((0..sign).flat_map(|a| (0..sign).map(move |b| (a, b))));
        }
        for word in [8, 16, 32, 64] {
            for endian in [Endianness::Little, Endianness::Big] {
                let mut f = build(word, endian, fmt);
                expand(&mut f).unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                assert_eq!(expand(&mut f).unwrap().total(), 0);
                super::super::wide_split::split(&mut f, word).unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                for &(a, b) in &pairs {
                    for sa in [0, sign] {
                        for sb in [0, sign] {
                            let (a, b) = (a | sa, b | sb);
                            let expected = number(a, fmt) % number(b, fmt);
                            let actual = number(execute(&f, bits, a, b), fmt);
                            assert!(
                                if expected.is_nan() {
                                    actual.is_nan()
                                } else {
                                    actual.to_bits() == expected.to_bits()
                                },
                                "{word}/{endian:?}/{fmt:?}/{a:x}%{b:x}: {actual} != {expected}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn remainder_format_errors_preserve_semantic_and_capability_classes() {
    for fmt in [
        FloatFmt::new(1, 4),
        FloatFmt::new(3, 0),
        FloatFmt::new(u8::MAX, u16::MAX),
    ] {
        let mut f = build(64, Endianness::Little, fmt);
        assert!(matches!(expand(&mut f), Err(IrError::Semantic(_))));
    }
    let mut f = build(64, Endianness::Little, FloatFmt::new(15, 4096));
    let error = expand(&mut f).unwrap_err();
    assert!(matches!(&error, IrError::Unsupported(_)));
    assert!(error.to_string().contains("[cap:WIDE_INT_SHAPE]"));
}

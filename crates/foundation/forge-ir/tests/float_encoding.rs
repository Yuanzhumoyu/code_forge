//! 独立位模式与宿主数值核对浮点编解码，覆盖自定义格式和很长的精确有效数。
use forge_ir::{Big, FloatFormat};

#[test]
fn from_f64_keeps_subnormal_signs() {
    for magnitude in [0, 1, 2, 3, 1 << 25, (1 << 52) - 1, 1 << 52] {
        for sign in [0, 1 << 63] {
            let bits = magnitude | sign;
            let value = Big::from_f64(f64::from_bits(bits)).unwrap();
            assert_eq!(
                value.to_float_bits(FloatFormat::F64),
                Some(u128::from(bits))
            );
        }
    }
    assert!(Big::from_f64(f64::NAN).is_none());
}

#[test]
fn dynamic_formats_match_independent_binary_values() {
    for fmt in [
        FloatFormat {
            exp_bits: 2,
            sig_bits: 1,
        },
        FloatFormat {
            exp_bits: 3,
            sig_bits: 4,
        },
        FloatFormat {
            exp_bits: 5,
            sig_bits: 7,
        },
        FloatFormat {
            exp_bits: 8,
            sig_bits: 7,
        },
        FloatFormat::F16,
    ] {
        let bias = (1 << (fmt.exp_bits - 1)) - 1;
        let exponent_mask = (1u128 << fmt.exp_bits) - 1;
        let fraction_mask = (1u128 << fmt.sig_bits) - 1;
        for bits in 0..1u128 << fmt.total_bits() {
            let exp = (bits >> fmt.sig_bits) & exponent_mask;
            let fraction = bits & fraction_mask;
            let value = Big::from_float_bits(bits, fmt);
            if exp == exponent_mask && fraction != 0 {
                assert!(value.is_none(), "NaN: {fmt:?}/{bits:x}");
                continue;
            }
            // 这些小格式在 f64 中均可精确表示；期望值不调用被测编解码器。
            let magnitude = if exp == exponent_mask {
                f64::INFINITY
            } else {
                let significand = fraction + if exp == 0 { 0 } else { 1 << fmt.sig_bits };
                (significand as f64) * 2f64.powi(exp.max(1) as i32 - bias - fmt.sig_bits as i32)
            };
            let expected = if bits >> (fmt.total_bits() - 1) != 0 {
                -magnitude
            } else {
                magnitude
            };
            let value = value.unwrap();
            assert_eq!(
                value.to_float_bits(FloatFormat::F64),
                Some(u128::from(expected.to_bits())),
                "{fmt:?}/{bits:x}"
            );
            assert_eq!(value.to_float_bits(fmt), Some(bits), "{fmt:?}/{bits:x}");
        }
    }
}

fn exact(bits: u128) -> Big {
    let Big::Float(value) = Big::from_float_bits(bits, FloatFormat::F128).unwrap() else {
        unreachable!()
    };
    Big::Float(value.with_precision(0).value())
}

#[test]
fn encoding_uses_the_leading_exponent_of_long_significands() {
    let one = 16383u128 << 112;
    let sign = 1u128 << 127;
    // 最低位指数小于 -32000，整个数仍然接近 1，不能按该指数直接判为零。
    let tiny = exact(1) * exact(1);
    for (value, expected) in [
        (exact(one) + tiny.clone(), one),
        (exact(one) - tiny.clone(), one),
        (-exact(one) - tiny, one | sign),
    ] {
        assert_eq!(value.to_float_bits(FloatFormat::F128), Some(expected));
    }
}

#[test]
fn format_exponents_are_not_limited_to_builtin_ranges() {
    let fmt = FloatFormat {
        exp_bits: 17,
        sig_bits: 3,
    };
    let bias = (1u128 << 16) - 1;
    for exponent in [-30_000i64, 0, 30_000] {
        let bits = ((bias as i64 + exponent) as u128) << 3;
        let value = Big::from_float_bits(bits, fmt).unwrap();
        assert_eq!(value.to_float_bits(fmt), Some(bits));
        let expected = match exponent {
            e if e < 0 => 0,
            0 => 1f64.to_bits(),
            _ => f64::INFINITY.to_bits(),
        };
        assert_eq!(
            value.to_float_bits(FloatFormat::F64),
            Some(u128::from(expected))
        );
    }
}

#[test]
fn invalid_formats_are_rejected_before_shifting() {
    for fmt in [
        FloatFormat {
            exp_bits: 0,
            sig_bits: 10,
        },
        FloatFormat {
            exp_bits: 1,
            sig_bits: 10,
        },
        FloatFormat {
            exp_bits: 8,
            sig_bits: 0,
        },
        FloatFormat {
            exp_bits: 8,
            sig_bits: 120,
        },
        FloatFormat {
            exp_bits: u32::MAX,
            sig_bits: 1,
        },
        FloatFormat {
            exp_bits: 8,
            sig_bits: u32::MAX,
        },
        FloatFormat {
            exp_bits: isize::BITS,
            sig_bits: 1,
        },
    ] {
        assert!(Big::from_float_bits(0, fmt).is_none(), "{fmt:?}");
        assert!(Big::F_ZERO.to_float_bits(fmt).is_none(), "{fmt:?}");
    }
}

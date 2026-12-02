//! 目标中点两侧的最低位必须参与舍入，固定数量守卫位不能代替精确中间值。
use forge_ir::{Big, FloatFormat, Opcode, TypeId};
use forge_opt::{ConstValue, scalar::const_fold::fold_opcode};

const FORMATS: [(TypeId, FloatFormat); 4] = [
    (TypeId::F16, FloatFormat::F16),
    (TypeId::F32, FloatFormat::F32),
    (TypeId::F64, FloatFormat::F64),
    (TypeId::F128, FloatFormat::F128),
];

fn folded(op: Opcode, bits: &[u128], ty: TypeId, fmt: FloatFormat) -> u128 {
    let args: Vec<_> = bits
        .iter()
        .map(|&bits| ConstValue::Float(Big::from_float_bits(bits, fmt).unwrap(), ty))
        .collect();
    let ConstValue::Float(value, actual_ty) = fold_opcode(&op, &args, &[], ty).unwrap().unwrap()
    else {
        panic!("浮点结果")
    };
    assert_eq!(actual_ty, ty);
    value.to_float_bits(fmt).unwrap()
}

#[test]
fn multiplication_keeps_bits_beyond_the_rounding_midpoint() {
    for (ty, fmt) in FORMATS {
        let one = ((1u128 << (fmt.exp_bits - 1)) - 1) << fmt.sig_bits;
        let half = 1u128 << (fmt.sig_bits - 1);
        let sign = 1u128 << (fmt.total_bits() - 1);
        // (1+ulp)*(1.5+ulp) = 1.5+2.5ulp+ulp²：最后一项决定向上舍入。
        for sa in [0, sign] {
            for sb in [0, sign] {
                assert_eq!(
                    folded(
                        Opcode::Fmul,
                        &[(one + 1) | sa, (one + half + 1) | sb],
                        ty,
                        fmt
                    ),
                    (one + half + 3) | (sa ^ sb),
                    "{ty:?}"
                );
            }
        }
    }
}

#[test]
fn fma_tiny_addend_decides_which_side_of_midpoint() {
    for (ty, fmt) in FORMATS {
        let bias = (1u128 << (fmt.exp_bits - 1)) - 1;
        let one = bias << fmt.sig_bits;
        let large = ((2 * bias - 1) << fmt.sig_bits) + (1 << (fmt.sig_bits - 1));
        let sign = 1u128 << (fmt.total_bits() - 1);
        // 精确乘积恰好在偶数尾数与下一项的中点，极小正数把它推到上侧。
        assert_eq!(
            folded(Opcode::Fma, &[large, one + 3, 1], ty, fmt),
            large + 5,
            "{ty:?}"
        );
        assert_eq!(
            folded(Opcode::Fma, &[large, one + 3, sign | 1], ty, fmt),
            large + 4,
            "{ty:?}"
        );
    }
}

#[test]
fn fma_has_one_rounding_even_across_intermediate_overflow_and_underflow() {
    for (ty, fmt) in FORMATS {
        let bias = (1u128 << (fmt.exp_bits - 1)) - 1;
        let one = bias << fmt.sig_bits;
        let two = (bias + 1) << fmt.sig_bits;
        let sign = 1u128 << (fmt.total_bits() - 1);
        let large = (2 * bias) << fmt.sig_bits;
        let maximum = ((2 * bias + 1) << fmt.sig_bits) - 1;
        assert_eq!(
            folded(Opcode::Fma, &[large, two, maximum | sign], ty, fmt),
            (2 * bias - u128::from(fmt.sig_bits)) << fmt.sig_bits,
            "{ty:?}"
        );
        assert_eq!(folded(Opcode::Fma, &[1, 1, one], ty, fmt), one, "{ty:?}");
    }
}

#[test]
fn exact_arithmetic_keeps_ieee_zero_signs() {
    for (ty, fmt) in FORMATS {
        let one = ((1u128 << (fmt.exp_bits - 1)) - 1) << fmt.sig_bits;
        let sign = 1u128 << (fmt.total_bits() - 1);
        for (op, args, expected) in [
            (Opcode::Fadd, vec![sign, sign], sign),
            (Opcode::Fsub, vec![sign, 0], sign),
            (Opcode::Fsub, vec![one, one], 0),
            (Opcode::Fmul, vec![sign, one], sign),
            (Opcode::Fma, vec![sign, one, sign], sign),
            (Opcode::Fma, vec![sign, one, 0], 0),
            (Opcode::Fma, vec![one, one, one | sign], 0),
        ] {
            assert_eq!(folded(op, &args, ty, fmt), expected, "{ty:?}/{op:?}");
        }
    }
}

#[test]
fn finite_samples_match_independent_host_arithmetic() {
    let mut state = 0x6b34_f2a1_09e7_c85du64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for (ty, fmt) in [FORMATS[1], FORMATS[2]] {
        for _ in 0..512 {
            let raw = [next(), next(), next()];
            // 清除一位指数，保证输入有限；期望值由独立宿主指令产生。
            let args = raw.map(|x| {
                if ty == TypeId::F32 {
                    u128::from(x as u32 & 0xff7f_ffff)
                } else {
                    u128::from(x & 0xffef_ffff_ffff_ffff)
                }
            });
            for op in [Opcode::Fadd, Opcode::Fsub, Opcode::Fmul, Opcode::Fma] {
                let expected = if ty == TypeId::F32 {
                    let [a, b, c] = args.map(|x| f32::from_bits(x as u32));
                    u128::from(
                        match op {
                            Opcode::Fadd => a + b,
                            Opcode::Fsub => a - b,
                            Opcode::Fmul => a * b,
                            Opcode::Fma => a.mul_add(b, c),
                            _ => unreachable!(),
                        }
                        .to_bits(),
                    )
                } else {
                    let [a, b, c] = args.map(|x| f64::from_bits(x as u64));
                    u128::from(
                        match op {
                            Opcode::Fadd => a + b,
                            Opcode::Fsub => a - b,
                            Opcode::Fmul => a * b,
                            Opcode::Fma => a.mul_add(b, c),
                            _ => unreachable!(),
                        }
                        .to_bits(),
                    )
                };
                assert_eq!(
                    folded(op, &args, ty, fmt),
                    expected,
                    "{ty:?}/{op:?}/{args:x?}"
                );
            }
        }
    }
}

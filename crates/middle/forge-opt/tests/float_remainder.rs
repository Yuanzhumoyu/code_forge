//! 常量取余与运行时使用同一 fmod 契约：商向零截断，余数跟随被除数符号。
use forge_ir::*;
use forge_opt::{ConstValue, scalar::const_fold::fold_opcode};

fn folded(a: u128, b: u128, ty: TypeId, fmt: FloatFormat) -> Option<u128> {
    let args = [a, b].map(|bits| ConstValue::Float(Big::from_float_bits(bits, fmt).unwrap(), ty));
    fold_opcode(&Opcode::Frem, &args, &[], ty)
        .unwrap()
        .map(|value| {
            let ConstValue::Float(value, actual_ty) = value else {
                panic!("expected float")
            };
            assert_eq!(actual_ty, ty);
            value.to_float_bits(fmt).unwrap()
        })
}

#[test]
fn exact_division_preserves_negative_zero() {
    for (ty, fmt) in [
        (TypeId::F16, FloatFormat::F16),
        (TypeId::F32, FloatFormat::F32),
        (TypeId::F64, FloatFormat::F64),
        (TypeId::F128, FloatFormat::F128),
    ] {
        let sign = 1u128 << (fmt.total_bits() - 1);
        let encode = |x| Big::from_f64(x).unwrap().to_float_bits(fmt).unwrap();
        for a in [encode(-6.0), sign] {
            for b in [encode(3.0), encode(-3.0)] {
                assert_eq!(folded(a, b, ty, fmt), Some(sign), "{ty:?}/{a:x}%{b:x}");
            }
        }
    }
}

#[test]
fn finite_remainder_uses_truncation_and_exact_exponent_alignment() {
    for (ty, fmt) in [
        (TypeId::F32, FloatFormat::F32),
        (TypeId::F64, FloatFormat::F64),
    ] {
        let m = fmt.sig_bits;
        let infinity = ((1u128 << fmt.exp_bits) - 1) << m;
        let sign = 1u128 << (fmt.total_bits() - 1);
        let one = ((1u128 << (fmt.exp_bits - 1)) - 1) << m;
        let normal = 1u128 << m;
        for (a, b) in [
            (one + 1, one),
            (one, 3),
            (infinity - 1, 3),
            (infinity - 1, one + 1),
            (normal + 1, normal - 1),
            (3, 2),
        ] {
            for sa in [0, sign] {
                for sb in [0, sign] {
                    let (a, b) = (a | sa, b | sb);
                    let expected = if ty == TypeId::F32 {
                        u128::from((f32::from_bits(a as u32) % f32::from_bits(b as u32)).to_bits())
                    } else {
                        u128::from((f64::from_bits(a as u64) % f64::from_bits(b as u64)).to_bits())
                    };
                    assert_eq!(folded(a, b, ty, fmt), Some(expected), "{ty:?}/{a:x}%{b:x}");
                }
            }
        }
    }
    // f128 的极大商超出宿主浮点范围，余数却只有两个最小次正规单位。
    let fmt = FloatFormat::F128;
    let maximum = (0x7fffu128 << 112) - 1;
    // 最大有限有效数为 2^113-1，按最小次正规单位左移 32765 位；模 3 得 2。
    assert_eq!(folded(maximum, 3, TypeId::F128, fmt), Some(2));
}

#[test]
fn nan_producing_inputs_stay_unfolded() {
    let ty = TypeId::F64;
    let fmt = FloatFormat::F64;
    let one = u128::from(1f64.to_bits());
    let infinity = u128::from(f64::INFINITY.to_bits());
    assert_eq!(folded(one, 0, ty, fmt), None);
    assert_eq!(folded(infinity, one, ty, fmt), None);
}

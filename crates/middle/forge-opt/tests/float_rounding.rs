//! 常量折叠必须遵守 IR 的确定舍入模式，并保留零的符号。
//! 回归覆盖中点误用远离零、ceil 丢失负零，以及无穷输入触发 panic 三类缺陷。
use forge_ir::*;
use forge_opt::{ConstValue, scalar::const_fold::fold_opcode};

fn check(input: f64, op: Opcode) {
    let expected = match op {
        Opcode::Ffloor => input.floor(),
        Opcode::Fceil => input.ceil(),
        Opcode::Ftrunc => input.trunc(),
        Opcode::Fround => input.round_ties_even(),
        _ => unreachable!(),
    };
    for (ty, fmt) in [
        (TypeId::F16, FloatFormat::F16),
        (TypeId::F32, FloatFormat::F32),
        (TypeId::F64, FloatFormat::F64),
        (TypeId::F128, FloatFormat::F128),
    ] {
        let v = Big::from_f64(input).unwrap();
        let got = fold_opcode(&op, &[ConstValue::Float(v, ty)], &[], ty)
            .unwrap()
            .unwrap();
        let ConstValue::Float(got, _) = got else {
            panic!("expected a floating constant")
        };
        assert_eq!(
            got.to_float_bits(fmt),
            Big::from_f64(expected).unwrap().to_float_bits(fmt),
            "{input}/{op:?}/{ty:?}"
        );
    }
}

#[test]
fn nearest_uses_even_ties() {
    for x in [0.5, -0.5, 1.5, -1.5, 2.5, -2.5, 3.5, -3.5] {
        check(x, Opcode::Fround);
    }
}
#[test]
fn zeros_and_fractions_preserve_sign() {
    for op in [
        Opcode::Ffloor,
        Opcode::Fceil,
        Opcode::Ftrunc,
        Opcode::Fround,
    ] {
        for x in [0.0, -0.0, 0.25, -0.25, 0.75, -0.75, 1024.0, -1024.0] {
            check(x, op);
        }
    }
}
#[test]
fn infinities_do_not_panic_or_change() {
    for op in [
        Opcode::Ffloor,
        Opcode::Fceil,
        Opcode::Ftrunc,
        Opcode::Fround,
    ] {
        for x in [f64::INFINITY, f64::NEG_INFINITY] {
            check(x, op);
        }
    }
}

#[test]
fn large_f128_integers_do_not_pass_through_host_float_or_integer_widths() {
    let ty = TypeId::F128;
    let fmt = FloatFormat::F128;
    for op in [
        Opcode::Ffloor,
        Opcode::Fceil,
        Opcode::Ftrunc,
        Opcode::Fround,
    ] {
        for magnitude in [(16383u128 + 100) << 112, (0x7fffu128 << 112) - 1] {
            for bits in [magnitude, magnitude | (1u128 << 127)] {
                let input = Big::from_float_bits(bits, fmt).unwrap();
                let result = fold_opcode(&op, &[ConstValue::Float(input, ty)], &[], ty)
                    .unwrap()
                    .unwrap();
                let ConstValue::Float(result, _) = result else {
                    panic!("expected a floating constant")
                };
                assert_eq!(result.to_float_bits(fmt), Some(bits), "{op:?}/{bits:x}");
            }
        }
    }
}

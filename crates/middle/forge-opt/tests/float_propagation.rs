//! 每条浮点指令都是目标精度边界；传播不能把中间精确值带过下一条指令。
//! 三个优化 pass 共用这些回归，检查常量数值、IR 类型与 Bits 编码三者一致。
use forge_ir::*;
use forge_opt::{
    PassResult,
    scalar::{const_fold::fold_function, gvn::global_value_numbering, sccp::sccp},
};

type Pass = fn(&mut Function) -> Result<PassResult, IrError>;
const PASSES: [(&str, Pass); 3] = [
    ("fold", fold_function),
    ("sccp", sccp),
    ("gvn", global_value_numbering),
];

fn constant_result(f: &Function, value: Value, ty: TypeId) -> u128 {
    Verifier::with_ctx(f.types.clone()).verify(f).unwrap();
    assert_eq!(f.dfg.value_type(value), Some(ty));
    let (_, d) = f
        .dfg
        .insts()
        .find(|(_, d)| d.results.contains(&value))
        .unwrap();
    assert_eq!(d.opcode, Opcode::Fconst, "结果必须按浮点常量编码");
    let bits = f
        .constants
        .bits(d.immediates[0].as_const().unwrap())
        .expect("浮点常量必须使用 Bits 通道");
    assert_eq!(bits.width, ty.builtin_scalar_bits().unwrap());
    bits.bits
}

#[test]
fn intermediate_add_rounds_before_integral_rounding() {
    for (name, pass) in PASSES {
        for (op, a, b, expected) in [
            (Opcode::Fround, 0.5f32, 2f32.powi(-26), 0.0f32),
            (Opcode::Ffloor, 1.0, -2f32.powi(-26), 1.0),
            (Opcode::Fceil, 1.0, 2f32.powi(-25), 1.0),
            (Opcode::Ftrunc, -1.0, 2f32.powi(-26), -1.0),
        ] {
            let mut builder = FunctionBuilder::new(
                name,
                TypeContext::new(),
                FunctionSignature::new(&[], &[TypeId::F32]),
            );
            builder.create_entry_block();
            let a = builder.const_float(a.to_bits(), TypeId::F32);
            let b = builder.const_float(b.to_bits(), TypeId::F32);
            let sum = builder.fadd(a, b);
            let value = builder.emit1(op, vec![sum], vec![], TypeId::F32, InstFlags::NONE);
            builder.ret(&[value]);
            let mut f = builder.finish().unwrap();
            pass(&mut f).unwrap();
            assert_eq!(
                constant_result(&f, value, TypeId::F32),
                u128::from(expected.to_bits()),
                "{name}/{op:?}"
            );
        }
    }
}

#[test]
fn floating_constants_are_values_and_keep_their_encoding_and_result_type() {
    for (name, pass) in PASSES {
        for (ty, fmt) in [
            (TypeId::F16, FloatFormat::F16),
            (TypeId::F32, FloatFormat::F32),
            (TypeId::F64, FloatFormat::F64),
            (TypeId::F128, FloatFormat::F128),
        ] {
            let mut builder =
                FunctionBuilder::new(name, TypeContext::new(), FunctionSignature::new(&[], &[ty]));
            builder.create_entry_block();
            let a =
                builder.const_float(Big::from_f64(1.5).unwrap().to_float_bits(fmt).unwrap(), ty);
            let b =
                builder.const_float(Big::from_f64(2.5).unwrap().to_float_bits(fmt).unwrap(), ty);
            let value = builder.fadd(a, b);
            builder.ret(&[value]);
            let mut f = builder.finish().unwrap();
            pass(&mut f).unwrap();
            assert_eq!(
                constant_result(&f, value, ty),
                Big::from_f64(4.0).unwrap().to_float_bits(fmt).unwrap(),
                "{name}/{ty:?}"
            );
        }
    }
}

#[test]
fn nan_bits_never_become_a_finite_number_during_propagation() {
    for (name, pass) in PASSES {
        let mut builder = FunctionBuilder::new(
            name,
            TypeContext::new(),
            FunctionSignature::new(&[], &[TypeId::F32]),
        );
        builder.create_entry_block();
        let nan = builder.const_float(0x7fc1_2345u32, TypeId::F32);
        let value = builder.fneg(nan);
        builder.ret(&[value]);
        let mut f = builder.finish().unwrap();
        pass(&mut f).unwrap();
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
        let (_, d) = f
            .dfg
            .insts()
            .find(|(_, d)| d.results.contains(&value))
            .unwrap();
        if d.opcode == Opcode::Fconst {
            let bits = f
                .constants
                .bits(d.immediates[0].as_const().unwrap())
                .unwrap();
            assert!(f32::from_bits(bits.bits as u32).is_nan(), "{name}");
        } else {
            assert_eq!(d.opcode, Opcode::Fneg, "保守保留原运算");
        }
    }
}

#[test]
fn bitcasts_use_the_result_type() {
    for (name, pass) in PASSES {
        for (ty, raw, fmt) in [
            (TypeId::F32, TypeId::I32, FloatFormat::F32),
            (TypeId::F64, TypeId::I64, FloatFormat::F64),
        ] {
            let mut b = FunctionBuilder::new(
                name,
                TypeContext::new(),
                FunctionSignature::new(&[], &[raw]),
            );
            b.create_entry_block();
            let expected = Big::from_f64(1.5).unwrap().to_float_bits(fmt).unwrap();
            let input = b.const_float(expected, ty);
            let value = b.bitcast(input, raw);
            b.ret(&[value]);
            let mut f = b.finish().unwrap();
            pass(&mut f).unwrap();
            Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
            assert_eq!(f.dfg.value_type(value), Some(raw));
            let (_, d) = f
                .dfg
                .insts()
                .find(|(_, d)| d.results.contains(&value))
                .unwrap();
            assert_eq!(d.opcode, Opcode::Iconst, "{name}/{ty:?}");
            let got = f
                .constants
                .as_big(d.immediates[0].as_const().unwrap())
                .unwrap();
            assert_eq!(got.trunc_to_u128(), expected, "{name}/{ty:?}");
        }
    }
}

#[test]
fn separate_multiply_and_add_keep_two_rounding_boundaries() {
    for (name, pass) in PASSES {
        for (ty, fmt, power) in [
            (TypeId::F32, FloatFormat::F32, 13),
            (TypeId::F64, FloatFormat::F64, 27),
        ] {
            let mut b =
                FunctionBuilder::new(name, TypeContext::new(), FunctionSignature::new(&[], &[ty]));
            b.create_entry_block();
            let a = b.const_float(
                Big::from_f64(1.0 + 2f64.powi(-power))
                    .unwrap()
                    .to_float_bits(fmt)
                    .unwrap(),
                ty,
            );
            let c = b.const_float(
                Big::from_f64(1.0 - 2f64.powi(-power))
                    .unwrap()
                    .to_float_bits(fmt)
                    .unwrap(),
                ty,
            );
            let minus_one =
                b.const_float(Big::from_f64(-1.0).unwrap().to_float_bits(fmt).unwrap(), ty);
            let product = b.fmul(a, c);
            let value = b.fadd(product, minus_one);
            b.ret(&[value]);
            let mut f = b.finish().unwrap();
            pass(&mut f).unwrap();
            assert_eq!(
                constant_result(&f, value, ty),
                0,
                "{name}/{ty:?}: 乘法必须先舍入到 1，再加 -1 得到零"
            );
        }
    }
}

#[test]
fn overflow_boundary_keeps_unsupported_infinite_arithmetic_in_ir() {
    for (name, pass) in PASSES {
        let mut b = FunctionBuilder::new(
            name,
            TypeContext::new(),
            FunctionSignature::new(&[], &[TypeId::F32]),
        );
        b.create_entry_block();
        let max = b.const_float(f32::MAX.to_bits(), TypeId::F32);
        let two = b.const_float(2f32.to_bits(), TypeId::F32);
        let zero = b.const_float(0f32.to_bits(), TypeId::F32);
        let product = b.fmul(max, two);
        let value = b.fmul(product, zero);
        b.ret(&[value]);
        let mut f = b.finish().unwrap();
        pass(&mut f).unwrap();
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
        assert_eq!(
            constant_result(&f, product, TypeId::F32),
            u128::from(f32::INFINITY.to_bits())
        );
        let (_, d) = f
            .dfg
            .insts()
            .find(|(_, d)| d.results.contains(&value))
            .unwrap();
        assert_eq!(
            d.opcode,
            Opcode::Fmul,
            "{name}: 无穷乘零产生 NaN，不能折叠成有限零"
        );
    }
}

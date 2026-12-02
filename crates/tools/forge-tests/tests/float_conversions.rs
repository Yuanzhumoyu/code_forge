//! 三份发行 ISA 消费同一数值转换 IR；期望值由宿主 LLVM 的独立转换计算。
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine, arm64, riscv64};
use code_forge::prelude::*;
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};

fn build(
    bits: u32,
    float: TypeId,
    signed: bool,
    to_float: bool,
    input: u128,
    expected: u128,
) -> Function {
    let types = TypeContext::new();
    let integer = types.int_ty(bits);
    let raw_bits = types.scalar_bits(float).unwrap();
    let raw_ty = types.int_ty(raw_bits);
    let mut b = FunctionBuilder::new(
        "convert",
        types,
        FunctionSignature::new(&[(TypeId::I64, "runtime")], &[TypeId::I64]),
    );
    let (_, p) = b.create_entry_block();
    let slot = b.alloca(float, 1);
    let (source, target, source_bits) = if to_float {
        (integer, raw_ty, bits)
    } else {
        (raw_ty, integer, raw_bits)
    };
    let constant = b.const_int(input as i128, source);
    let runtime = if source_bits > 64 {
        b.uextend(p[0], source)
    } else if source_bits < 64 {
        b.ireduce(p[0], source)
    } else {
        p[0]
    };
    let input = b.bxor(constant, runtime);
    let result = if to_float {
        let result = if signed {
            b.sitofp(input, float)
        } else {
            b.uitofp(input, float)
        };
        b.fstore(result, slot);
        b.load(slot, raw_ty)
    } else {
        b.store(input, slot);
        let value = b.fload(slot, float);
        if signed {
            b.fptosi_sat(value, integer)
        } else {
            b.fptoui_sat(value, integer)
        }
    };
    let expected = b.const_int(expected as i128, target);
    let ok = b.icmp(IntCC::Eq, result, expected);
    let ok = b.uextend(ok, TypeId::I64);
    b.ret(&[ok]);
    b.finish().unwrap()
}

fn run<M: TargetMachine>(machine: impl Fn() -> M, executor: &dyn Executor) {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let session = CompileSession::new(machine()).with_options(options);
        for bits in [8, 24, 64, 128] {
            for signed in [false, true] {
                for (float, width) in [(TypeId::F32, 32), (TypeId::F64, 64)] {
                    let mask = u128::MAX >> (128 - bits);
                    let input = if signed { 1u128 << (bits - 1) } else { mask };
                    let s = ((input << (128 - bits)) as i128) >> (128 - bits);
                    let expected = if width == 32 {
                        u128::from(if signed { s as f32 } else { input as f32 }.to_bits())
                    } else {
                        u128::from(if signed { s as f64 } else { input as f64 }.to_bits())
                    };
                    for (to_float, input, expected) in [
                        (true, input, expected),
                        (
                            false,
                            if width == 32 {
                                u128::from(f32::INFINITY.to_bits())
                            } else {
                                u128::from(f64::INFINITY.to_bits())
                            },
                            if signed { mask >> 1 } else { mask },
                        ),
                        (
                            false,
                            if width == 32 {
                                u128::from(f32::NAN.to_bits())
                            } else {
                                u128::from(f64::NAN.to_bits())
                            },
                            0,
                        ),
                    ] {
                        let function = session
                            .compile(&build(bits, float, signed, to_float, input, expected))
                            .unwrap();
                        assert_eq!(
                            executor.exec(&function, &[0]).unwrap(),
                            1,
                            "{} bits={bits} float={width} signed={signed} to_float={to_float}",
                            executor.name()
                        );
                    }
                }
            }
        }
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn native_float_conversions() {
    run(
        code_forge::backend::x86::TargetMachine::new,
        &forge_tests::exec::executor::NativeExecutor,
    );
}
#[test]
fn aarch64_float_conversions() {
    run(arm64::TargetMachine::new, &QemuAarch64Executor);
}
#[test]
fn riscv64_float_conversions() {
    run(riscv64::TargetMachine::new, &QemuRiscv64Executor);
}

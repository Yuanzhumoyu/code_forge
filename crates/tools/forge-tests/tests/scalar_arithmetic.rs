//! 前端不先扩展的标量 IR 在三份发行 ISA 上执行；高位残留不能改变有效低位。
#[cfg(target_arch = "x86_64")]
use code_forge::backend::x86;
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine, arm64, riscv64};
use code_forge::prelude::*;
#[cfg(target_arch = "x86_64")]
use forge_tests::exec::executor::NativeExecutor;
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};

fn build(bits: u32) -> Function {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let mut b = FunctionBuilder::new(
        "scalar",
        types,
        FunctionSignature::new(&[(TypeId::I64, "seed")], &[TypeId::I64]),
    );
    let (_, p) = b.create_entry_block();
    let mask = u64::MAX >> (64 - bits);
    let mut mismatch = b.constant(0i64);
    for a in [0, 1, mask, mask >> 1, 1 << (bits - 1)] {
        for c in [0, 1, mask, mask ^ 1] {
            let mut values = Vec::new();
            for value in [a, c] {
                let value = b.const_int(value as i64, TypeId::I64);
                let runtime = b.bxor(value, p[0]);
                values.push(if bits < 64 {
                    b.ireduce(runtime, ty)
                } else {
                    runtime
                });
            }
            let [x, y] = [values[0], values[1]];
            let yes = b.icmp(IntCC::Ult, x, y);
            let no = b.icmp(IntCC::Uge, x, y);
            let results = [
                b.iadd(x, y),
                b.isub(x, y),
                b.imul(x, y),
                b.band(x, y),
                b.bor(x, y),
                b.bxor(x, y),
                b.bnot(x),
                b.select(yes, x, y),
                b.select(no, x, y),
            ];
            let expected = [
                a.wrapping_add(c),
                a.wrapping_sub(c),
                a.wrapping_mul(c),
                a & c,
                a | c,
                a ^ c,
                !a,
                a.min(c),
                a.max(c),
            ];
            for (value, expected) in results.into_iter().zip(expected) {
                let value = if bits < 64 {
                    b.uextend(value, TypeId::I64)
                } else {
                    value
                };
                let expected = b.const_int((expected & mask) as i64, TypeId::I64);
                let difference = b.bxor(value, expected);
                mismatch = b.bor(mismatch, difference);
            }
        }
    }
    let zero = b.constant(0i64);
    let success = b.icmp(IntCC::Eq, mismatch, zero);
    let result = b.uextend(success, TypeId::I64);
    b.ret(&[result]);
    b.finish().unwrap()
}

fn run<M: TargetMachine>(machine: impl Fn() -> M, executor: &dyn Executor) {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let session = CompileSession::new(machine()).with_options(options.clone());
        for bits in [1, 3, 7, 8, 16, 24, 32, 48, 64] {
            let compiled = session.compile(&build(bits)).unwrap_or_else(|e| {
                panic!("{} i{bits} {:?}: {e}", executor.name(), options.opt_level())
            });
            assert_eq!(
                executor.exec(&compiled, &[0]).unwrap(),
                1,
                "{} i{bits} {:?}",
                executor.name(),
                options.opt_level()
            );
        }
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn native_scalar_arithmetic() {
    run(x86::TargetMachine::new, &NativeExecutor);
}

#[test]
fn aarch64_scalar_arithmetic() {
    run(arm64::TargetMachine::new, &QemuAarch64Executor);
}

#[test]
fn riscv64_scalar_arithmetic() {
    run(riscv64::TargetMachine::new, &QemuRiscv64Executor);
}

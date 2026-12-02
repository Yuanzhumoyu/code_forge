//! 检查算术完整管线执行：运行时输入、全部结果字节、独立溢出标志与对象尾哨兵。
#[cfg(target_arch = "x86_64")]
use code_forge::backend::x86;
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine, arm64, riscv64};
use code_forge::ir::util::big::Big;
use code_forge::prelude::*;
#[cfg(target_arch = "x86_64")]
use forge_tests::exec::executor::NativeExecutor;
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};
use forge_tests::exec::qemu::qemu_riscv64_path;
use forge_tests::exec::qemu_aarch64::qemu_aarch64_path;
#[path = "../../../backend/forge-codegen/tests/fixtures/checked_arithmetic.rs"]
mod fixtures;

fn at(b: &mut FunctionBuilder, base: Value, offset: usize) -> Value {
    let offset = b.const_int(offset as i64, TypeId::PTR);
    b.iadd(base, offset)
}

fn build(bits: u32, op: Opcode) -> Function {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let mut b = FunctionBuilder::new(
        "checked",
        types,
        FunctionSignature::new(&[(TypeId::I64, "seed")], &[TypeId::I64]),
    );
    let (_, p) = b.create_entry_block();
    let mut difference = b.constant(0i64);
    let size = bits.div_ceil(8) as usize;
    let src = [b.alloca(ty, 1), b.alloca(ty, 1)];
    let dst = b.alloca(TypeId::I8, (size + 4) as u32);
    for (a, c) in fixtures::cases(bits) {
        let mut values = Vec::new();
        for (src, bytes) in src
            .into_iter()
            .zip([fixtures::bytes(&a, bits), fixtures::bytes(&c, bits)])
        {
            for (i, byte) in bytes.into_iter().enumerate() {
                // seed 从执行器传入 0；优化器只看到运行时形参，不能折叠待测算术。
                let byte = b.constant(i64::from(byte));
                let byte = b.bxor(byte, p[0]);
                let byte = b.ireduce(byte, TypeId::I8);
                let addr = at(&mut b, src, i);
                b.store(byte, addr);
            }
            values.push(b.load(src, ty));
        }
        let (a, c, expected) = (values[0], values[1], fixtures::expected(&a, &c, bits, op));
        let (value, flag) = match op {
            Opcode::UaddOverflow => b.uadd_overflow(a, c),
            Opcode::UsubOverflow => b.usub_overflow(a, c),
            Opcode::UmulOverflow => b.umul_overflow(a, c),
            Opcode::SaddOverflow => b.sadd_overflow(a, c),
            Opcode::SsubOverflow => b.ssub_overflow(a, c),
            Opcode::SmulOverflow => b.smul_overflow(a, c),
            _ => unreachable!(),
        };
        for i in 0..size + 4 {
            let addr = at(&mut b, dst, i);
            let poison = b.const_int(0xcc, TypeId::I8);
            b.store(poison, addr);
        }
        b.store(value, dst);
        let expected_flag = b.constant(i64::from(expected.1));
        let flag = b.uextend(flag, TypeId::I64);
        let diff = b.bxor(flag, expected_flag);
        difference = b.bor(difference, diff);
        for (i, byte) in expected.0.into_iter().chain([0xcc; 4]).enumerate() {
            let addr = at(&mut b, dst, i);
            let actual = b.load(addr, TypeId::I8);
            let actual = b.uextend(actual, TypeId::I64);
            let expected = b.constant(i64::from(byte));
            let diff = b.bxor(actual, expected);
            difference = b.bor(difference, diff);
        }
    }
    let zero = b.constant(0i64);
    let equal = b.icmp(IntCC::Eq, difference, zero);
    let result = b.uextend(equal, TypeId::I64);
    b.ret(&[result]);
    b.finish().unwrap()
}

fn run<M: TargetMachine>(machine: impl Fn() -> M, executor: &dyn Executor) {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let session = CompileSession::new(machine()).with_options(options.clone());
        for bits in [1, 3, 7, 8, 16, 32, 64, 65, 127, 128, 191] {
            for op in fixtures::OPS {
                let context = format!("{} i{bits} {op:?} {options:?}", executor.name());
                let compiled = session
                    .compile(&build(bits, op))
                    .unwrap_or_else(|e| panic!("{context}: {e}"));
                eprintln!(
                    "executing {} i{bits} {op:?} {:?}",
                    executor.name(),
                    options.opt_level()
                );
                assert_eq!(executor.exec(&compiled, &[0]).unwrap(), 1, "{context}");
            }
        }
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn native_checked_arithmetic() {
    run(x86::TargetMachine::new, &NativeExecutor);
}

#[test]
fn aarch64_checked_arithmetic() {
    qemu_aarch64_path().expect("检查算术验收需要 qemu-system-aarch64");
    run(arm64::TargetMachine::new, &QemuAarch64Executor);
}
#[test]
fn riscv64_checked_arithmetic() {
    qemu_riscv64_path().expect("检查算术验收需要 qemu-system-riscv64");
    run(riscv64::TargetMachine::new, &QemuRiscv64Executor);
}

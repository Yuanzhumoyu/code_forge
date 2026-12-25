//! 运行时位操作与独立字节参考对照；出口先压成布尔值，避免 QEMU 退出状态截断。
#[cfg(target_arch = "x86_64")]
use code_forge::backend::x86;
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine, arm64, riscv64};
use code_forge::ir::InstFlags;
use code_forge::prelude::*;
#[cfg(target_arch = "x86_64")]
use forge_tests::exec::executor::NativeExecutor;
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};
#[path = "../../../backend/forge-codegen/tests/fixtures/bit_operations.rs"]
mod fixtures;

fn build(bits: u32, op: Opcode, cases: &[Vec<u8>]) -> Function {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let mut b = FunctionBuilder::new(
        "bit_ops",
        types,
        FunctionSignature::new(&[(TypeId::I64, "seed")], &[TypeId::I64]),
    );
    let (_, p) = b.create_entry_block();
    let src = b.alloca(ty, 1);
    let dst = b.alloca(TypeId::I8, bits.div_ceil(8) + 1);
    let mut difference = b.constant(0i64);
    for input in cases {
        for (i, &byte) in input.iter().enumerate() {
            let value = b.constant(i64::from(byte));
            let value = b.bxor(value, p[0]);
            let value = b.ireduce(value, TypeId::I8);
            let offset = b.const_int(i as i64, TypeId::PTR);
            let addr = b.iadd(src, offset);
            b.store(value, addr);
        }
        let offset = b.const_int(input.len() as i64, TypeId::PTR);
        let sentinel = b.iadd(dst, offset);
        let byte = b.constant(0xa5u8);
        b.store(byte, sentinel);
        let value = b.load(src, ty);
        let result = b.emit1(op, vec![value], vec![], ty, InstFlags::NONE);
        b.store(result, dst);
        let mut expected = fixtures::expected(input, bits, op);
        expected.push(0xa5);
        for (i, byte) in expected.into_iter().enumerate() {
            let offset = b.const_int(i as i64, TypeId::PTR);
            let addr = b.iadd(dst, offset);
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
        for bits in [
            1u32, 3, 7, 8, 16, 24, 31, 32, 48, 63, 64, 65, 127, 128, 129, 191, 256, 257,
        ] {
            for op in fixtures::OPS {
                if op == Opcode::Bswap && !bits.is_multiple_of(8) {
                    continue;
                }
                for (group, input) in fixtures::cases(bits).chunks(4).enumerate() {
                    let context = format!(
                        "{} i{bits} {op:?} group={group} {:?}",
                        executor.name(),
                        options.opt_level()
                    );
                    let compiled = session
                        .compile(&build(bits, op, input))
                        .unwrap_or_else(|e| panic!("{context}: {e}"));
                    assert_eq!(executor.exec(&compiled, &[0]).unwrap(), 1, "{context}");
                }
            }
        }
    }
}
#[test]
#[cfg(target_arch = "x86_64")]
fn native_bit_operations() {
    run(x86::TargetMachine::new, &NativeExecutor);
}
#[test]
fn aarch64_bit_operations() {
    run(arm64::TargetMachine::new, &QemuAarch64Executor);
}
#[test]
fn riscv64_bit_operations() {
    run(riscv64::TargetMachine::new, &QemuRiscv64Executor);
}

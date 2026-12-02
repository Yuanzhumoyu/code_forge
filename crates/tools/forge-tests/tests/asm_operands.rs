//! 汇编完整载体必须在写回前截断；跨 ISA 执行，完整结果在目标端比较。
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine, arm64, riscv64, x86};
use code_forge::prelude::*;
use forge_tests::exec::executor::{
    Executor, NativeExecutor, QemuAarch64Executor, QemuRiscv64Executor,
};

fn check<M: TargetMachine>(machine: impl Fn() -> M, exec: &impl Executor, text: &str) {
    for options in [CompileOptions::off(), CompileOptions::default()] {
        let mut b = FunctionBuilder::new(
            "asm_narrow",
            TypeContext::new(),
            FunctionSignature::new(&[(TypeId::I64, "input")], &[TypeId::I64]),
        );
        let (_, p) = b.create_entry_block();
        let input = b.ireduce(p[0], TypeId::I16);
        let result = b.inline_asm_with("io,g;o,g", text, &[input], &[TypeId::I16, TypeId::I32]);
        let low = b.uextend(result[0], TypeId::I64);
        let negative = b.sextend(result[1], TypeId::I64);
        let one = b.constant(1i64);
        let expected = b.iadd(p[0], one);
        let mask = b.constant(65535i64);
        let expected = b.band(expected, mask);
        let low_ok = b.icmp(IntCC::Eq, low, expected);
        let minus_one = b.constant(-1i64);
        let high_ok = b.icmp(IntCC::Eq, negative, minus_one);
        let ok = b.band(low_ok, high_ok);
        let ok = b.uextend(ok, TypeId::I64);
        b.ret(&[ok]);
        let code = CompileSession::new(machine())
            .with_options(options)
            .compile(&b.finish().unwrap())
            .unwrap();
        for input in [0, 1, 32767, 65535, 0x1234_ffff] {
            assert_eq!(
                exec.exec(&code, &[input]).unwrap(),
                1,
                "{} input={input}",
                exec.name()
            );
        }
    }
}

#[test]
fn x86_narrow_multi_outputs() {
    check(
        x86::TargetMachine::new,
        &NativeExecutor,
        "add {0}, 1\nmov {1}, -1",
    );
}

#[test]
fn arm64_narrow_multi_outputs() {
    assert!(forge_tests::exec::qemu_aarch64::qemu_aarch64_path().is_some());
    check(
        arm64::TargetMachine::new,
        &QemuAarch64Executor,
        "add {0}, {0}, #1\nmovz {1}, #65535\nmovk {1}, #65535, lsl #16",
    );
}

#[test]
fn riscv64_narrow_multi_outputs() {
    assert!(forge_tests::exec::qemu::qemu_riscv64_path().is_some());
    check(
        riscv64::TargetMachine::new,
        &QemuRiscv64Executor,
        "addi {0}, {0}, 1\naddi {1}, x0, -1",
    );
}

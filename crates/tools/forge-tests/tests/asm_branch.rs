//! 真实机器执行验证分支重定位；窄位宽模型另由 forge-codegen 的 asm_branch 覆盖。
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine, arm64, riscv64};
use code_forge::prelude::*;
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};

fn run<M: TargetMachine>(machine: impl Fn() -> M, executor: &impl Executor, text: &str) {
    for options in [CompileOptions::off(), CompileOptions::default()] {
        let mut b = FunctionBuilder::new(
            "asm_loop",
            TypeContext::new(),
            FunctionSignature::new(&[(TypeId::I64, "n")], &[TypeId::I64]),
        );
        let (entry, p) = b.create_entry_block();
        let (head, q) = b.create_block_with_tys(&[TypeId::I64, TypeId::I64]);
        let (done, result) = b.create_block_with_tys(&[TypeId::I64]);
        b.switch_to_block(entry);
        let zero = b.constant(0i64);
        let one = b.constant(1i64);
        b.jump(head, &[p[0], zero]);
        b.switch_to_block(head);
        let next = b.isub(q[0], one);
        let sum = b.iadd(q[1], q[0]);
        // 汇编跳到出口；正常路径回到循环。活值必须跨汇编和回边保留。
        b.asm_br(
            "i,g",
            text,
            &[q[0]],
            Some((head, &[next, sum])),
            &[("exit", done, &[q[1]])],
        );
        b.switch_to_block(done);
        // QEMU 的退出码只有一个字节；在目标端比较完整结果，只把布尔值传回宿主。
        let n_plus_one = b.iadd(p[0], one);
        let product = b.imul(p[0], n_plus_one);
        let expected = b.ushr(product, one);
        let equal = b.icmp(IntCC::Eq, result[0], expected);
        let equal = b.uextend(equal, TypeId::I64);
        b.ret(&[equal]);
        let compiled = CompileSession::new(machine())
            .with_options(options)
            .compile(&b.finish().unwrap())
            .unwrap();
        for n in [0, 1, 2, 7, 20] {
            assert_eq!(
                executor.exec(&compiled, &[n]).unwrap(),
                1,
                "{} n={n}",
                executor.name()
            );
        }
    }
}

#[test]
fn arm64_asm_loop() {
    assert!(forge_tests::exec::qemu_aarch64::qemu_aarch64_path().is_some());
    run(
        arm64::TargetMachine::new,
        &QemuAarch64Executor,
        "cbz {0}, exit",
    );
}

#[test]
fn riscv64_asm_loop() {
    assert!(forge_tests::exec::qemu::qemu_riscv64_path().is_some());
    run(
        riscv64::TargetMachine::new,
        &QemuRiscv64Executor,
        "beq {0}, x0, exit",
    );
}

fn run_outputs<M: TargetMachine>(machine: impl Fn() -> M, executor: &impl Executor, text: &str) {
    for options in [CompileOptions::off(), CompileOptions::default()] {
        let mut b = FunctionBuilder::new(
            "asm_output_loop",
            TypeContext::new(),
            FunctionSignature::new(&[(TypeId::I64, "n")], &[TypeId::I64]),
        );
        let (entry, p) = b.create_entry_block();
        let (head, q) = b.create_block_with_tys(&[TypeId::I64, TypeId::I64]);
        let normal = b.create_block();
        let label = b.create_block();
        b.switch_to_block(entry);
        let zero = b.constant(0i64);
        let one = b.constant(1i64);
        b.jump(head, &[p[0], zero]);
        b.switch_to_block(head);
        b.asm_br(
            "io,g;io,g",
            text,
            &q,
            Some((normal, &[])),
            &[("exit", label, &[])],
        );
        b.switch_to_block(normal);
        let next = b.asm_result(0, TypeId::I64);
        let sum = b.asm_result(1, TypeId::I64);
        b.jump(head, &[next, sum]);
        b.switch_to_block(label);
        let remaining = b.asm_result(0, TypeId::I64);
        let sum = b.asm_result(1, TypeId::I64);
        let np1 = b.iadd(p[0], one);
        let product = b.imul(p[0], np1);
        let expected = b.ushr(product, one);
        let equal = b.icmp(IntCC::Eq, sum, expected);
        let empty = b.icmp(IntCC::Eq, remaining, zero);
        let both = b.band(equal, empty);
        let result = b.uextend(both, TypeId::I64);
        b.ret(&[result]);
        let compiled = CompileSession::new(machine())
            .with_options(options)
            .compile(&b.finish().unwrap())
            .unwrap();
        for n in [0, 1, 2, 7, 20] {
            assert_eq!(
                executor.exec(&compiled, &[n]).unwrap(),
                1,
                "{} n={n}",
                executor.name()
            );
        }
    }
}

#[test]
fn arm64_asm_output_loop() {
    assert!(forge_tests::exec::qemu_aarch64::qemu_aarch64_path().is_some());
    run_outputs(
        arm64::TargetMachine::new,
        &QemuAarch64Executor,
        "cbz {0}, exit\nadd {1}, {1}, {0}\nsub {0}, {0}, #1",
    );
}

#[test]
fn riscv64_asm_output_loop() {
    assert!(forge_tests::exec::qemu::qemu_riscv64_path().is_some());
    run_outputs(
        riscv64::TargetMachine::new,
        &QemuRiscv64Executor,
        "beq {0}, x0, exit\nadd {1}, {1}, {0}\naddi {0}, {0}, -1",
    );
}

//! min/max、环绕 abs 和 freeze：运行时输入与独立数学结果的完整字节对照。
#[cfg(target_arch = "x86_64")]
use code_forge::backend::x86;
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine, arm64, riscv64};
use code_forge::ir::util::big::Big;
use code_forge::prelude::*;
#[cfg(target_arch = "x86_64")]
use forge_tests::exec::executor::NativeExecutor;
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};
#[path = "../../../backend/forge-codegen/tests/fixtures/scalar_select.rs"]
mod fixtures;
#[path = "common/integer_outputs.rs"]
mod integer_outputs;

const OPERATIONS: integer_outputs::Operations = integer_outputs::Operations {
    name: "scalar_selection",
    ops: &fixtures::OPS,
    widths: &[1, 3, 7, 8, 16, 24, 31, 32, 63, 64, 65, 127, 128, 191],
    emit: |b, op, a, c| match op {
        Opcode::Smin => b.smin(a, c),
        Opcode::Smax => b.smax(a, c),
        Opcode::Umin => b.umin(a, c),
        Opcode::Umax => b.umax(a, c),
        Opcode::Abs => b.abs(a),
        Opcode::Freeze => b.freeze(a),
        _ => unreachable!(),
    },
    expected: fixtures::expected,
};

fn run<M: TargetMachine>(machine: fn() -> M, executor: &dyn Executor) {
    integer_outputs::run(machine, executor, &OPERATIONS);
    let mut b = FunctionBuilder::new(
        "pointer_predicates",
        TypeContext::new(),
        FunctionSignature::new(&[(TypeId::I64, "address")], &[TypeId::I64]),
    );
    let (_, p) = b.create_entry_block();
    let address = b.inttoptr(p[0], TypeId::PTR);
    let yes = b.is_null(address);
    let no = b.is_not_null(address);
    let yes = b.uextend(yes, TypeId::I64);
    let no = b.uextend(no, TypeId::I64);
    let two = b.constant(2i64);
    let no = b.imul(no, two);
    let result = b.bor(yes, no);
    b.ret(&[result]);
    let function = b.finish().unwrap();
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let compiled = CompileSession::new(machine())
            .with_options(options)
            .compile(&function)
            .unwrap();
        // 只比较地址位模式，不解引用；高位非零地址不能被截成 null。
        for bits in [0, 1, 1 << 32, 1 << 63, u64::MAX] {
            assert_eq!(
                executor.exec(&compiled, &[bits]).unwrap(),
                if bits == 0 { 1 } else { 2 }
            );
        }
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn native_scalar_selection() {
    run(x86::TargetMachine::new, &NativeExecutor);
}

#[test]
fn aarch64_scalar_selection() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path()
        .expect("选择语义验收需要 qemu-system-aarch64");
    run(arm64::TargetMachine::new, &QemuAarch64Executor);
}

#[test]
fn riscv64_scalar_selection() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("选择语义验收需要 qemu-system-riscv64");
    run(riscv64::TargetMachine::new, &QemuRiscv64Executor);
}

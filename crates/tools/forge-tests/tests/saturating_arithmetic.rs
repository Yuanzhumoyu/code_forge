//! 饱和算术共用运行时字节检查，期望来自独立大整数模型。
#[cfg(target_arch = "x86_64")]
use code_forge::backend::x86;
use code_forge::backend::{arm64, riscv64};
use code_forge::ir::util::big::Big;
use code_forge::prelude::*;
#[cfg(target_arch = "x86_64")]
use forge_tests::exec::executor::NativeExecutor;
use forge_tests::exec::executor::{QemuAarch64Executor, QemuRiscv64Executor};
#[path = "../../../backend/forge-codegen/tests/fixtures/saturating.rs"]
mod fixtures;
#[path = "common/integer_outputs.rs"]
mod integer_outputs;

const OPERATIONS: integer_outputs::Operations = integer_outputs::Operations {
    name: "saturating",
    ops: &fixtures::OPS,
    widths: &[1, 3, 7, 8, 16, 32, 64, 65, 127, 128, 191],
    emit: |b, op, a, c| match op {
        Opcode::SaddSat => b.sadd_sat(a, c),
        Opcode::SsubSat => b.ssub_sat(a, c),
        Opcode::UaddSat => b.uadd_sat(a, c),
        Opcode::UsubSat => b.usub_sat(a, c),
        _ => unreachable!(),
    },
    expected: fixtures::expected,
};

#[test]
#[cfg(target_arch = "x86_64")]
fn native_saturating_arithmetic() {
    integer_outputs::run(x86::TargetMachine::new, &NativeExecutor, &OPERATIONS);
}

#[test]
fn aarch64_saturating_arithmetic() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path()
        .expect("饱和算术验收需要 qemu-system-aarch64");
    integer_outputs::run(arm64::TargetMachine::new, &QemuAarch64Executor, &OPERATIONS);
}

#[test]
fn riscv64_saturating_arithmetic() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("饱和算术验收需要 qemu-system-riscv64");
    integer_outputs::run(
        riscv64::TargetMachine::new,
        &QemuRiscv64Executor,
        &OPERATIONS,
    );
}

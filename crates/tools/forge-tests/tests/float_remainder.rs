//! 原生和两种 QEMU 后端分别执行全部位模式；每项结果单独交付执行证据。
#[path = "common/float_harness.rs"]
mod float_harness;
#[path = "common/remainder_cases.rs"]
mod remainder_cases;
use code_forge::backend;
use float_harness::run;
use forge_tests::exec::executor::{QemuAarch64Executor, QemuRiscv64Executor};

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn float_remainder_native() {
    run(
        "float_remainder_native",
        backend::x86::TargetMachine::new,
        &forge_tests::exec::executor::NativeExecutor,
        remainder_cases::cases,
    );
}

#[test]
fn float_remainder_guest_arm64() {
    run(
        "float_remainder_guest_arm64",
        backend::arm64::TargetMachine::new,
        &QemuAarch64Executor,
        remainder_cases::cases,
    );
}

#[test]
fn float_remainder_guest_riscv64() {
    run(
        "float_remainder_guest_riscv64",
        backend::riscv64::TargetMachine::new,
        &QemuRiscv64Executor,
        remainder_cases::cases,
    );
}

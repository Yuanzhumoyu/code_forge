//! 标量浮点符号操作、最小／最大值、开方与精度转换的实际执行回归。
#[path = "common/float_cases.rs"]
mod float_cases;
#[path = "common/float_harness.rs"]
mod float_harness;
use code_forge::backend;
use float_harness::run;
use forge_tests::exec::executor::{QemuAarch64Executor, QemuRiscv64Executor};

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn scalar_float_native() {
    run(
        "scalar_float_native",
        backend::x86::TargetMachine::new,
        &forge_tests::exec::executor::NativeExecutor,
        float_cases::cases,
    );
}
#[test]
fn scalar_float_guest_arm64() {
    run(
        "scalar_float_guest_arm64",
        backend::arm64::TargetMachine::new,
        &QemuAarch64Executor,
        float_cases::cases,
    );
}
#[test]
fn scalar_float_guest_riscv64() {
    run(
        "scalar_float_guest_riscv64",
        backend::riscv64::TargetMachine::new,
        &QemuRiscv64Executor,
        float_cases::cases,
    );
}

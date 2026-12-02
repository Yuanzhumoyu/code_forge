//! 在关闭优化及 O2 下传入运行时位模式，逐项执行真实机器码。
//! 中点、相邻浮点值、负零、无穷及 NaN 用于区分错误取整和编译缺口。
#[path = "common/float_harness.rs"]
mod float_harness;
#[path = "common/rounding_cases.rs"]
mod rounding_cases;
use code_forge::backend;
use float_harness::run;
use forge_tests::exec::executor::{QemuAarch64Executor, QemuRiscv64Executor};

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn scalar_rounding_native() {
    run(
        "scalar_rounding_native",
        backend::x86::TargetMachine::new,
        &forge_tests::exec::executor::NativeExecutor,
        rounding_cases::cases,
    );
}
#[test]
fn scalar_rounding_guest_arm64() {
    run(
        "scalar_rounding_guest_arm64",
        backend::arm64::TargetMachine::new,
        &QemuAarch64Executor,
        rounding_cases::cases,
    );
}
#[test]
fn scalar_rounding_guest_riscv64() {
    run(
        "scalar_rounding_guest_riscv64",
        backend::riscv64::TargetMachine::new,
        &QemuRiscv64Executor,
        rounding_cases::cases,
    );
}

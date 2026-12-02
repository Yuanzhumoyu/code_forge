//! AArch64 矩阵注入机器及执行器，返回通道能力由实际执行器提供。
//! 缺少 QEMU 单独报告 unavailable；仅编译用例仍可验证编译，但不计作执行。

#[test]
fn jit_matrix_arm64() {
    use crate::jit_matrix::{Execution, Runner, report_execution, run_all};
    // 与实际 QEMU 默认 CPU 对齐；自定义 CPU 未提供特性证明时不猜测 LSE。
    let cpu = std::env::var("FORGE_A64_CPU").unwrap_or_else(|_| "max".into());
    let mut options = code_forge::backend::CompileOptions::default();
    if cpu == "max" {
        options = options.with_target_features(
            code_forge::backend::TargetFeatures::from_names(["lse"]).unwrap(),
        );
    }
    let execution = if crate::exec::qemu_aarch64::qemu_aarch64_path().is_some() {
        Execution::External(Box::new(crate::exec::executor::QemuAarch64Executor))
    } else {
        Execution::Unavailable("未找到 QEMU aarch64".into())
    };
    let runner = Runner {
        machine: code_forge::backend::arm64::TargetMachine::new,
        options,
        execution,
    };
    report_execution("arm64", run_all(&runner));
}

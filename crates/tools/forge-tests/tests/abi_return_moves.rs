//! 复用矩阵中的跨函数浮点用例，验证返回生产者和消费者遵守同一个 ABI 计划。
use code_forge::backend::{CompileOptions, TargetMachine};
use code_forge::prelude::OptimizationLevel;
use forge_tests::exec::executor::{QemuAarch64Executor, QemuRiscv64Executor};
use forge_tests::jit_matrix::{CASES, Execution, Outcome, Runner, run_case};

fn check<M: TargetMachine + Clone>(factory: fn() -> M, execution: impl Fn() -> Execution) {
    let case = CASES
        .iter()
        .find(|c| c.name == "call_float_roundtrip")
        .unwrap();
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let runner = Runner {
            machine: factory,

            options,
            execution: execution(),
        };
        // 指定用例必须实际执行，不能把编译成功或能力缺口当作通过。
        match run_case(&runner, case) {
            Outcome::Executed => {}
            outcome => panic!("浮点调用返回未通过：{outcome:?}"),
        }
    }
}

#[cfg(all(target_arch = "x86_64", windows))]
#[test]
fn float_result_roundtrips_on_host() {
    check(code_forge::backend::x86::TargetMachine::new, || {
        Execution::Native
    });
}

#[test]
fn float_result_roundtrips_on_riscv() {
    check(code_forge::backend::riscv64::TargetMachine::new, || {
        if forge_tests::exec::qemu::qemu_riscv64_path().is_some() {
            Execution::External(Box::new(QemuRiscv64Executor))
        } else {
            Execution::Unavailable("未找到 QEMU riscv64".into())
        }
    });
}

#[test]
fn float_result_roundtrips_on_arm() {
    check(code_forge::backend::arm64::TargetMachine::new, || {
        if forge_tests::exec::qemu_aarch64::qemu_aarch64_path().is_some() {
            Execution::External(Box::new(QemuAarch64Executor))
        } else {
            Execution::Unavailable("未找到 QEMU aarch64".into())
        }
    });
}

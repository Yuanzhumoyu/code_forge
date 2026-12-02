//! 两套客体逐项验证位重解释；浮点算术另外暴露错误宽度和 NaN boxing。
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine};
use code_forge::ir;
use code_forge::ir::TypeId;
use code_forge::prelude::OptimizationLevel;
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};

#[path = "../../../backend/forge-codegen/tests/fixtures/scalar_bitcast.rs"]
mod fixtures;

fn run<M: TargetMachine>(
    name: &str,
    machine: fn() -> M,
    convention: &str,
    executor: &dyn Executor,
) {
    let mut results = Vec::new();
    for (level, options) in [
        ("off", CompileOptions::off()),
        ("O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        let session = CompileSession::new(machine()).with_options(options);
        for floating in [TypeId::F32, TypeId::F64] {
            for mode in fixtures::MODES {
                for forward in [false, true] {
                    let compiled =
                        session.compile(&fixtures::build(convention, floating, mode, forward));
                    for bits in fixtures::inputs(floating, mode) {
                        results.push(CaseResult::observe(
                            format!("{level}/{floating:?}/{mode:?}/forward={forward}/{bits:016x}"),
                            || {
                                let compiled = compiled.as_ref().unwrap();
                                assert_eq!(
                                    executor.exec(compiled, &[bits]).unwrap(),
                                    fixtures::expected(floating, mode, bits)
                                );
                                Outcome::Executed
                            },
                        ));
                    }
                }
            }
        }
    }
    let report = MatrixReport::new(name, results).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, report.cases.len(), "{report:?}");
}

#[test]
fn scalar_bitcast_aarch64() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path()
        .expect("位模式边界验收需要 qemu-system-aarch64");
    run(
        "scalar_bitcast_aarch64",
        code_forge::backend::arm64::TargetMachine::new,
        "aapcs64",
        &QemuAarch64Executor,
    );
}

#[test]
fn scalar_bitcast_riscv64() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("位模式边界验收需要 qemu-system-riscv64");
    run(
        "scalar_bitcast_riscv64",
        code_forge::backend::riscv64::TargetMachine::new,
        "lp64d",
        &QemuRiscv64Executor,
    );
}

use code_forge::backend::{
    CompileContext, CompileOptions, CompileSession, CompiledModule, TargetMachine,
};
use code_forge::ir;
use code_forge::prelude::OptimizationLevel;
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use std::sync::Arc;

#[path = "../../../backend/forge-codegen/tests/fixtures/hidden_sret.rs"]
mod fixtures;

#[path = "../../../backend/forge-codegen/tests/fixtures/hidden_sret_inputs.rs"]
mod inputs;

type Execute = fn(&[&CompiledModule], usize, &str, &[u64]) -> Result<u64, String>;

fn check<M: TargetMachine + 'static>(
    name: &str,
    machine: fn() -> M,
    base: &str,
    input: &str,
    echo: &str,
    execute: Execute,
) {
    let mut cases = Vec::new();
    for (level, options) in [
        ("off", CompileOptions::off()),
        ("O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        let machine = machine();
        let registry = fixtures::registry(machine.isa_info().name(), base, input, echo);
        let context = Arc::new(CompileContext::new_with_abi(
            Arc::new(machine),
            options,
            Arc::new(registry),
        ));
        for position in 0..3 {
            for marked in [false, true] {
                let compiled = CompileSession::from_context(context.clone())
                    .compile_module(&fixtures::module(base, position, marked));
                for name in ["direct", "indirect"] {
                    for &(a, b) in inputs::CASES {
                        cases.push(CaseResult::observe(
                            format!("{level}/{position}/{marked}/{name}/{a:016x}/{b:016x}"),
                            || {
                                assert_eq!(
                                    execute(&[compiled.as_ref().unwrap()], 0, name, &[a, b])
                                        .unwrap(),
                                    1
                                );
                                Outcome::Executed
                            },
                        ));
                    }
                }
            }
        }
    }
    let report = MatrixReport::new(name, cases).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, report.cases.len(), "{report:?}");
}

#[test]
fn hidden_sret_aarch64() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path()
        .expect("隐藏地址边界验收需要 QEMU aarch64");
    check(
        "hidden_sret_aarch64",
        code_forge::backend::arm64::TargetMachine::new,
        "aapcs64",
        "X3",
        "X2",
        forge_tests::exec::qemu_aarch64::exec_aarch64_modules,
    );
}

#[test]
fn hidden_sret_riscv64() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("隐藏地址边界验收需要 QEMU riscv64");
    check(
        "hidden_sret_riscv64",
        code_forge::backend::riscv64::TargetMachine::new,
        "lp64d",
        "X13",
        "X12",
        forge_tests::exec::qemu::exec_riscv64_modules,
    );
}

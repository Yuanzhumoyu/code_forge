//! 每次行为调用都核对金标构造器的完整被调方字节；事件逐个记录真实执行。
use backend::{CompileSession, TargetMachine};
use code_forge::{backend, ir};
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};
use ir::{FunctionBuilder, FunctionSignature, Module, TypeContext, TypeId};

#[path = "../../../backend/forge-codegen/tests/common/golden_cases.rs"]
mod golden_cases;
use golden_cases::{CASES, build_call_module, build_single, code_for};

fn scenarios(case: &str) -> Vec<(Vec<u64>, u64)> {
    match case {
        "ret_i64" => vec![(vec![], 7)],
        "add_i64" => [
            (20u64, 22u64),
            (u64::MAX, 1),
            (i64::MIN as u64, i64::MAX as u64),
        ]
        .into_iter()
        .map(|(a, b)| (vec![a, b], a.wrapping_add(b)))
        .collect(),
        "branch" => [
            (20i64, 22i64),
            (22, 20),
            (-17, 5),
            (5, -17),
            (i64::MIN, i64::MAX),
            (7, 7),
        ]
        .into_iter()
        .map(|(a, b)| (vec![a as u64, b as u64], a.min(b) as u64))
        .collect(),
        "many_args" => vec![
            (vec![1, 2, 3, 4, 5, 6, 7, 8], 36),
            (vec![u64::MAX, 2, 3, 4, 5, 6, 7, 8], 34),
        ],
        "direct_call" => vec![(vec![], 6)],
        "f64_add" => [(1.5f64, 2.25f64), (-65536.25, 65536.5), (-0.0, -0.0)]
            .into_iter()
            .map(|(a, b)| (vec![a.to_bits(), b.to_bits()], (a + b).to_bits()))
            .collect(),
        _ => unreachable!(),
    }
}

fn execute<M: TargetMachine + Clone>(name: &str, machine: M, executor: &dyn Executor) {
    // 行为用例在宿主原生执行器上跑（x86 只有 Windows），约定跟随宿主 C
    //（x86→win64）；金标字节同样的构造器按 ISA 钉约定，二者互不影响。
    let conv = ir::CallConvId::Builtin(ir::ConvName::C);
    let mut results = Vec::new();
    for case in CASES {
        let expected_code = code_for(machine.clone(), case, conv.clone());
        for (index, (args, expected)) in scenarios(case).into_iter().enumerate() {
            results.push(CaseResult::observe(format!("{case}/{index}"), || {
                let (module, entry, callee) = if *case == "direct_call" {
                    (build_call_module(conv.clone()), "caller", "caller")
                } else {
                    let mut module = Module::new();
                    let callee = module.add_function(build_single(case, conv.clone()));
                    let mut builder = FunctionBuilder::new(
                        "behavior_entry",
                        TypeContext::new(),
                        FunctionSignature::new(&[], &[TypeId::I64]),
                    );
                    builder.create_block_here();
                    let ty = if *case == "f64_add" {
                        TypeId::F64
                    } else {
                        TypeId::I64
                    };
                    let values = args
                        .iter()
                        .map(|bits| {
                            if ty == TypeId::F64 {
                                builder.const_float(*bits, ty)
                            } else {
                                builder.const_int(*bits as i64, ty)
                            }
                        })
                        .collect::<Vec<_>>();
                    let value = builder.call(callee, &values, &[ty])[0];
                    let result = if ty == TypeId::F64 {
                        let slot = builder.alloca_aligned(ty, 1, 8);
                        builder.fstore(value, slot);
                        builder.load(slot, TypeId::I64)
                    } else {
                        value
                    };
                    builder.ret(&[result]);
                    module.add_function(builder.finish().unwrap());
                    (module, "behavior_entry", *case)
                };
                let compiled = CompileSession::for_module(machine.clone(), &module)
                    .unwrap()
                    .compile_module(&module)
                    .unwrap();
                assert_eq!(
                    compiled.function(callee).unwrap().code,
                    expected_code,
                    "{name}/{case}: executed callee must match the golden constructor"
                );
                let actual = executor.exec_modules(&[&compiled], 0, entry, &[]).unwrap();
                assert_eq!(actual, expected, "{name}/{case}/{index}");
                Outcome::Executed
            }));
        }
    }
    let report = MatrixReport::new(name, results).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, 16, "{report:?}");
    assert_eq!(report.counts().failed, 0, "{report:?}");
}

#[cfg(all(target_arch = "x86_64", windows))]
#[test]
fn golden_x86_behavior() {
    execute(
        "golden_x86_behavior",
        backend::x86::TargetMachine::new(),
        &forge_tests::exec::executor::NativeExecutor,
    );
}

#[test]
fn golden_guest_arm64_behavior() {
    execute(
        "golden_guest_arm64_behavior",
        backend::arm64::TargetMachine::new(),
        &QemuAarch64Executor,
    );
}

#[test]
fn golden_guest_riscv64_behavior() {
    execute(
        "golden_guest_riscv64_behavior",
        backend::riscv64::TargetMachine::new(),
        &QemuRiscv64Executor,
    );
}

//! 使用外部命名执行器验证真实派发、编译失败与缺测边界，不依赖 QEMU 安装。
use code_forge::backend::{CompileOptions, CompiledArtifact, TargetFeatures, VerifyLevel};
use code_forge::ir::InstFlags;
use code_forge::prelude::*;
use forge_tests::exec::executor::Executor;
use forge_tests::jit_matrix::{Case, CaseKind, Execution, Outcome, Requirement, Runner, run_case};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct VendorExecutor {
    calls: Arc<AtomicUsize>,
    range: std::ops::RangeInclusive<i64>,
}
impl Executor for VendorExecutor {
    fn name(&self) -> &str {
        "vendor24 big-endian channel"
    }
    fn integer_result_range(&self) -> std::ops::RangeInclusive<i64> {
        self.range.clone()
    }
    fn supports_feature(&self, name: &str) -> bool {
        name == "vendor-ext"
    }
    fn exec(&self, compiled: &CompiledArtifact, _args: &[u64]) -> Result<u64, String> {
        assert!(!compiled.function.code.is_empty());
        assert_eq!(
            compiled.signature.source.returns,
            [code_forge::backend::pipeline::signature::JitType::Int { bits: 32 }]
        );
        compiled.validate().unwrap();
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(42)
    }
    fn supports_f64_result(&self) -> bool {
        true
    }
    fn exec_f64(&self, _compiled: &CompiledArtifact) -> Result<f64, String> {
        Ok(f64::NAN)
    }
}

fn runner(execution: Execution) -> Runner<code_forge::backend::x86::TargetMachine> {
    Runner {
        machine: code_forge::backend::x86::TargetMachine::new,
        options: CompileOptions::off(),
        execution,
    }
}
fn constant(b: &mut FunctionBuilder) -> Value {
    b.constant(42i32)
}

#[test]
fn external_executor_is_used_only_for_executable_cases() {
    let calls = Arc::new(AtomicUsize::new(0));
    let runner = runner(Execution::External(Box::new(VendorExecutor {
        calls: calls.clone(),
        range: -100..=100,
    })));
    let case = Case {
        name: "exec",
        requirements: &[],
        kind: CaseKind::I32(constant, 42),
    };
    assert!(matches!(run_case(&runner, &case), Outcome::Executed));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let compile = Case {
        name: "build",
        requirements: &[],
        kind: CaseKind::CompileOnly(constant),
    };
    assert!(matches!(run_case(&runner, &compile), Outcome::Compiled));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let out_of_range = Case {
        name: "range",
        requirements: &[],
        kind: CaseKind::I32(constant, 101),
    };
    assert!(
        matches!(run_case(&runner, &out_of_range), Outcome::Unsupported { reason } if reason.contains("101"))
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn absent_tool_is_not_native_fallback_or_successful_compilation() {
    let runner = runner(Execution::Unavailable("vendor tool missing".into()));
    let case = Case {
        name: "exec",
        requirements: &[],
        kind: CaseKind::I32(constant, 42),
    };
    assert!(matches!(
        run_case(&runner, &case),
        Outcome::Unavailable { .. }
    ));
    let compile = Case {
        name: "build",
        requirements: &[],
        kind: CaseKind::CompileOnly(constant),
    };
    assert!(matches!(run_case(&runner, &compile), Outcome::Compiled));
    let broken = Case {
        name: "broken",
        requirements: &[],
        kind: CaseKind::CompileOnly(|_| panic!("fixture fails")),
    };
    assert!(
        matches!(run_case(&runner, &broken), Outcome::Failed { reason } if reason == "fixture fails")
    );
}

#[cfg(all(target_arch = "x86_64", windows))]
#[test]
fn native_constant_actually_executes() {
    let runner = runner(Execution::Native);
    let case = Case {
        name: "native_constant",
        requirements: &[],
        kind: CaseKind::I32(constant, 42),
    };
    assert!(matches!(run_case(&runner, &case), Outcome::Executed));

    let narrow_entry = Case {
        name: "narrow_module_entry",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                let sig = FunctionSignature::new(&[], &[TypeId::I32]);
                let mut b = FunctionBuilder::new("main", TypeContext::new(), sig);
                b.create_block_here();
                let value = b.constant(42i32);
                b.ret(&[value]);
                m.add_function(b.finish().unwrap())
            },
            42,
        ),
    };
    // 统一标量通道实际适配 i32 返回，源码窄类型不再因 Rust 绑定为 i64 而被拒绝。
    assert!(matches!(
        run_case(&runner, &narrow_entry),
        Outcome::Executed
    ));
    let wrong_entry = Case {
        name: "wrong_module_entry",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                let mut b = FunctionBuilder::new(
                    "main",
                    TypeContext::new(),
                    FunctionSignature::new(&[], &[TypeId::F64]),
                );
                b.create_entry_block();
                let value = b.const_float(42f64.to_bits(), TypeId::F64);
                b.ret(&[value]);
                m.add_function(b.finish().unwrap())
            },
            42,
        ),
    };
    // 整数模块通道拒绝浮点源码返回，执行器错误不能退化成编译缺测。
    assert!(
        matches!(run_case(&runner, &wrong_entry), Outcome::Failed { reason }
        if reason.contains("return type does not match execution channel"))
    );
}

#[test]
fn nan_result_cannot_satisfy_finite_expectation() {
    let calls = Arc::new(AtomicUsize::new(0));
    let runner = runner(Execution::External(Box::new(VendorExecutor {
        calls,
        range: -100..=100,
    })));
    let case = Case {
        name: "nan",
        requirements: &[],
        kind: CaseKind::F64(|b| b.const_float(1.0f64.to_bits(), TypeId::F64), 1.0),
    };
    assert!(
        matches!(run_case(&runner, &case), Outcome::Failed { reason } if reason.contains("NaN"))
    );
}

#[test]
fn compilation_decides_support_without_an_op_inventory() {
    let calls = Arc::new(AtomicUsize::new(0));
    let runner = Runner {
        machine: code_forge::backend::riscv64::TargetMachine::new,
        options: CompileOptions::off(),
        execution: Execution::External(Box::new(VendorExecutor {
            calls: calls.clone(),
            range: -100..=100,
        })),
    };
    let division = Case {
        name: "division_lowered_by_pipeline",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                let a = b.constant(84i32);
                let c = b.constant(2i32);
                b.sdiv(a, c)
            },
            42,
        ),
    };
    // 没有独立 Sdiv lowering 条目也必须尝试编译，再把实际产物交给执行器。
    assert!(matches!(run_case(&runner, &division), Outcome::Executed));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let unsupported = Case {
        name: "actual_compiler_gap",
        requirements: &[],
        kind: CaseKind::I32(
            |b| {
                // 明确未交付的异常语义；不假定某个后端永远缺少普通算术 lowering。
                b.emit1(
                    Opcode::LandingPad,
                    vec![],
                    vec![],
                    TypeId::I32,
                    InstFlags::NONE,
                );
                b.constant(2i32)
            },
            2,
        ),
    };
    assert!(
        matches!(run_case(&runner, &unsupported), Outcome::Unsupported { reason }
        if reason.contains("legalize") && reason.contains("EXCEPTION_LANDINGPAD"))
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn host_addresses_and_explicit_features_are_execution_requirements() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut runner = runner(Execution::External(Box::new(VendorExecutor {
        calls: calls.clone(),
        range: -100..=100,
    })));
    runner.options = CompileOptions::off()
        .with_target_features(TargetFeatures::from_names(["unconfirmed-ext"]).unwrap());
    for requirements in [
        &[Requirement::HostAddressSpace][..],
        &[Requirement::Feature("unconfirmed-ext")][..],
    ] {
        let case = Case {
            name: "environment",
            requirements,
            kind: CaseKind::I32(constant, 42),
        };
        assert!(matches!(
            run_case(&runner, &case),
            Outcome::Unsupported { .. }
        ));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    // 编译请求不能冒充执行器的特性证明；执行器明确提供的外部名称则无需中央登记。
    runner.options = CompileOptions::off();
    let supported = Case {
        name: "proven_environment",
        requirements: &[Requirement::Feature("vendor-ext")],
        kind: CaseKind::I32(constant, 42),
    };
    assert!(matches!(run_case(&runner, &supported), Outcome::Executed));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn module_compile_errors_preserve_the_compiler_category() {
    let calls = Arc::new(AtomicUsize::new(0));
    let unsupported = Case {
        name: "module_compiler_gap",
        requirements: &[],
        kind: CaseKind::Module(
            |m, _providers| {
                let sig = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut b = FunctionBuilder::new("root", TypeContext::new(), sig);
                b.create_block_here();
                b.emit1(
                    Opcode::LandingPad,
                    vec![],
                    vec![],
                    TypeId::I64,
                    InstFlags::NONE,
                );
                let value = b.constant(2i64);
                b.ret(&[value]);
                m.add_function(b.finish().unwrap())
            },
            2,
        ),
    };
    for execution in [
        Execution::Native,
        Execution::External(Box::new(VendorExecutor {
            calls: calls.clone(),
            range: -100..=100,
        })),
    ] {
        let runner = Runner {
            machine: code_forge::backend::riscv64::TargetMachine::new,
            options: CompileOptions::off(),
            execution,
        };
        // 两条模块路径都在编译阶段停止，既不绑定宿主，也不执行任何客体机器码。
        assert!(
            matches!(run_case(&runner, &unsupported), Outcome::Unsupported { reason }
            if reason.contains("legalize") && reason.contains("root") && reason.contains("EXCEPTION_LANDINGPAD"))
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn invalid_ir_is_failure_not_missing_capability() {
    let mut runner = runner(Execution::Unavailable("compile-only needs no tool".into()));
    runner.options = CompileOptions::off().with_verify(VerifyLevel::On);
    let invalid = Case {
        name: "invalid_ir",
        requirements: &[],
        kind: CaseKind::CompileOnly(|b| {
            let address = b.alloca(TypeId::I32, 1);
            let zero = b.constant(0i32);
            let _slot = b.gep(address, &[zero], TypeId::I32);
            let float = b.const_float(1.0f64.to_bits(), TypeId::F64);
            // 绕过 builder 的便利检查，验证实际编译错误分类而非手工构造错误字符串。
            b.emit1(
                Opcode::Iadd,
                vec![zero, float],
                vec![],
                TypeId::I32,
                InstFlags::NONE,
            )
        }),
    };
    assert!(
        matches!(run_case(&runner, &invalid), Outcome::Failed { reason }
        if reason.contains("Verify") && reason.contains("invalid_ir"))
    );
}

#[test]
fn provider_compile_failure_prevents_module_set_execution() {
    let calls = Arc::new(AtomicUsize::new(0));
    let case = Case {
        name: "provider_compiler_gap",
        requirements: &[],
        kind: CaseKind::Module(
            |module, providers| {
                let mut entry = FunctionBuilder::new(
                    "entry",
                    TypeContext::new(),
                    FunctionSignature::new(&[], &[TypeId::I64]),
                );
                entry.create_entry_block();
                let value = entry.constant(42i64);
                entry.ret(&[value]);
                let entry = module.add_function(entry.finish().unwrap());
                let mut provider = Module::new();
                let mut function = FunctionBuilder::new(
                    "provider_gap",
                    TypeContext::new(),
                    FunctionSignature::new(&[], &[TypeId::I64]),
                );
                function.create_entry_block();
                function.emit1(
                    Opcode::LandingPad,
                    vec![],
                    vec![],
                    TypeId::I64,
                    InstFlags::NONE,
                );
                let value = function.constant(0i64);
                function.ret(&[value]);
                provider.add_function(function.finish().unwrap());
                providers.push(provider);
                entry
            },
            42,
        ),
    };
    for execution in [
        Execution::Native,
        Execution::External(Box::new(VendorExecutor {
            calls: calls.clone(),
            range: i64::MIN..=i64::MAX,
        })),
    ] {
        let runner = Runner {
            machine: code_forge::backend::riscv64::TargetMachine::new,
            options: CompileOptions::off(),
            execution,
        };
        // 任一提供者编译失败就不能发布集合；保留编译器类别，既不绑定也不调用执行器。
        assert!(
            matches!(run_case(&runner, &case), Outcome::Unsupported { reason }
            if reason.contains("provider_gap") && reason.contains("EXCEPTION_LANDINGPAD"))
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

struct FailedExecutor;
const EXECUTION_ERROR: &str = "Unsupported: [cap:EXECUTION_FAILURE] fixture execution failed";
impl Executor for FailedExecutor {
    fn name(&self) -> &str {
        "failed executor"
    }
    fn integer_result_range(&self) -> std::ops::RangeInclusive<i64> {
        i64::MIN..=i64::MAX
    }
    fn supports_f64_result(&self) -> bool {
        true
    }
    fn exec(&self, _: &CompiledArtifact, _: &[u64]) -> Result<u64, String> {
        Err(EXECUTION_ERROR.into())
    }
    fn exec_f64(&self, _: &CompiledArtifact) -> Result<f64, String> {
        Err(EXECUTION_ERROR.into())
    }
}

#[test]
fn execution_error_text_cannot_be_reclassified_as_unsupported() {
    let runner = runner(Execution::External(Box::new(FailedExecutor)));
    for kind in [
        CaseKind::I32(constant, 42),
        CaseKind::F64(|b| b.const_float(1.0f64.to_bits(), TypeId::F64), 1.0),
    ] {
        let case = Case {
            name: "execution_error",
            requirements: &[],
            kind,
        };
        assert!(
            matches!(run_case(&runner, &case), Outcome::Failed { reason }
            if reason == EXECUTION_ERROR)
        );
    }
}

#[test]
fn external_module_dispatch_preserves_the_complete_compiled_artifact() {
    struct ModuleExecutor(Arc<AtomicUsize>);
    impl Executor for ModuleExecutor {
        fn name(&self) -> &str {
            "vendor module consumer"
        }
        fn integer_result_range(&self) -> std::ops::RangeInclusive<i64> {
            i64::MIN..=i64::MAX
        }
        fn exec(&self, _: &CompiledArtifact, _: &[u64]) -> Result<u64, String> {
            panic!("expected complete module")
        }
        fn exec_modules(
            &self,
            modules: &[&code_forge::backend::CompiledModule],
            main_module: usize,
            main: &str,
            args: &[u64],
        ) -> Result<u64, String> {
            assert_eq!(main, "main");
            assert!(args.is_empty());
            assert_eq!(main_module, 0);
            assert_eq!(modules.len(), 2);
            let module = modules[main_module];
            assert!(modules[1].unit("outside").is_some());
            assert_eq!(modules[1].globals()[0].size, 1);
            assert_eq!(module.imports()[0].id.index(), 0);
            assert_eq!(module.unit(main).unwrap().id.index(), 1);
            assert_eq!(module.globals()[0].size, 3);
            assert_eq!(module.globals()[0].allocation_size, 4);
            assert_eq!(module.globals()[0].alignment, 16);
            assert_eq!(module.globals()[1].relocations.len(), 1);
            assert_eq!(
                module.globals()[2].initializer,
                code_forge::backend::DataInitializer::Declaration
            );
            assert!(!module.function(main).unwrap().relocations.is_empty());
            assert!(matches!(
                module.unit(main).unwrap().artifact.relocations,
                code_forge::backend::RelocationCapability::Integer
            ));
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(42)
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let runner = runner(Execution::External(Box::new(ModuleExecutor(calls.clone()))));
    let case = Case {
        name: "complete_module",
        requirements: &[],
        kind: CaseKind::Module(
            |module, providers| {
                *module = forge_ir_llvm::parse_module(
                    r#"
target datalayout = "e-p:64:64-i24:32"
@odd = private global i24 66051, align 16
@reference = private constant ptr @outside
@imported = external global i8
declare i64 @outside()
define i64 @main() { entry: %p = load ptr, ptr @reference
    %v = ptrtoint ptr %p to i64
    ret i64 %v }
"#,
                )
                .unwrap();
                providers.push(
                    forge_ir_llvm::parse_module(
                        "@imported = global i8 9\n\
                         define i64 @outside() { entry: ret i64 42 }",
                    )
                    .unwrap(),
                );
                FuncRef::new(1)
            },
            42,
        ),
    };
    assert!(matches!(run_case(&runner, &case), Outcome::Executed));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "只核对生产派发，不计入真实客体机器码执行"
    );
}

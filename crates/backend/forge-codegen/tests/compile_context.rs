//! 编译请求隔离：通过真实产物与错误观察配置，避免只断言 getter 的自证测试。

use std::sync::Arc;

use forge_codegen::{
    CompileContext, CompileOptions, CompileSession, Parallelism, TargetMachine, VerifyLevel,
};
use forge_ir::{FunctionBuilder, FunctionSignature, InstFlags, IrError, Module, Opcode, TypeId};
use forge_opt::OptimizationLevel;

#[path = "common/compile_context.rs"]
pub mod fixture;

include!("common/machine_contracts.rs");

fn sums<M: TargetMachine>(machine: &M, count: usize) -> Module {
    let mut module = Module::new();
    module.set_data_layout(fixture::target_layout(machine));
    for i in 0..count {
        let mut b = FunctionBuilder::new(
            format!("sum_{i}"),
            module.types.clone(),
            FunctionSignature::new(&[], &[TypeId::I64]),
        );
        b.create_block_here();
        let mut sum = b.const_int(i as i64, TypeId::I64);
        for n in 1..=8 {
            let value = b.const_int(n, TypeId::I64);
            sum = b.iadd(sum, value);
        }
        b.ret(&[sum]);
        module.add_function(b.finish().unwrap());
    }
    module
}

fn check_module_workers_preserve_optimization_and_input_order<M: TargetMachine>(
    machine: M,
) -> bool {
    let module = sums(&machine, 12);
    let machine = Arc::new(machine);
    #[cfg(feature = "jit")]
    let mut native = false;
    #[cfg(not(feature = "jit"))]
    let native = false;
    #[cfg(feature = "jit")]
    let mut executions = 0;
    let off = CompileSession::from_arc(machine.clone())
        .with_options(CompileOptions::off().with_parallel(Parallelism::Serial))
        .compile_module(&module)
        .unwrap();
    for parallel in [
        Parallelism::Serial,
        Parallelism::Threads(3),
        Parallelism::Auto,
    ] {
        let session = CompileSession::from_arc(machine.clone())
            .with_options(CompileOptions::speed(OptimizationLevel::O2).with_parallel(parallel));
        let compiled = session.compile_module(&module).unwrap();
        for ((source, unit), unoptimized) in module
            .iter_functions()
            .zip(compiled.iter_units())
            .zip(off.iter_units())
        {
            assert_eq!(source.name, unit.name, "任务完成顺序不能改变 FuncRef 顺序");
            assert_eq!(
                session.compile(source).unwrap().function.code,
                unit.artifact.function.code
            );
            assert!(unit.artifact.function.code.len() < unoptimized.artifact.function.code.len());
        }
        #[cfg(feature = "jit")]
        {
            // 通过正式装载和独立宿主 ABI 校验执行；交叉目标只保留完整产物检查。
            let mut jit = forge_codegen::jit::JitLoader::from_context(session.context().clone());
            jit.install(compiled).unwrap();
            for source in module.iter_functions() {
                let index = source
                    .name
                    .strip_prefix("sum_")
                    .unwrap()
                    .parse::<i64>()
                    .unwrap();
                let function = jit
                    .bind::<extern "C" fn() -> i64>(source.name.as_str())
                    .unwrap();
                native = function.is_host_compatible();
                if native {
                    // SAFETY: 已发布的常量求和没有外部内存访问，装载器覆盖调用寿命。
                    assert_eq!(unsafe { function.call() }, index + 36);
                    executions += 1;
                }
            }
        }
    }
    #[cfg(feature = "jit")]
    {
        assert_eq!(executions, if native { 36 } else { 0 });
        println!(
            "COMPILE-CONTEXT-EXECUTION isa={} calls={executions}",
            machine.isa_info().name()
        );
    }
    native
}

fn check_derived_context_and_erased_requests_do_not_change_existing_sessions<M: TargetMachine>(
    machine: M,
) -> bool {
    use forge_codegen::{CompileInput, ErasedCompiler, FunctionRequest, MachineCompiler};
    let module = sums(&machine, 1);
    let source = module.iter_functions().next().unwrap();
    let machine = Arc::new(machine);
    let context = Arc::new(CompileContext::new(machine.clone(), CompileOptions::off()));
    let off = CompileSession::from_context(context.clone());
    let speed = CompileSession::from_context(context.clone())
        .with_options(CompileOptions::speed(OptimizationLevel::O2));
    assert!(Arc::ptr_eq(off.context(), &context));
    let original = off.compile(source).unwrap().function.code;
    let optimized = speed.compile(source).unwrap().function.code;
    assert!(optimized.len() < original.len());
    let compiler = MachineCompiler::new(machine.clone());
    // 同一机器并发接收不同配置；适配器和共享上下文不能缓存最近一次选项。
    std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            for _ in 0..8 {
                assert_eq!(off.compile(source).unwrap().function.code, original);
                assert_eq!(
                    compiler
                        .compile(&FunctionRequest {
                            input: CompileInput::Function {
                                function: source,
                                target: None
                            },
                            options: off.options(),
                            abi: context.abi_registry(),
                            resources: context.resources(),
                        })
                        .unwrap()
                        .function
                        .code,
                    original
                );
            }
        });
        let b = scope.spawn(|| {
            for _ in 0..8 {
                assert_eq!(speed.compile(source).unwrap().function.code, optimized);
                assert_eq!(
                    compiler
                        .compile(&FunctionRequest {
                            input: CompileInput::Function {
                                function: source,
                                target: None
                            },
                            options: speed.options(),
                            abi: context.abi_registry(),
                            resources: context.resources(),
                        })
                        .unwrap()
                        .function
                        .code,
                    optimized
                );
            }
        });
        a.join().unwrap();
        b.join().unwrap();
    });
    assert_eq!(
        CompileSession::from_arc(machine)
            .compile(source)
            .unwrap()
            .function
            .code,
        original
    );
    false
}

fn check_module_workers_preserve_explicit_verification<M: TargetMachine>(machine: M) -> bool {
    let machine = Arc::new(machine);
    let mut module = sums(machine.as_ref(), 9);
    let word = module
        .types
        .int_ty(u32::from(machine.reg_info().value_gpr_class().bits()));
    let mut b = FunctionBuilder::new(
        "bad",
        module.types.clone(),
        FunctionSignature::new(&[(word, "base")], &[word]),
    );
    let (_, params) = b.create_entry_block();
    let address = b.inttoptr(params[0], TypeId::PTR);
    let zero = b.const_int(0i64, TypeId::I64);
    let slot = b.gep(address, &[zero], word);
    // 原生整数和指针位于同一寄存器类，但不能产生整数类型的混合求和。
    // 用类型错误区分校验策略，不让窄目标先撞到宽值拆分能力边界；绝不执行坏 IR。
    b.emit1(
        Opcode::Iadd,
        vec![params[0], address],
        vec![],
        word,
        InstFlags::NONE,
    );
    let value = b.load(slot, word);
    b.ret(&[value]);
    module.add_function(b.finish().unwrap());
    for parallel in [
        Parallelism::Serial,
        Parallelism::Threads(3),
        Parallelism::Auto,
    ] {
        let base = CompileOptions::off().with_parallel(parallel);
        let session = CompileSession::from_arc(machine.clone())
            .with_options(base.clone().with_verify(VerifyLevel::Off));
        session
            .compile_module(&module)
            .expect("Off 必须传至每个函数");
        let checked = session.with_options(base.with_verify(VerifyLevel::On));
        let error = checked
            .compile_module(&module)
            .err()
            .expect("On 必须拒绝坏 IR");
        assert_eq!(error.function(), Some("bad"));
        assert!(matches!(error.ir_error(), IrError::Verify(_)));
    }
    false
}

fn check_optimizer_pass_selection_survives_module_workers<M: TargetMachine>(machine: M) -> bool {
    let machine = Arc::new(machine);
    use forge_codegen::{OptimizerOptions, PassVerify};
    let module = sums(machine.as_ref(), 12);
    let invalid = CompileSession::from_arc(machine.clone()).with_options(
        CompileOptions::off()
            .with_optimizer(OptimizerOptions::new().with_disabled_passes(["const-fold".into()])),
    );
    assert!(
        invalid
            .compile_module(&module)
            .err()
            .unwrap()
            .to_string()
            .contains("未启用优化管线"),
        "完全关闭优化也必须拒绝无效的 pass 配置"
    );
    let base = CompileOptions::speed(OptimizationLevel::O1);
    let full = CompileSession::from_arc(machine.clone())
        .with_options(base.clone())
        .compile_module(&module)
        .unwrap();
    let disabled = base.with_optimizer(
        OptimizerOptions::new()
            .with_disabled_passes(["const-fold".into()])
            .with_verify(PassVerify::Error),
    );
    for parallel in [Parallelism::Serial, Parallelism::Threads(3)] {
        let session = CompileSession::from_arc(machine.clone())
            .with_options(disabled.clone().with_parallel(parallel));
        let compiled = session.compile_module(&module).unwrap();
        for ((source, unit), optimized) in module
            .iter_functions()
            .zip(compiled.iter_units())
            .zip(full.iter_units())
        {
            assert_eq!(
                unit.artifact.function.code,
                session.compile(source).unwrap().function.code
            );
            assert!(unit.artifact.function.code.len() > optimized.artifact.function.code.len());
        }
    }
    false
}

contract_test!(
    "compile-context",
    module_workers_preserve_optimization_and_input_order,
    check_module_workers_preserve_optimization_and_input_order
);
contract_test!(
    "compile-context",
    derived_context_and_erased_requests_do_not_change_existing_sessions,
    check_derived_context_and_erased_requests_do_not_change_existing_sessions
);
contract_test!(
    "compile-context",
    module_workers_preserve_explicit_verification,
    check_module_workers_preserve_explicit_verification
);
contract_test!(
    "compile-context",
    optimizer_pass_selection_survives_module_workers,
    check_optimizer_pass_selection_survives_module_workers
);

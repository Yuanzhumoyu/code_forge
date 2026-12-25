//! 外部机器无需 Clone 或额外注册；请求与后端所有权跨擦除边界保持不变。
#[path = "common/executor_machine.rs"]
mod executor_machine;
#[path = "common/host_machine.rs"]
mod host_machine;

use forge_codegen::{
    CompileInput, CompileOptions, ErasedCompiler, FunctionRequest, MachineCompiler, Registry,
    TargetMachine,
};
use forge_ir::{FuncRef, Module};
use std::sync::Arc;

#[test]
fn target_discovery_preserves_named_implementations_of_the_same_machine() {
    let source =
        forge_ir_llvm::parse_module("define sysv64 i32 @answer() { entry: ret i32 42 }").unwrap();
    let registry = Registry::new();
    for (name, prefix) in [("vendor_fast", "fast32"), ("vendor_small", "small16")] {
        registry
            .register_backend(
                Arc::new(
                    MachineCompiler::new(Arc::new(forge_codegen::x86::TargetMachine::new()))
                        .with_name(name),
                ),
                &[prefix.into()],
            )
            .unwrap();
    }
    let first = registry.backend_for_target("fast32-vendor-none").unwrap();
    let second = registry.backend_for_target("small16-vendor-none").unwrap();
    assert!(!Arc::ptr_eq(&first, &second));
    assert_ne!(first.name(), second.name());
    assert_eq!(first.isa(), second.isa());
    drop(registry);
    let abi = forge_abi::builtin::registry().unwrap();
    let options = CompileOptions::off();
    let resources = forge_codegen::CompileResources::default();
    for compiler in [first, second] {
        let artifact = compiler
            .compile(&FunctionRequest {
                input: CompileInput::Module {
                    module: &source,
                    entry: FuncRef::new(0),
                },
                options: &options,
                abi: &abi,
                resources: &resources,
            })
            .unwrap();
        assert_eq!(artifact.function.target.isa(), compiler.isa());
        assert_eq!(
            *artifact.object_link,
            abi.link_tables(compiler.isa()).unwrap()
        );
        assert!(!artifact.object_link.is_empty());
    }
}

#[test]
fn external_same_name_instances_compile_without_pipeline_registration() {
    let mut module = Module::new();
    let signature = forge_ir::FunctionSignature::new(&[], &[forge_ir::TypeId::I64])
        .with_calling_convention(forge_ir::CallConvId::named(host_machine::CONVENTION));
    let mut builder = forge_ir::FunctionBuilder::new("answer", module.types.clone(), signature);
    builder.create_block_here();
    let answer = builder.const_int(42i64, forge_ir::TypeId::I64);
    builder.ret(&[answer]);
    module.add_function(builder.finish().unwrap());
    let abi = host_machine::abi_registry();
    let options = CompileOptions::off();
    let resources = forge_codegen::CompileResources::default();
    let request = FunctionRequest {
        input: CompileInput::Module {
            module: &module,
            entry: FuncRef::new(0),
        },
        options: &options,
        abi: &abi,
        resources: &resources,
    };
    let base_alignment = host_machine::ExternalMachine::new()
        .frame_lowering()
        .function_alignment()
        .max(16);
    let mut compilers = Vec::new();
    for alignment in [base_alignment, base_alignment * 2] {
        let machine = Arc::new(host_machine::ExternalMachine::with_code_alignment(
            alignment,
        ));
        let lifetime = Arc::downgrade(&machine);
        let compiler = Arc::new(MachineCompiler::new(machine));
        // 名称发现是可选功能：未进入任何目录前，实例已经可以编译。
        assert_eq!(
            compiler.compile(&request).unwrap().function.alignment,
            alignment
        );
        let registry = Registry::new();
        registry.register_backend(compiler, &[]).unwrap();
        let compiler = registry.lookup(host_machine::NAME).unwrap();
        drop(registry);
        assert!(lifetime.upgrade().is_some());
        assert_eq!(
            compiler.compile(&request).unwrap().function.alignment,
            alignment
        );
        compilers.push((compiler, lifetime, alignment));
    }
    // 后注册的同名实例不能替换前一个实例捕获的配置。
    for (compiler, lifetime, alignment) in compilers {
        assert_eq!(
            compiler.compile(&request).unwrap().function.alignment,
            alignment
        );
        drop(compiler);
        assert!(lifetime.upgrade().is_none());
    }
}

#[test]
fn invalid_entry_and_missing_abi_are_errors() {
    let compiler = MachineCompiler::new(Arc::new(host_machine::ExternalMachine::new()));
    let options = CompileOptions::off();
    let resources = forge_codegen::CompileResources::default();
    let abi = forge_abi::AbiRegistry::new();
    let module = Module::new();
    let request = FunctionRequest {
        input: CompileInput::Module {
            module: &module,
            entry: FuncRef::new(0),
        },
        options: &options,
        abi: &abi,
        resources: &resources,
    };
    let error = compiler.compile(&request).unwrap_err();
    assert!(matches!(error, forge_ir::IrError::Semantic(_)), "{error}");
    assert!(error.to_string().contains("入口"), "{error}");
    assert_eq!(error.gap_id(), None);
    let module = forge_ir_llvm::parse_module("define i64 @answer() { entry: ret i64 42 }").unwrap();
    assert!(
        compiler
            .compile(&FunctionRequest {
                input: CompileInput::Function {
                    function: module.get_function(FuncRef::new(0)),
                    target: None
                },
                ..request
            })
            .is_err()
    );
}

#[test]
fn erased_compilation_preserves_cancellation_and_releases_budget() {
    use forge_codegen::{CancellationToken, CompileExecutor, CompileResources, ExecutionLimits};
    let executor = Arc::new(CompileExecutor::new(ExecutionLimits::new(1, 1, 1).unwrap()));
    let cancel = CancellationToken::new();
    let resources = CompileResources::new(executor.clone(), cancel.clone());
    let machine = Arc::new(executor_machine::InterruptMachine::new(2, cancel));
    let compiler: Arc<dyn ErasedCompiler> = Arc::new(MachineCompiler::new(machine));
    let source = forge_ir_llvm::parse_module("define i64 @answer() { entry: ret i64 42 }").unwrap();
    let abi = forge_abi::builtin::registry().unwrap();
    let options = CompileOptions::off();
    let request = FunctionRequest {
        input: CompileInput::Module {
            module: &source,
            entry: FuncRef::new(0),
        },
        options: &options,
        abi: &abi,
        resources: &resources,
    };
    // 后端在领取额度后的 lowering 阶段取消；不能把信号换成擦除适配器自己的 token。
    let error = compiler.compile(&request).unwrap_err();
    assert!(error.to_string().contains("取消"), "{error}");
    assert_eq!(executor.stats().admitted, 1);
    assert_eq!(executor.stats().active, 0);
    assert!(
        compiler
            .compile(&request)
            .unwrap_err()
            .to_string()
            .contains("取消")
    );
    assert_eq!(executor.stats().admitted, 1, "已取消请求不能再次准入");
    let fresh = CompileResources::new(executor.clone(), CancellationToken::new());
    compiler
        .compile(&FunctionRequest {
            resources: &fresh,
            ..request
        })
        .unwrap();
    assert_eq!(executor.stats().admitted, 2);
    assert_eq!(executor.stats().active, 0);
}

#[test]
fn static_and_external_work_share_one_admission_budget() {
    use forge_codegen::{CancellationToken, CompileExecutor, CompileResources, ExecutionLimits};
    use std::sync::mpsc;
    let executor = Arc::new(CompileExecutor::new(ExecutionLimits::new(1, 1, 1).unwrap()));
    let resources = CompileResources::new(executor.clone(), CancellationToken::new());
    let source = forge_ir_llvm::parse_module("define i64 @answer() { entry: ret i64 42 }").unwrap();
    let abi = forge_abi::builtin::registry().unwrap();
    let options = CompileOptions::off();
    let compiler = MachineCompiler::new(Arc::new(forge_codegen::x86::TargetMachine::new()));
    std::thread::scope(|scope| {
        let (entered, hold) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let external_resources = resources.clone();
        let job = scope.spawn(move || {
            external_resources.run(|| {
                entered.send(()).unwrap();
                wait.recv().unwrap();
                Ok(())
            })
        });
        hold.recv().unwrap();
        // 外部作业占满容量时，静态擦除入口也必须等待，不能重建默认资源绕过预算。
        let nested = CompileResources::new(executor.clone(), CancellationToken::new());
        let (done, receiver) = mpsc::channel();
        let task = scope.spawn(move || {
            let result = compiler.compile(&FunctionRequest {
                input: CompileInput::Function {
                    function: source.get_function(FuncRef::new(0)),
                    target: None,
                },
                options: &options,
                abi: &abi,
                resources: &nested,
            });
            done.send(result).unwrap();
        });
        assert!(
            receiver
                .recv_timeout(std::time::Duration::from_millis(100))
                .is_err()
        );
        assert_eq!(executor.stats().admitted, 1);
        release.send(()).unwrap();
        job.join().unwrap().unwrap();
        receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        task.join().unwrap();
    });
    assert_eq!(executor.stats().admitted, 2);
    assert_eq!(executor.stats().peak_active, 1);
    assert_eq!(executor.stats().active, 0);
}

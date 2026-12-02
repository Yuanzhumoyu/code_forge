//! 请求 ABI 隔离：同名约定、同一 ISA 的不同绑定并发编译，观察实际布局和执行结果。
use std::sync::Arc;

use forge_abi::{AbiRegistry, binding::RegSelector};
use forge_codegen::{CompileContext, CompileOptions, CompileSession, Parallelism};
use forge_ir::{
    CallConvId, ConvName, Function, FunctionBuilder, FunctionSignature, Module, TypeId,
};

const CONV: &str = "request_abi";

fn registry(registers: [&str; 4]) -> AbiRegistry {
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut rules = registry.rules("win64").unwrap().clone();
    rules.name = CONV.into();
    rules.aliases.clear();
    registry.insert_rules(rules).unwrap();
    let mut binding = registry.binding("x86_64", "win64").unwrap().clone();
    binding.conv = CONV.into();
    binding.pools.insert(
        "int".into(),
        registers
            .into_iter()
            .map(|s| RegSelector::Name(s.into()))
            .collect(),
    );
    registry.insert_binding(binding).unwrap();
    registry
}

fn context(registry: Arc<AbiRegistry>) -> Arc<CompileContext<forge_codegen::x86::TargetMachine>> {
    Arc::new(
        CompileContext::new(
            Arc::new(forge_codegen::x86::TargetMachine::new()),
            CompileOptions::off().with_parallel(Parallelism::Threads(3)),
        )
        .with_abi_registry(registry),
    )
}

fn difference(module: &Module, name: &str, conv: CallConvId) -> Function {
    let params = [(TypeId::I64, "a"), (TypeId::I64, "b")];
    let mut builder = FunctionBuilder::new(
        name,
        module.types.clone(),
        FunctionSignature::new(&params, &[TypeId::I64]).with_calling_convention(conv),
    );
    let (entry, args) = builder.create_block_with_params(&params);
    builder.switch_to_block(entry);
    let result = builder.isub(args[0], args[1]);
    builder.ret(&[result]);
    builder.finish().unwrap()
}

#[test]
fn same_named_abi_isolated_across_workers_and_legalization() {
    let first = context(Arc::new(registry(["RCX", "RDX", "R8", "R9"])));
    let second = context(Arc::new(registry(["R9", "R8", "RDX", "RCX"])));
    std::thread::scope(|scope| {
        for (context, expected) in [(first, "RCX"), (second, "R9")] {
            scope.spawn(move || {
                let mut module = Module::new();
                for n in 0..12 {
                    module.add_function(difference(
                        &module,
                        &format!("diff_{n}"),
                        CallConvId::named(CONV),
                    ));
                }
                let session = CompileSession::from_context(context);
                for _ in 0..3 {
                    let compiled = session.compile_module(&module).unwrap();
                    for (source, unit) in module.iter_functions().zip(compiled.iter_units()) {
                        let (direct, alloc) = session.compile_with_alloc(source).unwrap();
                        assert_eq!(direct.function.code, unit.artifact.function.code);
                        assert_eq!(direct.signature, unit.artifact.signature);
                        assert_eq!(
                            &unit.artifact.signature.entry_plan,
                            alloc.call_layout.as_ref().unwrap(),
                            "产物计划必须与实际分配消费的计划一致"
                        );
                        assert_eq!(
                            alloc.call_layout.as_ref().unwrap().args[0]
                                .place
                                .as_reg()
                                .unwrap()
                                .name,
                            expected
                        );
                    }
                }
                // 24 字节聚合必须经过合法化分类器；只有入口用快照时，这里仍会因
                // 全局目录没有 request_abi 而失败。返回首字段，避免把全部访问优化掉。
                let ty = module
                    .types
                    .borrow_mut()
                    .struct_anon(vec![TypeId::I64; 3], false);
                let params = [(ty, "aggregate")];
                let mut builder = FunctionBuilder::new(
                    "aggregate",
                    module.types.clone(),
                    FunctionSignature::new(&params, &[TypeId::I64])
                        .with_calling_convention(CallConvId::named(CONV)),
                );
                let (entry, args) = builder.create_block_with_params(&params);
                builder.switch_to_block(entry);
                let result = builder.extract_value(args[0], 0);
                builder.ret(&[result]);
                let sig = session
                    .compile(&builder.finish().unwrap())
                    .unwrap()
                    .signature;
                assert_eq!(
                    sig.abi.unwrap().params,
                    vec![forge_codegen::pipeline::signature::JitType::Ptr { addr_space: 0 }]
                );
            });
        }
    });
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn callsite_uses_request_abi_and_executes_with_its_callee() {
    use forge_isa_runtime::ExecutableMemory;
    std::thread::scope(|scope| {
        for registers in [["RCX", "RDX", "R8", "R9"], ["R9", "R8", "RDX", "RCX"]] {
            scope.spawn(move || {
                let session = CompileSession::from_context(context(Arc::new(registry(registers))));
                let module = Module::new();
                let callee = session
                    .compile(&difference(&module, "callee", CallConvId::named(CONV)))
                    .unwrap();
                let callee_memory = ExecutableMemory::new(&callee.function.code).unwrap();
                // 只获取地址，绝不按宿主的参数 ABI 直接调用这个自定义约定的函数。
                let callee_ptr: unsafe extern "C" fn(i64, i64) -> i64 =
                    unsafe { callee_memory.get_fn(0) }.unwrap();
                let mut builder = FunctionBuilder::new(
                    "caller",
                    module.types.clone(),
                    FunctionSignature::new(&[], &[TypeId::I64])
                        .with_calling_convention(CallConvId::named(CONV)),
                );
                builder.create_block_here();
                let address = builder.constant(callee_ptr as usize as u64);
                let pointer = builder.inttoptr(address, TypeId::PTR);
                let a = builder.constant(71i64);
                let b = builder.constant(22i64);
                let result = builder.call_indirect(pointer, &[a, b], &[TypeId::I64])[0];
                builder.ret(&[result]);
                let caller = session.compile(&builder.finish().unwrap()).unwrap();
                let caller_memory = ExecutableMemory::new(&caller.function.code).unwrap();
                // SAFETY: 无参、RAX 整数返回；该约定保留 Win64 保存集，亦覆盖 SysV
                // 所需集合。两个代码分配在调用期间均存活，无数据指针或外部重定位。
                let run: unsafe extern "C" fn() -> i64 =
                    unsafe { caller_memory.get_fn(0) }.unwrap();
                assert_eq!(unsafe { run() }, 49);
            });
        }
    });
}

fn calling_module(callee_conv: ConvName, caller_conv: CallConvId) -> Module {
    let mut module = Module::new();
    let callee = module.add_function(difference(
        &module,
        "callee",
        CallConvId::builtin(callee_conv),
    ));
    let mut builder = FunctionBuilder::new(
        "caller",
        module.types.clone(),
        FunctionSignature::new(&[], &[TypeId::I64]).with_calling_convention(caller_conv),
    );
    builder.create_block_here();
    let a = builder.constant(71i64);
    let b = builder.constant(22i64);
    let result = builder.call(callee, &[a, b], &[TypeId::I64])[0];
    builder.ret(&[result]);
    module.add_function(builder.finish().unwrap());
    module
}

#[test]
fn module_alias_validation_uses_request_registry() {
    use forge_codegen::TargetMachine as _;
    let arm = CompileSession::new(forge_codegen::arm64::TargetMachine::new());
    arm.compile_module(&calling_module(
        ConvName::Aapcs64,
        CallConvId::builtin(ConvName::C),
    ))
    .unwrap();
    const ALIAS: &str = "module_abi";
    let mut registry = forge_abi::builtin::registry().unwrap();
    // C 的默认环境由机器声明；自定义别名仍由当前请求的注册表解析。
    let machine = forge_codegen::x86::TargetMachine::new();
    let target = machine.default_abi_target().unwrap().to_string();
    let mut binding = registry.binding("x86_64", "sysv64").unwrap().clone();
    binding.frontend.push(forge_abi::binding::FrontendAbi {
        frontend: "forge-ir".into(),
        abi: ALIAS.into(),
        targets: vec![target],
    });
    registry.insert_binding(binding).unwrap();
    let session = CompileSession::from_context(context(Arc::new(registry)));
    let compiled = session
        .compile_module(&calling_module(ConvName::SysV64, CallConvId::named(ALIAS)))
        .unwrap();
    for unit in compiled.iter_units() {
        assert_eq!(unit.artifact.signature.entry_plan.conv, "sysv64");
    }
    assert!(
        session
            .compile_module(&calling_module(ConvName::Win64, CallConvId::named(ALIAS)))
            .err()
            .unwrap()
            .to_string()
            .contains("calling convention differs")
    );
}

#[test]
fn planner_keeps_snapshot_and_releases_its_owners() {
    use forge_isa_runtime::machine::call_plan::CallRequest;
    let machine = Arc::new(forge_codegen::x86::TargetMachine::new());
    let mut registry = Arc::new(registry(["RCX", "RDX", "R8", "R9"]));
    struct Hook(std::sync::atomic::AtomicUsize);
    impl forge_abi::AbiHooks for Hook {
        fn adjust_plan(&self, _: &mut forge_abi::AbiPlan) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
    // 只记录调用次数，不改变规划结果；快照必须保留钩子，不能只复制规则和绑定。
    let hook = Arc::new(Hook(std::sync::atomic::AtomicUsize::new(0)));
    Arc::make_mut(&mut registry).insert_hooks(CONV, hook.clone());
    let weak_machine = Arc::downgrade(&machine);
    let weak_registry = Arc::downgrade(&registry);
    let planner =
        forge_codegen::pipeline::abi_target::call_planner(machine.clone(), registry.clone());
    // 派生注册表可修改，新快照不改变已有 planner 的数据。
    let mut binding = registry.binding("x86_64", CONV).unwrap().clone();
    binding.pools.get_mut("int").unwrap().reverse();
    Arc::make_mut(&mut registry)
        .insert_binding(binding)
        .unwrap();
    let request =
        CallRequest::new(CONV, forge_abi::TyView::ptr(8)).args([forge_abi::TyView::int(8, 8)]);
    assert_eq!(
        planner.plan_call(&request).unwrap().args[0]
            .place
            .as_reg()
            .unwrap()
            .name,
        "RCX"
    );
    assert_eq!(hook.0.load(std::sync::atomic::Ordering::Relaxed), 1);
    drop(machine);
    assert!(weak_machine.upgrade().is_some());
    assert!(weak_registry.upgrade().is_some());
    drop(planner);
    assert!(weak_machine.upgrade().is_none());
    assert!(weak_registry.upgrade().is_none());
}

#[test]
fn entry_plan_preserves_attributes_absent_from_the_type_projection() {
    let module = Module::new();
    let result_ty = module
        .types
        .borrow_mut()
        .struct_anon(vec![TypeId::I64; 3], false);
    let mut builder = FunctionBuilder::new(
        "output",
        module.types.clone(),
        FunctionSignature::new(&[(TypeId::PTR, "out")], &[])
            .with_calling_convention(CallConvId::builtin(ConvName::Win64)),
    );
    builder.create_entry_block();
    builder.ret(&[]);
    let plain = builder.finish().unwrap();
    let mut sret = plain.clone();
    sret.param_attrs = vec![forge_ir::ParamAttributes {
        sret: Some(result_ty),
        ..Default::default()
    }];
    let session = CompileSession::new(forge_codegen::x86::TargetMachine::new());
    let plain_sig = session.compile(&plain).unwrap().signature;
    let sret_sig = session.compile(&sret).unwrap().signature;
    // 两者类型都是 (ptr)->void，但第二个声明了隐藏结果参数。类型相等不能证明
    // 完整 ABI 相等；此用例只检查元数据，不调用没有写入输出缓冲区的 sret 函数。
    assert_eq!(plain_sig.abi, sret_sig.abi);
    assert!(plain_sig.entry_plan.hidden.sret.is_none());
    assert_eq!(
        sret_sig
            .entry_plan
            .hidden
            .sret
            .as_ref()
            .and_then(forge_abi::PointerLoc::as_reg)
            .unwrap()
            .name,
        "RCX"
    );
    assert_ne!(plain_sig.entry_plan, sret_sig.entry_plan);
}

#[cfg(feature = "jit")]
#[test]
fn jit_compilation_and_install_preserve_the_original_abi_request() {
    use forge_codegen::jit::JitLoader;
    for registers in [["RCX", "RDX", "R8", "R9"], ["R9", "R8", "RDX", "RCX"]] {
        let request = context(Arc::new(registry(registers)));
        let session = CompileSession::from_context(request.clone());
        let mut jit = JitLoader::from_context(request);
        let signature =
            FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64])
                .with_calling_convention(CallConvId::named(CONV));
        jit.add_function("single", &signature, |builder| {
            let (_, args) = builder.create_entry_block();
            let value = builder.isub(args[0], args[1]);
            builder.ret(&[value]);
        })
        .unwrap();
        assert_eq!(
            jit.signature("single").unwrap().entry_plan.args[0]
                .place
                .as_reg()
                .unwrap()
                .name,
            registers[0]
        );
        let mut module = Module::new();
        for index in 0..12 {
            module.add_function(difference(
                &module,
                &format!("module_{index}"),
                CallConvId::named(CONV),
            ));
        }
        let compiled = session.compile_module(&module).unwrap();
        jit.compile_module(&module).unwrap();
        // 安装器使用默认 ABI 配置，且目录没有 request_abi。安装必须保留产物事实，
        // 不能用装载器的规则重新分类。这里不按宿主 C ABI 执行自定义寄存器约定。
        let mut installed = JitLoader::new(forge_codegen::x86::TargetMachine::new());
        installed.install(compiled).unwrap();
        for function in module.iter_functions() {
            let name = function.name.as_str();
            assert_eq!(jit.signature(name), installed.signature(name));
            assert_eq!(
                jit.function(name).unwrap().code,
                installed.function(name).unwrap().code
            );
            assert_eq!(
                installed.signature(name).unwrap().entry_plan.args[0]
                    .place
                    .as_reg()
                    .unwrap()
                    .name,
                registers[0]
            );
        }
    }
}

#[test]
fn abi_planning_does_not_query_ambient_directories() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for path in [
        "pipeline/abi_setup.rs",
        "pipeline/abi_target.rs",
        "pipeline/session.rs",
        "pipeline/legalize/classify.rs",
        "pipeline/legalize/schedule.rs",
        "pipeline/va_expand/slots.rs",
    ] {
        let source = std::fs::read_to_string(root.join(path)).unwrap();
        let production = source.split("#[cfg(test)]").next().unwrap();
        assert!(!production.contains("conv_registry::registry()"), "{path}");
    }
    let runtime = root.join("../../../foundation/forge-isa-runtime/src/machine/call_plan.rs");
    let source = std::fs::read_to_string(runtime).unwrap();
    for forbidden in [
        "OnceLock",
        "RwLock",
        "register_call_planner",
        "static PLANNERS",
    ] {
        assert!(
            !source.contains(forbidden),
            "全局 planner 回流：{forbidden}"
        );
    }
}

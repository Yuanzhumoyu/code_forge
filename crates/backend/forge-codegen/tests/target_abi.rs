//! 同一机器实例按请求环境选 ABI；外部目标只需原有绑定数据，不注册第二套能力。
use forge_codegen::{CompileContext, CompileOptions, CompileSession, Parallelism, x86};
use forge_ir::{CallConvId, FuncRef, FunctionBuilder, FunctionSignature, Module, TypeId};
use std::sync::Arc;
#[path = "common/host_machine.rs"]
mod host_machine;

fn module(target: &str, convention: &str) -> Module {
    let mut module = Module::new();
    module.set_target_triple(target);
    let convention = CallConvId::named(convention);
    let signature =
        FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64])
            .with_calling_convention(convention.clone());
    for name in ["difference", "caller", "imported"] {
        let mut b = FunctionBuilder::new(name, module.types.clone(), signature.clone());
        if name != "imported" {
            let (_, args) = b.create_entry_block();
            let value = if name == "difference" {
                b.isub(args[0], args[1])
            } else {
                b.call_with_site(
                    FuncRef::new(0),
                    &args,
                    &[TypeId::I64],
                    &[],
                    forge_ir::CallSite {
                        convention: Some(convention.clone()),
                        ..Default::default()
                    },
                )[0]
            };
            b.ret(&[value]);
        }
        module.add_function(b.finish().unwrap());
    }
    module
}

#[test]
fn same_machine_selects_target_abi_for_entries_calls_and_imports() {
    let machine = Arc::new(x86::TargetMachine::new());
    for parallel in [Parallelism::Serial, Parallelism::Threads(2)] {
        let session = CompileSession::from_arc(machine.clone())
            .with_options(CompileOptions::off().with_parallel(parallel));
        for (target, expected) in [
            ("x86_64-pc-windows-msvc", "win64"),
            ("x86_64-unknown-linux-gnu", "sysv64"),
        ] {
            let source = module(target, "c");
            let actual = session.compile_module(&source).unwrap();
            let explicit = session.compile_module(&module(target, expected)).unwrap();
            assert_eq!(actual.target_triple(), source.target_triple.as_ref());
            for name in ["difference", "caller"] {
                let signature = actual.signature(name).unwrap();
                assert_eq!(signature.original_entry_plan.conv, expected);
                assert_eq!(signature.target.triple(), source.target_triple.as_ref());
                assert_eq!(
                    signature.contract,
                    explicit.signature(name).unwrap().contract
                );
                // 调用者机器码也须与显式 ABI 相同，单看入口计划不能证明调用点接线。
                assert_eq!(
                    actual.function(name).unwrap().code,
                    explicit.function(name).unwrap().code
                );
            }
            assert_eq!(actual.imports()[0].contract, explicit.imports()[0].contract);
        }
    }
}

#[test]
fn request_scope_is_immutable_order_independent_and_replaced_for_each_module() {
    let mut source = module("x86_64-unknown-linux-gnu", "c");
    let sigs = source.signature_table().unwrap();
    let registry = Arc::new(forge_abi::builtin::registry().unwrap());
    let context = CompileContext::new(Arc::new(x86::TargetMachine::new()), CompileOptions::off());
    let first = context
        .clone()
        .with_module_sigs(sigs.clone())
        .with_abi_registry(registry.clone());
    let second = context
        .with_abi_registry(registry.clone())
        .with_module_sigs(sigs);
    source.set_target_triple("x86_64-pc-windows-msvc");
    for context in [first, second] {
        assert_eq!(
            context.abi_registry().resolve_conv("x86_64", "c").unwrap(),
            "sysv64"
        );
        let session = CompileSession::from_context(Arc::new(context));
        let signature = session
            .compile(source.get_function(FuncRef::new(0)))
            .unwrap()
            .signature;
        assert_eq!(signature.original_entry_plan.conv, "sysv64");
        assert_eq!(
            session
                .compile_module(&source)
                .unwrap()
                .signature("caller")
                .unwrap()
                .entry_plan
                .conv,
            "win64"
        );
        source.target_triple = None;
        assert_eq!(
            session
                .compile_module(&source)
                .unwrap()
                .signature("caller")
                .unwrap()
                .entry_plan
                .conv,
            registry.resolve_conv("x86_64", "c").unwrap()
        );
        source.set_target_triple("x86_64-pc-windows-msvc");
    }
}

#[test]
fn explicit_unknown_or_ambiguous_environment_does_not_use_isa_alias() {
    let session =
        CompileSession::new(x86::TargetMachine::new()).with_options(CompileOptions::off());
    for target in ["x86_64-unknown-other", "x86_64-unknown-linux-gnu-extra"] {
        let error = session.compile_module(&module(target, "c")).err().unwrap();
        assert!(error.to_string().contains("目标绑定"), "{error}");
        // 精确物理约定不依赖默认 ABI 映射，允许调用方有意选择跨环境约定。
        session.compile_module(&module(target, "sysv64")).unwrap();
    }
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut binding = registry.binding("x86_64", "win64").unwrap().clone();
    binding.frontend.push(forge_abi::binding::FrontendAbi {
        frontend: "forge-ir".into(),
        abi: "c".into(),
        targets: vec!["x86_64-*-linux-*".into()],
    });
    registry.insert_binding(binding).unwrap();
    let session = CompileSession::from_context(Arc::new(
        CompileContext::new(Arc::new(x86::TargetMachine::new()), CompileOptions::off())
            .with_abi_registry(Arc::new(registry)),
    ));
    let error = session
        .compile_module(&module("x86_64-unknown-linux-gnu", "c"))
        .err()
        .unwrap();
    assert!(error.to_string().contains("歧义"), "{error}");
}

#[test]
fn external_backend_maps_arbitrary_environment_without_placeholder_rules() {
    let builtin = forge_abi::builtin::registry().unwrap();
    let mut registry = forge_abi::AbiRegistry::new();
    let mut rules = builtin.rules("sysv64").unwrap().clone();
    rules.name = "external-native".into();
    rules.aliases.clear();
    registry.insert_rules(rules).unwrap();
    let mut binding = builtin.binding("x86_64", "sysv64").unwrap().clone();
    binding.isa = host_machine::NAME.into();
    binding.conv = "external-native".into();
    binding.frontend = vec![forge_abi::binding::FrontendAbi {
        frontend: "forge-ir".into(),
        abi: "c".into(),
        targets: vec!["tiny-vendor-system-abi-revision".into()],
    }];
    registry.insert_binding(binding).unwrap();
    assert!(registry.rules("c").is_none());
    let erased: Arc<dyn forge_codegen::ErasedCompiler> = Arc::new(
        forge_codegen::MachineCompiler::new(Arc::new(host_machine::ExternalMachine::new())),
    );
    let request_abi = registry.clone();
    let session = CompileSession::from_context(Arc::new(
        CompileContext::new(
            Arc::new(host_machine::ExternalMachine::new()),
            CompileOptions::off(),
        )
        .with_abi_registry(Arc::new(registry)),
    ));
    for bytes in [1, 2, 4, 8, 16] {
        for endian in [forge_ir::Endianness::Little, forge_ir::Endianness::Big] {
            let mut source = Module::new();
            source.set_target_triple("tiny-vendor-system-abi-revision");
            let mut layout = source.data_layout();
            layout.pointer_layout.insert(0, (bytes, bytes));
            layout.endianness = endian;
            source.set_data_layout(layout.clone());
            // 无指针操作的函数只验证环境选择不推导布局，不在本机执行异构产物。
            let mut b = FunctionBuilder::new(
                "empty",
                source.types.clone(),
                FunctionSignature::new(&[], &[]),
            );
            b.create_entry_block();
            b.ret(&[]);
            source.add_function(b.finish().unwrap());
            let artifact = session.compile_module(&source).unwrap();
            // 擦除入口也接受任意指针布局和端序；只比较产物，不执行异构机器码。
            for input in [
                forge_codegen::CompileInput::Module {
                    module: &source,
                    entry: FuncRef::new(0),
                },
                forge_codegen::CompileInput::Function {
                    function: source.get_function(FuncRef::new(0)),
                    target: source.target_triple.as_ref(),
                },
            ] {
                let compiled = erased
                    .compile(&forge_codegen::FunctionRequest {
                        input,
                        options: session.options(),
                        abi: &request_abi,
                        resources: session.context().resources(),
                    })
                    .unwrap();
                assert_eq!(
                    compiled.function.code,
                    artifact.function("empty").unwrap().code
                );
                assert_eq!(&compiled.function.target, artifact.target());
                assert_eq!(&compiled.signature, artifact.signature("empty").unwrap());
            }
            // 插件独立入口同样按外部后端的声明选 ABI。此处执行服务端编译，
            // 不运行窄指针或大端的目标机器码。
            let request = forge_codegen::plugin_abi::encode_function_request(
                source.get_function(FuncRef::new(0)),
                source.target_triple.as_ref(),
                session.options(),
                &request_abi,
            )
            .unwrap();
            let reply = forge_codegen::plugin_abi::compile(
                host_machine::ExternalMachine::new(),
                &request,
                forge_codegen::CancellationToken::new(),
            )
            .unwrap();
            assert_eq!(
                &forge_codegen::plugin_abi::decode_compiled(reply.bytes())
                    .unwrap()
                    .function
                    .target,
                artifact.target(),
            );
            assert_eq!(
                forge_codegen::plugin_abi::decode_compiled(reply.bytes())
                    .unwrap()
                    .function
                    .code,
                artifact.function("empty").unwrap().code,
            );
            let signature = artifact.signature("empty").unwrap();
            assert_eq!(signature.original_entry_plan.conv, "external-native");
            assert_eq!(signature.target.data_layout(), &layout);
            assert_eq!(signature.target.pointer_bits(), bytes * 8);
        }
    }
}

#[test]
#[cfg(all(feature = "jit", target_arch = "x86_64"))]
fn jit_builder_preserves_target_selection_and_host_reference_remains_independent() {
    for (target, expected) in [
        ("x86_64-pc-windows-msvc", "win64"),
        ("x86_64-unknown-linux-gnu", "sysv64"),
    ] {
        let mut source = Module::new();
        source.set_target_triple(target);
        let native = source.target_triple.as_ref()
            == Some(&forge_isa_runtime::machine::host::HostEnvironment::native_target());
        let session = CompileSession::for_module(x86::TargetMachine::new(), &source)
            .unwrap()
            .with_options(CompileOptions::off());
        let mut jit = forge_codegen::jit::JitLoader::from_context(session.context().clone());
        let signature =
            FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
        jit.add_function("difference", &signature, |b| {
            let (_, args) = b.create_entry_block();
            let value = b.isub(args[0], args[1]);
            b.ret(&[value]);
        })
        .unwrap();
        assert_eq!(
            jit.signature("difference")
                .unwrap()
                .original_entry_plan
                .conv,
            expected
        );
        assert_eq!(
            jit.signature("difference").unwrap().target.triple(),
            source.target_triple.as_ref()
        );
        let bound = jit.bind::<extern "C" fn(i64, i64) -> i64>("difference");
        if native {
            let function = bound.unwrap();
            assert!(function.is_host_compatible());
            // SAFETY: 函数仅计算整数减法，独立宿主 ABI 参照通过且 loader 存活。
            assert_eq!(unsafe { function.call(71, 22) }, 49);
        } else {
            // 不同环境先失去本机执行资格，但仍允许检查目标自己的签名。
            assert!(!bound.unwrap().is_host_compatible());
        }
    }
}

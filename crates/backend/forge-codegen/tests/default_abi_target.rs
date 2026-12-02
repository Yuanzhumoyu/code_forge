//! 默认 ABI 环境由实例提供；与真实目标、宿主能力及目录覆盖分开验证。
#[path = "common/host_machine.rs"]
mod host_machine;

use forge_codegen::{
    CompileContext, CompileInput, CompileOptions, CompileResources, CompileSession, ErasedCompiler,
    FunctionRequest, MachineCompiler, SymbolRef, TargetMachine, plugin_abi, x86,
};
use forge_ir::{
    CallConvId, FuncRef, FunctionBuilder, FunctionSignature, TargetTriple, TypeContext, TypeId,
};
use host_machine::{ExternalMachine, NAME};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const FIRST: &str = "external-first";
const SECOND: &str = "external-second";
const FIRST_TARGET: &str = "tiny8-custom-little-system";
const SECOND_TARGET: &str = "wide257-vendor-big-other";

fn registry() -> forge_abi::AbiRegistry {
    let mut registry = forge_abi::builtin::registry().unwrap();
    for (source, name, target) in [
        ("win64", FIRST, FIRST_TARGET),
        ("sysv64", SECOND, SECOND_TARGET),
    ] {
        let mut rules = registry.rules(source).unwrap().clone();
        rules.name = name.into();
        rules.aliases = if name == FIRST {
            vec!["c".into()]
        } else {
            vec![]
        };
        registry.insert_rules(rules).unwrap();
        let mut binding = registry.binding("x86_64", source).unwrap().clone();
        binding.isa = NAME.into();
        binding.conv = name.into();
        binding.frontend = vec![forge_abi::binding::FrontendAbi {
            frontend: "forge-ir".into(),
            abi: "c".into(),
            targets: vec![target.into()],
        }];
        registry.insert_binding(binding).unwrap();
    }
    registry
}

fn caller(convention: &str) -> forge_ir::Function {
    let mut builder = FunctionBuilder::new(
        "caller",
        TypeContext::new(),
        FunctionSignature::new(&[(TypeId::I64, "value")], &[TypeId::I64])
            .with_calling_convention(CallConvId::named(convention)),
    );
    let (_, args) = builder.create_entry_block();
    let result = builder.call_with_site(
        FuncRef::new(0),
        &[],
        &[TypeId::I64],
        &[],
        forge_ir::CallSite {
            convention: Some(CallConvId::named(convention)),
            ..Default::default()
        },
    );
    let sum = builder.iadd(args[0], result[0]);
    builder.ret(&[sum]);
    builder.finish().unwrap()
}

#[test]
fn instance_default_is_captured_once_and_explicit_input_replaces_it() {
    let queries = Arc::new(AtomicUsize::new(0));
    let machine = Arc::new(
        ExternalMachine::new()
            .without_host()
            .with_default_abi_target(TargetTriple::parse(SECOND_TARGET), queries.clone()),
    );
    assert!(machine.host_abi().is_none());
    let abi = Arc::new(registry());
    let context = CompileContext::new_with_abi(machine, CompileOptions::off(), abi.clone());
    assert_eq!(queries.load(Ordering::SeqCst), 1);
    assert!(context.target_triple().is_none());
    let source = caller("c");
    let base = CompileSession::from_context(Arc::new(context.clone()));
    let artifact = base.compile(&source).unwrap();
    assert!(artifact.function.target.triple().is_none());
    assert!(artifact.signature.target.triple().is_none());
    assert_eq!(artifact.signature.original_entry_plan.conv, SECOND);
    assert_eq!(
        artifact.function.code,
        base.compile(&caller(SECOND)).unwrap().function.code
    );
    assert!(
        artifact
            .function
            .relocations
            .iter()
            .any(|r| r.symbol == SymbolRef::Function(FuncRef::new(0)))
    );

    let mut module = forge_ir::Module::new();
    module.set_target_triple(FIRST_TARGET);
    for scoped in [
        context
            .clone()
            .with_function_target(Some(TargetTriple::parse(FIRST_TARGET)))
            .with_abi_registry(abi.clone()),
        context
            .clone()
            .with_abi_registry(abi)
            .with_function_target(Some(TargetTriple::parse(FIRST_TARGET))),
        context
            .clone()
            .with_module_sigs(module.signature_table().unwrap()),
    ] {
        assert_eq!(
            scoped.abi_registry().resolve_conv(NAME, "c").unwrap(),
            FIRST
        );
        let restored = scoped
            .with_function_target(None)
            .with_options(CompileOptions::off());
        assert_eq!(
            restored.abi_registry().resolve_conv(NAME, "c").unwrap(),
            SECOND
        );
        assert!(restored.target_triple().is_none());
    }
    assert_eq!(queries.load(Ordering::SeqCst), 1);
}

#[test]
fn unknown_default_rejects_alias_fallback_and_exact_custom_binding_wins() {
    let queries = Arc::new(AtomicUsize::new(0));
    let context = CompileContext::new_with_abi(
        Arc::new(
            ExternalMachine::new()
                .without_host()
                .with_default_abi_target(TargetTriple::parse("unmapped-platform"), queries),
        ),
        CompileOptions::off(),
        Arc::new(registry()),
    );
    let source = caller("c");
    let error = CompileSession::from_context(Arc::new(context.clone()))
        .compile(&source)
        .unwrap_err();
    assert!(error.to_string().contains("目标绑定"), "{error}");

    let mut custom = registry();
    let mut rules = custom.rules(SECOND).unwrap().clone();
    rules.name = "c".into();
    custom.insert_rules(rules).unwrap();
    let mut binding = custom.binding(NAME, SECOND).unwrap().clone();
    binding.conv = "c".into();
    binding.frontend.clear();
    custom.insert_binding(binding).unwrap();
    let session =
        CompileSession::from_context(Arc::new(context.with_abi_registry(Arc::new(custom))));
    let artifact = session.compile(&source).unwrap();
    assert_eq!(artifact.signature.original_entry_plan.conv, "c");
    assert_eq!(
        artifact.function.code,
        session.compile(&caller(SECOND)).unwrap().function.code
    );
    let absent = CompileContext::new_with_abi(
        Arc::new(ExternalMachine::new().without_host()),
        CompileOptions::off(),
        Arc::new(registry()),
    );
    assert_eq!(
        absent.abi_registry().resolve_conv(NAME, "c").unwrap(),
        FIRST
    );
}

#[test]
fn distribution_default_agrees_across_direct_erased_and_plugin_compilation() {
    let machine = Arc::new(x86::TargetMachine::new());
    let reference = machine.host_abi();
    let expected = match &reference {
        Some(reference) => {
            assert_eq!(
                machine.default_abi_target(),
                Some(forge_isa_runtime::machine::host::HostEnvironment::native_target())
            );
            reference.convention().to_owned()
        }
        None => forge_abi::builtin::registry()
            .unwrap()
            .resolve_conv("x86_64", "c")
            .unwrap(),
    };
    let abi = Arc::new(forge_abi::builtin::registry().unwrap());
    let options = CompileOptions::off();
    let resources = CompileResources::default();
    let source = caller("c");
    let context = CompileContext::new_with_abi(machine.clone(), options.clone(), abi.clone());
    let session = CompileSession::from_context(Arc::new(context));
    let direct = session.compile(&source).unwrap();
    assert_eq!(direct.signature.original_entry_plan.conv, expected);
    assert_eq!(
        direct.function.code,
        session.compile(&caller(&expected)).unwrap().function.code
    );
    assert!(direct.function.target.triple().is_none());
    let erased = MachineCompiler::new(machine)
        .compile(&FunctionRequest {
            input: CompileInput::Function {
                function: &source,
                target: None,
            },
            options: &options,
            abi: &abi,
            resources: &resources,
        })
        .unwrap();
    assert_eq!(direct.signature, erased.signature);
    assert_eq!(direct.function.code, erased.function.code);
    let frame = plugin_abi::encode_function_request(&source, None, &options, &abi).unwrap();
    let reply = plugin_abi::compile(
        x86::TargetMachine::new(),
        &frame,
        forge_codegen::CancellationToken::new(),
    )
    .unwrap();
    let remote = plugin_abi::decode_compiled(reply.bytes()).unwrap();
    assert_eq!(direct.signature, remote.signature);
    assert_eq!(direct.function.code, remote.function.code);

    #[cfg(feature = "jit")]
    if reference.is_some() {
        let mut jit = forge_codegen::jit::JitLoader::new(x86::TargetMachine::new());
        let signature =
            FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
        jit.add_function("difference", &signature, |builder| {
            let (_, args) = builder.create_entry_block();
            let result = builder.isub(args[0], args[1]);
            builder.ret(&[result]);
        })
        .unwrap();
        let bound = jit
            .bind::<extern "C" fn(i64, i64) -> i64>("difference")
            .unwrap();
        assert!(bound.is_host_compatible());
        // SAFETY: 独立平台参照核对默认 C 边界，函数体只进行本机整数减法。
        assert_eq!(unsafe { bound.call(71, 22) }, 49);
    }
}

//! 独立函数的目标环境与外部符号编号不能因类型擦除或插件传输而丢失。
use forge_codegen::{
    CompileContext, CompileInput, CompileOptions, CompileResources, CompileSession, ErasedCompiler,
    FunctionRequest, MachineCompiler, SymbolRef, TargetMachine, plugin_abi, x86,
};
use forge_ir::{CallConvId, FuncRef, Module, TargetTriple};
use std::sync::Arc;

fn caller(convention: &str) -> forge_ir::Function {
    let mut builder = forge_ir::FunctionBuilder::new(
        "caller",
        forge_ir::TypeContext::new(),
        forge_ir::FunctionSignature::new(
            &[(forge_ir::TypeId::I64, "value")],
            &[forge_ir::TypeId::I64],
        )
        .with_calling_convention(CallConvId::named(convention)),
    );
    let (_, args) = builder.create_entry_block();
    // 外部 0 号函数没有参数，与当前函数签名不同。若包装容器被当作真实模块，
    // 编译器会误把此调用解释为自递归，并错误拒绝它。
    let result = builder.call_with_site(
        FuncRef::new(0),
        &[],
        &[forge_ir::TypeId::I64],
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
fn standalone_environment_selects_entry_and_external_call_abi_through_both_adapters() {
    let source = caller("c");
    let machine = Arc::new(x86::TargetMachine::new());
    let abi = Arc::new(forge_abi::builtin::registry().unwrap());
    let options = CompileOptions::off();
    let resources = CompileResources::default();
    let base = CompileContext::new_with_resources(
        machine.clone(),
        options.clone(),
        abi.clone(),
        resources.clone(),
    );
    let compiler: Box<dyn ErasedCompiler> = Box::new(MachineCompiler::new(machine));
    let mut observed = Vec::new();
    for (triple, expected) in [
        ("x86_64-unknown-linux-gnu", "sysv64"),
        ("x86_64-pc-windows-msvc", "win64"),
        ("x86_64-unknown-linux-gnu", "sysv64"),
    ] {
        let target = TargetTriple::parse(triple);
        let session = CompileSession::from_context(Arc::new(
            base.clone().with_function_target(Some(target.clone())),
        ));
        let forge_codegen::CompiledArtifact {
            function: direct,
            signature,
            ..
        } = session.compile(&source).unwrap();
        assert_eq!(signature.target.triple(), Some(&target));
        assert_eq!(signature.original_entry_plan.conv, expected);
        assert!(session.context().module_sigs().is_none());
        assert!(
            direct
                .relocations
                .iter()
                .any(|r| r.symbol == SymbolRef::Function(FuncRef::new(0)))
        );

        // 显式入口和调用点使用相同约定；检查机器码，不能仅查看入口计划。
        let expected_code = session.compile(&caller(expected)).unwrap().function.code;
        assert_eq!(direct.code, expected_code);
        observed.push(direct.code.clone());
        let erased = compiler
            .compile(&FunctionRequest {
                input: CompileInput::Function {
                    function: &source,
                    target: Some(&target),
                },
                options: &options,
                abi: &abi,
                resources: &resources,
            })
            .unwrap();
        assert_eq!(erased.function.code, expected_code);
        assert_eq!(erased.function.target, signature.target);
        assert_eq!(erased.signature, signature);
        assert!(Arc::ptr_eq(&direct.target, &signature.target));

        let frame =
            plugin_abi::encode_function_request(&source, Some(&target), &options, &abi).unwrap();
        let decoded = plugin_abi::decode_request(&frame).unwrap();
        assert!(!decoded.module_signatures);
        assert_eq!(decoded.module.target_triple.as_ref(), Some(&target));
        // 直接调用插件服务端验证实际消费环境，不只比较编码器与解码器的字段。
        let reply = plugin_abi::compile(
            x86::TargetMachine::new(),
            &frame,
            forge_codegen::CancellationToken::new(),
        )
        .unwrap();
        let remote = plugin_abi::decode_compiled(reply.bytes()).unwrap();
        assert_eq!(remote.function.code, expected_code);
        assert_eq!(remote.function.target, direct.target);
        assert_eq!(remote.signature, signature);
        assert_eq!(remote.function.relocations.len(), direct.relocations.len());
        assert!(
            remote
                .function
                .relocations
                .iter()
                .any(|r| r.symbol == SymbolRef::Function(FuncRef::new(0)))
        );
    }
    assert!(base.target_triple().is_none());
    assert!(base.module_sigs().is_none());
    assert_ne!(observed[0], observed[1], "夹具必须实际区分两套调用边界");
    assert_eq!(observed[0], observed[2]);
}

#[test]
fn standalone_unknown_environment_cannot_fall_back_to_default_alias() {
    let source = caller("c");
    let target = TargetTriple::parse("external-vendor-unmapped-system-abi");
    let abi = forge_abi::builtin::registry().unwrap();
    let options = CompileOptions::off();
    let resources = CompileResources::default();
    let compiler = MachineCompiler::new(Arc::new(x86::TargetMachine::new()));
    let error = compiler
        .compile(&FunctionRequest {
            input: CompileInput::Function {
                function: &source,
                target: Some(&target),
            },
            options: &options,
            abi: &abi,
            resources: &resources,
        })
        .unwrap_err();
    assert!(error.to_string().contains("目标绑定"), "{error}");
    let frame =
        plugin_abi::encode_function_request(&source, Some(&target), &options, &abi).unwrap();
    let error = plugin_abi::compile(
        x86::TargetMachine::new(),
        &frame,
        forge_codegen::CancellationToken::new(),
    )
    .unwrap_err();
    assert!(error.contains("目标绑定"), "{error}");
}

#[test]
fn changing_input_context_replaces_environment_and_symbol_scope_together() {
    let source = caller("c");
    let mut module = Module::new();
    module.types = source.types.clone();
    module.set_target_triple("x86_64-pc-windows-msvc");
    module.add_function(source.clone());
    let target = TargetTriple::parse("x86_64-unknown-linux-gnu");
    let abi = Arc::new(forge_abi::builtin::registry().unwrap());
    let context = CompileContext::new_with_abi(
        Arc::new(x86::TargetMachine::new()),
        CompileOptions::off(),
        abi.clone(),
    )
    .with_module_sigs(module.signature_table().unwrap());
    // 真实模块中 0 号就是自身，应拒绝不匹配签名。独立模式必须清除此作用域。
    assert!(
        CompileSession::from_context(Arc::new(context.clone()))
            .compile(&source)
            .is_err()
    );
    for context in [
        context
            .clone()
            .with_function_target(Some(target.clone()))
            .with_abi_registry(abi.clone()),
        context
            .clone()
            .with_abi_registry(abi.clone())
            .with_function_target(Some(target.clone())),
    ] {
        assert!(context.module_sigs().is_none());
        assert_eq!(context.target_triple(), Some(&target));
        let session = CompileSession::from_context(Arc::new(context.clone()));
        assert_eq!(
            session
                .compile(&source)
                .unwrap()
                .signature
                .original_entry_plan
                .conv,
            "sysv64"
        );
        let unscoped = context.clone().with_function_target(None);
        assert!(unscoped.target_triple().is_none());
        assert!(unscoped.module_sigs().is_none());
        assert_eq!(
            unscoped.abi_registry().resolve_conv("x86_64", "c").unwrap(),
            context
                .machine()
                .default_abi_target()
                .map_or_else(
                    || abi.resolve_conv("x86_64", "c"),
                    |target| abi.resolve_frontend("x86_64", &target.to_string(), "forge-ir", "c"),
                )
                .unwrap()
        );
        let rebound = context.with_module_sigs(module.signature_table().unwrap());
        assert_eq!(rebound.target_triple(), module.target_triple.as_ref());
        assert!(rebound.module_sigs().is_some());
    }
    assert_eq!(context.target_triple(), module.target_triple.as_ref());
    assert!(context.module_sigs().is_some());
}

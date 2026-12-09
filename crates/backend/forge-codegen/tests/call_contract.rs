//! 编译前校验实际调用，不允许声明正确但实参／返回／固定边界不同。
use forge_codegen::{CompileOptions, CompileSession, x86};

fn compile(source: &str) -> Result<forge_codegen::CompiledModule, forge_codegen::CompileError> {
    CompileSession::new(x86::TargetMachine::new())
        .with_options(CompileOptions::off())
        .compile_module(&forge_ir_llvm_parser::parse_module(source).unwrap())
}

#[test]
fn direct_calls_reject_incompatible_source_contracts_before_lowering() {
    for source in [
        "declare i32 @f(i32) define i32 @g() { entry: %v = call i32 @f() ret i32 %v }",
        "declare i32 @f(i32) define i32 @g() { entry: %v = call i32 @f(float 1.0) ret i32 %v }",
        "declare i32 @f() define float @g() { entry: %v = call float @f() ret float %v }",
        "declare void @f(i8 signext) define void @g() { entry: call void @f(i8 zeroext 3) ret void }",
        "declare signext i8 @f() define i8 @g() { entry: %v = call zeroext i8 @f() ret i8 %v }",
        "declare void @f(ptr byval(i32)) define void @g(ptr %p) { entry: call void @f(ptr %p) ret void }",
        "declare void @f(i32, ...) define void @g() { entry: call void (i32) @f(i32 4) ret void }",
        "declare void @f(i32) define void @g() { entry: call fastcc void @f(i32 4) ret void }",
    ] {
        let module = forge_ir_llvm_parser::parse_module(source).unwrap();
        for error in [
            compile(source)
                .err()
                .expect("inconsistent module call accepted"),
            CompileSession::for_module(x86::TargetMachine::new(), &module)
                .unwrap()
                .compile(module.get_function(forge_ir::FuncRef::new(1)))
                .expect_err("standalone call bypassed declarations"),
        ] {
            assert!(
                error.to_string().contains("call contract"),
                "{source}: {error}"
            );
        }
    }
}

#[test]
fn explicit_indirect_function_type_is_checked_without_module_declarations() {
    for source in [
        "define void @f(ptr %fp) { entry: call void (i32) %fp(i64 3) ret void }",
        "define void @f(ptr %fp) { entry: call void (i32, ...) %fp() ret void }",
    ] {
        let module = forge_ir_llvm_parser::parse_module(source).unwrap();
        let err = CompileSession::new(x86::TargetMachine::new())
            .with_options(CompileOptions::off())
            .compile(module.get_function(forge_ir::FuncRef::new(0)))
            .unwrap_err();
        assert!(err.to_string().contains("call contract"), "{err}");
    }
}

#[test]
fn matching_attributes_and_variadic_prefix_compile() {
    compile("declare signext i8 @f(i8 zeroext) define i8 @g() { entry: %v = call signext i8 @f(i8 zeroext 3) ret i8 %v }").unwrap();
    compile("declare void @f(i32, ...) define void @g() { entry: call void (i32, ...) @f(i32 4, i64 9) ret void }").unwrap();
}

#[test]
fn arbitrary_call_convention_is_resolved_from_the_request_registry() {
    use std::sync::Arc;
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut rules = registry.rules("win64").unwrap().clone();
    rules.name = "custom_call_abi".into();
    rules.aliases.clear();
    registry.insert_rules(rules).unwrap();
    let mut binding = registry.binding("x86_64", "win64").unwrap().clone();
    binding.conv = "custom_call_abi".into();
    registry.insert_binding(binding).unwrap();
    let context = forge_codegen::CompileContext::new(
        Arc::new(x86::TargetMachine::new()),
        CompileOptions::off(),
    )
    .with_abi_registry(Arc::new(registry));
    let source = "declare custom_call_abi i32 @f(i32) define sysv64 i32 @g() { entry: %v = call custom_call_abi i32 @f(i32 42) ret i32 %v }";
    CompileSession::from_context(Arc::new(context))
        .compile_module(&forge_ir_llvm_parser::parse_module(source).unwrap())
        .unwrap();
}

#[test]
fn captured_declarations_are_immutable_and_missing_signatures_are_errors() {
    let mut module = forge_ir_llvm_parser::parse_module(
        "declare i32 @f(i32) define i32 @g() { entry: %v = call i32 @f(i32 7) ret i32 %v }",
    )
    .unwrap();
    let session = CompileSession::for_module(x86::TargetMachine::new(), &module).unwrap();
    let declaration = module.get_function_mut(forge_ir::FuncRef::new(0));
    declaration.param_attrs = vec![forge_ir::ParamAttributes {
        signext: true,
        ..Default::default()
    }];
    session
        .compile(module.get_function(forge_ir::FuncRef::new(1)))
        .unwrap();
    assert!(
        CompileSession::for_module(x86::TargetMachine::new(), &module)
            .unwrap()
            .compile(module.get_function(forge_ir::FuncRef::new(1)))
            .is_err()
    );
    module.get_function_mut(forge_ir::FuncRef::new(0)).signature = forge_ir::SigRef::new(u32::MAX);
    assert!(module.signature_table().is_err());
}

#[cfg(feature = "jit")]
#[test]
fn jit_add_function_checks_calls_before_installing() {
    use forge_ir::{FuncRef, FunctionSignature, TypeId};
    let mut jit = forge_codegen::jit::JitLoader::new(x86::TargetMachine::new());
    let signature = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
    jit.add_function("identity", &signature, |b| {
        let (_, args) = b.create_entry_block();
        b.ret(&[args[0]]);
    })
    .unwrap();
    let error = jit
        .add_function("bad", &FunctionSignature::void(), |b| {
            b.create_entry_block();
            b.call(FuncRef::new(0), &[], &[]);
            b.ret(&[]);
        })
        .unwrap_err();
    assert!(error.to_string().contains("call contract"), "{error}");
    assert!(jit.get_ptr("bad").is_none());
    jit.add_function("bad", &FunctionSignature::void(), |b| {
        b.create_entry_block();
        let value = b.const_int(42, TypeId::I32);
        b.call(FuncRef::new(0), &[value], &[TypeId::I32]);
        b.ret(&[]);
    })
    .unwrap();
}

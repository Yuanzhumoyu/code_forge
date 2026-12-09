//! 外部后端的 CPU 能力契约：请求、产物和装载器使用不同实例，不能相互授予能力。
#![cfg(all(feature = "jit", target_arch = "x86_64"))]

#[path = "common/host_machine.rs"]
mod host_machine;

use forge_codegen::jit::JitLoader;
use forge_codegen::{
    CompileContext, CompileOptions, CompileSession, CompiledModule, TargetFeatures,
};
use forge_ir::CallConvId;
use host_machine::{CONVENTION, ExternalMachine, abi_registry};
use std::sync::Arc;

fn features(names: &[&str]) -> TargetFeatures {
    TargetFeatures::from_names(names.iter().copied()).unwrap()
}

fn context(machine: ExternalMachine, required: &[&str]) -> Arc<CompileContext<ExternalMachine>> {
    Arc::new(
        CompileContext::new(
            Arc::new(machine),
            CompileOptions::off().with_target_features(features(required)),
        )
        .with_abi_registry(Arc::new(abi_registry())),
    )
}

fn compile(source: &str, required: &[&str]) -> CompiledModule {
    let mut module = forge_ir_llvm_parser::parse_module(source).unwrap();
    for function in module.iter_functions_mut() {
        function.calling_convention = CallConvId::named(CONVENTION);
    }
    CompileSession::from_context(context(ExternalMachine::new().without_host(), required))
        .compile_module(&module)
        .unwrap()
}

#[test]
fn artifact_requirements_survive_transfer_and_loader_options_cannot_authorize_them() {
    let source = "define i32 @answer() { entry: ret i32 42 }";
    let required = ["external.ext16", "external.data24"];
    let artifact = compile(source, &required);
    assert_eq!(
        *artifact.signature("answer").unwrap().target.features(),
        features(&required)
    );
    // 编译允许这些扩展不代表 CPU 支持；同名机器的独立参照仍为空集。
    let mut denied = JitLoader::from_context(context(ExternalMachine::new(), &required));
    let error = denied.install(artifact).unwrap_err().to_string();
    assert!(error.contains("answer"), "{error}");
    assert!(error.contains("external.data24, external.ext16"), "{error}");
    assert!(denied.get_ptr("answer").is_none());

    let mut allowed = JitLoader::from_context(context(
        ExternalMachine::new().with_features(features(&required)),
        &[],
    ));
    allowed.install(compile(source, &required)).unwrap();
    let typed = allowed.bind::<extern "C" fn() -> i32>("answer").unwrap();
    assert!(typed.is_host_compatible());
    // SAFETY: 实际代码仅返回 i32 常量；虚构扩展只验证集合协议，不发射未知指令。
    assert_eq!(unsafe { typed.call() }, 42);
    let raw = unsafe { allowed.bind_raw::<extern "C" fn() -> i32>("answer") }.unwrap();
    assert!(raw.is_host_compatible());

    let mut inspect = JitLoader::from_context(context(ExternalMachine::new().without_host(), &[]));
    inspect.install(compile(source, &required)).unwrap();
    assert!(
        !inspect
            .bind::<extern "C" fn() -> i32>("answer")
            .unwrap()
            .is_host_compatible()
    );
    let raw = unsafe { inspect.bind_raw::<extern "C" fn() -> i32>("answer") }.unwrap();
    assert!(!raw.is_host_compatible());
}

#[test]
fn linked_functions_may_use_different_features_with_the_same_call_contract() {
    let caller = "declare i32 @callee()
define i32 @entry() { entry: %v = call i32 @callee() ret i32 %v }";
    let callee = "define i32 @callee() { entry: ret i32 23 }";
    for available in [false, true] {
        let machine = if available {
            ExternalMachine::new().with_features(features(&["external.ext16"]))
        } else {
            ExternalMachine::new()
        };
        let mut jit = JitLoader::from_context(context(machine, &[]));
        let mut link = jit.link_session();
        link.add(compile(caller, &[])).unwrap();
        link.add(compile(callee, &["external.ext16"])).unwrap();
        let result = link.finish();
        if available {
            result.unwrap();
            let entry = jit.bind::<extern "C" fn() -> i32>("entry").unwrap();
            // SAFETY: 两个函数均使用已验证的本机 C ABI，只调用保活的常量返回函数。
            assert_eq!(unsafe { entry.call() }, 23);
        } else {
            assert!(result.unwrap_err().to_string().contains("callee"));
            assert!(jit.get_ptr("entry").is_none());
            assert!(jit.get_ptr("callee").is_none());
        }
    }
}

#[test]
fn private_function_requirements_reject_transaction_without_changing_published_code() {
    let mut jit = JitLoader::from_context(context(ExternalMachine::new(), &[]));
    jit.install(compile("define i32 @old() { entry: ret i32 7 }", &[]))
        .unwrap();
    let old = jit.get_ptr("old").unwrap();
    let mut link = jit.link_session();
    let good = link
        .add(compile("define i32 @new() { entry: ret i32 9 }", &[]))
        .unwrap();
    link.add(compile(
        "define private i32 @hidden() { entry: ret i32 11 }",
        &["private.ext8"],
    ))
    .unwrap();
    assert!(link.finish().unwrap_err().to_string().contains("hidden"));
    assert!(jit.module(good).is_none());
    assert!(jit.get_ptr("new").is_none());
    assert_eq!(jit.get_ptr("old"), Some(old));
    let old = jit.bind::<extern "C" fn() -> i32>("old").unwrap();
    // SAFETY: 已发布的常量返回代码未改变，所属装载器仍存活。
    assert_eq!(unsafe { old.call() }, 7);
}

#[test]
fn shipped_backend_uses_its_probe_and_unknown_features_are_not_assumed() {
    use forge_codegen::TargetMachine;
    let machine = forge_codegen::x86::TargetMachine::new();
    let host = machine.host_abi().unwrap();
    assert_eq!(
        host.supports_features(&features(&["avx2"])),
        std::is_x86_feature_detected!("avx2")
    );
    assert!(!host.supports_features(&features(&["unknown.extension"])));
}

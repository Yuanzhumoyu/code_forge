//! 物理 ABI 相同也不能把任意目标环境当成本机；环境能力由后端实例独立提供。
#![cfg(all(feature = "jit", target_arch = "x86_64"))]
#[path = "common/host_machine.rs"]
mod host_machine;
use forge_codegen::{
    CompileContext, CompileOptions, CompileSession, TargetFeatures, jit::JitLoader,
};
use forge_ir::{CallConvId, TargetTriple};
use forge_isa_runtime::machine::host::HostEnvironment;
use host_machine::{CONVENTION, ExternalMachine};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn loader(machine: ExternalMachine) -> JitLoader<ExternalMachine> {
    JitLoader::from_context(Arc::new(CompileContext::new_with_abi(
        Arc::new(machine),
        CompileOptions::off(),
        Arc::new(host_machine::abi_registry()),
    )))
}

fn compiled(target: Option<&TargetTriple>, features: &[&str]) -> forge_codegen::CompiledModule {
    let mut module =
        forge_ir_llvm_parser::parse_module("define i32 @answer() { entry: ret i32 42 }").unwrap();
    module.target_triple = target.cloned();
    for function in module.iter_functions_mut() {
        function.calling_convention = CallConvId::named(CONVENTION);
    }
    let context = CompileContext::new_with_abi(
        Arc::new(ExternalMachine::new()),
        CompileOptions::off()
            .with_target_features(TargetFeatures::from_names(features.iter().copied()).unwrap()),
        Arc::new(host_machine::abi_registry()),
    );
    CompileSession::from_context(Arc::new(context))
        .compile_module(&module)
        .unwrap()
}

#[test]
fn explicit_foreign_components_are_inspectable_but_never_host_callable() {
    let native = HostEnvironment::native_target();
    let mut foreign = Vec::new();
    for component in 0..4 {
        let mut target = native.clone();
        let field = match component {
            0 => &mut target.arch,
            1 => &mut target.vendor,
            2 => &mut target.os,
            _ => &mut target.environment,
        };
        *field = "unrelated-custom-environment".into();
        foreign.push(target);
    }
    for target in std::iter::once(None)
        .chain(std::iter::once(Some(&native)))
        .chain(foreign.iter().map(Some))
    {
        let mut loader = loader(ExternalMachine::new());
        loader.install(compiled(target, &[])).unwrap();
        let expected = target.is_none_or(|t| *t == native);
        let typed = loader.bind::<extern "C" fn() -> i32>("answer").unwrap();
        assert_eq!(typed.is_host_compatible(), expected);
        // SAFETY: 仅创建借用地址的句柄；不导出指针，也不执行不匹配目标。
        let raw = unsafe { loader.bind_raw::<extern "C" fn() -> i32>("answer") }.unwrap();
        assert_eq!(raw.is_host_compatible(), expected);
        if expected {
            // SAFETY: 独立平台 ABI 已验证；无参常量函数没有外部地址或内存访问。
            assert_eq!(unsafe { typed.call() }, 42);
        }
    }
}

#[test]
fn same_named_backend_instances_keep_independent_environment_capabilities() {
    let alias = TargetTriple::parse("application-private-platform-abi-revision");
    let hits = Arc::new(AtomicUsize::new(0));
    let calls = hits.clone();
    let accepted = alias.clone();
    let policy = HostEnvironment::new(move |target| {
        calls.fetch_add(1, Ordering::SeqCst);
        target == Some(&accepted)
    });
    // 声明为同一测试编码的别名，代码、布局和物理计划仍由原来各层验证。
    let mut allowed = loader(ExternalMachine::new().with_environment(policy));
    let mut denied = loader(ExternalMachine::new());
    allowed.install(compiled(Some(&alias), &[])).unwrap();
    denied.install(compiled(Some(&alias), &[])).unwrap();
    let bound = allowed.bind::<extern "C" fn() -> i32>("answer").unwrap();
    assert!(bound.is_host_compatible());
    // SAFETY: 测试后端明确承认别名，其实现仍是已验证的本机无参常量函数。
    assert_eq!(unsafe { bound.call() }, 42);
    assert!(
        !denied
            .bind::<extern "C" fn() -> i32>("answer")
            .unwrap()
            .is_host_compatible()
    );
    assert!(hits.load(Ordering::SeqCst) >= 2);
    // 同一个策略也可以明确拒绝没有环境的请求，None 不是公共层的万能通行证。
    let accepted = alias;
    let mut explicit_only = loader(
        ExternalMachine::new().with_environment(HostEnvironment::new(move |target| {
            target == Some(&accepted)
        })),
    );
    explicit_only.install(compiled(None, &[])).unwrap();
    assert!(
        !explicit_only
            .bind::<extern "C" fn() -> i32>("answer")
            .unwrap()
            .is_host_compatible()
    );
}

#[test]
fn foreign_environment_is_not_subject_to_host_feature_admission() {
    let target = TargetTriple::parse("application-private-platform-abi-revision");
    let mut foreign_loader = loader(ExternalMachine::new());
    foreign_loader
        .install(compiled(Some(&target), &["foreign.extension"]))
        .unwrap();
    assert!(
        !foreign_loader
            .bind::<extern "C" fn() -> i32>("answer")
            .unwrap()
            .is_host_compatible()
    );
    // 一旦后端承认此环境，整个事务必须继续核对扩展，不能只在入口绑定时检查。
    let accepted = target.clone();
    let mut native_alias = loader(
        ExternalMachine::new().with_environment(HostEnvironment::new(move |target| {
            target == Some(&accepted)
        })),
    );
    let error = native_alias
        .install(compiled(Some(&target), &["foreign.extension"]))
        .unwrap_err();
    assert!(error.to_string().contains("unavailable host features"));
    assert!(native_alias.get_ptr("answer").is_none());
    native_alias.install(compiled(Some(&target), &[])).unwrap();
}

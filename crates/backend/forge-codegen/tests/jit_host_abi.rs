//! Rust extern C 调用者独立验证参数位置；源码 IR 显式声明平台 ABI。
#![cfg(all(feature = "jit", target_arch = "x86_64"))]
use forge_codegen::jit::{JitBindError, JitLoader};
use forge_ir::{CallConvId, FunctionSignature, TypeId};
#[path = "common/host_machine.rs"]
mod host_machine;

#[test]
fn explicit_host_convention_executes_and_foreign_convention_is_rejected() {
    let host = if cfg!(target_os = "windows") {
        "win64"
    } else {
        "sysv64"
    };
    let foreign = if host == "win64" { "sysv64" } else { "win64" };
    for conv in [host, foreign] {
        let mut jit = JitLoader::new(forge_codegen::x86::TargetMachine::new());
        let signature =
            FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64])
                .with_calling_convention(CallConvId::named(conv));
        jit.add_function("difference", &signature, |b| {
            let (_, p) = b.create_entry_block();
            let value = b.isub(p[0], p[1]);
            b.ret(&[value]);
        })
        .unwrap();
        jit.bind_source::<extern "C" fn(i64, i64) -> i64>("difference")
            .unwrap();
        let bound = jit.bind::<extern "C" fn(i64, i64) -> i64>("difference");
        if conv == host {
            let function = bound.unwrap();
            assert!(function.is_host_compatible());
            // SAFETY: 只计算两整数之差，独立宿主 ABI 校验通过，装载器在调用期存活。
            assert_eq!(unsafe { function.call(71, 22) }, 49);
        } else {
            assert!(matches!(bound, Err(JitBindError::HostAbiMismatch { .. })));
        }
        let mut variadic = signature;
        variadic.variadic = true;
        jit.add_function("prefix", &variadic, |b| {
            let (_, p) = b.create_entry_block();
            b.ret(&[p[0]]);
        })
        .unwrap();
        let bound = jit.bind_variadic::<unsafe extern "C" fn(i64, i64, ...) -> i64>("prefix");
        if conv == host {
            assert!(bound.unwrap().is_host_compatible());
        } else {
            assert!(matches!(bound, Err(JitBindError::HostAbiMismatch { .. })));
        }
    }
}

#[test]
fn external_backend_supplies_reference_without_registration() {
    use forge_codegen::{CompileContext, CompileOptions};
    use host_machine::{CONVENTION, ExternalMachine, NAME, abi_registry};
    use std::sync::Arc;

    let context = Arc::new(
        CompileContext::new(Arc::new(ExternalMachine::new()), CompileOptions::off())
            .with_abi_registry(Arc::new(abi_registry())),
    );
    let mut inspection_only = JitLoader::from_context(Arc::new(
        CompileContext::new(
            Arc::new(ExternalMachine::new().without_host()),
            CompileOptions::off(),
        )
        .with_abi_registry(Arc::new(abi_registry())),
    ));
    let mut native = JitLoader::from_context(context);
    let mut changed = abi_registry();
    let mut binding = changed.binding(NAME, CONVENTION).unwrap().clone();
    binding.pools.get_mut("int").unwrap().swap(0, 1);
    changed.insert_binding(binding).unwrap();
    let mut mismatched = JitLoader::from_context(Arc::new(
        CompileContext::new(Arc::new(ExternalMachine::new()), CompileOptions::off())
            .with_abi_registry(Arc::new(changed)),
    ));

    for jit in [&mut inspection_only, &mut native, &mut mismatched] {
        let signature =
            FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64])
                .with_calling_convention(CallConvId::named(CONVENTION));
        jit.add_function("difference", &signature, |b| {
            let (_, p) = b.create_entry_block();
            let value = b.isub(p[0], p[1]);
            b.ret(&[value]);
        })
        .unwrap();
    }
    let function = inspection_only
        .bind::<extern "C" fn(i64, i64) -> i64>("difference")
        .unwrap();
    assert!(
        !function.is_host_compatible(),
        "同名后端的其他实例不能授予此 loader 执行能力"
    );
    let function = native
        .bind::<extern "C" fn(i64, i64) -> i64>("difference")
        .unwrap();
    assert!(function.is_host_compatible());
    // SAFETY: 本测试后端生成本机整数减法；独立参照验证了 extern C 调用布局。
    assert_eq!(unsafe { function.call(71, 22) }, 49);
    assert!(matches!(
        mismatched.bind::<extern "C" fn(i64, i64) -> i64>("difference"),
        Err(JitBindError::HostAbiMismatch { .. })
    ));
}

#[test]
fn external_host_reference_rejects_same_layout_with_another_revision() {
    use forge_codegen::{CompileContext, CompileOptions};
    use host_machine::{CONVENTION, ExternalMachine, abi_registry};
    use std::sync::Arc;
    let reference = abi_registry().rules(CONVENTION).unwrap().revision.clone();
    for revision in [
        None,
        Some(forge_abi::AbiRevision::new("external-next").unwrap()),
        reference.clone(),
    ] {
        let mut registry = abi_registry();
        let mut rules = registry.rules(CONVENTION).unwrap().clone();
        rules.revision = revision.clone();
        registry.insert_rules(rules).unwrap();
        let context = Arc::new(
            CompileContext::new(Arc::new(ExternalMachine::new()), CompileOptions::off())
                .with_abi_registry(Arc::new(registry)),
        );
        let mut jit = JitLoader::from_context(context);
        let signature = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64])
            .with_calling_convention(CallConvId::named(CONVENTION));
        jit.add_function("identity", &signature, |b| {
            let (_, p) = b.create_entry_block();
            b.ret(&[p[0]]);
        })
        .unwrap();
        // 目标内部签名可检查；宿主参照独立产生，不能被请求自报修订替换。
        jit.bind_source::<extern "C" fn(i64) -> i64>("identity")
            .unwrap();
        let bound = jit.bind::<extern "C" fn(i64) -> i64>("identity");
        if revision == reference {
            let bound = bound.unwrap();
            // SAFETY: 相同独立 ABI 参照下的本机整数恒等函数，loader 在调用期存活。
            assert_eq!(unsafe { bound.call(73) }, 73);
        } else {
            assert!(matches!(
                bound,
                Err(JitBindError::HostAbiRevisionMismatch { .. })
            ));
        }
    }
}

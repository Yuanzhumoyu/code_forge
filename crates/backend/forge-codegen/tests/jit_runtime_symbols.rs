//! 运行时名字属于编译实例，不进入装载器的普通外部符号目录。
#![cfg(feature = "jit")]
#[path = "common/host_machine.rs"]
mod host_machine;

use forge_codegen::{
    CompileContext, CompileOptions, CompileSession, CompiledModule, SymbolRef, jit::JitLoader,
};
use forge_isa_runtime::machine::runtime_symbols::RuntimeSymbols;
use host_machine::ExternalMachine;
use std::sync::Arc;

fn symbols(value: &Arc<i64>) -> Arc<RuntimeSymbols> {
    Arc::new(
        RuntimeSymbols::new(
            [("runtime_data".into(), Arc::as_ptr(value) as usize)],
            value.clone(),
        )
        .unwrap(),
    )
}

fn compile(name: &str, runtime: Option<&Arc<RuntimeSymbols>>, reference: bool) -> CompiledModule {
    let machine = match runtime {
        Some(runtime) => ExternalMachine::new().with_runtime(runtime),
        None => ExternalMachine::new(),
    };
    let context = Arc::new(
        CompileContext::new(Arc::new(machine), CompileOptions::off())
            .with_abi_registry(Arc::new(host_machine::abi_registry())),
    );
    let text = if reference {
        format!(
            "@runtime_data = external global i64 define i64 @{name}() {{ entry: %v = load i64, ptr @runtime_data ret i64 %v }}"
        )
    } else {
        format!("define void @{name}() {{ entry: ret void }}")
    };
    let mut source = forge_ir_llvm_parser::parse_module(&text).unwrap();
    for function in source.iter_functions_mut() {
        function.calling_convention = forge_ir::CallConvId::named(host_machine::CONVENTION);
    }
    let compiled = CompileSession::from_context(context)
        .compile_module(&source)
        .unwrap();
    let mut unit = compiled.into_parts().functions.pop().unwrap();
    // 模拟后端插入的运行时引用，不把源模块的 Global 编号当作运行时身份。
    // 生产栈探测生成器有独立测试验证它直接发射 Runtime。
    for relocation in &mut unit.artifact.function.relocations {
        if matches!(relocation.symbol, SymbolRef::Global(_)) {
            relocation.symbol = SymbolRef::Runtime("runtime_data".into());
        }
    }
    CompiledModule::single(unit)
}

#[test]
fn artifact_keeps_compile_instance_resources_without_a_runtime_aware_loader() {
    let value = Arc::new(53);
    let weak = Arc::downgrade(&value);
    let runtime = symbols(&value);
    let compiled = compile("empty", Some(&runtime), false);
    drop(value);
    drop(runtime);
    assert!(weak.upgrade().is_some());
    let mut jit = JitLoader::new(ExternalMachine::new().without_host());
    jit.install(compiled).unwrap();
    assert_eq!(jit.lookup_symbol("runtime_data"), None);
    assert!(weak.upgrade().is_some(), "无重定位代码仍保留资源");
    drop(jit);
    assert!(weak.upgrade().is_none());
}

#[cfg(target_arch = "x86_64")]
#[test]
fn generated_stack_probe_executes_without_runtime_symbols() {
    use forge_codegen::x86;
    let mut jit = JitLoader::from_context(Arc::new(CompileContext::new(
        Arc::new(x86::TargetMachine::new()),
        CompileOptions::off(),
    )));
    // 无效平台入口不会参与内联探测，编译产物无需本机辅助函数目录。
    jit.register_external("__chkstk", 1).unwrap();
    jit.add_function(
        "large_frame",
        &forge_ir::FunctionSignature::new(&[], &[forge_ir::TypeId::I32]),
        |b| {
            b.create_entry_block();
            let slot = b.alloca(forge_ir::TypeId::I8, 16384);
            let value = b.constant(7i8);
            b.store(value, slot);
            let byte = b.load(slot, forge_ir::TypeId::I8);
            let result = b.uextend(byte, forge_ir::TypeId::I32);
            b.ret(&[result]);
        },
    )
    .unwrap();
    assert!(
        jit.function("large_frame")
            .unwrap()
            .relocations
            .iter()
            .all(|r| !matches!(&r.symbol, SymbolRef::Runtime(_)))
    );
    let function = jit.bind::<extern "C" fn() -> i32>("large_frame").unwrap();
    // 安全性：本机后端与 ABI 匹配；函数只读写自己分配的栈对象。
    assert_eq!(unsafe { function.call() }, 7);
}

#[test]
fn missing_artifact_capability_cannot_fall_back_to_loader_or_user_symbols() {
    let value = Arc::new(99);
    let runtime = symbols(&value);
    let mut jit = JitLoader::new(ExternalMachine::new().with_runtime(&runtime));
    jit.register_external("runtime_data", Arc::as_ptr(&value) as usize as u64)
        .unwrap();
    jit.set_symbol_resolver(|_| panic!("runtime must not call external resolver"));
    let error = jit.install(compile("missing", None, true)).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("runtime capability was not delivered"),
        "{error}"
    );
    assert!(jit.get_ptr("missing").is_none());
}

#[cfg(target_arch = "x86_64")]
#[test]
fn same_name_instances_and_user_symbols_execute_in_separate_namespaces() {
    let ordinary = Arc::new(99);
    let loader_runtime = symbols(&ordinary);
    let mut jit = JitLoader::from_context(Arc::new(
        CompileContext::new(
            Arc::new(ExternalMachine::new().with_runtime(&loader_runtime)),
            CompileOptions::off(),
        )
        .with_abi_registry(Arc::new(host_machine::abi_registry())),
    ));
    jit.register_external("runtime_data", Arc::as_ptr(&ordinary) as usize as u64)
        .unwrap();
    let mut lifetimes = vec![];
    let mut transaction = jit.link_session();
    for (name, value) in [("first", 17), ("second", 39)] {
        let value = Arc::new(value);
        lifetimes.push(Arc::downgrade(&value));
        let runtime = symbols(&value);
        transaction
            .add(compile(name, Some(&runtime), true))
            .unwrap();
    }
    transaction.finish().unwrap();
    for (name, expected) in [("first", 17), ("second", 39)] {
        let function = jit.bind::<extern "C" fn() -> i64>(name).unwrap();
        // SAFETY: 本机 ABI 已校验，每个函数只读取自身产物保活的 i64。
        assert_eq!(unsafe { function.call() }, expected);
    }
    let mut ordinary_unit = compile("ordinary", None, true)
        .into_parts()
        .functions
        .pop()
        .unwrap();
    for reloc in &mut ordinary_unit.artifact.function.relocations {
        if let SymbolRef::Runtime(name) = &reloc.symbol {
            reloc.symbol = SymbolRef::Named(name.clone());
        }
    }
    jit.install(CompiledModule::single(ordinary_unit)).unwrap();
    // SAFETY: 普通外部引用由本测试显式注册，ordinary 的 Arc 存活到调用之后。
    assert_eq!(
        unsafe {
            jit.bind::<extern "C" fn() -> i64>("ordinary")
                .unwrap()
                .call()
        },
        99
    );
    assert!(lifetimes.iter().all(|weak| weak.upgrade().is_some()));
    drop(jit);
    assert!(lifetimes.iter().all(|weak| weak.upgrade().is_none()));
}

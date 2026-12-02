//! 编译结果句柄交付运行时地址，并在产物／可执行模块存活时保活真实存储。
use super::*;
use forge_codegen::{RuntimeResolver, SymbolRef};

pub(super) struct OwnedValue(pub i64);

#[test]
fn failed_runtime_resolution_rolls_back_module_and_reclaims_result() {
    let _serial = SERIAL.lock().unwrap();
    let resources = resources();
    MODE.store(15, Ordering::SeqCst);
    let mut artifact = compile(&resources).unwrap();
    artifact.function.code = vec![0; 3];
    artifact.function.code_size = 3;
    artifact.function.relocations = vec![forge_codegen::Relocation {
        offset: 0,
        kind: forge_codegen::RelocKind::absolute(3),
        endian: forge_codegen::ir::Endianness::Big,
        reloc: "".into(),
        symbol: SymbolRef::Runtime("unknown".into()),
        addend: 0,
    }];
    let mut jit = forge_codegen::jit::JitLoader::new(forge_codegen::x86::TargetMachine::new());
    // 同名普通符号存在也不能挽救缺失的实例依赖。
    jit.register_external("unknown", 0x1234).unwrap();
    let mut link = jit.link_session();
    let id = link
        .add(forge_codegen::CompiledModule::single(
            forge_codegen::CompiledUnit {
                id: forge_codegen::ir::FuncRef::new(0),
                name: "bad".into(),
                artifact,
                symbol: Default::default(),
            },
        ))
        .unwrap();
    assert!(
        link.finish()
            .unwrap_err()
            .to_string()
            .contains("unknown instance runtime name")
    );
    assert!(jit.module(id).is_none());
    assert!(jit.get_ptr("bad").is_none());
    assert_eq!(
        CALLS.load(Ordering::SeqCst),
        RELEASES.load(Ordering::SeqCst)
    );
}
impl RuntimeResolver for OwnedValue {
    fn resolve(&self, name: &str) -> Result<usize, IrError> {
        if name != "runtime_data" {
            return Err(IrError::Emit("unknown instance runtime name".into()));
        }
        Ok(std::ptr::addr_of!(self.0) as usize)
    }
}

#[test]
fn runtime_proxy_checks_address_frames_errors_and_result_identity() {
    let _serial = SERIAL.lock().unwrap();
    let resources = resources();
    MODE.store(15, Ordering::SeqCst);
    let first = compile(&resources).unwrap();
    let second = compile(&resources).unwrap();
    let first_address = first.runtime.resolve("runtime_data").unwrap();
    let second_address = second.runtime.resolve("runtime_data").unwrap();
    assert_ne!(first_address, second_address);
    // SAFETY: 两个代理通过各自结果保活 OwnedValue，地址指向对齐且只读的 i64。
    unsafe {
        assert_eq!(*(first_address as *const i64), 1);
        assert_eq!(*(second_address as *const i64), 2);
    }
    assert!(first.runtime.resolve("unknown").is_err());
    for mode in [16, 17, 18] {
        MODE.store(mode, Ordering::SeqCst);
        assert!(first.runtime.resolve("runtime_data").is_err());
    }
    MODE.store(15, Ordering::SeqCst);
    assert_eq!(
        first.runtime.resolve("runtime_data").unwrap(),
        first_address
    );
    drop(first);
    drop(second);
    assert_eq!(
        CALLS.load(Ordering::SeqCst),
        RELEASES.load(Ordering::SeqCst)
    );
}

#[cfg(target_arch = "x86_64")]
#[test]
fn linked_plugin_results_read_own_runtime_after_connection_drop() {
    let _serial = SERIAL.lock().unwrap();
    let resources = resources();
    MODE.store(15, Ordering::SeqCst);
    let owner = Arc::new(());
    let weak = Arc::downgrade(&owner);
    let connection = connection(owner);
    let mut jit = forge_codegen::jit::JitLoader::new(forge_codegen::x86::TargetMachine::new());
    // 同名用户地址有意不可解引用；专用 Runtime 绝不能使用它。
    jit.register_external("runtime_data", 1).unwrap();
    let mut link = jit.link_session();
    for name in ["first", "second"] {
        let source = forge_codegen::ir::text::parse_module(&format!(
            "@runtime_data = external global i64 define sysv64 i64 @{name}() {{ entry: %v = load i64, ptr @runtime_data ret i64 %v }}",
        )).unwrap();
        let artifact = compile_request(
            &connection,
            "x86_64",
            &FunctionRequest {
                input: CompileInput::Module {
                    module: &source,
                    entry: forge_codegen::ir::FuncRef::new(0),
                },
                options: &CompileOptions::off(),
                abi: &forge_abi::builtin::registry().unwrap(),
                resources: &resources,
            },
        )
        .unwrap();
        assert!(
            artifact
                .function
                .relocations
                .iter()
                .any(|r| matches!(r.symbol, SymbolRef::Runtime(_)))
        );
        link.add(forge_codegen::CompiledModule::single(
            forge_codegen::CompiledUnit {
                id: forge_codegen::ir::FuncRef::new(0),
                name: name.into(),
                artifact,
                symbol: Default::default(),
            },
        ))
        .unwrap();
    }
    drop(connection);
    link.finish().unwrap();
    assert!(weak.upgrade().is_some());
    for (name, expected) in [("first", 1), ("second", 2)] {
        // SAFETY: 本夹具明确使用 sysv64 编译，入口来自已链接映射；返回值为 i64。
        // 本测试使用显式 ABI 验证插件运行资源，不借此给一般产物授予本机调用资格。
        let function: unsafe extern "sysv64" fn() -> i64 =
            unsafe { std::mem::transmute(jit.get_ptr(name).unwrap()) };
        assert_eq!(unsafe { function() }, expected);
    }
    drop(jit);
    assert!(weak.upgrade().is_none());
    assert_eq!(
        CALLS.load(Ordering::SeqCst),
        RELEASES.load(Ordering::SeqCst)
    );
}

//! 使用真实加载器请求／释放逻辑和进程内 C 函数表，不加载动态库。
use super::*;
use forge_codegen::{
    CancellationToken, CompileExecutor, CompileOptions, CompileResources, ExecutionLimits,
};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

static SERIAL: Mutex<()> = Mutex::new(());
static SERVER: PluginServer = PluginServer::new();
static CALLS: AtomicUsize = AtomicUsize::new(0);
static RELEASES: AtomicUsize = AtomicUsize::new(0);
static RELEASE_ACTIVE: AtomicUsize = AtomicUsize::new(0);
static MODE: AtomicUsize = AtomicUsize::new(0);
static RESOURCES: Mutex<Option<CompileResources>> = Mutex::new(None);
mod capability;
mod identity;
mod runtime;

unsafe extern "C" fn request(
    op: u32,
    input: *const u8,
    len: usize,
    cancellation: *const PluginCancellation,
) -> u64 {
    CALLS.fetch_add(1, Ordering::SeqCst);
    unsafe {
        SERVER.request_raw(input, len, cancellation, |bytes, cancellation| {
            if op == OP_RESOLVE_RUNTIME {
                match MODE.load(Ordering::SeqCst) {
                    16 => return Ok(PluginOutput::data(vec![0])),
                    17 => return Err("runtime lookup failed".into()),
                    18 => panic!("runtime lookup panicked"),
                    _ => {}
                }
                return SERVER.resolve_runtime(bytes).map(PluginOutput::data);
            }
            if op == OP_ENCODE_RELOCATION {
                match MODE.load(Ordering::SeqCst) {
                    11 => return Ok(PluginOutput::data(vec![0])),
                    12 => return Err("remote encoder rejected field".into()),
                    13 => panic!("remote encoder panicked"),
                    _ => {}
                }
                return SERVER.encode_relocation(bytes).map(PluginOutput::data);
            }
            let decoded = decode_request(bytes)?;
            match MODE.load(Ordering::SeqCst) {
                1 => RESOURCES
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .cancellation()
                    .cancel(),
                2 => return Ok(PluginOutput::data(vec![0])), // 非法产物仍须释放。
                3 => return Err("remote compilation failed".into()),
                mode @ (4 | 5) => {
                    let expected = (mode == 4).then_some("tiny-vendor-system-abi-revision");
                    if decoded.module_signatures
                        || decoded
                            .module
                            .target_triple
                            .as_ref()
                            .map(ToString::to_string)
                            .as_deref()
                            != expected
                    {
                        return Err("independent request environment was changed".into());
                    }
                }
                _ => {}
            }
            let mut triple = decoded.module.target_triple.clone();
            let mut layout = decoded.module.data_layout();
            let mut features = decoded.options.target_features().clone();
            // 每种响应本身都合法，但偷偷改变请求的一个事实；加载器不能替它纠正。
            match MODE.load(Ordering::SeqCst) {
                6 => {}
                7 => {
                    triple = Some(forge_codegen::ir::TargetTriple::parse(
                        "foreign-vendor-os-abi",
                    ))
                }
                8 => {
                    layout.pointer_layout.insert(0, (3, 1));
                }
                9 => features = forge_codegen::TargetFeatures::from_names(["sse2"]).unwrap(),
                _ => {}
            }
            let mut module = decoded.module;
            module.set_data_layout(layout);
            if MODE.load(Ordering::SeqCst) == 10 {
                module.get_function_mut(decoded.function).calling_convention =
                    forge_codegen::ir::CallConvId::named("win64");
            }
            let context = forge_codegen::CompileContext::new_with_abi(
                Arc::new(forge_codegen::x86::TargetMachine::new()),
                decoded.options.with_target_features(features),
                Arc::new(decoded.abi),
            )
            .with_function_target(triple)
            .with_cancellation(cancellation);
            let mut artifact = forge_codegen::CompileSession::from_context(Arc::new(context))
                .compile(module.get_function(decoded.function))
                .map_err(|e| e.to_string())?;
            if MODE.load(Ordering::SeqCst) == 14 {
                artifact.relocations = forge_codegen::RelocationCapability::Backend(Arc::new(
                    capability::InstanceEncoder(CALLS.load(Ordering::SeqCst) as u8),
                ));
            }
            if MODE.load(Ordering::SeqCst) == 15 {
                // 实例同时拥有地址及其资源，查询时不能转向另一结果或用户目录。
                let resolver = Arc::new(runtime::OwnedValue(CALLS.load(Ordering::SeqCst) as i64));
                artifact.runtime = forge_codegen::RuntimeCapability::new(resolver.clone());
                artifact.execution.retain(resolver);
                for reloc in &mut artifact.function.relocations {
                    if matches!(reloc.symbol, forge_codegen::SymbolRef::Global(_)) {
                        reloc.symbol = forge_codegen::SymbolRef::Runtime("runtime_data".into());
                    }
                }
            }
            if MODE.load(Ordering::SeqCst) == 19 {
                artifact.object_link = Arc::new(Default::default());
            }
            if MODE.load(Ordering::SeqCst) == 20 {
                let other = forge_codegen::object::TargetConfig::new(
                    forge_codegen::object::BinaryFormat::Elf,
                    forge_codegen::object::Architecture::I386,
                    forge_codegen::object::Endianness::Little,
                )
                .unwrap();
                // 产生内部一致的错误对象目标响应，宿主必须与请求另行比较。
                let options =
                    forge_codegen::CompileOptions::off().with_object_target(Some(Arc::new(other)));
                let context = forge_codegen::CompileContext::new_with_abi(
                    Arc::new(forge_codegen::x86::TargetMachine::new()),
                    options,
                    Arc::new(forge_abi::builtin::registry().unwrap()),
                );
                artifact = forge_codegen::CompileSession::from_context(Arc::new(context))
                    .compile(module.get_function(decoded.function))
                    .map_err(|error| error.to_string())?;
            }
            let mut frame = encode_compiled(&artifact)?;
            if MODE.load(Ordering::SeqCst) == 6 {
                // 同时改两份 ISA，使响应内部一致但与加载器期待的目标不一致。
                let offsets: Vec<_> = frame
                    .windows(6)
                    .enumerate()
                    .filter_map(|(i, bytes)| (bytes == b"x86_64").then_some(i))
                    .collect();
                assert_eq!(offsets.len(), 2);
                for offset in offsets {
                    frame[offset..offset + 6].copy_from_slice(b"badisa");
                }
            }
            if MODE.load(Ordering::SeqCst) == 6 {
                Ok(PluginOutput::data(frame))
            } else {
                PluginOutput::compiled(artifact)
            }
        })
    }
}

unsafe extern "C" fn read(
    handle: u64,
    out: *mut u8,
    cap: usize,
    len: *mut usize,
    status: *mut u32,
) -> u32 {
    unsafe { SERVER.read(handle, out, cap, len, status) }
}

unsafe extern "C" fn release(handle: u64) -> u32 {
    RELEASES.fetch_add(1, Ordering::SeqCst);
    let active = RESOURCES
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .executor()
        .stats()
        .active;
    RELEASE_ACTIVE.store(active, Ordering::SeqCst);
    SERVER.release(handle)
}

fn resources() -> CompileResources {
    let resources = CompileResources::new(
        Arc::new(CompileExecutor::new(ExecutionLimits::new(1, 1, 1).unwrap())),
        CancellationToken::new(),
    );
    *RESOURCES.lock().unwrap() = Some(resources.clone());
    CALLS.store(0, Ordering::SeqCst);
    RELEASES.store(0, Ordering::SeqCst);
    RELEASE_ACTIVE.store(0, Ordering::SeqCst);
    MODE.store(0, Ordering::SeqCst);
    resources
}

fn compile(resources: &CompileResources) -> Result<CompiledArtifact, IrError> {
    let module =
        forge_codegen::ir::text::parse_module("define sysv64 void @empty() { entry: ret void }")
            .unwrap();
    compile_request(
        &connection(Arc::new(())),
        "x86_64",
        &FunctionRequest {
            input: CompileInput::Module {
                module: &module,
                entry: forge_codegen::ir::FuncRef::new(0),
            },
            options: &CompileOptions::off(),
            abi: &forge_abi::builtin::registry().unwrap(),
            resources,
        },
    )
}

fn connection(owner: Arc<dyn Send + Sync>) -> Arc<Connection> {
    Arc::new(Connection::new(
        PluginApi {
            request,
            read,
            release,
        },
        owner,
    ))
}

#[test]
fn cancellation_before_plugin_entry_does_not_allocate_a_remote_result() {
    let _serial = SERIAL.lock().unwrap();
    let resources = resources();
    resources.cancellation().cancel();
    assert!(
        compile(&resources)
            .unwrap_err()
            .to_string()
            .contains("取消")
    );
    assert_eq!(CALLS.load(Ordering::SeqCst), 0);
    assert_eq!(RELEASES.load(Ordering::SeqCst), 0);
    assert_eq!(resources.executor().stats().admitted, 0);
}

#[test]
fn cancellation_after_plugin_entry_releases_result_before_budget() {
    let _serial = SERIAL.lock().unwrap();
    let resources = resources();
    MODE.store(1, Ordering::SeqCst);
    assert!(
        compile(&resources)
            .unwrap_err()
            .to_string()
            .contains("取消")
    );
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    assert_eq!(RELEASES.load(Ordering::SeqCst), 1);
    assert_eq!(RELEASE_ACTIVE.load(Ordering::SeqCst), 1);
    assert_eq!(resources.executor().stats().admitted, 1);
    assert_eq!(resources.executor().stats().active, 0);
}

#[test]
fn decoding_and_remote_errors_release_both_owners_and_allow_reuse() {
    let _serial = SERIAL.lock().unwrap();
    let resources = resources();
    let modes = [2, 3, 6, 7, 8, 9, 10, 19, 20];
    for mode in modes {
        MODE.store(mode, Ordering::SeqCst);
        let error = compile(&resources).unwrap_err();
        if (6..=9).contains(&mode) || mode == 20 {
            assert!(
                error
                    .to_string()
                    .contains("compiled target differs from requested target")
            );
        }
        if mode == 10 {
            assert!(error.to_string().contains("requested source contract"));
        }
        if mode == 19 {
            assert!(
                error
                    .to_string()
                    .contains("compiled object link contract differs from requested contract")
            );
        }
        assert_eq!(resources.executor().stats().active, 0);
        assert_eq!(RELEASE_ACTIVE.load(Ordering::SeqCst), 1);
    }
    MODE.store(0, Ordering::SeqCst);
    assert!(!compile(&resources).unwrap().function.code.is_empty());
    assert_eq!(CALLS.load(Ordering::SeqCst), modes.len() + 1);
    assert_eq!(RELEASES.load(Ordering::SeqCst), modes.len() + 1);
    assert_eq!(resources.executor().stats().admitted, modes.len() + 1);
    assert_eq!(resources.executor().stats().active, 0);
}

#[test]
fn loader_preserves_explicit_and_absent_standalone_environments() {
    let _serial = SERIAL.lock().unwrap();
    let resources = resources();
    let module =
        forge_codegen::ir::text::parse_module("define sysv64 void @empty() { entry: ret void }")
            .unwrap();
    let target = forge_codegen::ir::TargetTriple::parse("tiny-vendor-system-abi-revision");
    for target in [Some(&target), None, Some(&target)] {
        MODE.store(if target.is_some() { 4 } else { 5 }, Ordering::SeqCst);
        // 经过真实加载器的编码／交换／解码；C 接收端检查环境，不只调用编码函数。
        compile_request(
            &connection(Arc::new(())),
            "x86_64",
            &FunctionRequest {
                input: CompileInput::Function {
                    function: module.get_function(forge_codegen::ir::FuncRef::new(0)),
                    target,
                },
                options: &CompileOptions::off(),
                abi: &forge_abi::builtin::registry().unwrap(),
                resources: &resources,
            },
        )
        .unwrap();
    }
    assert_eq!(CALLS.load(Ordering::SeqCst), 3);
    assert_eq!(RELEASES.load(Ordering::SeqCst), 3);
    assert_eq!(resources.executor().stats().active, 0);
}

//! 插件 v36：真实 cdylib 加载、序列化编译及执行（宿主零 ISA 代码）。
//!
//! 夹具 `tests/fixtures/demo_plugin` 只做两件事：`isa_from_file!` + 一行
//! `export_isa_plugin!`。本测试构建它、用 `PluginLoader` 加载，再通过
//! `Registry::lookup("demoplugin")` 编一个函数并真执行。
//!
//! 构建走独立 `target/plugin-fixture`（避免与外层 cargo 抢同一 target 锁）；
//! 首次约 1–2 分钟，之后增量。`--offline` 依赖夹具自带的 `Cargo.lock`。

#![cfg(feature = "plugins")]

use std::path::{Path, PathBuf};
use std::process::Command;

use forge_codegen::ir::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};
use forge_isa_runtime::mem::ExecutableMemory;
use forge_plugin::PluginLoader;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("workspace ancestor")
        .to_path_buf()
}

/// 构建夹具并返回 dylib 路径；每次测试进程首次使用时由 Cargo 检查源码。
fn fixture_dylib() -> PathBuf {
    // 同一测试进程只构建一次，避免第二次构建覆盖另一个测试仍在使用的 DLL。
    static BUILT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BUILT.get_or_init(build_fixture).clone()
}

/// MSVC link.exe 也读取 TMP/TEMP；子工具临时文件统一落到工作区 target。
fn build_command(program: &str) -> Command {
    let temp = repo_root().join("target/tmp/plugin-tools");
    std::fs::create_dir_all(&temp).expect("plugin temp dir");
    let mut command = Command::new(program);
    command
        .env("TMP", &temp)
        .env("TEMP", &temp)
        .env("TMPDIR", &temp);
    command
}

fn build_fixture() -> PathBuf {
    let fixture = repo_root().join("crates/tools/forge-plugin/tests/fixtures/demo_plugin");
    let target_dir = repo_root().join("target/plugin-fixture");
    let dll = target_dir.join("debug").join(format!(
        "{}forge_plugin_fixture{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    // 每次都跑 cargo（增量；源文件变了也能刷新），避免复用旧 dylib 造成假绿。
    let out = build_command("cargo")
        .args([
            "build",
            "--offline",
            "--locked",
            "--manifest-path",
            fixture.join("Cargo.toml").to_str().unwrap(),
            "--target-dir",
            target_dir.to_str().unwrap(),
            "--config",
            "profile.dev.debug=0",
            "--config",
            "profile.dev.incremental=false",
            "-j",
            "1",
        ])
        .env("CARGO_INCREMENTAL", "0")
        .output()
        .expect("无法启动 cargo 构建插件夹具");
    assert!(
        out.status.success(),
        "插件夹具构建失败（{}）：\n{}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dll.exists(), "构建成功但找不到 dylib：{}", dll.display());
    dll
}

#[test]
#[cfg(target_arch = "x86_64")]
fn plugin_loads_compiles_and_runs() {
    let dll = fixture_dylib();
    let mut loader = PluginLoader::new();
    let registry = forge_codegen::Registry::new();
    // 本测试只加载仓库构建的受信任夹具。
    let plugin = unsafe { loader.load_plugin_into(&dll, &registry) }
        .unwrap_or_else(|e| panic!("加载插件 {} 失败：{e}", dll.display()));

    assert_eq!(
        registry
            .backend_for_target("demoplugin64-unknown-none")
            .unwrap()
            .name(),
        "demoplugin",
        "插件目标前缀必须与编译器共同发布"
    );

    let backend = registry
        .lookup("demoplugin")
        .expect("宿主 Registry 里应出现插件后端");
    let lifetime = std::sync::Arc::downgrade(&plugin);
    drop(plugin);
    drop(loader);
    drop(registry);
    assert!(lifetime.upgrade().is_some(), "外借后端必须继续持有动态库");

    let sig = FunctionSignature::new(&[], &[TypeId::I64]);
    let mut b = FunctionBuilder::new("plugin_answer", TypeContext::new(), sig);
    let entry = b.create_block();
    b.switch_to_block(entry);
    let v = b.const_int(42i64, TypeId::I64);
    let object = b.alloca_aligned(TypeId::I64, 1, 64);
    let Some(forge_codegen::ir::ValueDef::Inst(object_id, _)) = b.value_def(object) else {
        unreachable!()
    };
    b.store(v, object);
    let loaded = b.load(object, TypeId::I64);
    b.ret(&[loaded]);
    let func = b.finish().expect("IR 构建");

    let abi = forge_codegen::pipeline::conv_registry::registry()
        .read()
        .unwrap()
        .clone();
    let cf = backend
        .compile(&forge_codegen::FunctionRequest {
            input: forge_codegen::CompileInput::Function {
                function: &func,
                target: None,
            },
            options: &forge_codegen::CompileOptions::off(),
            abi: &abi,
            resources: &forge_codegen::CompileResources::default(),
        })
        .expect("插件后端必须能编译这个函数");
    assert!(!cf.function.code.is_empty(), "插件编译产物不能为空");
    // 必须经过真实 DLL 和 IR 字节传输后仍指向输入对象，不能只验证宿主自往返。
    let slot = cf
        .function
        .stack_objects
        .iter()
        .find(|slot| slot.id == object_id.index())
        .unwrap();
    assert_eq!(slot.align, 64);
    assert!(slot.offset < 0);
    let mem = ExecutableMemory::new(&cf.function.code).expect("可执行内存");
    // 该夹具编译无参数整数返回函数，代码没有外部引用，mem 在整个调用期间存活。
    let f: unsafe extern "C" fn() -> i64 = unsafe { mem.get_fn(0).expect("入口") };
    assert_eq!(unsafe { f() }, 42, "插件编出的函数必须真执行出 42");
    drop(backend);
    assert!(
        lifetime.upgrade().is_none(),
        "最后一个后端释放后应销毁库拥有者"
    );
}

#[test]
fn real_plugin_observes_cancellation_inside_the_compilation_pipeline() {
    use forge_codegen::plugin_abi::*;
    use std::ffi::c_void;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Signal {
        polls: AtomicUsize,
        stop_at: usize,
        retains: AtomicUsize,
        releases: AtomicUsize,
    }
    unsafe extern "C" fn retain(context: *const c_void) {
        let state = unsafe { &*context.cast::<Signal>() };
        state.retains.fetch_add(1, Ordering::SeqCst);
        unsafe { Arc::increment_strong_count(context.cast::<Signal>()) };
    }
    unsafe extern "C" fn release(context: *const c_void) {
        let state = unsafe { &*context.cast::<Signal>() };
        state.releases.fetch_add(1, Ordering::SeqCst);
        unsafe { Arc::decrement_strong_count(context.cast::<Signal>()) };
    }
    unsafe extern "C" fn poll(context: *const c_void) -> u8 {
        let state = unsafe { &*context.cast::<Signal>() };
        let count = state.polls.fetch_add(1, Ordering::SeqCst) + 1;
        u8::from(count >= state.stop_at)
    }

    let dll = fixture_dylib();
    let mut loader = PluginLoader::new();
    let registry = forge_codegen::Registry::new();
    let _plugin = unsafe { loader.load_plugin_into(&dll, &registry) }.unwrap();
    // 真实生产导出宏与宿主分别构建。库贯穿 C 调用、信号回调及全部句柄的释放。
    let library = unsafe { libloading::Library::new(&dll) }.unwrap();
    let request = *unsafe { library.get::<RequestFn>(b"__forge_plugin_request") }.unwrap();
    let read = *unsafe { library.get::<ReadFn>(b"__forge_plugin_read") }.unwrap();
    let free = *unsafe { library.get::<ReleaseFn>(b"__forge_plugin_release") }.unwrap();
    let mut builder = FunctionBuilder::new(
        "cancel_answer",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::I64]),
    );
    builder.create_entry_block();
    let value = builder.const_int(42i64, TypeId::I64);
    builder.ret(&[value]);
    let function = builder.finish().unwrap();
    let abi = forge_codegen::pipeline::conv_registry::registry()
        .read()
        .unwrap()
        .clone();
    let bytes =
        encode_function_request(&function, None, &forge_codegen::CompileOptions::off(), &abi)
            .unwrap();

    // 前三次查询允许服务器、解码与函数准入；第四次在编译阶段取消。
    // 次数可观察，失败必须携带函数名，不能仅由服务器返回后的检查产生。
    for stop_at in [4, usize::MAX] {
        let state = Arc::new(Signal {
            polls: AtomicUsize::new(0),
            stop_at,
            retains: AtomicUsize::new(0),
            releases: AtomicUsize::new(0),
        });
        let signal = PluginCancellation {
            context: Arc::as_ptr(&state).cast(),
            retain: Some(retain),
            release: Some(release),
            is_cancelled: Some(poll),
        };
        let handle = unsafe { request(OP_COMPILE, bytes.as_ptr(), bytes.len(), &signal) };
        assert_ne!(handle, 0);
        let (mut len, mut status) = (0, u32::MAX);
        assert!(matches!(
            unsafe { read(handle, std::ptr::null_mut(), 0, &mut len, &mut status) },
            TRANSPORT_OK | BUFFER_TOO_SMALL
        ));
        let mut output = vec![0; len];
        assert_eq!(
            unsafe {
                read(
                    handle,
                    output.as_mut_ptr(),
                    output.len(),
                    &mut len,
                    &mut status,
                )
            },
            TRANSPORT_OK
        );
        if stop_at == 4 {
            assert_eq!(status, STATUS_ERROR);
            let detail = String::from_utf8(output).unwrap();
            assert!(
                detail.contains("取消") && detail.contains("cancel_answer"),
                "{detail}"
            );
            assert_eq!(state.polls.load(Ordering::SeqCst), 4);
        } else {
            assert_eq!(status, STATUS_OK);
            let artifact = decode_compiled(&output).unwrap();
            assert!(!artifact.function.code.is_empty());
        }
        assert_eq!(unsafe { free(handle) }, TRANSPORT_OK);
        assert_eq!(state.retains.load(Ordering::SeqCst), 1);
        assert_eq!(state.releases.load(Ordering::SeqCst), 1);
        assert_eq!(Arc::strong_count(&state), 1);
    }
}

#[test]
#[cfg(windows)]
fn non_plugin_dll_is_rejected() {
    // 系统安装盘和目录由 Windows 环境提供，不假定 C 盘；System32 对应进程的系统库。
    let system_root = std::env::var_os("SystemRoot")
        .filter(|path| !path.is_empty())
        .expect("Windows 非插件 DLL 测试需要 SystemRoot 环境变量");
    let dll = PathBuf::from(system_root).join("System32/kernel32.dll");
    let mut loader = PluginLoader::new();
    // 系统 DLL 是受信任输入，本用例只检查缺少 Forge 插件入口时的拒绝诊断。
    let err = unsafe { loader.load_plugin(&dll) }.expect_err("非插件 DLL 必须被拒绝");
    assert!(
        err.contains("__forge_plugin_abi_version"),
        "拒绝原因应指向缺失的插件符号：{err}"
    );
}

#[test]
fn old_plugin_abi_version_is_rejected() {
    // v29 不接收取消信号，v30 不认识锚点，v31 不认识命名参数槽；均须先拒绝版本，不能调用旧函数表。
    // v35 使用快照 v17 和 FGPLAN06；即使 C 函数签名一致也不能读取元数据。
    for version in [29, 30, 31, 32, 33, 34, 35] {
        let dir = repo_root().join(format!("target/tmp/old-plugin-abi-{version}"));
        std::fs::create_dir_all(&dir).expect("tmp dir");
        let src = dir.join("old_plugin.rs");
        std::fs::write(
        &src,
        r#"
#[no_mangle]
pub extern "C" fn __forge_plugin_abi_version() -> u32 { VERSION }

#[no_mangle]
pub extern "C" fn __forge_plugin_request(_: u32, _: *const u8, _: usize) -> u64 { std::process::abort() }

#[no_mangle]
pub extern "C" fn __forge_plugin_read(_: u64, _: *mut u8, _: usize, _: *mut usize, _: *mut u32) -> u32 { std::process::abort() }

#[no_mangle]
pub extern "C" fn __forge_plugin_release(_: u64) -> u32 { std::process::abort() }
"#.replace("VERSION", &version.to_string()),
    )
    .expect("write source");
        let dll = dir.join(format!("old_plugin{}", std::env::consts::DLL_SUFFIX));
        let out = build_command("rustc")
            .args([
                "--crate-type",
                "cdylib",
                "--edition",
                "2021",
                src.to_str().unwrap(),
                "-o",
                dll.to_str().unwrap(),
            ])
            .output()
            .expect("rustc");
        assert!(
            out.status.success(),
            "rustc 造旧 ABI 夹具失败（{}）：\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );

        let mut loader = PluginLoader::new();
        let err = unsafe { loader.load_plugin(&dll) }.expect_err("旧 ABI 必须被拒绝");
        assert!(
            err.contains("ABI 版本不匹配"),
            "错误应明确指向 ABI 版本：{err}"
        );
    }
}

#[test]
fn invalid_plugin_metadata_never_initializes_or_publishes() {
    // 这个夹具的初始化函数会终止进程；加载器必须先发现 ABI 元数据错误。
    // 夹具直接实现 C 整数/字节协议，不链接 forge，检验独立实现互通。
    let dir = repo_root().join("target/tmp/invalid-plugin-metadata");
    std::fs::create_dir_all(&dir).expect("fixture dir");
    let src = dir.join("invalid_metadata.rs");
    std::fs::write(
        &src,
        r#"
#[no_mangle]
pub extern "C" fn __forge_plugin_abi_version() -> u32 { 36 }
fn metadata() -> Vec<u8> {
    fn text(out: &mut Vec<u8>, s: &str) { out.extend_from_slice(&(s.len() as u32).to_le_bytes()); out.extend_from_slice(s.as_bytes()); }
    let mut out = b"FGMETA21".to_vec();
    out.extend_from_slice(&36u32.to_le_bytes());
    out.extend_from_slice(&20u32.to_le_bytes());
    text(&mut out, "invalid_metadata_plugin"); text(&mut out, "x86_64");
    out.extend_from_slice(&1u32.to_le_bytes()); text(&mut out, "invalid-metadata64");
    text(&mut out, "name = \"invalid_metadata_cc\"\nparent = \"c\"\n");
    text(&mut out, "not TOML");
    out
}
#[no_mangle]
pub extern "C" fn __forge_plugin_request(op: u32, _: *const u8, _: usize, _: *const ()) -> u64 {
    if op != 1 { std::process::abort(); }
    1
}
#[no_mangle]
pub unsafe extern "C" fn __forge_plugin_read(_: u64, out: *mut u8, cap: usize, len: *mut usize, status: *mut u32) -> u32 {
    let bytes = metadata(); *len = bytes.len(); *status = 0;
    if cap < bytes.len() { return 1; }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()); 0
}
#[no_mangle]
pub extern "C" fn __forge_plugin_release(_: u64) -> u32 { 0 }
"#,
    )
    .unwrap();
    let dll = dir.join(format!("invalid_metadata{}", std::env::consts::DLL_SUFFIX));
    let out = build_command("rustc")
        .args(["--crate-type", "cdylib", "--edition", "2021"])
        .arg(&src)
        .arg("-o")
        .arg(&dll)
        .output()
        .expect("rustc fixture");
    assert!(
        out.status.success(),
        "{}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let registry = forge_codegen::Registry::new();
    let mut loader = PluginLoader::new();
    let err = unsafe { loader.load_plugin_into(&dll, &registry) }
        .err()
        .expect("invalid metadata");
    assert!(err.contains("ABI 校验失败"), "{err}");
    assert!(!registry.contains("invalid_metadata_plugin"));
    assert!(registry.target_entries().is_empty());
    let abi = forge_codegen::pipeline::conv_registry::registry()
        .read()
        .unwrap();
    assert!(abi.rules("invalid_metadata_cc").is_none());
}

#[test]
fn duplicate_load_does_not_replace_live_backend() {
    let dll = fixture_dylib();
    let registry = forge_codegen::Registry::new();
    let mut loader = PluginLoader::new();
    unsafe { loader.load_plugin_into(&dll, &registry) }.unwrap();
    let original = registry.lookup("demoplugin").unwrap();
    let err = unsafe { loader.load_plugin_into(&dll, &registry) }
        .err()
        .expect("duplicate backend");
    assert!(err.contains("禁止覆盖"), "{err}");
    assert!(std::sync::Arc::ptr_eq(
        &original,
        &registry.lookup("demoplugin").unwrap()
    ));
    assert_eq!(
        registry.target_entries(),
        vec![("demoplugin".into(), "demoplugin64".into())]
    );
}

#[test]
fn plugin_relocations_survive_the_c_abi() {
    let dll = fixture_dylib();
    let mut loader = PluginLoader::new();
    let registry = forge_codegen::Registry::new();
    unsafe { loader.load_plugin_into(&dll, &registry) }.expect("load plugin");
    let backend = registry.lookup("demoplugin").expect("plugin backend");

    // 一个调用（FuncRef 0）会产生 Call 重定位；旧 ABI 会把它丢掉。
    let sig = FunctionSignature::new(&[], &[TypeId::I64]);
    let mut b = FunctionBuilder::new("caller", TypeContext::new(), sig);
    let entry = b.create_block();
    b.switch_to_block(entry);
    let r = b.call(forge_codegen::ir::FuncRef::from_raw(0), &[], &[TypeId::I64]);
    b.ret(&r);
    let func = b.finish().expect("IR build");

    let abi = forge_codegen::pipeline::conv_registry::registry()
        .read()
        .unwrap()
        .clone();
    let cf = backend
        .compile(&forge_codegen::FunctionRequest {
            input: forge_codegen::CompileInput::Function {
                function: &func,
                target: None,
            },
            options: &forge_codegen::CompileOptions::off(),
            abi: &abi,
            resources: &forge_codegen::CompileResources::default(),
        })
        .expect("plugin compile");
    assert!(
        !cf.function.relocations.is_empty(),
        "插件编译的调用必须带回 Call 重定位，不能丢"
    );
}

#[test]
fn independent_protocol_checks_single_compile_and_error_cleanup() {
    let dir = repo_root().join("target/tmp/protocol-probe");
    std::fs::create_dir_all(&dir).unwrap();
    let dll = dir.join(format!("protocol_probe{}", std::env::consts::DLL_SUFFIX));
    let output = build_command("rustc")
        .args(["--crate-type", "cdylib", "--edition", "2024"])
        .arg(repo_root().join("crates/tools/forge-plugin/tests/fixtures/protocol_probe.rs"))
        .arg("-o")
        .arg(&dll)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // 参照库只实现手工 C 协议，没有链接 forge 的编码器或服务器。
    let library = unsafe { libloading::Library::new(&dll) }.unwrap();
    let mode = unsafe { library.get::<unsafe extern "C" fn(u32)>(b"probe_mode") }.unwrap();
    let compiles =
        unsafe { library.get::<unsafe extern "C" fn() -> u32>(b"probe_compiles") }.unwrap();
    let releases =
        unsafe { library.get::<unsafe extern "C" fn() -> u32>(b"probe_releases") }.unwrap();
    unsafe {
        mode(1);
    }
    let registry = forge_codegen::Registry::new();
    let mut loader = PluginLoader::new();
    let error = unsafe { loader.load_plugin_into(&dll, &registry) }
        .err()
        .unwrap();
    assert!(error.contains("initialization rejected"), "{error}");
    assert!(!registry.contains("protocol_probe"));
    assert!(registry.target_entries().is_empty());
    {
        let abi = forge_codegen::pipeline::conv_registry::registry()
            .read()
            .unwrap();
        assert!(abi.rules("protocol_probe_cc").is_none());
        assert!(abi.binding("probe_isa", "protocol_probe_cc").is_none());
    }
    assert_eq!(unsafe { releases() }, 2, "元数据和失败初始化结果都必须释放");
    unsafe {
        mode(0);
    }
    let plugin = unsafe { loader.load_plugin_into(&dll, &registry) }.unwrap();
    let mut builder = FunctionBuilder::new(
        "probe",
        TypeContext::new(),
        FunctionSignature::new(&[], &[]),
    );
    let block = builder.create_block();
    builder.switch_to_block(block);
    builder.ret(&[]);
    let function = builder.finish().unwrap();
    let options = forge_codegen::CompileOptions::off();
    let abi = forge_abi::AbiRegistry::new();
    let compiled = plugin
        .compile(&forge_codegen::FunctionRequest {
            input: forge_codegen::CompileInput::Function {
                function: &function,
                target: None,
            },
            options: &options,
            abi: &abi,
            resources: &forge_codegen::CompileResources::default(),
        })
        .unwrap();
    assert_eq!(compiled.function.code, [1]);
    assert_eq!(
        compiled.function.alignment, 13,
        "独立 DLL 的非二次幂入口约束必须保留"
    );
    assert_eq!(
        compiled.function.line_entries,
        [(
            0,
            forge_codegen::ir::SourceLocation {
                file: Some("probe/source.rs".into()),
                line: Some(300),
                column: None,
                scope: Some(70001),
            }
        )]
    );
    assert_eq!(unsafe { compiles() }, 1);
    let cfi = compiled
        .function
        .cfi
        .as_ref()
        .expect("independent DLL must preserve CFI");
    assert_eq!(cfi.entry.stack_register, 807);
    assert_eq!(cfi.entry.frame_register, Some(706));
    assert_eq!(cfi.entry.return_register, 900);
    assert_eq!(cfi.entry.return_bytes, 2);
    assert_eq!(cfi.entry.cfa_offset, -3);
    assert_eq!(cfi.entry.return_offset, None);
    use forge_codegen::CfiOp;
    assert_eq!(
        cfi.rows,
        vec![(
            1,
            vec![
                CfiOp::DefCfa {
                    register: 807,
                    offset: 19
                },
                CfiOp::SaveReg {
                    register: 1200,
                    offset: -7,
                    bytes: 2,
                    register_bytes: 4
                },
                CfiOp::RememberState,
                CfiOp::SameValue(706),
                CfiOp::Undefined(1200),
                CfiOp::RestoreState,
            ]
        )]
    );
    assert_eq!(unsafe { releases() }, 4, "成功产物继续拥有编译句柄");
    drop(compiled);
    assert_eq!(unsafe { releases() }, 5);
    unsafe {
        mode(2);
    }
    let error = plugin
        .compile(&forge_codegen::FunctionRequest {
            input: forge_codegen::CompileInput::Function {
                function: &function,
                target: None,
            },
            options: &options,
            abi: &abi,
            resources: &forge_codegen::CompileResources::default(),
        })
        .unwrap_err();
    assert!(error.to_string().contains("发生变化"));
    assert_eq!(unsafe { compiles() }, 2);
    assert_eq!(unsafe { releases() }, 6, "复制失败也必须释放结果");
    unsafe {
        mode(3);
    }
    // 手工参照库检查字段次序和所有显式值，不使用 forge 的解码器。
    let options = forge_codegen::CompileOptions::speed(forge_opt::OptimizationLevel::O2)
        .with_target_features(
            forge_codegen::TargetFeatures::from_names(["lse", "custom32.atomic"]).unwrap(),
        )
        .with_diagnostics(
            forge_codegen::DiagnosticOptions::new()
                .with_traces([forge_codegen::Trace::Live, forge_codegen::Trace::Timing])
                .with_verify_registers(forge_codegen::VerifyLevel::Off)
                .with_verify_fields(forge_codegen::VerifyLevel::On)
                .with_verify_spill_init(true)
                .with_function_filter(Some("probe".into()))
                .with_event_path(Some("probe.jsonl".into())),
        )
        .with_verify(forge_codegen::VerifyLevel::On)
        .with_optimizer(
            forge_codegen::OptimizerOptions::new()
                .with_verify(forge_codegen::PassVerify::Warn)
                .with_dump_each(true)
                .with_dump_on_error(true)
                .with_disabled_passes(["licm".into(), "const-fold".into(), "licm".into()]),
        );
    assert_eq!(
        plugin
            .compile(&forge_codegen::FunctionRequest {
                input: forge_codegen::CompileInput::Function {
                    function: &function,
                    target: None
                },
                options: &options,
                abi: &abi,
                resources: &forge_codegen::CompileResources::default()
            })
            .unwrap()
            .function
            .code,
        [3]
    );
    assert_eq!(unsafe { compiles() }, 3);
    assert_eq!(unsafe { releases() }, 7);
    unsafe {
        mode(4);
    }
    let error = plugin
        .compile(&forge_codegen::FunctionRequest {
            input: forge_codegen::CompileInput::Function {
                function: &function,
                target: None,
            },
            options: &options,
            abi: &abi,
            resources: &forge_codegen::CompileResources::default(),
        })
        .unwrap_err();
    assert!(error.to_string().contains("alignment"), "{error}");
    assert_eq!(unsafe { compiles() }, 4);
    assert_eq!(unsafe { releases() }, 8, "非法产物也必须释放插件结果");
}

#[test]
fn serialized_module_preserves_metadata_and_explicit_optimization() {
    use forge_codegen::ir::ir::metadata::{
        AttachedMetadata, MetadataKind, MetadataNode, MetadataValue,
    };
    let registry = forge_codegen::Registry::new();
    let mut loader = PluginLoader::new();
    let plugin = unsafe { loader.load_plugin_into(&fixture_dylib(), &registry) }.unwrap();
    let mut module = forge_codegen::ir::Module::new();
    let mut builder = FunctionBuilder::new(
        "sum",
        module.types.clone(),
        FunctionSignature::new(&[], &[TypeId::I64]),
    );
    let entry = builder.create_block();
    builder.switch_to_block(entry);
    let mut sum = builder.const_int(0i64, TypeId::I64);
    for n in 1..=8 {
        let value = builder.const_int(n, TypeId::I64);
        sum = builder.iadd(sum, value);
    }
    builder.ret(&[sum]);
    let mut function = builder.finish().unwrap();
    let node = module
        .metadata_store
        .intern(MetadataNode::Leaf(MetadataValue::String(
            "module-owned".into(),
        )));
    function.attach_metadata(AttachedMetadata {
        kind: MetadataKind::Custom("probe".into()),
        node,
    });
    let entry = module.add_function(function);
    let off = forge_codegen::CompileOptions::off();
    let abi = forge_codegen::pipeline::conv_registry::registry()
        .read()
        .unwrap()
        .clone();
    assert!(
        plugin
            .compile(&forge_codegen::FunctionRequest {
                input: forge_codegen::CompileInput::Function {
                    function: module.get_function(entry),
                    target: module.target_triple.as_ref()
                },
                options: &off,
                abi: &abi,
                resources: &forge_codegen::CompileResources::default()
            })
            .is_err(),
        "独立函数不能丢失模块元数据"
    );
    let speed = forge_codegen::CompileOptions::speed(forge_opt::OptimizationLevel::O2);
    let unoptimized = plugin
        .compile(&forge_codegen::FunctionRequest {
            input: forge_codegen::CompileInput::Module {
                module: &module,
                entry,
            },
            options: &off,
            abi: &abi,
            resources: &forge_codegen::CompileResources::default(),
        })
        .unwrap();
    let optimized = plugin
        .compile(&forge_codegen::FunctionRequest {
            input: forge_codegen::CompileInput::Module {
                module: &module,
                entry,
            },
            options: &speed,
            abi: &abi,
            resources: &forge_codegen::CompileResources::default(),
        })
        .unwrap();
    let backend = registry.lookup(plugin.name()).unwrap();
    let erased = backend
        .compile(&forge_codegen::FunctionRequest {
            input: forge_codegen::CompileInput::Module {
                module: &module,
                entry,
            },
            options: &speed,
            abi: &abi,
            resources: &forge_codegen::CompileResources::default(),
        })
        .unwrap();
    assert_eq!(
        erased.function.code, optimized.function.code,
        "擦除入口保留模块 metadata"
    );
    assert!(
        optimized.function.code.len() < unoptimized.function.code.len(),
        "序列化 O2 必须生效：{} vs {}",
        optimized.function.code.len(),
        unoptimized.function.code.len()
    );
    #[cfg(target_arch = "x86_64")]
    for compiled in [unoptimized, optimized] {
        let memory = ExecutableMemory::new(&compiled.function.code).unwrap();
        // 函数无参数、无外部引用，独立预期为 1+…+8=36；内存在调用期间存活。
        let function: unsafe extern "C" fn() -> i64 = unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { function() }, 36);
    }
}

#[test]
fn serialized_codegen_preserves_local_relocation_identity() {
    use forge_codegen::ir::{FuncRef, GlobalId};
    use forge_codegen::{CompileOptions, SymbolRef};
    let registry = forge_codegen::Registry::new();
    let mut loader = PluginLoader::new();
    let plugin = unsafe { loader.load_plugin_into(&fixture_dylib(), &registry) }.unwrap();
    let module = forge_codegen::ir::text::parse_module(
        r#"
@value = global i64 17
define i64 @G0() {
entry:
    ret i64 23
}
define i64 @caller() {
entry:
    %a = call i64 @G0()
    %b = load i64, ptr @value
    %sum = add i64 %a, %b
    ret i64 %sum
}
"#,
    )
    .unwrap();
    // 真正通过插件生成器与协议；不把模块引用降成名字，也不依赖宿主地址。
    let abi = forge_codegen::pipeline::conv_registry::registry()
        .read()
        .unwrap()
        .clone();
    let function = plugin
        .compile(&forge_codegen::FunctionRequest {
            input: forge_codegen::CompileInput::Module {
                module: &module,
                entry: FuncRef::new(1),
            },
            options: &CompileOptions::off(),
            abi: &abi,
            resources: &forge_codegen::CompileResources::default(),
        })
        .unwrap();
    assert!(
        function
            .function
            .relocations
            .iter()
            .any(|r| r.symbol == SymbolRef::Function(FuncRef::new(0)))
    );
    assert!(
        function
            .function
            .relocations
            .iter()
            .any(|r| r.symbol == SymbolRef::Global(GlobalId::new(0)))
    );
}

#[test]
fn erased_plugin_backend_preserves_each_requests_options() {
    let registry = forge_codegen::Registry::new();
    let mut loader = PluginLoader::new();
    let plugin = unsafe { loader.load_plugin_into(&fixture_dylib(), &registry) }.unwrap();
    let backend = registry.lookup(plugin.name()).unwrap();
    let abi = forge_codegen::pipeline::conv_registry::registry()
        .read()
        .unwrap()
        .clone();
    let mut b = FunctionBuilder::new(
        "erased_sum",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::I64]),
    );
    b.create_block_here();
    let mut sum = b.const_int(0i64, TypeId::I64);
    for n in 1..=8 {
        let value = b.const_int(n, TypeId::I64);
        sum = b.iadd(sum, value);
    }
    b.ret(&[sum]);
    let function = b.finish().unwrap();
    let off = forge_codegen::CompileOptions::off();
    let speed = forge_codegen::CompileOptions::speed(forge_opt::OptimizationLevel::O2);
    // 同一个已注册插件接收交错请求，后一次配置不能污染之前或之后的请求。
    let unoptimized = backend
        .compile(&forge_codegen::FunctionRequest {
            input: forge_codegen::CompileInput::Function {
                function: &function,
                target: None,
            },
            options: &off,
            abi: &abi,
            resources: &forge_codegen::CompileResources::default(),
        })
        .unwrap();
    let optimized = backend
        .compile(&forge_codegen::FunctionRequest {
            input: forge_codegen::CompileInput::Function {
                function: &function,
                target: None,
            },
            options: &speed,
            abi: &abi,
            resources: &forge_codegen::CompileResources::default(),
        })
        .unwrap();
    assert!(optimized.function.code.len() < unoptimized.function.code.len());
    assert_eq!(
        backend
            .compile(&forge_codegen::FunctionRequest {
                input: forge_codegen::CompileInput::Function {
                    function: &function,
                    target: None
                },
                options: &off,
                abi: &abi,
                resources: &forge_codegen::CompileResources::default(),
            })
            .unwrap()
            .function
            .code,
        unoptimized.function.code
    );
    assert_eq!(
        plugin
            .compile(&forge_codegen::FunctionRequest {
                input: forge_codegen::CompileInput::Function {
                    function: &function,
                    target: None
                },
                options: &speed,
                abi: &abi,
                resources: &forge_codegen::CompileResources::default(),
            })
            .unwrap()
            .function
            .code,
        optimized.function.code
    );
    // O1 只由 const-fold 折叠这串加法；禁止该 pass 后代码应恢复为更多指令。
    // 既验证 wire 布局，也验证远端编译器确实消费配置。
    let o1 = forge_codegen::CompileOptions::speed(forge_opt::OptimizationLevel::O1);
    let disabled = o1.clone().with_optimizer(
        forge_codegen::OptimizerOptions::new()
            .with_disabled_passes(["const-fold".into()])
            .with_verify(forge_codegen::PassVerify::Error),
    );
    let enabled_code = backend
        .compile(&forge_codegen::FunctionRequest {
            input: forge_codegen::CompileInput::Function {
                function: &function,
                target: None,
            },
            options: &o1,
            abi: &abi,
            resources: &forge_codegen::CompileResources::default(),
        })
        .unwrap()
        .function
        .code;
    let disabled_code = backend
        .compile(&forge_codegen::FunctionRequest {
            input: forge_codegen::CompileInput::Function {
                function: &function,
                target: None,
            },
            options: &disabled,
            abi: &abi,
            resources: &forge_codegen::CompileResources::default(),
        })
        .unwrap()
        .function
        .code;
    assert!(disabled_code.len() > enabled_code.len());
    #[cfg(target_arch = "x86_64")]
    for code in [&enabled_code, &disabled_code] {
        let memory = ExecutableMemory::new(code).unwrap();
        // 独立预期为 1+…+8=36；无参数、无外部引用，内存覆盖整个调用期。
        let sum: unsafe extern "C" fn() -> i64 = unsafe { memory.get_fn(0) }.unwrap();
        assert_eq!(unsafe { sum() }, 36);
    }
    assert_eq!(
        backend
            .compile(&forge_codegen::FunctionRequest {
                input: forge_codegen::CompileInput::Function {
                    function: &function,
                    target: None
                },
                options: &o1,
                abi: &abi,
                resources: &forge_codegen::CompileResources::default(),
            })
            .unwrap()
            .function
            .code,
        enabled_code
    );
    let dir = repo_root().join("target/tmp/plugin-diagnostics");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let diagnostics = forge_codegen::DiagnosticOptions::new()
        .with_event_path(Some(path.to_str().unwrap().into()));
    let diagnostic_request = o1.clone().with_diagnostics(diagnostics);
    assert_eq!(
        backend
            .compile(&forge_codegen::FunctionRequest {
                input: forge_codegen::CompileInput::Function {
                    function: &function,
                    target: None
                },
                options: &diagnostic_request,
                abi: &abi,
                resources: &forge_codegen::CompileResources::default(),
            })
            .unwrap()
            .function
            .code,
        enabled_code
    );
    let events = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        events
            .lines()
            .filter(|line| line.contains("COMPILE-DONE"))
            .count(),
        1
    );
    assert!(events.lines().all(|line| line.contains("erased_sum")));
    // 下一次关闭诊断的请求不能继续向上一请求的路径写入。
    backend
        .compile(&forge_codegen::FunctionRequest {
            input: forge_codegen::CompileInput::Function {
                function: &function,
                target: None,
            },
            options: &o1,
            abi: &abi,
            resources: &forge_codegen::CompileResources::default(),
        })
        .unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), events);
    let invalid = o1.with_optimizer(
        forge_codegen::OptimizerOptions::new().with_disabled_passes(["typo".into()]),
    );
    assert!(
        backend
            .compile(&forge_codegen::FunctionRequest {
                input: forge_codegen::CompileInput::Function {
                    function: &function,
                    target: None
                },
                options: &invalid,
                abi: &abi,
                resources: &forge_codegen::CompileResources::default(),
            })
            .unwrap_err()
            .to_string()
            .contains("typo")
    );
}

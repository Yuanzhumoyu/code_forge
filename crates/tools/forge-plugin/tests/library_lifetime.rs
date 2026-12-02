//! 查询操作系统映射，验证真实库的最终拥有者及失败初始化清理。
//! 手工协议夹具具有独立 ISA/布局；本测试不执行其填充机器码。
#![cfg(all(
    feature = "plugins",
    any(windows, target_os = "linux", target_os = "macos")
))]

use forge_codegen::{
    CompileInput, CompileOptions, CompileResources, ExecutionResources, FunctionRequest, RelocKind,
    RelocationCapability, RuntimeCapability,
};
use forge_plugin::PluginLoader;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

type InitializeAction = Box<dyn FnOnce() -> Result<String, String>>;
thread_local! {
    static INITIALIZE_ACTION: RefCell<Option<InitializeAction>> = const { RefCell::new(None) };
    static INITIALIZE_RESULT: RefCell<Option<Result<String, String>>> = const { RefCell::new(None) };
}

unsafe extern "C" fn initialize_race() {
    // C 边界不允许宿主测试展开；将可观察结果留在当前初始化线程。
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let action = INITIALIZE_ACTION
            .with(|slot| slot.borrow_mut().take())
            .ok_or_else(|| "missing initialization action".to_string())?;
        action()
    }))
    .unwrap_or_else(|_| Err("initialization callback panicked".into()));
    INITIALIZE_RESULT.with(|slot| *slot.borrow_mut() = Some(result));
}

static SERIAL: Mutex<()> = Mutex::new(());

#[cfg(all(windows, target_env = "msvc"))]
fn fixture_linker() -> &'static Path {
    static LINKER: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    LINKER.get_or_init(|| {
        // 与下面不带 --target 的 rustc 同源：默认 target-libdir 指向该编译器宿主的库目录。
        // 取同一工具链的 bin，避免猜架构、搜索 PATH 或让 MSVC 链接器留下后台进程。
        let query = Command::new("rustc")
            .arg("--print=target-libdir")
            .output()
            .expect("查询夹具工具链的库目录");
        assert!(
            query.status.success(),
            "{}",
            String::from_utf8_lossy(&query.stderr)
        );
        let stdout = std::str::from_utf8(&query.stdout).expect("rustc 返回 UTF-8 路径");
        let lib = Path::new(stdout.trim_end_matches(['\r', '\n']));
        assert!(
            lib.is_absolute() && lib.ends_with("lib"),
            "异常库目录：{lib:?}"
        );
        let linker = lib.with_file_name("bin").join("rust-lld.exe");
        assert!(linker.is_file(), "缺少当前工具链的链接器：{linker:?}");
        linker
    })
}

fn fixture(label: &str) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    // TEMP/TMP 可由验证器设置；客体使用自己的 /tmp，不访问编译时的宿主工程路径。
    let directory = std::env::temp_dir()
        .join("plugin-library-lifetime")
        .join(format!("{}-{nonce}-{label}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let library = directory.join(format!(
        "{}lifetime_probe{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    if let Some(prebuilt) = std::env::var_os("FORGE_PLUGIN_LIFETIME_FIXTURE") {
        // 预构建输入由运行器显式提供并核对源码／ELF／依赖闭包；每例复制后独立加载，
        // 不依赖客体安装 rustc，也不让前一例的库模式或映射状态影响当前例。
        let prebuilt = PathBuf::from(prebuilt)
            .canonicalize()
            .expect("预构建插件路径必须有效");
        std::fs::copy(&prebuilt, &library).expect("复制预构建插件");
        std::fs::write(
            directory.join("fixture.txt"),
            prebuilt.to_string_lossy().as_bytes(),
        )
        .unwrap();
        return library.canonicalize().unwrap();
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap();
    let source = root.join("crates/tools/forge-plugin/tests/fixtures/protocol_probe.rs");
    std::fs::copy(&source, directory.join("protocol_probe.rs")).unwrap();
    let identity = Command::new("rustc").arg("-vV").output().unwrap();
    std::fs::write(directory.join("rustc.txt"), &identity.stdout).unwrap();
    assert!(identity.status.success());
    let mut compiler = Command::new("rustc");
    #[cfg(all(windows, target_env = "msvc"))]
    {
        // 仅钉住本机夹具的链接器；客体预构建分支已返回，其他平台沿用原参数。
        let linker = fixture_linker();
        compiler.arg(format!("-Clinker={}", linker.display()));
        std::fs::write(directory.join("linker.txt"), linker.to_str().unwrap()).unwrap();
    }
    let output = compiler
        .args(["--crate-type", "cdylib", "--edition", "2024"])
        .arg(&source)
        .arg("-o")
        .arg(&library)
        .env("TMP", &directory)
        .env("TEMP", &directory)
        .output()
        .unwrap();
    std::fs::write(directory.join("build.stdout"), &output.stdout).unwrap();
    std::fs::write(directory.join("build.stderr"), &output.stderr).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    library.canonicalize().unwrap()
}

#[cfg(windows)]
fn mapped(path: &Path) -> bool {
    // 此 API 只查询已装载模块；成功会临时增加引用，返回前立即释放，不能钉住库。
    match libloading::os::windows::Library::open_already_loaded(path) {
        Ok(library) => {
            drop(library);
            true
        }
        Err(_) => false,
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn mapped(path: &Path) -> bool {
    // NOLOAD 只查询当前链接名字空间，不装载缺失库；NOW 提供合法绑定模式。
    // 查询成功会增加引用，必须显式 close 后再观察最后一个业务拥有者的释放。
    match unsafe {
        libloading::os::unix::Library::open(Some(path), libc::RTLD_NOLOAD | libc::RTLD_NOW)
    } {
        Ok(library) => {
            library.close().expect("释放临时装载状态查询引用");
            true
        }
        Err(_) => false,
    }
}

fn record(library: &Path, name: &str, json: String) {
    std::fs::write(library.parent().unwrap().join(name), &json).unwrap();
    // 客体的可写临时目录随关机释放；将逐场景证据同时留在完整 libtest 捕获输出中。
    println!("PLUGIN-LIFETIME-EVIDENCE={json}");
}

enum Retained {
    Relocations(RelocationCapability),
    Runtime(RuntimeCapability),
    Execution(ExecutionResources),
}

impl Retained {
    fn check(&self) {
        match self {
            Self::Relocations(capability) => {
                let mut field = [0xa5; 4];
                capability
                    .patcher()
                    .unwrap()
                    .unwrap()
                    .encode(
                        &mut field,
                        RelocKind::absolute(4),
                        "",
                        0x1234,
                        forge_codegen::ir::Endianness::Big,
                    )
                    .unwrap();
                assert_eq!(field, 0x1234u32.to_be_bytes());
            }
            Self::Runtime(capability) => {
                let address = capability.resolve("probe_runtime").unwrap();
                // SAFETY: 夹具的 RuntimeCapability 保活库内对齐只读 u32，独立预期为 73。
                assert_eq!(unsafe { *(address as *const u32) }, 73);
            }
            Self::Execution(resources) => {
                // 释放临时克隆不能使原执行拥有者失效；最终映射查询验证其独立保活。
                drop(resources.clone());
            }
        }
    }
}

#[test]
fn final_runtime_encoder_or_execution_owner_controls_real_library_unload() {
    let _serial = SERIAL.lock().unwrap();
    let dll = fixture("owners");
    for order in [[0, 1, 2], [1, 2, 0], [2, 0, 1]] {
        assert!(!mapped(&dll));
        let mut loader = PluginLoader::new();
        let registry = forge_codegen::Registry::new();
        let plugin = unsafe { loader.load_plugin_into(&dll, &registry) }.unwrap();
        let backend = registry.lookup(plugin.name()).unwrap();
        let plugin_lifetime = std::sync::Arc::downgrade(&plugin);
        drop(plugin);
        drop(loader);
        drop(registry);
        assert!(mapped(&dll));
        let source =
            forge_codegen::ir::text::parse_module("define void @probe() { entry: ret void }")
                .unwrap();
        let artifact = backend
            .compile(&FunctionRequest {
                input: CompileInput::Function {
                    function: source.get_function(forge_codegen::ir::FuncRef::new(0)),
                    target: None,
                },
                options: &CompileOptions::off(),
                abi: &forge_abi::AbiRegistry::new(),
                resources: &CompileResources::default(),
            })
            .unwrap();
        drop(backend);
        assert!(plugin_lifetime.upgrade().is_none());
        assert!(mapped(&dll), "产物必须独立保活库，不依赖 LoadedPlugin");
        let mut retained = [
            Some(Retained::Relocations(artifact.relocations.clone())),
            Some(Retained::Runtime(artifact.runtime.clone())),
            Some(Retained::Execution(artifact.execution.clone())),
        ];
        drop(artifact);
        for (step, index) in order.into_iter().enumerate() {
            assert!(mapped(&dll));
            for owner in retained.iter().flatten() {
                owner.check();
            }
            drop(retained[index].take());
            assert_eq!(mapped(&dll), step != 2, "order={order:?}, step={step}");
        }
        record(
            &dll,
            &format!("order-{}{}{}.json", order[0], order[1], order[2]),
            format!("{{\"order\":{order:?},\"unloadedAfterFinalOwner\":true}}\n"),
        );
    }
}

#[test]
fn failed_initializer_releases_results_without_retaining_library_or_registration() {
    let _serial = SERIAL.lock().unwrap();
    for (fault, expected, count) in [
        (1, "initialization rejected", 2),
        (5, "元数据", 1),
        (6, "响应必须为空", 2),
        (7, "状态 2", 2),
    ] {
        let dll = fixture(&format!("initialization-{fault}"));
        let before = forge_codegen::pipeline::conv_registry::registry()
            .read()
            .unwrap()
            .encode_snapshot()
            .unwrap();
        let library = unsafe { libloading::Library::new(&dll) }.unwrap();
        let mode = unsafe { library.get::<unsafe extern "C" fn(u32)>(b"probe_mode") }.unwrap();
        unsafe {
            mode(fault);
        }
        let releases =
            unsafe { library.get::<unsafe extern "C" fn() -> u32>(b"probe_releases") }.unwrap();
        let registry = forge_codegen::Registry::new();
        let mut loader = PluginLoader::new();
        let error = unsafe { loader.load_plugin_into(&dll, &registry) }
            .err()
            .unwrap();
        assert!(error.contains(expected), "{error}");
        assert!(registry.lookup("protocol_probe").is_none());
        assert!(registry.target_entries().is_empty());
        let after = forge_codegen::pipeline::conv_registry::registry()
            .read()
            .unwrap()
            .encode_snapshot()
            .unwrap();
        assert_eq!(after, before);
        assert_eq!(unsafe { releases() }, count);
        drop(loader);
        drop(registry);
        drop(library);
        assert!(!mapped(&dll), "失败结果释放后不能残留插件拥有者");
        record(
            &dll,
            "initialization.json",
            format!(
                "{{\"fault\":{fault},\"resultsReleased\":{count},\"registryUnchanged\":true,\"unloaded\":true}}\n"
            ),
        );
    }
}

struct Winner;
impl forge_codegen::ErasedCompiler for Winner {
    fn name(&self) -> &str {
        "initialization_winner"
    }
    fn isa(&self) -> &str {
        "independent_winner_isa"
    }
    fn compile(
        &self,
        _: &FunctionRequest<'_>,
    ) -> Result<forge_codegen::CompiledArtifact, forge_codegen::IrError> {
        unreachable!("目录发布不能执行编译器")
    }
}

#[test]
fn initialization_rechecks_backend_and_abi_conflicts_before_publication() {
    let _serial = SERIAL.lock().unwrap();
    for abi_race in [false, true] {
        let dll = fixture(if abi_race { "abi-race" } else { "backend-race" });
        let original_abi = forge_codegen::pipeline::conv_registry::registry()
            .read()
            .unwrap()
            .clone();
        let original_snapshot = original_abi.encode_snapshot().unwrap();
        let registry = std::sync::Arc::new(forge_codegen::Registry::new());
        let callback_registry = registry.clone();
        INITIALIZE_ACTION.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                if abi_race {
                    let mut abi = forge_codegen::pipeline::conv_registry::registry()
                        .write()
                        .map_err(|e| e.to_string())?;
                    let mut winner = abi.rules("c").unwrap().clone();
                    winner.name = "protocol_probe_cc".into();
                    winner.revision = Some(forge_abi::AbiRevision::new("initialization-winner")?);
                    abi.insert_rules(winner).map_err(|e| e.to_string())?;
                    abi.encode_snapshot().map_err(|e| e.to_string())
                } else {
                    callback_registry.register_backend(
                        std::sync::Arc::new(Winner),
                        &["protocol-probe".into()],
                    )?;
                    Ok(String::new())
                }
            }))
        });
        let library = unsafe { libloading::Library::new(&dll) }.unwrap();
        let hook = unsafe {
            library.get::<unsafe extern "C" fn(Option<unsafe extern "C" fn()>)>(
                b"probe_initialize_hook",
            )
        }
        .unwrap();
        let releases =
            unsafe { library.get::<unsafe extern "C" fn() -> u32>(b"probe_releases") }.unwrap();
        unsafe {
            hook(Some(initialize_race));
        }
        let mut loader = PluginLoader::new();
        let error = unsafe { loader.load_plugin_into(&dll, &registry) }
            .err()
            .unwrap();
        let expected = INITIALIZE_RESULT
            .with(|slot| slot.borrow_mut().take())
            .unwrap()
            .unwrap();
        assert!(INITIALIZE_ACTION.with(|slot| slot.borrow().is_none()));
        assert!(registry.lookup("protocol_probe").is_none());
        let after = forge_codegen::pipeline::conv_registry::registry()
            .read()
            .unwrap()
            .encode_snapshot()
            .unwrap();
        if abi_race {
            assert!(error.contains("不能覆盖"), "{error}");
            assert_eq!(after, expected, "失败不得改变初始化期间的 ABI 胜者");
            assert!(registry.target_entries().is_empty());
        } else {
            assert!(error.contains("冲突"), "{error}");
            assert_eq!(after, original_snapshot);
            assert_eq!(
                registry
                    .backend_for_target("protocol-probe64-none")
                    .unwrap()
                    .name(),
                "initialization_winner"
            );
            assert_eq!(registry.target_entries().len(), 1);
        }
        assert_eq!(
            unsafe { releases() },
            2,
            "最终提交错误仍须释放元数据与初始化结果"
        );
        *forge_codegen::pipeline::conv_registry::registry()
            .write()
            .unwrap() = original_abi;
        unsafe {
            hook(None);
        }
        // 同一 loader 在失败后仍可正常加载，不保留失败插件拥有者或占用注册位置。
        let retry_registry = forge_codegen::Registry::new();
        let plugin = unsafe { loader.load_plugin_into(&dll, &retry_registry) }.unwrap();
        assert!(retry_registry.lookup("protocol_probe").is_some());
        drop(plugin);
        drop(loader);
        drop(retry_registry);
        drop(registry);
        drop(library);
        assert!(!mapped(&dll));
        record(
            &dll,
            "race.json",
            format!(
                "{{\"abiRace\":{abi_race},\"winnerPreserved\":true,\"failedResultsReleased\":2,\"retryPassed\":true,\"unloaded\":true}}\n"
            ),
        );
    }
}

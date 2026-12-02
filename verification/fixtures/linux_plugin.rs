//! 现成Linux动态库的真实宿主验证；构建器显式提供路径，测试不在客体重新运行Cargo。
use forge_codegen::ir::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};
use forge_codegen::{CompileInput, CompileOptions, CompileResources, FunctionRequest};
use forge_isa_runtime::mem::ExecutableMemory;
use forge_plugin::PluginLoader;
use std::path::Path;

#[path = "linux_plugin_resources.rs"]
mod resources;

fn library() -> &'static Path {
    Path::new("/plugins/libforge_plugin_fixture.so")
}

#[test]
fn real_library_publishes_current_protocol_and_target() {
    let mut loader = PluginLoader::new();
    let registry = forge_codegen::Registry::new();
    // 驱动只打包按固定输入构建且核对摘要的受信任插件。
    let plugin = unsafe { loader.load_plugin_into(library(), &registry) }.unwrap();
    assert_eq!(plugin.name(), "demoplugin");
    assert_eq!(plugin.metadata().isa, "x86_64");
    assert_eq!(forge_codegen::PLUGIN_ABI_VERSION, 36);
    assert_eq!(
        registry
            .backend_for_target("demoplugin64-unknown-none")
            .unwrap()
            .name(),
        "demoplugin"
    );
}

#[test]
fn both_options_execute_after_loader_registry_and_backend_release() {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let mut loader = PluginLoader::new();
        let registry = forge_codegen::Registry::new();
        let plugin = unsafe { loader.load_plugin_into(library(), &registry) }.unwrap();
        let backend = registry.lookup("demoplugin").unwrap();
        let mut builder = FunctionBuilder::new(
            "linux_plugin_owned_result",
            TypeContext::new(),
            FunctionSignature::new(&[], &[TypeId::I64]),
        );
        builder.create_entry_block();
        let object = builder.alloca_aligned(TypeId::I64, 1, 64);
        let value = builder.constant(42i64);
        builder.store(value, object);
        let result = builder.load(object, TypeId::I64);
        builder.ret(&[result]);
        let function = builder.finish().unwrap();
        let abi = forge_codegen::pipeline::conv_registry::registry()
            .read()
            .unwrap()
            .clone();
        drop(plugin);
        drop(loader);
        drop(registry);
        let artifact = backend
            .compile(&FunctionRequest {
                input: CompileInput::Function {
                    function: &function,
                    target: None,
                },
                options: &options,
                abi: &abi,
                resources: &CompileResources::default(),
            })
            .unwrap();
        artifact.validate().unwrap();
        assert!(artifact.function.relocations.is_empty());
        if options == CompileOptions::off() {
            assert!(
                artifact
                    .function
                    .stack_objects
                    .iter()
                    .any(|object| object.align == 64)
            );
        }
        drop(backend);
        let memory = ExecutableMemory::new(&artifact.function.code).unwrap();
        // 已验证整数返回、无外部重定位；映射和远端产物在完整调用期间存活。
        let entry: unsafe extern "C" fn() -> i64 = unsafe { memory.get_fn(0).unwrap() };
        assert_eq!(unsafe { entry() }, 42);
        drop(memory);
        drop(artifact);
    }
}

#[test]
fn missing_protocol_does_not_publish_partial_state() {
    let mut loader = PluginLoader::new();
    let registry = forge_codegen::Registry::new();
    // 客体运行库可加载但不是Forge插件，拒绝后同一注册表仍可正常发布真实插件。
    let error = unsafe { loader.load_plugin_into(Path::new("/lib/libc.so"), &registry) }
        .err()
        .unwrap();
    assert!(error.contains("__forge_plugin_abi_version"), "{error}");
    assert!(registry.lookup("demoplugin").is_none());
    unsafe { loader.load_plugin_into(library(), &registry) }.unwrap();
    assert_eq!(registry.lookup("demoplugin").unwrap().isa(), "x86_64");
}

#[test]
fn conflicting_load_preserves_the_original_backend() {
    let mut loader = PluginLoader::new();
    let registry = forge_codegen::Registry::new();
    unsafe { loader.load_plugin_into(library(), &registry) }.unwrap();
    let original = registry.lookup("demoplugin").unwrap();
    assert!(unsafe { loader.load_plugin_into(library(), &registry) }.is_err());
    let current = registry.lookup("demoplugin").unwrap();
    assert!(std::sync::Arc::ptr_eq(&original, &current));
}

#[test]
fn concurrent_requests_preserve_each_remote_result() {
    let mut loader = PluginLoader::new();
    let registry = forge_codegen::Registry::new();
    unsafe { loader.load_plugin_into(library(), &registry) }.unwrap();
    let backend = registry.lookup("demoplugin").unwrap();
    let abi = forge_codegen::pipeline::conv_registry::registry()
        .read()
        .unwrap()
        .clone();
    drop(loader);
    drop(registry);
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for worker in 0..4 {
            let backend = &backend;
            let abi = &abi;
            let start = &start;
            workers.push(scope.spawn(move || {
                start.wait();
                for round in 0..8 {
                    let expected = worker * 100 + round;
                    let mut builder = FunctionBuilder::new(
                        "concurrent_plugin_result",
                        TypeContext::new(),
                        FunctionSignature::new(&[], &[TypeId::I64]),
                    );
                    builder.create_entry_block();
                    let value = builder.constant(expected);
                    builder.ret(&[value]);
                    let function = builder.finish().unwrap();
                    let artifact = backend
                        .compile(&FunctionRequest {
                            input: CompileInput::Function {
                                function: &function,
                                target: None,
                            },
                            options: &CompileOptions::off(),
                            abi,
                            resources: &CompileResources::default(),
                        })
                        .unwrap();
                    artifact.validate().unwrap();
                    assert!(artifact.function.relocations.is_empty());
                    let memory = ExecutableMemory::new(&artifact.function.code).unwrap();
                    // 各线程的无参数整数函数无导入，映射和远端结果分别持有至调用结束。
                    let entry: unsafe extern "C" fn() -> i64 = unsafe { memory.get_fn(0).unwrap() };
                    assert_eq!(unsafe { entry() }, expected);
                }
            }));
        }
        for worker in workers {
            worker.join().unwrap();
        }
    });
}

//! 注册名只负责发现；目标契约和 ABI 查找必须使用实际 ISA。
use super::*;

#[test]
fn named_plugin_uses_its_isa_for_compilation_and_link_contracts() {
    let _serial = SERIAL.lock().unwrap();
    let resources = resources();
    let registry = Registry::new();
    let plugin = Arc::new(LoadedPlugin {
        metadata: PluginMetadata {
            name: "vendor_codegen".into(),
            isa: "x86_64".into(),
            targets: vec!["vendor32".into()],
            rules: String::new(),
            binding: String::new(),
        },
        connection: connection(Arc::new(())),
    });
    let lifetime = Arc::downgrade(&plugin);
    registry
        .register_backend(
            Arc::new(PluginBackend {
                plugin: plugin.clone(),
            }),
            &plugin.metadata.targets,
        )
        .unwrap();
    let compiler = registry
        .backend_for_target("vendor32-unknown-none")
        .unwrap();
    assert_eq!(compiler.name(), "vendor_codegen");
    assert_eq!(compiler.isa(), "x86_64");
    drop(plugin);
    drop(registry);
    assert!(lifetime.upgrade().is_some());

    let source =
        forge_codegen::ir::text::parse_module("define sysv64 void @empty() { entry: ret void }")
            .unwrap();
    let abi = forge_abi::builtin::registry().unwrap();
    assert!(abi.binding(compiler.name(), "sysv64").is_none());
    assert!(abi.binding(compiler.isa(), "sysv64").is_some());
    let artifact = compiler
        .compile(&FunctionRequest {
            input: CompileInput::Module {
                module: &source,
                entry: forge_codegen::ir::FuncRef::new(0),
            },
            options: &CompileOptions::off(),
            abi: &abi,
            resources: &resources,
        })
        .unwrap();
    assert_eq!(artifact.function.target.isa(), compiler.isa());
    assert_eq!(
        *artifact.object_link,
        abi.link_tables(compiler.isa()).unwrap()
    );
    assert!(!artifact.object_link.is_empty());
    drop(compiler);
    assert!(lifetime.upgrade().is_none());
    // 产物继续拥有远端结果；目录与编译适配器释放不提前撤销能力。
    assert_eq!(RELEASES.load(Ordering::SeqCst), 0);
    drop(artifact);
    assert_eq!(RELEASES.load(Ordering::SeqCst), 1);
}

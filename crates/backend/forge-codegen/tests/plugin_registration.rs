//! 验证发布事务跨越后端、目标前缀、规则及绑定四类可观察状态。
use forge_codegen::pipeline::conv_registry;
use forge_codegen::{CompiledArtifact, IrError, Registry};
use forge_codegen::{ErasedCompiler, FunctionRequest};
use std::sync::Arc;

struct Backend(&'static str);
impl ErasedCompiler for Backend {
    fn name(&self) -> &str {
        self.0
    }

    fn isa(&self) -> &str {
        self.0
    }

    fn compile(&self, _: &FunctionRequest<'_>) -> Result<CompiledArtifact, IrError> {
        unreachable!("发布过程不能执行后端编译")
    }
}

#[test]
fn invalid_abi_leaves_all_four_indexes_unchanged() {
    let registry = Registry::new();
    let err = conv_registry::register_plugin_backend(
        &registry,
        Arc::new(Backend("txn_bad_abi")),
        &["txn-bad-abi".into()],
        "name = \"txn_bad_abi_cc\"\nparent = \"c\"\n",
        "isa = \"txn_bad_abi\"\nconv = \"missing_cc\"\n[pools]\n",
    )
    .unwrap_err();
    assert!(err.contains("missing_cc"));
    assert!(!registry.contains("txn_bad_abi"));
    assert!(registry.target_entries().is_empty());
    let abi = conv_registry::registry().read().unwrap();
    assert!(abi.rules("txn_bad_abi_cc").is_none());
    assert!(abi.binding("txn_bad_abi", "missing_cc").is_none());
}

#[test]
fn target_conflict_does_not_publish_otherwise_valid_abi() {
    let registry = Registry::new();
    registry
        .register_backend(Arc::new(Backend("original")), &["shared".into()])
        .unwrap();
    assert!(
        conv_registry::register_plugin_backend(
            &registry,
            Arc::new(Backend("txn_conflict")),
            &["shared64".into()],
            "name = \"txn_conflict_cc\"\nparent = \"c\"\n",
            "isa = \"txn_conflict\"\nconv = \"txn_conflict_cc\"\n[pools]\n",
        )
        .is_err()
    );
    assert!(!registry.contains("txn_conflict"));
    assert_eq!(
        registry.backend_for_target("shared64-none").unwrap().name(),
        "original"
    );
    let abi = conv_registry::registry().read().unwrap();
    assert!(abi.rules("txn_conflict_cc").is_none());
    assert!(abi.binding("txn_conflict", "txn_conflict_cc").is_none());
}

#[test]
fn successful_publication_exposes_all_four_indexes() {
    let registry = Registry::new();
    conv_registry::register_plugin_backend(
        &registry,
        Arc::new(Backend("txn_valid")),
        &["txn-valid64".into()],
        "name = \"txn_valid_cc\"\nparent = \"c\"\n",
        "isa = \"txn_valid\"\nconv = \"txn_valid_cc\"\n[pools]\n",
    )
    .unwrap();
    assert_eq!(
        registry
            .backend_for_target("txn-valid64-none")
            .unwrap()
            .name(),
        "txn_valid"
    );
    assert_eq!(registry.lookup("txn_valid").unwrap().name(), "txn_valid");
    let abi = conv_registry::registry().read().unwrap();
    assert!(abi.rules("txn_valid_cc").is_some());
    assert!(abi.binding("txn_valid", "txn_valid_cc").is_some());
}

//! 使用真实生产源码读取器验证守卫不能因早期测试项而漏掉后续实现。
#[path = "common/abi_usage.rs"]
mod abi_usage;
#[path = "common/dense_maps.rs"]
mod dense_maps;
#[path = "common/production_source.rs"]
mod production_source;
#[path = "common/trace_calls.rs"]
mod trace_calls;
use syn::visit::Visit;

#[derive(Default)]
struct Declarations(Vec<String>);

impl<'ast> Visit<'ast> for Declarations {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.0.push(item.sig.ident.to_string());
        syn::visit::visit_item_fn(self, item);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.0.push(item.sig.ident.to_string());
        syn::visit::visit_impl_item_fn(self, item);
    }
}

#[test]
fn production_after_test_items_remains_visible() {
    let file = production_source::parse(
        r#"
        #[cfg(test)] mod tests { fn fixture() {} }
        #[cfg(test)] use crate::test_helper;
        fn before() {}
        #[test] fn test_function() {}
        mod implementation {
            #[cfg(test)] fn helper() {}
            fn after() {}
        }
        struct Impl;
        impl Impl {
            #[cfg(test)] fn test_method() {}
            fn production_method() {}
        }
        fn last() {}
        "#,
    )
    .unwrap();
    let mut names = Declarations::default();
    names.visit_file(&file);
    assert_eq!(names.0, ["before", "after", "production_method", "last"]);
    let test_file = production_source::parse("#![cfg(test)] fn fixture() {}").unwrap();
    assert!(test_file.items.is_empty());
    assert!(production_source::parse("fn broken(").is_err());
}

#[test]
fn actual_early_test_declarations_do_not_hide_dwarf_implementation() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let file =
        production_source::read(&root.join("crates/tools/forge-rustc/src/dwarf/die.rs")).unwrap();
    let mut names = Declarations::default();
    names.visit_file(&file);
    // DIE 写入器在生产 impl 之前声明测试专用的 EncodedUnit::offset。
    // 直接核对现行生产声明，避免已删除的环境诊断查询决定源码是否可见。
    for method in ["new", "reserve", "define", "finish"] {
        assert!(
            names.0.iter().any(|name| name == method),
            "真实 DIE 方法 {method} 必须可见"
        );
    }
    assert!(!names.0.iter().any(|name| name == "offset"));
}

#[test]
fn dense_tables_use_type_paths_and_ignore_test_fixtures() {
    let file = production_source::parse(
        r#"
        #[cfg(test)] mod tests { type Table = HashMap<Inst, ()>; }
        /// HashMap<Value, ()> is only documentation.
        type Production = std::collections::HashMap<
            forge_ir::Inst,
            ()
        >;
        type OtherHandle = HashMap<ValueId, ()>;
        type Register = HashMap<XReg, ()>;
        type BlockTable = HashMap<Block, ()>;
        fn uses_local_type() { let table: HashMap<Value, ()>; }
    "#,
    )
    .unwrap();
    assert_eq!(dense_maps::keys(&file), ["Inst", "Block", "Value"]);
}

#[test]
fn declarations_and_documentation_do_not_satisfy_abi_consumption() {
    let file = production_source::parse(
        r#"
        /// AbiEdges Classifier::new() plan_for_signature()
        fn plan_for_signature() {}
        const NOTE: &str = "AbiEdges";
        #[cfg(test)] fn fixture(edges: &AbiEdges) { Classifier::new(); }
    "#,
    )
    .unwrap();
    let usage = abi_usage::scan(&file);
    assert!(!usage.engine && !usage.classifier && !usage.edges);
    let file = production_source::parse(
        r#"
        fn consumes(edges: &crate::plan::AbiEdges) {
            crate::Classifier::new();
            crate::plan_for_signature
                ();
        }
    "#,
    )
    .unwrap();
    let usage = abi_usage::scan(&file);
    assert!(usage.engine && usage.classifier && usage.edges);
}

#[test]
fn trace_calls_require_queries_or_consumed_option_mappings() {
    let file = production_source::parse(
        r#"
        /// FORGE_TRACE_DOCUMENTED
        const NOTE: &str = "FORGE_TRACE_UNUSED";
        const UNUSED: &[(&str, Trace)] = &[("FORGE_TRACE_UNUSED_MAP", Trace::Live)];
        #[cfg(test)] fn fixture() { trace_enabled("TEST"); }
        fn implementation(mut value: impl FnMut(&str) -> bool) {
            crate::trace::trace_enabled
                ("DW");
            diagnostics::knob("FORGE_TRACE_ABI");
            std::env::var_os("FORGE_TRACE_IR");
            eprintln!("FORGE_TRACE_HINT");
            for (old, new) in [("FORGE_TRACE_REMOVED", "FORGE_TRACE_REPLACEMENT")] {
                if value(old) { panic!("{new}"); }
            }
            let mut traces = Vec::new();
            for (name, trace) in [("FORGE_TRACE_LIVE", Trace::Live)] {
                if value(name) { traces.push(trace); }
            }
            for (name, trace) in [("FORGE_TRACE_UNREAD", Trace::Live)] {
                traces.push(trace);
            }
        }
    "#,
    )
    .unwrap();
    assert_eq!(
        trace_calls::names(&file),
        [
            "FORGE_TRACE_ABI",
            "FORGE_TRACE_DW",
            "FORGE_TRACE_IR",
            "FORGE_TRACE_LIVE",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    );
}

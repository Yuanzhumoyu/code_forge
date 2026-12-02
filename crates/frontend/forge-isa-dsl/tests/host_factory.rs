//! 宿主工厂属于宏调用 crate，不能被公共运行时路径改写吞掉。
use forge_isa_dsl::{ExpandOptions, Parts, expand_file, parse_macro_args};

const SPEC: &str = "crates/backend/forge-codegen/tests/isa/demo16.toml";

#[test]
fn default_target_factory_is_independent_and_preserves_external_paths() {
    let args = parse_macro_args(quote::quote! {
        "demo.toml", default_abi_target = "crate::platform::compile_target"
    })
    .unwrap();
    assert_eq!(
        args.opts.default_abi_target.as_deref(),
        Some("crate::platform::compile_target")
    );
    let mut opts = ExpandOptions {
        spec_tests: false,
        ..args.opts
    };
    let code = expand_file(SPEC, &opts).unwrap();
    syn::parse2::<syn::File>(code.clone()).unwrap();
    let code: String = code.to_string().split_whitespace().collect();
    assert!(
        code.contains("usecrate::platform::compile_targetas__forge_default_abi_target_factory;")
    );
    assert!(code.contains("fndefault_abi_target(&self)"));
    assert!(!code.contains("fnhost_abi(&self)"));
    assert!(!code.contains("forge_isa_runtime::platform::compile_target"));
    opts.default_abi_target = Some("bad::<".into());
    assert!(
        expand_file(SPEC, &opts)
            .unwrap_err()
            .contains("default_abi_target factory path")
    );
    opts.default_abi_target = Some("crate::platform::compile_target".into());
    opts.parts = Parts::from_names(&["encode".into()]).unwrap();
    assert!(
        expand_file(SPEC, &opts)
            .unwrap_err()
            .contains("requires the tm part")
    );
}

#[test]
fn runtime_factory_is_independent_and_preserves_external_paths() {
    let args = parse_macro_args(quote::quote! {
        "demo.toml", runtime_symbols = "crate::platform::symbols"
    })
    .unwrap();
    assert_eq!(
        args.opts.runtime_symbols.as_deref(),
        Some("crate::platform::symbols")
    );
    let mut opts = ExpandOptions {
        spec_tests: false,
        ..args.opts
    };
    let code = expand_file(SPEC, &opts).unwrap();
    syn::parse2::<syn::File>(code.clone()).unwrap();
    let code: String = code.to_string().split_whitespace().collect();
    assert!(code.contains("usecrate::platform::symbolsas__forge_runtime_symbols_factory;"));
    assert!(code.contains("fnruntime_symbols(&self)"));
    assert!(!code.contains("forge_isa_runtime::platform::symbols"));
    opts.runtime_symbols = Some("bad::<".into());
    assert!(
        expand_file(SPEC, &opts)
            .unwrap_err()
            .contains("runtime_symbols factory path")
    );
    opts.runtime_symbols = Some("crate::platform::symbols".into());
    opts.parts = Parts::from_names(&["encode".into()]).unwrap();
    assert!(
        expand_file(SPEC, &opts)
            .unwrap_err()
            .contains("requires the tm part")
    );
}

#[test]
fn factory_path_is_preserved_and_requires_a_machine() {
    let args = parse_macro_args(quote::quote! {
        "demo.toml", host_abi = "crate::platform::reference"
    })
    .unwrap();
    assert_eq!(
        args.opts.host_abi.as_deref(),
        Some("crate::platform::reference")
    );
    let mut opts = ExpandOptions {
        spec_tests: false,
        host_abi: args.opts.host_abi,
        ..ExpandOptions::new()
    };
    let code = expand_file(SPEC, &opts).unwrap();
    syn::parse2::<syn::File>(code.clone()).unwrap();
    let code: String = code.to_string().split_whitespace().collect();
    assert!(code.contains("usecrate::platform::referenceas__forge_host_abi_factory;"));
    assert!(code.contains("fnhost_abi(&self)"));
    assert!(!code.contains("forge_isa_runtime::platform::reference"));
    opts.host_abi = Some("bad::<".into());
    assert!(
        expand_file(SPEC, &opts)
            .unwrap_err()
            .contains("host_abi factory path")
    );
    opts.host_abi = Some("crate::platform::reference".into());
    opts.parts = Parts::from_names(&["encode".into()]).unwrap();
    assert!(
        expand_file(SPEC, &opts)
            .unwrap_err()
            .contains("requires the tm part")
    );
}

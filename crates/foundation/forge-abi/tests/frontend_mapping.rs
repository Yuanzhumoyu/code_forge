//! 映射来自绑定：自定义前端、ISA、位宽与目标不需要核心枚举。
use forge_abi::{AbiRegistry, builtin};

fn registry() -> AbiRegistry {
    let mut registry = AbiRegistry::new();
    registry.insert_rules_toml("name = 'native'\n").unwrap();
    registry.insert_binding_toml(r#"
isa = "tiny"
conv = "native"
frontend = [
  { frontend = "rustc", abi = "Rust", targets = ["tiny8-*-none", "tiny16-*-be-*", "tiny32-unknown-os"] },
  { frontend = "language", abi = "custom", targets = ["*"] },
]
[pools]
"#).unwrap();
    registry
}

#[test]
fn arbitrary_target_and_frontend_are_binding_data() {
    let registry = registry();
    for target in [
        "tiny8-unknown-none",
        "tiny16-vendor-be-elf",
        "tiny32-unknown-os",
    ] {
        assert_eq!(
            registry
                .resolve_frontend("tiny", target, "rustc", "Rust")
                .unwrap(),
            "native"
        );
    }
    assert_eq!(
        registry
            .resolve_frontend("tiny", "any-target", "language", "custom")
            .unwrap(),
        "native"
    );
    // * 只匹配其所在位置，前缀、后缀、命名空间与大小写都不是模糊别名。
    for (isa, target, frontend, abi) in [
        ("other", "tiny8-x-none", "rustc", "Rust"),
        ("tiny", "tiny8-x-none-extra", "rustc", "Rust"),
        ("tiny", "prefix-tiny8-x-none", "rustc", "Rust"),
        ("tiny", "tiny16-vendor-le-elf", "rustc", "Rust"),
        ("tiny", "tiny8-x-none", "language", "Rust"),
        ("tiny", "tiny8-x-none", "rustc", "rust"),
    ] {
        assert!(
            registry
                .resolve_frontend(isa, target, frontend, abi)
                .is_err()
        );
    }
}

#[test]
fn system_default_is_separate_from_explicit_convention() {
    let registry = builtin::registry().unwrap();
    for (target, abi, expected) in [
        ("x86_64-pc-windows-msvc", "C", "win64"),
        ("x86_64-pc-windows-msvc", "Rust", "rust"),
        ("x86_64-pc-windows-msvc", "sysv64", "sysv64"),
        ("x86_64-unknown-linux-gnu", "C", "sysv64"),
        ("x86_64-unknown-linux-gnu", "Rust", "sysv64"),
        ("x86_64-unknown-linux-gnu", "win64", "win64"),
    ] {
        assert_eq!(
            registry
                .resolve_frontend("x86_64", target, "rustc", abi)
                .unwrap(),
            expected
        );
    }
    // 相同 ISA 不能遮掩未声明系统、ABI 或指针模型。
    for (target, abi) in [
        ("x86_64-unknown-other", "C"),
        ("x86_64-unknown-linux-gnux32", "C"),
        ("x86_64-pc-windows-msvc", "vectorcall"),
    ] {
        assert!(
            registry
                .resolve_frontend("x86_64", target, "rustc", abi)
                .is_err()
        );
    }
    assert!(
        registry
            .resolve_frontend("riscv64", "riscv64imac-unknown-none-elf", "rustc", "C")
            .is_err()
    );
}

#[test]
fn distribution_default_environments_have_explicit_ir_mappings() {
    let registry = builtin::registry().unwrap();
    for target in [
        "x86_64-unknown-linux-gnu",
        "x86_64-unknown-linux-musl",
        "x86_64-apple-darwin",
        "x86_64-unknown-freebsd",
        "x86_64-unknown-netbsd",
        "x86_64-unknown-openbsd",
        "x86_64-unknown-dragonfly",
        "x86_64-linux-android",
    ] {
        assert_eq!(
            registry
                .resolve_frontend("x86_64", target, "forge-ir", "c")
                .unwrap(),
            "sysv64"
        );
    }
    assert_eq!(
        registry
            .resolve_frontend("arm64", "aarch64-linux-android", "forge-ir", "c")
            .unwrap(),
        "aapcs64"
    );
    // A64 的数据端序变体复用 AAPCS64；ILP32 等未声明指针模型不能被前缀接纳。
    for target in [
        "aarch64-unknown-linux-gnu",
        "aarch64_be-unknown-linux-gnu",
        "aarch64_be-unknown-linux-musl",
    ] {
        for (frontend, abi) in [("forge-ir", "c"), ("rustc", "C"), ("rustc", "Rust")] {
            assert_eq!(
                registry
                    .resolve_frontend("arm64", target, frontend, abi)
                    .unwrap(),
                "aapcs64"
            );
        }
    }
    for target in [
        "aarch64_be-unknown-linux-gnu_ilp32",
        "aarch64_be-unknown-other-gnu",
        "aarch64_be-unknown-linux-gnu-extra",
    ] {
        assert!(
            registry
                .resolve_frontend("arm64", target, "rustc", "C")
                .is_err()
        );
    }
    // 完整目标限定仍保留，不按相似系统名或不同指针模型猜测。
    for target in [
        "x86_64-unknown-linux-gnux32",
        "x86_64-apple-darwin-extra",
        "other-unknown-freebsd",
    ] {
        assert!(
            registry
                .resolve_frontend("x86_64", target, "forge-ir", "c")
                .is_err()
        );
    }
}

#[test]
fn overlapping_bindings_do_not_prefer_more_specific_pattern() {
    let mut registry = registry();
    registry.insert_rules_toml("name = 'second'\n").unwrap();
    registry
        .insert_binding_toml(
            r#"
isa = "tiny"
conv = "second"
frontend = [{ frontend = "rustc", abi = "Rust", targets = ["tiny8-unknown-none"] }]
[pools]
"#,
        )
        .unwrap();
    assert!(
        registry
            .resolve_frontend("tiny", "tiny8-unknown-none", "rustc", "Rust")
            .unwrap_err()
            .to_string()
            .contains("歧义")
    );
    assert_eq!(
        registry
            .resolve_frontend("tiny", "tiny16-x-be-elf", "rustc", "Rust")
            .unwrap(),
        "native"
    );
}

#[test]
fn mappings_share_binding_transaction_and_snapshot() {
    let mut registry = registry();
    let snapshot = registry.clone();
    let rules = "name = 'plugin_cc'\n";
    let binding = r#"
isa = "external32"
conv = "plugin_cc"
frontend = [{ frontend = "rustc", abi = "Rust", targets = ["external32-vendor-none"] }]
[pools]
"#;
    drop(registry.prepare_extension(rules, binding).unwrap());
    assert!(
        registry
            .resolve_frontend("external32", "external32-vendor-none", "rustc", "Rust")
            .is_err()
    );
    registry
        .prepare_extension(rules, binding)
        .unwrap()
        .publish();
    assert_eq!(
        registry
            .resolve_frontend("external32", "external32-vendor-none", "rustc", "Rust")
            .unwrap(),
        "plugin_cc"
    );
    assert!(
        snapshot
            .resolve_frontend("external32", "external32-vendor-none", "rustc", "Rust")
            .is_err()
    );
}

#[test]
fn mapping_requires_explicit_target_scope() {
    let mut registry = registry();
    for targets in ["[]", "['']"] {
        let binding = format!(
            "isa = 'other'\nconv = 'native'\nfrontend = [{{ frontend = 'rustc', abi = 'Rust', targets = {targets} }}]\n[pools]\n"
        );
        assert!(registry.insert_binding_toml(&binding).is_err());
    }
}

#[test]
fn scoped_resolution_uses_binding_data_and_preserves_explicit_names() {
    let registry = builtin::registry().unwrap();
    let linux = registry
        .clone()
        .with_target(Some("x86_64-unknown-linux-gnu".into()), "forge-ir");
    let windows = registry
        .clone()
        .with_target(Some("x86_64-pc-windows-msvc".into()), "forge-ir");
    assert_eq!(linux.resolve_conv("x86_64", "c").unwrap(), "sysv64");
    assert_eq!(windows.resolve_conv("x86_64", "c").unwrap(), "win64");
    assert_eq!(linux.resolve_conv("x86_64", "win64").unwrap(), "win64");
    assert_eq!(windows.resolve_conv("x86_64", "sysv64").unwrap(), "sysv64");
    assert_eq!(
        linux
            .with_target(None, "forge-ir")
            .resolve_conv("x86_64", "c")
            .unwrap(),
        registry.resolve_conv("x86_64", "c").unwrap()
    );
    let unknown = registry.with_target(Some("tiny8-vendor-system".into()), "forge-ir");
    assert!(unknown.resolve_conv("x86_64", "c").is_err());
}

#[test]
fn scoped_extension_preserves_environment_and_does_not_need_dummy_alias_rules() {
    let mut registry = registry().with_target(Some("tiny8-unknown-none".into()), "language");
    assert!(registry.rules("custom").is_none());
    assert!(registry.declares_convention("custom"));
    assert_eq!(registry.resolve_conv("tiny", "custom").unwrap(), "native");
    registry.prepare_extension("", "").unwrap().publish();
    assert_eq!(registry.resolve_conv("tiny", "custom").unwrap(), "native");
    assert!(
        !registry
            .with_target(None, "language")
            .declares_convention("custom")
    );
}

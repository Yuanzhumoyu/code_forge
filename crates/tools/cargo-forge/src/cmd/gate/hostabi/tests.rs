use super::*;

fn sample() -> Cfgs {
    let mut cfgs = Cfgs::default();
    cfgs.values
        .insert("target_arch".into(), vec!["aarch64".into()]);
    cfgs.values.insert("target_os".into(), vec!["macos".into()]);
    cfgs.values
        .insert("target_pointer_width".into(), vec!["64".into()]);
    cfgs.values.insert("target_env".into(), vec!["".into()]);
    cfgs.bare.insert("unix".into());
    cfgs
}

#[test]
fn evaluates_nested_cfg_expressions() {
    let cfgs = sample();
    assert!(
        evaluate(
            "all(target_arch = \"aarch64\", target_os = \"macos\")",
            &cfgs
        )
        .unwrap()
    );
    assert!(
        !evaluate(
            "all(target_arch = \"x86_64\", target_os = \"macos\")",
            &cfgs
        )
        .unwrap()
    );
    assert!(evaluate("any(target_os = \"linux\", target_os = \"macos\")", &cfgs).unwrap());
    assert!(evaluate("not(target_os = \"windows\")", &cfgs).unwrap());
    assert!(evaluate("unix", &cfgs).unwrap());
    assert!(
        evaluate(
            "all(target_pointer_width = \"64\", any(unix, target_os = \"windows\"))",
            &cfgs
        )
        .unwrap()
    );
    // manifest 里 arm64 的 Linux 条件：在 macOS 上不成立。
    assert!(
        !evaluate(
            "all(target_arch = \"aarch64\", target_pointer_width = \"64\", \
             any(all(target_os = \"linux\", any(target_env = \"gnu\", target_env = \"musl\")), \
             target_os = \"android\"))",
            &cfgs
        )
        .unwrap()
    );
}

#[test]
fn rejects_malformed_expressions() {
    let cfgs = sample();
    assert!(evaluate("all(", &cfgs).is_err());
    assert!(evaluate("not(a, b)", &cfgs).is_err());
    assert!(evaluate("target_os = macos", &cfgs).is_err());
    assert!(evaluate("unix) trailing", &cfgs).is_err());
}

#[test]
fn repository_manifest_is_readable_and_parses() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    // 只要求解析与求值不报错；具体真假取决于跑测试的宿主。
    declared(&root).expect("manifest 应可解析并在当前宿主求值");
}

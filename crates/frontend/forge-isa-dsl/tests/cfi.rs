//! 编号声明的错误必须在生成期拒绝，不能生成后按 ISA 名弥补缺失项。
use forge_isa_dsl::expand_str;
use std::path::Path;
const SPEC: &str = include_str!("../../../backend/forge-codegen/tests/isa/cfi32.toml");

/// 追加编码组前先把夹具的 inline reg 改为普通表；TOML 不允许扩展 inline table。
fn extensible_spec() -> String {
    let names = "names = [\"A0\", \"A1\", \"A2\", \"A3\", \"A4\", \"A5\", \"A6\", \"A7\"]";
    let source = SPEC.replace(&format!("reg = {{ gpr32 = {{ {names} }} }}"), "");
    assert_ne!(source, SPEC);
    format!("{source}\n[reg.gpr32]\n{names}\n")
}

#[test]
fn fixed_saves_use_physical_coverage_not_names_classes_or_encoding_numbers() {
    let base = extensible_spec().replace(
        "names = [\"A0\", \"A1\", \"A2\", \"A3\", \"A4\", \"A5\", \"A6\", \"A7\"]",
        "names = [\"A0\", \"A1\", \"A2\", \"A3\", \"A4\", \"A5\", \"A6\", \"A7\"]\naliases = { Frame = 6, Return = 2, Stack = 7 }",
    );
    assert_ne!(base, SPEC);
    let expand = |source: &str| expand_str(source, "fixed_views", Path::new("fixed_views.toml"));
    // 同类异名无需重写保存义务；跨类异号但相同物理区间也应接受。
    expand(&base.replace(
        "saved = [\"A2\", \"A6\"]",
        "saved = [\"Return\", \"Frame\"]",
    ))
    .unwrap();
    let alias = format!(
        "{base}\n[reg.vec32]\nnames = [\"Alias\"]\nbase_index = 201\nstorage = {{ file = \"gpr32\", index = 6 }}\n"
    );
    expand(&alias.replace("saved = [\"A2\", \"A6\"]", "saved = [\"A2\", \"Alias\"]")).unwrap();
    for (source, expected) in [
        (
            base.replace(
                "saved = [\"A2\", \"A6\"]",
                "saved = [\"A2\", \"Frame\", \"A6\"]",
            ),
            "conflicting physical views",
        ),
        (
            base.replace(
                "saved = [\"A2\", \"A6\"]",
                "saved = [\"A2\", \"A6\", \"Stack\"]",
            ),
            "conflicts with SP",
        ),
        (
            alias.replace("index = 6", "index = 7").replace(
                "saved = [\"A2\", \"A6\"]",
                "saved = [\"A2\", \"A6\", \"Alias\"]",
            ),
            "conflicts with SP",
        ),
        (
            alias
                .replace("[reg.vec32]", "[reg.vec16]")
                .replace("saved = [\"A2\", \"A6\"]", "saved = [\"A2\", \"Alias\"]"),
            "must preserve A6",
        ),
        // 编码号相同但资源不同，不满足旧 FP 的保存义务。
        (
            alias
                .replace("file = \"gpr32\", index = 6", "file = \"independent\"")
                .replace("base_index = 201", "base_index = 6")
                .replace("saved = [\"A2\", \"A6\"]", "saved = [\"A2\", \"Alias\"]"),
            "must preserve A6",
        ),
        (
            base.replace("saved = [\"A2\", \"A6\"]", "saved = [\"A6\"]"),
            "must preserve A2",
        ),
    ] {
        let error = expand(&source).unwrap_err().to_string();
        assert!(error.contains(expected), "expected {expected}: {error}");
    }
}

#[test]
fn fixed_saves_cover_full_write_ranges_and_allow_independent_fragments() {
    // frame_set 写32位 FP 时连带清除高32位；只保存名字相同的窄值仍会丢失入口状态。
    let base = extensible_spec().replace(
        "names = [\"A0\", \"A1\", \"A2\", \"A3\", \"A4\", \"A5\", \"A6\", \"A7\"]",
        "names = [\"A0\", \"A1\", \"A2\", \"A3\", \"A4\", \"A5\", \"A6\", \"A7\"]\nstorage = { file = \"gpr32\", write = [0, 64] }",
    );
    let expand = |source: &str| expand_str(source, "fixed_writes", Path::new("fixed_writes.toml"));
    let error = expand(&base).unwrap_err().to_string();
    assert!(error.contains("must preserve A6"), "{error}");
    // 两片分别写自己的区间，恢复不会互相破坏；同一个文件类不能表示不同 offset，
    // 故显式声明两个独立编码组。这里只验证义务覆盖，真实搬运另由发射回归核对。
    let fragments = format!(
        "{base}\n[reg.vec32]\nnames = [\"Low\"]\nstorage = {{ file = \"gpr32\", index = 6 }}\n[reg.fpr32]\nnames = [\"High\"]\nstorage = {{ file = \"gpr32\", index = 6, offset = 32 }}\n[reg.vec64]\nnames = [\"Return\"]\nstorage = {{ file = \"gpr32\", index = 2 }}\n"
    );
    let fragments = fragments.replace(
        "saved = [\"A2\", \"A6\"]",
        "saved = [\"Return\", \"High\", \"Low\"]",
    );
    expand(&fragments).unwrap();
    let error = expand(&fragments.replace("[reg.fpr32]", "[reg.fpr16]"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("must preserve A6"), "{error}");
    let error = expand(&fragments.replace(
        "index = 6, offset = 32",
        "index = 6, offset = 32, write = [0, 64]",
    ))
    .unwrap_err()
    .to_string();
    assert!(error.contains("conflicting physical views"), "{error}");
}

#[test]
fn fixed_save_contract_rejects_missing_actions_and_legacy_byte_counts() {
    for (old, new, expected) in [
        (
            "saved = [\"A2\", \"A6\"]",
            "fp_push_bytes = 8",
            "fp_push_bytes",
        ),
        (
            "saved = [\"A2\", \"A6\"]",
            "saved = [\"A2\"]",
            "must preserve A6",
        ),
        (
            "saved = [\"A2\", \"A6\"]",
            "saved = [\"A2\", \"A6\", \"A7\"]",
            "conflicts",
        ),
        (
            "saved = [\"A2\", \"A6\"]",
            "saved = [\"Absent\", \"A6\"]",
            "unknown physical register",
        ),
        ("\"frame_alloc\", ", "", "frame_alloc and frame_free"),
        (", \"frame_free\"", "", "frame_alloc and frame_free"),
        (", \"frame_set\"", "", "require frame_set"),
    ] {
        let source = SPEC.replace(old, new);
        assert_ne!(source, SPEC);
        let error = expand_str(&source, "cfi32", Path::new("cfi32.toml"))
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{old}: {error}");
    }
}

#[test]
fn unwind_mapping_is_checked_without_architecture_registration() {
    expand_str(SPEC, "cfi32", Path::new("cfi32.toml")).unwrap();
    for (old, new) in [
        (", A7 = 807", ""),
        ("A1 = 501", "A1 = 100"),
        ("A1 = 501", "Missing = 501"),
        ("register_bytes = 4", "register_bytes = 2"),
        ("return_bytes = 4", "return_bytes = 0"),
        ("unwind.registers.gpr32", "unwind.registers.gpr16"),
    ] {
        assert_ne!(SPEC, SPEC.replace(old, new));
        assert!(
            expand_str(&SPEC.replace(old, new), "cfi32", Path::new("cfi32.toml")).is_err(),
            "{old} -> {new}"
        );
    }
}

#[test]
fn unwind_columns_can_omit_registers_without_saved_state() {
    // 非帧寄存器无需占列；是否可恢复由实际保存动作检查，不能伪造列补足数量。
    let source = SPEC.replace("A0 = 100, ", "");
    assert_ne!(source, SPEC);
    expand_str(&source, "partial_cfi", Path::new("partial_cfi.toml")).unwrap();
    let aliases = format!("{}\naliases = {{ StackName = 7 }}\n", extensible_spec());
    let aliases = aliases.replace("A7 = 807", "StackName = 807");
    expand_str(&aliases, "alias_cfi", Path::new("alias_cfi.toml")).unwrap();
    let duplicate = aliases.replace("StackName = 807", "StackName = 807, A7 = 808");
    assert!(expand_str(&duplicate, "alias_cfi", Path::new("alias_cfi.toml")).is_err());
}

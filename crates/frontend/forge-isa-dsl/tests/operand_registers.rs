//! 声明失败在生成前报告，不能等到某个寄存器实际被分配才出错。
const SPEC: &str = include_str!("../../../backend/forge-codegen/tests/isa/operand_registers.toml");

#[test]
fn rejects_ambiguous_unknown_and_unrepresentable_tables() {
    for (old, new, reason) in [
        ("A = 0, Zero = 3", "A = 3, Zero = 3", "duplicate encoding"),
        (
            "A = 0, Zero = 3",
            "Missing = 0",
            "unknown physical register",
        ),
        (
            "A = 0, Zero = 3",
            "Stack = 0, StackAlias = 3",
            "repeats a register identity",
        ),
        ("A = 0, Zero = 3", "A = 0, Zero = 4", "does not fit"),
        ("A = 0, Zero = 3", "", "must not be empty"),
        ("class = \"gpr16\"", "class = \"gpr8\"", "not a declared"),
    ] {
        let spec = SPEC.replace(old, new);
        assert_ne!(spec, SPEC);
        let error = forge_isa_dsl::expand_str(&spec, "probe", std::path::Path::new("probe.toml"))
            .unwrap_err();
        assert!(error.to_string().contains(reason), "{reason}: {error}");
    }
}

#[test]
fn tables_reject_wrong_kind_and_class() {
    let expand =
        |spec: &str| forge_isa_dsl::expand_str(spec, "probe", std::path::Path::new("probe.toml"));
    let wrong_class = format!(
        "{}\n[reg.gpr8]\nnames = [\"Byte\"]\n",
        SPEC.replace("A = 0, Zero = 3", "Byte = 3")
    );
    assert!(
        expand(&wrong_class)
            .unwrap_err()
            .to_string()
            .contains("outside the declared classes")
    );
    assert!(
        expand(&SPEC.replace("kind = \"reg\"", "kind = \"imm\""))
            .unwrap_err()
            .to_string()
            .contains("requires a reg operand")
    );
}

#[test]
fn arm64_zero_views_are_not_allocatable() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../isa/arm64.toml");
    let view = forge_isa_dsl::abi_view::inspect(&path).unwrap();
    for name in ["SP", "WSP", "XZR", "WZR"] {
        let index = view.reg_index(name).unwrap() as usize;
        assert!(
            view.regs[index].pinned,
            "{name} must not hold allocated values"
        );
    }
    assert_ne!(view.reg_index("SP"), view.reg_index("XZR"));
}

#[test]
fn prefix_tables_validate_full_encoding_capacity_and_class_local_uniqueness() {
    let spec = include_str!("../../../backend/forge-codegen/tests/isa/prefix_registers.toml");
    assert!(forge_isa_dsl::expand_str(spec, "probe", std::path::Path::new("probe.toml")).is_ok());
    for (old, new, message) in [
        (
            "A = 1, B = 9, E = 17",
            "A = 1, B = 9, E = 32",
            "does not fit prefix field",
        ),
        (
            "V0 = 1, V1 = 9, V2 = 2",
            "V0 = 1, V1 = 16, V2 = 2",
            "does not fit prefix field",
        ),
        (
            "A = 1, B = 9, E = 17",
            "A = 1, B = 9, E = 4294967295",
            "does not fit prefix field",
        ),
        ("Mask = 3", "Mask = 8", "does not fit prefix field"),
        (
            "A = 1, B = 9, C = 5",
            "A = 1, B = 1, C = 5",
            "duplicate encoding",
        ),
    ] {
        let changed = spec.replace(old, new);
        assert_ne!(changed, spec);
        let error =
            forge_isa_dsl::expand_str(&changed, "probe", std::path::Path::new("probe.toml"))
                .unwrap_err();
        assert!(error.to_string().contains(message), "{message}: {error}");
    }
}

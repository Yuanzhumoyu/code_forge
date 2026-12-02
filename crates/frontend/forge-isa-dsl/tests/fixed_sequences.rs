//! 固定片段不能隐藏虚拟值、外部控制流或调用保存义务，局部分支使用受检边界。
use forge_isa_dsl::expand_str;
use std::path::Path;
const SPEC: &str = include_str!("../../../backend/forge-codegen/tests/isa/sequence100.toml");
fn expand(source: &str) -> Result<(), String> {
    expand_str(source, "sequence100", Path::new("sequence100.toml"))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[test]
fn valid_sequence_and_signature_independent_abi_contract_generate() {
    expand(SPEC).unwrap();
    expand(&SPEC.replace("clobbers = [\"R0\", \"R1\"]", "abi = \"resolver\"")).unwrap();
    expand(&SPEC.replace("clobbers = [\"R0\", \"R1\"]", "clobbers = []")).unwrap();
}

#[test]
fn invalid_ranges_and_virtual_values_are_rejected_during_generation() {
    for (source, needle) in [
        (SPEC.replace("[0, 2]", "[2, 2]"), "range"),
        (SPEC.replace("[0, 2]", "[0, 4]"), "range"),
        (SPEC.replace("[0, 2]", "[0, 3]"), "虚拟绑定"),
        (
            SPEC.replace("DESCRIPTOR R0,", "DESCRIPTOR {out},"),
            "虚拟绑定",
        ),
    ] {
        assert!(forge_isa_dsl::validate_source(&source, Path::new("sequence100.toml")).is_err());
        let error = expand(&source).unwrap_err();
        assert!(error.contains(needle), "{error}");
    }
}

#[test]
fn helper_call_must_select_one_explicit_contract() {
    for source in [
        SPEC.replace(", call = { clobbers = [\"R0\", \"R1\"] }", ""),
        SPEC.replace(
            "clobbers = [\"R0\", \"R1\"]",
            "abi = \"resolver\", clobbers = []",
        ),
        SPEC.replace("clobbers = [\"R0\", \"R1\"]", "abi = \"\""),
        SPEC.replace("clobbers = [\"R0\", \"R1\"]", "clobbers = [\"missing\"]"),
        SPEC.replace("[0, 2]", "[0, 1]"),
    ] {
        assert!(expand(&source).is_err(), "{source}");
    }
}

#[test]
fn terminal_and_pattern_declarations_reject_fixed_region() {
    for source in [
        SPEC.replace("lower.TlsAddr", "lower.Br"),
        SPEC.replace("[[lower.TlsAddr]]", "[[lower.fused]]\nmatch = \"Copy(a)\""),
    ] {
        let error = expand(&source).unwrap_err();
        assert!(error.contains("fixed_sequence"), "{error}");
    }
}

#[test]
fn ordinary_call_uses_its_actual_abi_and_requires_one_call_instruction() {
    let source = SPEC
        .replace("lower.TlsAddr", "lower.Call")
        .replace("{global}", "{callee}")
        .replace(
            "range = [0, 2], call = { clobbers = [\"R0\", \"R1\"] }",
            "range = [0, 2]",
        );
    expand(&source).unwrap();
    let override_abi = source.replace(
        "range = [0, 2]",
        "range = [0, 2], call = { abi = \"other\" }",
    );
    assert!(expand(&override_abi).unwrap_err().contains("调用点 ABI"));
    let no_call = source.replace("effect = [\"Call\"]", "effect = [\"Pure\"]");
    assert!(expand(&no_call).unwrap_err().contains("Call"));
    let two_calls = source.replace(
        "\"RESOLVE R1, R0\",",
        "\"RESOLVE R1, R0\", \"RESOLVE R0, R1\",",
    );
    assert!(expand(&two_calls).unwrap_err().contains("Call"));
}

#[test]
fn comments_preserve_template_range_and_do_not_capture_virtual_result() {
    let source = SPEC.replace(
        "insts = [\"DESCRIPTOR R0, {global}\", \"RESOLVE R1, R0\", \"MOV {out}, R1\"]",
        "insts = [\"# 参数准备\", \"DESCRIPTOR R0, {global}\", \"\", \"RESOLVE R1, R0\", \"MOV {out}, R1\"]"
    ).replace("[0, 2]", "[1, 4]");
    let tokens = expand_str(&source, "sequence100", Path::new("sequence100.toml")).unwrap();
    let generated = tokens.to_string();
    assert!(
        generated
            .contains("bundle_fixed ((__sequence_start + 0usize) .. (__sequence_start + 2usize)"),
        "模板范围没有按实际指令包起点投影"
    );
    let empty = source.replace("[1, 4]", "[2, 3]");
    assert!(expand(&empty).unwrap_err().contains("range"));
}

fn local_spec() -> String {
    SPEC.replace(
        "insts = [\"DESCRIPTOR R0, {global}\", \"RESOLVE R1, R0\", \"MOV {out}, R1\"]",
        "insts = [\"# 准备\", \"MOV R0, R1\", \"\", \"BNE R0, R1, 0\", \"MOV R1, R0\", \"BNE R1, R0, 0\", \"MOV {out}, R1\"]",
    ).replace(
        "range = [0, 2], call = { clobbers = [\"R0\", \"R1\"] }",
        "range = [1, 6], branches = [[3, 6], [5, 1]]",
    )
}

#[test]
fn comments_and_empty_lines_project_local_branch_boundaries() {
    let tokens = expand_str(&local_spec(), "sequence100", Path::new("sequence100.toml")).unwrap();
    let generated = tokens.to_string();
    assert!(
        generated
            .contains("bundle_fixed ((__sequence_start + 0usize) .. (__sequence_start + 4usize)")
    );
    assert!(generated.contains("[1usize , 4usize]"));
    assert!(generated.contains("[3usize , 0usize]"));
}

#[test]
fn local_branch_declarations_reject_escape_duplicates_and_external_targets() {
    for source in [
        local_spec().replace("[3, 6]", "[3, 7]"),
        local_spec().replace("[3, 6]", "[2, 6]"),
        local_spec().replace("[5, 1]", "[3, 1]"),
        local_spec().replace("[3, 6], ", ""),
        local_spec().replace("BNE R0, R1, 0", "BNE R0, R1, {target}"),
        local_spec().replace("BNE R0, R1, 0", "BNE R0, R1, 8"),
    ] {
        assert!(forge_isa_dsl::validate_source(&source, Path::new("sequence100.toml")).is_err());
        assert!(expand(&source).is_err());
    }
}

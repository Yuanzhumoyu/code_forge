//! 长分支不能隐藏新虚拟值、调用ABI、未声明特性或更窄的寄存器目录。
use forge_isa_dsl::{expand_str, validate_source};
use std::path::Path;

const SPEC: &str = include_str!("../../../backend/forge-codegen/tests/isa/label_sequence100.toml");

fn expand(source: &str) -> Result<(), String> {
    expand_str(
        source,
        "label_sequence100",
        Path::new("label_sequence100.toml"),
    )
    .map(|_| ())
    .map_err(|error| error.to_string())
}

#[test]
fn declared_long_branch_and_data_label_names_are_accepted() {
    expand(SPEC).unwrap();
    // 用户标签不必是 Rust 标识符，也不能在生成期归一化成同一个名字。
    expand(
        &SPEC
            .replace("{skip}", "{skip-next}")
            .replace("skip = 2", "\"skip-next\" = 2"),
    )
    .unwrap();
}

#[test]
fn invalid_label_boundaries_operands_effects_and_features_are_rejected() {
    for source in [
        SPEC.replace("skip = 2", "skip = 3"),
        SPEC.replace("skip = 2", "target = 2"),
        SPEC.replace("{skip}", "{missing}"),
        SPEC.replace("JUMP {target}", "JUMP 8"),
        SPEC.replace("JUMP {target}", "JUMP {skip}"),
        SPEC.replace("labels = { skip = 2 }", "labels = { skip = 2, unused = 1 }"),
        SPEC.replace("BEQ {lhs}, {rhs}", "BEQ R1, {rhs}"),
        SPEC.replace("effect = [\"Jump\"]", "effect = [\"Read\"]"),
        SPEC.replace("effect = [\"Jump\"]", "effect = [\"Call\"]"),
        SPEC.replace("opcode = 3", "opcode = 3\nrequires = [\"extra\"]"),
        SPEC.replace(
            "{rhs:r}, {target:short}\"\neffect",
            "{rhs:r:out}, {target:short}\"\neffect",
        ),
    ] {
        assert!(
            validate_source(&source, Path::new("label_sequence100.toml")).is_err(),
            "{source}"
        );
        assert!(expand(&source).is_err(), "{source}");
    }
}

#[test]
fn child_register_directory_must_accept_all_forwarded_registers() {
    let source = SPEC.replace("[operand.short]", "[operand.restricted]\nkind = \"reg\"\nclass = \"gpr16\"\nregisters = { R0 = 0 }\n\n[operand.short]")
        .replace("asm = \"beq {lhs:r}", "asm = \"beq {lhs:restricted}");
    assert!(expand(&source).unwrap_err().contains("编码目录"));
}

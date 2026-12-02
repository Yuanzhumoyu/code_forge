//! 声明不能把地址暂存寄存器与活跃值、栈或错误的寄存器视图混用。
use forge_isa_dsl::expand_str;
use std::path::Path;

const SPEC: &str = include_str!("../../../backend/forge-codegen/tests/isa/frame_addr32.toml");

#[test]
fn frame_templates_reject_incomplete_and_ambiguous_bindings() {
    for (before, after, message) in [
        ("LD {0}, A6, {1}", "LD {0}, A6", "operand count"),
        ("LD {0}, A6, {1}", "LD {0}, , {1}", "unknown physical"),
        ("LD {0}, A6, {1}", "LD {0}, A7, {1}", "literal base differs"),
        ("LD {0}, A6, {1}", "LD {0}, {2}, {1}", "one value operand"),
        ("ST {0}, A6, {1}", "LD {0}, A6, {1}", "matching direction"),
        ("LD {0}, A6, {1}", "LD {0}, A6, 999", "literal immediate"),
    ] {
        let source = SPEC.replace(before, after);
        assert_ne!(source, SPEC);
        let error = expand_str(&source, "frame_address", Path::new("frame_address.toml"))
            .unwrap_err()
            .to_string();
        assert!(error.contains(message), "{after}: {error}");
    }
}

#[test]
fn frame_operand_tables_and_aliases_need_no_backend_registration() {
    let source = include_str!("../../../backend/forge-codegen/tests/isa/frame_operands.toml");
    expand_str(source, "external", Path::new("external.toml")).unwrap();
    // 去掉 scratch 的回读准入后，仍允许定义目标，但不得生成不可达候选。
    // 地址可达性是各模板的能力，不应限制其他指令或其他模板的合法声明。
    let source = source.replace(
        "registers = { Address = 3, Frame = 6 }",
        "registers = { Frame = 6 }",
    );
    expand_str(&source, "external", Path::new("external.toml")).unwrap();
}

#[test]
fn frame_coordinates_must_match_the_declared_base_identity() {
    for (before, after, message) in [
        (
            "base = \"A6\"",
            "base = \"A6\"\noffset_base = \"sp\"",
            "base differs from offset_base",
        ),
        (
            "base = \"A6\"",
            "base = \"A6\"\noffset_base = \"unknown\"",
            "offset_base: 只接受",
        ),
    ] {
        let source = SPEC.replace(before, after);
        let error = expand_str(&source, "frame_address", Path::new("frame_address.toml"))
            .unwrap_err()
            .to_string();
        assert!(error.contains(message), "{error}");
    }
}

#[test]
fn redundant_frame_pointer_gap_metadata_is_rejected() {
    let source = format!("{SPEC}\n[machine.stack]\nfp_save = 32\n");
    let error = expand_str(&source, "frame_address", Path::new("frame_address.toml"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("fp_save"), "{error}");
}

#[test]
fn saved_register_alignment_is_validated_and_preserved() {
    let source = SPEC.replace("[machine.spill.gpr]", "[machine.spill.gpr]\nalign = 0");
    assert_ne!(source, SPEC);
    let error = expand_str(&source, "frame_address", Path::new("frame_address.toml"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("alignment must be positive"), "{error}");
    let source = source.replace("align = 0", "align = 4");
    expand_str(&source, "frame_address", Path::new("frame_address.toml")).unwrap();
}

#[test]
fn invalid_frame_address_declarations_are_rejected() {
    for (before, after) in [
        ("address_add = \"ADDI\"", ""),
        ("address_scratch = \"A3\"", ""),
        ("fixed = [\"A3\"]", "fixed = []"),
        ("scratch = [\"A4\", \"A5\"]", "scratch = [\"A3\", \"A5\"]"),
        ("sp = \"A7\"", "sp = \"A3\""),
        ("fp = \"A6\"", "fp = \"A3\""),
        ("address_scratch = \"A3\"", "address_scratch = \"Absent\""),
        ("address_add = \"ADDI\"", "address_add = \"LD\""),
        ("signed = true", "signed = false"),
        ("class = \"gpr32\"", "class = \"gpr16\""),
    ] {
        let source = SPEC.replace(before, after);
        assert_ne!(source, SPEC);
        assert!(
            expand_str(&source, "frame_address", Path::new("frame_address.toml")).is_err(),
            "invalid declaration accepted: {before} -> {after}"
        );
    }
}

#[test]
fn address_scratch_declarations_use_storage_instead_of_names() {
    let spec = SPEC.replace(
        "reg = { gpr32 = { names = [\"A0\", \"A1\", \"A2\", \"A3\", \"A4\", \"A5\", \"A6\", \"A7\"] } }",
        "reg = { gpr32 = { names = [\"A0\", \"A1\", \"A2\", \"A3\", \"A4\", \"A5\", \"A6\", \"A7\"] }, fpr16 = { names = [\"Alias\"], base_index = 201, storage = { file = \"gpr32\", index = 3 } } }",
    );
    expand_str(&spec, "probe", Path::new("probe.toml")).unwrap();
    for (before, after) in [
        (
            "scratch = [\"A4\", \"A5\"]",
            "scratch = [\"Alias\", \"A5\"]",
        ),
        ("fp = \"A6\"", "fp = \"Alias\""),
        ("sp = \"A7\"", "sp = \"Alias\""),
        ("fixed = [\"A3\"]", "fixed = [\"A3\"]\nlink = \"Alias\""),
        (
            "address_add = \"ADDI\"",
            "address_add = \"ADDI\"\nsaved = [\"Alias\"]",
        ),
        // 只保留低16位不足以覆盖地址的32位写入。
        ("fixed = [\"A3\"]", "fixed = [\"Alias\"]"),
    ] {
        let source = spec.replace(before, after);
        assert_ne!(source, spec);
        let error = expand_str(&source, "probe", Path::new("probe.toml"))
            .unwrap_err()
            .to_string();
        // scratch 与 fixed 的冲突在公共资源目录中就应拒绝，不必走到帧代码生成。
        let field = if before.starts_with("scratch =") {
            "[machine].scratch"
        } else {
            "address_scratch"
        };
        assert!(error.contains(field), "{before}: {error}");
    }
    // 完整同源别名可以表达 fixed，不要求重复写地址寄存器的名字。
    let source = spec
        .replace(
            "file = \"gpr32\", index = 3",
            "file = \"gpr32\", index = 3, write = [0, 32]",
        )
        .replace("fixed = [\"A3\"]", "fixed = [\"Alias\"]");
    expand_str(&source, "probe", Path::new("probe.toml")).unwrap();
}

#[test]
fn unsigned_address_add_requires_valid_independent_subtraction() {
    let unsigned = SPEC.replace("signed = true", "signed = false");
    let paired = format!(
        "{}\n[inst.SUBI]\nform = \"RRI\"\nopcode = 5\nasm = \"subi {{imm:imm@imm}}, {{src:r@rs}}, {{dst:r:out@rd}}\"\n",
        unsigned.replace(
            "address_add = \"ADDI\"",
            "address_add = \"ADDI\"\naddress_sub = \"SUBI\""
        )
    );
    expand_str(&paired, "external", Path::new("external.toml")).unwrap();
    for bad in [
        unsigned,
        paired.replace("address_sub = \"SUBI\"", "address_sub = \"ADDI\""),
        paired.replace("address_sub = \"SUBI\"", "address_sub = \"LD\""),
        paired.replace("[inst.SUBI]", "[inst.SUBI]\neffect = [\"Write\"]"),
    ] {
        assert!(expand_str(&bad, "external", Path::new("external.toml")).is_err());
    }
}

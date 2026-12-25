//! 栈探测由声明选择内联或辅助调用；初始化、分支和入口 SP 约束必须先校验。
use forge_isa_dsl::expand_str;
use std::path::Path;
const SPEC: &str = include_str!("../../../backend/forge-codegen/tests/isa/probe16.toml");

#[test]
fn stack_probe_requires_a_matching_absolute_relocation() {
    expand_str(SPEC, "probe", Path::new("probe.toml")).unwrap();
    for (before, after) in [
        ("reloc = \"probe_address\"", ""),
        ("semantics = \"absolute\"", "semantics = \"pc_relative\""),
        ("operand = \"address\"", ""),
        ("operand = \"address\"", "operand = \"absent\""),
    ] {
        let spec = SPEC.replace(before, after);
        assert_ne!(spec, SPEC);
        assert!(
            expand_str(&spec, "probe", Path::new("probe.toml")).is_err(),
            "{before}"
        );
    }
}

#[test]
fn setup_validates_dataflow_effects_operands_and_machine_preservation() {
    for (before, after, expected) in [
        ("SIZE P1, {size}", "SIZE P1", "operand count"),
        (
            "instruction = \"CALL P0\"",
            "instruction = \"CALL P1\"",
            "target does not depend on symbol",
        ),
        (
            "inputs = [\"P1\"]",
            "inputs = [\"P0\"]",
            "inputs must depend on size",
        ),
        ("inputs = [\"P1\"]", "inputs = [\"P2\"]", "not initialized"),
        (
            "SIZE P1, {size}",
            "SIZE P0, {size}",
            "target does not depend on symbol",
        ),
        (
            "clobbers = [\"P0\", \"P1\"]",
            "clobbers = [\"P3\"]",
            "writes SP",
        ),
        (
            "effect = [\"Call\"]",
            "effect = [\"Pure\"]",
            "Call instruction",
        ),
        (
            "opcode = 2",
            "opcode = 2\neffect = [\"Write\"]",
            "pure setup",
        ),
        ("opcode = 2", "opcode = 2\nclobbers = [\"P3\"]", "writes SP"),
        ("stack_align = 1", "stack_align = 0", "stack congruence"),
        ("stack_residue = 0", "stack_residue = 1", "stack congruence"),
        ("threshold = 32", "threshold = 0", "positive threshold"),
        (
            "class = \"gpr16\"",
            "class = \"gpr16\"\nregisters = { P1 = 1 }",
            "rejects register",
        ),
        ("{size}", "{unknown}", "invalid immediate"),
        (
            "{size}",
            "{size} + danger()",
            "unsupported relocation expression",
        ),
    ] {
        let spec = SPEC.replace(before, after);
        assert_ne!(spec, SPEC);
        let error = expand_str(&spec, "probe", Path::new("probe.toml"))
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{after}: {error}");
    }
}

#[test]
fn alias_names_and_several_size_materialization_instructions_are_supported() {
    let spec = SPEC
        .replace(
            "[operand.r]",
            "aliases = { Target = 0, Size = 1 }\n[operand.r]",
        )
        .replace("ADDRESS P0", "ADDRESS Target")
        .replace("SIZE P1", "SIZE Size")
        .replace("CALL P0", "CALL Target")
        .replace(
            "\"SIZE Size, {size}\"",
            "\"SIZE Size, ({size} >> 8) & 255\", \"SIZE Size, {size}\"",
        );
    expand_str(&spec, "probe", Path::new("probe.toml")).unwrap();
    // 链接／固定寄存器的写入交给入口保存计划，不再从声明层禁止这种后端。
    let spec = SPEC.replace("opcode = 3", "opcode = 3\nclobbers = [\"P2\"]");
    expand_str(&spec, "probe", Path::new("probe.toml")).unwrap();
}

#[test]
fn legacy_probe_fields_are_not_accepted() {
    let spec = format!("{SPEC}\nsym_inst = \"ADDRESS\"\n");
    assert!(
        expand_str(&spec, "probe", Path::new("probe.toml"))
            .unwrap_err()
            .to_string()
            .contains("sym_inst")
    );
}

#[test]
fn inline_program_rejects_bad_control_flow_and_entry_writes() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../isa/x86.toml");
    let source = forge_isa_dsl::loader::LoadedSpec::load(&path)
        .expect("加载 x86 谱")
        .text;
    for (before, after, expected) in [
        ("JMP_REL32 next_page", "JMP_REL32 absent", "undefined label"),
        ("last_page:", "next_page:", "duplicate label"),
        ("SUB_RM_R R11, RAX", "SUB_RM_R RSP, RAX", "writes SP"),
        (
            "CMP_R_MEM_8 AL, [R11]",
            "CMP_R_MEM_8 AL, [R10]",
            "not initialized",
        ),
        ("SUB_R_IMM32 RAX, 4096", "CALL_RM RAX", "pure setup"),
        ("IntCC::Ule", "FloatCC::Oeq", "operand bank"),
        ("IntCC::Ule", "IntCC::1", "condition name"),
    ] {
        let source = source.replace(before, after);
        let error = match expand_str(&source, "probe", Path::new("x86.toml")) {
            Err(error) => error.to_string(),
            Ok(_) => panic!("非法内联程序被接受：{after}"),
        };
        assert!(error.contains(expected), "{after}: {error}");
    }
}

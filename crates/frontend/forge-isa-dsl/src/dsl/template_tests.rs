//! S2 验收 + v21 W5 迁移：**`[family.<名>]`（唯一指令分组机制）**的展开语义。
//!
//! v22 的最终形态：**一个**机制覆盖原先三套（族变体 / 别名清单 / 并行模板表）——
//! 行（`rows`）是事实载体，ASM 宏与公共属性提供共享声明，
//! `ref` 是指令的引用名（多条指令共用即多态）。
//!
//! 覆盖：逐行展开、共享属性与行深合并、`${inst.lower}` 派生、`group` 共用/逐行、
//! 整串占位符保留类型、行级嵌套值，以及全部失败路径。
//!
//! 运行：`cargo test -p forge-isa-dsl --lib template -- --nocapture`

use super::parse_and_validate;

/// 最小可展开骨架：32 位定宽 ISA，两个寄存器槽（窄/宽各一）。
const BASE: &str = r#"
[meta]
name = "s2_base"
[encoding]
kind = "fixed"
bits = 32

[reg.gpr32]
names = ["W0", "W1", "W2", "W3"]

[reg.gpr64]
names = ["X0", "X1", "X2", "X3"]

[operand.r32]
kind = "reg"
class = "gpr32"
roles = "inout"

[operand.r64]
kind = "reg"
class = "gpr64"
roles = "inout"

[operand.imm12]
kind = "imm"
signed = true
bits = 12

[form.R]
fields = [
  "opcode[6:0]",
  "rd[11:7]",
  "rs1[19:15]",
  "rs2[24:20]",
  "funct3[14:12]",
  "funct7[31:25]",
]
"#;

fn plus(extra: &str) -> String {
    format!("{BASE}\n{extra}\n")
}

fn inst_names(doc: &str) -> Vec<String> {
    let m = parse_and_validate(doc).expect("夹具必须可解析");
    m.instructions
        .iter()
        .filter(|i| i.from_template.is_some())
        .map(|i| i.name.clone())
        .collect()
}

fn err_msg(doc: &str) -> String {
    match parse_and_validate(doc) {
        Ok(_) => panic!("期望展开失败"),
        Err(e) => e.to_string(),
    }
}

// ─────────────────────── 正常展开 ───────────────────────

#[test]
fn one_row_one_instruction() {
    let doc = plus(
        r#"
[family.ADDW_FAM]
asm = "add {rd:${op0_ty=r32}:out}, {rs1:${op1_ty=r32}:in}, {rs2:${op2_ty=r32}:in}"
rows = [
    { inst = "ADDW", form = "R", opcode = 0x33,  },
    { op0_ty = "r64", op1_ty = "r64", op2_ty = "r64", inst = "ADDX", form = "R", opcode = 0x3B,  },
]
"#,
    );
    let m = parse_and_validate(&doc).expect("展开");
    assert_eq!(inst_names(&doc), vec!["ADDW", "ADDX"]);
    assert_eq!(m.instructions[0].opcode, Some(0x33));
    assert_eq!(m.instructions[1].opcode, Some(0x3B));
    assert_eq!(m.instructions[1].ops.as_ref().unwrap()[0], "rd:r64:out");
    assert_eq!(m.instructions[0].from_template.as_deref(), Some("ADDW_FAM"));
}

#[test]
fn body_is_shared_defaults_and_rows_deep_merge() {
    let doc = plus(
        r#"
[family.ADD]
form = "R"
opcode = 0x33
asm = "add {rd:${slot}:out}, {rs1:${slot}}, {rs2:${slot}}"
match = { funct3 = 0, funct7 = 0 }
rows = [
    { inst = "ADDW", slot = "r32" },
    { inst = "ADDX", slot = "r64", match = { funct7 = 1 } },
]
"#,
    );
    let m = parse_and_validate(&doc).expect("展开");
    let w = &m.instructions[0];
    let x = &m.instructions[1];
    assert_eq!(w.ops.as_ref().unwrap()[0], "rd:r32:out");
    assert_eq!(x.ops.as_ref().unwrap()[0], "rd:r64:out");
    // fields 递归合并：行只覆盖 funct7，funct3 仍是 body 的
    let xf = x.fields.as_ref().unwrap();
    assert_eq!(xf.get("funct3"), Some(&0));
    assert_eq!(xf.get("funct7"), Some(&1));
    assert_eq!(w.fields.as_ref().unwrap().get("funct7"), Some(&0));
}

#[test]
fn inst_lower_derives_the_mnemonic() {
    // 原先 `族变体（更早的机制）` 的"变体名小写即助记符"由此**显式**表达。
    let doc = plus(
        r#"
[family.RR]
form = "R"
opcode = 0x33
asm = "${inst.lower} {rd:r64:out}, {rs1:r64}, {rs2:r64}"
rows = [
    { inst = "ADD", match = { funct3 = 0, funct7 = 0 } },
    { inst = "SUB", match = { funct3 = 0, funct7 = 0x20 } },
]
"#,
    );
    let m = parse_and_validate(&doc).expect("展开");
    assert_eq!(inst_names(&doc), vec!["ADD", "SUB"]);
    assert_eq!(m.instructions[0].asm, "add {rd}, {rs1}, {rs2}");
    assert_eq!(m.instructions[1].asm, "sub {rd}, {rs1}, {rs2}");
}

#[test]
fn whole_string_placeholder_keeps_the_type() {
    let doc = plus(
        r#"
[family.OPW_FAM]
form = "R"
opcode = "${op}"
asm = "op {rd:${slot}:out}"
match = { funct3 = "${f3}" }
rows = [
    { inst = "OPW", op = 0x33, f3 = 0, slot = "r32" },
    { inst = "OPX", op = 0x3B, f3 = 1, slot = "r64" },
]
"#,
    );
    let m = parse_and_validate(&doc).expect("展开");
    assert_eq!(m.instructions[0].opcode, Some(0x33), "opcode 必须是整数");
    assert_eq!(
        m.instructions[1].fields.as_ref().unwrap().get("funct3"),
        Some(&1),
        "fields 值也保留整数类型"
    );
}

#[test]
fn rows_can_carry_nested_values() {
    // 行键空间就是 TOML：**每一行可以有自己的操作数声明**（v22 起就地写在 `asm` 里；
    // 只声明不打印的占位符渲染空串，所以 `op {rd}…` 的打印结果不变）。
    // 打印序（只有 `rd`）≠ 编码序（rd,rs1,rs2）⇒ 按 v22 规则**全标 `#序号`**。
    let doc = plus(
        r#"
[family.OPA_FAM]
form = "R"
opcode = 0x33
asm = "op ${operands}"
rows = [
    { inst = "OPA", operands = "{rd:r64:out#0}{rs1:r64#1}{rs2:r64#2}" },
    { inst = "OPB", operands = "{rd:r64:out#0}{rs1:r64#1}" },
]
"#,
    );
    let m = parse_and_validate(&doc).expect("展开");
    assert_eq!(m.instructions[0].ops.as_ref().unwrap().len(), 3);
    assert_eq!(m.instructions[1].ops.as_ref().unwrap().len(), 2);
}

// ─────────────────────── ref（唯一的引用名机制）───────────────────────

#[test]
fn rows_sharing_a_ref_form_one_polymorphic_reference() {
    let doc = plus(
        r#"
[family.ADDW_FAM]
form = "R"
group = "add"
asm = "add {rd:${ty}:out}, {rs1:${ty}}, {rs2:${ty}}"
rows = [
    { inst = "ADDW", opcode = 0x33, ty = "r32" },
    { inst = "ADDX", opcode = 0x3B, ty = "r64" },
]

[[lower.Iadd]]
insts = ["add {out}, {0}, {1}"]
"#,
    );
    let m = parse_and_validate(&doc).expect("共用 ref 的多态引用必须合法");
    assert_eq!(
        m.instructions[0].reference.as_deref(),
        Some("add"),
        "body 里的 ref 落到每一行"
    );
    assert_eq!(m.lowering.len(), 1);
}

#[test]
fn ref_can_be_overridden_per_row() {
    let doc = plus(
        r#"
[family.LDW_FAM]
form = "R"
group = "ld"
asm = "${mn} {rd:r64:out}, {rs1:r64:in}"
rows = [
    { mn = "ldw", inst = "LDW", opcode = 0x03,  },
    { mn = "ldx", inst = "LDX", opcode = 0x13,  group = "ldx64" },
]
"#,
    );
    let m = parse_and_validate(&doc).expect("行级 ref 覆盖");
    assert_eq!(m.instructions[0].reference.as_deref(), Some("ld"));
    assert_eq!(m.instructions[1].reference.as_deref(), Some("ldx64"));
}

#[test]
fn ref_on_plain_instruction_feeds_the_same_namespace() {
    let doc = plus(
        r#"
[inst.MOVW]
group = "mov"
form = "R"
opcode = 0x33
asm = "mov {rd:r32:out}, {rs1:r32}"

[family.MOVX_FAM]
asm = "mov {rd:r64:out}, {rs1:r64:in}"
rows = [
    { inst = "MOVX", group = "mov", form = "R", opcode = 0x3B,  },
]

[[lower.Copy]]
insts = ["mov {out}, {0}"]
"#,
    );
    let m = parse_and_validate(&doc).expect("手写指令与模板行可共用同一个 ref");
    let refs: Vec<&str> = m
        .instructions
        .iter()
        .filter_map(|i| i.reference.as_deref())
        .collect();
    assert_eq!(refs, vec!["mov", "mov"]);
}

// ─────────────────────── 失败路径 ───────────────────────

#[test]
fn rejects_empty_rows_and_empty_inst() {
    let empty = plus("[family.EMPTY]\nasm = 'nop'\nrows = []\n");
    assert!(
        err_msg(&empty).contains("rows 不能为空"),
        "{}",
        err_msg(&empty)
    );

    let bad_inst = plus(
        r#"
[family.  _FAM]
asm = "op {rd:r32:out}"
rows = [
    { inst = "  ", form = "R", opcode = 0x33,  },
]
"#,
    );
    assert!(
        err_msg(&bad_inst).contains("inst 不能为空"),
        "{}",
        err_msg(&bad_inst)
    );
}

#[test]
fn param_typo_is_caught_by_operand_validation() {
    // 行键名打错（`slott`）⇒ 插值原样保留 `{slot}`，展开出的指令引用未声明的槽，
    // 由既有的槽校验拒绝——诊断锚回**模板声明行**。
    let doc = plus(
        r#"
[family.OPW_FAM]
form = "R"
opcode = 0x33
asm = "op {rd:${slot}:out}"
rows = [
    { inst = "OPW", slott = "r32" },
]
"#,
    );
    let msg = err_msg(&doc);
    assert!(
        msg.contains("slott") && msg.contains("[family."),
        "应点名拼错的键并锚回模板：{msg}"
    );
}

#[test]
fn inner_dsl_placeholders_survive_untouched() {
    // `asm` 里的 `{rd}`/`{imm}` 是**操作数**占位符，不参与模板插值。
    let doc = plus(
        r#"
[family.OPW_FAM]
form = "R"
opcode = 0x33
asm = "op {rd:${slot}:out}, {rs1:${slot}}, #{imm:imm12}"
rows = [
    { inst = "OPW", slot = "r32" },
]
"#,
    );
    let m = parse_and_validate(&doc).expect("展开");
    assert_eq!(m.instructions[0].asm, "op {rd}, {rs1}, #{imm}");
    assert_eq!(m.instructions[0].ops.as_ref().unwrap()[0], "rd:r32:out");
}

#[test]
fn rejects_scalar_body_and_bad_row_field() {
    let scalar = plus(
        r#"
[family.OPW_FAM]
rows = [
    { inst = "OPW" },
]
"#,
    );
    let msg = err_msg(&scalar);
    assert!(msg.contains("asm") || msg.contains("TOML"), "{msg}");

    // 行里拼错的指令字段由 Instruction 的反序列化拒绝（点名实例）
    let bad_field = plus(
        r#"
[family.OPW_FAM]
asm = "op {rd:r32:out}"
rows = [
    { inst = "OPW", form = "R", opcode = 0x33, opss = ["rd:r32:out"] },
]
"#,
    );
    let msg = err_msg(&bad_field);
    assert!(msg.contains("OPW"), "应点名实例：{msg}");
}

#[test]
fn duplicate_instance_names_are_rejected() {
    let doc = plus(
        r#"
[family.OPW_FAM]
form = "R"
opcode = 0x33
asm = "op {rd:r32:out}"
rows = [
    { inst = "OPW" },
    { inst = "OPW" },
]
"#,
    );
    let msg = err_msg(&doc);
    assert!(msg.contains("重复") && msg.contains("OPW"), "{msg}");
}

#[test]
fn ref_colliding_with_an_instruction_name_is_rejected() {
    let doc = plus(
        r#"
[inst.OPW]
form = "R"
opcode = 0x33
asm = "op {rd:r32:out}"

[family.OPX_FAM]
asm = "op {rd:r64:out}"
rows = [
    { inst = "OPX", group = "OPW", form = "R", opcode = 0x3B,  },
]
"#,
    );
    let msg = err_msg(&doc);
    assert!(msg.contains("与指令名冲突"), "{msg}");
}

#[test]
fn base_fixture_is_valid() {
    parse_and_validate(BASE).expect("骨架必须合法");
}

/// 用完整解析链验证宏，不能只测试字符串替换。
fn macro_source(asm: &str, rows: &str) -> String {
    plus(&format!(
        "[family.M]\nform = 'R'\nopcode = 51\nasm = {}\nrows = {rows}\n",
        toml::Value::String(asm.into())
    ))
}

#[test]
fn defaults_are_shared_and_rows_override_without_repeating_parameters() {
    let source = macro_source(
        "${inst.lower} {rd:${ty}:${role=out}}, {rs1:${ty=r32}}",
        "[{ inst = 'A' }, { inst = 'B', ty = 'r64', role = 'inout' }]",
    );
    let model = parse_and_validate(&source).unwrap();
    assert_eq!(
        model.instructions[0].ops.as_ref().unwrap(),
        &["rd:r32:out", "rs1:r32"]
    );
    assert_eq!(
        model.instructions[1].ops.as_ref().unwrap(),
        &["rd:r64:inout", "rs1:r64"]
    );
    assert_eq!(model.instructions[0].asm, "a {rd}, {rs1}");
    assert!(
        model.instructions.iter().all(|i| i.reference.is_none()),
        "族名不注入 group"
    );
}

#[test]
fn quoted_family_headers_and_rows_keep_source_order() {
    let source = plus(
        r#"
# [family.A] 这里只是注释
[family."Z"]
form = "R"
opcode = 51
asm = "op {rd:r32:out}"
rows = [{ inst = "Z2" }, { inst = "Z1" }]
[family.A]
form = "R"
opcode = 52
asm = "other {rd:r32:out}"
rows = [{ inst = "A" }]
"#,
    );
    assert_eq!(inst_names(&source), ["Z2", "Z1", "A"]);
}

#[test]
fn declared_instruction_attributes_remain_even_when_referenced() {
    let source = macro_source(
        "op${word_size} {rd:r32:out}",
        "[{ inst = 'A', word_size = 32 }]",
    );
    let model = parse_and_validate(&source).unwrap();
    assert_eq!(model.instructions[0].word_size, Some(32));
    assert_eq!(model.instructions[0].asm, "op32 {rd}");
}

#[test]
fn explicit_empty_value_is_not_a_missing_parameter() {
    let source = macro_source(
        "op${suffix=x} {rd:r32:out}",
        "[{ inst = 'A', suffix = '' }]",
    );
    assert_eq!(
        parse_and_validate(&source).unwrap().instructions[0].asm,
        "op {rd}"
    );
}

#[test]
fn names_fields_and_indices_can_all_be_macro_parameters() {
    let source = macro_source(
        "op {${dst}:r32:out@${field}#${index}}, {src:r32@rs1#1}",
        "[{ inst = 'A', dst = 'result', field = 'rd', index = 0 }]",
    );
    let model = parse_and_validate(&source).unwrap();
    assert_eq!(
        model.instructions[0].ops.as_ref().unwrap()[0],
        "result:r32:out"
    );
    assert_eq!(
        model.instructions[0].enc.operand_fields.as_ref().unwrap(),
        &["rd", "rs1"]
    );
}

#[test]
fn alias_arrays_do_not_expand_into_more_instructions() {
    let source = plus(
        r#"
[family.M]
form = "R"
opcode = 51
asm = ["op {rd:${ty=r32}:out}", "alias {rd}"]
rows = [{ inst = "A" }, { inst = "B", ty = "r64" }]
"#,
    );
    let model = parse_and_validate(&source).unwrap();
    assert_eq!(model.instructions.len(), 2);
    assert_eq!(model.instructions[0].asm.all().len(), 2);
    assert_eq!(model.instructions[1].ops.as_ref().unwrap()[0], "rd:r64:out");
}

#[test]
fn inconsistent_macro_aliases_report_parameter_and_array_position() {
    let source = plus(
        r#"
[family.M]
form = "R"
opcode = 51
asm = ["op {rd:${ty=r32}:out}", "alias {rd:${alias_ty=r64}:out}"]
rows = [{ inst = "A" }]
"#,
    );
    let error = err_msg(&source);
    for expected in ["声明不一致", "变体 `A`", "参数 `alias_ty`", "asm[1]"] {
        assert!(error.contains(expected), "缺少别名诊断 {expected}：{error}");
    }
}

#[test]
fn whole_value_fragments_keep_arrays_and_nested_tables() {
    let source = plus(
        r#"
[family.M]
form = "R"
opcode = "${op}"
asm = "${templates}"
match = "${constants}"
rows = [{ inst = "A", op = 51, constants = { funct3 = 0, funct7 = 0 }, templates = ["op {rd:r32:out}", "alias {rd}"] }]
"#,
    );
    let model = parse_and_validate(&source).unwrap();
    assert_eq!(model.instructions[0].opcode, Some(51));
    assert_eq!(
        model.instructions[0].fields.as_ref().unwrap().get("funct7"),
        Some(&0)
    );
    assert_eq!(model.instructions[0].asm.all().len(), 2);
}

#[test]
fn whole_table_macro_merges_with_row_attributes() {
    let source = plus(
        r#"
[family.M]
form = "R"
opcode = 51
asm = "op {rd:r32:out}"
match = "${constants}"
rows = [{ inst = "A", constants = { funct3 = 0, funct7 = 0 }, match = { funct7 = 1 } }]
"#,
    );
    let model = parse_and_validate(&source).unwrap();
    let fields = model.instructions[0].fields.as_ref().unwrap();
    assert_eq!(fields.get("funct3"), Some(&0), "共享表的其他键不能丢失");
    assert_eq!(fields.get("funct7"), Some(&1), "行属性优先");
}

#[test]
fn arrays_replace_and_tables_merge_before_expansion() {
    let source = plus(
        r#"
[family.M]
form = "R"
opcode = 51
asm = "op {rd:r32:out}"
effect = ["Pure"]
match = { funct3 = 0, funct7 = 0 }
rows = [{ inst = "A", effect = [], match = { funct7 = 1 } }]
"#,
    );
    let model = parse_and_validate(&source).unwrap();
    assert!(model.instructions[0].effect.is_empty());
    assert_eq!(
        model.instructions[0].fields.as_ref().unwrap().get("funct3"),
        Some(&0)
    );
    assert_eq!(
        model.instructions[0].fields.as_ref().unwrap().get("funct7"),
        Some(&1)
    );
}

#[test]
fn macro_failures_are_specific_and_located() {
    for (asm, rows, expected) in [
        ("op {rd:${ty}:out}", "[{inst='A'}]", "缺少宏参数 `ty`"),
        (
            "op {rd:${ty=r32}:out}, {rs1:${ty=r32}}",
            "[{inst='A'}]",
            "重复声明默认值",
        ),
        (
            "${mn.lower} {rd:r32:out}",
            "[{inst='A',mn=32}]",
            "只接受字符串",
        ),
        ("op${value}", "[{inst='A',value=[1,2]}]", "只能是标量"),
        ("op {rd:${ty}:out}", "[{inst='A',typo='r32'}]", "typo"),
        ("op ${part", "[{inst='A'}]", "没有闭合"),
        ("op ${part=${other}}", "[{inst='A'}]", "不能嵌套宏"),
        ("op ${inst=x}", "[{inst='A'}]", "不能声明默认值"),
    ] {
        let error = err_msg(&macro_source(asm, rows));
        assert!(
            error.contains(expected) && error.contains("[family.M]"),
            "{expected}: {error}"
        );
    }
}

#[test]
fn fragment_contents_are_not_recursively_expanded() {
    let source = macro_source(
        "op ${fragment}",
        "[{inst='A',fragment='{rd:${ty=r32}:out}'}]",
    );
    assert!(
        parse_and_validate(&source).is_err(),
        "片段中遗留的宏不得被递归执行"
    );
}

#[test]
fn expanded_operands_report_variant_and_template_origin() {
    for (asm, rows, expected) in [
        ("op {rd:r32:${role}}", "[{inst='A',role='wrong'}]", "角色"),
        ("op {rd:${ty}:out}", "[{inst='A',ty='missing'}]", "missing"),
        (
            "op {rd:r32:out@${field}}",
            "[{inst='A',field='missing'}]",
            "missing",
        ),
    ] {
        let error = err_msg(&macro_source(asm, rows));
        assert!(
            error.contains(expected) && error.contains("[family.M]") && error.contains("变体 `A`"),
            "{error}"
        );
    }
}

#[test]
fn default_operand_errors_keep_macro_sites_for_quoted_families() {
    let source = macro_source("op {rd:r32:${role=wrong}}", "[{inst='A'}]")
        .replace("[family.M]", "[family.\"M\"]");
    let error = err_msg(&source);
    for expected in [
        "[family.M]",
        "变体 `A`",
        "参数 `role`",
        "asm 字符",
        "模板在",
    ] {
        assert!(
            error.contains(expected),
            "缺少诊断上下文 {expected}：{error}"
        );
    }
}

#[test]
fn invalid_typed_substitution_reports_its_parameter() {
    let source = macro_source("op {rd:r32:out}", "[{inst='A',op=[]}]")
        .replace("opcode = 51", "opcode = '${op}'");
    let error = err_msg(&source);
    assert!(
        error.contains("参数 `op`") && error.contains("opcode 字符"),
        "{error}"
    );
}

#[test]
fn removed_family_surfaces_are_rejected() {
    for extra in [
        "body = { form = 'R' }",
        "vary = { name = ['A'] }",
        "params = { ty = 'r32' }",
    ] {
        let source = format!(
            "{}\n{extra}\n",
            macro_source("op {rd:r32:out}", "[{inst='A'}]")
        );
        assert!(err_msg(&source).contains("未知共享属性"));
    }
    let source = macro_source("op {rd:r32:out}", "[{inst='A',asm='other {rd:r32:out}'}]");
    assert!(err_msg(&source).contains("不能覆盖 asm"));
    let old = macro_source("{mn} {rd:r32:out}", "[{inst='A',mn='op'}]");
    assert!(
        err_msg(&old).contains("未知宏参数"),
        "旧族插值不能被继续接受"
    );
}

#[test]
fn legacy_migration_keeps_effective_operands_and_constants() {
    let old = plus(
        r#"
[family.M]
body = { form = "R", opcode = 51, match = { funct3 = 0 } }
rows = [
  { inst = "A", asm = "add {rd:r32:out}, {rs1:r32}", match = { funct7 = 0 } },
  { inst = "B", asm = "cmp {rd:r64}, {rs1:r64}", match = { funct7 = 1 } },
]
"#,
    );
    let migrated = crate::spec_migrate::migrate_spec_text(&old).unwrap();
    let actual = parse_and_validate(&migrated).unwrap();
    let expected = parse_and_validate(&plus(
        r#"
[inst.A]
form = "R"
opcode = 51
match = { funct3 = 0, funct7 = 0 }
asm = "add {rd:r32:out}, {rs1:r32}"
[inst.B]
form = "R"
opcode = 51
match = { funct3 = 0, funct7 = 1 }
asm = "cmp {rd:r64}, {rs1:r64}"
"#,
    ))
    .unwrap();
    for (mut actual, expected) in actual.instructions.into_iter().zip(expected.instructions) {
        actual.from_template = None;
        assert_eq!(actual, expected);
    }
    assert_eq!(
        migrated,
        crate::spec_migrate::migrate_spec_text(&migrated).unwrap()
    );
}

#[test]
fn legacy_parameter_collision_does_not_add_instruction_semantics() {
    let old = plus(
        r#"
[family.M]
body = { form = "R", opcode = 51, asm = "op{word_size} {rd:r32:out}" }
rows = [{ inst = "A", word_size = 32 }]
"#,
    );
    let migrated = crate::spec_migrate::migrate_spec_text(&old).unwrap();
    assert!(migrated.contains("macro_word_size"));
    let model = parse_and_validate(&migrated).unwrap();
    assert_eq!(
        model.instructions[0].word_size, None,
        "旧写法中被当作纯参数的字段不能在迁移后增加语义"
    );
    assert_eq!(model.instructions[0].asm, "op32 {rd}");
}

//! 内联操作数声明与字段绑定：类型、角色、编码目标在一个占位符中表达。
//! 验证显式绑定与位置绑定等价、错误诊断、顺序标记和模板引用。
use forge_isa_dsl::report;
mod common;

/// 内联写法的**位置回退**基线（模板只写 `{名字:槽}`，不写 `@字段`——字段靠同名/位置绑定）。
fn spec_positional() -> String {
    r##"[meta]
name = "inline"
endian = "little"

[encoding]
kind = "fixed"
bits = 16

[reg.gpr8]
names = ["R0", "R1", "R2", "R3"]

[operand.g]
kind = "reg"
class = "gpr8"

[operand.imm5]
kind = "imm"
bits = 5
signed = true

[form.RR]
fields = [
  "opcode[15:12]",
  "rd:u3[11:8]",
  "rs1[7:5]",
]

[form.RI]
fields = [
  "opcode[15:12]",
  "rd:u3[11:8]",
  "imm[4:0]",
]

[inst.ADD]
form = "RR"
opcode = 1
asm = "add {dst:g:out}, {src:g}"
effect = ["Pure"]

[inst.MOVI]
form = "RI"
opcode = 3
asm = "movi {dst:g:out}, {imm:imm5}"
effect = ["Pure"]

[inst.BRZ]
form = "RI"
opcode = 4
asm = "brz {src:g}, {target:imm5}"
effect = ["Branch"]

[inst.NOP]
opcode = 0
asm = "nop"
effect = ["Pure"]
"##
    .to_string()
}

/// 等价的内联写法：声明 + 显式字段绑定（`ADD` 的 `src` 在 RR 里就是 `rs1`；
/// `BRZ` 的 `src` 在 RI 里落在 `rd`——旧写法靠位置回退，这里写出来）。
fn spec_inline() -> String {
    r##"[meta]
name = "inline"
endian = "little"

[encoding]
kind = "fixed"
bits = 16

[reg.gpr8]
names = ["R0", "R1", "R2", "R3"]

[operand.g]
kind = "reg"
class = "gpr8"

[operand.imm5]
kind = "imm"
bits = 5
signed = true

[form.RR]
fields = [
  "opcode[15:12]",
  "rd:u3[11:8]",
  "rs1[7:5]",
]

[form.RI]
fields = [
  "opcode[15:12]",
  "rd:u3[11:8]",
  "imm[4:0]",
]

[inst.ADD]
form = "RR"
opcode = 1
asm = "add {dst:g:out@rd}, {src:g@rs1}"
effect = ["Pure"]

[inst.MOVI]
form = "RI"
opcode = 3
asm = "movi {dst:g:out@rd}, {imm:imm5@imm}"
effect = ["Pure"]

[inst.BRZ]
form = "RI"
opcode = 4
asm = "brz {src:g@rd}, {target:imm5@imm}"
effect = ["Branch"]

[inst.NOP]
opcode = 0
asm = "nop"
effect = ["Pure"]
"##
    .to_string()
}

/// 取谱的报错文本（`report::insts` 的错误是诊断行，用 `Debug` 渲染）。
fn errs(spec: &str) -> String {
    match report::insts(spec) {
        Ok(_) => panic!("这份谱本应报错"),
        Err(diags) => format!("{diags:?}"),
    }
}

/// 两种内联写法——**位置回退**（`{dst:g:out}`）与**显式 `@` 绑定**（`{@rd:g:out}`）——在
/// `insts` 报告面**逐字段相同**（操作数表、渲染文本、生效编码键）；唯一允许不同的是
/// "绑定来源"那一列的标注（v22 ③ 特意显示的）。
#[test]
fn inline_form_matches_legacy_report() {
    let (_l, legacy) = report::insts(&spec_positional()).expect("位置回退谱");
    let (_i, inline) = report::insts(&spec_inline()).expect("内联写法谱");
    assert_eq!(legacy.len(), inline.len(), "指令条数应一致");
    for (a, b) in legacy.iter().zip(inline.iter()) {
        assert_eq!(a.name, b.name);
        // 「操作数表」比到 `→ 字段` **之前**：v22 ③ 起这一列还带**绑定来源**，而来源允许不同
        //（旧写法显式写 `bind`、新写法写 `{名字:槽@字段}`，结果相同、来源标注不同——正是要显示的东西）。
        let strip = |v: &Vec<String>| -> Vec<String> {
            v.iter()
                .map(|s| s.split(" → ").next().unwrap_or(s).to_string())
                .collect()
        };
        assert_eq!(
            strip(&a.ops),
            strip(&b.ops),
            "[{0}] 操作数表（名字:槽:角色）应一致",
            a.name
        );
        // v22 ③：每一项都带"字段 + 来源"，来源只会是这三种（内联与旧写法的**结果**一致，
        // 标注可以不同）。
        for s in &b.ops {
            assert!(s.contains("→ 字段 "), "操作数项应带字段：{s}");
            assert!(
                ["显式 @", "同名", "位置回退"].iter().any(|k| s.contains(k)),
                "操作数项应带来源标注：{s}"
            );
        }
        assert_eq!(
            a.asm, b.asm,
            "[{0}] 渲染文本应一致（绑定占位符不打印）",
            a.name
        );
        assert_eq!(a.form, b.form);
        assert_eq!(a.opcode, b.opcode, "[{0}] opcode", a.name);
    }
}

/// 旧独立绑定占位符不再接受，并给出新写法。
#[test]
fn detached_binding_is_rejected_with_migration_hint() {
    let bad = spec_inline().replace("{src:g@rs1}", "{@rs1:imm5}{src:g}");
    let msg = errs(&bad);
    assert!(
        msg.contains("独立绑定占位符已删除") && msg.contains("@字段"),
        "错误应给出迁移提示：{msg}"
    );
}

/// 声明中的绑定字段不能为空。
#[test]
fn empty_binding_fails_closed() {
    let bad = spec_inline().replace("{src:g@rs1}", "{src:g@}");
    let msg = errs(&bad);
    assert!(msg.contains("非法声明"), "错误应说明声明不合法：{msg}");
}

/// 不存在的字段名（form 里没有）也要报错——绑定是显式的，不许静默回退。
#[test]
fn binding_to_undeclared_field_fails_closed() {
    let bad = spec_inline().replace("{src:g@rs1}", "{src:g@nope}");
    let msg = errs(&bad);
    assert!(msg.contains("nope"), "错误应点名该字段：{msg}");
}

/// **v22：`ops` 键已删**（`#[serde(skip)]`）——照着旧写法写谱现在报"未知键"，由未知键建议点名。
#[test]
fn ops_key_is_gone_and_reports_unknown_field() {
    let bad = spec_inline().replace(
        r#"asm = "add {dst:g:out@rd}, {src:g@rs1}""#,
        "ops = [\"dst:g:out\", \"src:g\"]\nasm = \"add {dst:g:out@rd}, {src:g@rs1}\"",
    );
    let msg = errs(&bad);
    assert!(
        msg.contains("unknown field") && msg.contains("ops"),
        "旧 `ops` 键应报未知键并点名：{msg}"
    );
}

/// 多模板（`asm = [...]` 的别名写法）必须声明同一组操作数。
#[test]
fn templates_must_declare_the_same_operands_fails_closed() {
    let bad = spec_inline().replace(
        r#"asm = "add {dst:g:out@rd}, {src:g@rs1}""#,
        "asm = [\"add {dst:g:out@rd}, {src:g@rs1}\", \"add {src:g@rs1}, {dst:g:out@rd}\"]",
    );
    let msg = errs(&bad);
    assert!(
        msg.contains("相对顺序不一致") || msg.contains("声明不一致"),
        "错误应说明各模板的声明序必须一致（顺序 = 编码序）：{msg}"
    );
}

/// 每份完整发行谱都必须保留合法的操作数声明，包括共享片段中的定义。
#[test]
fn shipped_specs_still_parse() {
    for (path, spec) in common::shipped_specs() {
        report::insts(&spec.text)
            .unwrap_or_else(|e| panic!("{} 应仍能解析：{e:?}", path.display()));
    }
}

/// `#序号`：把"**出现序 ≠ 编码序**"说出来——声明按序号排序后成为编码序，模板照旧按出现序打印。
///
/// 这条是顺序敏感指令的唯一出口（实测 100 条指令的出现序 ≠ 旧 `ops` 序，其中 75 条原本靠
/// 位置回退才编对）⇒ 不标就静默改语义，所以这里把它钉死。
#[test]
fn explicit_order_marker_decides_encoding_order() {
    let src = r##"[meta]
name = "ord"
endian = "little"

[encoding]
kind = "fixed"
bits = 16

[reg.gpr]
names = ["R0", "R1"]

[operand.g]
kind = "reg"
class = "gpr"

[form.F]
fields = ["opcode[15:12]", "rd:u3[11:8]", "rs1[7:5]"]

[inst.REV]
form = "F"
opcode = 1
asm = "rev {src:g@rs1#1}, {dst:g:out@rd#0}"
effect = ["Pure"]
"##;
    let (_m, rows) = report::insts(src).expect("带 #序号 的谱应能解析");
    let row = rows.iter().find(|r| r.name == "REV").expect("应有 REV");
    assert_eq!(
        row.ops,
        vec![
            "dst:g:out → 字段 rd（显式 @）",
            "src:g → 字段 rs1（显式 @）"
        ],
        "编码序应由 #序号 决定（dst#0 在前），并标出绑定来源：{row:?}"
    );
    assert!(
        row.asm.contains("{0}") && row.asm.contains("{1}"),
        "模板按出现序打印（src 在前），规范化后应是 {{1}}, {{0}}：{}",
        row.asm
    );
}

/// 部分标注（有的声明带 `#序号`、有的不带）⇒ 报错，不许猜。
#[test]
fn partial_order_marker_fails_closed() {
    let bad = r##"[meta]
name = "ord2"

[encoding]
kind = "fixed"
bits = 16

[reg.gpr]
names = ["R0", "R1"]

[operand.g]
kind = "reg"
class = "gpr"

[form.F]
fields = ["opcode[15:12]", "rd:u3[11:8]", "rs1[7:5]"]

[inst.HALF]
form = "F"
opcode = 1
asm = "half {a:g#0}, {b:g}"
"##;
    let msg = errs(bad);
    assert!(
        msg.contains("要么都写") || msg.contains("#序号"),
        "部分标注应报错：{msg}"
    );
}

/// 编号解析必须完整消费文本；溢出不能悄悄当成未标注。
#[test]
fn malformed_declaration_suffixes_fail_closed() {
    for suffix in [
        "@",
        "@@rs1",
        "@[rs1",
        "@[]",
        "@rs1:in",
        "#",
        "#x",
        "#4294967296",
    ] {
        let bad = spec_inline().replace("{src:g@rs1}", &format!("{{src:g{suffix}}}"));
        assert!(errs(&bad).contains("非法声明"), "应拒绝后缀：{suffix}");
    }
}

/// 别名模板可引用已有声明，不会产生额外操作数。
#[test]
fn alias_templates_reuse_operand_declarations() {
    let source = spec_inline().replace(
        r#"asm = "add {dst:g:out@rd}, {src:g@rs1}""#,
        r#"asm = ["add {dst:g:out@rd}, {src:g@rs1}", "plus {dst}, {src}"]"#,
    );
    let (_, rows) = report::insts(&source).expect("别名引用合法");
    assert_eq!(rows.iter().find(|r| r.name == "ADD").unwrap().ops.len(), 2);
}

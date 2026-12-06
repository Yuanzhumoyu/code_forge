//! **未知键建议**（v22 ③）：TOML 里写错键名时，诊断必须点明**所属节**并给出**编辑距离 ≤2**
//! 的候选（实现见 `forge_isa_dsl::schema::unknown_key_hint`）——serde 原文只有
//! ``unknown field `xx` ``，作者得自己回查是哪一节、更像哪个键。

use forge_isa_dsl::report::{self, DiagLine};

/// 诊断文本（`DiagLine` 的 `Debug` 含 `msg` 字段，与 `inline_ops.rs` 同一口径）。
fn rendered(diags: Vec<DiagLine>) -> String {
    format!("{diags:?}")
}

/// 最小可解析谱（定宽 16 位、一个 imm 槽），只替换 `[inst.A]` 里的一行。
fn spec_with(line: &str) -> String {
    format!(
        r#"[meta]
name = "t"
[encoding]
kind = "fixed"
bits = 16
[reg.g]
count = 8
[operand.imm4]
kind = "imm"
bits = 4
[form.F]
fields = ["opcode[15:12]", "imm4[3:0]"]
[inst.A]
{line}
opcode = 1
asm = "a {{k:imm4}}"
"#
    )
}

#[test]
fn unknown_key_gets_section_and_near_candidate() {
    let err = rendered(report::insts(&spec_with("forn = \"F\"")).unwrap_err());
    assert!(
        err.contains("unknown field `forn`"),
        "要保留 serde 原文：{err}"
    );
    assert!(err.contains("`inst.A`"), "要点明所属节：{err}");
    assert!(
        err.contains("你是不是想写 `form`"),
        "编辑距离 1 的 `form` 必须被建议出来：{err}"
    );
    assert!(
        err.contains("本节合法键"),
        "没有近候选时也要列出本节的键：{err}"
    );
    // 建议里不该出现已撤出对外表面的遗留键（v22：`ops`/`bind` 不在 schema 里）。
    assert!(
        !err.contains("`ops`") && !err.contains("`bind`"),
        "遗留键不该出现在建议里：{err}"
    );
}

#[test]
fn unknown_key_in_form_section_points_at_that_section() {
    let src = r#"[meta]
name = "t"
[encoding]
kind = "fixed"
bits = 16
[reg.g]
count = 8
[operand.imm4]
kind = "imm"
bits = 4
[form.F]
fieldz = ["opcode[15:12]"]
[inst.A]
form = "F"
opcode = 1
asm = "a {k:imm4}"
"#;
    let err = rendered(report::insts(src).unwrap_err());
    assert!(err.contains("unknown field `fieldz`"), "{err}");
    assert!(err.contains("`form.F`"), "要点明是 form 节：{err}");
    assert!(
        err.contains("你是不是想写 `fields`"),
        "编辑距离 1 的 `fields` 必须被建议出来：{err}"
    );
}

/// **跨节引用名**拼错（v28 P1-2）：名字不是 TOML 键，serde 帮不上忙——校验器原文只有一句
/// "未声明"。现在按"最接近"补一个候选（`diag::closest`），没有近候选时原文照旧。
mod cross_section_names {
    use forge_isa_dsl::report::{self, DiagLine};

    fn rendered(diags: Vec<DiagLine>) -> String {
        format!("{diags:?}")
    }

    /// 寄存器名特意取互不相近的：拼错后的"最接近"必须唯一。
    fn spec(extra: &str) -> String {
        format!(
            r#"[meta]
name = "t"
[encoding]
kind = "fixed"
bits = 16
[reg.gpr16]
names = ["SRC", "DST", "TMP"]
[operand.g]
kind = "reg"
class = "gpr16"
[operand.imm4]
kind = "imm"
bits = 4
[form.RR]
fields = ["opcode[15:12]", "rd[11:8]", "rs1[7:4]"]
[form.RI]
fields = ["opcode[15:12]", "rd[11:8]", "imm4[3:0]"]
[inst.ADD]
form = "RR"
opcode = 1
asm = "add {{dst:g:out}}, {{src:g}}"
{extra}
"#
        )
    }

    fn err(extra: &str) -> String {
        rendered(report::insts(&spec(extra)).unwrap_err())
    }

    #[test]
    fn typoed_form_gets_closest_candidate() {
        let e = err("[inst.MUL]\nform = \"RII\"\nopcode = 2\nasm = \"mul {dst:g:out}, {src:g}\"\n");
        assert!(
            e.contains("form 'RII' is not declared in [form.<名字>]（最接近：'RI'？）"),
            "{e}"
        );
    }

    #[test]
    fn typoed_instruction_reference_in_lowering_gets_closest_candidate() {
        let e = err("[[lower.Iadd]]\ninsts = [\"ADB {out}, {0}\"]\n");
        assert!(
            e.contains("未声明的指令/别名 'ADB'（最接近：'ADD'？）"),
            "{e}"
        );
        // 只差大小写也算拼错（引用名大小写敏感），并照样被认出来。
        let e = err("[[lower.Iadd]]\ninsts = [\"add {out}, {0}\"]\n");
        assert!(
            e.contains("未声明的指令/别名 'add'（最接近：'ADD'？）"),
            "{e}"
        );
    }

    #[test]
    fn typoed_physical_register_gets_closest_candidate() {
        let e = err("[machine]\nscratch = [\"DSX\"]\n");
        // 寄存器名在消息里带双引号（Debug 输出是转义过的），所以只对后半句断言。
        assert!(
            e.contains("不在任何已声明 [reg.*] 组内（最接近：'DST'？）"),
            "{e}"
        );
    }

    /// 没有近候选时不制造噪音：原文照旧，不出现"最接近"。
    #[test]
    fn no_candidate_no_suggestion() {
        let src = "[meta]\nname = \"t\"\n[encoding]\nkind = \"fixed\"\nbits = 16\n\
                   [reg.gpr16]\nnames = [\"SRC\", \"DST\", \"TMP\"]\n\
                   [operand.g]\nkind = \"reg\"\nclass = \"gpr16\"\n\
                   [form.R]\nfields = [\"opcode[15:12]\", \"rd[11:8]\"]\n\
                   [inst.A]\nform = \"X\"\nopcode = 1\nasm = \"a {dst:g:out}\"\n\
                   [machine]\nscratch = [\"ZZZZZZ\"]\n";
        let e = rendered(report::insts(src).unwrap_err());
        assert!(
            e.contains("form 'X' is not declared in [form.<名字>]"),
            "{e}"
        );
        assert!(
            e.contains("ZZZZZZ") && e.contains("不在任何已声明 [reg.*] 组内"),
            "{e}"
        );
        assert!(!e.contains("最接近"), "没有近候选就不该出现建议：{e}");
    }
}

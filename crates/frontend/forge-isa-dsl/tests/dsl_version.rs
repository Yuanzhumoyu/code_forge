//! **可选的语法版本声明** `[meta].dsl`（v28 P1-6）。
//!
//! 谱可以声明它按哪一版 ISA-DSL 写（`dsl = "v22"`）。不写不报错；写了就给出两件事：
//! 声明得比本工具链**新** ⇒ 校验期直接拒绝（谱可能用了这里还不认识的语法）；
//! 声明得**旧** ⇒ 合法，但遇到未知键时诊断带上"谱声明 vNN、现行 v22"的对照。

use forge_isa_dsl::report::{self, DiagLine};
use forge_isa_dsl::schema::{DSL_VERSION, parse_dsl_version};

/// 最小可解析的定宽谱；`meta_extra` 追加进 `[meta]`，`inst_extra` 追加在指令之后。
fn spec(meta_extra: &str, inst_extra: &str) -> String {
    format!(
        "[meta]\nname = \"t\"\n{meta_extra}\n[encoding]\nkind = \"fixed\"\nbits = 16\n\
         [reg.gpr16]\ncount = 8\n[operand.g]\nkind = \"reg\"\nclass = \"gpr16\"\n\
         [form.F]\nfields = [\"opcode[15:12]\", \"rd[11:8]\", \"rs1[7:4]\"]\n\
         [inst.A]\nform = \"F\"\nopcode = 1\nasm = \"a {{dst:g:out}}, {{src:g}}\"\n{inst_extra}"
    )
}

/// 指令里多写一个未知键（`forn`：`form` 的手滑）。
const UNKNOWN_KEY: &str =
    "[inst.B]\nforn = \"F\"\nopcode = 2\nasm = \"b {{dst:g:out}}, {{src:g}}\"\n";

fn diags(src: &str) -> Vec<DiagLine> {
    report::validate(src)
}

#[test]
fn version_strings_are_parsed() {
    assert_eq!(parse_dsl_version("v22"), Some(22));
    assert_eq!(parse_dsl_version("v0"), Some(0));
    for bad in ["22", "v", "V22", "vv22", "v22a", "v2 2", ""] {
        assert_eq!(parse_dsl_version(bad), None, "{bad:?} 不该被当成版本号");
    }
    assert_eq!(DSL_VERSION, 22, "现行语法版本；改它要同步文档与 CHANGELOG");
}

/// 不写、写现行版本、写更旧的版本都合法——声明本身不改变任何判定。
#[test]
fn absent_current_and_older_declarations_are_legal() {
    for declared in ["", "dsl = \"v22\"\n", "dsl = \"v18\"\n"] {
        let found = diags(&spec(declared, ""));
        assert!(found.is_empty(), "dsl {declared:?}：{found:?}");
    }
}

/// 声明得比本工具链新 ⇒ 拒绝，并说清原因（谱可能用了这里还不认识的语法）。
#[test]
fn newer_declaration_is_rejected() {
    let found = diags(&spec("dsl = \"v99\"\n", ""));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].code, "DSL-META");
    assert!(
        found[0].msg.contains("比本工具链的 v22 新"),
        "要点明是版本更新：{}",
        found[0].msg
    );
}

/// 不是 `v` + 数字 ⇒ 拒绝，并给出正确写法。
#[test]
fn malformed_declaration_is_rejected() {
    for bad in ["\"22\"", "\"version22\"", "\"v\""] {
        let found = diags(&spec(&format!("dsl = {bad}\n"), ""));
        assert_eq!(found.len(), 1, "dsl = {bad}：{found:?}");
        assert_eq!(found[0].code, "DSL-META");
        assert!(found[0].msg.contains("应形如"), "{}", found[0].msg);
    }
}

/// 声明了旧版本又遇到未知键 ⇒ 未知键的诊断带上版本对照；没声明或声明的是现行版本则不带。
#[test]
fn older_declaration_annotates_unknown_keys() {
    let older = diags(&spec("dsl = \"v18\"\n", UNKNOWN_KEY));
    assert!(
        older.iter().any(|d| d.msg.contains("unknown field `forn`")),
        "{older:?}"
    );
    assert!(
        older
            .iter()
            .any(|d| d.msg.contains("谱声明 dsl = \"v18\"，本工具链现行 v22")),
        "要带上版本对照：{older:?}"
    );

    for declared in ["", "dsl = \"v22\"\n"] {
        let found = diags(&spec(declared, UNKNOWN_KEY));
        assert!(
            found.iter().any(|d| d.msg.contains("unknown field `forn`")),
            "{found:?}"
        );
        assert!(
            !found.iter().any(|d| d.msg.contains("谱声明")),
            "没声明或声明现行版本时不该出现对照：{found:?}"
        );
    }
}

/// `dsl` 写在别的节里不算声明（`[inst.A]` 下的 `dsl` 是未知键）。
#[test]
fn declaration_only_counts_in_meta() {
    let found = diags(&spec("", "dsl = \"v18\"\n"));
    assert!(
        found.iter().any(|d| d.msg.contains("unknown field `dsl`")),
        "{found:?}"
    );
    assert!(
        !found.iter().any(|d| d.msg.contains("谱声明")),
        "别的节里的同名键不该被当成声明：{found:?}"
    );
}

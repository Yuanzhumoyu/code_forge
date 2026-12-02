//! 目标声明同时引用对象和辅助符号；字符串不能隐式进入数值表达式。
use std::path::Path;
const SPEC: &str = include_str!("../../../backend/forge-codegen/tests/isa/sequence100.toml");

fn expand(expression: &str) -> Result<(), String> {
    // TOML 单引号保留表达式中的 Rust 字面量，避免两层转义改变测试输入。
    let source = SPEC.replace(
        "insts = [\"DESCRIPTOR R0, {global}\", \"RESOLVE R1, R0\", \"MOV {out}, R1\"]",
        &format!(
            "insts = ['DESCRIPTOR R0, {{{expression}}}', 'RESOLVE R1, R0', 'MOV {{out}}, R1']"
        ),
    );
    forge_isa_dsl::expand_str(&source, "probe", Path::new("symbols.toml"))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[test]
fn ordinary_and_runtime_names_accept_unicode_and_literal_escapes() {
    for expression in [
        r#"symbol("G0")"#,
        r#"runtime("G0")"#,
        r#"runtime("解析器")"#,
        r#"symbol("quote\"slash\\")"#,
    ] {
        expand(expression).unwrap();
    }
}

#[test]
fn invalid_names_types_arity_and_unterminated_literals_are_rejected() {
    for expression in [
        r#"symbol("")"#,
        r#"runtime("nul\0")"#,
        "symbol(1)",
        "runtime(global)",
        "symbol()",
        r#""ordinary""#,
        r#"symbol("unfinished)"#,
    ] {
        assert!(expand(expression).is_err(), "{expression}");
    }
}

#[test]
fn function_identity_accepts_symbol_slots_and_rejects_arithmetic() {
    expand("callee").unwrap();
    for expression in ["callee + 1", "-callee", "bits(callee, 0, 8)"] {
        assert!(
            expand(expression).is_err(),
            "函数身份不能参与数值运算：{expression}"
        );
    }
}

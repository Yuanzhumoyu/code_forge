//! 声明序靠**行首的节头**还原，不靠全局文本搜索。
//!
//! `parse` 把 `BTreeMap`（字母序）还原成源码声明序——`[inst.<名>]`、`[form.<名>]`、
//! `[pred.<名>]`、`[[lower.<名字>]]` 四处都如此。2026-12-05 之前它们用
//! `source.find("[inst.X]")` 搜节头文本：谱里一句**排在真节之前**的注释（"见 `[inst.B]`"）
//! 就会把 B 的位置算到注释那里，声明序随之改变；而指令的声明序决定别名首匹配与解码分派，
//! lowering 的声明序是裁决的最后一档。这里钉住：伪节头（注释里、字符串里、带反引号）
//! 不改变声明序。
//!
//! 每个用例的文档都同时满足：头序 ≠ 字母序（否则 `BTreeMap` 迭代序碰巧也对，测不出
//! 位置查找有没有生效），且伪节头排在真节之前（旧实现会算错）。

use super::parse_and_validate;

fn inst(name: &str, opcode: u32) -> String {
    format!(
        "[inst.{name}]\nform = \"RR\"\nopcode = {opcode}\nasm = \"{} {{dst:g:out}}, {{src:g}}\"\n",
        name.to_lowercase()
    )
}

fn base(extra: &str) -> String {
    format!(
        "[meta]\nname = \"t\"\n[encoding]\nkind = \"fixed\"\nbits = 16\n\
         [reg.gpr16]\ncount = 8\n[operand.g]\nkind = \"reg\"\nclass = \"gpr16\"\n\
         [form.RR]\nfields = [\"opcode[15:12]\", \"rd[11:8]\", \"rs1[7:4]\"]\n\
         [inst.MOV]\nform = \"RR\"\nopcode = 1\nasm = \"mov {{dst:g:out}}, {{src:g}}\"\n\
         {extra}"
    )
}

const MOV_RULE: &str = "insts = [\"MOV {out}, {0}\"]\n";

#[test]
fn instruction_order_comes_from_real_headers_not_from_mentions() {
    // 伪节头两种写法都试：注释里的（带反引号）与字符串值里的。
    for mention in [
        format!("# 见 `[inst.BBB]`：与下面三条同形\n{}", inst("CCC", 4)),
        "[inst.CCC]\ndoc = \"参见 [inst.BBB]\"\nform = \"RR\"\nopcode = 4\n\
             asm = \"ccc {dst:g:out}, {src:g}\"\n"
            .to_string(),
    ] {
        let doc = base(&format!("{mention}{}{}", inst("AAA", 2), inst("BBB", 3)));
        let m = parse_and_validate(&doc).expect("谱合法");
        let names: Vec<&str> = m.instructions.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["MOV", "CCC", "AAA", "BBB"], "头序是 CCC、AAA、BBB");
    }
}

#[test]
fn lowering_order_comes_from_real_headers_not_from_mentions() {
    // 头序：PPU、RRU、QQU；字母序：PPU、QQU、RRU；伪节头排在最前面。
    let doc = base(&format!(
        "# 见 [[lower.QQU]]\n[[lower.PPU]]\n{MOV_RULE}\n\
         [[lower.RRU]]\n{MOV_RULE}\n[[lower.QQU]]\n{MOV_RULE}"
    ));
    let m = parse_and_validate(&doc).expect("谱合法");
    let ops: Vec<&str> = m.lowering.iter().map(|r| r.op.as_str()).collect();
    assert_eq!(ops, ["PPU", "RRU", "QQU"]);
}

/// 同名多块：第 i 块对应节头的第 i 次**真实**出现——注释里的伪节头不占号。
#[test]
fn repeated_lower_blocks_pair_with_real_headers() {
    let doc = base(
        "# [[lower.DUP]]\n[[lower.Solo]]\ninsts = [\"MOV {out}, {0}\"]\n\n\
         [[lower.DUP]]\nwhen = { eq = [\"rd\", 16] }\ninsts = [\"MOV {out}, {0}\"]\n\n\
         [[lower.DUP]]\nwhen = { eq = [\"rd\", 32] }\ninsts = [\"MOV {out}, {0}\"]",
    );
    let m = parse_and_validate(&doc).expect("谱合法");
    // (op, when 里 `eq = ["rd", N]` 的 N)：头序 = Solo、DUP(rd=16)、DUP(rd=32)。
    let seen: Vec<(&str, Option<i64>)> = m
        .lowering
        .iter()
        .map(|r| {
            let rd = r
                .when
                .as_ref()
                .and_then(|w| w.get("eq"))
                .and_then(|e| e.get(1))
                .and_then(|v| v.as_integer());
            (r.op.as_str(), rd)
        })
        .collect();
    assert_eq!(seen, [("Solo", None), ("DUP", Some(16)), ("DUP", Some(32))]);
}

#[test]
fn form_order_comes_from_real_headers_not_from_mentions() {
    let form = |name: &str, hi: u32| {
        format!("[form.{name}]\nfields = [\"opcode[15:{hi}]\", \"rd[{hi}:{hi}]\"]\n")
    };
    // 头序：FA、FB、FC；字母序相同（测不出位置查找）；所以让伪节头排在 FA 之前。
    let doc = base(&format!(
        "# [form.FC]\n{}{}{}",
        form("FA", 12),
        form("FB", 13),
        form("FC", 14)
    ));
    let m = parse_and_validate(&doc).expect("谱合法");
    let names: Vec<&str> = m.forms.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["RR", "FA", "FB", "FC"]);
}

#[test]
fn pred_order_comes_from_real_headers_not_from_mentions() {
    let doc = base(
        "# [pred.r]\n[pred.p]\nexpr = { eq = [\"rd\", 32] }\n\
         [pred.s]\nexpr = { eq = [\"rd\", 16] }\n[pred.r]\nexpr = { eq = [\"rd\", 8] }",
    );
    let m = parse_and_validate(&doc).expect("谱合法");
    let names: Vec<&str> = m.derive.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["p", "s", "r"]);
}

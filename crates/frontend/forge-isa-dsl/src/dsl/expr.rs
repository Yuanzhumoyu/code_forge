//! 表达式**运算符表**（v28 P2-1）：lowering 占位符表达式的编译期解析与汇编文本里立即数
//! 表达式的运行期求值共用这一张表。
//!
//! 此前是两份近似实现，而且已经漂移：占位符解析器用 C 式优先级，汇编期求值器只有两档
//! （`+ - |` 一档，`* / % << >> & ^` 另一档且更紧），于是同一串 `4 & 3 + 1` 在 lowering
//! 里是 `4 & (3 + 1)` = 4，在汇编立即数里却是 `(4 & 3) + 1` = 1。上游汇编器（GNU as /
//! LLVM MC）与 C 一致；仓库语料里没有任何跨档混用的表达式（154 份 `.s`、226 个多运算符
//! 片段逐一核对），所以统一到 C 式优先级不改变既有字节。
//!
//! 两个 profile 只差在**收哪些运算符**，优先级是同一套：
//!
//! | | 二元 | 一元 |
//! | --- | --- | --- |
//! | 汇编文本（生成物里的 `__expr`） | `+ - * / % << >> & | ^` | `+ - ~ !` |
//! | 占位符 `[placeholder.<名>].expr` | `+ - * / << >> & | ^` | `- ~` |
//!
//! 这里只有"谁先算"。**值语义**各在各处：占位符一侧生成 Rust 运算符（随 lowering 代码跑），
//! 汇编一侧是生成物里的 `checked_*`——溢出、除零、移位越界都判为"本条候选不匹配"。
//!
//! 一元 `!` 是汇编文本里的**逻辑非**（`x == 0 ? 1 : 0`），不是按位取反：上游语料实证
//! （`lh t1, !1(zero)` 的期望位移是 0；按位取反那条写的是 `~2047`）。它只存在于汇编 profile，
//! 由 `isa/riscv64.toml` 的谱内向量钉住；占位符表达式不收它。

/// 哪一套表达式在问这张表。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Profile {
    /// 汇编文本里的立即数/位移表达式（生成物 `__expr`）。
    Asm,
    /// `[placeholder.<名>].expr`（编译期解析，生成 lowering 代码）。
    Placeholder,
}

/// 一个二元运算符：文本、优先级（越大越紧）、值语义、生成物里的 token 变体名。
pub(crate) struct BinOp {
    pub text: &'static str,
    pub prec: u8,
    pub sem: Sem,
    /// 生成物里 `__Tok` 的变体名（`Plus`/`Shl`…）；汇编 profile 据此发射 `match` 臂。
    pub asm_tok: &'static str,
}

/// 值语义。两侧各按它生成代码（Rust 运算符 / `checked_*`），表是同一份。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sem {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Shl,
    Shr,
    And,
    Or,
    Xor,
}

/// 优先级是 C 式的：`|` < `^` < `&` < `<< >>` < `+ -` < `* / %`（同档左结合）。
pub(crate) const BIN_OPS: &[BinOp] = &[
    BinOp {
        text: "|",
        prec: 1,
        sem: Sem::Or,
        asm_tok: "Pipe",
    },
    BinOp {
        text: "^",
        prec: 2,
        sem: Sem::Xor,
        asm_tok: "Caret",
    },
    BinOp {
        text: "&",
        prec: 3,
        sem: Sem::And,
        asm_tok: "Ampersand",
    },
    BinOp {
        text: "<<",
        prec: 4,
        sem: Sem::Shl,
        asm_tok: "Shl",
    },
    BinOp {
        text: ">>",
        prec: 4,
        sem: Sem::Shr,
        asm_tok: "Shr",
    },
    BinOp {
        text: "+",
        prec: 5,
        sem: Sem::Add,
        asm_tok: "Plus",
    },
    BinOp {
        text: "-",
        prec: 5,
        sem: Sem::Sub,
        asm_tok: "Minus",
    },
    BinOp {
        text: "*",
        prec: 6,
        sem: Sem::Mul,
        asm_tok: "Star",
    },
    BinOp {
        text: "/",
        prec: 6,
        sem: Sem::Div,
        asm_tok: "Slash",
    },
    // 取模只有汇编文本收：lowering 的占位符表达式历史语法里没有它。
    BinOp {
        text: "%",
        prec: 6,
        sem: Sem::Rem,
        asm_tok: "Percent",
    },
];

/// 只有汇编文本收的运算符（`%`）：占位符 profile 的解析器不认它——表达式停在它之前，
/// 报"表达式结尾有多余字符"。
pub(crate) const PLACEHOLDER_EXCLUDED: &[&str] = &["%"];

/// 占位符 profile 收的一元运算符（解析器逐个试吃）。汇编 profile 的一元运算符各有一条
/// 独立值语义的臂（`+` 恒等、`-` 取负、`~` 按位非、`!` 逻辑非），只在一处定义，见上表。
pub(crate) const UNARY_PLACEHOLDER: &[&str] = &["-", "~"];

/// 最低优先级：优先级爬升的入口下限（占位符解析器与生成物都是 `min = 它`）。
pub(crate) const MIN_PREC: u8 = 1;

/// 某个 profile 收的全部二元运算符，按表序。
pub(crate) fn bin_ops(profile: Profile) -> impl Iterator<Item = &'static BinOp> {
    BIN_OPS.iter().filter(move |op| match profile {
        Profile::Asm => true,
        Profile::Placeholder => !PLACEHOLDER_EXCLUDED.contains(&op.text),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 两个 profile 只差 `%`；优先级恰是 C 式的那几档；token 变体名互不相同。
    #[test]
    fn table_shape_is_pinned() {
        let texts = |p| bin_ops(p).map(|o| o.text).collect::<Vec<_>>();
        assert_eq!(
            texts(Profile::Asm),
            ["|", "^", "&", "<<", ">>", "+", "-", "*", "/", "%"]
        );
        assert_eq!(
            texts(Profile::Placeholder),
            ["|", "^", "&", "<<", ">>", "+", "-", "*", "/"]
        );
        let precs: Vec<(&str, u8)> = BIN_OPS.iter().map(|o| (o.text, o.prec)).collect();
        assert_eq!(
            precs,
            [
                ("|", 1),
                ("^", 2),
                ("&", 3),
                ("<<", 4),
                (">>", 4),
                ("+", 5),
                ("-", 5),
                ("*", 6),
                ("/", 6),
                ("%", 6)
            ]
        );
        let mut toks: Vec<&str> = BIN_OPS.iter().map(|o| o.asm_tok).collect();
        toks.sort_unstable();
        toks.dedup();
        assert_eq!(toks.len(), BIN_OPS.len(), "token 变体名不能重");
    }

    /// 生成物里的优先级臂与值语义臂逐条来自这张表（不许在 `quote!` 里再手抄一份）。
    #[test]
    fn generated_assembler_takes_precedence_from_the_table() {
        let src = r#"[meta]
name = "t"
[encoding]
kind = "fixed"
bits = 16
[reg.gpr16]
count = 8
[operand.g]
kind = "reg"
class = "gpr16"
[operand.i4]
kind = "imm"
bits = 4
[form.RI]
fields = ["opcode[15:12]", "rd[11:8]", "k[3:0]"]
[inst.ADDI]
form = "RI"
opcode = 1
asm = "addi {dst:g:out}, {src:g}, {k:i4}"
"#;
        let model = crate::dsl::parse_and_validate(src).expect("谱合法");
        let text = crate::dsl::codegen::generate(&model)
            .expect("生成成功")
            .to_string();
        let flat: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        for op in BIN_OPS {
            let tok = format!("__Tok::{}", op.asm_tok);
            assert!(
                flat.contains(&format!("Some({tok})=>{}u8,", op.prec)),
                "优先级臂应来自表：{tok} => {}",
                op.prec
            );
            assert!(flat.contains(&tok), "值语义臂应来自表：{tok}");
        }
        assert!(!flat.contains("__term"), "扁平两档的旧求值器应已移除");
        assert!(
            flat.contains("__bin_prec") && flat.contains("checked_rem"),
            "{flat}"
        );
    }
}

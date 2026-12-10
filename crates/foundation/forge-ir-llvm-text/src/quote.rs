//! 字符串字面量转义（display 输出与 parse 对称）。

/// 字符串字面量转义（display 输出：`"` → `\"`、`\` → `\\`），保证 parse 可读回。
pub(crate) fn fmt_quoted(s: &str) -> String {
    // 与 lexer 的 StrLit 解码对称：`\n`/`\t`/`\r`/`\0` 必须转义，否则输出
    // 含裸控制字符的文本（自家 lexer 宽容能读回，但违反"严格 LLVM 文本"承诺）。
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            _ => out.push(c),
        }
    }
    out
}

//! `forge-isa fmt`：谱的**规范形态**（v28 P1-4）。
//!
//! 只归一"只有一种合理写法"的空白，其余一律保留：
//!
//! | 归一 | 保留 |
//! | --- | --- |
//! | `键 = 值` 两侧各一个空格；点号两侧、表头方括号内不留空 | 空行的数量与位置（作者的排版） |
//! | 键与表头不缩进；行尾空白去掉 | 注释前的对齐空格；数组的排版（单行/多行、缩进、尾逗号） |
//! | 文件末尾有换行（缺了补一个）；行尾统一成原文件的主流风格（混用时取多数） | 字符串、注释与内联表内部的原文 |
//!
//! 走 `toml_edit` 的无损语法树：值保持原文，改的只有 token 之间的"装饰"，所以注释与键序
//! 都不动；写出之前再比一次语义（[`canonical`] 的安全网，不等就报错、不写）。
//!
//! 顺带守一条仓库规则——谱必须是**严格 TOML 1.0**（承载谱的 `toml` 是 1.1 解析器，比 1.0 宽）：
//! 多行内联表在这里直接报错并指出行号，而不是被悄悄接受。三份发行谱今天就已经是规范形态
//! （`tests/fmt_canonical.rs` 钉住），所以 `fmt --check` 可以直接进 CI。
//!
//! 不做的事：不重排空行、不重排数组、不展开 `include`——前两项是作者的可读性取舍
//! （riscv 用两个空行分隔指令块，别的谱用一个），强行统一会把几千行发行谱刷成一片 diff；
//! 最后一项是 `fmt --merge` 的职责。

use toml_edit::{Decor, Document, InlineTable, Item, KeyMut, RawString, Table, Value};

/// 一处内联表跨了行——严格 TOML 1.0 不收（`{ … }` 必须在一行内闭合）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrictToml {
    /// `{` 所在的行列（1-based）。
    pub line: usize,
    pub col: usize,
}

impl std::fmt::Display for StrictToml {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{}: 多行内联表不是严格 TOML 1.0（谱必须能被 1.0 解析器读出）——\
             写成一行，或改成子表；跨行只允许出现在数组里",
            self.line, self.col
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FmtError {
    /// TOML 语法错误（`toml_edit` 的原文，带行列与上下文）。
    Parse(String),
    /// 不是严格 TOML 1.0。
    StrictToml(StrictToml),
    /// 安全网：整理前后的语义不等（只可能是本模块的缺陷）。
    Semantics(String),
}

impl std::fmt::Display for FmtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FmtError::Parse(e) => write!(f, "不是合法的 TOML：{e}"),
            FmtError::StrictToml(e) => write!(f, "{e}"),
            FmtError::Semantics(e) => write!(
                f,
                "内部错误：整理前后的语义不等，已放弃写出（请把它当成 forge-isa 的缺陷上报）：{e}"
            ),
        }
    }
}

/// 把谱文本整理成规范形态。
pub fn canonical(text: &str) -> Result<String, FmtError> {
    let parsed = Document::parse(text).map_err(|e| FmtError::Parse(e.to_string()))?;
    // 先在带位置的语法树上做严格 1.0 检查：`into_mut` 之后装饰串就不再带位置了。
    if let Some(at) = first_multiline_inline_table(parsed.as_item(), text) {
        return Err(FmtError::StrictToml(position(text, at)));
    }
    let crlf = crlf_dominant(text);
    let mut doc = parsed.into_mut();
    normalize_table(doc.as_table_mut(), false);
    // 文末的尾注与空行都是作者的排版：只去行尾空白，缺换行在下面补。
    let trailing = RawString::as_str(doc.trailing()).unwrap_or("").to_string();
    doc.set_trailing(tidy(&trailing));
    // toml_edit 的编码器在值与表头之后固定写 `\n`，装饰串里却还是原文的 `\r\n`：先把全文
    // 折成 `\n`、补上文末换行，再按原文件的行尾风格统一回去。
    let mut out = doc.to_string().replace("\r\n", "\n");
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if crlf {
        out = out.replace('\n', "\r\n");
    }
    // 安全网：只动空白 ⇒ 语义必须逐值相等；不等就绝不写出。
    let before: toml::Value =
        toml::from_str(text).map_err(|e| FmtError::Semantics(e.to_string()))?;
    let after: toml::Value =
        toml::from_str(&out).map_err(|e| FmtError::Semantics(e.to_string()))?;
    if !same_value(&before, &after) {
        return Err(FmtError::Semantics("整理前后的值不同".into()));
    }
    Ok(out)
}

/// 按行号对照两份文本，列出不同的行（`--check` 用）。行数不同时，缺的一侧按空行计。
pub fn changed_lines(old: &str, new: &str) -> Vec<(usize, String, String)> {
    let (old, new) = (
        old.lines().collect::<Vec<_>>(),
        new.lines().collect::<Vec<_>>(),
    );
    (0..old.len().max(new.len()))
        .filter_map(|i| {
            let (a, b) = (old.get(i), new.get(i));
            (a != b).then(|| {
                (
                    i + 1,
                    a.copied().unwrap_or("").to_string(),
                    b.copied().unwrap_or("").to_string(),
                )
            })
        })
        .collect()
}

/// 原文件的行尾风格：CRLF 多于单独的 LF 就算 CRLF（混用的谱被统一成多数那种）。
fn crlf_dominant(text: &str) -> bool {
    let crlf = text.matches("\r\n").count();
    crlf > text.matches('\n').count() - crlf
}

// ─────────────────────── 归一（只动"装饰"，一律先按 LF 写） ───────────────────────

/// 一张表：表头自己的装饰（`header`），再加每个键值/子表的键与值。
fn normalize_table(t: &mut Table, header: bool) {
    if header {
        block_prefix(t.decor_mut());
        line_suffix(t.decor_mut());
    }
    for (key, item) in t.iter_mut() {
        match item {
            // 键值对：键与 `=` 之间一个空格。
            Item::Value(v) => {
                normalize_key(key, true);
                v.decor_mut().set_prefix(" ");
                line_suffix(v.decor_mut());
            }
            // 子表/点号键的中间段：键后面是 `.` 或 `]`，不留空。点号键没有表头。
            Item::Table(sub) => {
                normalize_key(key, false);
                normalize_table(sub, !sub.is_dotted());
            }
            Item::ArrayOfTables(aot) => {
                normalize_key(key, false);
                for sub in aot.iter_mut() {
                    normalize_table(sub, true);
                }
            }
            Item::None => {}
        }
    }
}

/// 键之前：保留换行与注释行，去掉行尾空白，去掉紧贴键的缩进；点号两侧不留空。
fn normalize_key(mut key: KeyMut<'_>, before_eq: bool) {
    block_prefix(key.leaf_decor_mut());
    key.leaf_decor_mut()
        .set_suffix(if before_eq { " " } else { "" });
    key.dotted_decor_mut().set_prefix("");
    key.dotted_decor_mut().set_suffix("");
}

/// 块前装饰（表头/键之前的空白、空行与注释）：每行去行尾空白；最后一段是缩进，不是内容。
fn block_prefix(decor: &mut Decor) {
    let Some(raw) = decor
        .prefix()
        .and_then(RawString::as_str)
        .map(str::to_owned)
    else {
        return;
    };
    let mut out = tidy(&raw);
    let cut = out.rfind('\n').map_or(0, |i| i + 1);
    out.truncate(cut);
    decor.set_prefix(out);
}

/// 行尾装饰（值/表头之后到换行）：去掉行尾空白，换行照旧；注释前的对齐空格是作者的
/// 排版，原样保留（arm64 的字段表就是竖向对齐的）。
fn line_suffix(decor: &mut Decor) {
    let Some(raw) = decor.suffix().and_then(RawString::as_str) else {
        return;
    };
    decor.set_suffix(suffix_canonical(raw));
}

fn suffix_canonical(raw: &str) -> String {
    let (ws, comment) = raw
        .split_once('#')
        .map_or((raw, None), |(w, c)| (w, Some(c)));
    let mut out = String::new();
    match comment {
        // 换行之前的那段只有空格与制表符：全留（对齐），注释原文去行尾空白。
        Some(c) => {
            out.push_str(ws.trim_end_matches(['\r', '\n']));
            out.push('#');
            out.push_str(c.trim_end_matches(['\r', '\n', ' ', '\t']));
        }
        None => out.push_str(&"\n".repeat(ws.bytes().filter(|b| *b == b'\n').count())),
    }
    out
}

/// 每行去行尾空白。
fn tidy(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.split_inclusive('\n') {
        out.push_str(line.trim_end_matches(['\r', '\n', ' ', '\t']));
        if line.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

// ─────────────────────── 严格 TOML 1.0：多行内联表 ───────────────────────

/// 第一处跨行的内联表，返回它 `{` 的字节偏移（最里层出事的那一个）。
///
/// 数组内部可以跨行（1.0 也允许），所以只看内联表自己的装饰、各键的装饰、各值的
/// 前后装饰与 `}` 之前的尾巴；数组值只看它两侧的装饰，再进内部找内联表。
fn first_multiline_inline_table(item: &Item, text: &str) -> Option<usize> {
    match item {
        Item::Value(v) => first_in_value(v, text),
        Item::Table(t) => t
            .iter()
            .find_map(|(_, it)| first_multiline_inline_table(it, text)),
        Item::ArrayOfTables(a) => a.iter().find_map(|t| {
            t.iter()
                .find_map(|(_, it)| first_multiline_inline_table(it, text))
        }),
        Item::None => None,
    }
}

fn first_in_value(v: &Value, text: &str) -> Option<usize> {
    match v {
        Value::InlineTable(it) => {
            if multiline_at(it, text) {
                it.span().map(|s| s.start)
            } else {
                None
            }
        }
        Value::Array(a) => a.iter().find_map(|v| first_in_value(v, text)),
        _ => None,
    }
}

fn multiline_at(it: &InlineTable, text: &str) -> bool {
    if raw(Some(it.trailing()), text).is_some_and(|s| s.contains('\n')) {
        return true;
    }
    it.iter().any(|(name, value)| {
        let key_breaks = it.key(name).is_some_and(|k| {
            has_newline(k.leaf_decor(), text) || has_newline(k.dotted_decor(), text)
        });
        let value_breaks = match value {
            Value::Array(_) => false,
            _ => has_newline(value.decor(), text),
        };
        key_breaks || value_breaks || first_in_value(value, text).is_some()
    })
}

fn has_newline(decor: &Decor, text: &str) -> bool {
    raw(decor.prefix(), text).is_some_and(|s| s.contains('\n'))
        || raw(decor.suffix(), text).is_some_and(|s| s.contains('\n'))
}

/// 带位置的原文（`into_mut` 之前装饰串只是原文里的区间）。
fn raw<'a>(r: Option<&RawString>, text: &'a str) -> Option<&'a str> {
    r.and_then(|r| r.span().and_then(|s| text.get(s)))
}

fn position(text: &str, at: usize) -> StrictToml {
    let before = &text[..at];
    StrictToml {
        line: before.matches('\n').count() + 1,
        col: before.rfind('\n').map_or(at, |i| at - i - 1) + 1,
    }
}

// ─────────────────────── 安全网：语义相等 ───────────────────────

/// 逐值比较（`toml::Value` 的 `==` 对 `nan` 恒假，浮点按位比）。
fn same_value(a: &toml::Value, b: &toml::Value) -> bool {
    use toml::Value as V;
    match (a, b) {
        (V::Float(x), V::Float(y)) => x.to_bits() == y.to_bits(),
        (V::Array(x), V::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same_value(a, b))
        }
        (V::Table(x), V::Table(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| same_value(v, w)))
        }
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(text: &str) -> String {
        canonical(text).expect("应能整理")
    }

    /// 空白归一：键值两侧、点号、表头括号、缩进、行尾、文末换行；注释前的对齐空格保留。
    #[test]
    fn normalizes_only_whitespace() {
        let dirty = "# 头注   \n[meta]\nname=  \"t\"  # 名字   \n\tversion=\"1\"\n\
                     [ encoding ]\nkind\t=\t\"fixed\"\n  bits = 16\n[ reg . g ]\ncount = 8\n\n\n\
                     [form.F]\nfields = [ \"a[1:0]\" ,\"b[0:0]\" ]\na.b   =   1";
        let want = "# 头注\n[meta]\nname = \"t\"  # 名字\nversion = \"1\"\n\
                    [encoding]\nkind = \"fixed\"\nbits = 16\n[reg.g]\ncount = 8\n\n\n\
                    [form.F]\nfields = [ \"a[1:0]\" ,\"b[0:0]\" ]\na.b = 1\n";
        assert_eq!(ok(dirty), want);
    }

    /// 作者的排版原样保留：空行数量、数组排版、字符串与注释里的空白（含行尾）。
    #[test]
    fn keeps_author_layout_and_literals() {
        let src = "[meta]\nname = \"a  b   \"\n\n\n\n[form.F]\n#   缩进的注释\n\
                   fields = [\n  \"a[1:0]\" ,   \n  \"b[0:0]\",\n]\n\
                   text = \"\"\"\n  保留行尾   \n\"\"\"\n";
        assert_eq!(ok(src), src, "已是规范形态的文本逐字不变");
    }

    /// 行尾统一成原文件的主流风格：LF 的仍是 LF，CRLF 的仍是 CRLF，混用时取多数。
    /// 多行字符串里的换行随之统一——TOML 把它们当作同一个换行，语义安全网放行。
    #[test]
    fn unifies_line_endings_to_the_dominant_style() {
        assert_eq!(
            ok("name=\"t\"\nversion = \"1\"\n"),
            "name = \"t\"\nversion = \"1\"\n"
        );
        assert_eq!(
            ok("name=\"t\"\r\nversion = \"1\"\r\n"),
            "name = \"t\"\r\nversion = \"1\"\r\n"
        );
        assert_eq!(ok("a=1\r\nb = 2\nc = 3\r\n"), "a = 1\r\nb = 2\r\nc = 3\r\n");
        assert_eq!(ok("a=1\nb = 2\nc = 3\r\n"), "a = 1\nb = 2\nc = 3\n");
        let crlf = "x = \"\"\"\r\n行一\r\n行二\r\n\"\"\"\r\ny=1\r\n";
        assert_eq!(
            ok(crlf),
            "x = \"\"\"\r\n行一\r\n行二\r\n\"\"\"\r\ny = 1\r\n"
        );
    }

    /// 幂等：整理过的文本再整理逐字不变。
    #[test]
    fn is_idempotent() {
        let once = ok("[ a ]\nx=1\n\n\n[ a . b ]\ny = { k = 1,  j = 2 }\n# end\n");
        assert_eq!(ok(&once), once);
    }

    /// 文末有换行：缺了补一个；尾注与文末的空行原样保留
    /// （riscv64.toml 就是"尾注 + 两个空行"收尾，那是作者的排版）。
    #[test]
    fn ensures_a_final_newline_and_keeps_trailing_blank_lines() {
        assert_eq!(ok("a = 1"), "a = 1\n");
        assert_eq!(ok("a = 1\n\n\n"), "a = 1\n\n\n");
        assert_eq!(ok("a = 1\n\n# 完\n\n"), "a = 1\n\n# 完\n\n");
        assert_eq!(ok("a = 1\n# 尾注"), "a = 1\n# 尾注\n");
        assert_eq!(ok(""), "");
    }

    /// 严格 TOML 1.0：多行内联表被拒并指出 `{` 的行列；数组内部跨行不在此列。
    #[test]
    fn rejects_multiline_inline_table() {
        let bad = "[inst.A]\nopcode = 0x33\nmatch = {\n  funct3 = 0,\n}\nasm = \"a {dst:g:out}\"\n";
        assert_eq!(
            canonical(bad).unwrap_err(),
            FmtError::StrictToml(StrictToml { line: 3, col: 9 })
        );
        // 内联表里的数组可以跨行。
        let fine = "x = { k = [\n  1,\n  2,\n] }\n";
        assert_eq!(ok(fine), fine);
        // 带注释的多行内联表同样被拒（注释必须以换行结束）。
        let commented = "x = { # 说明\n  k = 1 }";
        assert!(matches!(
            canonical(commented),
            Err(FmtError::StrictToml(StrictToml { line: 1, col: 5 }))
        ));
    }

    /// 语法错误原样报告，带行列。
    #[test]
    fn reports_parse_errors() {
        let err = canonical("[meta\nname = \"t\"\n").unwrap_err();
        assert!(
            matches!(err, FmtError::Parse(ref m) if m.contains("line 1")),
            "{err}"
        );
    }

    #[test]
    fn lists_changed_lines() {
        let changed = changed_lines("a=1\nb = 2\n", "a = 1\nb = 2\n");
        assert_eq!(changed, vec![(1, "a=1".to_string(), "a = 1".to_string())]);
        assert!(changed_lines("a = 1\n", "a = 1\n").is_empty());
    }
}

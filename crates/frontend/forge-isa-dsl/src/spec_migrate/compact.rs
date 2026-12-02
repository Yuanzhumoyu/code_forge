//! 只改写 TOML 字符串中的旧声明，保留注释、引号种类和字符串以外的排版。

use crate::dsl::field_decl::FieldDecl;

pub(super) fn migrate(source: &str) -> Result<String, String> {
    let mut out = String::with_capacity(source.len());
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#' {
            let end = source[i..].find('\n').map_or(bytes.len(), |n| i + n);
            out.push_str(&source[i..end]);
            i = end;
        } else if matches!(bytes[i], b'\'' | b'"') {
            let quote = bytes[i];
            let delimiter_len = if bytes.get(i..i + 3) == Some(&[quote; 3]) {
                3
            } else {
                1
            };
            let delimiter = &source[i..i + delimiter_len];
            let start = i + delimiter_len;
            let mut end = start;
            while end < bytes.len() {
                if bytes[end..].starts_with(delimiter.as_bytes()) {
                    break;
                }
                if quote == b'"' && bytes[end] == b'\\' {
                    end += 1;
                }
                end += 1;
            }
            if end >= bytes.len() {
                return Err("迁移失败：TOML 字符串未闭合".into());
            }
            out.push_str(delimiter);
            out.push_str(&migrate_string(&source[start..end])?);
            out.push_str(delimiter);
            i = end + delimiter_len;
        } else {
            let ch = source[i..].chars().next().expect("合法 UTF-8 边界");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    Ok(out)
}

fn migrate_string(text: &str) -> Result<String, String> {
    if let Some((ty, rest)) = text.split_once('[')
        && !ty.is_empty()
        && ty
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '|'))
        && let Some((layout, tail)) = rest.split_once(']')
        && layout.starts_with(|c: char| c.is_ascii_digit())
        && tail.trim_start().starts_with(':')
    {
        let (name, default) = match tail.split_once('=') {
            Some((name, value)) => (name, format!("={value}")),
            None => (tail, String::new()),
        };
        let name = name
            .trim()
            .strip_prefix(':')
            .expect("已检查旧字段名后缀")
            .trim();
        return FieldDecl::parse(&format!("{name}:{ty}[{layout}]{default}"))
            .map(|field| field.to_string());
    }

    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("{@") {
        out.push_str(&rest[..at]);
        let binding = &rest[at..];
        let end = placeholder_end(binding).ok_or("迁移失败：绑定占位符未闭合")?;
        let after = &binding[end..];
        if !after.starts_with('{') {
            return Err("迁移失败：旧绑定后必须紧跟操作数声明".into());
        }
        let decl_end = placeholder_end(after).ok_or("迁移失败：操作数占位符未闭合")?;
        let (field, bound_slot) = binding[2..end - 1]
            .split_once(':')
            .ok_or("迁移失败：旧绑定缺少槽名")?;
        let (name, slot_and_order) = after[1..decl_end - 1]
            .split_once(':')
            .ok_or("迁移失败：操作数缺少槽名")?;
        let (slot, order) = match slot_and_order.split_once('#') {
            Some((slot, order)) => (slot, format!("#{order}")),
            None => (slot_and_order, String::new()),
        };
        if bound_slot.trim().trim_end_matches(":in") != slot.trim().trim_end_matches(":in") {
            return Err(format!(
                "迁移失败：字段 `{field}` 与操作数 `{name}` 的槽/角色不一致"
            ));
        }
        out.push_str(&format!("{{{name}:{slot}@{field}{order}}}"));
        rest = &after[decl_end..];
    }
    out.push_str(rest);
    Ok(out)
}

/// 支持族模板中的嵌套插值，例如 `{dst:{slot}:out}`。
fn placeholder_end(text: &str) -> Option<usize> {
    let mut depth = 0;
    for (i, ch) in text.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::migrate;

    #[test]
    fn preserves_layout_comments_and_nested_family_parameters() {
        let source = "# u7[6:0]:opcode\r\nfields = ['u7[6:0]:opcode', 'i13[12:1 -> 11:8,30:25,7,31]:imm']\r\nasm = \"add {@rd:{slot}:out}{dst:{slot}:out#0}, {src:g#1}\"\r\n";
        let expected = "# u7[6:0]:opcode\r\nfields = ['opcode[6:0]', 'imm:i13[12:1->11:8,30:25,7,31]']\r\nasm = \"add {dst:{slot}:out@rd#0}, {src:g#1}\"\r\n";
        let result = migrate(source).unwrap();
        assert_eq!(result, expected);
        assert_eq!(migrate(&result).unwrap(), result);
    }

    #[test]
    fn refuses_to_discard_conflicting_binding_metadata() {
        assert!(
            migrate("asm = '{@rd:g}{dst:g:out}'")
                .unwrap_err()
                .contains("槽/角色不一致")
        );
    }
}

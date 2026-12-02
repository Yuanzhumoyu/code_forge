//! 仅迁移旧指令族；使用 TOML 值跨度定点编辑，保留行、注释与字符串外的排版。

use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use toml::{Spanned, Value};

type Fields = BTreeMap<String, Spanned<Value>>;
type Row = Spanned<Fields>;

#[derive(Deserialize)]
struct Family {
    body: Option<Spanned<Fields>>,
    rows: Option<Spanned<Vec<Row>>>,
    vary: Option<Spanned<BTreeMap<String, Vec<Value>>>>,
    #[serde(flatten)]
    other: toml::Table,
}

/// 处理一个完整族块；新族不经过旧参数求值器，保证迁移幂等。
pub(super) fn migrate(block: &str) -> Result<String, String> {
    let Some(header_end) = block.find('\n') else {
        return Ok(block.into());
    };
    let header = &block[..header_end];
    let source = &block[header_end + 1..];
    let old: Family = toml::from_str(source).map_err(|e| format!("{header}：迁移解析失败：{e}"))?;
    let row_asm = old.rows.as_ref().is_some_and(|rows| {
        rows.get_ref()
            .iter()
            .any(|row| row.get_ref().contains_key("asm"))
    });
    if old.body.is_none() && old.vary.is_none() && !row_asm {
        return Ok(block.into());
    }
    if !old.other.is_empty() {
        return Err(format!(
            "{header}：旧族与新族共享属性混用，请先迁移 body/rows"
        ));
    }
    if let Some(vary) = &old.vary {
        if old.rows.is_some() {
            return Err(format!("{header}：rows 与 vary 不能同时出现"));
        }
        let count = vary
            .get_ref()
            .get("name")
            .ok_or_else(|| format!("{header}：vary 缺少 name"))?
            .len();
        if vary.get_ref().values().any(|v| v.len() != count) {
            return Err(format!("{header}：vary 列长度不一致"));
        }
        let rows: Vec<Value> = (0..count)
            .map(|i| {
                Value::Table(
                    vary.get_ref()
                        .iter()
                        .map(|(k, v)| ((if k == "name" { "inst" } else { k }).into(), v[i].clone()))
                        .collect(),
                )
            })
            .collect();
        let mut next = source.to_string();
        let span = property_span(source, "vary", vary.span())?;
        let notes = comments(&source[vary.span()]);
        let notes = if notes.is_empty() {
            String::new()
        } else {
            format!("{}\n", notes.join("\n"))
        };
        next.replace_range(span, &format!("{notes}rows = {}", Value::Array(rows)));
        return migrate(&format!("{header}\n{next}"));
    }
    let rows = old
        .rows
        .as_ref()
        .ok_or_else(|| format!("{header}：旧族缺少 rows"))?;
    if rows.get_ref().is_empty() {
        return Err(format!("{header}：rows 不能为空"));
    }
    let body: toml::Table = old
        .body
        .as_ref()
        .map(|b| values(b.get_ref()))
        .unwrap_or_default();
    let mut referenced = BTreeSet::new();
    for value in body.values() {
        old_references(value, &mut referenced);
    }
    let mut row_values = Vec::new();
    let mut expanded_asm = Vec::new();
    for row in rows.get_ref() {
        let vars = values(row.get_ref());
        let inst = vars
            .get("inst")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("{header}：行缺少 inst"))?;
        let asm = vars
            .get("asm")
            .or_else(|| body.get("asm"))
            .ok_or_else(|| format!("{header}：{inst} 缺少 asm"))?;
        expanded_asm.push(old_subst(asm, &vars, &format!("{header} {inst}"), 0)?);
        row_values.push(vars);
    }
    // 老展开器会吞掉与指令属性同名的纯参数；改名后仍只作为参数，不能偷偷增加指令属性。
    let mut renames = BTreeMap::new();
    for key in &referenced {
        if key != "inst" && !body.contains_key(key) && crate::schema::is_instruction_key(key) {
            renames.insert(key.clone(), fresh(&format!("macro_{key}"), &row_values));
        }
    }
    let mut shared = body.clone();
    let all_keys: BTreeSet<String> = row_values.iter().flat_map(|r| r.keys().cloned()).collect();
    for (_, value) in shared.iter_mut() {
        convert_references(value, &all_keys, &renames);
    }
    let mut inserted: Vec<toml::Table> = vec![toml::Table::new(); row_values.len()];
    if row_asm || !shared.contains_key("asm") {
        let (asm, parameters) = factor_asm(&expanded_asm, &row_values);
        shared.insert("asm".into(), asm);
        inserted = parameters;
    }
    // 收集新共享模板真正使用的参数，删除只在旧行内模板求值时用到的参数。
    let compiled = crate::dsl::template_macro::MacroTemplate::compile(&shared, header)?;
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    for (i, row) in rows.get_ref().iter().enumerate() {
        let vars = &row_values[i];
        for (key, value) in row.get_ref() {
            if key != "inst" && !crate::schema::is_instruction_key(key) && !referenced.contains(key)
            {
                return Err(format!(
                    "{header}：旧行含未知属性 `{key}`，迁移不能静默删除它"
                ));
            }
            let renamed = renames.get(key).map(String::as_str).unwrap_or(key);
            let legacy_parameter =
                key != "inst" && !body.contains_key(key) && referenced.contains(key);
            let retained = key == "inst"
                || (!legacy_parameter && crate::schema::is_instruction_key(key))
                || compiled.parameters.contains(renamed);
            if key == "asm" || !retained {
                edits.push((
                    remove_span(source, key, value.span(), row.span())?,
                    String::new(),
                ));
                continue;
            }
            let resolved = if legacy_parameter || !crate::schema::is_instruction_key(key) {
                value.get_ref().clone()
            } else {
                old_subst(value.get_ref(), vars, header, 0)?
            };
            if renamed != key {
                edits.push((
                    property_span(source, key, value.span())?,
                    format!("{renamed} = {resolved}"),
                ));
            } else if &resolved != value.get_ref() {
                edits.push((value.span(), resolved.to_string()));
            }
        }
        if !inserted[i].is_empty() {
            let additions = inserted[i]
                .iter()
                .map(|(k, v)| format!("{k} = {v}"))
                .collect::<Vec<_>>()
                .join(", ");
            // 实例名仍位于行首，参数紧随其后；不移动行尾注释。
            let at = row.get_ref()["inst"].span().end;
            edits.push((at..at, format!(", {additions}")));
        }
    }
    let mut common = Vec::new();
    if let Some(body_source) = &old.body {
        let mut ordered: Vec<_> = body_source.get_ref().iter().collect();
        ordered.sort_by_key(|(_, v)| v.span().start);
        for (key, value) in ordered {
            if let Some(new) = shared.remove(key) {
                let text = if &new == value.get_ref() {
                    source[value.span()].to_string()
                } else {
                    new.to_string()
                };
                common.push(format!("{key} = {text}"));
            }
        }
        common.extend(shared.iter().map(|(k, v)| format!("{k} = {v}")));
        let span = property_span(source, "body", body_source.span())?;
        // body 内的注释单独保留，不能因提升属性而丢失说明。
        let comments = comments(&source[body_source.span()]);
        if !comments.is_empty() {
            common.insert(0, comments.join("\n"));
        }
        edits.push((span, common.join("\n")));
    } else {
        common.extend(shared.iter().map(|(k, v)| format!("{k} = {v}")));
        edits.push((0..0, format!("{}\n", common.join("\n"))));
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse((range.start, range.end)));
    let mut result = source.to_string();
    let mut last = source.len();
    for (range, replacement) in edits {
        if range.end > last {
            return Err(format!("{header}：迁移编辑跨度重叠"));
        }
        last = range.start;
        result.replace_range(range, &replacement);
    }
    // 删除旧行末 asm 后留下的尾逗号与空格，仅整理被迁移的行，不重排其它值。
    let reparsed: Family =
        toml::from_str(&result).map_err(|e| format!("{header}：迁移结果非法：{e}"))?;
    if let Some(rows) = reparsed.rows {
        for row in rows.into_inner().into_iter().rev() {
            let last = row
                .get_ref()
                .values()
                .map(|v| v.span().end)
                .max()
                .unwrap_or(row.span().start + 1);
            let end = row.span().end - 1;
            if result[last..end]
                .chars()
                .all(|c| c == ',' || c == ' ' || c == '\t')
            {
                result.replace_range(last..end, " ");
            }
        }
    }
    Ok(format!("{header}\n{result}"))
}

fn values(fields: &Fields) -> toml::Table {
    fields
        .iter()
        .map(|(k, v)| (k.clone(), v.get_ref().clone()))
        .collect()
}

fn fresh(base: &str, rows: &[toml::Table]) -> String {
    let mut name = base.to_string();
    while rows.iter().any(|r| r.contains_key(&name)) {
        name.push('_');
    }
    name
}

fn property_span(source: &str, key: &str, value: Range<usize>) -> Result<Range<usize>, String> {
    let before = source[..value.start].trim_end();
    let before = before
        .strip_suffix('=')
        .ok_or_else(|| format!("无法定位 `{key}` 的等号"))?
        .trim_end();
    let start = if before.ends_with(key) {
        before.len() - key.len()
    } else if before.ends_with(&format!("\"{key}\"")) || before.ends_with(&format!("'{key}'")) {
        before.len() - key.len() - 2
    } else {
        return Err(format!("无法定位 `{key}` 的键跨度"));
    };
    Ok(start..value.end)
}

fn remove_span(
    source: &str,
    key: &str,
    value: Range<usize>,
    row: Range<usize>,
) -> Result<Range<usize>, String> {
    let mut span = property_span(source, key, value)?;
    let tail = &source[span.end..row.end - 1];
    if tail.trim_start().starts_with(',') {
        span.end += tail.len() - tail.trim_start().len() + 1;
    }
    // 保留前置逗号：TOML 允许尾随逗号，且相邻删除不会交叠。
    Ok(span)
}

/// 找出旧占位符（包含操作数声明内部的参数），仅供迁移器使用。
fn old_references(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::String(s) => {
            let mut stack = Vec::new();
            for (i, c) in s.char_indices() {
                if c == '{' {
                    stack.push(i);
                } else if c == '}'
                    && let Some(start) = stack.pop()
                {
                    let raw = &s[start + 1..i];
                    out.insert(raw.strip_suffix(".lower").unwrap_or(raw).into());
                }
            }
        }
        Value::Array(v) => v.iter().for_each(|v| old_references(v, out)),
        Value::Table(v) => v.values().for_each(|v| old_references(v, out)),
        _ => (),
    }
}

fn old_subst(
    value: &Value,
    vars: &toml::Table,
    context: &str,
    depth: usize,
) -> Result<Value, String> {
    if depth > 64 {
        return Err(format!("{context}：旧模板参数循环引用，不能安全迁移"));
    }
    Ok(match value {
        Value::String(s) => {
            let mut stack = Vec::new();
            for (i, c) in s.char_indices() {
                if c == '{' {
                    stack.push(i);
                } else if c == '}'
                    && let Some(start) = stack.pop()
                {
                    let raw = &s[start + 1..i];
                    let key = raw.strip_suffix(".lower").unwrap_or(raw);
                    if let Some(v) = vars.get(key) {
                        let v = if raw.ends_with(".lower") {
                            Value::String(value_text(v).to_lowercase())
                        } else {
                            v.clone()
                        };
                        if start == 0 && i == s.len() - 1 {
                            return Ok(v);
                        }
                        let next = format!("{}{}{}", &s[..start], value_text(&v), &s[i + 1..]);
                        return old_subst(&Value::String(next), vars, context, depth + 1);
                    }
                }
            }
            value.clone()
        }
        Value::Array(v) => Value::Array(
            v.iter()
                .map(|v| old_subst(v, vars, context, depth))
                .collect::<Result<_, _>>()?,
        ),
        Value::Table(v) => Value::Table(
            v.iter()
                .map(|(k, v)| Ok((k.clone(), old_subst(v, vars, context, depth)?)))
                .collect::<Result<_, String>>()?,
        ),
        _ => value.clone(),
    })
}

fn value_text(value: &Value) -> String {
    value
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| value.to_string())
}

fn convert_references(
    value: &mut Value,
    keys: &BTreeSet<String>,
    renames: &BTreeMap<String, String>,
) {
    match value {
        Value::String(s) => {
            let mut stack = Vec::new();
            let mut edits = Vec::new();
            for (i, c) in s.char_indices() {
                if c == '{' {
                    stack.push(i);
                } else if c == '}'
                    && let Some(start) = stack.pop()
                {
                    let raw = &s[start + 1..i];
                    let key = raw.strip_suffix(".lower").unwrap_or(raw);
                    if key == "inst" || keys.contains(key) {
                        let name = renames.get(key).map(String::as_str).unwrap_or(key);
                        edits.push((
                            start..i + 1,
                            format!(
                                "${{{name}{}}}",
                                if raw.ends_with(".lower") {
                                    ".lower"
                                } else {
                                    ""
                                }
                            ),
                        ));
                    }
                }
            }
            edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
            for (r, v) in edits {
                s.replace_range(r, &v);
            }
        }
        Value::Array(v) => v
            .iter_mut()
            .for_each(|v| convert_references(v, keys, renames)),
        Value::Table(v) => v
            .iter_mut()
            .for_each(|(_, v)| convert_references(v, keys, renames)),
        _ => (),
    }
}

/// 相同结构按语义位置抽取参数；结构不同则保留完整片段，不猜操作数个数或顺序。
fn factor_asm(values: &[Value], existing: &[toml::Table]) -> (Value, Vec<toml::Table>) {
    let fallback = || {
        let key = fresh("variant_asm", existing);
        (
            Value::String(format!("${{{key}}}")),
            values
                .iter()
                .map(|v| [(key.clone(), v.clone())].into_iter().collect())
                .collect(),
        )
    };
    let Some(strings) = values.iter().map(Value::as_str).collect::<Option<Vec<_>>>() else {
        return fallback();
    };
    let Some(parts) = strings
        .iter()
        .map(|s| asm_parts(s))
        .collect::<Option<Vec<_>>>()
    else {
        return fallback();
    };
    if parts
        .iter()
        .any(|p| p.len() != parts[0].len() || p.iter().zip(&parts[0]).any(|(a, b)| a.0 != b.0))
    {
        return fallback();
    }
    let mut rows = vec![toml::Table::new(); values.len()];
    let mut template = String::new();
    let mut used: BTreeSet<String> = existing.iter().flat_map(|r| r.keys().cloned()).collect();
    let mut columns: Vec<(Vec<String>, String)> = Vec::new();
    for (i, (kind, first)) in parts[0].iter().enumerate() {
        if parts.iter().all(|p| p[i].1 == *first) {
            if kind.ends_with("_role") && first == "in" {
                template.pop();
            } else {
                template.push_str(first);
            }
            continue;
        }
        if kind == "literal" {
            return fallback();
        }
        let column: Vec<_> = parts.iter().map(|p| p[i].1.clone()).collect();
        if let Some((_, key)) = columns.iter().find(|(v, _)| *v == column) {
            template.push_str(&format!("${{{key}}}"));
            continue;
        }
        let mut key = match kind.as_str() {
            "op0_role" => "role".into(),
            "op0_ty" => "ty".into(),
            "op0_name" => "dst".into(),
            _ => kind.clone(),
        };
        while used.contains(&key) {
            key.push('_');
        }
        used.insert(key.clone());
        columns.push((column, key.clone()));
        // 助记符必须每行给，类型/角色/名字/绑定则以首行值作就地默认值。
        let default = kind != "mn" && !first.contains(['{', '}', '=']);
        template.push_str(&if default {
            format!("${{{key}={first}}}")
        } else {
            format!("${{{key}}}")
        });
        for (j, p) in parts.iter().enumerate() {
            if !default || p[i].1 != *first {
                rows[j].insert(key.clone(), Value::String(p[i].1.clone()));
            }
        }
    }
    (Value::String(template), rows)
}

fn asm_parts(s: &str) -> Option<Vec<(String, String)>> {
    if !s.contains('{') {
        return Some(vec![("mn".into(), s.into())]);
    }
    let mut out = Vec::new();
    let mut offset = 0;
    let mut operand = 0;
    while let Some(rel) = s[offset..].find('{') {
        let start = offset + rel;
        let literal = &s[offset..start];
        if offset == 0 {
            out.push(("mn".into(), literal.trim_end().into()));
            out.push(("literal".into(), literal[literal.trim_end().len()..].into()));
        } else {
            out.push(("literal".into(), literal.into()));
        }
        let end = s[start..].find('}')? + start;
        let inner = &s[start + 1..end];
        let (body, index) = inner
            .split_once('#')
            .map(|(b, n)| (b, Some(n)))
            .unwrap_or((inner, None));
        let (body, field) = body
            .split_once('@')
            .map(|(b, n)| (b, Some(n)))
            .unwrap_or((body, None));
        let bits: Vec<_> = body.split(':').collect();
        if !(2..=3).contains(&bits.len()) {
            return None;
        }
        out.push(("literal".into(), "{".into()));
        out.push((format!("op{operand}_name"), bits[0].into()));
        out.push(("literal".into(), ":".into()));
        out.push((format!("op{operand}_ty"), bits[1].into()));
        out.push(("literal".into(), ":".into()));
        out.push((
            format!("op{operand}_role"),
            bits.get(2).copied().unwrap_or("in").into(),
        ));
        if let Some(field) = field {
            out.push(("literal".into(), "@".into()));
            out.push((format!("op{operand}_field"), field.into()));
        }
        if let Some(index) = index {
            out.push(("literal".into(), "#".into()));
            out.push((format!("op{operand}_index"), index.into()));
        }
        out.push(("literal".into(), "}".into()));
        offset = end + 1;
        operand += 1;
    }
    out.push(("literal".into(), s[offset..].into()));
    Some(out)
}

/// 保留真正的 TOML 注释，不把字符串中的 # 当注释。
fn comments(source: &str) -> Vec<String> {
    let mut scan = super::TomlScan::default();
    source
        .lines()
        .filter_map(|line| scan.line(line).map(|at| line[at..].to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spans_and_role_factoring_preserve_comments() {
        let old = "[family.F]\n# 说明\nbody = { form = 'R' }\nrows = [\n  { inst = 'ADD', opcode = 1, asm = 'add {dst:r:inout}, {src:r}' }, # 加\n  { inst = 'CMP', opcode = 2, asm = 'cmp {dst:r}, {src:r}' }, # 比较\n]\n";
        let new = migrate(old).unwrap();
        assert!(new.contains("${mn}"), "{new}");
        assert!(new.contains("${role=inout}"), "{new}");
        assert!(new.contains("# 加") && new.contains("# 比较"));
        assert_eq!(new, migrate(&new).unwrap());
        let _: toml::Table = toml::from_str(&new).unwrap();
    }

    #[test]
    fn public_migration_preserves_quotes_crlf_and_multiline_text() {
        let old = "[family.F]\r\nbody = { form = 'R', asm = '{inst.lower} {rd:{slot}:out}' } # 公共注释\r\nrows = [\r\n  { inst = 'A', slot = 'r32', doc = '''说明\r\n[family.不是节头]\r\n保留中文''' }, # 行注释\r\n]\r\n";
        let new = crate::spec_migrate::migrate_spec_text(old).unwrap();
        assert!(
            new.contains("inst = 'A'") && new.contains("# 行注释"),
            "{new}"
        );
        assert!(new.contains("[family.不是节头]"));
        assert!(new.contains("${inst.lower}") && new.contains("${slot}"));
        assert!(
            new.replace("\r\n", "").find('\n').is_none(),
            "换行必须保持 CRLF"
        );
        assert_eq!(new, crate::spec_migrate::migrate_spec_text(&new).unwrap());
        let _: toml::Table = toml::from_str(&new).unwrap();
    }

    #[test]
    fn zip_rows_keep_order_and_do_not_touch_lowering_vary() {
        let old = "[family.F]\nbody = { asm = '{inst.lower}' }\nvary = { name = [\n'B', # 首行必须保留\n'A'] }\n[[lower.Copy]]\nvary = { kind = [1,2] }\n";
        let new = crate::spec_migrate::migrate_spec_text(old).unwrap();
        let doc: toml::Table = toml::from_str(&new).unwrap();
        let rows = doc["family"]["F"]["rows"].as_array().unwrap();
        assert_eq!(rows[0]["inst"].as_str(), Some("B"));
        assert_eq!(rows[1]["inst"].as_str(), Some("A"));
        assert!(new.contains("# 首行必须保留"));
        assert!(new.contains("vary = { kind = [1,2] }"));
    }

    #[test]
    fn malformed_legacy_parameters_are_not_discarded() {
        let old =
            "[family.F]\nbody = { asm = 'op {rd:{slot}:out}' }\nrows = [{inst='A',slott='r32'}]\n";
        assert!(
            crate::spec_migrate::migrate_spec_text(old)
                .unwrap_err()
                .contains("slott")
        );
    }

    #[test]
    fn incompatible_shapes_fall_back_to_one_typed_fragment_parameter() {
        let old = "[family.F]\nrows = [{inst='A',asm='a {rd:r:out}'},{inst='B',asm=['b {rd:r:out}, {rs:r}','bb {rd}, {rs}']}]\n";
        let new = crate::spec_migrate::migrate_spec_text(old).unwrap();
        assert!(new.contains("${variant_asm}"));
        let doc: toml::Table = toml::from_str(&new).unwrap();
        assert!(doc["family"]["F"]["rows"][1]["variant_asm"].is_array());
        assert_eq!(new, crate::spec_migrate::migrate_spec_text(&new).unwrap());
    }
}

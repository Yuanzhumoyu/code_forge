//! 指令族的单次模板展开：`${参数}` 与汇编操作数的 `{声明}` 相互独立。
//! 参数与默认值先收集，再逐行求值；插入的片段永远不再次作为宏执行。

use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
enum Part {
    Text(String),
    Param {
        name: String,
        lower: bool,
        site: String,
    },
}

#[derive(Debug, Clone)]
enum Node {
    Literal(toml::Value),
    Text(Vec<Part>),
    Array(Vec<Node>),
    Table(BTreeMap<String, Node>),
    Merge(Box<Node>, toml::Table),
}

pub(crate) struct MacroTemplate {
    root: Node,
    pub parameters: BTreeSet<String>,
    defaults: BTreeMap<String, (String, String)>,
    sites: BTreeMap<String, Vec<String>>,
}

impl MacroTemplate {
    pub fn compile(table: &toml::Table, context: &str) -> Result<Self, String> {
        let mut template = Self {
            root: Node::Literal(toml::Value::Boolean(false)),
            parameters: BTreeSet::new(),
            defaults: BTreeMap::new(),
            sites: BTreeMap::new(),
        };
        template.root = template.compile_node(&toml::Value::Table(table.clone()), context)?;
        Ok(template)
    }

    fn compile_node(&mut self, value: &toml::Value, path: &str) -> Result<Node, String> {
        Ok(match value {
            toml::Value::String(text) => Node::Text(self.compile_text(text, path)?),
            toml::Value::Array(values) => Node::Array(
                values
                    .iter()
                    .enumerate()
                    .map(|(i, v)| self.compile_node(v, &format!("{path}[{i}]")))
                    .collect::<Result<_, _>>()?,
            ),
            toml::Value::Table(values) => Node::Table(
                values
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), self.compile_node(v, &format!("{path}.{k}"))?)))
                    .collect::<Result<_, String>>()?,
            ),
            _ => Node::Literal(value.clone()),
        })
    }

    fn compile_text(&mut self, text: &str, path: &str) -> Result<Vec<Part>, String> {
        let mut parts = Vec::new();
        let mut offset = 0;
        while let Some(rel) = text[offset..].find("${") {
            let start = offset + rel;
            if start > offset {
                parts.push(Part::Text(text[offset..start].into()));
            }
            let site = format!("{path} 字符 {}", text[..start].chars().count() + 1);
            let end = text[start + 2..]
                .find('}')
                .map(|n| start + 2 + n)
                .ok_or_else(|| format!("{site}：宏参数没有闭合的 `}}`"))?;
            let body = &text[start + 2..end];
            let (expr, default) = match body.split_once('=') {
                Some((expr, value)) => (expr.trim(), Some(value)),
                None => (body.trim(), None),
            };
            let (name, lower) = match expr.strip_suffix(".lower") {
                Some(name) => (name, true),
                None => (expr, false),
            };
            if !ident(name) {
                return Err(format!(
                    "{site}：非法宏参数 `{expr}`，只支持 `${{参数}}`、`${{参数.lower}}` 和 `${{参数=默认值}}`"
                ));
            }
            if let Some(default) = default {
                if default.contains(['{', '}']) || default.contains("${") {
                    return Err(format!(
                        "{site}：参数 `{name}` 的默认值必须是字面文本，不能嵌套宏"
                    ));
                }
                if name == "inst" {
                    return Err(format!("{site}：内置参数 `inst` 由行提供，不能声明默认值"));
                }
                if let Some((_, previous)) = self.defaults.get(name) {
                    return Err(format!(
                        "{site}：参数 `{name}` 重复声明默认值，首次声明在 {previous}"
                    ));
                }
                self.defaults
                    .insert(name.into(), (default.into(), site.clone()));
            }
            self.parameters.insert(name.into());
            self.sites
                .entry(name.into())
                .or_default()
                .push(site.clone());
            parts.push(Part::Param {
                name: name.into(),
                lower,
                site,
            });
            offset = end + 1;
        }
        if offset < text.len() || parts.is_empty() {
            parts.push(Part::Text(text[offset..].into()));
        }
        Ok(parts)
    }

    /// 后续操作数校验仍能追溯默认参数及其模板位置，而不只列出显式行键。
    pub fn describe_parameters(&self) -> String {
        self.sites
            .iter()
            .map(|(name, sites)| format!("参数 `{name}`：{}", sites.join("、")))
            .collect::<Vec<_>>()
            .join("；")
    }

    pub fn expand(
        &self,
        vars: &toml::Table,
        overrides: &toml::Table,
        context: &str,
    ) -> Result<toml::Table, String> {
        let mut root = self.root.clone();
        root.merge(overrides);
        match self.render(&root, vars, context)? {
            toml::Value::Table(table) => Ok(table),
            _ => unreachable!("根节点始终是表"),
        }
    }

    fn resolve(
        &self,
        name: &str,
        lower: bool,
        site: &str,
        vars: &toml::Table,
        context: &str,
    ) -> Result<toml::Value, String> {
        let value = vars
            .get(name)
            .cloned()
            .or_else(|| {
                self.defaults
                    .get(name)
                    .map(|(v, _)| toml::Value::String(v.clone()))
            })
            .ok_or_else(|| format!("{context}：缺少宏参数 `{name}`（模板位置：{site}）"))?;
        if lower {
            let text = value.as_str().ok_or_else(|| {
                format!("{context}：参数 `{name}` 的 `.lower` 只接受字符串（模板位置：{site}）")
            })?;
            Ok(toml::Value::String(text.to_lowercase()))
        } else {
            Ok(value)
        }
    }

    fn render(
        &self,
        node: &Node,
        vars: &toml::Table,
        context: &str,
    ) -> Result<toml::Value, String> {
        Ok(match node {
            Node::Literal(value) => value.clone(),
            Node::Text(parts) => {
                // 整值占位符保留数组、表或数值；混合文本不能偷偷序列化复合值。
                if let [Part::Param { name, lower, site }] = parts.as_slice() {
                    return self.resolve(name, *lower, site, vars, context);
                }
                let mut text = String::new();
                for part in parts {
                    match part {
                        Part::Text(literal) => text.push_str(literal),
                        Part::Param { name, lower, site } => {
                            let value = self.resolve(name, *lower, site, vars, context)?;
                            match value {
                                toml::Value::String(s) => text.push_str(&s),
                                toml::Value::Integer(_)
                                | toml::Value::Float(_)
                                | toml::Value::Boolean(_)
                                | toml::Value::Datetime(_) => text.push_str(&value.to_string()),
                                _ => {
                                    return Err(format!(
                                        "{context}：参数 `{name}` 在混合文本中只能是标量（模板位置：{site}）"
                                    ));
                                }
                            }
                        }
                    }
                }
                toml::Value::String(text)
            }
            Node::Array(nodes) => toml::Value::Array(
                nodes
                    .iter()
                    .map(|n| self.render(n, vars, context))
                    .collect::<Result<_, _>>()?,
            ),
            Node::Table(nodes) => toml::Value::Table(
                nodes
                    .iter()
                    .map(|(k, n)| Ok((k.clone(), self.render(n, vars, context)?)))
                    .collect::<Result<_, String>>()?,
            ),
            Node::Merge(base, overrides) => {
                let mut value = self.render(base, vars, context)?;
                merge_value(&mut value, &toml::Value::Table(overrides.clone()));
                value
            }
        })
    }
}

impl Node {
    /// 行属性是数据，不再执行宏；表递归合并，数组及标量整体覆盖。
    fn merge(&mut self, overrides: &toml::Table) {
        let Self::Table(table) = self else { return };
        for (key, value) in overrides {
            if let (Some(node @ Self::Table(_)), toml::Value::Table(values)) =
                (table.get_mut(key), value)
            {
                node.merge(values);
            } else if let (Some(Self::Text(parts)), toml::Value::Table(values)) =
                (table.get(key), value)
                && matches!(parts.as_slice(), [Part::Param { .. }])
            {
                // 整值宏可能返回表，必须等求值后再递归合并，不能丢掉共享表中的键。
                let base = table[key].clone();
                table.insert(key.clone(), Self::Merge(Box::new(base), values.clone()));
            } else {
                table.insert(key.clone(), Self::Literal(value.clone()));
            }
        }
    }
}

fn merge_value(base: &mut toml::Value, value: &toml::Value) {
    if let (toml::Value::Table(base), toml::Value::Table(values)) = (&mut *base, value) {
        for (key, value) in values {
            if let Some(previous) = base.get_mut(key) {
                merge_value(previous, value);
            } else {
                base.insert(key.clone(), value.clone());
            }
        }
    } else {
        *base = value.clone();
    }
}

fn ident(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

//! `树型匹配（`match`）` 匹配树的递归下降解析器（S6）。
//!
//! 语法：`Fadd(Fmul(a, b), c)`——根必须是 Op 调用，叶是裸标识符变量。
//! Op 名 = forge-ir `Opcode` 的单元变体名（`Fadd`/`Fmul`…）；变量按树
//! **DFS 序**编号 0..（`a`→0、`b`→1、`c`→2），与运行期 `lower_pattern`
//! 收到的叶序、codegen 把模板 `{名字}` 改写成的 `{N}` 一一对应。
//!
//! 本模块**只做纯解析**：产出 [`MatchNode`] 树；变量去重、Opcode 合法性
//!（禁 Copy/Nop）等语义校验在 `validate.rs` 完成。

/// 匹配树节点：IR op 节点或叶变量。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchNode {
    /// IR op 节点（`Op(arg, …)` 或可交换 `Op@(arg0, arg1)`）。`name` = Opcode 单元变体名。
    Op {
        name: String,
        commutative: bool,
        args: Vec<MatchNode>,
    },
    /// 叶变量（`a`/`b`/`c`…）——绑定一个 IR 值。
    Var(String),
    /// 整数常量叶（如 `Ishl(x, 1)` 中的 `1`）——匹配对应取值的 `Opcode::Iconst`。
    Const(i64),
    /// 常量捕获变量（`c:const`）——匹配 `Opcode::Iconst` 并将常量值捕获供 `when` 与 `insts` 表达式使用。
    ConstVar(String),
}

/// 解析 `Fadd(Fmul(a, b), c)`：根必须是 Op 调用，变量是裸标识符。
pub fn parse(s: &str) -> Result<MatchNode, String> {
    let mut p = Parser { s, i: 0 };
    let node = p.parse_node()?;
    p.skip_ws();
    if p.i != p.s.len() {
        return Err(format!("匹配树末尾有多余字符 {:?}", &p.s[p.i..]));
    }
    if matches!(
        node,
        MatchNode::Var(_) | MatchNode::Const(_) | MatchNode::ConstVar(_)
    ) {
        return Err("匹配树根必须是 Op 调用（如 Fadd(Fmul(a,b),c)）".into());
    }
    Ok(node)
}

struct Parser<'a> {
    s: &'a str,
    i: usize,
}

impl Parser<'_> {
    fn skip_ws(&mut self) {
        while let Some(&c) = self.s.as_bytes().get(self.i)
            && c.is_ascii_whitespace()
        {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.as_bytes().get(self.i).copied()
    }

    fn parse_ident(&mut self) -> Result<String, String> {
        self.skip_ws();
        let start = self.i;
        while let Some(&c) = self.s.as_bytes().get(self.i)
            && (c.is_ascii_alphanumeric() || c == b'_')
        {
            self.i += 1;
        }
        if self.i == start {
            return Err(format!(
                "期望标识符，位置 {}，got {:?}",
                self.i,
                &self.s[self.i..]
            ));
        }
        Ok(self.s[start..self.i].to_string())
    }

    fn parse_node(&mut self) -> Result<MatchNode, String> {
        self.skip_ws();
        if let Some(c) = self.peek()
            && (c.is_ascii_digit()
                || (c == b'-'
                    && self
                        .s
                        .as_bytes()
                        .get(self.i + 1)
                        .is_some_and(|n| n.is_ascii_digit())))
        {
            let start = self.i;
            if c == b'-' {
                self.i += 1;
            }
            while let Some(&d) = self.s.as_bytes().get(self.i)
                && d.is_ascii_digit()
            {
                self.i += 1;
            }
            let v: i64 = self.s[start..self.i]
                .parse()
                .map_err(|e| format!("非法整数常量 {:?}: {e}", &self.s[start..self.i]))?;
            return Ok(MatchNode::Const(v));
        }
        let name = self.parse_ident()?;
        self.skip_ws();
        // 常量捕获变量：`c:const`
        if self.peek() == Some(b':') {
            self.i += 1;
            let tag = self.parse_ident()?;
            if tag != "const" {
                return Err(format!(
                    "匹配树变量 `{name}` 仅支持 `:const` 类型注解，收到 `:{tag}`"
                ));
            }
            return Ok(MatchNode::ConstVar(name));
        }
        // 可交换标记：`Iadd@(a, b)`
        let commutative = if self.peek() == Some(b'@') {
            self.i += 1;
            self.skip_ws();
            if self.peek() != Some(b'(') {
                return Err(format!("可交换标记 `{name}@` 后必须紧跟 '('"));
            }
            true
        } else {
            false
        };
        if self.peek() != Some(b'(') {
            return Ok(MatchNode::Var(name));
        }
        self.i += 1; // consume '('
        let mut args = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b')') {
            self.i += 1;
            if commutative {
                return Err(format!("可交换节点 `{name}@()` 必须恰好包含 2 个参数"));
            }
            return Ok(MatchNode::Op {
                name,
                commutative,
                args,
            });
        }
        loop {
            let arg = self.parse_node()?;
            args.push(arg);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b')') => {
                    self.i += 1;
                    break;
                }
                _ => {
                    return Err(format!(
                        "期望 ',' 或 ')'，位置 {}，got {:?}",
                        self.i,
                        &self.s[self.i..]
                    ));
                }
            }
        }
        if commutative && args.len() != 2 {
            return Err(format!(
                "可交换节点 `{name}@(...)` 必须恰好包含 2 个参数，收到 {} 个",
                args.len()
            ));
        }
        Ok(MatchNode::Op {
            name,
            commutative,
            args,
        })
    }
}

/// 按 DFS 序收集叶变量名（重复出现不折叠——去重/查重在 validate 做）。
pub fn leaf_vars(node: &MatchNode, out: &mut Vec<String>) {
    match node {
        MatchNode::Op { args, .. } => args.iter().for_each(|a| leaf_vars(a, out)),
        MatchNode::Var(name) => out.push(name.clone()),
        MatchNode::Const(_) | MatchNode::ConstVar(_) => {}
    }
}

/// 收集所有常量捕获变量名（`c:const`）。
pub fn const_vars(node: &MatchNode, out: &mut Vec<String>) {
    match node {
        MatchNode::Op { args, .. } => args.iter().for_each(|a| const_vars(a, out)),
        MatchNode::ConstVar(name) => out.push(name.clone()),
        MatchNode::Var(_) | MatchNode::Const(_) => {}
    }
}

/// 是否包含需要编译期展开的语法糖（可交换标记 `@` 或常量捕获 `c:const`）。
pub fn has_sugar(node: &MatchNode) -> bool {
    match node {
        MatchNode::Op {
            commutative, args, ..
        } => *commutative || args.iter().any(has_sugar),
        MatchNode::ConstVar(_) => true,
        MatchNode::Var(_) | MatchNode::Const(_) => false,
    }
}

/// 将匹配树中的 `ConstVar` 按绑定表替换为具体 `Const` 节点。
pub fn subst_consts(node: &MatchNode, env: &std::collections::BTreeMap<String, i64>) -> MatchNode {
    match node {
        MatchNode::Op {
            name,
            commutative,
            args,
        } => MatchNode::Op {
            name: name.clone(),
            commutative: *commutative,
            args: args.iter().map(|a| subst_consts(a, env)).collect(),
        },
        MatchNode::ConstVar(name) => env
            .get(name)
            .map(|&v| MatchNode::Const(v))
            .unwrap_or_else(|| MatchNode::ConstVar(name.clone())),
        other => other.clone(),
    }
}

/// 展开所有可交换节点 `@` 为所有不重复的规范匹配树（保持声明顺序）。
pub fn expand_commutative(node: &MatchNode) -> Vec<MatchNode> {
    match node {
        MatchNode::Op {
            name,
            commutative,
            args,
        } => {
            let expanded_args: Vec<Vec<MatchNode>> = args.iter().map(expand_commutative).collect();
            let mut combos: Vec<Vec<MatchNode>> = vec![Vec::new()];
            for choices in expanded_args {
                let mut next = Vec::with_capacity(combos.len() * choices.len());
                for prefix in &combos {
                    for ch in &choices {
                        let mut row = prefix.clone();
                        row.push(ch.clone());
                        next.push(row);
                    }
                }
                combos = next;
            }
            let mut out = Vec::new();
            for combo in combos {
                let direct = MatchNode::Op {
                    name: name.clone(),
                    commutative: false,
                    args: combo.clone(),
                };
                if !out.contains(&direct) {
                    out.push(direct);
                }
                if *commutative && combo.len() == 2 && combo[0] != combo[1] {
                    let swapped = MatchNode::Op {
                        name: name.clone(),
                        commutative: false,
                        args: vec![combo[1].clone(), combo[0].clone()],
                    };
                    if !out.contains(&swapped) {
                        out.push(swapped);
                    }
                }
            }
            out
        }
        other => vec![other.clone()],
    }
}

/// 将规范化的 `MatchNode` 渲染回匹配树文本。
pub fn render(node: &MatchNode) -> String {
    match node {
        MatchNode::Op { name, args, .. } => {
            let inner: Vec<String> = args.iter().map(render).collect();
            format!("{name}({})", inner.join(", "))
        }
        MatchNode::Var(name) => name.clone(),
        MatchNode::Const(v) => v.to_string(),
        MatchNode::ConstVar(name) => format!("{name}:const"),
    }
}

/// 在发射模板中把引用到捕获常量的 `{expr}`（如 `{c}`、`{1 << c}`）静态求值为字面量。
pub fn substitute_const_exprs_in_template(
    template: &str,
    env: &std::collections::BTreeMap<String, i64>,
) -> Result<String, String> {
    if env.is_empty() || !template.contains('{') {
        return Ok(template.to_string());
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return Ok(out);
        };
        let inner = after[..close].trim();
        if contains_any_ident(inner, env) {
            let val = eval_const_template_expr(inner, env)?;
            out.push_str(&val.to_string());
        } else {
            out.push('{');
            out.push_str(&after[..close]);
            out.push('}');
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn contains_any_ident(text: &str, env: &std::collections::BTreeMap<String, i64>) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if env.contains_key(&text[start..i]) {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

fn eval_const_template_expr(
    expr: &str,
    env: &std::collections::BTreeMap<String, i64>,
) -> Result<i64, String> {
    let bytes = expr.as_bytes();
    let mut expanded = String::with_capacity(expr.len() + 16);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &expr[start..i];
            if let Some(&v) = env.get(ident) {
                expanded.push('(');
                expanded.push_str(&v.to_string());
                expanded.push(')');
            } else {
                expanded.push_str(ident);
            }
        } else {
            expanded.push(bytes[i] as char);
            i += 1;
        }
    }
    let probe = format!("__v == ({expanded})");
    match crate::dsl::pred::parse_expr_str(&probe)? {
        crate::dsl::pred::Pred::Cmp(crate::dsl::pred::CmpOp::Eq, _, v) => Ok(v),
        _ => Err(format!("无法静态求值常量模板表达式 `{{{expr}}}`")),
    }
}

/// Op 节点总数（root + 内部）——同根多形状模式的优先序（大者先试）。
pub fn op_node_count(node: &MatchNode) -> usize {
    match node {
        MatchNode::Op { args, .. } => 1 + args.iter().map(op_node_count).sum::<usize>(),
        MatchNode::Var(_) | MatchNode::Const(_) | MatchNode::ConstVar(_) => 0,
    }
}

/// 深度优先遍历所有 Op 节点的名字（校验 Opcode 合法性用）。
pub fn op_names(node: &MatchNode, out: &mut Vec<String>) {
    if let MatchNode::Op { name, args, .. } = node {
        out.push(name.clone());
        args.iter().for_each(|a| op_names(a, out));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_anchor_shape() {
        let t = parse("Fadd(Fmul(a, b), c)").unwrap();
        assert_eq!(
            t,
            MatchNode::Op {
                name: "Fadd".into(),
                commutative: false,
                args: vec![
                    MatchNode::Op {
                        name: "Fmul".into(),
                        commutative: false,
                        args: vec![MatchNode::Var("a".into()), MatchNode::Var("b".into())],
                    },
                    MatchNode::Var("c".into()),
                ],
            }
        );
        let mut vars = Vec::new();
        leaf_vars(&t, &mut vars);
        assert_eq!(vars, ["a", "b", "c"]);
        assert_eq!(op_node_count(&t), 2);
    }

    #[test]
    fn parse_unary_and_whitespace() {
        let t = parse("  Fneg ( a ) ").unwrap();
        assert_eq!(
            t,
            MatchNode::Op {
                name: "Fneg".into(),
                commutative: false,
                args: vec![MatchNode::Var("a".into())],
            }
        );
    }

    #[test]
    fn parse_commutative_and_const_capture() {
        let t = parse("Iadd@(Ishl(x, c:const), y)").unwrap();
        let mut cv = Vec::new();
        const_vars(&t, &mut cv);
        assert_eq!(cv, ["c"]);
        let mut env = std::collections::BTreeMap::new();
        env.insert("c".into(), 2);
        let sub = subst_consts(&t, &env);
        let expanded = expand_commutative(&sub);
        assert_eq!(expanded.len(), 2);
        assert_eq!(render(&expanded[0]), "Iadd(Ishl(x, 2), y)");
        assert_eq!(render(&expanded[1]), "Iadd(y, Ishl(x, 2))");
        let inst =
            substitute_const_exprs_in_template("LEA_R64_SIB {out}, [{y}+{x}*{1 << c}]", &env)
                .unwrap();
        assert_eq!(inst, "LEA_R64_SIB {out}, [{y}+{x}*4]");
    }

    #[test]
    fn rejects_var_root() {
        assert!(parse("a").is_err());
    }

    #[test]
    fn rejects_trailing_garbage() {
        assert!(parse("Fadd(a, b) x").is_err());
        assert!(parse("Fadd(a, b))").is_err());
        assert!(parse("").is_err());
    }

    #[test]
    fn rejects_bad_separator() {
        assert!(parse("Fadd(a b)").is_err());
    }
}

//! 统一表达式谓词引擎（ISA-DSL v23，对标 Cranelift ISLE）。
//!
//! 破坏性替换旧 TOML 嵌套表谓词为纯 ASCII 表达式字符串：
//! - 逻辑：`&&`、`||`、`!`、`(...)`
//! - 比较：`attr == val`、`!=`、`<`、`<=`、`>`、`>=`（支持十进制/十六进制/二进制整数、常量算术位运算及具名枚举字符串如 `"pic"` / `"elf"`）
//! - 集合与闭区间：`attr in [v1, v2, ...]`、`attr in lo..=hi`
//! - 内置谓词函数：`is_pow2(attr)`、`fits_signed(attr, bits)`、`fits_unsigned(attr, bits)`
//! - 派生谓词裸引用：`is_64` 等价于 `is_64 == 1`
//!
//! 保留完整区间域分析（`constraints`/`subsumes`/`overlaps`）与静态属性名校验，
//! 拒绝旧 TOML 表形式（fail-closed，零兼容垫片）。

/// 结构化谓词 AST。
#[derive(Debug, Clone, PartialEq)]
pub enum Pred {
    /// 逻辑与（`a && b`）。
    And(Vec<Pred>),
    /// 逻辑或（`a || b`）。
    Or(Vec<Pred>),
    /// 逻辑非（`!a`）。
    Not(Box<Pred>),
    /// 属性与常量比较（`attr == v` 等）。
    Cmp(CmpOp, String, i64),
    /// 集合成员（`attr in [v1, v2, ...]`）。
    In(String, Vec<i64>),
    /// 闭区间成员（`attr in lo..=hi`）。
    Range(String, i64, i64),
    /// 严格正 2 的幂（`is_pow2(attr)`）。
    IsPow2(String),
    /// 可用指定有符号位宽编码（`fits_signed(attr, bits)`）。
    FitsSigned(String, u32),
    /// 可用指定无符号位宽编码（`fits_unsigned(attr, bits)`）。
    FitsUnsigned(String, u32),
}

/// 谓词可用的属性名——**与 `codegen/integration.rs::gen_lowering_attrs` 的
/// `__attr` 分派表逐项对应**（唯一事实源在此，生成器与校验器同读一份）。
///
/// 校验意义：`eval` 对未知属性返回 false（保守），于是 `when` 里写错属性名的
/// 规则**永远不命中**——既不报错也不生效。这类静默失效必须在编译期拒绝，
/// 见 `validate_lowering`。
pub const PRED_ATTRS: &[&str] = &[
    "rd",
    "rs1_width",
    "rs2_width",
    "rd_vec",
    "rs1_vec",
    "elem",
    "cond",
    // 仅树型匹配可用：子树内唯一 Icmp/Fcmp 的首个操作数标量位宽（宿主驱动填值；
    // 普通 op 规则的 __AY 求值恒为 None）。用于避开窄宽度专用 lowering 规则。
    "cmp_width",
    "imm0",
    // `iconst`：当前指令常量池解析的真值（signed i64）。Iconst 的
    // `imm0` 是 ConstId 池索引（正数），判符号/大小必须用此池解析值。
    "iconst",
    // 精确的原子整数/指针访问位宽，与地址寄存器宽度无关；浮点/向量为 None。
    "atomic_width",
    "atomic_order",
    // Cmpxchg 失败读取的内存序与成功路径独立，不能按枚举大小推断。
    "atomic_failure_order",
    // 合并成功与失败读取要求，供任意目标声明顺序位；seq_cst 可保守加强成功写入。
    "atomic_acquire",
    "atomic_release",
    "atomic_seq_cst",
    "atomic_scope",
    // 链接请求使用具名值，例如 eq = ["relocation", "pic"]、["format", "elf"]。
    "relocation",
    "format",
    // 访问模型采用具名值；编号从共享模型读取，不能在目标规则里手填魔数。
    "tls_model",
];

/// 收集谓词里出现的全部属性名（校验用）。
pub fn attrs_of(pred: &Pred, out: &mut Vec<String>) {
    match pred {
        Pred::And(ps) | Pred::Or(ps) => ps.iter().for_each(|p| attrs_of(p, out)),
        Pred::Not(p) => attrs_of(p, out),
        Pred::Cmp(_, a, _)
        | Pred::In(a, _)
        | Pred::Range(a, _, _)
        | Pred::IsPow2(a)
        | Pred::FitsSigned(a, _)
        | Pred::FitsUnsigned(a, _) => out.push(a.clone()),
    }
}

/// 谓词叶子（比较/集合）个数——特异性度量：叶子越多越具体。
pub fn leaf_count(pred: &Pred) -> usize {
    match pred {
        Pred::And(ps) | Pred::Or(ps) => ps.iter().map(leaf_count).sum(),
        Pred::Not(p) => leaf_count(p),
        Pred::Cmp(..)
        | Pred::In(..)
        | Pred::Range(..)
        | Pred::IsPow2(..)
        | Pred::FitsSigned(..)
        | Pred::FitsUnsigned(..) => 1,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// 解析 v23 表达式谓词（必须是 TOML 字符串，拒绝旧 TOML 表形式）。
pub fn parse(value: &toml::Value) -> Result<Pred, String> {
    let text = value.as_str().ok_or_else(|| {
        format!(
            "v23 谓词必须是表达式字符串（如 \"rs1_width >= 32 && imm0 in -128..=127\"），\
             不再接受旧 TOML 表形式，收到 {value:?}"
        )
    })?;
    parse_expr_str(text)
}

/// 直接解析谓词表达式字符串。
pub fn parse_expr_str(text: &str) -> Result<Pred, String> {
    let mut p = ExprParser {
        bytes: text.as_bytes(),
        text,
        pos: 0,
    };
    let pred = p.parse_or()?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(format!(
            "谓词表达式在位置 {} 处有多余尾部：{:?}",
            p.pos,
            &p.text[p.pos..]
        ));
    }
    Ok(pred)
}

/// 将两个谓词字符串合取为一条新表达式字符串（供 `vary` / `dispatch` 内部展开使用）。
pub fn combine_and_str(
    base: Option<&toml::Value>,
    extra: &[String],
) -> Result<Option<toml::Value>, String> {
    if extra.is_empty() {
        return Ok(base.cloned());
    }
    let mut parts: Vec<String> = Vec::with_capacity(extra.len() + 1);
    if let Some(b) = base {
        let s = b.as_str().ok_or_else(|| {
            format!("v23 谓词必须是表达式字符串，不再接受旧 TOML 表形式，收到 {b:?}")
        })?;
        parts.push(format!("({s})"));
    }
    parts.extend(extra.iter().cloned());
    let joined = if parts.len() == 1 {
        parts.remove(0)
    } else {
        parts.join(" && ")
    };
    Ok(Some(toml::Value::String(joined)))
}

struct ExprParser<'a> {
    bytes: &'a [u8],
    text: &'a str,
    pos: usize,
}

impl<'a> ExprParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn rest(&self) -> &'a str {
        &self.text[self.pos..]
    }

    fn eat(&mut self, tok: &str) -> bool {
        self.skip_ws();
        if self.rest().starts_with(tok) {
            self.pos += tok.len();
            true
        } else {
            false
        }
    }

    fn eat_keyword(&mut self, kw: &str) -> bool {
        self.skip_ws();
        if self.rest().starts_with(kw) {
            let next = self.bytes.get(self.pos + kw.len()).copied();
            if !next.is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_') {
                self.pos += kw.len();
                return true;
            }
        }
        false
    }

    fn parse_ident(&mut self) -> Result<String, String> {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let c = self.bytes[self.pos];
            if c.is_ascii_alphanumeric() || c == b'_' {
                if self.pos == start && c.is_ascii_digit() {
                    break;
                }
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(format!(
                "位置 {} 期望属性标识符，收到 {:?}",
                self.pos,
                self.rest()
            ));
        }
        Ok(self.text[start..self.pos].to_string())
    }

    fn parse_string_lit(&mut self) -> Result<String, String> {
        self.skip_ws();
        let quote_ch = match self.peek() {
            Some(b'"') => b'"',
            Some(b'\'') => b'\'',
            _ => {
                return Err(format!(
                    "位置 {} 期望字符串字面量，收到 {:?}",
                    self.pos,
                    self.rest()
                ));
            }
        };
        self.pos += 1;
        let start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos] != quote_ch {
            self.pos += 1;
        }
        if self.pos >= self.bytes.len() {
            return Err("谓词中的字符串字面量未闭合".into());
        }
        let s = self.text[start..self.pos].to_string();
        self.pos += 1;
        Ok(s)
    }

    fn parse_or(&mut self) -> Result<Pred, String> {
        let mut items = vec![self.parse_and()?];
        while self.eat("||") {
            items.push(self.parse_and()?);
        }
        if items.len() == 1 {
            Ok(items.remove(0))
        } else {
            Ok(Pred::Or(items))
        }
    }

    fn parse_and(&mut self) -> Result<Pred, String> {
        let mut items = vec![self.parse_unary()?];
        while self.eat("&&") {
            items.push(self.parse_unary()?);
        }
        if items.len() == 1 {
            Ok(items.remove(0))
        } else {
            Ok(Pred::And(items))
        }
    }

    fn parse_unary(&mut self) -> Result<Pred, String> {
        self.skip_ws();
        if self.rest().starts_with('!') && !self.rest().starts_with("!=") {
            self.pos += 1;
            return Ok(Pred::Not(Box::new(self.parse_unary()?)));
        }
        if self.eat("(") {
            let inner = self.parse_or()?;
            if !self.eat(")") {
                return Err(format!("位置 {} 缺少右括号 ')'", self.pos));
            }
            return Ok(inner);
        }
        self.parse_atom()
    }

    fn parse_atom(&mut self) -> Result<Pred, String> {
        let ident = self.parse_ident()?;
        self.skip_ws();
        // 内置函数谓词：is_pow2(attr) / fits_signed(attr, bits) / fits_unsigned(attr, bits)
        if self.eat("(") {
            return self.parse_builtin_call(&ident);
        }
        // 集合或闭区间：`attr in [v1, v2]` / `attr in lo..=hi`
        if self.eat_keyword("in") {
            self.skip_ws();
            if self.eat("[") {
                let mut vals = Vec::new();
                if self.eat("]") {
                    return Err("`in [...]` 集合不能为空（空集合恒假，规则永不命中）".into());
                }
                loop {
                    vals.push(self.parse_typed_value(&ident)?);
                    if self.eat(",") {
                        self.skip_ws();
                        if self.eat("]") {
                            break;
                        }
                        continue;
                    }
                    if self.eat("]") {
                        break;
                    }
                    return Err(format!("位置 {} 期望 ',' 或 ']'", self.pos));
                }
                return Ok(Pred::In(ident, vals));
            }
            if ident == "tls_model" || ident == "relocation" || ident == "format" {
                return Err(format!(
                    "具名属性 `{ident}` 不支持闭区间 `..=`，请使用 `in [...]`"
                ));
            }
            let lo = self.parse_const_expr()?;
            if !self.eat("..=") {
                return Err(format!(
                    "位置 {} 在 `in` 后期望 `[...]` 或 `lo..=hi` 闭区间",
                    self.pos
                ));
            }
            let hi = self.parse_const_expr()?;
            if lo > hi {
                return Err(format!("闭区间 `{lo}..={hi}` 上界小于下界（恒假）"));
            }
            return Ok(Pred::Range(ident, lo, hi));
        }
        // 比较运算符：== != <= >= < >
        let op = if self.eat("==") {
            Some(CmpOp::Eq)
        } else if self.eat("!=") {
            Some(CmpOp::Ne)
        } else if self.eat("<=") {
            Some(CmpOp::Le)
        } else if self.eat(">=") {
            Some(CmpOp::Ge)
        } else if self.eat("<") {
            Some(CmpOp::Lt)
        } else if self.eat(">") {
            Some(CmpOp::Gt)
        } else {
            None
        };
        if let Some(cmp) = op {
            let val = self.parse_typed_value(&ident)?;
            return Ok(Pred::Cmp(cmp, ident, val));
        }
        // 裸布尔属性（通常用于 `[pred.<name>]` 派生谓词）：等价于 `ident == 1`
        Ok(Pred::Cmp(CmpOp::Eq, ident, 1))
    }

    fn parse_builtin_call(&mut self, name: &str) -> Result<Pred, String> {
        match name {
            "is_pow2" => {
                let attr = self.parse_ident()?;
                if !self.eat(")") {
                    return Err("`is_pow2(attr)` 缺少右括号 ')'".into());
                }
                Ok(Pred::IsPow2(attr))
            }
            "fits_signed" | "fits_unsigned" => {
                let attr = self.parse_ident()?;
                if !self.eat(",") {
                    return Err(format!("`{name}(attr, bits)` 需要两个参数"));
                }
                let bits = self.parse_const_expr()?;
                if !self.eat(")") {
                    return Err(format!("`{name}(attr, bits)` 缺少右括号 ')'"));
                }
                let bits = u32::try_from(bits)
                    .ok()
                    .filter(|&b| (1..=64).contains(&b))
                    .ok_or_else(|| format!("`{name}` 位宽必须在 1..=64 之间，收到 {bits}"))?;
                if name == "fits_signed" {
                    Ok(Pred::FitsSigned(attr, bits))
                } else {
                    Ok(Pred::FitsUnsigned(attr, bits))
                }
            }
            other => Err(format!(
                "未知谓词函数 `{other}(...)`（支持：is_pow2 / fits_signed / fits_unsigned）"
            )),
        }
    }

    fn parse_typed_value(&mut self, attr: &str) -> Result<i64, String> {
        self.skip_ws();
        if matches!(self.peek(), Some(b'"' | b'\'')) {
            let name = self.parse_string_lit()?;
            return parse_named_enum(attr, &name);
        }
        if attr == "tls_model" {
            return Err(
                "TLS 模型谓词必须使用具名模型字符串（如 \"local_exec\"），不能填入数字编号".into(),
            );
        }
        self.parse_const_expr()
    }

    /// 纯常量算术/位运算表达式（支持 `| ^ & << >> + - * / ~ -`、`(...)` 与 `log2(c)`）。
    fn parse_const_expr(&mut self) -> Result<i64, String> {
        self.parse_bitor()
    }

    fn parse_bitor(&mut self) -> Result<i64, String> {
        let mut v = self.parse_bitxor()?;
        loop {
            self.skip_ws();
            if self.rest().starts_with('|') && !self.rest().starts_with("||") {
                self.pos += 1;
                v |= self.parse_bitxor()?;
            } else {
                break;
            }
        }
        Ok(v)
    }

    fn parse_bitxor(&mut self) -> Result<i64, String> {
        let mut v = self.parse_bitand()?;
        while self.eat("^") {
            v ^= self.parse_bitand()?;
        }
        Ok(v)
    }

    fn parse_bitand(&mut self) -> Result<i64, String> {
        let mut v = self.parse_shift()?;
        loop {
            self.skip_ws();
            if self.rest().starts_with('&') && !self.rest().starts_with("&&") {
                self.pos += 1;
                v &= self.parse_shift()?;
            } else {
                break;
            }
        }
        Ok(v)
    }

    fn parse_shift(&mut self) -> Result<i64, String> {
        let mut v = self.parse_add()?;
        loop {
            if self.eat("<<") {
                let rhs = self.parse_add()?;
                let sh = u32::try_from(rhs)
                    .ok()
                    .filter(|&s| s < 64)
                    .ok_or_else(|| format!("常量移位量越界：{rhs}"))?;
                v = v.wrapping_shl(sh);
            } else if self.eat(">>") {
                let rhs = self.parse_add()?;
                let sh = u32::try_from(rhs)
                    .ok()
                    .filter(|&s| s < 64)
                    .ok_or_else(|| format!("常量移位量越界：{rhs}"))?;
                v = v.wrapping_shr(sh);
            } else {
                break;
            }
        }
        Ok(v)
    }

    fn parse_add(&mut self) -> Result<i64, String> {
        let mut v = self.parse_mul()?;
        loop {
            if self.eat("+") {
                v = v.wrapping_add(self.parse_mul()?);
            } else if self.eat("-") {
                v = v.wrapping_sub(self.parse_mul()?);
            } else {
                break;
            }
        }
        Ok(v)
    }

    fn parse_mul(&mut self) -> Result<i64, String> {
        let mut v = self.parse_const_unary()?;
        loop {
            if self.eat("*") {
                v = v.wrapping_mul(self.parse_const_unary()?);
            } else if self.eat("/") {
                let d = self.parse_const_unary()?;
                if d == 0 {
                    return Err("谓词常量表达式除以 0".into());
                }
                v = v.wrapping_div(d);
            } else {
                break;
            }
        }
        Ok(v)
    }

    fn parse_const_unary(&mut self) -> Result<i64, String> {
        self.skip_ws();
        if self.eat("-") {
            // 特例处理 i64::MIN 写法 `-9223372036854775808`
            self.skip_ws();
            let save = self.pos;
            if let Ok(u) = self.parse_u64_lit() {
                if u == (1u64 << 63) {
                    return Ok(i64::MIN);
                }
                if let Ok(i) = i64::try_from(u) {
                    return Ok(-i);
                }
            }
            self.pos = save;
            return Ok(self.parse_const_unary()?.wrapping_neg());
        }
        if self.eat("~") {
            return Ok(!self.parse_const_unary()?);
        }
        if self.eat("(") {
            let v = self.parse_const_expr()?;
            if !self.eat(")") {
                return Err(format!("位置 {} 常量表达式缺少 ')'", self.pos));
            }
            return Ok(v);
        }
        if self.eat_keyword("log2") {
            if !self.eat("(") {
                return Err("`log2` 需要括号参数".into());
            }
            let arg = self.parse_const_expr()?;
            if !self.eat(")") {
                return Err("`log2(...)` 缺少 ')'".into());
            }
            if arg <= 0 {
                return Err(format!("`log2({arg})` 参数必须 > 0"));
            }
            return Ok(i64::from((arg as u64).ilog2()));
        }
        let u = self.parse_u64_lit()?;
        Ok(u as i64)
    }

    fn parse_u64_lit(&mut self) -> Result<u64, String> {
        self.skip_ws();
        let start = self.pos;
        if self.rest().starts_with("0x") || self.rest().starts_with("0X") {
            self.pos += 2;
            let hex_start = self.pos;
            while self.pos < self.bytes.len()
                && (self.bytes[self.pos].is_ascii_hexdigit() || self.bytes[self.pos] == b'_')
            {
                self.pos += 1;
            }
            let digits: String = self.text[hex_start..self.pos]
                .chars()
                .filter(|&c| c != '_')
                .collect();
            return u64::from_str_radix(&digits, 16)
                .map_err(|_| format!("非法十六进制字面量 {:?}", &self.text[start..self.pos]));
        }
        if self.rest().starts_with("0b") || self.rest().starts_with("0B") {
            self.pos += 2;
            let bin_start = self.pos;
            while self.pos < self.bytes.len()
                && (matches!(self.bytes[self.pos], b'0' | b'1' | b'_'))
            {
                self.pos += 1;
            }
            let digits: String = self.text[bin_start..self.pos]
                .chars()
                .filter(|&c| c != '_')
                .collect();
            return u64::from_str_radix(&digits, 2)
                .map_err(|_| format!("非法二进制字面量 {:?}", &self.text[start..self.pos]));
        }
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_digit() || self.bytes[self.pos] == b'_')
        {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(format!(
                "位置 {} 期望整数常量，收到 {:?}",
                self.pos,
                self.rest()
            ));
        }
        let digits: String = self.text[start..self.pos]
            .chars()
            .filter(|&c| c != '_')
            .collect();
        digits
            .parse::<u64>()
            .map_err(|_| format!("非法十进制字面量 {:?}", &self.text[start..self.pos]))
    }
}

/// 具名枚举只在解析期转换，运行时仍使用同一比较树和按需属性缓存。
fn parse_named_enum(attr: &str, name: &str) -> Result<i64, String> {
    match attr {
        "tls_model" => forge_ir::TlsModel::from_name(name)
            .map(|model| i64::from(model.wire_tag()))
            .ok_or_else(|| format!("unknown TLS model {name}")),
        "relocation" => forge_compile_model::RelocationModel::from_name(name)
            .map(|model| model as i64)
            .ok_or_else(|| format!("unknown relocation model {name}; expected static/pic")),
        "format" => {
            use forge_compile_model::object::BinaryFormat;
            let format = match name {
                "none" => return Ok(-1),
                "elf" => BinaryFormat::Elf,
                "coff" => BinaryFormat::Coff,
                "macho" => BinaryFormat::MachO,
                "xcoff" => BinaryFormat::Xcoff,
                _ => return Err(format!("unknown object format {name}")),
            };
            Ok(format as i64)
        }
        _ => Err(format!("predicate {attr} requires an integer value")),
    }
}

/// 计算 `fits_signed(bits)` 的闭区间边界。
pub fn signed_bounds(bits: u32) -> (i64, i64) {
    if bits >= 64 {
        (i64::MIN, i64::MAX)
    } else {
        let half = 1i64 << (bits - 1);
        (-half, half - 1)
    }
}

/// 计算 `fits_unsigned(bits)` 的闭区间边界。
pub fn unsigned_bounds(bits: u32) -> (i64, i64) {
    if bits >= 64 {
        (0, i64::MAX)
    } else {
        (0, (1i64 << bits) - 1)
    }
}

/// 求值：`attrs(attr) -> Option<i64>`；未知属性/缺属性 → false。
pub fn eval(pred: &Pred, attrs: &dyn Fn(&str) -> Option<i64>) -> bool {
    match pred {
        Pred::And(ps) => ps.iter().all(|p| eval(p, attrs)),
        Pred::Or(ps) => ps.iter().any(|p| eval(p, attrs)),
        Pred::Not(p) => !eval(p, attrs),
        Pred::Cmp(op, attr, want) => {
            let Some(got) = attrs(attr) else {
                return false;
            };
            match op {
                CmpOp::Eq => got == *want,
                CmpOp::Ne => got != *want,
                CmpOp::Lt => got < *want,
                CmpOp::Le => got <= *want,
                CmpOp::Gt => got > *want,
                CmpOp::Ge => got >= *want,
            }
        }
        Pred::In(attr, vals) => attrs(attr).is_some_and(|got| vals.contains(&got)),
        Pred::Range(attr, lo, hi) => attrs(attr).is_some_and(|got| got >= *lo && got <= *hi),
        Pred::IsPow2(attr) => attrs(attr).is_some_and(|got| got > 0 && (got & (got - 1)) == 0),
        Pred::FitsSigned(attr, bits) => {
            let (lo, hi) = signed_bounds(*bits);
            attrs(attr).is_some_and(|got| got >= lo && got <= hi)
        }
        Pred::FitsUnsigned(attr, bits) => {
            let (lo, hi) = unsigned_bounds(*bits);
            attrs(attr).is_some_and(|got| got >= lo && got <= hi)
        }
    }
}

// ─────────────────── 区间域（死规则/重复判定） ───────────────────

/// 单属性的允许值集合：升序、互不相交的闭区间列表。
type Ranges = Vec<(i64, i64)>;

/// 全域（属性未被约束）。
fn full() -> Ranges {
    vec![(i64::MIN, i64::MAX)]
}

/// 归一化：排序 + 合并相邻/重叠区间。
fn norm(mut rs: Ranges) -> Ranges {
    rs.retain(|(a, b)| a <= b);
    rs.sort_unstable();
    let mut out: Ranges = Vec::with_capacity(rs.len());
    for (a, b) in rs {
        match out.last_mut() {
            // 相邻（b+1 == a）也合并；用 saturating 防 i64::MAX 溢出
            Some((_, pb)) if a <= pb.saturating_add(1) => *pb = (*pb).max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

fn intersect(x: &Ranges, y: &Ranges) -> Ranges {
    let mut out = Vec::new();
    for &(a, b) in x {
        for &(c, d) in y {
            let lo = a.max(c);
            let hi = b.min(d);
            if lo <= hi {
                out.push((lo, hi));
            }
        }
    }
    norm(out)
}

/// `x ⊇ y`？（y 的每个区间都被 x 覆盖）
fn covers(x: &Ranges, y: &Ranges) -> bool {
    y.iter()
        .all(|&(c, d)| x.iter().any(|&(a, b)| a <= c && d <= b))
}

/// 一条规则的约束：属性 → 允许值区间集；**缺席 = 全域**。
///
/// 只对"纯合取"（`and` 嵌 `eq/ne/lt/le/gt/ge/in`）可判定；出现 `or`/`not`
/// 一律返回 `None`（放弃判定，保守——宁可漏报也不误报死规则）。
pub type Constraints = std::collections::BTreeMap<String, Ranges>;

pub fn constraints(pred: &Pred) -> Option<Constraints> {
    let mut out = Constraints::new();
    fn walk(p: &Pred, out: &mut Constraints) -> Option<()> {
        match p {
            Pred::And(ps) => {
                for q in ps {
                    walk(q, out)?;
                }
                Some(())
            }
            Pred::Or(_) | Pred::Not(_) => None,
            Pred::Cmp(op, a, v) => {
                let r = match op {
                    CmpOp::Eq => vec![(*v, *v)],
                    CmpOp::Ne => vec![
                        (i64::MIN, v.saturating_sub(1)),
                        (v.saturating_add(1), i64::MAX),
                    ],
                    CmpOp::Lt => vec![(i64::MIN, v.saturating_sub(1))],
                    CmpOp::Le => vec![(i64::MIN, *v)],
                    CmpOp::Gt => vec![(v.saturating_add(1), i64::MAX)],
                    CmpOp::Ge => vec![(*v, i64::MAX)],
                };
                let cur = out.remove(a).unwrap_or_else(full);
                out.insert(a.clone(), intersect(&cur, &norm(r)));
                Some(())
            }
            Pred::In(a, vs) => {
                let r = norm(vs.iter().map(|v| (*v, *v)).collect());
                let cur = out.remove(a).unwrap_or_else(full);
                out.insert(a.clone(), intersect(&cur, &r));
                Some(())
            }
            Pred::Range(a, lo, hi) => {
                let r = norm(vec![(*lo, *hi)]);
                let cur = out.remove(a).unwrap_or_else(full);
                out.insert(a.clone(), intersect(&cur, &r));
                Some(())
            }
            Pred::FitsSigned(a, bits) => {
                let (lo, hi) = signed_bounds(*bits);
                let cur = out.remove(a).unwrap_or_else(full);
                out.insert(a.clone(), intersect(&cur, &norm(vec![(lo, hi)])));
                Some(())
            }
            Pred::FitsUnsigned(a, bits) => {
                let (lo, hi) = unsigned_bounds(*bits);
                let cur = out.remove(a).unwrap_or_else(full);
                out.insert(a.clone(), intersect(&cur, &norm(vec![(lo, hi)])));
                Some(())
            }
            Pred::IsPow2(_) => None,
        }
    }
    walk(pred, &mut out).map(|()| out)
}

/// 一条规则的取值域。
#[derive(Debug, Clone, PartialEq)]
pub enum RuleDomain {
    /// 无 `when`：全域，接受一切。
    Any,
    /// 纯合取（`and` 嵌 `eq/ne/lt/le/gt/ge/in`）：属性 → 允许区间集，
    /// **缺席属性 = 全域**。
    Conj(Constraints),
    /// 含 `or`/`not`：放弃判定（保守——宁可漏报也不误报死规则）。
    Opaque,
}

/// 谓词 → 取值域。
pub fn domain_of(pred: Option<&Pred>) -> RuleDomain {
    match pred {
        None => RuleDomain::Any,
        Some(p) => match constraints(p) {
            Some(c) => RuleDomain::Conj(c),
            None => RuleDomain::Opaque,
        },
    }
}

/// `a ∩ b ≠ ∅`？——两条规则**都存在**能同时命中的取值（部分重叠）。
///
/// 与 [`subsumes`] 的分工：`subsumes` 判"后者永远轮不到"（死规则 ⇒ 硬错误）；
/// `overlaps` 判"两者在某些取值上竞争"（**合法但值得复核** ⇒ `validate --strict-overlap`
/// 才报）。任一侧 `Opaque` → false（保守，不报）。
pub fn overlaps(a: &RuleDomain, b: &RuleDomain) -> bool {
    match (a, b) {
        (RuleDomain::Opaque, _) | (_, RuleDomain::Opaque) => false,
        // 无 `when` 的一方接受一切 ⇒ 必然相交。
        (RuleDomain::Any, _) | (_, RuleDomain::Any) => true,
        (RuleDomain::Conj(ac), RuleDomain::Conj(bc)) => ac
            .iter()
            .filter_map(|(k, ar)| bc.get(k).map(|br| intersect(ar, br)))
            .all(|r| !r.is_empty()),
    }
}

/// `a ⊇ b`？——a 接受的取值集合包含 b 的全部取值。若成立且 a 排在 b 之前，
/// 则 b 是**死规则**（永远轮不到）。任一侧 `Opaque` → false（不报）。
pub fn subsumes(a: &RuleDomain, b: &RuleDomain) -> bool {
    match (a, b) {
        (RuleDomain::Opaque, _) | (_, RuleDomain::Opaque) => false,
        (RuleDomain::Any, _) => true,
        (RuleDomain::Conj(ac), RuleDomain::Any) => ac.values().all(|r| covers(r, &full())),
        (RuleDomain::Conj(ac), RuleDomain::Conj(bc)) => {
            let keys: std::collections::BTreeSet<&String> = ac.keys().chain(bc.keys()).collect();
            keys.into_iter().all(|k| {
                let av = ac.get(k).cloned().unwrap_or_else(full);
                let bv = bc.get(k).cloned().unwrap_or_else(full);
                covers(&av, &bv)
            })
        }
    }
}

/// 常量捕获域拆分结果：`(常量变量名 → 有限取值域, 剩余运行期谓词)`。
pub type ConstCaptureDomains = (std::collections::BTreeMap<String, Vec<i64>>, Option<Pred>);

/// 从顶层合取谓词中按变量集合分离出“绑定变量的有限取值域”与“剩余谓词”，
/// 供树型匹配 `c:const` 常量捕获在解析期做静态展开。
pub fn split_const_capture_domains(
    pred: Option<&Pred>,
    const_vars: &[String],
) -> Result<ConstCaptureDomains, String> {
    use std::collections::{BTreeMap, BTreeSet};
    let var_set: BTreeSet<&str> = const_vars.iter().map(String::as_str).collect();
    let mut var_atoms: BTreeMap<String, Vec<Pred>> = BTreeMap::new();
    let mut rest_atoms: Vec<Pred> = Vec::new();
    fn collect(p: &Pred, out: &mut Vec<Pred>) {
        match p {
            Pred::And(ps) => ps.iter().for_each(|q| collect(q, out)),
            other => out.push(other.clone()),
        }
    }
    if let Some(p) = pred {
        let mut flat = Vec::new();
        collect(p, &mut flat);
        for atom in flat {
            let mut attrs = Vec::new();
            attrs_of(&atom, &mut attrs);
            let hits: Vec<String> = attrs
                .iter()
                .filter(|a| var_set.contains(a.as_str()))
                .cloned()
                .collect();
            if hits.is_empty() {
                rest_atoms.push(atom);
            } else if hits.iter().all(|h| h == &hits[0]) && attrs.len() == hits.len() {
                var_atoms.entry(hits[0].clone()).or_default().push(atom);
            } else {
                return Err(format!(
                    "常量捕获变量 `{}` 的约束必须独立写在顶层 `&&` 分支中（不能与普通属性混在 `||` 内）",
                    hits[0]
                ));
            }
        }
    }
    let mut domains: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for v in const_vars {
        let atoms = var_atoms.get(v).ok_or_else(|| {
            format!(
                "常量捕获变量 `{v}:const` 必须在 `when` 中声明有限取值域（如 `{v} in 1..=3` 或 `{v} in [1, 2, 4]`）"
            )
        })?;
        let conj = if atoms.len() == 1 {
            atoms[0].clone()
        } else {
            Pred::And(atoms.clone())
        };
        let cs = constraints(&conj).ok_or_else(|| {
            format!("常量捕获变量 `{v}:const` 的约束必须是可枚举有限域（如 `{v} in 1..=3`）")
        })?;
        let ranges = cs
            .get(v)
            .ok_or_else(|| format!("常量捕获变量 `{v}:const` 缺少取值范围约束"))?;
        let mut vals = Vec::new();
        for &(lo, hi) in ranges {
            let span = hi.checked_sub(lo).and_then(|d| d.checked_add(1));
            if span.is_none_or(|n| n > 64) {
                return Err(format!(
                    "常量捕获变量 `{v}:const` 的取值范围 `{lo}..={hi}` 过大（静态展开上限 64 个值）"
                ));
            }
            for x in lo..=hi {
                vals.push(x);
                if vals.len() > 64 {
                    return Err(format!("常量捕获变量 `{v}:const` 展开值超过上限 64"));
                }
            }
        }
        if vals.is_empty() {
            return Err(format!("常量捕获变量 `{v}:const` 的取值集合为空（恒假）"));
        }
        domains.insert(v.clone(), vals);
    }
    let rest = match rest_atoms.len() {
        0 => None,
        1 => Some(rest_atoms.remove(0)),
        _ => Some(Pred::And(rest_atoms)),
    };
    Ok((domains, rest))
}

/// 将 `Pred` 还原回规范的 v23 表达式字符串。
pub fn render_pred(pred: &Pred) -> String {
    match pred {
        Pred::And(ps) => ps
            .iter()
            .map(|p| match p {
                Pred::Or(_) => format!("({})", render_pred(p)),
                _ => render_pred(p),
            })
            .collect::<Vec<_>>()
            .join(" && "),
        Pred::Or(ps) => ps.iter().map(render_pred).collect::<Vec<_>>().join(" || "),
        Pred::Not(p) => format!("!({})", render_pred(p)),
        Pred::Cmp(op, attr, v) => {
            let sym = match op {
                CmpOp::Eq => "==",
                CmpOp::Ne => "!=",
                CmpOp::Lt => "<",
                CmpOp::Le => "<=",
                CmpOp::Gt => ">",
                CmpOp::Ge => ">=",
            };
            format!("{attr} {sym} {}", format_pred_value(attr, *v))
        }
        Pred::In(attr, vs) => {
            let list: Vec<String> = vs.iter().map(|v| format_pred_value(attr, *v)).collect();
            format!("{attr} in [{}]", list.join(", "))
        }
        Pred::Range(attr, lo, hi) => format!("{attr} in {lo}..={hi}"),
        Pred::IsPow2(attr) => format!("is_pow2({attr})"),
        Pred::FitsSigned(attr, bits) => format!("fits_signed({attr}, {bits})"),
        Pred::FitsUnsigned(attr, bits) => format!("fits_unsigned({attr}, {bits})"),
    }
}

fn format_pred_value(attr: &str, v: i64) -> String {
    match attr {
        "tls_model" => {
            for m in [
                forge_ir::TlsModel::GeneralDynamic,
                forge_ir::TlsModel::LocalDynamic,
                forge_ir::TlsModel::InitialExec,
                forge_ir::TlsModel::LocalExec,
            ] {
                if i64::from(m.wire_tag()) == v {
                    return format!("\"{}\"", m.name());
                }
            }
            v.to_string()
        }
        "relocation" => {
            if v == forge_compile_model::RelocationModel::Static as i64 {
                "\"static\"".into()
            } else if v == forge_compile_model::RelocationModel::Pic as i64 {
                "\"pic\"".into()
            } else {
                v.to_string()
            }
        }
        "format" => {
            use forge_compile_model::object::BinaryFormat;
            if v == -1 {
                "\"none\"".into()
            } else if v == BinaryFormat::Elf as i64 {
                "\"elf\"".into()
            } else if v == BinaryFormat::Coff as i64 {
                "\"coff\"".into()
            } else if v == BinaryFormat::MachO as i64 {
                "\"macho\"".into()
            } else if v == BinaryFormat::Xcoff as i64 {
                "\"xcoff\"".into()
            } else {
                v.to_string()
            }
        }
        _ => v.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `overlaps` 与 `subsumes` 的语义关系（v19 V6b）：包含 ⇒ 相交；互斥区间不相交；
    /// 只约束不同属性 ⇒ 相交（缺席属性 = 全域）；`Opaque` 两侧一律不报。
    #[test]
    fn overlaps_relates_to_subsumes() {
        let any = RuleDomain::Any;
        let conj = |kv: &[(&str, i64)]| {
            RuleDomain::Conj(
                kv.iter()
                    .map(|(k, v)| (k.to_string(), vec![(*v, *v)]))
                    .collect(),
            )
        };
        let w32 = conj(&[("w", 32)]);
        let w64 = conj(&[("w", 64)]);
        let e32 = conj(&[("e", 32)]);

        assert!(subsumes(&any, &w32), "Any 包含一切");
        assert!(
            overlaps(&any, &w32) && overlaps(&w32, &any),
            "Any 与任何域相交"
        );
        assert!(!overlaps(&w32, &w64), "同一属性的互斥区间不相交");
        assert!(overlaps(&w32, &e32), "只约束不同属性 ⇒ 相交（缺席 = 全域）");
        assert!(
            !overlaps(&RuleDomain::Opaque, &any) && !overlaps(&any, &RuleDomain::Opaque),
            "Opaque 两侧保守不报"
        );
        // 语义关系：完全包含 ⇒ 必然相交（反过来不成立）。
        assert!(subsumes(&w32, &conj(&[("w", 32)])));
        assert!(!subsumes(&w32, &e32), "不同属性互不包含");
    }

    fn parse_str(s: &str) -> Result<Pred, String> {
        parse_expr_str(s)
    }

    fn ctx() -> impl Fn(&str) -> Option<i64> {
        |a| match a {
            "rs1_width" => Some(256),
            "elem" => Some(1), // F32
            "rd" => Some(8),
            _ => None,
        }
    }

    #[test]
    fn parse_and_eval_basic() {
        let p = parse_str("rs1_width == 256").unwrap();
        assert_eq!(p, Pred::Cmp(CmpOp::Eq, "rs1_width".into(), 256));
        assert!(eval(&p, &ctx()));
        let p2 = parse_str("rs1_width == 256 && elem == 1").unwrap();
        assert!(eval(&p2, &ctx()));
        let p3 = parse_str("!(rs1_width < 128)").unwrap();
        assert!(eval(&p3, &ctx()));
        let p4 = parse_str("rd in 1..=16 && is_pow2(rs1_width) && fits_signed(rd, 8)").unwrap();
        assert!(eval(&p4, &ctx()));
        let p5 = parse_str("rs1_width == (1 << 8) && elem == log2(2)").unwrap();
        assert!(eval(&p5, &ctx()));
    }

    #[test]
    fn parse_or_and_missing_attr() {
        let p = parse_str("unknown_attr == 1 || rd >= 8").unwrap();
        // unknown_attr → false；rd=8 ≥ 8 → true
        assert!(eval(&p, &ctx()));
        let p2 = parse_str("missing == 1").unwrap();
        assert!(!eval(&p2, &ctx()));
    }

    #[test]
    fn parse_errors() {
        // 旧 TOML 表形式必须直接被拒（v23 破坏性移除，无兼容层）
        let legacy: toml::Value = toml::from_str(r#"eq = ["a", 1]"#).unwrap();
        assert!(parse(&legacy).is_err());
        assert!(parse_str("a ==").is_err());
        assert!(parse_str("a in []").is_err());
        assert!(parse_str("a in 10..=5").is_err());
        assert!(parse_str("a == \"b\"").is_err());
        assert!(parse_str("unknown_fn(a)").is_err());
        assert!(parse_str("a = 42").is_err());
    }

    #[test]
    fn relocation_model_names_reject_typos_and_share_comparison_and_set_semantics() {
        let context = |attr: &str| match attr {
            "relocation" => Some(forge_compile_model::RelocationModel::Pic as i64),
            "format" => Some(forge_compile_model::object::BinaryFormat::Elf as i64),
            _ => None,
        };
        for text in [
            r#"relocation == "pic""#,
            r#"relocation in ["static", "pic"]"#,
            r#"format == "elf""#,
        ] {
            assert!(eval(&parse_str(text).unwrap(), &context));
        }
        for text in [
            r#"relocation == "poc""#,
            r#"format in ["elf", "elff"]"#,
            r#"rd == "pic""#,
        ] {
            assert!(parse_str(text).is_err(), "{text}");
        }
    }

    #[test]
    fn tls_model_predicates_keep_shared_identity_and_reject_unknown_names() {
        // 目标规则用名称表达加载契约，不能依赖 IR 立即数字段的位置和局部编号。
        for model in [
            forge_ir::TlsModel::GeneralDynamic,
            forge_ir::TlsModel::LocalDynamic,
            forge_ir::TlsModel::InitialExec,
            forge_ir::TlsModel::LocalExec,
        ] {
            let context = |attr: &str| (attr == "tls_model").then_some(i64::from(model.wire_tag()));
            let pred = parse_str(&format!("tls_model == \"{}\"", model.name())).unwrap();
            assert!(eval(&pred, &context));
            assert!(!eval(&pred, &|_| None));
        }
        assert!(parse_str(r#"tls_model == "unknown""#).is_err());
        assert!(parse_str(r#"tls_model == 256"#).is_err());
        assert!(parse_str(r#"tls_model in ["local_exec", "unknown"]"#).is_err());
    }
}

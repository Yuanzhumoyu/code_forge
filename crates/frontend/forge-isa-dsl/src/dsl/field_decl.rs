//! 紧凑字段声明：`名字[:类型][位区间][=默认值]`，位区间的方括号必须成对出现。
//!
//! `opcode[6:0]` 从编码位区间推导无符号位宽；`rd:gpr64[11:7]` 显式保留寄存器类型。
//! 散射字段写成 `imm:i13[12:1->11:8,30:25,7,31]`：箭头左侧是值位区间，
//! 右侧是指令位块，按值的低位到高位排列。`_` 表示匿名字段，仅供允许匿名的消费方使用。

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::model::{Bitfield, BitfieldPiece};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldType {
    U(u32),
    I(u32),
    Named(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDecl {
    pub types: Vec<FieldType>,
    /// 值位区间 `(高位, 低位)`，两端均包含。
    pub value: (u32, u32),
    /// 指令位块，按对应值位从低到高排列。
    pub chunks: Vec<(u32, u32)>,
    pub name: Option<String>,
    pub default: Option<i64>,
}

impl FieldDecl {
    pub fn bits(&self) -> u32 {
        self.value.0 - self.value.1 + 1
    }

    pub fn parse(src: &str) -> Result<Self, String> {
        let s = src.trim();
        let (head, body) = s
            .split_once('[')
            .ok_or_else(|| format!("缺少 `[位区间]`：字段写成 `名字[:类型][位区间]`（`{s}`）"))?;
        let (layout, tail) = body
            .split_once(']')
            .ok_or_else(|| format!("字段位区间的 `[` 没有闭合（`{s}`）"))?;
        let (name, ty) = match head.split_once(':') {
            Some((name, ty)) => (name.trim(), Some(ty.trim())),
            None => (head.trim(), None),
        };
        if !is_ident(name) {
            return Err(format!("非法字段名 `{name}`（`{s}`）"));
        }
        let default = match tail.trim() {
            "" => None,
            tail => {
                let value = tail.strip_prefix('=').ok_or_else(|| {
                    format!("`]` 后只允许 `=默认值`；字段名应写在 `[` 前面（`{s}`）")
                })?;
                Some(parse_value(value)?)
            }
        };
        let (value, chunks) = match layout.split_once("->") {
            None => {
                let word = parse_span(layout)?;
                let width = word.0 - word.1 + 1;
                ((width - 1, 0), vec![word])
            }
            Some((value, words)) => {
                let value = parse_span(value)?;
                let chunks = words
                    .split(',')
                    .map(parse_span)
                    .collect::<Result<Vec<_>, _>>()?;
                (value, chunks)
            }
        };
        let width = chunks.iter().try_fold(0u32, |sum, (hi, lo)| {
            sum.checked_add(hi - lo + 1)
                .ok_or_else(|| format!("字段位宽溢出（`{s}`）"))
        })?;
        let vwidth = value.0 - value.1 + 1;
        if width != vwidth {
            return Err(format!(
                "值位段宽 {vwidth} 位 ≠ 词位块总宽 {width} 位（`{s}`）"
            ));
        }
        for (i, &(hi, lo)) in chunks.iter().enumerate() {
            if chunks[..i].iter().any(|&(h, l)| lo <= h && l <= hi) {
                return Err(format!("词位块重叠（`{s}`）"));
            }
        }
        let types = match ty {
            None => vec![FieldType::U(width)],
            Some(ty) => ty
                .split('|')
                .map(|ty| parse_type(ty.trim()))
                .collect::<Result<Vec<_>, _>>()?,
        };
        if types
            .iter()
            .enumerate()
            .any(|(i, ty)| types[..i].contains(ty))
        {
            return Err(format!("类型联合包含重复分支（`{s}`）"));
        }
        Ok(Self {
            types,
            value,
            chunks,
            name: (name != "_").then(|| name.to_string()),
            default,
        })
    }

    /// 降级成内部 [`Bitfield`]：值位段无前导空缺且只有一块 → `offset/width`；
    /// 否则 → `pieces`（`shift` = 值偏移，`offset`/`width` = 词位置）。
    pub fn to_bitfield(&self) -> Bitfield {
        if self.chunks.len() == 1 && self.value.1 == 0 {
            let (hi, lo) = self.chunks[0];
            return Bitfield {
                offset: Some(lo),
                width: Some(hi - lo + 1),
                pieces: None,
            };
        }
        let mut shift = self.value.1;
        let mut pieces = Vec::new();
        for (hi, lo) in &self.chunks {
            let width = hi - lo + 1;
            pieces.push(BitfieldPiece {
                offset: *lo,
                width,
                shift,
            });
            shift += width;
        }
        Bitfield {
            offset: None,
            width: None,
            pieces: Some(pieces),
        }
    }
}

impl fmt::Display for FieldDecl {
    /// 规范化重建（`parse` 的逆）：用于 serde 输出与诊断回显。
    /// 连续形态（值位段恰为 `[宽度-1:0]`）不写 `->`。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ty = self
            .types
            .iter()
            .map(|t| match t {
                FieldType::U(n) => format!("u{n}"),
                FieldType::I(n) => format!("i{n}"),
                FieldType::Named(n) => n.clone(),
            })
            .collect::<Vec<_>>()
            .join("|");
        let span = |(hi, lo): (u32, u32)| {
            if hi == lo {
                format!("{hi}")
            } else {
                format!("{hi}:{lo}")
            }
        };
        write!(f, "{}", self.name.as_deref().unwrap_or("_"))?;
        if self.types != [FieldType::U(self.bits())] {
            write!(f, ":{ty}")?;
        }
        write!(f, "[")?;
        let plain = self.chunks.len() == 1
            && self.value.1 == 0
            && self.value.0 == self.chunks[0].0 - self.chunks[0].1;
        if plain {
            write!(f, "{}", span(self.chunks[0]))?;
        } else {
            let words = self
                .chunks
                .iter()
                .map(|c| span(*c))
                .collect::<Vec<_>>()
                .join(",");
            write!(f, "{}->{words}", span(self.value))?;
        }
        write!(f, "]")?;
        if let Some(v) = self.default {
            write!(f, "={v}")?;
        }
        Ok(())
    }
}

impl Serialize for FieldDecl {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for FieldDecl {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        FieldDecl::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// 解析一个位区间：`hi:lo` 或单 bit `n`（`hi == lo`）。要求 `hi >= lo`。
fn parse_span(s: &str) -> Result<(u32, u32), String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("空的位区间".into());
    }
    let (hi, lo) = match s.split_once(':') {
        None => {
            let n = parse_u32(s)?;
            (n, n)
        }
        Some((h, l)) => (parse_u32(h.trim())?, parse_u32(l.trim())?),
    };
    if hi == u32::MAX {
        return Err(format!("位序号 `{s}` 过大"));
    }
    if hi < lo {
        return Err(format!("位区间 `{s}` 的高位小于低位"));
    }
    Ok((hi, lo))
}

/// 解析字段类型：`u<N>` / `i<N>` / 名字。
fn parse_type(s: &str) -> Result<FieldType, String> {
    if !is_ident(s) {
        return Err(format!("非法字段类型 `{s}`"));
    }
    for (prefix, ctor) in [("u", 0u8), ("i", 1u8)] {
        if let Some(rest) = s.strip_prefix(prefix) {
            if let Ok(n) = rest.parse::<u32>() {
                if n == 0 {
                    return Err(format!("类型 `{s}` 的位宽必须是正整数"));
                }
                return Ok(if ctor == 0 {
                    FieldType::U(n)
                } else {
                    FieldType::I(n)
                });
            }
            // `imm12` 这类以 u/i 开头的名字不是类型关键字（要求整串是 `u<数字>`）。
            if rest.is_empty() {
                return Err(format!("类型 `{s}` 缺少位宽"));
            }
            if rest.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("类型 `{s}` 的位宽溢出"));
            }
        }
    }
    Ok(FieldType::Named(s.to_string()))
}

fn parse_u32(s: &str) -> Result<u32, String> {
    let t = s.trim();
    let v = if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u32::from_str_radix(h, 16)
    } else if let Some(b) = t.strip_prefix("0b").or_else(|| t.strip_prefix("0B")) {
        u32::from_str_radix(b, 2)
    } else {
        t.parse::<u32>()
    };
    v.map_err(|e| format!("`{t}` 不是合法位序号/位宽：{e}"))
}

/// 解析 `= 值`：十进制（可带负号）/ `0x` / `0b`。
fn parse_value(s: &str) -> Result<i64, String> {
    let text = s.trim();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, text),
    };
    let (radix, digits) = if let Some(digits) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        (16, digits)
    } else if let Some(digits) = digits
        .strip_prefix("0b")
        .or_else(|| digits.strip_prefix("0B"))
    {
        (2, digits)
    } else {
        (10, digits)
    };
    let error = || format!("`{text}` 不是合法默认值");
    let magnitude = u64::from_str_radix(digits, radix).map_err(|_| error())?;
    let value = if negative {
        -(i128::from(magnitude))
    } else {
        i128::from(magnitude)
    };
    i64::try_from(value).map_err(|_| error())
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// 把一个 form/指令的 `fields` 声明列表降级成**内部位域表**（§4.0 的 ①）。
///
/// 名字必填（匿名槽无法被 `match`/`ops` 引用）；重名报错。
pub fn lower_bitfields(decls: &[FieldDecl]) -> Result<BTreeMap<String, Bitfield>, String> {
    let mut out = BTreeMap::new();
    for (i, d) in decls.iter().enumerate() {
        let name = d
            .name
            .clone()
            .ok_or_else(|| format!("fields[{i}]：form/指令字段需要名字，不能使用匿名字段 `_`"))?;
        if out.insert(name.clone(), d.to_bitfield()).is_some() {
            return Err(format!("fields[{i}]：字段名 `{name}` 重复"));
        }
    }
    Ok(out)
}

/// 把操作数名绑定到字段名（§4.0 的 ②）。**规则（口径 A，2026-10-08 定）**：
///
/// 1. `bind` 里显式写了 → 用它（写错字段名报错，**不**回退）；
/// 2. 否则**同名**即绑定；
/// 3. 否则**位置回退**：按 form 里字段的**声明序**取第 i 个（跳过主 opcode 字段
///    `opcode_field`——**它的名字是数据**，arm64 就有 `op8`/`mtop`/`word` 等 10 种，
///    硬编码 `"opcode"` 会让候选列表整体错位）。
///    这是 v18 `operand_fields` 的口径——发行谱里操作数名（`dst`/`src`）与位域名
///    （`rd`/`rs1`）本来就不同，迁移时无需给每条指令补 `bind`。
///
/// 返回按 `ops` 序排列的字段名列表（= 内部 `operand_fields`）。
///
/// **口径 A 可反推**（报告层 `report.rs` 就用这条反推显示"绑定来源"，无需第二套规则）：
/// 结果里 `bind` 有 ⇒ 显式；否则字段名 == 操作数名 ⇒ 同名（正推时同名分支必然先命中）；
/// 否则 ⇒ 位置回退。
pub fn bind_operands(
    decls: &[FieldDecl],
    ops_names: &[String],
    bind: &BTreeMap<String, String>,
    opcode_field: Option<&str>,
) -> Result<Vec<String>, String> {
    let names: Vec<&str> = decls.iter().filter_map(|d| d.name.as_deref()).collect();
    // 位置回退的候选 = 除主 opcode 外的字段，按声明序（= v18 `operand_fields` 的序）。
    let slots: Vec<&str> = names
        .iter()
        .copied()
        .filter(|n| Some(*n) != opcode_field)
        .collect();
    let mut out: Vec<String> = Vec::new();
    for (i, op) in ops_names.iter().enumerate() {
        let field = match bind.get(op) {
            Some(f) => {
                let f = f.as_str();
                if !names.contains(&f) {
                    return Err(format!(
                        "操作数 `{op}` 的 bind 指向字段 `{f}`，但它未在本 form 的 fields 里声明（已声明：{}）",
                        names.join(", ")
                    ));
                }
                f
            }
            None if names.contains(&op.as_str()) => op.as_str(),
            None => match slots.get(i) {
                Some(f) => f,
                None => {
                    return Err(format!(
                        "操作数 `{op}` 既没有同名字段、也没有第 {} 个可绑定字段（已声明：{}）",
                        i + 1,
                        names.join(", ")
                    ));
                }
            },
        };
        out.push(field.to_string());
    }
    Ok(out)
}

/// v21 W2 **接线 + W2.5 form 局部命名空间**：把 `fields` 声明展开进内部表示
/// （`conventions.bitfields` + `EncKeys.opcode_field` + 逐指令 `operand_fields`）。
///
/// **编码器/解码器/生成物一行不改**：下游一律"按名字查 `m.conventions.bitfields`"，
/// 所以命名空间问题在这里解决即可。
///
/// **W2.5（v18 与 v21 的真正分歧）**：v18 的位域表是**全局**命名空间，v21 的字段是
/// **form 局部**的——arm64 有多个 form 各要一个主 opcode 字段（区间还不同）。做法：
/// 同一个名字在不同 form 里区间不同 ⇒ 这些 form 的条目改**限定名** `<form>.<名字>`，
/// 并同步改写该 form 的 `opcode_field`、每条指令的 `operand_fields` 与 `match` 键。
///
/// **不把字段默认值注入 `inst.fields`**——那会把"未提及的位"变成解码期必须为 0 的约束
/// （收紧解码接受集）；显式常量仍只由 `match` 给出（D-6：未覆盖的位保持 wildcard）。
pub fn lower_field_syntax(m: &mut super::model::IsaModel) -> Result<(), String> {
    // vlen（`prefix_scan`）与定宽 ISA 的派生键不同：`opcode_field`/`operand_fields` 是
    // **定宽**的机制（`validate` 拿 `opcode_field` 判 `is_fixed`，编码器按索引取位域），
    // vlen 上不该出现（v21 W4 的段模型让 vlen 的 form 也可能带字段 ⇒ 必须显式分流）。
    let vlen = m.encoding.kind == super::model::EncodingKind::PrefixScan;
    // ① 每个 form 自己的位域表（先只读，避开对 `m` 的双重借用）。
    let mut own: Vec<(String, BTreeMap<String, Bitfield>)> = Vec::new();
    for form in &m.forms {
        if let Some(decls) = &form.fields {
            let mut bfs = lower_bitfields(decls)?;
            if m.encoding.bit_order == super::model::BitOrder::Msb0
                && let Some(word_bits) = m.encoding.bits
            {
                for bf in bfs.values_mut() {
                    if let (Some(off), Some(w)) = (bf.offset, bf.width) {
                        if off + w > word_bits {
                            return Err(format!(
                                "[form.{}]: msb0 字段位区间 [{}..{}) 超出指令字宽 {word_bits} 位",
                                form.name,
                                off,
                                off + w
                            ));
                        }
                        bf.offset = Some(word_bits - (off + w));
                    }
                    if let Some(ps) = &mut bf.pieces {
                        for p in ps.iter_mut() {
                            if p.offset + p.width > word_bits {
                                return Err(format!(
                                    "[form.{}]: msb0 散布位段 [{}..{}) 超出指令字宽 {word_bits} 位",
                                    form.name,
                                    p.offset,
                                    p.offset + p.width
                                ));
                            }
                            p.offset = word_bits - (p.offset + p.width);
                        }
                    }
                }
            }
            own.push((form.name.clone(), bfs));
        }
    }
    if own.is_empty() {
        return Ok(());
    }
    // ①b 字段位区间不得超出指令字宽（定宽 ISA）：**带 form 名**报错，诊断才能锚到行
    //（validate 侧那条路径没有 form 上下文，只能落到第 1 行）。
    // 只对**定宽** ISA 判：`mixed` 的每条指令字宽可不同，用缺省字宽判会误伤。
    if m.encoding.kind == super::model::EncodingKind::Fixed
        && let Some(bits) = m.encoding.bits
    {
        for (form, bf) in &own {
            for (n, v) in bf {
                let hi = match (&v.offset, &v.width, &v.pieces) {
                    (Some(o), Some(w), None) => *o + *w,
                    (_, _, Some(ps)) => ps.iter().map(|p| p.offset + p.width).max().unwrap_or(0),
                    _ => 0,
                };
                if hi > bits {
                    return Err(format!(
                        "[form.{form}]: 字段 `{n}` 最高位 {} 超出指令字宽 {bits} 位（[encoding]）",
                        hi - 1
                    ));
                }
            }
        }
    }
    // ② 冲突判定（**首次声明保原名**）：同一个名字被多个 form 声明且区间不同时，
    //    **首个**声明（含被槽引用的名字，如 arm64 `b5`/`b40`）保留原名，
    //    后续不同区间的 form 用限定名 `<form>.<名字>`。
    //    这样槽 / `encode` 这类**非 form 上下文**的引用仍然解析得到。
    let mut first: BTreeMap<String, Bitfield> = BTreeMap::new();
    for (_, bf) in &own {
        for (n, v) in bf {
            first.entry(n.clone()).or_insert_with(|| v.clone());
        }
    }
    let qual = |form: &str, n: &str, v: &Bitfield| {
        if first.get(n) == Some(v) {
            n.to_string()
        } else {
            format!("{form}.{n}")
        }
    };
    // ③ 写全局表（无冲突用原名、冲突用限定名）。
    for (form, bf) in &own {
        for (n, v) in bf {
            let key = qual(form, n, v);
            if let Some(old) = m.conventions.bitfields.get(&key)
                && old != v
            {
                return Err(format!(
                    "字段 `{key}` 在多个 form 里声明不一致（同一名字只能有一套位区间）"
                ));
            }
            m.conventions.bitfields.insert(key, v.clone());
        }
    }
    // ④a 逐 form：确定主 opcode 字段（迁移已把它的名字统一成 `opcode`）。
    let own_map: BTreeMap<String, BTreeMap<String, Bitfield>> = own.into_iter().collect();
    let mut form_info: Vec<(String, Vec<String>, Option<String>)> = Vec::new();
    for form in &mut m.forms {
        let Some(names) = own_map.get(&form.name) else {
            continue;
        };
        let fname = form.name.clone();
        let names_here: Vec<String> = names.keys().cloned().collect();
        let opname = names_here.iter().find(|n| n.as_str() == "opcode").cloned();
        // **只有定宽 ISA 才写 `opcode_field`**：`validate`（`is_fixed`）与编码器都拿
        // "`opcode_field` 是否在"当"这是定宽 ISA"的判据。vlen（`prefix_scan`）的 form
        // 现在也可能有字段（v21 W4 的段模型），写了会把它们带进定宽分支。
        if !vlen {
            form.keys.opcode_field = opname.as_ref().map(|n| qual(&fname, n, &names[n]));
        }
        form_info.push((fname, names_here, opname));
    }
    // ④b 逐指令：`match` 键改名 + `ops`/`bind` → `operand_fields`（口径 A）。
    let decls_of: BTreeMap<String, Vec<FieldDecl>> = m
        .forms
        .iter()
        .filter_map(|f| f.fields.clone().map(|d| (f.name.clone(), d)))
        .collect();
    // v21 W4.3：**变长 ISA 的显式字段绑定**也要落地——`{dst:gpr:out@reg}, {src:gpr@rm}`
    // 说的是"哪个操作数进 ModRM 的 reg/rm 字段"（定宽 ISA 走 `operand_fields`）。
    for inst in &mut m.instructions {
        let Some(fname) = inst.form.clone() else {
            continue;
        };
        let Some((_, _names_here, opname)) = form_info.iter().find(|(f, _, _)| *f == fname) else {
            continue;
        };
        if let Some(fs) = &mut inst.fields {
            *fs = fs
                .iter()
                .map(|(k, v)| {
                    let nk = if let Some(v) = own_map[&fname].get(k) {
                        qual(&fname, k, v)
                    } else {
                        k.clone()
                    };
                    (nk, *v)
                })
                .collect();
        }
        let ops: Vec<String> = inst
            .ops
            .clone()
            .unwrap_or_default()
            .iter()
            .filter(|entry| {
                let slot = entry.split(':').nth(1).unwrap_or("");
                !m.operand_slots
                    .iter()
                    .any(|s| s.name == slot && s.is_marker())
            })
            .map(|e| e.split(':').next().unwrap_or("").trim().to_string())
            .collect();
        if ops.is_empty() {
            continue;
        }
        let decls = decls_of.get(&fname).cloned().unwrap_or_default();
        let bind = inst.bind.clone().unwrap_or_default();
        if inst.ops.as_ref().is_some_and(|entries| {
            entries.iter().any(|entry| {
                let mut pieces = entry.split(':');
                let name = pieces.next().unwrap_or("");
                let slot = pieces.next().unwrap_or("");
                bind.contains_key(name)
                    && m.operand_slots
                        .iter()
                        .any(|s| s.name == slot && s.is_marker())
            })
        }) {
            return Err(format!("[inst.{}]: marker has no field binding", inst.name));
        }
        // **vlen 不走定宽的位置绑定**：`bind_operands` 要求"每个操作数都能找到一个字段"
        // （定宽 ISA 的位域编码确实如此），但 vlen 的段字段是**各段自己的字节布局**
        // （`opcode`/`mod`/`reg`/`rm`），操作数与它们的对应由 `modrm` 的 reg/rm 与
        // `match`（常量）决定 ⇒ 在这里硬跑位置绑定会报"操作数 src3 找不到字段"。
        if !vlen {
            let of = bind_operands(&decls, &ops, &bind, opname.as_deref())
                .map_err(|e| format!("[inst.{}]: {e}", inst.name))?
                .into_iter()
                .map(|n| {
                    if let Some(v) = own_map[&fname].get(&n) {
                        qual(&fname, &n, v)
                    } else {
                        n
                    }
                })
                .collect();
            inst.enc.operand_fields = Some(of);
        }
        if vlen && !bind.is_empty() {
            // `reg` 的值是操作数名 ⇒ `ModrmReg::Op`；`rm` 的值是操作数名（`[名]` = 内存形式）。
            // **扩展码（`/4`）不在 `bind` 的表达面内**：它是整数，仍写 `modrm = { reg = 4 }`。
            let reg = bind
                .get("reg")
                .map(|n| super::model::ModrmReg::Op(n.clone()));
            let rm = bind.get("rm").cloned();
            if reg.is_some() || rm.is_some() {
                let base = inst.enc.modrm.clone().unwrap_or(super::model::ModrmMap {
                    reg: None,
                    rm: None,
                });
                inst.enc.modrm = Some(super::model::ModrmMap {
                    reg: reg.or(base.reg),
                    rm: rm.or(base.rm),
                });
            }
        }
    }
    Ok(())
}

/// W2 迁移算法（执行清单 §4.2）：把一个 form 的既有声明折叠成 v21 的 `fields` 列表。
///
/// - `opcode_field`：既有 `[form.<名>].opcode_field`（`Some` ⇒ 定宽 ISA，本机制适用）
/// - `operand_fields`：既有位置绑定（第 i 个操作数 → 第 i 个位域名）
/// - `const_names`：用该 form 的指令在 `match` 里出现的**位域名**（首次出现序）
/// - `bitfields`：既有 `[conventions.bitfields]`
///
/// 输出顺序 = `opcode` → `operand_fields`（去重）→ 常量字段；类型统一写 `u<字段宽>`
/// （旧模型没有类型信息，`u` 是诚实的默认；语义类型由后续 W2b 的槽绑定校验补）。
pub fn form_field_decls(
    opcode_field: Option<&str>,
    operand_fields: &[String],
    const_names: &[String],
    bitfields: &BTreeMap<String, Bitfield>,
) -> Result<Vec<FieldDecl>, String> {
    let mut names: Vec<String> = Vec::new();
    let add = |n: &str, names: &mut Vec<String>| {
        if !names.iter().any(|x| x == n) {
            names.push(n.to_string());
        }
    };
    if let Some(o) = opcode_field {
        add(o, &mut names);
    }
    for n in operand_fields {
        add(n, &mut names);
    }
    for n in const_names {
        // 只收**位域名**：vlen ISA 的 `match` 里还有编码键（prefix/w/vex_map…），
        // 那些不属于本机制。
        if bitfields.contains_key(n) {
            add(n, &mut names);
        }
    }
    let mut out = Vec::new();
    for n in &names {
        let bf = bitfields
            .get(n)
            .ok_or_else(|| format!("字段 `{n}` 未在 [conventions.bitfields] 里声明"))?;
        let mut d = bitfield_to_decl(n, bf)?;
        // 主 opcode 字段**统一叫 `opcode`**：v18 的 `opcode_field` 名是 ISA 私有的
        // （arm64 有 `op8`/`op9`/`mtop`/`word`/`vec_a`/`cbop`/`op6`/`op7`/`b16`/`adr_fix`
        // 十种），而实测这些名字**从不**出现在 `match` 里，所以改名不牵动其它引用。
        // 内部同名不同区间由 `lower_field_syntax` 按 form 限定（W2.5）。
        if Some(n.as_str()) == opcode_field {
            d.name = Some("opcode".to_string());
        }
        out.push(d);
    }
    Ok(out)
}

/// 既有 [`Bitfield`] → 声明：`offset/width` 走连续形态；`pieces` 按 `shift` 排序
/// （值低位 → 高位）走 `->` 散射形态。
pub fn bitfield_to_decl(name: &str, bf: &Bitfield) -> Result<FieldDecl, String> {
    match (&bf.offset, &bf.width, &bf.pieces) {
        (Some(off), Some(w), None) => {
            if *w == 0 {
                return Err(format!("字段 `{name}` 的 width 为 0"));
            }
            Ok(FieldDecl {
                types: vec![FieldType::U(*w)],
                value: (w - 1, 0),
                chunks: vec![(off + w - 1, *off)],
                name: Some(name.to_string()),
                default: None,
            })
        }
        (None, None, Some(ps)) => {
            if ps.is_empty() {
                return Err(format!("字段 `{name}` 的 pieces 为空"));
            }
            let mut ps = ps.clone();
            ps.sort_by_key(|p| p.shift);
            let total: u32 = ps.iter().map(|p| p.width).sum();
            let lo = ps[0].shift;
            Ok(FieldDecl {
                types: vec![FieldType::U(total)],
                value: (lo + total - 1, lo),
                chunks: ps
                    .iter()
                    .map(|p| (p.offset + p.width - 1, p.offset))
                    .collect(),
                name: Some(name.to_string()),
                default: None,
            })
        }
        _ => Err(format!(
            "字段 `{name}` 的声明形态不合法（`offset`+`width` 与 `pieces` 二选一）"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 位域的**规范形式**：`(词偏移, 宽度, 值偏移)` 列表，按值偏移排序。
    /// `offset/width` 等价于"单段、shift 0"的 `pieces`。
    fn canon(b: &Bitfield) -> Vec<(u32, u32, u32)> {
        match (&b.offset, &b.width, &b.pieces) {
            (Some(o), Some(w), None) => vec![(*o, *w, 0)],
            (None, None, Some(ps)) => {
                let mut v: Vec<(u32, u32, u32)> =
                    ps.iter().map(|p| (p.offset, p.width, p.shift)).collect();
                v.sort_by_key(|x| x.2);
                v
            }
            _ => panic!("非法位域声明"),
        }
    }

    fn bf(offset: Option<u32>, width: Option<u32>) -> Bitfield {
        Bitfield {
            offset,
            width,
            pieces: None,
        }
    }

    #[test]
    fn parse_contiguous_with_name_and_default() {
        let d = FieldDecl::parse("opcode[6:0]=0x33").unwrap();
        assert_eq!(d.types, vec![FieldType::U(7)]);
        assert_eq!(d.value, (6, 0));
        assert_eq!(d.chunks, vec![(6, 0)]);
        assert_eq!(d.name.as_deref(), Some("opcode"));
        assert_eq!(d.default, Some(0x33));
        assert_eq!(d.to_bitfield(), bf(Some(0), Some(7)));
    }

    #[test]
    fn parse_union_type_and_no_default() {
        let d = FieldDecl::parse("rd:gpr64|gpr32[11:7]").unwrap();
        assert_eq!(
            d.types,
            vec![
                FieldType::Named("gpr64".into()),
                FieldType::Named("gpr32".into())
            ]
        );
        assert_eq!(d.name.as_deref(), Some("rd"));
        assert_eq!(d.default, None);
        assert_eq!(d.to_bitfield(), bf(Some(7), Some(5)));
    }

    #[test]
    fn parse_negative_and_binary_default() {
        assert_eq!(FieldDecl::parse("x:i8[7:0]=-8").unwrap().default, Some(-8));
        assert_eq!(FieldDecl::parse("one21[21]=0b1").unwrap().default, Some(1));
    }

    #[test]
    fn parse_anonymous_constant_slot() {
        let d = FieldDecl::parse("_[21]=0").unwrap();
        assert_eq!(d.name, None);
        assert_eq!(d.default, Some(0));
    }

    /// **与既有 `pieces` 的逐段等价**（`isa/riscv64.toml` 的 `imm_b`）。
    ///
    /// 既有：`pieces = [{31,1,shift12},{25,6,shift5},{8,4,shift1},{7,1,shift11}]`
    /// 新语法：值位段 [12:1]（bit 0 不参与），词位块按值低位→高位列出。
    #[test]
    fn scatter_matches_riscv_imm_b_pieces() {
        let d = FieldDecl::parse("imm_b:i13[12:1->11:8,30:25,7,31]").unwrap();
        assert_eq!(d.bits(), 12);
        let got = d.to_bitfield();
        let pieces = got.pieces.expect("散射");
        // 按"值低位 → 高位"：shift 1 → word [11:8]（4 位）；shift 5 → [30:25]（6 位）；
        // shift 11 → [7]；shift 12 → [31]。
        let want: Vec<(u32, u32, u32)> = vec![(8, 4, 1), (25, 6, 5), (7, 1, 11), (31, 1, 12)];
        let got3: Vec<(u32, u32, u32)> = pieces
            .iter()
            .map(|p| (p.offset, p.width, p.shift))
            .collect();
        let mut want_sorted = want.clone();
        let mut got_sorted = got3.clone();
        want_sorted.sort();
        got_sorted.sort();
        assert_eq!(got_sorted, want_sorted, "imm_b 散射逐段等价");
    }

    /// J 型（`imm_j`：shift {1,11,12,20}）同样逐段等价。
    #[test]
    fn scatter_matches_riscv_imm_j_pieces() {
        let d = FieldDecl::parse("imm_j:i21[20:1->30:21,20,19:12,31]").unwrap();
        let got = d.to_bitfield();
        let pieces = got.pieces.expect("散射");
        let mut got3: Vec<(u32, u32, u32)> = pieces
            .iter()
            .map(|p| (p.offset, p.width, p.shift))
            .collect();
        let mut want: Vec<(u32, u32, u32)> =
            vec![(31, 1, 20), (21, 10, 1), (20, 1, 11), (12, 8, 12)];
        got3.sort();
        want.sort();
        assert_eq!(got3, want, "imm_j 散射逐段等价");
    }

    #[test]
    fn rejects_width_mismatch_and_bad_range() {
        assert!(FieldDecl::parse("_[11:7->3:0]").unwrap_err().contains("≠"));
        assert!(
            FieldDecl::parse("_:u5[7:11]")
                .unwrap_err()
                .contains("高位小于低位")
        );
        assert!(FieldDecl::parse("u5").unwrap_err().contains("缺少"));
        assert!(
            FieldDecl::parse("_:u0[3:0]")
                .unwrap_err()
                .contains("正整数")
        );
    }

    /// 连续形态的值位段**归一化**：`[11:7]` 是 5 位值（shift 0），不是 shift 7。
    #[test]
    fn contiguous_span_is_normalised() {
        let d = FieldDecl::parse("rd:gpr64[11:7]").unwrap();
        assert_eq!(d.value, (4, 0), "值位段 = [宽度-1 : 0]");
        assert_eq!(d.bits(), 5);
        // 单块但**有前导空缺**（值 bit 0 不参与）⇒ 必须走 pieces。
        let gap = FieldDecl::parse("off:i12[12:1->11:0]").unwrap();
        let p = gap.to_bitfield().pieces.expect("有前导空缺 ⇒ pieces");
        assert_eq!((p[0].offset, p[0].width, p[0].shift), (0, 12, 1));
    }

    /// 规范化重建：`Display` 是**规范形式**（默认值写十进制），`parse∘Display` 稳定。
    #[test]
    fn display_round_trips() {
        for (src, canonical) in [
            ("opcode[6:0]=0x33", "opcode[6:0]=51"),
            ("rd:gpr64|gpr32[11:7]", "rd:gpr64|gpr32[11:7]"),
            (
                "imm_b:i13[12:1->11:8,30:25,7,31]",
                "imm_b:i13[12:1->11:8,30:25,7,31]",
            ),
            ("_[21]", "_[21]"),
        ] {
            let d = FieldDecl::parse(src).unwrap();
            assert_eq!(d.to_string(), canonical, "规范形式");
            let again = FieldDecl::parse(&d.to_string()).unwrap();
            assert_eq!(again, d, "parse∘Display 是恒等");
            assert_eq!(again.to_string(), canonical, "Display 幂等");
        }
    }

    #[test]
    fn inferred_width_is_canonical_and_layout_is_preserved() {
        let explicit = FieldDecl::parse(" opcode : u7[6 : 0] ").unwrap();
        assert_eq!(explicit.to_string(), "opcode[6:0]");
        assert_eq!(explicit, FieldDecl::parse("opcode[6:0]").unwrap());
        let scatter = FieldDecl::parse("imm[12:1->11:8,30:25,7,31]").unwrap();
        assert_eq!(scatter.types, [FieldType::U(12)]);
        assert_eq!(scatter.value, (12, 1));
        assert_eq!(FieldDecl::parse(&scatter.to_string()).unwrap(), scatter);
    }

    #[test]
    fn malformed_fields_fail_without_panicking() {
        for text in [
            "u7[6:0]:opcode",
            "opcode@6:0",
            "[6:0]",
            "a[6:0",
            "a[6:0]]",
            "a[[6:0]]",
            "a[6:0]extra",
            "a b[6:0]",
            "a:[6:0]",
            "a:u7|u7[6:0]",
            "a[4294967295:0]",
            "a:u4294967296[6:0]",
            "a[7:0->3:0,3:0]",
            "a[7:0->3:0,]",
            "a[7:0]=--1",
            "a[7:0]=9223372036854775808",
            "a[7:0]=-9223372036854775809",
        ] {
            assert!(FieldDecl::parse(text).is_err(), "应拒绝非法字段：{text}");
        }
        for text in [
            "a:i64[63:0]=-9223372036854775808",
            "a:i64[63:0]=-0x8000000000000000",
        ] {
            assert_eq!(FieldDecl::parse(text).unwrap().default, Some(i64::MIN));
        }
    }

    /// **打印器**（W2 迁移用）：对每个定宽 form 打印 v21 的 `fields` 文本，
    /// 并打印"位置回退对不上"的指令（= 需要显式 `bind` 的清单）。
    #[ignore = "迁移期证据/工具：谱已迁移到 fields（证据见 a8c7e6e 与本片提交）"]
    #[test]
    fn print_migrated_form_fields() {
        for (label, src) in [
            (
                "isa/riscv64.toml",
                crate::dsl::test_spec_source("riscv64.toml").as_str(),
            ),
            (
                "isa/arm64.toml",
                include_str!("../../../../../isa/arm64.toml"),
            ),
            (
                "crates/backend/forge-codegen/tests/isa/demo.toml",
                include_str!("../../../../../crates/backend/forge-codegen/tests/isa/demo.toml"),
            ),
            (
                "crates/backend/forge-codegen/tests/isa/demo8.toml",
                include_str!("../../../../../crates/backend/forge-codegen/tests/isa/demo8.toml"),
            ),
            (
                "crates/backend/forge-codegen/tests/isa/demo_inst8.toml",
                include_str!(
                    "../../../../../crates/backend/forge-codegen/tests/isa/demo_inst8.toml"
                ),
            ),
            (
                "crates/backend/forge-codegen/tests/isa/demo_inst12.toml",
                include_str!(
                    "../../../../../crates/backend/forge-codegen/tests/isa/demo_inst12.toml"
                ),
            ),
            (
                "crates/backend/forge-codegen/tests/isa/demo_inst100.toml",
                include_str!(
                    "../../../../../crates/backend/forge-codegen/tests/isa/demo_inst100.toml"
                ),
            ),
            (
                "crates/backend/forge-codegen/tests/isa/demo_mixed16_32.toml",
                include_str!(
                    "../../../../../crates/backend/forge-codegen/tests/isa/demo_mixed16_32.toml"
                ),
            ),
            (
                "examples/isa-host-demo/isa/toy16.toml",
                include_str!("../../../../../examples/isa-host-demo/isa/toy16.toml"),
            ),
        ] {
            let m = match crate::dsl::parse_and_validate(src) {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("##### {label} SKIP: {e}");
                    continue;
                }
            };
            let bf = &m.conventions.bitfields;
            eprintln!("##### {label}");
            for form in &m.forms {
                let Some(op) = form.keys.opcode_field.as_deref() else {
                    continue;
                };
                let opf = form.keys.operand_fields.clone().unwrap_or_default();
                let insts: Vec<&crate::dsl::model::Instruction> = m
                    .instructions
                    .iter()
                    .filter(|i| i.form.as_deref() == Some(form.name.as_str()))
                    .collect();
                let mut consts: Vec<String> = Vec::new();
                for i in &insts {
                    if let Some(fs) = &i.fields {
                        for k in fs.keys() {
                            if !consts.iter().any(|x| x == k) {
                                consts.push(k.clone());
                            }
                        }
                    }
                }
                let decls = form_field_decls(Some(op), &opf, &consts, bf).unwrap();
                eprintln!("@@@FORM {} {}", form.name, decls.len());
                for d in &decls {
                    eprintln!("@@@D {}", d);
                }
                for i in &insts {
                    let ops_names: Vec<String> = i
                        .ops
                        .as_deref()
                        .unwrap_or(&[])
                        .iter()
                        .map(|e| e.split(':').next().unwrap_or("").trim().to_string())
                        .collect();
                    if ops_names.is_empty() || ops_names.len() > opf.len() {
                        continue;
                    }
                    let want = opf[..ops_names.len()].to_vec();
                    let got = bind_operands(&decls, &ops_names, &BTreeMap::new(), Some("opcode"))
                        .unwrap_or_default();
                    if got != want {
                        eprintln!(
                            "@@@BIND {} @@{} @@{}",
                            i.name,
                            ops_names.join(","),
                            want.join(",")
                        );
                    }
                }
            }
        }
    }

    /// **迁移算法在三份发行谱上的等价性证明**（W2.2b 的前置证据）。
    ///
    /// 对每个**定宽** form：把它折叠成 `fields` 声明、再降级回位域表，必须与既有
    /// `[conventions.bitfields]` **逐字段相等**；每条指令的 `operand_fields` 也必须能被
    /// "同名绑定 + `bind`" 还原。TOML 的实际改写由本算法产出的文本驱动 ⇒ 不可能偏离。
    #[ignore = "迁移期证据/工具：谱已迁移到 fields（证据见 a8c7e6e 与本片提交）"]
    #[test]
    fn migration_algorithm_is_equivalent_on_shipped_specs() {
        // 第三项 = 该谱是否应当有可校验的定宽 form（x86 是变长谱，全部 form 都没有
        // `opcode_field`，本机制不适用——它跟着 `match` 改名走，字段语法留给 W4 的 stream）。
        for (label, src, expect_fixed) in [
            ("x86", include_str!("../../../../../isa/x86.toml"), false),
            (
                "riscv64",
                crate::dsl::test_spec_source("riscv64.toml").as_str(),
                true,
            ),
            ("arm64", include_str!("../../../../../isa/arm64.toml"), true),
        ] {
            let m = crate::dsl::parse_and_validate(src)
                .unwrap_or_else(|e| panic!("{label} 解析失败：{e}"));
            let bf = &m.conventions.bitfields;
            let (mut nf, mut ni) = (0usize, 0usize);
            let mut nbind = 0usize;
            for form in &m.forms {
                let Some(opcode_field) = form.keys.opcode_field.as_deref() else {
                    continue; // 变长 form（x86）不走本机制
                };
                let opf = form.keys.operand_fields.clone().unwrap_or_default();
                let insts: Vec<&crate::dsl::model::Instruction> = m
                    .instructions
                    .iter()
                    .filter(|i| i.form.as_deref() == Some(form.name.as_str()))
                    .collect();
                let mut consts: Vec<String> = Vec::new();
                for i in &insts {
                    if let Some(fs) = &i.fields {
                        for k in fs.keys() {
                            if !consts.iter().any(|x| x == k) {
                                consts.push(k.clone());
                            }
                        }
                    }
                }
                let decls = form_field_decls(Some(opcode_field), &opf, &consts, bf)
                    .unwrap_or_else(|e| panic!("{label}/{}: {e}", form.name));
                // ① 降级回位域表：**按语义**逐字段相等（`offset/width` 与"单段 shift=0 的
                // `pieces`"是同一种编码，规范形式统一后比较）。
                let lowered = lower_bitfields(&decls).unwrap();
                for (n, got) in &lowered {
                    let want = bf
                        .get(n)
                        .unwrap_or_else(|| panic!("{label}/{}: 字段 `{n}` 原本不存在", form.name));
                    assert_eq!(
                        canon(got),
                        canon(want),
                        "{label}/{}: 字段 `{n}` 迁移前后不等价",
                        form.name
                    );
                }
                // ② 绑定迁移：**口径 A（名称优先 + 位置回退，零 bind）**必须还原既有
                // `operand_fields`。对不上的 = 位置回退表达不了的"多操作数绑同一字段"
                //（arm64 `["rt","rn","rm","vq","vq","vq"]` 之类）⇒ **这些才需要显式 bind**。
                for i in &insts {
                    let ops_names: Vec<String> = i
                        .ops
                        .as_deref()
                        .unwrap_or(&[])
                        .iter()
                        .map(|e| e.split(':').next().unwrap_or("").trim().to_string())
                        .collect();
                    if ops_names.is_empty() || ops_names.len() > opf.len() {
                        continue;
                    }
                    let want = opf[..ops_names.len()].to_vec();
                    let got = bind_operands(&decls, &ops_names, &BTreeMap::new(), Some("opcode"))
                        .unwrap_or_else(|e| panic!("{label}/{}: {e}", i.name));
                    if got != want {
                        eprintln!(
                            "@@@BIND {label}\t{}\tform={}\tops=[{}]\twant=[{}]\tgot=[{}]",
                            i.name,
                            form.name,
                            ops_names.join(","),
                            want.join(","),
                            got.join(",")
                        );
                        nbind += 1;
                    }
                    ni += 1;
                }
                nf += 1;
            }
            assert!(
                !expect_fixed || nf > 0,
                "{label}: 没有可校验的定宽 form（expected={expect_fixed}）"
            );
            eprintln!("{label}: {nf} forms / {ni} insts 对拍完成，需显式 bind 的指令 {nbind} 条");
        }
    }

    /// **显式 `bind` 清单**（W2 收尾的工作单）：断言"位置回退表达不了"的指令数不超过
    /// 记录的基线，并把清单打印出来。数变了就说明谱或规则动了，需重新对拍。
    #[ignore = "迁移期证据/工具：谱已迁移到 fields（证据见 a8c7e6e 与本片提交）"]
    #[test]
    fn bind_exceptions_are_within_recorded_baseline() {
        // 基线（2026-10-08 实测，见 `--nocapture` 输出的 `@@@BIND` 清单）：
        // riscv64 = 0（口径 A 完全复现 v18）；arm64 = 13，全部是**向量排列族**
        // （VADD/VSUB_ARR/VORR_ARR/VAND_ARR/VEOR_ARR/VBIC_ARR/VORN_ARR/VSMAX_ARR/
        //   VSMIN_ARR/VUMAX_ARR/VUMIN_ARR/VMUL_ARR/VMLA_ARR）——它们的
        // `operand_fields = ["rt","rn","rm","vq","vq","vq"]` 把三个操作数绑到**同一个**
        // 排列字段，位置回退表达不了 ⇒ 迁移时**只给这 13 条**写显式 `bind`。
        const RISCV_MAX: usize = 0;
        const ARM64_MAX: usize = 13;
        for (label, src, max) in [
            (
                "riscv64",
                crate::dsl::test_spec_source("riscv64.toml").as_str(),
                RISCV_MAX,
            ),
            (
                "arm64",
                include_str!("../../../../../isa/arm64.toml"),
                ARM64_MAX,
            ),
        ] {
            let m = crate::dsl::parse_and_validate(src).unwrap();
            let bf = &m.conventions.bitfields;
            let mut n = 0usize;
            for form in &m.forms {
                let Some(op) = form.keys.opcode_field.as_deref() else {
                    continue;
                };
                let opf = form.keys.operand_fields.clone().unwrap_or_default();
                let insts: Vec<&crate::dsl::model::Instruction> = m
                    .instructions
                    .iter()
                    .filter(|i| i.form.as_deref() == Some(form.name.as_str()))
                    .collect();
                let mut consts: Vec<String> = Vec::new();
                for i in &insts {
                    if let Some(fs) = &i.fields {
                        for k in fs.keys() {
                            if !consts.iter().any(|x| x == k) {
                                consts.push(k.clone());
                            }
                        }
                    }
                }
                let decls = form_field_decls(Some(op), &opf, &consts, bf).unwrap();
                for i in &insts {
                    let ops_names: Vec<String> = i
                        .ops
                        .as_deref()
                        .unwrap_or(&[])
                        .iter()
                        .map(|e| e.split(':').next().unwrap_or("").trim().to_string())
                        .collect();
                    if ops_names.is_empty() || ops_names.len() > opf.len() {
                        continue;
                    }
                    let want = opf[..ops_names.len()].to_vec();
                    let got = bind_operands(&decls, &ops_names, &BTreeMap::new(), Some("opcode"))
                        .unwrap();
                    if got != want {
                        eprintln!("@@@BIND {label}\t{}", i.name);
                        n += 1;
                    }
                }
            }
            assert!(n <= max, "{label}: 需显式 bind 的指令 {n} 条 > 基线 {max}");
        }
    }

    /// serde 面就绪（接线到 `Form`/`Instruction` 的前提）：字符串 ⇄ `FieldDecl`。
    #[test]
    fn serde_round_trips_through_toml() {
        #[derive(serde::Deserialize)]
        struct Holder {
            fields: Vec<FieldDecl>,
        }
        let src = r#"
fields = ["opcode[6:0]=0x33", "rd:gpr64[11:7]", "imm_b:i13[12:1->11:8,30:25,7,31]"]
"#;
        let h: Holder = toml::from_str(src).unwrap();
        assert_eq!(h.fields.len(), 3);
        assert_eq!(h.fields[0].name.as_deref(), Some("opcode"));
        assert_eq!(h.fields[2].bits(), 12);
        // 解析失败必须变成 TOML 反序列化错误（接线后即声明期诊断）。
        let bad: Result<Holder, _> = toml::from_str("fields = [\"_:u5[7:11]\"]");
        assert!(bad.is_err());
    }

    /// **位置回退（口径 A）**：发行谱的操作数名（`dst`/`src`）与位域名（`rd`/`rs1`）
    /// 不同，位置回退必须复现 v18 的 `operand_fields`，从而迁移时零 `bind`。
    #[test]
    fn positional_fallback_matches_v18_operand_fields() {
        let decls = vec![
            FieldDecl::parse("opcode[6:0]").unwrap(),
            FieldDecl::parse("rd[11:7]").unwrap(),
            FieldDecl::parse("rs1[19:15]").unwrap(),
            FieldDecl::parse("rs2[24:20]").unwrap(),
            FieldDecl::parse("funct3[14:12]").unwrap(),
        ];
        let ops = vec!["dst".to_string(), "src".to_string(), "src2".to_string()];
        assert_eq!(
            bind_operands(&decls, &ops, &BTreeMap::new(), Some("opcode")).unwrap(),
            vec!["rd", "rs1", "rs2"],
            "opcode 不参与位置回退；其余按声明序 = v18 operand_fields"
        );
        // 操作数多于可绑定字段 ⇒ 报错，不静默截断。
        let many: Vec<String> = (0..5).map(|i| format!("o{i}")).collect();
        assert!(bind_operands(&decls, &many, &BTreeMap::new(), Some("opcode")).is_err());
        // 同名优先于位置：名字对得上就用名字（哪怕位置对不上）。
        let mixed = vec!["funct3".to_string()];
        assert_eq!(
            bind_operands(&decls, &mixed, &BTreeMap::new(), Some("opcode")).unwrap(),
            vec!["funct3"]
        );
    }

    #[test]
    fn bind_by_same_name_and_by_explicit_map() {
        let decls = vec![
            FieldDecl::parse("rd:gpr64[11:7]").unwrap(),
            FieldDecl::parse("funct3[14:12]").unwrap(),
            FieldDecl::parse("rs1[19:15]").unwrap(),
        ];
        let ops = vec!["dst".to_string(), "rs1".to_string()];
        let mut bind = BTreeMap::new();
        bind.insert("dst".to_string(), "rd".to_string());
        let got = bind_operands(&decls, &ops, &bind, Some("opcode")).unwrap();
        assert_eq!(got, vec!["rd".to_string(), "rs1".to_string()]);
        // 绑定到一个不存在的字段 → 报错并列出已声明字段。
        let mut bad = BTreeMap::new();
        bad.insert("dst".to_string(), "nope".to_string());
        let msg = bind_operands(&decls, &ops, &bad, Some("opcode")).unwrap_err();
        assert!(msg.contains("nope") && msg.contains("funct3"), "msg: {msg}");
    }
}

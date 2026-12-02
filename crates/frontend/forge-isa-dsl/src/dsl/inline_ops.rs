//! 在汇编模板中就地声明操作数：`{名字:槽[:角色][@字段][#序号]}`；
//! 同一指令的其它汇编模板可用 `{名字}` 引用已经声明的操作数。
//! 角色缺省为输入；内存槽自动采用内存绑定，寄存器充当地址时用 `@[字段]` 显式标记。
//! 抽取后保留内部操作数顺序与编码模型。

use std::collections::{BTreeMap, BTreeSet};

use super::model::{AsmList, EncodingKind, Instruction, IsaModel, OperandKind, OperandRole};

#[derive(Debug, Clone, PartialEq)]
enum Ph {
    Decl {
        name: String,
        slot: String,
        role: OperandRole,
        field: Option<String>,
        mem: bool,
        idx: Option<u32>,
    },
    Ref(String),
}

fn parse_role(s: &str) -> Option<OperandRole> {
    match s.trim() {
        "in" => Some(OperandRole::In),
        "out" => Some(OperandRole::Out),
        "inout" => Some(OperandRole::InOut),
        _ => None,
    }
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

fn parse_decl(inner: &str, ctx: &str) -> Result<Ph, String> {
    let invalid = || {
        format!(
            "{ctx}: 非法声明 '{{{inner}}}'；写成 `{{名字:槽[:角色][@字段][#序号]}}`，角色取 in/out/inout"
        )
    };
    let (body, idx) = match inner.split_once('#') {
        Some((body, index)) => {
            let index = index.trim();
            if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            (
                body.trim(),
                Some(index.parse::<u32>().map_err(|_| invalid())?),
            )
        }
        None => (inner, None),
    };
    let (body, field, mem) = match body.split_once('@') {
        Some((body, field)) => {
            let field = field.trim();
            let (field, mem) = if let Some(field) = field.strip_prefix('[') {
                (field.strip_suffix(']').ok_or_else(invalid)?.trim(), true)
            } else {
                (field, false)
            };
            if !is_ident(field) {
                return Err(invalid());
            }
            (body.trim(), Some(field.to_string()), mem)
        }
        None => (body, None, false),
    };
    let mut parts = body.split(':').map(str::trim);
    let name = parts.next().ok_or_else(invalid)?;
    let slot = parts.next().ok_or_else(invalid)?;
    let role = match parts.next() {
        Some(role) => parse_role(role).ok_or_else(invalid)?,
        None => OperandRole::In,
    };
    // 操作数接口名允许数字开头，生成的 Rust 字段名由统一命名层补前缀。
    if name.is_empty()
        || !name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
        || !is_ident(slot)
        || parts.next().is_some()
    {
        return Err(invalid());
    }
    Ok(Ph::Decl {
        name: name.into(),
        slot: slot.into(),
        role,
        field,
        mem,
        idx,
    })
}

fn scan(tpl: &str, ctx: &str, out: &mut String) -> Result<Vec<Ph>, String> {
    let mut phs = Vec::new();
    let mut i = 0;
    while i < tpl.len() {
        if !tpl[i..].starts_with('{') {
            let ch = tpl[i..].chars().next().expect("合法 UTF-8 边界");
            if ch == '}' {
                return Err(format!("{ctx}: 多余的 '}}'"));
            }
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let rel = tpl[i..]
            .find('}')
            .ok_or_else(|| format!("{ctx}: 未闭合的 '{{'"))?;
        let inner = tpl[i + 1..i + rel].trim();
        if inner.is_empty() || inner.contains('{') {
            return Err(format!("{ctx}: 非法占位符 '{{{inner}}}'"));
        }
        if inner.starts_with('@') {
            return Err(format!(
                "{ctx}: 独立绑定占位符已删除；把字段写在操作数声明内：`{{名字:槽[:角色]@字段}}`"
            ));
        }
        if inner.contains(':') {
            let decl = parse_decl(inner, ctx)?;
            let Ph::Decl { name, .. } = &decl else {
                unreachable!()
            };
            out.push_str(&format!("{{{name}}}"));
            phs.push(decl);
        } else {
            out.push_str(&format!("{{{inner}}}"));
            phs.push(Ph::Ref(inner.into()));
        }
        i += rel + 1;
    }
    Ok(phs)
}

/// 一份模板的操作数声明（含绑定字段与"内存形态"位）。
type Decl = (
    String,
    String,
    OperandRole,
    Option<String>,
    bool,
    Option<u32>,
);

/// 一条指令的抽取结果：声明表 + 重写后的模板表。
struct Extraction {
    decls: Vec<Decl>,
    asm: Vec<String>,
}

/// 从**所有**模板里抽出同一份声明表（模板之间必须完全一致）。
///
/// 返回 `None` 表示本指令没有操作数声明。
fn extract_one(inst: &Instruction) -> Result<Option<Extraction>, String> {
    let ctx = format!("[inst.{}] asm", inst.name);
    let tpls = inst.asm.all();
    let mut decls: Option<Vec<Decl>> = None;
    let mut rewritten: Vec<String> = Vec::new();
    for tpl in tpls {
        let mut out = String::with_capacity(tpl.len());
        let phs = scan(tpl, &ctx, &mut out)?;
        let mut cur: Vec<Decl> = Vec::new();
        for ph in &phs {
            if let Ph::Decl {
                name,
                slot,
                role,
                field,
                mem,
                idx,
            } = ph
            {
                if cur.iter().any(|d| d.0 == *name) {
                    return Err(format!(
                        "{ctx}: 操作数名 '{name}' 重复声明；后续使用 `{{{name}}}` 引用"
                    ));
                }
                cur.push((name.clone(), slot.clone(), *role, field.clone(), *mem, *idx));
            }
        }
        // **顺序标记**（`#序号`）：内联后"出现序 = 编码序"，但实测 100 条指令的出现序 ≠ 旧 `ops` 序
        // （75 条原本靠位置回退才编对）⇒ 顺序敏感时用 `#序号` 把编码序**说出来**。
        // 一条指令内要么都带、要么都不带；带了就按序号排序，并要求序号正好是 0..n-1（不重不漏）。
        if cur.iter().any(|d| d.5.is_some()) {
            if cur.iter().any(|d| d.5.is_none()) {
                return Err(format!(
                    "{ctx}: 声明占位符要么都写 `#序号`、要么都不写——部分标注无法确定编码序"
                ));
            }
            cur.sort_by_key(|d| d.5.expect("都带序号"));
            for (i, d) in cur.iter().enumerate() {
                if d.5 != Some(i as u32) {
                    return Err(format!(
                        "{ctx}: 操作数 `{}` 的 `#序号` 必须是 0..{} 且不重复（顺序 = 编码序）",
                        d.0,
                        cur.len().saturating_sub(1)
                    ));
                }
            }
        }
        if cur.is_empty() {
            // 别名模板可只引用其他模板已声明的操作数。
            rewritten.push(tpl.clone());
            continue;
        }
        match &mut decls {
            None => decls = Some(cur),
            Some(d) => {
                // 同一指令的多个模板是同一声明表的**子序列**（模板可以只打印一部分操作数，
                // 旧写法共享一份 `ops` 时就是这样）：共享名字的 槽/角色/绑定 必须一致，
                // 新名字按它在本模板里的相邻关系插进汇总序。
                for (i, (name, slot, role, field, mem, idx)) in cur.iter().enumerate() {
                    if let Some(pos) = d.iter().position(|x| x.0 == *name) {
                        let (_, s0, r0, f0, m0, i0) = &d[pos];
                        if s0 != slot || r0 != role || f0 != field || m0 != mem || i0 != idx {
                            return Err(format!(
                                "{ctx}: 操作数 `{name}` 在不同 asm 模板里的声明不一致\
                                 （槽/角色/绑定/内存形态/序号必须一致）"
                            ));
                        }
                    } else {
                        let at = cur[..i]
                            .iter()
                            .rev()
                            .find_map(|(p, ..)| d.iter().position(|x| x.0 == *p))
                            .map(|p| p + 1)
                            .unwrap_or(0);
                        d.insert(
                            at,
                            (name.clone(), slot.clone(), *role, field.clone(), *mem, *idx),
                        );
                    }
                }
                // 汇总序必须与本模板的相对序一致（顺序 = 编码序）。
                let mut last: Option<usize> = None;
                for (name, ..) in &cur {
                    let pos = d.iter().position(|x| x.0 == *name).expect("刚补齐");
                    if last.is_some_and(|l| pos < l) {
                        return Err(format!(
                            "{ctx}: 操作数 `{name}` 在各 asm 模板里的相对顺序不一致（顺序 = 编码序）"
                        ));
                    }
                    last = Some(pos);
                }
            }
        }
        rewritten.push(out);
    }
    Ok(decls.map(|decls| Extraction {
        decls,
        asm: rewritten,
    }))
}

/// 一条指令的抽取计划（先只读地算，再统一写回，避开对 `m` 的重复借用）。
struct Plan {
    idx: usize,
    ops: Vec<String>,
    asm: Vec<String>,
    bind: BTreeMap<String, String>,
}

/// 抽取作者声明；已经归一化的指令无需重复处理。
pub fn extract_inline_ops(m: &mut IsaModel) -> Result<(), String> {
    let vlen = m.encoding.kind == EncodingKind::PrefixScan;
    let mem_slots: BTreeSet<String> = m
        .operands
        .iter()
        .filter(|(_, slot)| slot.kind == OperandKind::Mem)
        .map(|(name, _)| name.clone())
        .chain(
            m.operand_slots
                .iter()
                .filter(|s| s.kind == OperandKind::Mem)
                .map(|s| s.name.clone()),
        )
        .collect();
    let streamed_form: Vec<String> = m
        .forms
        .iter()
        .filter(|f| f.segments.is_some())
        .map(|f| f.name.clone())
        .collect();

    let mut planned: Vec<Plan> = Vec::new();
    for (i, inst) in m.instructions.iter().enumerate() {
        let ctx = format!("[inst.{}] asm", inst.name);
        if inst.ops.is_some() {
            continue;
        }
        let Some(Extraction { decls, asm }) = extract_one(inst)? else {
            continue; // 无操作数指令（ret/nop）或纯生成器占位符
        };
        let streamed = vlen
            || inst.segments.is_some()
            || inst
                .form
                .as_deref()
                .is_some_and(|f| streamed_form.iter().any(|n| n == f));
        if streamed {
            let mut fields = BTreeSet::new();
            for (_, _, _, field, _, _) in &decls {
                if let Some(field) = field
                    && !fields.insert(field)
                {
                    return Err(format!("{ctx}: 编码字段 `{field}` 不能绑定多个操作数"));
                }
            }
        } else if decls.iter().any(|d| d.4) {
            return Err(format!("{ctx}: `@[字段]` 仅用于变长/分段编码的内存地址"));
        }
        let mut bind: BTreeMap<String, String> = BTreeMap::new();
        let ops: Vec<String> = decls
            .iter()
            .map(|(name, slot, role, field, mem, _idx)| {
                if let Some(f) = field {
                    if streamed {
                        // 旧拼法：内存形态的操作数写成 `[名字]`——**作者显式标注优先**
                        // （`{name:slot@[rm]}`），否则由槽 `kind = "mem"` 推断。
                        let val = if *mem || mem_slots.contains(slot) {
                            format!("[{name}]")
                        } else {
                            name.clone()
                        };
                        bind.insert(f.clone(), val);
                    } else {
                        bind.insert(name.clone(), f.clone());
                    }
                }
                match role {
                    OperandRole::Out => format!("{name}:{slot}:out"),
                    OperandRole::InOut => format!("{name}:{slot}:inout"),
                    OperandRole::In => format!("{name}:{slot}"),
                }
            })
            .collect();
        planned.push(Plan {
            idx: i,
            ops,
            asm,
            bind,
        });
    }
    for p in planned {
        let inst = &mut m.instructions[p.idx];
        inst.ops = Some(p.ops);
        inst.asm = AsmList(p.asm);
        if !p.bind.is_empty() {
            inst.bind = Some(p.bind);
        }
    }
    Ok(())
}

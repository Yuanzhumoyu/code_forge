//! 严格 TOML 解析：TOML 文本 → ISA-DSL 模型。
//!
//! 委托 `toml` crate 做标准 TOML 解析；`deny_unknown_fields` 保证未知键/表
//! 一律报错（v11 文件无法通过本解析器——这是"不兼容"的直接体现）。
//! 错误带 TOML 行列（`toml::de::Error::span()` → `diag::line_col`），
//! 由调用方拼上文件路径构成可点击的 `路径:行:列`。

use super::DslError;
use super::diag;
use super::model::IsaModel;

/// 解析失败时从原文里找 `[meta].dsl`（模型还没建起来，只能扫文本）：只认 `[meta]` 节里
/// 行首的 `dsl = "…"`。注释与别的节里的同名键不算。
fn declared_dsl(source: &str) -> Option<u32> {
    let mut in_meta = false;
    for line in source.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_meta = t.trim_end() == "[meta]";
        } else if in_meta
            && let Some(rest) = t.strip_prefix("dsl")
            && rest.trim_start().starts_with('=')
        {
            return rest.split_once('=').and_then(|(_, v)| {
                crate::schema::parse_dsl_version(v.trim().trim_matches(['"', '\'']))
            });
        }
    }
    None
}

/// 解析 TOML 文本为 ISA-DSL 模型（不做语义校验）。
///
/// 解析后立刻展开 `[[lower.<op>]].vary` 行表：下游（validate/codegen）只看到
/// 具体规则，两者不会因为"谁展开、怎么展开"而分叉。
pub fn parse(source: &str) -> Result<IsaModel, DslError> {
    let mut model: IsaModel = toml::from_str(source).map_err(|e| {
        let (line, col) = e
            .span()
            .map(|s| diag::line_col(source, s.start))
            .unwrap_or((1, 1));
        // v22：**未知键建议**——serde 只说 "unknown field `xx`"，这里补上"它在哪一节、
        // 更像哪个键"（见 `schema::unknown_key_hint`）。
        let hint = crate::schema::unknown_key_hint(source, line, &e.to_string());
        // toml 的 Display 自带多行 caret 片段，这里保留（信息量大），
        // 位置由前缀给出，两者不冲突。
        let mut msg = match hint {
            Some(h) => format!("TOML: {e}\n{h}"),
            None => format!("TOML: {e}"),
        };
        // v28 P1-6：谱自己声明了语法版本且不是现行版本 ⇒ 未知键多半是那一版的写法，点明对照。
        if e.to_string().contains("unknown field")
            && let Some(declared) = declared_dsl(source)
            && declared != crate::schema::DSL_VERSION
        {
            msg.push_str(&format!(
                "\n谱声明 dsl = \"v{declared}\"，本工具链现行 v{}：这个键多半是那一版的写法——\
                 迁移对照见 `docs/reference/isa-dsl.md` 的「版本与现状」与 `CHANGELOG.md`",
                crate::schema::DSL_VERSION
            ));
        }
        DslError::Parse { line, col, msg }
    })?;
    // 声明索引只扫一遍源码：下面所有"把 `BTreeMap`（字母序）还原成源码声明序"的查找
    // 与诊断锚点共用它。节头只认行首的 `[节.名]`——注释、字符串里的同名文本不算
    // （旧实现用 `source.find` 搜节头文本，会算错）。
    let idx = diag::DeclIndex::build(source);
    let anchor_err = |msg: String| {
        let a = idx.anchor(&msg);
        DslError::Parse {
            line: a.line,
            col: a.col,
            msg,
        }
    };
    // v21 W10：`[pred.<名>]` 降级进内部 `derive`（**表头即属性名**），**按源码声明序**展开；
    // 必须早于 `expand_derives`（下游的 `vary` 判定要看派生名）。`pred_decls` 保留不清空：
    // 它是"面"的存储 ⇒ 模型序列化写回 `[pred.<名>]`，`serialize → parse` 往返无损。
    if !model.pred_decls.is_empty() {
        let mut ordered: Vec<(usize, String, crate::dsl::model::DeriveDef)> = model
            .pred_decls
            .iter()
            .map(|(name, d)| {
                let mut d = d.clone();
                d.name = name.clone();
                (idx.first_header_line("pred", name), name.clone(), d)
            })
            .collect();
        ordered.sort_by_key(|(at, _, _)| *at);
        model.derive.extend(ordered.into_iter().map(|(_, _, d)| d));
    }
    // `[pred.<名>]` 展开（v18 S3f）：先于 `vary`——`vary` 的"键是谓词属性还是纯替换
    // 变量"判定要看派生名。
    model.expand_derives().map_err(anchor_err)?;
    // v21 W6-a：`[lower.<名字>]` 降级进内部 `lowering`/`pattern`/`lower_terms`（**表头即名字**）——
    // 有 `match` ⇒ 树模式；没有 ⇒ op 规则（**名字就是 op 名**）。**按源码声明序**展开
    // （`BTreeMap` 是字母序，而声明序是裁决的最后一档）。`lower_decls` 保留不清空：
    // 它是"面"的存储 ⇒ 序列化写回 `[lower.*]`，往返无损。
    if !model.lower_decls.is_empty() {
        // 表头即名字，但**同名可有多块**（`[[lower.<名字>]]` 是数组）⇒ 第 i 块对应节头的
        // 第 i 次出现，逐块按**源文位置**排序（同名的多块靠出现次序还原声明序）。
        let mut ordered: Vec<(usize, String, crate::dsl::model::LowerDecl)> = Vec::new();
        for (name, decls) in &model.lower_decls {
            let heads = idx.header_lines("lower", name);
            for (i, d) in decls.iter().enumerate() {
                let at = heads.get(i).copied().unwrap_or(usize::MAX);
                ordered.push((at, name.clone(), d.clone()));
            }
        }
        ordered.sort_by_key(|(at, _, _)| *at);
        for (_, name, d) in ordered {
            // ① 名字是终结 op ⇒ 分支序列；返回值交付不再接受第二套模板。
            if crate::dsl::model::is_term_name(&name) {
                if name == "Ret" {
                    return Err(anchor_err("[lower.Ret] 已删除：返回值按 ABI 计划使用通用寄存器搬运，返回指令由尾声发射".into()));
                }
                for (key, present) in [
                    ("match", d.r#match.is_some()),
                    ("vary", d.vary.is_some()),
                    ("temps", d.temps.is_some()),
                    ("dispatch", d.dispatch.is_some()),
                    ("fixed_sequence", d.fixed_sequence.is_some()),
                    ("only_variants", d.only_variants.is_some()),
                ] {
                    if present {
                        return Err(anchor_err(format!(
                            "[lower.{name}]: 终结序列只支持 `insts` 与可选 `when`/`priority`（`{key}` 对它没有意义）"
                        )));
                    }
                }
                // **同名多块按声明序累积**（此前是 `insert`，后一块会静默覆盖前一块）。
                model
                    .lower_terms
                    .get_or_insert_with(Default::default)
                    .entry(name)
                    .or_default()
                    .push(crate::dsl::model::TermSeq {
                        insts: d.insts.clone(),
                        when: d.when.clone(),
                        priority: d.priority.unwrap_or(0),
                    });
                continue;
            }
            match &d.r#match {
                // ② 有 `match` ⇒ 树模式。
                Some(tree) => {
                    for (key, present) in [
                        ("vary", d.vary.is_some()),
                        ("temps", d.temps.is_some()),
                        ("dispatch", d.dispatch.is_some()),
                        ("fixed_sequence", d.fixed_sequence.is_some()),
                    ] {
                        if present {
                            return Err(anchor_err(format!(
                                "[lower.{name}]: `{key}` 只对 op 规则有意义（本块写了 `match` \
                                 ⇒ 它是树模式）"
                            )));
                        }
                    }
                    model.pattern.push(crate::dsl::model::Pattern {
                        name: Some(name.clone()),
                        r#match: tree.clone(),
                        priority: d.priority,
                        when: d.when.clone(),
                        insts: d.insts.clone(),
                        only_variants: d.only_variants.clone(),
                    });
                }
                // ③ 其余 ⇒ op 规则（**名字就是 op 名**）。
                None => {
                    if d.only_variants.is_some() {
                        return Err(anchor_err(format!(
                            "[lower.{name}]: `only_variants` 只对树模式有意义（本块没有 `match`）"
                        )));
                    }
                    model.lowering.push(crate::dsl::model::Lowering {
                        op: name,
                        insts: d.insts.clone(),
                        fixed_sequence: d.fixed_sequence.clone(),
                        when: d.when.clone(),
                        vary: d.vary.clone(),
                        temps: d.temps.clone(),
                        dispatch: d.dispatch.clone(),
                        priority: d.priority,
                    });
                }
            }
        }
    }
    // v21 W6 **进行中**的安全闸：终结序列面只放行已完成接线并验证等价的 `[lower.Jmp]`/`[lower.Br]`
    // （`Ret` 还缺返回搬移的谱面表达）⇒ 必须在**路由之后**判，否则 `lower_terms` 还是空的。
    crate::dsl::model::check_term_lowering_supported(&model).map_err(anchor_err)?;
    let mut expanded = Vec::with_capacity(model.lowering.len());
    for rule in &model.lowering {
        // v21 W6-a：`op` 名单机制已删除（一个名字一块）⇒ 这里只剩 `vary` 行表展开。
        // 展开在解析期完成，下游（校验/生成/报告）只见"一行取值"的规则。
        let rows = rule
            .expand_vary(&model.pred_attr_names())
            .map_err(anchor_err)?;
        expanded.extend(rows);
    }
    model.lowering = expanded;
    // 展开树型匹配的可交换标记（`@`）与常量捕获（`c:const`），使下游校验、决策树与生成统一处理标准树。
    expand_patterns(&mut model).map_err(anchor_err)?;
    // `[family.<名>]` 展开（v18 S2）：实例拼进指令表，`ref` 合成别名——下游只见普通指令。
    // v21 W5：`[family.<名>]` 先降级成 `[family.<名>]`（族名兼作 `group`），**再**展开模板。
    crate::dsl::stream_decl::lower_families(&mut model, source).map_err(anchor_err)?;
    // v21 W7：`[asm.pseudo.<名>]` 降级进内部 `pseudo`（**表头 = 名字**；与 `[asm.pseudo.<名>]`
    // 撞名报错）——与 `[family.<名>]` → `templates` 同一手法：下游只见内部表示。
    if let Some(asm) = model.asm.take() {
        for (name, body) in asm.pseudo {
            if model.pseudo.iter().any(|p| p.name == name) {
                return Err(anchor_err(format!(
                    "[asm.pseudo.{name}]: 与已有的 [asm.pseudo.<名>] 声明同名（名字必须唯一）"
                )));
            }
            model.pseudo.push(crate::dsl::model::PseudoDef {
                name,
                asm: body.asm,
                emit: body.emit,
                only_variants: body.only_variants,
            });
        }
        // `[asm.immfn.<名>]` 降级进内部 `conventions.imm_fn`（表头 = 修饰名）。
        for (name, body) in asm.immfn {
            let defs = model.conventions.imm_fn.get_or_insert_with(Vec::new);
            if defs.iter().any(|d| d.name == name) {
                return Err(anchor_err(format!(
                    "[asm.immfn.{name}]: 修饰名与已有的 `[asm.immfn.<名>]` 重复\
                     （v21 W7：名字必须唯一）"
                )));
            }
            defs.push(crate::dsl::model::ImmFnDef {
                name,
                text: None,
                texts: Some(body.texts),
                expr: body.expr,
            });
        }
        // `[asm.reloc.<名>]` 降级进内部 `reloc`（表头 = 重定位名）。
        for (name, body) in asm.reloc {
            if model.reloc.iter().any(|r| r.name == name) {
                return Err(anchor_err(format!(
                    "[asm.reloc.{name}]: 重定位名重复（v21 W8：名字必须唯一）"
                )));
            }
            model.reloc.push(crate::dsl::model::RelocDef {
                name,
                semantics: body.semantics,
                pc_relative: body.pc_relative,
                page_bits: body.page_bits,
                operand: body.operand,
                addend: body.addend,
                via: body.via,
                width: body.width,
                fixup: body.fixup,
            });
        }
    }
    // v21 W9：`[machine.stack]`（**位** ⇒ 字节）/ `[machine.text]` / `[machine.classes]`
    // 降级进内部载体（`stack`/`emit`/`types`）——下游（生成器/校验）只见内部口径。
    let (m_stack, m_text, m_classes, m_spill) = match model.machine.as_mut() {
        Some(ms) => (
            ms.stack.take(),
            ms.text.take(),
            ms.classes.take(),
            std::mem::take(&mut ms.spill),
        ),
        None => (None, None, None, std::collections::BTreeMap::new()),
    };
    let lower_machine_sections = || -> Result<(), String> {
        if let Some(st) = m_stack {
            // 单位是**位**：必须是 8 的正整数倍，否则换算不出整字节（fail-closed）。
            let to_bytes = |bits: u32, key: &str| -> Result<u32, String> {
                if !bits.is_multiple_of(8) {
                    return Err(format!(
                        "[machine.stack].{key}: 单位是**位**，必须是 8 的正整数倍（写的是 {bits}）"
                    ));
                }
                Ok(bits / 8)
            };
            let slot = match st.slot {
                Some(b) => Some(u16::try_from(to_bytes(b, "slot")?).map_err(|_| {
                    "[machine.stack].slot: 换算成字节后超出 u16（位值过大）".to_string()
                })?),
                None => None,
            };
            let align = match st.align {
                Some(b) => Some(to_bytes(b, "align")?),
                None => None,
            };
            model.stack = Some(crate::dsl::model::StackSection { slot, align });
        }
        if let Some(t) = m_text {
            model.emit = Some(t);
        }
        if let Some(c) = m_classes {
            model.types = Some(c);
        }
        // `[machine.spill.<模板名>]`：表头 = 模板名，`class` 指向服务的寄存器类。
        for (name, body) in m_spill {
            let class: crate::dsl::model::RegClass = body.class.parse().map_err(|_| {
                format!(
                    "[machine.spill.{name}].class: 无法解析寄存器类 \"{}\"\
                     （组名如 gpr64/fpr128，或向量档 vec512）",
                    body.class
                )
            })?;
            let offset_base = match body.offset_base.as_deref() {
                None | Some("fp") => None,
                Some("sp") => Some("sp".to_string()),
                Some(other) => {
                    return Err(format!(
                        "[machine.spill.{name}].offset_base: 只接受 \"fp\" / \"sp\"，得到 {other:?}"
                    ));
                }
            };
            if body.bytes == Some(0) {
                return Err(format!(
                    "[machine.spill.{name}].bytes: 槽宽必须是正整数（字节），得到 0"
                ));
            }
            model.spill.insert(
                name,
                crate::dsl::model::SpillTemplate {
                    align: body.align,
                    class,
                    bytes: body.bytes,
                    load: body.load,
                    store: body.store,
                    base: body.base,
                    only_variants: body.when,
                    offset_base,
                },
            );
        }
        Ok(())
    };
    lower_machine_sections().map_err(anchor_err)?;
    // v21 W10：`[form.<名>]` 降级进内部 `forms`（**表头即形式名**），
    // **按源码声明序**展开——`BTreeMap` 是字母序，而形式/指令的声明序会影响别名与
    // lowering 的解析结果（与 `[family.<名>]` 同一教训，见 `lower_families`）。
    //
    // **`form_decls` 保留不清空**：它是"面"的存储 ⇒ 模型序列化写回 `[form.<名>]`
    // 表，`serialize → parse` 往返因此仍是**无损**的（`forms` 只是解析后的内部视图）。
    if !model.form_decls.is_empty() {
        let mut ordered: Vec<(usize, String, crate::dsl::model::Form)> = model
            .form_decls
            .iter()
            .map(|(name, f)| {
                let mut f = f.clone();
                f.name = name.clone();
                (idx.first_header_line("form", name), name.clone(), f)
            })
            .collect();
        ordered.sort_by_key(|(at, _, _)| *at);
        model.forms.extend(ordered.into_iter().map(|(_, _, f)| f));
    }
    // v21 W10：`[inst.<名>]` 降级进内部 `instructions`（**表头即指令名**），
    // **按源码声明序**展开（声明序决定别名首匹配与解码分派）。`inst_decls` 保留不清空：
    // 它是"面"的存储 ⇒ 模型序列化写回 `[inst.<名>]`，`serialize → parse` 往返无损。
    if !model.inst_decls.is_empty() {
        let mut ordered: Vec<(usize, String, crate::dsl::model::Instruction)> = model
            .inst_decls
            .iter()
            .map(|(name, i)| {
                let mut i = i.clone();
                i.name = name.clone();
                (idx.first_header_line("inst", name), name.clone(), i)
            })
            .collect();
        ordered.sort_by_key(|(at, _, _)| *at);
        model
            .instructions
            .extend(ordered.into_iter().map(|(_, _, i)| i));
    }
    model.expand_templates().map_err(anchor_err)?;
    // v21 W5：降级重载展开（`word_size` 分派）——指令表齐了之后、生成之前。
    crate::dsl::model::expand_lowering_overloads(&mut model).map_err(anchor_err)?;
    // 命名位集合表摊平进槽（`kind = "bits"`）：生成器与反汇编直接用槽上的条目，
    // 不再回头查 `[conventions.bitsets]`。
    model.resolve_bitset_tables().map_err(anchor_err)?;
    // 命名立即数表同理（`kind = "imm"` + `names`）。
    model.resolve_imm_name_tables().map_err(anchor_err)?;
    Ok(model)
}

/// 展开树型匹配中的可交换节点 `@` 与有限域常量捕获 `c:const`。
fn expand_patterns(model: &mut IsaModel) -> Result<(), String> {
    use crate::dsl::match_tree;
    use crate::dsl::pred;
    use std::collections::{BTreeMap, BTreeSet};

    if model.pattern.is_empty() {
        return Ok(());
    }
    let old = std::mem::take(&mut model.pattern);
    let mut out = Vec::with_capacity(old.len());
    for pat in old {
        let path = format!("[[lower.{}]]", pat.name.as_deref().unwrap_or("<pattern>"));
        let Ok(tree) = match_tree::parse(&pat.r#match) else {
            // 解析错误留给 validate 统一报告（保留原锚点与多错误收集）
            out.push(pat);
            continue;
        };
        if !match_tree::has_sugar(&tree) {
            out.push(pat);
            continue;
        }
        let mut cvars = Vec::new();
        match_tree::const_vars(&tree, &mut cvars);
        let mut seen = BTreeSet::new();
        for c in &cvars {
            if !seen.insert(c.clone()) {
                return Err(format!("{path}.match: 常量捕获变量 `{c}` 重复声明"));
            }
        }
        let mut lvars = Vec::new();
        match_tree::leaf_vars(&tree, &mut lvars);
        for c in &cvars {
            if lvars.iter().any(|l| l == c) {
                return Err(format!(
                    "{path}.match: 常量捕获变量 `{c}:const` 不能与值变量 `{c}` 同名"
                ));
            }
        }

        // 1) 常量捕获展开：按 when 中的有限域约束枚举所有组合
        let (envs, rest_when): (Vec<BTreeMap<String, i64>>, Option<toml::Value>) =
            if cvars.is_empty() {
                (vec![BTreeMap::new()], pat.when.clone())
            } else {
                let parsed_when = pat
                    .when
                    .as_ref()
                    .map(pred::parse)
                    .transpose()
                    .map_err(|e| format!("{path}.when: {e}"))?;
                let (domains, rest_pred) =
                    pred::split_const_capture_domains(parsed_when.as_ref(), &cvars)
                        .map_err(|e| format!("{path}: {e}"))?;
                let mut combos: Vec<BTreeMap<String, i64>> = vec![BTreeMap::new()];
                for name in &cvars {
                    let vals = &domains[name];
                    let mut next = Vec::with_capacity(combos.len() * vals.len());
                    for env in &combos {
                        for &v in vals {
                            let mut e = env.clone();
                            e.insert(name.clone(), v);
                            next.push(e);
                            if next.len() > 64 {
                                return Err(format!("{path}: 常量捕获组合数超过上限 64"));
                            }
                        }
                    }
                    combos = next;
                }
                let rw = rest_pred.map(|p| toml::Value::String(pred::render_pred(&p)));
                (combos, rw)
            };

        // 2) 对每组常量赋值，再展开可交换 `@` 节点并替换模板内联常量表达式
        for env in envs {
            let sub_tree = match_tree::subst_consts(&tree, &env);
            let insts: Vec<String> = pat
                .insts
                .iter()
                .map(|line| {
                    match_tree::substitute_const_exprs_in_template(line, &env)
                        .map_err(|e| format!("{path}.insts: {e}"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let variants = match_tree::expand_commutative(&sub_tree);
            for variant in variants {
                out.push(crate::dsl::model::Pattern {
                    name: pat.name.clone(),
                    r#match: match_tree::render(&variant),
                    priority: pat.priority,
                    when: rest_when.clone(),
                    insts: insts.clone(),
                    only_variants: pat.only_variants.clone(),
                });
            }
        }
    }
    model.pattern = out;
    Ok(())
}

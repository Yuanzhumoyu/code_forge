//! ISLE 风格确定性决策树编译器（Phase 3，对标 Cranelift ISLE / Maranget 决策树）。
//!
//! 将同一 `Opcode` 下按优先级排列的多条 lowering 规则编译为共享属性分派的确定性决策树：
//! - 提取各规则顶层合取项中的 `eq = [attr, val]` / `in = [attr, [v1, v2, ...]]` 约束；
//! - 选择覆盖最多规则的公共属性 `attr` 作为分裂节点，生成单次 `match #attr_expr { Some(v) => ... }`；
//! - 对未约束 `attr` 的低优先级规则按 Maranget 规则同时下推至各显式值分支尾随与默认分支，
//!   **严格保持原声明优先级与特性报错语义不变**，同时避免运行期对同一属性的重复线性求值；
//! - 限制树深度与克隆扩张倍率，防止极端谓词组合导致代码膨胀。

use super::integration::{attr_expr, compile_pred_guard};
use crate::dsl::model::IsaModel;
use crate::dsl::pred::{CmpOp, Pred};
use proc_macro2::TokenStream;
use quote::quote;
use std::collections::{BTreeMap, BTreeSet};

/// 决策树最大递归深度（防止深层嵌套导致编译期代码膨胀）。
const MAX_DT_DEPTH: usize = 4;

/// 单条待编排的 lowering 规则。
#[derive(Clone)]
pub(crate) struct DtRule {
    /// 顶层合取原子列表（全部为真时命中规则；空表示无 `when` 约束）。
    pub(crate) atoms: Vec<Pred>,
    /// 可选 CPU 特性守卫（失败时会写入 `__feature_error` 并返回 false）。
    pub(crate) feature_guard: Option<TokenStream>,
    /// 命中后返回的规则索引。
    pub(crate) rule_index: usize,
}

impl DtRule {
    pub(crate) fn new(
        pred: Option<Pred>,
        feature_guard: Option<TokenStream>,
        rule_index: usize,
    ) -> Self {
        let mut atoms = Vec::new();
        if let Some(p) = pred {
            flatten_and(p, &mut atoms);
        }
        Self {
            atoms,
            feature_guard,
            rule_index,
        }
    }
}

fn flatten_and(pred: Pred, out: &mut Vec<Pred>) {
    match pred {
        Pred::And(ps) => {
            for p in ps {
                flatten_and(p, out);
            }
        }
        other => out.push(other),
    }
}

/// 将有序规则列表编译为确定性决策树（保证与线性顺序匹配语义完全等价）。
pub(crate) fn compile_decision_tree(
    rules: &[DtRule],
    model: &IsaModel,
    fallback: TokenStream,
) -> TokenStream {
    compile_node(rules, model, &fallback, 0)
}

fn compile_node(
    rules: &[DtRule],
    model: &IsaModel,
    fallback: &TokenStream,
    depth: usize,
) -> TokenStream {
    if rules.is_empty() {
        return quote! { { #fallback } };
    }
    // 若首条规则无任何约束（无 when 且无 feature_guard），直接命中。
    if rules[0].atoms.is_empty() && rules[0].feature_guard.is_none() {
        let idx = rules[0].rule_index;
        return quote! { Ok(#idx) };
    }
    // 规则数过少或到达深度上限时直接退回紧凑线性选择。
    if rules.len() < 3 || depth >= MAX_DT_DEPTH {
        return emit_linear(rules, model, fallback);
    }

    // 挑选一个被多条规则（>=2）以 Eq/In 约束、且能实际缩减分支规模的属性。
    if let Some((split_attr, values)) = pick_split_attr(rules) {
        // 评估克隆扩张因子：避免未约束该属性的规则在过多分支中被重复复制。
        let unconstrained = rules
            .iter()
            .filter(|r| extract_eq_in_values(&r.atoms, &split_attr).is_none())
            .count();
        if unconstrained * values.len() <= rules.len() * 2 + 4 {
            let mut arms = TokenStream::new();
            for val in &values {
                let sub = specialize_for_value(rules, &split_attr, *val);
                let body = compile_node(&sub, model, fallback, depth + 1);
                arms.extend(quote! { Some(#val) => { #body }, });
            }
            let default_rules = specialize_for_other(rules, &split_attr, &values);
            let default_body = compile_node(&default_rules, model, fallback, depth + 1);
            let expr = attr_expr(&split_attr, model);
            return quote! {
                match #expr {
                    #arms
                    _ => { #default_body }
                }
            };
        }
    }

    emit_linear(rules, model, fallback)
}

/// 选择最优分裂属性：必须被第 0 条规则约束（保证不越过更高优先级规则的副作用守卫），
/// 且至少被 2 条规则以 `Eq` 或 `In` 约束；优先选覆盖规则最多、其次按属性名字典序保证确定性。
fn pick_split_attr(rules: &[DtRule]) -> Option<(String, Vec<i64>)> {
    let first_attrs: BTreeSet<String> = rules[0]
        .atoms
        .iter()
        .filter_map(|a| match a {
            Pred::Cmp(CmpOp::Eq, name, _) | Pred::In(name, _) => Some(name.clone()),
            _ => None,
        })
        .collect();
    if first_attrs.is_empty() {
        return None;
    }

    let mut best: Option<(usize, String, Vec<i64>)> = None;
    for attr in first_attrs {
        let mut covered = 0usize;
        let mut val_set: BTreeSet<i64> = BTreeSet::new();
        for r in rules {
            if let Some(vs) = extract_eq_in_values(&r.atoms, &attr) {
                covered += 1;
                for v in vs {
                    val_set.insert(v);
                }
            }
        }
        if covered >= 2 && !val_set.is_empty() && val_set.len() <= 16 {
            let vals: Vec<i64> = val_set.into_iter().collect();
            match &best {
                None => best = Some((covered, attr, vals)),
                Some((best_cov, _, _)) if covered > *best_cov => {
                    best = Some((covered, attr, vals));
                }
                _ => {}
            }
        }
    }
    best.map(|(_, attr, vals)| (attr, vals))
}

/// 若规则的顶层合取项中含对 `attr` 的 `Eq` 或 `In` 约束，返回其允许的值集合。
fn extract_eq_in_values(atoms: &[Pred], attr: &str) -> Option<Vec<i64>> {
    let mut acc: Option<BTreeSet<i64>> = None;
    for a in atoms {
        let cur: Option<BTreeSet<i64>> = match a {
            Pred::Cmp(CmpOp::Eq, name, v) if name == attr => {
                let mut s = BTreeSet::new();
                s.insert(*v);
                Some(s)
            }
            Pred::In(name, vs) if name == attr => Some(vs.iter().copied().collect()),
            _ => None,
        };
        if let Some(s) = cur {
            acc = Some(match acc {
                None => s,
                Some(prev) => prev.intersection(&s).copied().collect(),
            });
        }
    }
    acc.map(|s| s.into_iter().collect())
}

/// 在已知 `attr == Some(val)` 的前提下化简剩余规则列表（保留严格顺序）。
fn specialize_for_value(rules: &[DtRule], attr: &str, val: i64) -> Vec<DtRule> {
    let mut out = Vec::new();
    for r in rules {
        let mut remaining = Vec::with_capacity(r.atoms.len());
        let mut impossible = false;
        for a in &r.atoms {
            match a {
                Pred::Cmp(op, name, want) if name == attr => {
                    let sat = match op {
                        CmpOp::Eq => val == *want,
                        CmpOp::Ne => val != *want,
                        CmpOp::Lt => val < *want,
                        CmpOp::Le => val <= *want,
                        CmpOp::Gt => val > *want,
                        CmpOp::Ge => val >= *want,
                    };
                    if !sat {
                        impossible = true;
                        break;
                    }
                }
                Pred::In(name, vs) if name == attr => {
                    if !vs.contains(&val) {
                        impossible = true;
                        break;
                    }
                }
                Pred::Range(name, lo, hi) if name == attr => {
                    if val < *lo || val > *hi {
                        impossible = true;
                        break;
                    }
                }
                Pred::IsPow2(name) if name == attr => {
                    if !(val > 0 && (val & (val - 1)) == 0) {
                        impossible = true;
                        break;
                    }
                }
                Pred::FitsSigned(name, bits) if name == attr => {
                    let (lo, hi) = crate::dsl::pred::signed_bounds(*bits);
                    if val < lo || val > hi {
                        impossible = true;
                        break;
                    }
                }
                Pred::FitsUnsigned(name, bits) if name == attr => {
                    let (lo, hi) = crate::dsl::pred::unsigned_bounds(*bits);
                    if val < lo || val > hi {
                        impossible = true;
                        break;
                    }
                }
                other => remaining.push(other.clone()),
            }
        }
        if !impossible {
            let is_unconditional = remaining.is_empty() && r.feature_guard.is_none();
            out.push(DtRule {
                atoms: remaining,
                feature_guard: r.feature_guard.clone(),
                rule_index: r.rule_index,
            });
            if is_unconditional {
                break;
            }
        }
    }
    out
}

/// 在 `attr` 不等于任何已列举显式值（含 `None`）的默认分支下过滤规则。
fn specialize_for_other(rules: &[DtRule], attr: &str, listed_values: &[i64]) -> Vec<DtRule> {
    let listed: BTreeMap<i64, ()> = listed_values.iter().map(|&v| (v, ())).collect();
    let mut out = Vec::new();
    for r in rules {
        let impossible = r.atoms.iter().any(|a| match a {
            Pred::Cmp(CmpOp::Eq, name, v) if name == attr => listed.contains_key(v),
            Pred::In(name, vs) if name == attr => vs.iter().all(|v| listed.contains_key(v)),
            _ => false,
        });
        if !impossible {
            let is_unconditional = r.atoms.is_empty() && r.feature_guard.is_none();
            out.push(r.clone());
            if is_unconditional {
                break;
            }
        }
    }
    out
}

fn emit_linear(rules: &[DtRule], model: &IsaModel, fallback: &TokenStream) -> TokenStream {
    let mut arms = TokenStream::new();
    let mut final_fallback = fallback.clone();
    for r in rules {
        let idx = r.rule_index;
        let body = quote! { Ok(#idx) };
        let pred_guard = if r.atoms.is_empty() {
            None
        } else if r.atoms.len() == 1 {
            Some(compile_pred_guard(&r.atoms[0], model))
        } else {
            Some(compile_pred_guard(&Pred::And(r.atoms.clone()), model))
        };
        let guard = match (pred_guard, &r.feature_guard) {
            (Some(p), Some(f)) => Some(quote! { (#p) && (#f) }),
            (Some(p), None) => Some(p),
            (None, Some(f)) => Some(f.clone()),
            (None, None) => None,
        };
        match guard {
            Some(g) => arms.extend(quote! { () if #g => { #body }, }),
            None => {
                final_fallback = body;
                break;
            }
        }
    }
    if arms.is_empty() {
        return quote! { { #final_fallback } };
    }
    quote! { match () { #arms _ => { #final_fallback } } }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsl::model::IsaModel;

    fn minimal_model() -> IsaModel {
        toml::from_str(
            r#"
            [meta]
            name = "dt_test"
            endian = "little"
            [encoding]
            kind = "fixed"
            bits = 32
            [reg]
            [inst]
            "#,
        )
        .expect("minimal test IsaModel")
    }

    #[test]
    fn decision_tree_groups_shared_width_attribute_into_single_match() {
        let rules = vec![
            DtRule::new(Some(Pred::Cmp(CmpOp::Eq, "rd_width".into(), 64)), None, 0),
            DtRule::new(Some(Pred::Cmp(CmpOp::Eq, "rd_width".into(), 32)), None, 1),
            DtRule::new(Some(Pred::Cmp(CmpOp::Eq, "rd_width".into(), 16)), None, 2),
            DtRule::new(None, None, 3),
        ];
        let model = minimal_model();
        let ts = compile_decision_tree(&rules, &model, quote! { Err("") });
        let s = ts.to_string();
        assert!(
            s.contains("Some (64i64)") && s.contains("Some (32i64)") && s.contains("Some (16i64)"),
            "应生成按 rd_width 分派的确定性 match 决策树，实际输出: {s}"
        );
        assert!(s.contains("Ok (3usize)"), "兜底规则必须保留在默认分支: {s}");
    }

    #[test]
    fn decision_tree_preserves_unconstrained_fallback_under_specialized_branch() {
        let rules = vec![
            DtRule::new(
                Some(Pred::And(vec![
                    Pred::Cmp(CmpOp::Eq, "rd_width".into(), 64),
                    Pred::Cmp(CmpOp::Eq, "rs1_width".into(), 64),
                ])),
                None,
                0,
            ),
            DtRule::new(Some(Pred::Cmp(CmpOp::Eq, "rd_width".into(), 32)), None, 1),
            DtRule::new(None, None, 2),
        ];
        let model = minimal_model();
        let ts = compile_decision_tree(&rules, &model, quote! { Err("") });
        let s = ts.to_string();
        assert!(s.contains("Ok (0usize)") && s.contains("Ok (2usize)"));
    }
}

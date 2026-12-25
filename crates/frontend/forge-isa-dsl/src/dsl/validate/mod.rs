//! ISA-DSL 语义校验：引用完整 / 位域越界 / 重复声明 / 类型约束。
//!
//! 错误信息带 TOML 路径（如 `[inst.MOV_R_RM]`），由 [`super::diag::DeclIndex`]
//! 换算成精确 `行:列`。**S1 起收集全部错误**：每个"按节"的校验器各报一条，
//! 逐条校验器（指令 / lowering / 模板）对每条声明各报一条，最后由 `Diags` 一次渲染。

use super::codegen::lowering::{
    lowering_width_hint, pattern_width_hint, rewrite_pattern_templates, template_features,
};
use super::diag::{DeclIndex, Diags, hint};
use super::model::*;
use super::shared::parse_u64;
use super::{codegen, match_tree, pred, prefix, register_alloc, shared};
use crate::assembler::{Tok, tokenize};
use std::collections::{BTreeMap, BTreeSet};

/// 逐节收集：每节最多一条（节内逐条收集的见 `*_all`）。
fn collect(d: &mut Diags, idx: &DeclIndex, r: Result<(), String>) {
    if let Err(msg) = r {
        d.push_anchored(idx, &msg);
    }
}

/// 校验档位（v19 V6b）：默认档 = 历史行为；`--strict-overlap` 才加"部分重叠"体检。
///
/// 为什么默认关：这类规则**合法**（后一条在"前一条管不着"的取值上照常生效），
/// 真谱里"特化规则 + 泛化兜底"遍地都是——默认开会把几百条合法写法变成错误。
/// 先量化噪音（计划 §5 V6b 的判据），再决定是否以及如何在 CI 上开。
#[derive(Debug, Clone, Default)]
pub struct ValidateOpts {
    /// 报"同 op 两条规则取值域相交但互不包含"（`DSL-OVERLAP`）。
    pub strict_overlap: bool,
    /// **变体参数**（v19 V5，只读投影）：`{ 参数名 → 取值 }`。
    ///
    /// 空 = 不过滤、不替换（**默认行为逐字节不变**）。非空时：参数必须在
    /// `[meta].variants` 里声明且取值合法，逐指令 `only_variants` 不匹配的整条丢掉，
    /// `{参数名}` 在 `asm` 与 `[[lower.<op>]].insts` 里替换成取值。
    pub params: BTreeMap<String, i64>,
}

/// 变体投影报告（v19 V5）：投影到底动了什么——给 CLI / 测试当证据，不参与语义。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Projection {
    /// 生效的参数（空 = 没投影）。
    pub params: BTreeMap<String, i64>,
    /// 被投影掉的**指令名**（原声明序）。
    pub dropped_insts: Vec<String>,
    /// 逐节丢掉的条数：`(节名, 条数)`——`[[lower.<op>]]` / `[emit.prologue]` /
    /// `[spill.GPR]` / `[asm.pseudo.<名>]` / `树型匹配`。
    pub dropped_decls: Vec<(String, usize)>,
    /// 投影后的指令数 / lowering 规则数（默认档 = 全量）。
    pub inst_count: usize,
    pub lowering_count: usize,
}

/// 参数化变体投影（v19 V5，**只读投影**）：校验参数 → 过滤声明 → 连带丢 lowering → 文本替换。
///
/// 返回的错误消息以 TOML 路径开头（`[meta].variants: …`），由调用方 `push_anchored` 锚行。
/// **只做投影**：不注册后端、不生成变体专属的运行期表——"能跑"仍由 `tm` 部件与宿主负责。
///
/// 过滤对象 = **所有承载指令引用的声明**（六处，判定统一走 [`variants_keep`]）：
/// 指令/模板行、`[emit.prologue|epilogue]`、`[spill.*]`、`[asm.pseudo.<名>]`、`树型匹配`；
/// 另外**连带**丢掉引用了被投影掉指令的 `[[lower.<op>]]` 规则（这类依赖可推断，
/// 见 [`Projection::dropped_decls`]）。**其余引用**（例如 `[abi]` 里的寄存器名）
/// 若指向被投影掉的声明，校验器照旧 fail-closed 报错——不给静默通道。
pub fn apply_variants(
    m: &mut IsaModel,
    params: &BTreeMap<String, i64>,
) -> Result<Projection, String> {
    // 根谱默认值与显式选择使用同一投影入口；先分别验证，不能让显式覆盖
    // 掩盖根谱写错的默认值。共享声明未提供默认值时仍保留未投影视角。
    let declared = m.meta.variants.clone().unwrap_or_default();
    for (key, value) in &m.meta.variant_defaults {
        if !declared
            .get(key)
            .is_some_and(|domain| domain.contains(value))
        {
            return Err(format!(
                "[meta].variant_defaults: `{key} = {value}` 不属于 variants 声明域"
            ));
        }
    }
    let mut selected = m.meta.variant_defaults.clone();
    selected.extend(params.iter().map(|(key, value)| (key.clone(), *value)));
    let params = &selected;
    // 能力分派必须先验证整个声明域，不能让未选中的非法列表躲过校验。
    validate_integer_widths(m)?;
    // 字段值的**变体分派**（出路 2 第②步）：把 `fields_variant` 按 params 解析后合并进 `fields`。
    // **必须排在下面那个"空参数直接返回"之前**：设计承诺是"不传参数 ⇒ 用 `default`" ✓
    // ⇒ 解析要**无条件执行**；放到早退之后会变成"原生视角不解析"、`imm12` 落成 0
    // （实测：`rev8` 向量红、全集 `known` 反涨到 150，正确值 146）。
    // 命中规则：`params[参数]` 在 `by` 里 ⇒ 用它的值；参数没传 / 未命中 / param 为空 ⇒ `default`。
    // 解析后**下游只见常量** ⇒ 生成器 / 解码 / 渲染零改动 ✓。
    for inst in m.instructions.iter_mut() {
        // **`clone` 而不是 `take`**：投影跑在**校验之前**（`parse_and_validate_projected` 的顺序），
        // 取走字段会让随后的 `validate_variant_gates` 看不到它 ⇒ 声明一致性检查**静默失效**
        // （实测：参数名未声明/域外键两条负例都打不出错误）。键只在这类谱里出现，开销可忽略 ✓。
        let Some(fv) = inst.fields_variant.clone() else {
            continue;
        };
        for (field, spec) in fv {
            let chosen = params
                .get(&spec.param)
                .and_then(|v| spec.by.get(v).copied())
                .unwrap_or(spec.default);
            inst.fields
                .get_or_insert_with(std::collections::BTreeMap::new)
                .insert(field, chosen);
        }
    }
    if params.is_empty() {
        return Ok(Projection {
            inst_count: m.instructions.len(),
            lowering_count: m.lowering.len(),
            ..Projection::default()
        });
    }
    for (k, v) in params {
        let Some(domain) = declared.get(k) else {
            let known = if declared.is_empty() {
                "（谱里没有声明任何变体参数）".to_string()
            } else {
                declared.keys().cloned().collect::<Vec<_>>().join(", ")
            };
            return Err(format!(
                "[meta].variants: 传了参数 `{k} = {v}`，但谱里没有声明它——请加 `[meta].variants` 条目（已声明：{known}）"
            ));
        };
        if !domain.contains(v) {
            return Err(format!(
                "[meta].variants: 参数 `{k} = {v}` 不在声明域 {domain:?} 内"
            ));
        }
    }
    if let Some(machine) = &mut m.machine
        && let Some(variant) = &machine.int_widths_variant
        && let Some(value) = params.get(&variant.param)
    {
        machine.int_widths = variant.by[value].clone();
    }
    let mut dropped_decls: Vec<(String, usize)> = Vec::new();
    // ① 指令（含模板展开出的实例）：`only_variants` 里**给了值**的参数不匹配 ⇒ 整条丢掉；
    //    没给的参数不构成排除（调用方只关心自己传的那些）。
    let refs_before = declared_refs(m);
    let names_before: Vec<String> = m.instructions.iter().map(|i| i.name.clone()).collect();
    m.instructions
        .retain(|i| variants_keep(i.only_variants.as_ref(), params));
    let refs_after = declared_refs(m);
    let dropped_insts: Vec<String> = names_before
        .into_iter()
        .filter(|n| !refs_after.contains(n))
        .collect();
    // ② 其余承载指令引用的声明节：逐节 retain + 记账（节名 = TOML 里的写法）。
    let dropped_spills: Vec<String> = m
        .spill
        .iter()
        .filter(|(_, s)| !variants_keep(s.only_variants.as_ref(), params))
        .map(|(k, _)| k.clone())
        .collect();
    m.spill
        .retain(|_, s| variants_keep(s.only_variants.as_ref(), params));
    for key in dropped_spills {
        dropped_decls.push((format!("[machine.spill.{key}]"), 1));
    }
    let n = retain_counted(&mut m.pseudo, |p| {
        variants_keep(p.only_variants.as_ref(), params)
    });
    if n > 0 {
        dropped_decls.push(("[asm.pseudo.<名>]".into(), n));
    }
    let n = retain_counted(&mut m.pattern, |p| {
        variants_keep(p.only_variants.as_ref(), params)
    });
    if n > 0 {
        dropped_decls.push(("树型匹配".into(), n));
    }
    // ③ 连带丢 lowering：规则行首（含 `@引用名`）点了被投影掉的**引用名**。
    //    只认"投影前存在、投影后消失"的名字 ⇒ 本来就写错的助记符仍由校验器照常报错。
    let dangling: BTreeSet<String> = refs_before.difference(&refs_after).cloned().collect();
    if !dangling.is_empty() {
        let n = retain_counted(&mut m.lowering, |l| {
            !l.insts
                .iter()
                .any(|line| inst_head_ref(line).is_some_and(|h| dangling.contains(&h)))
        });
        if n > 0 {
            dropped_decls.push(("[[lower.<op>]]".into(), n));
        }
    }
    // ④ 文本替换：`{参数名}` → 取值（模板里既有的 `{inst.lower}` 等不受影响）。
    for i in &mut m.instructions {
        // v21 W7：参数替换要作用于**所有可接受写法**（不只渲染形态）。
        i.asm = crate::dsl::model::AsmList(
            i.asm
                .all()
                .iter()
                .map(|a| substitute_params(a, params))
                .collect(),
        );
    }
    for l in &mut m.lowering {
        for line in &mut l.insts {
            *line = substitute_params(line, params);
        }
    }
    Ok(Projection {
        params: params.clone(),
        dropped_insts,
        dropped_decls,
        inst_count: m.instructions.len(),
        lowering_count: m.lowering.len(),
    })
}

/// `retain` 并返回丢掉条数（各节投影共用的记账）。
fn retain_counted<T>(v: &mut Vec<T>, keep: impl Fn(&T) -> bool) -> usize {
    let before = v.len();
    v.retain(keep);
    before - v.len()
}

/// 模板行首的引用名（`ADD {out}, …` → `ADD`；`@frame_alloc` → `frame_alloc`）。
///
/// 与 `validate_inst_lines` 的取法一致（`{out} = INST …` 取 `=` 右侧、首个空白词），
/// 但把 `@` 前缀归一成裸引用名，好与 `declared_refs` 比对。lint 侧复用同一取法
/// （`pub(crate)`，v19 V4c：判"`ref` 有没有被模板行首引用"必须与校验用同一口径）。
pub(crate) fn inst_head_ref(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let rhs = trimmed.split_once('=').map_or(trimmed, |(_, r)| r.trim());
    let head = rhs.split_whitespace().next()?;
    Some(head.strip_prefix('@').unwrap_or(head).to_string())
}

/// 把字符串里 `{参数名}` 换成取值（只替换**名字命中参数**的占位符）。
fn substitute_params(s: &str, params: &BTreeMap<String, i64>) -> String {
    let mut out = s.to_string();
    for (k, v) in params {
        out = out.replace(&format!("{{{k}}}"), &v.to_string());
    }
    out
}

/// 全部校验（收集式，一次报全）。
pub fn validate_all(m: &IsaModel, idx: &DeclIndex, d: &mut Diags, opts: &ValidateOpts) {
    // v28 M1：占位符定义先整体校验（表达式语法/未知名字/成环），即使没有规则引用。
    if let Err(e) = crate::dsl::codegen::placeholder::PlaceholderTable::from_model(m) {
        let path = "[placeholder]".to_string();
        d.push_anchored(idx, &format!("{path}: {e}"));
    }
    // 组合键（`include` / `[[override]]`）由 `forge_isa_dsl::loader` 在**合并阶段**
    // 消费；走到这里说明文本没经过 loader（裸文本入口），此时它们不生效——必须
    // 明确报错，否则"写了 include 却没被包含"会静默变成一个缺指令的谱。
    if !m.include.is_empty() || !m.r#override.is_empty() {
        let which = if !m.include.is_empty() {
            "include"
        } else {
            "[[override]]"
        };
        d.push_anchored(
            idx,
            &format!(
                "{which} 需要经多文件加载器展开：请用 `isa_from_file!` / `forge-isa` CLI /                  `forge_isa_dsl::expand_file`（它们自动处理 include 与 [[override]]），                 或把结果合并成单文件"
            ),
        );
    }
    collect(d, idx, validate_meta(m));
    collect(d, idx, validate_required_features(m));
    collect(d, idx, validate_variant_gates(m));
    collect(d, idx, validate_encoding(m));
    collect(d, idx, validate_regs(m));
    collect(d, idx, validate_widths(m));
    collect(d, idx, validate_conventions(m));
    collect(d, idx, validate_cond(m));
    collect(d, idx, validate_derives(m));
    collect(d, idx, validate_pseudos(m));
    collect(d, idx, validate_relocs(m));
    collect(d, idx, validate_operand_slots(m));
    for slot in &m.operand_slots {
        collect(
            d,
            idx,
            crate::dsl::codegen::register_encoding::entries(m, slot).map(|_| ()),
        );
    }
    collect(d, idx, validate_forms(m));
    validate_instructions_all(m, idx, d);
    validate_move_widths(m, idx, d);
    collect(d, idx, validate_references(m));
    validate_lowering_all(m, idx, d);
    collect(d, idx, validate_terms(m));
    collect(d, idx, validate_patterns(m));
    collect(d, idx, validate_abi(m));
    collect(d, idx, validate_text(m));
    validate_spill_all(m, idx, d);
    collect(d, idx, validate_vectors(m));
    validate_generality_primitives(m, idx, d);
    if opts.strict_overlap {
        validate_lowering_overlap(m, idx, d);
    }
}

/// 校验任意 ISA 通用性原语（`[codec.*]` / `parcel_bits` / `pair_of` / `tied`），输出带修复建议的结构化诊断。
fn validate_generality_primitives(m: &IsaModel, idx: &DeclIndex, d: &mut Diags) {
    if let Some(pbits) = m.encoding.parcel_bits {
        if pbits == 0 || !pbits.is_multiple_of(8) {
            d.push_anchored(
                idx,
                &format!(
                    "[encoding]: parcel_bits ({pbits}) 必须为正且是 8 的倍数；提示：半字分片架构请写 `parcel_bits = 16`"
                ),
            );
        } else if let Some(bits) = m.encoding.bits
            && !bits.is_multiple_of(pbits)
        {
            d.push_anchored(
                idx,
                &format!(
                    "[encoding]: 指令字宽 bits ({bits}) 不能被 parcel_bits ({pbits}) 整除；提示：调整 `parcel_bits` 为字宽的约数"
                ),
            );
        }
    }
    if let Some(slots) = m.encoding.bundle_slots
        && slots == 0
    {
        d.push_anchored(
            idx,
            "[encoding]: bundle_slots (0) 必须 >= 1；提示：标量架构写 `bundle_slots = 1`，VLIW 架构写每个指令包的槽数",
        );
    }
    for (cname, codec) in &m.codecs {
        if codec.bits == 0 || codec.bits > 64 {
            d.push_anchored(
                idx,
                &format!("[codec.{cname}]: bits ({}) 必须在 1..=64 之间", codec.bits),
            );
        }
        if codec.encode.trim().is_empty() || codec.decode.trim().is_empty() {
            d.push_anchored(
                idx,
                &format!(
                    "[codec.{cname}]: `encode` 与 `decode` 表达式均不能为空；提示：提供可逆位运算表达式（以 `val` / `raw` 为输入）"
                ),
            );
        }
    }
    for slot in &m.operand_slots {
        if let Some(cname) = &slot.codec {
            if !m.codecs.contains_key(cname) {
                d.push_anchored(
                    idx,
                    &format!(
                        "[operand.{}]: 引用了未声明的 codec `{cname}`；提示：请在谱中补充 `[codec.{cname}]` 节",
                        slot.name
                    ),
                );
            }
            if slot.encode.is_some() {
                d.push_anchored(
                    idx,
                    &format!(
                        "[operand.{}]: `codec` 与 `encode` 不能同时声明；提示：自定义可逆编码请只保留 `codec = \"{cname}\"`",
                        slot.name
                    ),
                );
            }
        }
    }
    for (rc, group) in &m.reg {
        if let Some(member) = &group.pair_of {
            let exists = m.reg.keys().any(|k| k.to_string() == *member);
            if !exists {
                d.push_anchored(
                    idx,
                    &format!(
                        "[reg.{rc}]: `pair_of = \"{member}\"` 指向不存在的寄存器组；提示：先声明 `[reg.{member}]`"
                    ),
                );
            }
        }
    }
    for inst in &m.instructions {
        if inst.tied.is_empty() {
            continue;
        }
        let op_names: Vec<&str> = inst
            .ops
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter_map(|s| s.split(':').next())
            .collect();
        for (dst, src) in &inst.tied {
            if !op_names.contains(&dst.as_str()) || !op_names.contains(&src.as_str()) {
                d.push_anchored(
                    idx,
                    &format!(
                        "[inst.{}]: `tied = [\"{dst}\", \"{src}\"]` 引用了未声明的操作数（已声明：{}）",
                        inst.name,
                        op_names.join(", ")
                    ),
                );
            }
        }
    }
}

/// `[machine.text]` 的对齐声明：填充序列必须是可执行 NOP 编码（对齐填充前的块
/// 可能被顺序落下执行），长度整除对齐；预算不能为 0。
fn validate_text(m: &IsaModel) -> Result<(), String> {
    let Some(text) = &m.emit else {
        return Ok(());
    };
    if text.function_align == Some(0) {
        return Err("[machine.text].function_align 不能为 0（缺省 = 不额外对齐）".into());
    }
    if text.align_budget == Some(0) {
        return Err("[machine.text].align_budget 不能为 0（缺省 4096）".into());
    }
    let loop_align = text.loop_align.unwrap_or(0);
    let fill = text.align_fill.as_deref().unwrap_or(&[]);
    if loop_align == 0 {
        return Ok(());
    }
    if fill.is_empty() {
        return Err("[machine.text].loop_align > 0 时必须提供 align_fill（NOP 编码字节）".into());
    }
    let flen = fill.len() as u32;
    if flen > loop_align || !loop_align.is_multiple_of(flen) {
        return Err(format!(
            "[machine.text]: loop_align ({loop_align}) 必须能被 align_fill 长度 ({flen}) 整除"
        ));
    }
    Ok(())
}

/// 编码器和完整机器生成器共用名称校验；扩展名称不绑定任何指针/寄存器位宽。
fn validate_required_features(m: &IsaModel) -> Result<(), String> {
    for inst in &m.instructions {
        for name in &inst.requires {
            if name.is_empty()
                || name.starts_with('-')
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
            {
                return Err(format!(
                    "[inst.{}].requires: invalid CPU feature name {name:?}",
                    inst.name
                ));
            }
        }
    }
    Ok(())
}

/// `--strict-overlap`：同 op 的两条规则**取值域相交、但互不包含**（部分重叠）时报出来。
///
/// 与"死规则"检测共用同一套判定域机器（`pred::domain_of`/`subsumes`/`overlaps`）：
/// 死规则 = 后者被完全吃掉（**始终**硬错误）；部分重叠 = 两者都会命中某些取值，
/// 裁决序里靠前者赢——**合法**，但下面是两类真事故的高发形状，所以给了这个可选档：
///
/// - 本意是"特化 + 泛化兜底"，却把特化规则的 `when` 写窄了（大部分取值掉进兜底）；
/// - 两条规则都想要同一批取值，靠 `priority` 硬分胜负（读者很难看出实际覆盖）。
///
/// 保守边界与死规则一致：任一侧含 `or`/`not`（`Opaque`）⇒ 不报。
fn validate_lowering_overlap(m: &IsaModel, idx: &DeclIndex, d: &mut Diags) {
    for (op, rules) in m.lowering_by_op() {
        let features: Vec<_> = rules
            .iter()
            .map(|r| template_features(m, &r.insts, lowering_width_hint(r)).ok())
            .collect();
        let mut domains: Vec<super::pred::RuleDomain> = Vec::with_capacity(rules.len());
        for r in &rules {
            // 谓词解析错误已由 `validate_lowering_all` 逐条报过，这里静默跳过。
            let pred = match &r.when {
                None => None,
                Some(v) => super::pred::parse(v).ok(),
            };
            domains.push(super::pred::domain_of(pred.as_ref()));
        }
        for (j, dj) in domains.iter().enumerate() {
            for (i, di) in domains[..j].iter().enumerate() {
                let (Some(fi), Some(fj)) = (&features[i], &features[j]) else {
                    continue; // 解析错误由普通校验报告。
                };
                if (super::pred::subsumes(di, dj) && fi.subsumes(fj))
                    || (super::pred::subsumes(dj, di) && fj.subsumes(fi))
                {
                    continue; // 包含关系：死规则或合法的特化 + 回退。
                }
                if super::pred::overlaps(di, dj) {
                    // 用**独立诊断码**：`push_anchored` 会按消息前缀判成 `DSL-LOWER`，
                    // 那样严格档的结论就和普通 lowering 诊断混在一起了。
                    let text = format!(
                        "[[lower.{op}]]: 第 {} 条与第 {} 条规则的取值域相交（部分重叠）——\
                         裁决序里前者先命中；若本意是「特化 + 兜底」，确认后者的 when 没写窄，\
                         否则请用 priority 明确让谁赢",
                        i + 1,
                        j + 1
                    );
                    let a = idx.anchor(&text);
                    d.push("DSL-OVERLAP", a.line, a.col, text);
                }
            }
        }
    }
}

/// `[[lower.<终结 op>]]` 的 `when` / `priority` 与兜底约束。
///
/// 终结 `when` 的属性从分支条件的直接 `Icmp` 定义推导（见 codegen lowering）：
/// `cond` / `rs1_width` / `cmp_width` / `rs2_width` / `iconst`。未知属性会让谓词
/// 恒为假、序列永不命中，因此这里与 op 规则一样在编译期拒绝。
fn validate_terms(m: &IsaModel) -> Result<(), String> {
    const TERM_ATTRS: &[&str] = &["cond", "rs1_width", "rs2_width", "cmp_width", "iconst"];
    let Some(lower) = m.lower_terms.as_ref() else {
        return Ok(());
    };
    for (op, seqs) in lower {
        let mut fallbacks = 0usize;
        for (i, s) in seqs.iter().enumerate() {
            let path = format!("[[lower.{op}]] #{}", i + 1);
            if let Some(w) = &s.when {
                if op != "Br" && op != "BrCmp" {
                    return Err(format!(
                        "{path}.when: 只有 `Br`/`BrCmp` 支持终结谓词（`{op}` 没有分支条件）"
                    ));
                }
                let pred = super::pred::parse(w).map_err(|e| format!("{path}.when: {e}"))?;
                let mut attrs = Vec::new();
                super::pred::attrs_of(&pred, &mut attrs);
                for a in &attrs {
                    if !TERM_ATTRS.contains(&a.as_str()) {
                        return Err(format!(
                            "{path}.when: 未知终结属性 '{a}'（可用：{}）",
                            TERM_ATTRS.join("/")
                        ));
                    }
                }
            } else {
                fallbacks += 1;
            }
        }
        if fallbacks > 1 {
            return Err(format!(
                "[[lower.{op}]]: 无 `when` 的兜底序列最多一条（当前 {fallbacks} 条）"
            ));
        }
        if op == "BrCmp" && fallbacks == 0 {
            return Err(
                "[[lower.BrCmp]]: 必须保留一条无 `when` 的兜底序列——融合时 Icmp 已被跳过，\
                 不能回落到普通 Br 路径"
                    .into(),
            );
        }
    }
    Ok(())
}

// ─────────────────────────── [[vectors]] ───────────────────────────

/// `[[vectors]]` 校验（v19 V3）：**形态**合法性与定宽字长。
///
/// 只判定"这条向量写得对不对"（结构）：
///
/// - 至少要给 `asm` 或 `bytes`；`asm` + `bytes` + `error` 三者同给是**歧义**
///   （既说应当成功又说应当失败）→ 报错；
/// - `bytes` 非空、每个元素 `0..=255`（TOML 整数，超界报出下标与原值）；
/// - 没有 `asm` 的向量是**解码负向**，`error` 只接受 `"DECODE"`；有 `asm` 时 `error`
///   是错误消息子串，不接受空串；
/// - `partial` 只与 `bytes` + `error = "DECODE"` 同用且 > 0；
/// - 定宽谱（`[encoding].kind = "fixed"` 且给了 `bits`）里 `bytes` 长度必须等于字长
///   ——变长/混合谱不猜长度；
/// - **同一条 `asm` 给出两种期望字节** → 报错（复制粘贴改一半的典型事故）；完全相同的
///   重复**允许**（`isa/x86.toml` 有一条历史记录：两种编码合并后逐字节相同）。
///
/// **内容**（这条文本真能编出这些字节吗）不在这里判——那是生成用例的职责
/// （`__spec_tests` 里跑，或 `forge-isa test` 真编译一次）。这里挡的是"写坏的向量"，
/// 不是"写错的字节"：后者要执行才可能知道。
fn validate_vectors(m: &IsaModel) -> Result<(), String> {
    if m.vectors.is_empty() {
        return Ok(());
    }
    let fixed_len: Option<usize> = match m.encoding.kind {
        EncodingKind::Fixed => m.encoding.bits.map(|b| (b as usize).div_ceil(8)),
        _ => None,
    };
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for (i, v) in m.vectors.iter().enumerate() {
        let at = format!("[[vectors]] 第 {} 条", i + 1);
        let (has_asm, has_bytes) = (v.asm.is_some(), v.bytes.is_some());
        if !has_asm && !has_bytes {
            return Err(format!("{at}：至少要有 `asm` 或 `bytes`"));
        }
        if has_asm && has_bytes && v.error.is_some() {
            return Err(format!(
                "{at}：`asm` + `bytes` + `error` 三者同给有歧义——正向向量不写 `error`，负向向量不写 `bytes`（解码负向除外，它没有 `asm`）"
            ));
        }
        if let Some(bs) = &v.bytes {
            if bs.is_empty() {
                return Err(format!("{at}：`bytes` 不能是空数组"));
            }
            for (k, b) in bs.iter().enumerate() {
                if !(0..=255).contains(b) {
                    return Err(format!(
                        "{at}：`bytes[{k}]` = {b} 不是字节（允许 0..=255，可写十六进制如 0x48）"
                    ));
                }
            }
            // 定宽字长只对**必须成整条指令**的向量成立：解码负向常常**故意**给截断的输入
            //（`bytes = [0x13]` 测"短输入必须被拒"），那里不查长度。
            let expect_full = v.error.as_deref() != Some("DECODE");
            if expect_full
                && let Some(w) = fixed_len
                && bs.len() != w
            {
                return Err(format!(
                    "{at}：定宽谱 `[encoding].bits` = {} 位 ⇒ 一条指令 {w} 字节，但 `bytes` 给了 {} 字节",
                    m.encoding.bits.unwrap_or(0),
                    bs.len()
                ));
            }
        }
        match (&v.error, has_asm) {
            (Some(e), false) => {
                if e != "DECODE" {
                    return Err(format!(
                        "{at}：没有 `asm` 的向量是**解码负向**，`error` 只接受 \"DECODE\"（给的是 `{e}`）——要断言编码失败请写 `asm`"
                    ));
                }
            }
            (Some(e), true) => {
                if e.is_empty() {
                    return Err(format!(
                        "{at}：`error` 不能是空串（它是错误消息里的稳定子串）"
                    ));
                }
            }
            (None, _) => {}
        }
        if let Some(p) = v.partial {
            if !has_bytes || has_asm || v.error.as_deref() != Some("DECODE") {
                return Err(format!(
                    "{at}：`partial` 只与 `bytes` + `error = \"DECODE\"` 同用（它钉 `decode_partial` 吃掉的字节数）"
                ));
            }
            if p == 0 {
                return Err(format!("{at}：`partial` 必须 > 0（吃掉 0 字节不算解码）"));
            }
        }
        // **冲突**才算错：同一条汇编文本给了两种期望字节（复制粘贴改一半的典型事故）。
        // 完全相同的重复是**允许**的——`isa/x86.toml` 里就有一条历史记录：
        // `mov RAX, RBX` 两种编码合并后逐字节相同，原表刻意留了两条并注明"真重复"。
        if let Some(asm) = &v.asm
            && let Some(bs) = &v.bytes
        {
            let hex = bs
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(",");
            if let Some(prev) = seen.insert(asm.clone(), hex.clone())
                && prev != hex
            {
                return Err(format!(
                    "{at}：`{asm}` 这段文本已经有了期望字节 [{prev}]，这里又给 [{hex}]——同一条文本不能有两种期望"
                ));
            }
        }
    }
    Ok(())
}

// ─────────────────────────── [encoding] ───────────────────────────

/// `[encoding]` 校验（v18 S4 宽度三态）。
///
/// 三态各自的**必填/禁用**关系必须在编译期钉死，否则"声明了却不生效"这类错
/// 会在几层之后才浮现：
///
/// - `fixed`：`bits` > 0（写了 0 就是写错）；`widths`/`max_len` 不适用（写了就是写错了）。
///   **`[encoding]` 整个省略**（= 缺省 `kind = "fixed"` 且无 `bits`）是合法的骨架文档——
///   字长由生成期 `inst_bytes()` 明确报错，不在解析期拦。
/// - `mixed`：`widths` 必填非空、每项 > 0、去重后至少一项；`bits`（缺省字长）可省；
///   每条指令的 `width`（若给）必须落在 `widths` 里；
/// - `prefix_scan`：`max_len` 可省（缺省 15），必须 > 0；`bits`/`widths` 不适用；
/// - 无论哪种：指令的 `width`（若给）> 0，且 `fixed` 下必须等于 `bits`
///   （显式重复允许，写别的值就是写错了）。
mod conventions;
mod insts_lowering;
mod meta_regs;
mod operands_forms;

use conventions::*;
use insts_lowering::*;
use meta_regs::*;
use operands_forms::*;

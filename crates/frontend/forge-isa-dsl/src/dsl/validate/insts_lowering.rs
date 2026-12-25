//! `[inst.*]`、引用解析与 `[lower.*]` 排序/完整性校验。
use super::*;

// ──────────────────── [inst.<名>] ────────────────────

/// 一条角色声明在"唯一性"检查里的身份：**(寄存器类限定, 指令名)**。
type RoleOwner<'a> = (Option<crate::dsl::model::RoleClass>, &'a str);

/// 逐条收集：角色唯一性 + 重名（整表层）各报一次，然后**每条指令**各报一条。
///
/// 重名诊断由 `DeclIndex` 自动附注"同名声明也出现在 行:列"（S1 新增能力）。
/// **搬运族的宽度体检**（v20 V8）：`data_width` 只能写在**纯搬运**指令上
/// （一个目的槽 + 一个来源槽）。判定只有一处实现——`moves::MoveTable::collect`，
/// 这里只是把它的错误搬成诊断（免得"写了 `data_width` 却不生效"要等到生成期才炸）。
pub(super) fn validate_move_widths(m: &IsaModel, idx: &DeclIndex, d: &mut Diags) {
    let Ok(infos) = crate::dsl::codegen::collect_inst_infos(m) else {
        return; // 更基础的错误（槽引用/编码键）已在别处报过
    };
    if let Err(msg) = crate::dsl::codegen::moves::MoveTable::collect(&infos) {
        d.push_anchored(idx, &msg);
    }
}

pub(super) fn validate_instructions_all(m: &IsaModel, idx: &DeclIndex, d: &mut Diags) {
    // 角色唯一性（v18 S9；v20 A6 加类轴；v20 V8 去掉宽度轴）：键是 **(角色, 类限定)**——
    // 有类语义的角色（`roles = [{ role = "callee_save", class = "fpr" }]`）靠 `class`
    // 区分（arm64 的帧内保存：GPR 走 STURX、FPR 走 STURD）；类限定为空 = 裸声明，
    // 仍旧全 ISA 唯一。**宽度不再是角色的一部分**（搬运族改由指令的 `data_width`
    // 派生，见 `dsl/codegen/moves.rs`）。
    let mut role_owner: std::collections::BTreeMap<Role, Vec<RoleOwner<'_>>> = Default::default();
    for inst in &m.instructions {
        for r in &inst.roles {
            role_owner
                .entry(r.role())
                .or_default()
                .push((r.class(), inst.name.as_str()));
        }
    }
    for (role, owners) in &role_owner {
        for (i, (class, name)) in owners.iter().enumerate() {
            for (oclass, oname) in &owners[i + 1..] {
                if class == oclass {
                    d.push_anchored(
                        idx,
                        &format!(
                            "[inst.{name}]: 角色 \"{role}\" 与 {oname} 冲突——\
                             同角色同类限定只能有一条声明（不同寄存器类请写 `class`；\
                             搬运族的宽度不写在角色上，见指令的 `data_width`）"
                        ),
                    );
                }
                // **类轴不构成歧义**：裸声明 = "两类都能用"（`role_name_for_class`
                // 只在类限定命中时优先），所以"裸声明 + 类限定声明"是**合法**组合——
                // arm64 的 `STURX`（裸）+ `STURD`（`class = "fpr"`）正是这个形状。
                // 同一类的两条（上面那条）才是冲突。
            }
        }
    }

    let mut seen = BTreeSet::new();
    for inst in &m.instructions {
        if !seen.insert(inst.name.clone()) {
            // 重复声明：诊断落在**后出现**的那一处，并附注首次声明（索引里的同名位置）。
            d.push_duplicate(
                idx,
                &format!(
                    "[inst.{}]: duplicate instruction name '{}'",
                    inst.name, inst.name
                ),
            );
        }
    }
    for inst in &m.instructions {
        if let Err(msg) = check_instruction(m, inst) {
            // 声明索引已登记展开行的位置与宏来源，保留实例名才能定位具体变体。
            d.push_anchored(idx, &msg);
        }
    }
}

/// 单条指令的全部校验（原 `validate_instructions` 的循环体）。
pub(super) fn check_instruction(m: &IsaModel, inst: &Instruction) -> Result<(), String> {
    if let Some(f) = &inst.form
        && !form_exists(m, f)
    {
        return Err(format!(
            "[inst.{}]: form '{f}' is not declared in [form.<名字>]{}",
            inst.name,
            hint(f, m.forms.iter().map(|x| x.name.as_str()))
        ));
    }
    // `reloc` 的取值域由 `validate_relocs` 校验（名字须在 [asm.reloc.<名>] 表里）
    let asm = inst.asm.clone();
    if asm.trim().is_empty() {
        return Err(format!("[inst.{}]: asm must not be empty", inst.name));
    }
    // 操作数声明（asm 占位符内联）：解析 + 槽存在/角色合法/序号连续校验
    let (uses, _) = super::codegen::parse_asm_decl(
        &asm,
        inst.ops.as_deref(),
        &inst.name,
        &m.variant_param_names(),
    )?;
    for op in &uses {
        if !slot_exists(m, &op.slot) {
            return Err(format!(
                "[inst.{}]: operand slot '{}' is not declared in [operand.<名字>]{} (asm '{}')",
                inst.name,
                op.slot,
                hint(&op.slot, m.operand_slots.iter().map(|s| s.name.as_str())),
                asm
            ));
        }
        if let Some(slot) = m.operand_slots.iter().find(|s| s.name == op.slot)
            && let (Some(r), Some(allowed)) = (op.role, slot.roles)
        {
            // 槽声明的角色是**一个** `OperandRole`：`inout` 涵盖 in/out（读改写能力的
            // 超集），`in` 槽仅 in、`out` 槽仅 out。
            let ok = match allowed {
                OperandRole::InOut => true,
                OperandRole::In => r == OperandRole::In,
                OperandRole::Out => r == OperandRole::Out,
            };
            if !ok {
                return Err(format!(
                    "[inst.{}]: operand role {:?} not allowed by slot '{}' roles {allowed:?}",
                    inst.name, r, op.slot
                ));
            }
        }
    }
    // 定宽（opcode_field 存在）要求操作数数量 ≤ operand_fields。
    // 键取 form 预设 ⊕ 指令级覆盖（与 codegen 的 `EncKeys::over` 同语义）。
    let preset = inst
        .form
        .as_ref()
        .and_then(|n| m.forms.iter().find(|f| &f.name == n))
        .map(|f| f.keys.clone())
        .unwrap_or_default();
    let enc = inst.enc.over(&preset);
    // 每个元数据槽都必须由这条指令的重定位声明消费，避免生成后静默丢失符号。
    for op in &uses {
        if m.operand_slots
            .iter()
            .any(|s| s.name == op.slot && s.is_marker())
            && !inst
                .reloc
                .as_deref()
                .and_then(|name| m.reloc.iter().find(|r| r.name == name))
                .is_some_and(|r| r.operand.as_deref() == Some(op.slot.as_str()))
        {
            return Err(format!(
                "[inst.{}]: marker operand {} requires its own relocation",
                inst.name, op.slot
            ));
        }
    }
    let is_fixed = enc.opcode_field.is_some();
    if is_fixed {
        let of_len = enc.operand_fields.as_ref().map(|f| f.len()).unwrap_or(0);
        let encoded_uses: Vec<_> = uses
            .iter()
            .filter(|op| {
                m.operand_slots
                    .iter()
                    .find(|s| s.name == op.slot)
                    .is_none_or(|s| !s.is_marker())
            })
            .collect();
        if encoded_uses.len() > of_len {
            return Err(format!(
                "[inst.{}]: {} operands exceed operand_fields count {}",
                inst.name,
                encoded_uses.len(),
                of_len
            ));
        }
        // 多字段落点的操作数：`operand_fields` 里写的是**首字段**（其余字段由槽的
        // `fields` 声明）——写别的会让"表单说的落点"与"槽摊开的落点"不一致。
        if let Some(ofs) = enc.operand_fields.as_ref() {
            for (i, op) in encoded_uses.iter().enumerate() {
                let Some(slot) = m.operand_slots.iter().find(|s| s.name == op.slot) else {
                    continue;
                };
                let Some(sfields) = &slot.fields else {
                    continue;
                };
                if ofs.get(i).map(String::as_str) != sfields.first().map(String::as_str) {
                    return Err(format!(
                        "[inst.{}]: 操作数 {i} 的槽 '{}' 是多字段落点（{:?}），\
                         operand_fields[{i}] 必须写首字段 '{:?}'（当前 {:?}）",
                        inst.name,
                        op.slot,
                        sfields,
                        sfields.first(),
                        ofs.get(i)
                    ));
                }
            }
        }
    }
    if let Some(fields) = &inst.fields
        && is_fixed
    {
        for k in fields.keys() {
            if !m.conventions.bitfields.contains_key(k) {
                return Err(format!(
                    "[inst.{}]: fixed field '{k}' is not declared in [conventions.bitfields]",
                    inst.name
                ));
            }
        }
    }
    // 编码信息下限：至少要有一个**编码来源**（`opcode`/`fields`，或任一变长编码键）。
    // 原先只对 `族变体（更早的机制）` 变体检查；S2c 统一机制后族/模板/指令同一套，故对所有
    // 指令生效——什么都不编码的指令会生成"空编码臂"，是静默错。
    // 注意 `opcode_field`/`operand_fields`/`prefix`/`opsize`/`rex_w` 只是**修饰**：
    // 只有它们（form 预设给的）而没有主编码，仍属缺编码信息。
    let has_enc = inst.opcode.is_some()
        || inst.fields.is_some()
        || enc.opcode_reg.is_some()
        || enc.imm.is_some()
        || enc.escape.is_some()
        || enc.modrm.is_some()
        || enc.modrm_fixed.is_some()
        || enc.vex.is_some()
        || enc.evex.is_some();
    if !has_enc {
        return Err(format!(
            "[inst.{}]: 指令缺少编码信息——至少要给 `opcode`/`fields`，\
             或 `opcode_reg`/`modrm`/`vex`/`evex`/`imm` 之一",
            inst.name
        ));
    }
    Ok(())
}

// ──────────────────────── [[lower.<op>]] ────────────────────────

/// 全部指令名（含 `[family.<名>]` 展开出的实例——展开发生在解析期，此处看到的
/// 就是完整指令表）。lowering/pattern/emit 模板行首可引用其任一。
pub(super) fn declared_names(m: &IsaModel) -> BTreeSet<String> {
    m.instructions.iter().map(|i| i.name.clone()).collect()
}

/// 引用名全集 = 指令名 ∪ 各指令声明的 `ref`。lowering/pattern/emit 行首必须命中其一。
pub(super) fn declared_refs(m: &IsaModel) -> BTreeSet<String> {
    let mut out = declared_names(m);
    for i in &m.instructions {
        if let Some(r) = &i.reference {
            out.insert(r.clone());
        }
    }
    out
}

/// `ref` 校验：非空、不与指令名冲突（`ref` 与指令名同池——都是 lowering 行首的引用名）。
pub(super) fn validate_references(m: &IsaModel) -> Result<(), String> {
    let names = declared_names(m);
    for i in &m.instructions {
        let Some(r) = &i.reference else { continue };
        if r.trim().is_empty() {
            return Err(format!("[inst.{}]: ref 不能为空", i.name));
        }
        if names.contains(r) {
            return Err(format!(
                "[inst.{}]: ref '{r}' 与指令名冲突（引用名与指令名同池）",
                i.name
            ));
        }
    }
    Ok(())
}

/// `[[lower.<op>]]` 校验（逐条收集 + 死规则检测）。
///
/// 历史状态：本函数只查 `op`/`insts` 非空（14 行），于是三类写错**静默通过**：
/// 1. 助记符打错 → 直到 codegen 才报，且消息无位置；
/// 2. 占位符打错（`{iconst_lo}` 少 `12`）→ 落 fallback 装成字面量 0，
///    生成能编译但语义错的代码；
/// 3. `when` 属性名打错 → `pred::eval` 对未知属性返回 false，规则**永不命中**，
///    既不报错也不生效（最难查的一类）。
///
/// 现在三类都在编译期拒绝，另加同 op 完全重复规则检测；S1 起**逐条收集**。
pub(super) fn validate_lowering_all(m: &IsaModel, idx: &DeclIndex, d: &mut Diags) {
    let refs = declared_refs(m);
    let ph = match crate::dsl::codegen::placeholder::PlaceholderTable::from_model(m) {
        Ok(ph) => ph,
        Err(e) => {
            d.push_anchored(idx, &e);
            return;
        }
    };
    // `when` 可用属性 = 核心属性 + `[pred.<名>]` 名（v18 S3f）
    let pred_attrs = m.pred_attr_names();
    // (op, 规范化 when, insts) → 首次出现的下标；用于重复检测
    let mut seen: std::collections::HashMap<(String, String, Vec<String>), usize> =
        std::collections::HashMap::new();
    for (i, l) in m.lowering.iter().enumerate() {
        if l.op.as_str().trim().is_empty() {
            d.push_anchored(idx, &format!("[[lower.{}]]: op 名不能为空", l.op));
            continue;
        }
        // 展开后每条规则只有一个 op（`expand_ops` 在解析期完成）；名单写法在这里
        // 只会出现于"解析未展开"的直接构造（测试），故用 name() 取首个即够。
        let path = format!("[[lower.{}]]", l.op.as_str());
        if l.insts.is_empty() {
            d.push_anchored(idx, &format!("{path}: insts must not be empty"));
            continue;
        }
        if let Err(msg) = validate_inst_lines(&path, &l.insts, &refs, &[], &ph) {
            d.push_anchored(idx, &msg);
        }
        let when_key = match &l.when {
            None => String::new(),
            Some(v) => match super::pred::parse(v) {
                Err(e) => {
                    d.push_anchored(idx, &format!("{path}.when: {e}"));
                    continue;
                }
                Ok(p) => {
                    let mut attrs = Vec::new();
                    super::pred::attrs_of(&p, &mut attrs);
                    let mut ok = true;
                    for a in &attrs {
                        if !pred_attrs.iter().any(|x| x == a) {
                            d.push_anchored(
                                idx,
                                &format!(
                                    "{path}.when: 未知属性 '{a}'（可用：{}）——未知属性恒为假，规则永不命中",
                                    pred_attrs.join("/")
                                ),
                            );
                            ok = false;
                        }
                    }
                    if !ok {
                        continue;
                    }
                    format!("{p:?}")
                }
            },
        };
        let key = (l.op.as_str().to_string(), when_key, l.insts.clone());
        if let Some(first) = seen.insert(key, i) {
            d.push_anchored(
                idx,
                &format!("{path}: 与 #{first} 完全重复（同 op、同 when、同 insts）——删掉一条"),
            );
        }
    }
    collect(d, idx, validate_lowering_order(m));
    collect(
        d,
        idx,
        super::codegen::lowering::validate_fixed_sequences(m),
    );
    collect(d, idx, super::codegen::label_sequence::validate(m));
}

/// 死规则检测：按**裁决序**（`IsaModel::lowering_by_op`）逐对判断前序规则是否
/// 已覆盖后序规则的全部取值域。
///
/// 意义：排序改为按特异性裁决后，"被前面更宽的规则完全吃掉"就成了纯粹的作者
/// 错误（写了永不生效的规则）。判定域是每属性的闭区间集合（`eq/ne/lt/le/gt/ge/in`
/// 都能归一化），含 `or`/`not` 的规则记为 Opaque 并跳过——保守，宁可漏报也不误报。
pub(super) fn validate_lowering_order(m: &IsaModel) -> Result<(), String> {
    for (op, rules) in m.lowering_by_op() {
        let features = rules
            .iter()
            .map(|r| template_features(m, &r.insts, lowering_width_hint(r)))
            .collect::<Result<Vec<_>, _>>()?;
        let mut domains: Vec<super::pred::RuleDomain> = Vec::with_capacity(rules.len());
        for r in &rules {
            let pred = match &r.when {
                None => None,
                Some(v) => Some(super::pred::parse(v).map_err(|e| format!("[[lower.{op}]]: {e}"))?),
            };
            domains.push(super::pred::domain_of(pred.as_ref()));
        }
        for (j, dj) in domains.iter().enumerate() {
            for (i, di) in domains[..j].iter().enumerate() {
                if super::pred::subsumes(di, dj) && features[i].subsumes(&features[j]) {
                    return Err(format!(
                        "[[lower.{op}]]: 第 {} 条规则是死规则——裁决序里排在它前面的规则\
                         已覆盖它的全部取值域（priority 降 / 谓词叶子数降 / 声明序升）。\
                         删掉它，或给它更高的 priority",
                        j + 1
                    ));
                }
            }
        }
    }
    Ok(())
}

/// 校验一段发射模板行：助记符已声明 + 占位符已知。`extra_known` 是额外允许
/// 的 `{...}` token（pattern 的叶变量，codegen 会改写成 `{N}` 编号操作数）。
pub(super) fn validate_inst_lines(
    path: &str,
    insts: &[String],
    refs: &BTreeSet<String>,
    extra_known: &[String],
    ph: &crate::dsl::codegen::placeholder::PlaceholderTable,
) -> Result<(), String> {
    for t in insts {
        let trimmed = t.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        // `{out} = INST …` 的 lhs 仅文档性，取 `=` 右侧
        let rhs = trimmed.split_once('=').map_or(trimmed, |(_, r)| r.trim());
        let head = rhs.split_whitespace().next().unwrap_or("");
        if !head.starts_with('@') && !refs.contains(head) {
            return Err(format!(
                "{path}: insts 引用了未声明的指令/别名 '{head}'{}（行: {trimmed}）",
                hint(head, refs.iter().map(String::as_str))
            ));
        }
        for tok in placeholder_tokens(trimmed) {
            let known = crate::dsl::codegen::placeholder::is_known(ph, &tok)
                || extra_known.iter().any(|k| k == &tok);
            if !known {
                return Err(format!("{path}: 未知占位符 '{tok}'（行: {trimmed}）"));
            }
        }
    }
    Ok(())
}

// ──────────────────────── 树型匹配 ────────────────────────

/// `树型匹配` 校验：匹配树解析 / Opcode 合法性（禁 payload 与特判 op）/
/// 叶变量唯一 / insts 模板 / when 属性名。
pub(super) fn validate_patterns(m: &IsaModel) -> Result<(), String> {
    let refs = declared_refs(m);
    let ph = crate::dsl::codegen::placeholder::PlaceholderTable::from_model(m)?;
    for p in m.pattern.iter() {
        let path = format!("[[lower.{}]]", p.name.as_deref().unwrap_or("<op>"));
        let tree =
            super::match_tree::parse(&p.r#match).map_err(|e| format!("{path}.match: {e}"))?;

        // Opcode 合法性：仅单元变体可作匹配节点——Copy/Nop 在 forward 循环
        // pattern 分发之前就被 continue 特判。Icmp/Fcmp 的条件码在 immediate
        // 通道，已支持的匹配可经 `when` 的 `cond` 属性读取子树比较条件码；
        // 未知名交给 codegen `Opcode::#name` 报错。
        let mut ops = Vec::new();
        super::match_tree::op_names(&tree, &mut ops);
        for op in &ops {
            if matches!(op.as_str(), "Copy" | "Nop") {
                return Err(format!(
                    "{path}.match: Op '{op}' 不能作模式节点（被 forward 循环特判）"
                ));
            }
        }

        // 叶变量：非空 + 唯一（重复变量会让 {名字}→{N} 改写歧义）。
        let mut vars = Vec::new();
        super::match_tree::leaf_vars(&tree, &mut vars);
        if vars.is_empty() {
            return Err(format!("{path}.match: 匹配树没有叶变量（纯常量树无意义）"));
        }
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for v in &vars {
            if !seen.insert(v) {
                return Err(format!("{path}.match: 叶变量 '{v}' 重复出现"));
            }
        }

        // insts 非空 + 助记符 declared + 占位符已知（叶变量视为 {N} 改写后的编号操作数）。
        if p.insts.is_empty() {
            return Err(format!("{path}: insts must not be empty"));
        }
        let extra: Vec<String> = vars.iter().map(|v| format!("{{{v}}}")).collect();
        validate_inst_lines(&path, &p.insts, &refs, &extra, &ph)?;

        // when 属性名 ∈ 核心属性 ∪ [pred.<名>]（与 lowering 一致——未知属性恒假，模式永不命中）。
        if let Some(w) = &p.when {
            let pred = super::pred::parse(w).map_err(|e| format!("{path}.when: {e}"))?;
            let mut attrs = Vec::new();
            super::pred::attrs_of(&pred, &mut attrs);
            let known = m.pred_attr_names();
            for a in &attrs {
                if !known.iter().any(|x| x == a) {
                    return Err(format!(
                        "{path}.when: 未知属性 '{a}'（可用：{}）",
                        known.join("/")
                    ));
                }
            }
        }
    }

    // 死模式检测（v18 S5c）：**匹配树结构相同**的两个模式，若裁决序里靠前的那个
    // `when` 覆盖靠后的那个，后者永远轮不到（写了既不报错也不生效）。
    // 只在结构相同时判定——不同树之间的覆盖关系不做推断（保守：宁可漏报不误报）。
    let order = m.pattern_order()?;
    let mut trees: Vec<super::match_tree::MatchNode> = Vec::with_capacity(order.len());
    let mut domains: Vec<super::pred::RuleDomain> = Vec::with_capacity(order.len());
    let mut features = Vec::with_capacity(order.len());
    for &i in &order {
        let p = &m.pattern[i];
        let tree = super::match_tree::parse(&p.r#match)?;
        let mut vars = Vec::new();
        super::match_tree::leaf_vars(&tree, &mut vars);
        let templates = rewrite_pattern_templates(&p.insts, &vars);
        features.push(template_features(m, &templates, pattern_width_hint(p))?);
        trees.push(tree);
        let pred = match &p.when {
            None => None,
            Some(v) => Some(super::pred::parse(v)?),
        };
        domains.push(super::pred::domain_of(pred.as_ref()));
    }
    for (j, &pj) in order.iter().enumerate() {
        for (di, &pi) in order[..j].iter().enumerate() {
            if trees[di] == trees[j]
                && super::pred::subsumes(&domains[di], &domains[j])
                && features[di].subsumes(&features[j])
            {
                return Err(format!(
                    "[[lower.{}]] 是死模式——裁决序里靠前的 [[lower.{}]]                      （同一匹配树，priority 降 / Op 节点数降 / when 叶子数降 / 声明序升）                     已覆盖它的全部取值域。删掉它，或给它更高的 priority",
                    m.pattern[pj].name.as_deref().unwrap_or("<op>"),
                    m.pattern[pi].name.as_deref().unwrap_or("<op>")
                ));
            }
        }
    }
    Ok(())
}

/// 抽出模板里的 `{…}` token（含花括号）。
pub(super) fn placeholder_tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{'
            && let Some(end) = line[i..].find('}')
        {
            out.push(line[i..i + end + 1].to_string());
            i += end + 1;
            continue;
        }
        i += 1;
    }
    out
}

// ───────────────────────── [machine] ─────────────────────────

pub(super) fn validate_abi(m: &IsaModel) -> Result<(), String> {
    // v20 A5-3：`[abi]` 整节已删除（参数池/返回槽/callee-saved/栈布局归规则 + 绑定/plan，
    // 机器事实归 `[machine]`）——这里只剩与约定无关的机器侧检查。
    // [machine.frame]：sp 必填且非空。
    if let Some(f) = m.machine_frame()
        && f.sp.trim().is_empty()
    {
        return Err("[machine.frame].sp must not be empty".into());
    }
    Ok(())
}

// ───────────────────────── [spill.*] ─────────────────────────

/// `[machine.spill.<模板名>]` 校验（S1：引用名 + `{N}` 占位符 + 基址寄存器名）。
pub(super) fn validate_spill_all(m: &IsaModel, idx: &DeclIndex, d: &mut Diags) {
    let refs = declared_refs(m);
    // 溢出模板只能引用具名编码组或显式值视图，不能凭向量档位虚构物理资源。
    let declared_classes: BTreeSet<String> = m
        .reg
        .iter()
        .flat_map(|(class, group)| std::iter::once(class).chain(&group.views))
        .map(ToString::to_string)
        .collect();
    for (name, s) in &m.spill {
        let cls = s.class.to_string();
        if !declared_classes.contains(&cls) {
            d.push_anchored(
                idx,
                &format!(
                    "[machine.spill.{name}].class: 寄存器类 \"{cls}\" 未声明{}——\
                     必须是已声明的 [reg.<名>] 组名或 views 值视图",
                    hint(&cls, declared_classes.iter().map(String::as_str))
                ),
            );
        }
        for (kind, tpl) in [("load", &s.load), ("store", &s.store)] {
            let path = format!("[machine.spill.{name}].{kind}");
            if tpl.trim().is_empty() {
                d.push_anchored(idx, &format!("{path} must not be empty"));
                continue;
            }
            let first = tpl.split_whitespace().next().unwrap_or("");
            if !refs.contains(first) {
                d.push_anchored(
                    idx,
                    &format!(
                        "{path}: 未知指令引用 '{first}'{}（须是已声明指令名或某条指令的 ref）",
                        hint(first, refs.iter().map(String::as_str))
                    ),
                );
            }
            for ph in placeholder_tokens(tpl) {
                let inner = ph.trim_matches(|c| c == '{' || c == '}');
                if inner.parse::<usize>().is_err() {
                    d.push_anchored(
                        idx,
                        &format!(
                            "{path}: 未知占位符 '{ph}'——spill 模板只接受编号操作数 {{N}}\
                             （{{0}} = 寄存器、{{1}} = 帧偏移）"
                        ),
                    );
                }
            }
        }
        if let Some(base) = &s.base
            && super::register_alloc::named(m, base).is_err()
        {
            d.push_anchored(
                    idx,
                    &format!(
                        "[machine.spill.{name}].base: 物理寄存器名 \"{base}\" 不在任何已声明 [reg.*] 组内"
                    ),
                );
        }
    }
}

//! `[conventions.*]`、立即数函数、伪指令、派生谓词、重定位与条件码校验。
use super::*;

pub(super) fn validate_conventions(m: &IsaModel) -> Result<(), String> {
    let conv = &m.conventions;
    for (name, bf) in &conv.bitfields {
        match (&bf.offset, &bf.width, &bf.pieces) {
            (Some(off), Some(w), None) => {
                if *w == 0 {
                    return Err(format!("[conventions.bitfields.{name}].width must be > 0"));
                }
                // 字侧（offset）无上限——字长是 ISA 数据、由字节数组承载；
                // 只有**单个位域的值宽**受 u64/i64 值表示限制。
                if *w > 64 {
                    return Err(format!(
                        "[conventions.bitfields.{name}].width = {w} 超过值表示上限 64 位\
                         （位域值承载在 u64 常量键与 i64 操作数上；字长本身无上限，\
                         可拆成多个 ≤64 位的域）"
                    ));
                }
                let _ = off;
            }
            (None, None, Some(pieces)) => {
                if pieces.is_empty() {
                    return Err(format!(
                        "[conventions.bitfields.{name}].pieces must not be empty"
                    ));
                }
                // 字位域 [offset, offset+width) 两两不重叠 + 值位域 [shift, shift+width) 两两不重叠
                let mut word_ranges: Vec<(u32, u32)> = Vec::new();
                let mut value_ranges: Vec<(u32, u32)> = Vec::new();
                for (i, p) in pieces.iter().enumerate() {
                    if p.width == 0 {
                        return Err(format!(
                            "[conventions.bitfields.{name}].pieces[{i}].width must be > 0"
                        ));
                    }
                    // 字侧 piece.offset 无上限；值侧 shift+width ≤ 64（值表示上限）。
                    if p.width > 64 || p.shift + p.width > 64 {
                        return Err(format!(
                            "[conventions.bitfields.{name}].pieces[{i}]: width/shift+width 超过值表示上限 64 位\
                             （字长无上限，可拆更多 piece）"
                        ));
                    }
                    if word_ranges
                        .iter()
                        .any(|(s, e)| p.offset < *e && p.offset + p.width > *s)
                    {
                        return Err(format!(
                            "[conventions.bitfields.{name}].pieces: word-bit ranges overlap at piece {i}"
                        ));
                    }
                    if value_ranges
                        .iter()
                        .any(|(s, e)| p.shift < *e && p.shift + p.width > *s)
                    {
                        return Err(format!(
                            "[conventions.bitfields.{name}].pieces: value-bit ranges overlap at piece {i}"
                        ));
                    }
                    word_ranges.push((p.offset, p.offset + p.width));
                    value_ranges.push((p.shift, p.shift + p.width));
                }
            }
            _ => {
                return Err(format!(
                    "[conventions.bitfields.{name}]: declare either {{ offset, width }} or {{ pieces = [...] }}, not both/neither"
                ));
            }
        }
    }
    // 定宽/混合字长 ISA：每个位域必须落在**最宽**指令字内（字宽 = ISA 数据；
    // 历史实现把"定宽 = 32 位"写死在 codegen，超宽位域会被静默移位出字/截断）。
    let widest = match m.encoding.kind {
        EncodingKind::Fixed => m.encoding.bits,
        EncodingKind::Mixed => m.encoding.widths.iter().copied().max(),
        EncodingKind::PrefixScan => None,
    };
    if let Some(bits) = widest {
        for (name, bf) in &conv.bitfields {
            let hi = match &bf.pieces {
                Some(ps) => ps.iter().map(|p| p.offset + p.width).max(),
                None => bf.offset.zip(bf.width).map(|(o, w)| o + w),
            };
            if let Some(hi) = hi
                && hi > bits
            {
                return Err(format!(
                    "[conventions.bitfields.{name}]: 位域最高位 {hi} 超出指令字宽 {bits} 位\
                     （[encoding]；请缩短位域或加宽指令字）"
                ));
            }
        }
    }
    if let Some(modrm) = &conv.modrm
        && m.encoding.kind != EncodingKind::PrefixScan
    {
        for f in [&modrm.reg_field, &modrm.rm_field].into_iter().flatten() {
            if !conv.bitfields.contains_key(f) {
                return Err(format!(
                    "[conventions.modrm]: bitfield '{f}' is not declared in [conventions.bitfields]"
                ));
            }
        }
        let mut seen = BTreeSet::new();
        for b in &modrm.force_disp_base {
            if *b >= 16 {
                return Err(format!(
                    "[conventions.modrm].force_disp_base: {b} out of range (0..=15, REX.X-extended rm)"
                ));
            }
            if !seen.insert(*b) {
                return Err(format!(
                    "[conventions.modrm].force_disp_base: duplicate {b}"
                ));
            }
        }
    }
    if let Some(ps) = &conv.prefix_scan {
        super::prefix::validate(m)?;
        for (i, e) in ps.iter().enumerate() {
            let path = format!("[conventions.prefix_scan][{i}]");
            if e.byte.is_none() && e.range.is_none() {
                return Err(format!("{path}: entry needs `byte` or `range`"));
            }
            if e.byte.is_some() && e.range.is_some() {
                return Err(format!("{path}: `byte` and `range` are mutually exclusive"));
            }
            if let Some(b) = e.byte
                && b > 0xFF
            {
                return Err(format!("{path}: byte 0x{b:x} exceeds one byte"));
            }
            // `effects` 的取值域由**类型**保证（`PrefixEffect` 的 `Deserialize` 在
            // 解析期就拒未知名字），这里不再维护第二份名单。
        }
    }
    if let Some(mt) = &conv.mem {
        if mt.templates.is_empty() {
            return Err(
                "[conventions.mem]: `templates` 不能为空（第 0 条 = 反汇编渲染形态，不能省）"
                    .into(),
            );
        }
        let mut used_size = false;
        for (k, tpl) in mt.templates.iter().enumerate() {
            let items = super::codegen::mem::parse_mem_template(tpl)
                .map_err(|e| format!("[conventions.mem] templates[{k}]: {e}"))?;
            used_size |= items.iter().any(|it| {
                matches!(
                    it,
                    super::codegen::mem::Item::Comp(super::codegen::mem::Comp::Size)
                )
            });
            super::codegen::mem::validate_mem_template(&items)
                .map_err(|e| format!("[conventions.mem] templates[{k}]: {e}"))?;
        }
        if used_size {
            if mt.size_keywords.is_empty() {
                return Err(
                    "[operand.<mem>]: 模板里用了 `{size}`，必须声明 `size_words`\
                     （它列出这个 ISA 认的尺寸前缀写法，如 [\"qword ptr\", \"dword ptr\"]；\
                     v21 W7 起唯一的声明处）"
                        .into(),
                );
            }
            for kw in &mt.size_keywords {
                if kw.trim().is_empty() {
                    return Err("[operand.<mem>].size_words: 关键字不能为空".into());
                }
                super::codegen::mem::check_literal(kw)
                    .map_err(|e| format!("[operand.<mem>].size_words({kw:?}): {e}"))?;
            }
        }
    }
    validate_imm_fns(conv)?;
    Ok(())
}

/// `[asm.immfn.<名>]` 校验：立即数修饰是**谱声明的数据**，声明侧必须自洽
/// （它决定汇编期怎么认这个写法、算成什么值）。
///
/// 规则（都要求"能说清楚"，否则生成期行为不可预测）：
///
/// - `name` 非空、唯一（诊断名，不参与文本匹配）；
/// - `text` 与 `expr` 各含**恰好一个** `{0}`（`text` 里是内层表达式的位置，
///   `expr` 里是内层值的位置）；
/// - `text` 必须含**至少一个字面 token**——光一个 `{0}` 会吞掉任意表达式
///   （它不是修饰，是通配）；
/// - `text` 的两段与 `expr` 的两段都要能词法化成 token（字面写错当场报，不留到运行期）。
pub(super) fn validate_imm_fns(conv: &Conventions) -> Result<(), String> {
    let Some(defs) = &conv.imm_fn else {
        return Ok(());
    };
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (i, d) in defs.iter().enumerate() {
        let path = format!("[conventions.imm_fn][{i}]");
        if d.name.trim().is_empty() {
            return Err(format!("{path}: name 不能为空"));
        }
        if !seen.insert(d.name.as_str()) {
            return Err(format!("{path}: imm_fn 名字 '{}' 重复", d.name));
        }
        let ctx = format!("[conventions.imm_fn.{}]", d.name);
        // v21 W7：`text` / `texts` 只给一个，且**每条写法**都要自洽。
        let texts = d.all_texts();
        if texts.is_empty() {
            return Err(format!("{ctx}: 必须给 `text` 或 `texts`（同一语义的写法）"));
        }
        if d.text.is_some() && d.texts.is_some() {
            return Err(format!("{ctx}: `text` 与 `texts` 只能给一个"));
        }
        let (epre, epost) = crate::dsl::codegen::asm::split_hole(&d.expr)
            .ok_or_else(|| format!("{ctx}: expr 必须恰好含一个 `{{0}}`（内层值）"))?;
        for t in &texts {
            let (pre, post) = crate::dsl::codegen::asm::split_hole(t)
                .ok_or_else(|| format!("{ctx}: text 必须恰好含一个 `{{0}}`（内层表达式的位置）"))?;
            let pre_toks =
                tokenize(pre.trim()).map_err(|e| format!("{ctx}: text 前段 '{pre}': {e}"))?;
            let post_toks =
                tokenize(post.trim()).map_err(|e| format!("{ctx}: text 后段 '{post}': {e}"))?;
            if pre_toks.is_empty() && post_toks.is_empty() {
                return Err(format!(
                    "{ctx}: text 里没有任何字面——只写 `{{0}}` 会吞掉任意表达式（改写作法的拼写）"
                ));
            }
        }
        tokenize(epre.trim()).map_err(|e| format!("{ctx}: expr 前段 '{epre}': {e}"))?;
        tokenize(epost.trim()).map_err(|e| format!("{ctx}: expr 后段 '{epost}': {e}"))?;
    }
    Ok(())
}

/// `[asm.pseudo.<名>]` 校验（v18 S3e 汇编器伪指令；v20 V10 改 `asm` 声明形态）。
///
/// 伪指令是**汇编期**行为，编译器看不到它的调用点，因此声明侧必须自洽：
///
/// - `name` 是这条声明的**唯一标识**（诊断/变体门用它）：非空、唯一即可——
///   它与写法**无关**（`name = "load_imm"` + `asm = "li {rd}, {imm}"` 合法）；
/// - `asm` 是**写法规范**：必须**字面开头**（分派按模板的前导字面选候选）、
///   占位符之间要有字面分隔；参数表**从 `asm` 派生**（按首次出现序）——没有第二份
///   清单可以漂移；
/// - **分派键**（asm 首段的首词）不得与任何指令模板的前导字面重名（伪指令展开先于
///   指令扫描，重名会把那条指令的写法吃掉）；两条伪指令的 `asm` 也不能完全相同
///   （后者永远命中不到）；
/// - `emit` 非空、每行非空；行首必须**能接到某条指令模板上**（或另一条伪指令的写法、
///   `[meta].directive_prefix` 开头的伪操作），否则那是拼错；
/// - 每行的 `{…}` 必须是 `asm` 声明过的参数（拼错即报），且**每个参数都至少用一次**
///   （没用到的参数几乎总是写错了名字）。
///
/// **判定不按空白切词猜助记符**：v17 起 `asm` 模板可以操作数前置（首"词"是操作数）、
/// 首段可以是多 token 字面（`lock cmpxchg [`），而伪指令的 `emit` 行是**文本**、
/// 里面的 `{参数}` 要到汇编期才被实参替换。所以这里看的是**前导字面的 token**
/// （[`leading_literal`]，用的就是扫描器那份词法 `assembler::tokenize`）：
/// 两边的重叠部分逐 token 相容即算"接得上"，模板以操作数开头（前导为空）则不构成约束。
pub(super) fn validate_pseudos(m: &IsaModel) -> Result<(), String> {
    if m.pseudo.is_empty() {
        return Ok(());
    }
    let ci = matches!(m.meta.mnemonic_case, MnemonicCase::Insensitive);
    // 每条指令模板的**前导字面** token（空 = 模板以操作数占位开头，不对行首构成约束）。
    let leads: Vec<Vec<Tok>> = m
        .instructions
        .iter()
        .map(|inst| leading_literal(&inst.asm))
        .collect();
    let dir_prefix = m.meta.directive_prefix.as_str();
    // 第一遍：name 唯一 + 写法形状 + 分派键的遮蔽/重名。
    let mut parsed: Vec<(Vec<crate::dsl::codegen::asm::NamedSeg>, Vec<String>, String)> =
        Vec::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut seen_asm: BTreeMap<&str, &str> = BTreeMap::new();
    for p in &m.pseudo {
        if p.name.trim().is_empty() {
            return Err("[asm.pseudo.<名>]: name 不能为空".into());
        }
        if !seen.insert(p.name.as_str()) {
            return Err(format!(
                "[asm.pseudo.{}]: 伪指令 name 重复（name 只要求唯一）",
                p.name
            ));
        }
        let segs = crate::dsl::codegen::asm::parse_named_template(&p.asm)
            .map_err(|e| format!("[asm.pseudo.{}]: {e}", p.name))?;
        crate::dsl::codegen::asm::validate_named_template(&segs)
            .map_err(|e| format!("[asm.pseudo.{}]: {e}", p.name))?;
        let key = crate::dsl::codegen::asm::named_dispatch_key(&segs).ok_or_else(|| {
            format!(
                "[asm.pseudo.{}]: asm '{}' 解析不出分派键（首段必须是字面）",
                p.name, p.asm
            )
        })?;
        if leads.iter().any(|l| lead_starts_with_ident(l, &key, ci)) {
            return Err(format!(
                "[asm.pseudo.{}]: 写法 '{}' 的前导字面 '{key}' 与某条指令模板重名——\
                 伪指令展开先于指令扫描，这个写法开头的行会被伪指令吃掉，\
                 那条指令从此装配不到；换个写法",
                p.name, p.asm
            ));
        }
        let norm = p.asm.trim();
        if let Some(prev) = seen_asm.insert(norm, &p.name) {
            return Err(format!(
                "[asm.pseudo.{}] 与 [asm.pseudo.{prev}] 的 asm 完全相同（'{norm}'）——\
                 后者永远命中不到，删一条或改写法",
                p.name
            ));
        }
        let params = crate::dsl::codegen::asm::named_params(&segs);
        parsed.push((segs, params, key));
    }
    let keys: Vec<&str> = parsed.iter().map(|(_, _, k)| k.as_str()).collect();
    // 第二遍：emit 行的可达性与占位符。
    for ((_, params, _), p) in parsed.iter().zip(m.pseudo.iter()) {
        let pseen: BTreeSet<&str> = params.iter().map(|s| s.as_str()).collect();
        if p.emit.is_empty() {
            return Err(format!(
                "[asm.pseudo.{}]: emit 不能为空（至少要展开出一行）",
                p.name
            ));
        }
        let mut used: BTreeSet<String> = BTreeSet::new();
        for line in &p.emit {
            let l = line.trim();
            if l.is_empty() {
                return Err(format!("[asm.pseudo.{}]: emit 里有空行", p.name));
            }
            // 行首判定：伪操作（`directive_prefix` 开头）/ 另一条伪指令的写法（按分派键
            // 整词命中）/ 能接到某条指令模板上。
            let head = l.split_whitespace().next().unwrap_or("");
            let lead = leading_literal(l);
            let reaches_inst = leads.iter().any(|t| lead_compatible(t, &lead, ci));
            let reaches_pseudo = keys.iter().any(|k| {
                if ci {
                    k.eq_ignore_ascii_case(head)
                } else {
                    *k == head
                }
            });
            if !head.starts_with(dir_prefix) && !reaches_pseudo && !reaches_inst {
                return Err(format!(
                    "[asm.pseudo.{}]: emit 行 '{l}' 的开头接不到任何指令模板上，\
                     也不是别的伪指令的写法、也不是 '{dir_prefix}' 开头的伪操作（拼错了？）",
                    p.name
                ));
            }
            for tok in placeholder_tokens(l) {
                let name = tok.trim_start_matches('{').trim_end_matches('}');
                if !pseen.contains(name) {
                    return Err(format!(
                        "[asm.pseudo.{}]: emit 里的 '{{{name}}}' 不是 asm '{}' 里声明过的参数（可用：{}）",
                        p.name,
                        p.asm,
                        params.join(" / ")
                    ));
                }
                used.insert(name.to_string());
            }
        }
        for a in params {
            if !used.contains(a.as_str()) {
                return Err(format!(
                    "[asm.pseudo.{}]: asm 声明的参数 '{a}' 在 emit 里没用到（写错了名字？）",
                    p.name
                ));
            }
        }
    }
    Ok(())
}

/// asm 模板的**前导字面** token：模板里第一个 `{…}` 占位**之前**的全部字面。
///
/// 模板以占位开头（操作数前置）⇒ 空。**不按空白切词**：`fadd.s` 是一个 Ident
/// （词法允许 `.`），`lock cmpxchg [` 是三个 token。
pub(super) fn leading_literal(asm: &str) -> Vec<Tok> {
    tokenize(asm.split('{').next().unwrap_or("")).unwrap_or_default()
}

/// 行首字面 `line` 与模板前导字面 `tpl` **重叠部分逐 token 相容**（任一方是对方的前缀）。
///
/// 与生成物扫描第一步同口径：扫描要求模板前导字面的每个 token 依次匹配输入，而 `emit`
/// 行里 `{参数}` 的位置要到汇编期才有文本，所以只比两边都有的那一段；模板前导为空
/// （操作数前置）或行首就是占位符（无从判定）都算相容——**宁可放过、不误报**。
pub(super) fn lead_compatible(tpl: &[Tok], line: &[Tok], ci: bool) -> bool {
    tpl.iter().zip(line).all(|(a, b)| tok_eq(a, b, ci))
}

/// 模板前导字面的**首个** token 是否就是这个标识符（伪指令按整词命中，这是唯一的遮蔽途径）。
pub(super) fn lead_starts_with_ident(tpl: &[Tok], name: &str, ci: bool) -> bool {
    matches!(tpl.first(), Some(Tok::Ident(s)) if tok_ident_eq(s, name, ci))
}

/// 标识符比较：`mnemonic_case = "insensitive"` 时按扫描器的 `__eat_name` 口径忽略大小写。
pub(super) fn tok_ident_eq(a: &str, b: &str, ci: bool) -> bool {
    if ci {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// token 相等（Ident 在大小写不敏感 ISA 上忽略大小写，其余严格）。
pub(super) fn tok_eq(a: &Tok, b: &Tok, ci: bool) -> bool {
    match (a, b) {
        (Tok::Ident(x), Tok::Ident(y)) => tok_ident_eq(x, y, ci),
        _ => a == b,
    }
}

/// `[pred.<名>]` 校验（v18 S3f 派生谓词属性）。
///
/// 解析期已查过：名称非空/唯一/不与核心属性重名、`expr` 语法合法。这里查语义：
/// **派生只能引用核心属性**（不支持派生引用派生——见 `expand_derives` 的理由），
/// 且 `expr` 里出现的每个属性名都必须是核心属性。
pub(super) fn validate_derives(m: &IsaModel) -> Result<(), String> {
    for d in &m.derive {
        let Some(pred) = m.derived_preds.get(&d.name) else {
            continue;
        };
        let mut attrs = Vec::new();
        super::pred::attrs_of(pred, &mut attrs);
        for a in &attrs {
            if !super::pred::PRED_ATTRS.contains(&a.as_str()) {
                let hint = if m.derive.iter().any(|o| &o.name == a) {
                    "（派生不能引用派生——把这条条件直接写进 expr）"
                } else {
                    ""
                };
                return Err(format!(
                    "[pred.{}] expr: 未知属性 '{a}'{hint}（可用：{}）",
                    d.name,
                    super::pred::PRED_ATTRS.join(" / ")
                ));
            }
        }
    }
    Ok(())
}

/// `[asm.reloc.<名>]` 校验（v21 W8：表头即重定位名）。
///
/// - 表项名非空、唯一（重复表头由 TOML 自身拒绝，这里守内部一致性）；
/// - `operand` 必须已声明且是 `kind = "imm"` 的槽（absolute 的补丁宽度 = 槽宽；
///   pc_relative 的 fixup 落在指令起始，槽只是"这条指令把重定位值承载在哪"）；
/// - 指令的 `reloc = "<名>"` 必须指向已声明表项，且该指令确实有那个槽的操作数。
pub(super) fn validate_relocs(m: &IsaModel) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for r in &m.reloc {
        let relative = r
            .semantics
            .address_is_relative(r.pc_relative)
            .map_err(|error| format!("[asm.reloc.{}]: {error}", r.name))?;
        // 页投影在地址计算之前完成，仅普通相对地址允许；TLS提供者仍拥有其数学语义。
        if r.page_bits >= 64
            || (r.page_bits != 0 && (!relative || r.semantics.tls_kind().is_some()))
        {
            return Err(format!(
                "[asm.reloc.{}]: page_bits requires an ordinary relative address and must be below 64",
                r.name
            ));
        }
        if r.name.trim().is_empty() {
            return Err("[asm.reloc.<名>]: name must not be empty".into());
        }
        if !seen.insert(r.name.clone()) {
            return Err(format!("[asm.reloc.{}]: 重定位名重复", r.name));
        }
        if r.semantics == RelocSemantics::TlsDescriptorCall && r.operand.is_none() {
            return Err(format!(
                "[asm.reloc.{}]: descriptor call requires a marker operand",
                r.name
            ));
        }
        // 有 `operand` = 立即数槽重定位；省略 = 仅给 label 槽的外部引用命名
        //（v27 M6-98，`BL` 的 call26 走这条）。
        if let Some(op) = &r.operand {
            let Some(slot) = m.operand_slots.iter().find(|s| s.name == *op) else {
                return Err(format!(
                    "[asm.reloc.{}]: `operand` 指向的槽 '{op}' 未在 [operand.<名字>] 声明{}",
                    r.name,
                    hint(op, m.operand_slots.iter().map(|s| s.name.as_str()))
                ));
            };
            if slot.kind != OperandKind::Imm {
                return Err(format!(
                    "[asm.reloc.{}]: `operand` 指向的槽 '{op}' 必须是 imm 槽（重定位值要写进\
                     一个数值槽），实际是 {:?}",
                    r.name, slot.kind
                ));
            }
            if r.semantics == RelocSemantics::TlsDescriptorCall && !slot.is_marker() {
                return Err(format!(
                    "[asm.reloc.{}]: descriptor call requires encode = \"marker\"; it has no numeric bit field",
                    r.name
                ));
            }
            if slot.is_marker() && r.via.is_some() {
                return Err(format!(
                    "[asm.reloc.{}]: marker cannot transform a numeric value",
                    r.name
                ));
            }
            if slot.is_marker() && r.semantics != RelocSemantics::TlsDescriptorCall {
                return Err(format!(
                    "[asm.reloc.{}]: numeric relocation semantics cannot use a marker",
                    r.name
                ));
            }
        }
        // v21 W8：`via` 必须指向已声明的立即数修饰（值变换是谱面数据）。
        if let Some(via) = &r.via {
            let known = m
                .conventions
                .imm_fn
                .as_ref()
                .is_some_and(|d| d.iter().any(|f| &f.name == via));
            if !known {
                return Err(format!(
                    "[asm.reloc.{}]: `via` 指向的修饰 '{}' 未在 [asm.immfn.<名>] 声明{}",
                    r.name,
                    via,
                    hint(
                        via,
                        m.conventions
                            .imm_fn
                            .iter()
                            .flatten()
                            .map(|f| f.name.as_str())
                    )
                ));
            }
        }
    }
    for inst in &m.instructions {
        let Some(name) = inst.reloc.as_deref() else {
            continue;
        };
        let Some(def) = m.reloc.iter().find(|r| r.name == name) else {
            return Err(format!(
                "[inst.{}]: reloc '{name}' 未在 [asm.reloc.<名>] 声明（可用：{}）",
                inst.name,
                if m.reloc.is_empty() {
                    "<空>".to_string()
                } else {
                    m.reloc
                        .iter()
                        .map(|r| r.name.as_str())
                        .collect::<Vec<_>>()
                        .join(" / ")
                }
            ));
        };
        let ops = super::codegen::parse_asm_decl(
            &inst.asm,
            inst.ops.as_deref(),
            &inst.name,
            &m.variant_param_names(),
        )?
        .0;
        match &def.operand {
            Some(op) => {
                if !ops.iter().any(|o| o.slot == *op) {
                    return Err(format!(
                        "[inst.{}]: reloc '{name}' 的 `operand` '{op}' 不在该指令的操作数里\
                         （asm '{}'）",
                        inst.name, inst.asm
                    ));
                }
            }
            // 仅命名（v27 M6-98）：必须用在**带 label 槽**的指令上——它是给
            // "这条分支/调用逃逸成外部符号"时的链接器重定位起名字。
            None => {
                let has_label = m
                    .operand_slots
                    .iter()
                    .filter(|s| s.kind == OperandKind::Label)
                    .any(|s| ops.iter().any(|o| o.slot == s.name));
                if !has_label {
                    return Err(format!(
                        "[inst.{}]: reloc '{name}' 没有 `operand`（仅命名形态）⇒ 该指令必须\
                         自带 label 槽（分支/调用），asm '{}'",
                        inst.name, inst.asm
                    ));
                }
            }
        }
    }
    Ok(())
}

/// `[enum.cond]` 校验（v18 S3b 条件码数据化）。
///
/// 这张表同时服务三处（汇编解析名、反汇编渲染名、lowering 的 `{cc}`），因此校验也
/// 三面都盖：
///
/// 1. 键非空、`code` 落在 4 位条件字段内（0..=15）；
/// 2. `ir` 必须是 [`IR_INT_COND_NAMES`] 之一，且**每个 IR 条件只能被映射一次**
///    （否则 `{cc}` 该取哪个编码就没有答案）；
/// 3. **用到 `cond` 槽却没有表** ⇒ 报错（v18 S3b 起不再回退 x86 的 16 项表）；
///    **用到 `{cc}` 却没把 10 个 IR 条件映射全** ⇒ 报错（缺的那个会在运行期
///    静默退化成 0 = 溢出条件，是最难查的一类错）。
pub(super) fn validate_cond(m: &IsaModel) -> Result<(), String> {
    let table = m.conventions.cond.as_ref();
    if let Some(t) = table {
        if t.is_empty() {
            return Err("[enum.cond]: 条件码表不能为空（要么整节不写，要么至少一条）".into());
        }
        let mut owner: BTreeMap<&str, &str> = BTreeMap::new();
        for (name, e) in t {
            if name.trim().is_empty() {
                return Err("[enum.cond]: 条件名不能为空".into());
            }
            if e.code > 15 {
                return Err(format!(
                    "[enum.cond.{name}]: code {} 超出条件字段宽度（4 位，0..=15）",
                    e.code
                ));
            }
            if let Some(ir) = e.ir_condition(name.as_str()) {
                if !IR_INT_COND_NAMES.contains(&ir) {
                    return Err(format!(
                        "[enum.cond.{name}].ir '{ir}' 不是 IR 整数条件名（可用：{}）",
                        IR_INT_COND_NAMES.join(" / ")
                    ));
                }
                if let Some(prev) = owner.insert(ir, name) {
                    return Err(format!(
                        "[enum.cond]: IR 条件 '{ir}' 被 '{prev}' 与 '{name}' 重复映射\
                         （每个 IR 条件只能映射到一个编码）"
                    ));
                }
            }
        }
    }
    // `cond` 槽（汇编侧）需要表
    if table.is_none()
        && let Some(slot) = m.operand_slots.iter().find(|s| s.kind == OperandKind::Cond)
    {
        return Err(format!(
            "[enum.cond]: 操作数槽 '{}' 的 kind = \"cond\" 需要条件码表——\
             声明 [enum.cond]（键 = 本 ISA 汇编可见的条件名）",
            slot.name
        ));
    }
    // `{cc}`（lowering 侧）需要**全部** IR 整数条件
    if m.lowering
        .iter()
        .any(|r| r.insts.iter().any(|s| s.contains("{cc}")))
    {
        let missing: Vec<&str> = IR_INT_COND_NAMES
            .iter()
            .copied()
            .filter(|n| !m.cond_ir_codes().iter().any(|(k, _)| k == n))
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "[[lower.<op>]]: 用了 `{{cc}}`（当前 IR 条件 → 本 ISA 编码）但 [enum.cond] \
                 没把所有 IR 整数条件映射全——缺 {}（每条用 ir = \"<条件名>\" 指出它实现哪个条件）",
                missing.join(" / ")
            ));
        }
    }
    Ok(())
}

// ──────────────────── [operand.<名字>] ────────────────────

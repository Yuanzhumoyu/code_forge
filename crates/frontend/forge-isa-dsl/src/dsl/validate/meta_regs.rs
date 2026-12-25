//! `[encoding]`、`[meta]`、`[reg.*]`、宽度/类型与溢出覆盖校验。
use super::*;

pub(super) fn validate_encoding(m: &IsaModel) -> Result<(), String> {
    let e = &m.encoding;
    if e.default_opsize == Some(0) {
        return Err("[encoding].default_opsize must be > 0".into());
    }
    match e.kind {
        EncodingKind::Fixed => {
            if e.bits == Some(0) {
                return Err("[encoding].bits must be > 0".into());
            }
            if !e.widths.is_empty() {
                return Err(
                    "[encoding].widths 只适用于 kind = \"mixed\"（fixed 只有一个字长，写 bits）"
                        .into(),
                );
            }
            if e.max_len.is_some() {
                return Err(
                    "[encoding].max_len 只适用于 kind = \"prefix_scan\"（fixed 的字长写 bits）"
                        .into(),
                );
            }
        }
        EncodingKind::Mixed => {
            if e.widths.is_empty() {
                return Err(
                    "[encoding].widths 不能为空：kind = \"mixed\" 必须列出允许的字长集（位）"
                        .into(),
                );
            }
            if e.widths.contains(&0) {
                return Err("[encoding].widths 里的字长必须 > 0".into());
            }
            let mut sorted = e.widths.clone();
            sorted.sort_unstable();
            sorted.dedup();
            if sorted.len() != e.widths.len() {
                return Err("[encoding].widths 里有重复字长（同一字长写一次即可）".into());
            }
            if e.max_len.is_some() {
                return Err("[encoding].max_len 只适用于 kind = \"prefix_scan\"".into());
            }
            if let Some(bits) = e.bits
                && !e.widths.contains(&bits)
            {
                return Err(format!(
                    "[encoding].bits ({bits}) 必须也在 widths 里（它是 width 缺省值）"
                ));
            }
        }
        EncodingKind::PrefixScan => {
            if let Some(l) = e.max_len
                && l == 0
            {
                return Err("[encoding].max_len must be > 0".into());
            }
            if e.bits.is_some() {
                return Err(
                    "[encoding].bits 只适用于 kind = \"fixed\"/\"mixed\"（prefix_scan 是逐指令变长）"
                        .into(),
                );
            }
            if !e.widths.is_empty() {
                return Err("[encoding].widths 只适用于 kind = \"mixed\"".into());
            }
        }
    }
    // 逐指令 width
    for inst in &m.instructions {
        let Some(w) = inst.width else { continue };
        if w == 0 {
            return Err(format!("[inst.{}]: width must be > 0", inst.name));
        }
        match e.kind {
            EncodingKind::Fixed => {
                if e.bits.is_none() {
                    return Err(format!(
                        "[inst.{}]: width = {w} 不能替代 [encoding].bits\
                         （kind = \"fixed\" 全 ISA 只有一个字长，请在 [encoding].bits 声明一次）",
                        inst.name
                    ));
                }
                if Some(w) != e.bits {
                    return Err(format!(
                        "[inst.{}]: width {w} 与 [encoding].bits ({}) 不一致\
                         （fixed ISA 只有一个字长）",
                        inst.name,
                        e.bits.unwrap_or(0)
                    ));
                }
            }
            EncodingKind::Mixed => {
                if !e.widths.contains(&w) {
                    return Err(format!(
                        "[inst.{}]: width {w} 不在 [encoding].widths ({:?}) 里",
                        inst.name, e.widths
                    ));
                }
            }
            EncodingKind::PrefixScan => {
                return Err(format!(
                    "[inst.{}]: prefix_scan ISA 不得写 width（字长由前缀扫描决定）",
                    inst.name
                ));
            }
        }
    }
    Ok(())
}

// ─────────────────────────── [meta] ───────────────────────────

pub(super) fn validate_meta(m: &IsaModel) -> Result<(), String> {
    let name = &m.meta.name;
    if !is_valid_meta_name(name) {
        return Err(format!(
            "[meta].name '{name}' is not a valid ISA name (letters/digits/_/-, must start with a letter or _)"
        ));
    }
    // 注释标记：1–4 个字符的**字符串**（`#`、`//`、`;`）。历史上只允许单字符，于是 A64 写
    // `comment_char = "/"` 会把 `movz x0, #(32 / 2)` 从 `/` 截断（语料 `single-slash.s`
    // 正是上游为这件事写的用例）——而 A64/GAS 的注释是 `//`，本来就该整串匹配。
    let n = m.meta.comment_char.chars().count();
    if !(1..=4).contains(&n) {
        return Err("[meta].comment_char must be 1..=4 chars".into());
    }
    if m.meta.label_suffix.is_empty() {
        return Err("[meta].label_suffix must not be empty".into());
    }
    if let Some(p) = &m.meta.imm_prefix {
        if p.chars().count() != 1 {
            return Err("[meta].imm_prefix must be exactly one char or absent".into());
        }
        // 词法只产出 `Dollar`/`Hash` 两种前缀 token：别的字符声明了也吃不到（静默不生效），
        // 所以在声明期就拒掉——要么用这两个之一，要么把前缀写进 asm 模板当字面量。
        if !matches!(p.as_str(), "$" | "#") {
            return Err(format!(
                "[meta].imm_prefix = {p:?}: 词法只有 `$` / `#` 两个前缀 token（其它字符请写进 asm 模板当字面量）"
            ));
        }
    }
    if m.meta.directive_prefix.is_empty() {
        return Err("[meta].directive_prefix must not be empty".into());
    }
    // `[meta].dsl`（v28 P1-6）：形如 `"v22"`。声明得比本工具链新 ⇒ 拒绝——谱可能用了这里
    // 还不认识的语法（未知键会逐个报错，但先把原因在这里说清）。声明得旧是合法的：
    // 只要写法仍是现行语法就照常工作，遇到未知键时诊断会带上版本对照。
    if let Some(declared) = &m.meta.dsl {
        match crate::schema::parse_dsl_version(declared) {
            None => {
                return Err(format!(
                    "[meta].dsl = {declared:?}：应形如 \"v22\"（`v` + 版本号）"
                ));
            }
            Some(n) if n > crate::schema::DSL_VERSION => {
                return Err(format!(
                    "[meta].dsl = \"v{n}\" 比本工具链的 v{} 新：谱可能用了这里还不认识的语法——\
                     升级工具链，或把谱改回现行语法",
                    crate::schema::DSL_VERSION
                ));
            }
            Some(_) => {}
        }
    }
    // `[meta].variants`（v19 V5）：参数名非空、取值域非空——空域等于"任何取值都非法"，
    // 写出来只会让所有投影调用报"不在声明域内"，必须在声明处就说清。
    if let Some(vars) = &m.meta.variants {
        for (k, domain) in vars {
            if k.trim().is_empty() {
                return Err("[meta].variants: 参数名不能为空".into());
            }
            if domain.is_empty() {
                return Err(format!(
                    "[meta].variants: 参数 `{k}` 的取值域为空——至少给一个取值（如 `{k} = [32, 64]`）"
                ));
            }
        }
    }
    Ok(())
}

/// 校验完整能力声明；投影只能选择已校验列表，不能从模式或寄存器名推断整数宽度。
pub(super) fn validate_integer_widths(m: &IsaModel) -> Result<(), String> {
    let Some(machine) = &m.machine else {
        return Ok(());
    };
    let check = |widths: &[u16]| {
        if widths.first() == Some(&0) || widths.windows(2).any(|w| w[0] >= w[1]) {
            Err(format!(
                "[machine].int_widths must be nonzero and strictly ascending (got {widths:?})"
            ))
        } else {
            Ok(())
        }
    };
    // 空列表可描述只有汇编能力的目标，宿主编译准入负责拒绝它。
    check(&machine.int_widths)?;
    if let Some(variant) = &machine.int_widths_variant {
        let domain = m
            .meta
            .variants
            .as_ref()
            .and_then(|v| v.get(&variant.param))
            .ok_or_else(|| {
                format!(
                    "[machine].int_widths_variant: 未声明的参数 {}",
                    variant.param
                )
            })?;
        if domain.len() != variant.by.len() || domain.iter().any(|v| !variant.by.contains_key(v)) {
            return Err(format!(
                "[machine].int_widths_variant: by 必须恰好覆盖参数 {} 的声明域 {domain:?}",
                variant.param
            ));
        }
        for widths in variant.by.values() {
            check(widths)?;
        }
    }
    Ok(())
}

/// `only_variants` 只能引用已声明的参数及域内取值，否则门控永远不能生效。
pub(super) fn validate_variant_gates(m: &IsaModel) -> Result<(), String> {
    let declared = m.meta.variants.clone().unwrap_or_default();
    let known = || {
        if declared.is_empty() {
            "（谱里没有声明任何变体参数）".to_string()
        } else {
            declared.keys().cloned().collect::<Vec<_>>().join(", ")
        }
    };
    let check = |gate: Option<&VariantGate>| -> Result<(), String> {
        let Some(g) = gate else { return Ok(()) };
        for (k, domain) in g {
            let Some(allowed) = declared.get(k) else {
                return Err(format!(
                    "[meta].variants: `only_variants` 用了未声明的参数 `{k}`（已声明：{}）——\
                     未声明的参数永远不会传进来，这条标记恒不生效",
                    known()
                ));
            };
            if domain.is_empty() {
                return Err(format!(
                    "[meta].variants: `only_variants` 里参数 `{k}` 的取值域为空——该声明在任何变体下都不存在（要删就删掉声明本身）"
                ));
            }
            if let Some(bad) = domain.iter().find(|v| !allowed.contains(v)) {
                return Err(format!(
                    "[meta].variants: `only_variants` 里参数 `{k}` 的取值 {bad} 不在声明域 {allowed:?} 内"
                ));
            }
        }
        Ok(())
    };
    for i in &m.instructions {
        check(i.only_variants.as_ref())?;
        // `fields_variant` 的声明一致性（出路 2 第③步）：参数名必须在 `[meta].variants` 里、
        // `by` 的键必须在声明域内——与 `only_variants` **同一套判据**（复用上面的 `declared`/`known`，
        // 不写第二份）。`default` 的"必填"由**类型**保证（它不是 `Option` ⇒ 缺了就是反序列化错误 ✓）。
        if let Some(fv) = &i.fields_variant {
            for (field, spec) in fv {
                let Some(allowed) = declared.get(&spec.param) else {
                    return Err(format!(
                        "[instructions.{}]: `fields_variant.{field}` 用了未声明的参数 `{}`（已声明：{}）——\
                         未声明的参数永远不会传进来，这条分派恒不生效",
                        i.name,
                        spec.param,
                        known()
                    ));
                };
                if let Some(bad) = spec.by.keys().find(|v| !allowed.contains(v)) {
                    return Err(format!(
                        "[instructions.{}]: `fields_variant.{field}` 的取值 {bad} 不在参数 `{}` 的声明域 {allowed:?} 内",
                        i.name, spec.param
                    ));
                }
            }
        }
    }
    for s in m.spill.values() {
        check(s.only_variants.as_ref())?;
    }
    for p in &m.pseudo {
        check(p.only_variants.as_ref())?;
    }
    for p in &m.pattern {
        check(p.only_variants.as_ref())?;
    }
    Ok(())
}

/// 合法 ISA 名：字母/数字/`_`/`-`，首字符为字母或 `_`（派生模块名：小写 + `-`→`_`）。
pub(super) fn is_valid_meta_name(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

// ─────────────────────────── [reg.*] ───────────────────────────

pub(super) fn validate_regs(m: &IsaModel) -> Result<(), String> {
    if m.reg.is_empty() {
        return Err("missing [reg.*] sections: at least one register group is required".into());
    }
    // 别名全局去重（主名只查组内——x86 的 gpr8/gpr4/gpr2 各有 RAX/EAX/AX，
    // 它们是**不同的类**，跨组合法；但别名一旦重名，`Reg::from_str` 的 match
    // 会静默按声明序取第一个 ⇒ 必须报错）。
    let ci = m.meta.case_insensitive_regs.unwrap_or_default();
    let fold = |s: &str| if ci { s.to_lowercase() } else { s.to_string() };
    let mut alias_seen: BTreeMap<String, String> = BTreeMap::new();
    for (gname, g) in &m.reg {
        if gname.bits() == 0 {
            return Err(format!("[reg.{gname}].width must be > 0"));
        }
        match &g.names {
            Some(names) => {
                if names.is_empty() {
                    return Err(format!("[reg.{gname}].names must not be empty"));
                }
                let mut seen = BTreeSet::new();
                for n in names {
                    if n.trim().is_empty() {
                        return Err(format!("[reg.{gname}].names contains an empty name"));
                    }
                    if !seen.insert(n.clone()) {
                        return Err(format!("[reg.{gname}].names has duplicate '{n}'"));
                    }
                }
                if let Some(c) = g.count
                    && c as usize != names.len()
                {
                    return Err(format!(
                        "[reg.{gname}]: count ({c}) != names.len ({})",
                        names.len()
                    ));
                }
            }
            None => {
                let Some(c) = g.count else {
                    return Err(format!(
                        "[reg.{gname}]: either `names` or `count` is required"
                    ));
                };
                if c == 0 {
                    return Err(format!("[reg.{gname}].count must be > 0"));
                }
            }
        }
        // 别名：下标在组内、名字非空、与主名/别的不重名。
        if let Some(aliases) = &g.aliases {
            let count = match &g.names {
                Some(n) => n.len() as u32,
                None => g.count.map(u32::from).unwrap_or(0),
            };
            for (alias, idx) in aliases {
                if alias.trim().is_empty() {
                    return Err(format!("[reg.{gname}].aliases contains an empty name"));
                }
                if *idx >= count {
                    return Err(format!(
                        "[reg.{gname}].aliases: '{alias}' 指向下标 {idx}，但本组只有 {count} 个寄存器"
                    ));
                }
                let key = fold(alias);
                if let Some(names) = &g.names
                    && names.iter().any(|n| fold(n) == key)
                {
                    return Err(format!(
                        "[reg.{gname}].aliases: '{alias}' 与本组主名重名（别名不是新寄存器）"
                    ));
                }
                if let Some(prev) = alias_seen.insert(key, format!("[reg.{gname}]")) {
                    return Err(format!(
                        "[reg.{gname}].aliases: '{alias}' 已在 {prev} 里作为别名出现过\
                         （重名会让 Reg::from_str 静默取第一个）"
                    ));
                }
            }
        }
    }
    Ok(())
}

// ─────────────────────── 类/宽度元数据（去写死）───────────────────────

/// 宽度元数据校验（2026-09-12 去「宽度写死」）：
/// 显式宽度键必须指向已声明组、为合法字节宽度；`default_opsize` 若声明则必须
/// 是 8 的倍数并与某个已声明 GPR 组的位宽一致。缺组一律 Err（fail-closed），
/// 不静默回退到 `GPR(8)`/`GPR(4)` 这类 x86 缺省。
pub(super) fn validate_widths(m: &IsaModel) -> Result<(), String> {
    // 显式宽度键 → 必须存在对应组（派生方法内部即校验）。
    let _ = m.main_gpr_class()?;
    let _ = m.main_fpr_class()?;
    let _ = m.addr_class()?;
    let _ = m.value_gpr_class()?;
    let _ = m.value_fpr_class()?;
    // 向量 by-ref 阈值：`strategy`/`limit` 成对性 + 唯一性 + 8 的倍数
    // （此前只在 `gen_abi` 生成期检查，读 TOML 的人拿不到早期反馈）。
    let _ = m.vector_by_ref_limit_bytes()?;
    if m.slot_bytes()? == 0 {
        return Err("[machine.stack].slot must be > 0".into());
    }
    if m.stack.as_ref().and_then(|s| s.slot).is_some() && m.slot_bytes()? == 0 {
        return Err("[machine.stack].slot must be > 0".into());
    }
    if m.stack.as_ref().and_then(|s| s.align).is_some() && m.stack_align()? == 0 {
        return Err("[machine.stack].align must be > 0".into());
    }
    // `[abi.stack_args]` 已删除（v20 A5-3）：栈参数布局由 plan 的 `CallLayout` 给
    //（rules 的 `stack.*` + `shadow_bytes`），谱面不再有这几个键。
    // `[machine]` 的类指针键：值是 `[reg.<名>]` 的**组名**（宽度在组名里），
    // 必须能解析成合法组名且组已声明。
    // 旧 `[meta].default_gpr_width`/`default_fpr_width`/`addr_width`/
    // `value_gpr_width`/`value_fpr_width` 五个**宽度**键已删除（v21 W1）——
    // 宽度只写在 `[reg.<名>]` 表头里，不再有第二处声明。
    for (key, name) in [
        ("gpr", m.machine.as_ref().and_then(|x| x.gpr.as_deref())),
        ("fpr", m.machine.as_ref().and_then(|x| x.fpr.as_deref())),
        ("addr", m.machine.as_ref().and_then(|x| x.addr.as_deref())),
        (
            "value_gpr",
            m.machine.as_ref().and_then(|x| x.value_gpr.as_deref()),
        ),
        (
            "value_fpr",
            m.machine.as_ref().and_then(|x| x.value_fpr.as_deref()),
        ),
    ] {
        if let Some(name) = name {
            let rc: RegClass = name.parse().map_err(|e: String| {
                format!("[machine].{key} = \"{name}\" 不是合法的寄存器组名：{e}")
            })?;
            if !(m.reg.contains_key(&rc)
                || key == "value_fpr" && super::register_alloc::sources(m)?.contains_key(&rc))
            {
                return Err(format!(
                    "[machine].{key} = \"{name}\" 没有对应的 [reg.{name}] 寄存器组"
                ));
            }
        }
    }
    validate_integer_widths(m)?;
    // 校验与发射共用资源投影，CLI 检查也能发现重复视图及越界的写入范围。
    let _ = super::register_alloc::topology(m)?;
    // 向量档位：升序、非 0、去重（生成代码按"最小的 ≥ 请求字节数的档位"选择）。
    if let Some(tiers) = &m.meta.vector_tiers {
        if tiers.is_empty() {
            return Err("[meta].vector_tiers must not be empty".into());
        }
        let mut prev = 0u16;
        for t in tiers {
            if *t == 0 {
                return Err("[meta].vector_tiers must be > 0".into());
            }
            if *t <= prev {
                return Err(format!(
                    "[meta].vector_tiers must be strictly ascending (got {tiers:?})"
                ));
            }
            prev = *t;
            let bits = t
                .checked_mul(8)
                .ok_or("vector tier width overflows register class")?;
            if !super::register_alloc::sources(m)?.contains_key(&RegClass::VEC(bits)) {
                return Err(format!(
                    "[meta].vector_tiers: vec{bits} has no declared physical view"
                ));
            }
        }
    }
    if let Some(bits) = m.encoding.default_opsize {
        if bits == 0 || bits % 8 != 0 {
            return Err(format!(
                "[encoding].default_opsize = {bits} 必须是 8 的倍数（单位：位）"
            ));
        }
        // `default_opsize` 是**位**；组名也按位（`gpr8` = 8 位）⇒ 直接按位比。
        if !m
            .reg
            .keys()
            .any(|rc| matches!(rc, RegClass::GPR(w) if *w == bits as u16))
        {
            return Err(format!(
                "[encoding].default_opsize = {bits} 位没有对应的 [reg.gpr{bits}] 组"
            ));
        }
    }
    // 结构化寄存器名字段必须能解析到**已声明组**内的名字（fail-closed）：
    // 历史实现用 `filter_map`/`unwrap_or_default` 静默丢弃未知名字 ⇒ sp/fp 落回
    // 索引 0、scratch/callee_saved 缺失（regalloc 会分配被占用寄存器）。
    // 自由模板（lowering/emit 的 `insts`）不在这里猜——它含助记符与内存语法。
    validate_reg_names(m)?;
    validate_spill_coverage(m)?;
    validate_types(m)?;
    Ok(())
}

/// `[machine.classes]`（v21 W9 前叫 `[types]`）显式映射校验（B2）：类型名合法、目标组已声明（在
/// `explicit_type_map` 里查）、映射的类宽 ≥ 该类型的字节宽（`ptr` 按 ISA
/// 地址宽；`void` 只能 unsupported）——防止把 `i64` 映射到 1 字节组这类
/// "看起来能用、实际截断"的配置。**显式条目优先于通用值池规则**。
pub(super) fn validate_types(m: &IsaModel) -> Result<(), String> {
    let addr_w = m.addr_class()?.bytes();
    for (ty, target) in m.explicit_type_map()? {
        let Some(rc) = target else {
            // 显式 unsupported：合法（把"宿主会拒绝"变成"ISA 明确声明不支持"）。
            continue;
        };
        if ty == "void" {
            return Err("[machine.classes].void: void 不承载寄存器，只能写 \"unsupported\"".into());
        }
        // 向量类型：类宽必须 ≥ 元素字节数（tier 语义），其余按标量字节宽。
        let need = match ty.as_str() {
            "ptr" => Some(addr_w),
            other => crate::dsl::model::type_name_bytes(other),
        };
        if let Some(need) = need
            && rc.bytes() < need
        {
            return Err(format!(
                "[machine.classes].{ty} = \"{rc}\": 类宽 {} 字节 < 该类型 {} 字节（会静默截断）",
                rc.bytes(),
                need
            ));
        }
    }
    Ok(())
}

/// 覆盖义务按物理资源计算：一份模板只服务其载体的同起点视图。
/// 完全没有模板的独立文件可以用于不溢出的函数；使用时由帧接口报告能力缺失。
pub(super) fn validate_spill_coverage(m: &IsaModel) -> Result<(), String> {
    let topology = super::register_alloc::topology(m)?;
    let inventory = super::register_alloc::inventory(m)?;
    for allocation in inventory.allocations {
        for slot in allocation.slots {
            let value = topology
                .iter()
                .find(|s| s.class == allocation.class && s.slot == slot)
                .unwrap();
            let templates: Vec<_> = m
                .spill
                .values()
                .filter(|t| {
                    topology.iter().any(|s| {
                        s.class == t.class && s.resource == value.resource && s.start == value.start
                    })
                })
                .collect();
            if templates.is_empty() {
                continue;
            }
            let width = allocation.class.bytes();
            if !templates.iter().any(|t| {
                let bytes = t.bytes.unwrap_or(t.class.bytes());
                bytes >= width
            }) {
                return Err(format!(
                    "[reg.{}] 编码号 {slot} 的物理资源没有模板覆盖 {width} 字节",
                    allocation.class
                ));
            }
        }
    }
    Ok(())
}

/// 结构化寄存器名引用校验：`[abi]` 的 ret_regs/arg_class.regs、`[machine]` 的
/// fixed/scratch/link/[machine.frame] 与 `[spill.*].base` 必须在某个
/// 已声明寄存器组内。
pub(super) fn validate_reg_names(m: &IsaModel) -> Result<(), String> {
    let mut declared: BTreeSet<String> = BTreeSet::new();
    for (rc, g) in &m.reg {
        for n in super::shared::group_names(g).map_err(|e| format!("[reg.{rc}]: {e}"))? {
            declared.insert(n);
        }
    }
    let check = |names: &[String], key: &str| -> Result<(), String> {
        for n in names {
            if !declared.contains(n.as_str()) {
                return Err(format!(
                    "{key}: 物理寄存器名 \"{n}\" 不在任何已声明 [reg.*] 组内{}\
                     （生成期 fail-closed；历史实现静默丢弃 ⇒ 该寄存器不被排除/不被保存）",
                    hint(n, declared.iter().map(String::as_str))
                ));
            }
        }
        Ok(())
    };
    // v20 A5-3：`[machine]` 是机器事实的**唯一**位置（`[abi]` 的同义旧键已删除）。
    if let Some(ms) = &m.machine {
        check(&ms.fixed, "[machine].fixed")?;
        check(&ms.scratch, "[machine].scratch")?;
        if let Some(r) = &ms.link {
            check(std::slice::from_ref(r), "[machine].link")?;
        }
        if let Some(f) = &ms.frame {
            check(std::slice::from_ref(&f.sp), "[machine.frame].sp")?;
            if let Some(fp) = &f.fp {
                check(std::slice::from_ref(fp), "[machine.frame].fp")?;
            }
        }
    }
    for (name, t) in &m.spill {
        if let Some(b) = &t.base {
            super::register_alloc::named(m, b)
                .map_err(|e| format!("[machine.spill.{name}].base: {e}"))?;
        }
    }
    for inst in &m.instructions {
        if let Some(ir) = &inst.clobbers {
            check(ir, &format!("[inst.{name}].clobbers", name = inst.name))?;
        }
    }
    Ok(())
}

// ─────────────────────── [conventions.*] ───────────────────────

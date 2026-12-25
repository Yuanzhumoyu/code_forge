//! `[operand.*]` 与 `[form.*]` 校验。
use super::*;

pub(super) fn validate_operand_slots(m: &IsaModel) -> Result<(), String> {
    if m.operand_slots.is_empty() {
        return Err(
            "missing [operand.<名字>]: at least one operand declaration is required".into(),
        );
    }
    let mut seen = BTreeSet::new();
    for s in m.operand_slots.iter() {
        let path = format!("[operand.{}]", s.name);
        if !is_valid_meta_name(&s.name) {
            return Err(format!("{path}: invalid slot name '{}'", s.name));
        }
        if !seen.insert(s.name.clone()) {
            return Err(format!(
                "多文件合并后出现重复的操作数声明 '{}'（表键唯一，重复只能来自 [[override]]）",
                s.name
            ));
        }
        match s.kind {
            OperandKind::Reg => {
                // class/classes 可省略 → 任意寄存器类（不推荐，会吞掉更具体的
                // 重载形式）。指定时必须是已声明的 [reg.*] 组（悬空引用报错）。
                let mut all = Vec::new();
                if let Some(c) = &s.class {
                    all.push(*c);
                }
                if let Some(cs) = &s.classes {
                    all.extend(cs.iter().cloned());
                }
                for c in &all {
                    if !m.reg.contains_key(c) {
                        return Err(format!(
                            "{path}: class '{c}' is not a declared [reg.*] group"
                        ));
                    }
                }
            }
            OperandKind::Imm => {
                match s.width {
                    None if !s.is_marker() => {
                        return Err(format!("{path}: imm slot requires `width` (value bits)"));
                    }
                    Some(0) => {
                        return Err(format!("{path}: width must be > 0"));
                    }
                    _ => {}
                }
                // 命名立即数表（`names`）：表要在场、名字得是 ident、值要落进本槽的**接受**
                // 值域（否则这个名字永远编不出来——那是写错数据，不是运行期才知道的事）。
                if let Some(tname) = &s.names {
                    if m.encoding.kind == EncodingKind::PrefixScan {
                        return Err(format!(
                            "{path}: 命名立即数表（`names`）暂不支持变长（prefix_scan）ISA"
                        ));
                    }
                    let Some(entries) = m.conventions.imm_names.as_ref().and_then(|t| t.get(tname))
                    else {
                        // 表名其实是**位集合表**：v21 W3 起两种表都由槽的 `enum` 指向，
                        // 指错了要**点名**（否则只报"未声明"会让人去查错地方）。
                        if m.conventions
                            .bitsets
                            .as_ref()
                            .is_some_and(|bs| bs.contains_key(tname))
                        {
                            return Err(format!(
                                "{path}: `enum = \"{tname}\"` 指到的是**位集合表**（`kind = \"bits\"` 用）；\
                                 本槽是 imm——请改用 [enum.{tname}] 或把 kind 改成 \"bits\""
                            ));
                        }
                        return Err(format!(
                            "{path}: 命名立即数表 '{tname}' 未在 [enum.<表名>] 里声明{}",
                            hint(tname, m.enums.keys().map(String::as_str))
                        ));
                    };
                    if entries.is_empty() {
                        return Err(format!("{path}: 命名立即数表 '{tname}' 是空的"));
                    }
                    let (lo, hi) = s.imm_accept_range().unwrap_or((i64::MIN, i64::MAX));
                    for (name, value) in entries {
                        if name.is_empty()
                            || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        {
                            return Err(format!(
                                "{path}: 命名立即数 '{name}' 必须是 ident（字母/数字/下划线）"
                            ));
                        }
                        if *value < lo || *value > hi {
                            return Err(format!(
                                "{path}: 命名立即数 '{name}' = {value} 超出本槽的接受值域 [{lo}, {hi}]"
                            ));
                        }
                    }
                }
            }
            OperandKind::Bits => {
                // 命名位集合：必须给 `table`（指向 [conventions.bitsets.<表名>]）与 `width`；
                // 位必须落在槽宽内；名字必须能作为 ident 片段（解析靠"名字拼接"）。
                let Some(tname) = &s.table else {
                    return Err(format!(
                        "{path}: kind = \"bits\" 的槽必须给 `table`（[enum.<表名>]（`kind = \"bits\"`））"
                    ));
                };
                if m.encoding.kind == EncodingKind::PrefixScan {
                    return Err(format!(
                        "{path}: kind = \"bits\" 暂不支持变长（prefix_scan）ISA"
                    ));
                }
                let Some(entries) = m.conventions.bitsets.as_ref().and_then(|bs| bs.get(tname))
                else {
                    return Err(format!(
                        "{path}: 位集合表 '{tname}' 未在 [enum.<表名>] 里声明{}",
                        hint(tname, m.enums.keys().map(String::as_str))
                    ));
                };
                if entries.is_empty() {
                    return Err(format!("{path}: 位集合表 '{tname}' 是空的"));
                }
                let Some(w) = s.width.filter(|w| *w > 0) else {
                    return Err(format!("{path}: kind = \"bits\" 的槽必须给 `width`（> 0）"));
                };
                for (name, bit) in entries {
                    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                        return Err(format!(
                            "{path}: 位集合名 '{name}' 必须是 ident 片段（字母/数字/下划线）"
                        ));
                    }
                    if *bit == 0 || (w < 64 && *bit >= (1u64 << w)) {
                        return Err(format!(
                            "{path}: 位集合 '{name}' = {bit} 超出 {w} 位槽（位必须在 [1, 2^{w}) 内）"
                        ));
                    }
                }
            }
            _ => {
                if s.names.is_some() {
                    return Err(format!(
                        "{path}: `names`（命名立即数表）只对 kind = \"imm\" 的槽有意义"
                    ));
                }
            }
        }
        // 立即数约束一致性：min ≤ max。
        if let (Some(lo), Some(hi)) = (s.min, s.max)
            && lo > hi
        {
            return Err(format!("{path}: min ({lo}) > max ({hi})"));
        }
        // `wrap`（字面量按 W 位位模式读）只在 imm 槽上有意义；W ≥ 64 时 i64 已经
        // 装下两种读数，回绕无从谈起。
        if s.wrap.unwrap_or(false) {
            if s.kind != OperandKind::Imm {
                return Err(format!(
                    "{path}: `literal` 只对 kind = \"imm\" 有意义（当前 kind = {}）",
                    s.kind.kind_name()
                ));
            }
            match s.width {
                Some(w) if w < 64 => {}
                Some(w) => {
                    return Err(format!(
                        "{path}: `literal` 需要 bits < 64（当前 {w}：i64 已容纳两种读数，无回绕可言）"
                    ));
                }
                // 到不了：imm 槽的 width 必填（上面已查）。
                None => {}
            }
        }
        // `unit`（源值单位）：只对 imm/label 有意义；必须是 2 的幂（编码期用移位换算）；
        // 变长（`prefix_scan`）ISA 的编码/解码路径还没有这条换算——明确拒绝，
        // 不静默当 1 处理。
        if let Some(u) = s.unit {
            if !matches!(s.kind, OperandKind::Imm | OperandKind::Label) {
                return Err(format!(
                    "{path}: `unit` 只对 kind = \"imm\"/\"label\" 有意义（当前 kind = {}）",
                    s.kind.kind_name()
                ));
            }
            if u == 0 || !u.is_power_of_two() {
                return Err(format!(
                    "{path}: `unit` 必须是 2 的幂（当前 {u}；编码期按 源值 >> log2(unit) 换算）"
                ));
            }
            if m.encoding.kind == EncodingKind::PrefixScan {
                return Err(format!(
                    "{path}: `unit` 暂不支持变长（prefix_scan）ISA——只有定宽编码/解码实现了源值单位换算"
                ));
            }
        }
        // 多字段编码方案（`encode` + `fields`）：两个键必须成对出现，字段必须已声明，
        // `slice` 还要求"各字段宽度之和 == 槽宽"（切完不剩也不缺）。
        match (&s.encode, &s.fields) {
            (None, None) => {}
            (Some(SlotEncode::Marker), None) => {
                if s.kind != OperandKind::Imm || !s.require_symbol.unwrap_or(false) {
                    return Err(format!(
                        "{path}: marker requires an imm slot with symbol.require = true"
                    ));
                }
                if s.width.is_some()
                    || s.signed.is_some()
                    || s.min.is_some()
                    || s.max.is_some()
                    || s.unit.is_some()
                    || s.float.is_some()
                    || s.wrap.is_some()
                    || s.names.is_some()
                    || s.imm_fns.is_some()
                {
                    return Err(format!(
                        "{path}: marker has no numeric width, range, unit or transformation"
                    ));
                }
                if m.is_prefix_scan() {
                    return Err(format!(
                        "{path}: marker requires a fixed or mixed instruction encoding"
                    ));
                }
            }
            (Some(SlotEncode::Marker), Some(_)) => {
                return Err(format!("{path}: marker has no fields"));
            }
            (None, Some(fields)) => {
                if fields.is_empty() {
                    return Err(format!("{path}: `fields` 不能为空"));
                }
                if m.encoding.kind == EncodingKind::PrefixScan {
                    return Err(format!(
                        "{path}: `fields` 暂不支持变长（prefix_scan）ISA——只有定宽编码/解码实现了多字段落点"
                    ));
                }
                let mut total: u32 = 0;
                for (i, fname) in fields.iter().enumerate() {
                    let Some(bf) = m.conventions.bitfields.get(fname) else {
                        return Err(format!(
                            "{path}: fields[{i}] '{fname}' 不是 [conventions.bitfields] 里声明的位域"
                        ));
                    };
                    if bf.pieces.as_ref().is_some_and(|ps| !ps.is_empty()) {
                        return Err(format!(
                            "{path}: fields[{i}] '{fname}' 是多段散布位域——多字段落点只支持单段位域"
                        ));
                    }
                    total = total.saturating_add(bf.width.unwrap_or(64));
                }
                if let Some(codec_name) = &s.codec {
                    if let Some(codec) = m.codecs.get(codec_name)
                        && total != codec.bits
                    {
                        return Err(format!(
                            "{path}: codec `{codec_name}` 要求 fields 总位宽 == {}（当前 Σ={total}）",
                            codec.bits
                        ));
                    }
                } else {
                    // 无 codec 时为隐式线性位切片：支持 imm/label 或带 arrangement 后缀的 reg 槽。
                    if !matches!(s.kind, OperandKind::Imm | OperandKind::Label)
                        && s.arrangement.is_none()
                    {
                        return Err(format!(
                            "{path}: 多字段 `fields` 只对 kind = \"imm\"/\"label\" 或带 suffix 的槽有意义（当前 kind = {}）",
                            s.kind.kind_name()
                        ));
                    }
                    if s.arrangement.is_none() {
                        let sw = s.width.unwrap_or(0);
                        if sw == 0 || total != sw {
                            return Err(format!(
                                "{path}: 多字段切片要求各字段宽度之和 == 槽宽（当前 Σ={total}、槽宽={sw}）"
                            ));
                        }
                    }
                }
            }
        }
        // `symbols`（立即数位置上的符号引用）：只对 imm/label 有意义；`unit != 1` 时有
        // "修饰作用于块下标还是字节偏移"的歧义——直接拒（本仓库没有这种组合的需求）。
        if s.symbols.unwrap_or(false) {
            if !matches!(s.kind, OperandKind::Imm | OperandKind::Label) {
                return Err(format!(
                    "{path}: `symbols` 只对 kind = \"imm\"/\"label\" 有意义（当前 kind = {}）",
                    s.kind.kind_name()
                ));
            }
            if s.unit() != 1 {
                return Err(format!(
                    "{path}: `symbols` 要求 `unit == 1`——否则\"立即数修饰作用于块下标还是字节偏移\"有歧义"
                ));
            }
        }
        if s.require_symbol.unwrap_or(false) {
            if !matches!(s.kind, OperandKind::Imm) {
                return Err(format!(
                    "{path}: `symbol.require` 只对 kind = \"imm\" 有意义（当前 kind = {}）",
                    s.kind.kind_name()
                ));
            }
            if !s.symbols.unwrap_or(false) {
                return Err(format!(
                    "{path}: `require_symbol` 要求同时声明 `symbols = true`——本开关只是把该槽\
                     收窄成\"必须记到符号\"，符号能力仍由 `symbols` 声明"
                ));
            }
        }
        // `arrangement`（排列后缀，2026-10-07 破坏性重设计）：排列是**槽的参数**而非指令身份。
        // 形状 = `排列名 → 代码值`，配合槽自己的 `encode = "slice"` + `fields` 落进多个位域
        // （例：`16b ⇒ 1`，`fields = ["vq","vsize"]` ⇒ vq=1、vsize=0）。规则见下。
        if let Some(arr) = &s.arrangement {
            if !matches!(s.kind, OperandKind::Reg) {
                return Err(format!(
                    "{path}: `arrangement` 只对 kind = \"reg\" 有意义（当前 kind = {}）",
                    s.kind.kind_name()
                ));
            }
            if arr.is_empty() {
                return Err(format!(
                    "{path}: `arrangement` 不能是空表（省略即可表示本槽不带后缀）"
                ));
            }
            let widths: u32 = s.fields.as_ref().map(|f| f.len() as u32).unwrap_or(0);
            if widths == 0 {
                return Err(format!(
                    "{path}: `arrangement` 要求该槽声明 `fields = [...]`"
                ));
            }
            for (name, code) in arr {
                let b = name.as_bytes();
                let ok = b.len() >= 2
                    && b[..b.len() - 1].iter().all(|c| c.is_ascii_digit())
                    && matches!(b[b.len() - 1], b'b' | b'h' | b's' | b'd');
                if !ok {
                    return Err(format!(
                        "{path}: `arrangement` 的键 `{name}` 不是「数字 + b/h/s/d」（如 8b/16b/4h/8h/2s/4s/2d）"
                    ));
                }
                if *code < 0 {
                    return Err(format!("{path}: `arrangement.{name}` 的代码值不能是负数"));
                }
            }
            // 代码值必须互不相同（否则渲染时无法从字段反推回后缀 ⇒ disassemble 会漂移）。
            let mut seen: std::collections::BTreeMap<i64, &String> =
                std::collections::BTreeMap::new();
            for (name, code) in arr {
                if let Some(prev) = seen.insert(*code, name) {
                    return Err(format!(
                        "{path}: `arrangement` 的代码值 `{code}` 被 `{prev}` 与 `{name}` 重复使用——\
                         渲染时无法唯一反推后缀"
                    ));
                }
            }
        }
        if let Some(fns) = &s.imm_fns {
            if !matches!(s.kind, OperandKind::Imm) {
                return Err(format!(
                    "{path}: `imm_fns` 只对 kind = \"imm\" 有意义（当前 kind = {}）",
                    s.kind.kind_name()
                ));
            }
            if !s.symbols.unwrap_or(false) {
                return Err(format!(
                    "{path}: `imm_fns` 要求同时声明 `symbols = true`（它只把该槽收窄到一部分修饰）"
                ));
            }
            if fns.is_empty() {
                return Err(format!("{path}: `imm_fns` 不能是空表（省略 = 收全部修饰）"));
            }
            let known: Vec<&str> = m
                .conventions
                .imm_fn
                .as_ref()
                .map(|v| v.iter().map(|d| d.name.as_str()).collect())
                .unwrap_or_default();
            for f in fns {
                if !known.contains(&f.as_str()) {
                    return Err(format!(
                        "{path}: `imm_fns` 里的 `{f}` 不是已声明的 `[asm.immfn.<名>]` 名\
                         （已声明：{}）",
                        known.join(", ")
                    ));
                }
            }
        }
        if s.table.is_some() && s.kind != OperandKind::Bits {
            return Err(format!("{path}: `table` 只对 kind = \"bits\" 有意义"));
        }
        // `roles` 是**一个** `OperandRole`（`in`/`out`/`inout`），由类型系统保证不会是
        // 空集合或重复项——旧写法 `["in", "out"]` 的两种检查随之删除。
    }
    Ok(())
}

// ──────────────────────── [form.<名>] ────────────────────────

pub(super) fn validate_forms(m: &IsaModel) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for f in &m.forms {
        if !is_valid_meta_name(&f.name) {
            return Err(format!("[form.<名字>]: invalid form name '{}'", f.name));
        }
        if !seen.insert(f.name.clone()) {
            return Err(format!("[form.<名字>]: duplicate form name '{}'", f.name));
        }
        if let Some(bf) = &f.keys.opcode_field
            && !m.conventions.bitfields.contains_key(bf)
        {
            return Err(format!(
                "[form.{}].opcode_field '{bf}' is not declared in [conventions.bitfields]",
                f.name
            ));
        }
        if let Some(of) = &f.keys.operand_fields {
            for (i, bf) in of.iter().enumerate() {
                if !m.conventions.bitfields.contains_key(bf) {
                    return Err(format!(
                        "[form.{}].operand_fields[{i}] '{bf}' is not declared in [conventions.bitfields]",
                        f.name
                    ));
                }
            }
        }
        if let Some(esc) = &f.keys.escape {
            if esc.is_empty() {
                return Err(format!("[form.{}].escape must not be empty", f.name));
            }
            if esc.len() > 4 {
                return Err(format!(
                    "[form.{}].escape: at most 4 bytes, got {}",
                    f.name,
                    esc.len()
                ));
            }
        }
        // 变长语义键校验
        //
        // `prefix` 可以是**一条**（`"field"`/`"opsize"`/字节字面量）或**一列**
        // （`["0xF2", "0xF0"]` = x86 的锁 + 内存序提示）。列表里每一项都要合法；
        // 另外：`"opsize"` 只能单独出现（它不在 `prefix` 处产字节，混进列表会让
        // "这条前缀到底发不发"含糊），`"field"` 至多一条（一个动态字节）。
        if let Some(p) = &f.keys.prefix {
            let parts = p.parts();
            if parts.is_empty() {
                return Err(format!("[form.{}].prefix: 列表不能为空", f.name));
            }
            let mut n_field = 0usize;
            for part in parts {
                if part == "opsize" {
                    if parts.len() > 1 {
                        return Err(format!(
                            "[form.{}].prefix: \"opsize\" 只能单独出现（它由操作数宽度驱动，\
                             不在 prefix 处产字节）",
                            f.name
                        ));
                    }
                    continue;
                }
                if part == "field" {
                    n_field += 1;
                    continue;
                }
                if parse_u64(part).is_none() {
                    return Err(format!(
                        "[form.{}].prefix: 每项必须是 \"field\"、\"opsize\" 或字节字面量，\
                         而 '{part}' 都不是",
                        f.name
                    ));
                }
            }
            if n_field > 1 {
                return Err(format!(
                    "[form.{}].prefix: \"field\" 至多出现一次（它只来自 fields.prefix 一个字节）",
                    f.name
                ));
            }
        }
        if let Some(o) = &f.keys.opsize {
            // opsize = 操作数序号（宽度由该操作数寄存器推导）；
            // 范围/类型校验在 codegen（vlen_ctx 需指令操作数解析后）。
            let _ = o;
        }
        // rex_w 值域由 `RexW` 枚举在反序列化期强制（未知值 → serde 报错 + 候选列表）
        if f.keys.vex.is_some() && f.keys.evex.is_some() {
            return Err(format!(
                "[form.{}]: `vex` and `evex` are mutually exclusive",
                f.name
            ));
        }
        if let Some(imm) = f.keys.imm
            && imm == 0
        {
            return Err(format!("[form.{}].imm must be > 0", f.name));
        }
    }
    Ok(())
}

pub(super) fn slot_exists(m: &IsaModel, name: &str) -> bool {
    m.operand_slots.iter().any(|s| s.name == name)
}

pub(super) fn form_exists(m: &IsaModel, name: &str) -> bool {
    m.forms.iter().any(|f| f.name == name)
}

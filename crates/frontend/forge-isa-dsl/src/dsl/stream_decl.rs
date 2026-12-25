//! v21 W4 **指令流段模型**（x86 那一族变长编码）：`form.segments = [{ kind = …, … }, …]`
//! 降级回既有的语义键（[`EncKeys`]）+ 段内位域并入 `form.fields`。
//!
//! 与 W2/W3 同一套路（**降级到既有内部表示**，编码器/生成物一行不改）：
//!
//! - **有序段 = 发射序**（内联表数组；比"名字列表 + 命名子表"少一处重复，
//!   且 `[form.<名>]` 的子表路径在 TOML 里有二义性——见执行清单的偏离记录）；
//! - 段 kind 是**闭集**（[`SegKind`]）：写错由 serde 报 unknown variant 并列出闭集；
//! - 每段用 W2 的**同一套字段语法**声明自己的字节布局（`"w[7]"`），
//!   段的位域并进 `form.fields`，因此"位域表 / `opcode_field` / `operand_fields`"
//!   仍由 [`crate::dsl::field_decl`] 一处展开。
//!
//! **本片覆盖（v21 W4，2026-10 复核）**：段 kind 闭集**全部 11 种**都已接线——
//! `prefix` / `escape` / `rex` / `opcode` / `opcode_reg` / `modrm` / `sib` / `disp` /
//! `imm` / `vex` / `evex`。其中 `sib`/`disp` 是**纯布局段**（没有对应的语义键：这两个字节
//! 由编码器按内存操作数派生，段的价值是把字节布局写进谱、让段内字段进 `form.fields`
//! 参与声明期校验与 `--bits` 清点）。**x86 谱尚未迁到 stream 形态**（W4 剩余项）。

use super::field_decl::FieldDecl;
use super::model::{EncKeys, Form, IsaModel, PrefixKey, RexW, SegKind, SegmentBytes, SegmentDecl};

/// 把 `kind = "stream"`（写了 `segments`）的 form 降级回语义键 + `fields`；
/// 并把**指令级结构段**（选项 B）也降级。
/// `[family.<名>]` 降级为内部模板，族名不自动成为各行的 `group`。
///
/// 作者面的共享属性降为内部模板；族名只用于溯源，不注入多态引用。
pub(crate) fn lower_families(m: &mut IsaModel, source: &str) -> Result<(), String> {
    let Some(fams) = m.families.clone() else {
        return Ok(());
    };
    m.families = None;
    #[derive(serde::Deserialize)]
    struct Positions {
        #[serde(default)]
        family: std::collections::BTreeMap<String, toml::Spanned<toml::Value>>,
    }
    // 使用解析器的真实跨度，带引号的表头与注释中的伪表头也不会改变展开顺序。
    let positions: Positions =
        toml::from_str(source).map_err(|e| format!("[family]：无法读取族声明位置：{e}"))?;
    // ⚠️ **必须按源码里的声明序展开**（2026-10-08 二分定位到的根因）：`families` 是
    // `BTreeMap` ⇒ 按名字**字母序**迭代；而模板/指令的**声明序**决定别名首匹配与 lowering
    // 解析结果 ⇒ 顺序一变，生成物就可能选到别的指令（实测 `PS_BIN_V` 一族即可让 JIT 矩阵
    // 跑出非法指令）。这里按 `[family.<名>]` 在源码里的出现位置排序，恢复声明序。
    let mut ordered: Vec<(usize, String, super::model::FamilyDecl)> = fams
        .into_iter()
        .map(|(name, decl)| {
            let at = positions
                .family
                .get(&name)
                .map(|v| v.span().start)
                .unwrap_or(usize::MAX);
            (at, name, decl)
        })
        .collect();
    ordered.sort_by_key(|(at, _, _)| *at);
    for (_, name, decl) in ordered {
        // ⚠️ **不自动注入 `group`**（2026-10-08 实测教训）：`group` 是**多态引用名**，
        // 给每一行都塞上族名会改变 `[[lower.<op>]]`/`树型匹配`/`emit` 行首解析到的指令集合
        // （三谱实测量：**0 处**引用模板/族名，纯属无用户的语义变更），JIT 矩阵会因此崩
        // （`STATUS_ILLEGAL_INSTRUCTION`）。族名要生效，由**行里显式写 `group`** 或后续
        // 合并族时按需引用——不在这里铺开。
        let mut shared = decl.shared;
        shared.insert("asm".into(), decl.asm);
        m.templates.push(super::model::Template {
            name: Some(name),
            body: Some(shared),
            rows: decl.rows,

            from_family: true,
        });
    }
    Ok(())
}
pub fn lower_stream_forms(m: &mut IsaModel) -> Result<(), String> {
    let fixed = m.encoding.kind != super::model::EncodingKind::PrefixScan;
    for form in &mut m.forms {
        if form.segments.is_none() {
            continue;
        }
        lower_one(form, fixed)?;
    }
    lower_instr_segments(m)?;
    // v21 W4.3：stream form 的指令用 `match` 给**段字段**赋值 ⇒ 翻译成编码器读的标量
    //（`opcode` → `Instruction.opcode`）。**编码器一行不改**，字节按构造不变——这正是
    // "降级到既有内部表示"这条主线在段模型上的延续。
    lower_stream_instructions(m);
    Ok(())
}

/// v21 W4.3b **指令级结构段**（选项 B）：不依赖 form 的指令也能声明 `escape`/`prefix`/`modrm`。
///
/// 只接受**结构段**（段内不给字段）：`opcode` 的值走 [`Instruction::opcode`] 标量，
/// 操作数到 reg/rm 的绑定走 `bind`，常量走 `match`——需要**布局字段**的场合请用 form。
fn lower_instr_segments(m: &mut IsaModel) -> Result<(), String> {
    for inst in &mut m.instructions {
        let Some(segs) = inst.segments.clone() else {
            continue;
        };
        if segs.is_empty() {
            return Err(format!(
                "[inst.{}]: `segments` 不能为空（要么不写，要么至少一段）",
                inst.name
            ));
        }
        let mut keys = EncKeys::default();
        for seg in &segs {
            if seg.fields.as_ref().is_some_and(|f| !f.is_empty()) {
                return Err(format!(
                    "[inst.{}]: 指令级段不支持 `fields`（结构段只写 kind + bytes；\
                     需要布局字段请把段放进 form）",
                    inst.name
                ));
            }
            match seg.kind {
                SegKind::Escape | SegKind::Const => {
                    let raw = match seg.bytes.clone() {
                        Some(SegmentBytes::Raw(v)) => v,
                        _ => {
                            return Err(format!(
                                "[inst.{}].escape: 转义段要写裸字节列表（`bytes = [\"0x0F\"]`）",
                                inst.name
                            ));
                        }
                    };
                    let mut out = Vec::new();
                    for b in raw {
                        out.push(
                            parse_byte(&b)
                                .map_err(|e| format!("[inst.{}].escape: {e}", inst.name))?,
                        );
                    }
                    keys.escape = Some(out);
                }
                SegKind::Prefix | SegKind::PrefixIf => {
                    let k = prefix_key(&format!("[inst.{}]", inst.name), seg)?;
                    if matches!(k, PrefixKey::One(ref s) if s == "field") {
                        return Err(format!(
                            "[inst.{}].prefix: 字段形态的前缀请放进 form（指令级段只做结构）",
                            inst.name
                        ));
                    }
                    keys.prefix = Some(k);
                }
                SegKind::Opsize => {
                    let w = seg.width.clone().ok_or_else(|| {
                        format!(
                            "[inst.{}].opsize: 必须给 `width`（如 \"auto\" / \"max\" / 操作数名 / 32 / 64）",
                            inst.name
                        )
                    })?;
                    keys.opsize = Some(w);
                }
                SegKind::Modrm => {
                    if let Some(v) = seg.value {
                        keys.modrm_fixed = Some(v);
                    }
                    if seg.reg.is_some() || seg.rm.is_some() {
                        keys.modrm = Some(super::model::ModrmMap {
                            reg: seg.reg.clone(),
                            rm: seg.rm.clone(),
                        });
                    }
                }
                SegKind::OpcodeReg => {
                    // `+r` 形式：opcode 字节 = 基值 | (op0 & 7)。
                    keys.opcode_reg = Some(seg.value.ok_or_else(|| {
                        format!(
                            "[inst.{}].opcode_reg: 必须给 `value`（操作码基值）",
                            inst.name
                        )
                    })?);
                }
                SegKind::Imm => {
                    // 指令级只声明**宽度**（`value` = 位数）；立即数的值来自操作数。
                    let bits = seg.value.ok_or_else(|| {
                        format!(
                            "[inst.{}].imm: 必须给 `value`（位数，如 8/16/32）",
                            inst.name
                        )
                    })?;
                    keys.imm = Some(bits as u32);
                }
                SegKind::Rex => {
                    keys.rex = Some("auto".to_string());
                    keys.rex_w = Some(if let Some(mode) = seg.mode {
                        mode
                    } else {
                        match seg.value {
                            Some(0) => RexW::Auto,
                            Some(_) => RexW::Always,
                            None => RexW::Field,
                        }
                    });
                }
                SegKind::Vex | SegKind::Evex => {
                    // 头字段来源键写在段自己的键上（与 form 的 `vex = {…}` 同组）；
                    // 值仍由指令的 `match = { vex_map = … }` 给（不需要字段声明——
                    // 经典路径本就是按 `"field"` 约定去读那几个名字）。
                    let spec = seg.vex_spec();
                    if spec.map.is_none()
                        && spec.pp.is_none()
                        && spec.w.is_none()
                        && spec.l.is_none()
                    {
                        return Err(format!(
                            "[inst.{}].{}: 头段至少要给一个来源键（map/pp/w/l）",
                            inst.name,
                            kind_name(seg.kind)
                        ));
                    }
                    if seg.kind == SegKind::Vex {
                        keys.vex = Some(spec);
                    } else {
                        keys.evex = Some(spec);
                    }
                }
                other => {
                    return Err(format!(
                        "[inst.{}]: 指令级段不支持 `{}`\
                         （需要布局字段的段请放进 form）",
                        inst.name,
                        kind_name(other)
                    ));
                }
            }
        }
        // 与 form 同口径：**段键覆盖、既有键兜底**。
        inst.enc = keys.over(&inst.enc);
    }
    Ok(())
}

/// v21 W4.4 守卫用：收集指令 **`match = { prefix = … }`** 里的前缀字节值
/// （字段形态的前缀实际值就在这儿；`0` = **无前缀**，不是字节 0x00，要排除）。
pub fn match_prefix_bytes(m: &IsaModel) -> std::collections::BTreeSet<u8> {
    let mut out = std::collections::BTreeSet::new();
    for inst in &m.instructions {
        if let Some(fields) = &inst.fields
            && let Some(v) = fields.get("prefix")
            && *v != 0
            && *v <= 0xFF
        {
            out.insert(*v as u8);
        }
    }
    out
}
/// 效果名 → [`PrefixEffect`]（[`PrefixEffect::NAMES`] 是闭集，这里是它的解析）。
fn effect_from_name(n: &str) -> Option<super::model::PrefixEffect> {
    super::model::PrefixEffect::try_from(n).ok()
}

/// **生效的前缀扫描表**：谱声明了就用它，**否则为空**（v21 W4.4 起没有内置兜底——
/// 前缀知识按 form 的前缀段落在谱里，未声明就是"这个谱没有前缀链"）。
pub fn effective_prefix_scan(m: &IsaModel) -> Vec<super::model::PrefixScanEntry> {
    m.conventions.prefix_scan.clone().unwrap_or_default()
}

/// v21 W4.4 **守卫**用：把段里声明的**前缀字节**抽出来，带上（若写了的）效果集。
///
/// `字节 → Option<效果集>`：字典形态给 `Some`；有序字节列表与字段形态给 `None`
/// （它们的语义要靠别处还原 ⇒ 只对 `Some` 对账）。
pub fn segment_prefix_bytes(
    m: &IsaModel,
) -> Result<std::collections::BTreeMap<u8, Option<Vec<super::model::PrefixEffect>>>, String> {
    let mut out = std::collections::BTreeMap::new();
    let mut take = |where_: &str, seg: &SegmentDecl| -> Result<(), String> {
        if seg.kind != SegKind::Prefix {
            return Ok(());
        }
        match seg.bytes.clone() {
            Some(SegmentBytes::Effects(map)) => {
                for (byte, effect) in map {
                    let b = parse_byte(&byte).map_err(|e| format!("{where_}.prefix: {e}"))?;
                    let e = effect_from_name(&effect)
                        .ok_or_else(|| format!("{where_}.prefix: 未知的前缀效果名 `{effect}`"))?;
                    out.insert(b, Some(vec![e]));
                }
            }
            Some(SegmentBytes::Raw(list)) => {
                for byte in list {
                    let b = parse_byte(&byte).map_err(|e| format!("{where_}.prefix: {e}"))?;
                    out.insert(b, None);
                }
            }
            None => {}
        }
        Ok(())
    };
    for form in &m.forms {
        if let Some(segs) = &form.segments {
            for seg in segs {
                take(&format!("[form.{}]", form.name), seg)?;
            }
        }
    }
    for inst in &m.instructions {
        if let Some(segs) = &inst.segments {
            for seg in segs {
                take(&format!("[inst.{}]", inst.name), seg)?;
            }
        }
    }
    Ok(out)
}
/// 前缀段 → 经典 `PrefixKey`（三种形态一处实现，form 与指令级共用）。
fn prefix_key(where_: &str, seg: &SegmentDecl) -> Result<PrefixKey, String> {
    if seg.bytes.is_none() && seg.fields.is_some() {
        // ② 字段形态：字节由指令的 `match = { prefix = … }` 给。
        if seg.fields.as_ref().is_some_and(|f| f.is_empty()) {
            return Err(format!(
                "{where_}.prefix: 字段形式的前缀段不能给空的 `fields`"
            ));
        }
        return Ok(PrefixKey::One("field".to_string()));
    }
    if let Some(SegmentBytes::Raw(list)) = seg.bytes.clone() {
        // ③ 有序字节列表：发射序 = 写序。
        if list.is_empty() {
            return Err(format!("{where_}.prefix: 有序字节列表不能为空"));
        }
        let mut out = Vec::new();
        for b in list {
            parse_byte(&b).map_err(|e| format!("{where_}.prefix: {e}"))?;
            out.push(b);
        }
        return Ok(if out.len() == 1 {
            PrefixKey::One(out.remove(0))
        } else {
            PrefixKey::Many(out)
        });
    }
    // ① 字节 → 效果名字典。
    let effects = match seg.bytes.clone() {
        Some(SegmentBytes::Effects(map)) => map,
        None => {
            return Err(format!(
                "{where_}.prefix: 前缀段必须给 `bytes`（字节 → 效果名字典、或有序字节列表）\
                 或 `fields`（字节由字段给）"
            ));
        }
        Some(SegmentBytes::Raw(_)) => unreachable!("裸字节列表已在上面处理"),
    };
    let mut parts = Vec::new();
    for (byte, effect) in effects {
        if effect_from_name(&effect).is_none() {
            return Err(format!(
                "{where_}.prefix: 未知的前缀效果名 `{effect}`（可用：{}）",
                super::model::PrefixEffect::NAMES.join(" / ")
            ));
        }
        parse_byte(&byte).map_err(|e| format!("{where_}.prefix: {e}"))?;
        if matches!(
            effect_from_name(&effect),
            Some(super::model::PrefixEffect::Opsize(_))
        ) {
            parts.push("opsize".to_string());
        } else {
            parts.push(byte);
        }
    }
    Ok(if parts.len() == 1 {
        PrefixKey::One(parts.remove(0))
    } else {
        PrefixKey::Many(parts)
    })
}

/// 段字段值 → 经典标量（目前只做 `opcode`/扩展码；`imm` 值留给后续片）。
fn lower_stream_instructions(m: &mut IsaModel) {
    let stream_forms: Vec<String> = m
        .forms
        .iter()
        .filter(|f| f.segments.is_some())
        .map(|f| f.name.clone())
        .collect();
    for inst in &mut m.instructions {
        // 走段路径的两种指令：**form 是段形态**，或**自己带结构段**（选项 B）。
        let via_form = inst.form.as_ref().is_some_and(|f| stream_forms.contains(f));
        if !via_form && inst.segments.is_none() {
            continue;
        }
        // **没有 `match` 也要往下走**：`bind`（操作数 → reg/rm）与它无关，
        // 早退会让"只有 segments + bind 的指令"丢掉 `modrm`（实测：MOVZX_R8_MEM 的
        // 生效键退化成 `{escape, opsize}`，而 validate 依然通过）。
        if let Some(mt) = inst.fields.clone() {
            let mut rest = std::collections::BTreeMap::new();
            // 段字段的**常量**值走 `match`（整数），**操作数绑定**走 `bind`（名字）——两者分工：
            //   match = { opcode = 0x8B }            → Instruction.opcode
            //   match = { reg = 2 }                  → Modrm.reg = Ext(2)（x86 的 `/2` 扩展码）
            //   bind  = { reg = "dst", rm = "[mem]" }→ Modrm.reg = Op("dst") / rm = "[mem]"
            let mut ext_reg: Option<u64> = None;
            for (k, v) in mt {
                match k.as_str() {
                    "opcode" => {
                        inst.opcode = Some(v);
                    }
                    "reg" => {
                        // 扩展码（x86 的 `/0`..`/7`）：整数常量。
                        ext_reg = Some(v);
                    }
                    _ => {
                        rest.insert(k, v);
                    }
                }
            }
            if let Some(n) = ext_reg {
                // 与 `bind`（可能已经设了 rm）**合并**，不覆盖另一半。
                let base = inst.enc.modrm.clone().unwrap_or(super::model::ModrmMap {
                    reg: None,
                    rm: None,
                });
                inst.enc.modrm = Some(super::model::ModrmMap {
                    reg: Some(super::model::ModrmReg::Ext(n)),
                    rm: base.rm,
                });
            }
            inst.fields = Some(rest);
        }
        // **无 form 的指令**（选项 B）拿不到 `field_decl` 里的 vlen `bind` 翻译
        //（那条路要求指令有 form）⇒ 在这里补上同样的 reg/rm 绑定。
        if !via_form && let Some(bind) = inst.bind.clone() {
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
}

fn lower_one(form: &mut Form, fixed: bool) -> Result<(), String> {
    let segs = form.segments.clone().unwrap_or_default();
    if segs.is_empty() {
        return Err(format!(
            "[form.{}]: `segments` 不能为空（stream 形态至少要一段）",
            form.name
        ));
    }
    let fname = form.name.clone();
    let mut keys = EncKeys::default();
    let mut fields: Vec<FieldDecl> = form.fields.clone().unwrap_or_default();
    let mut seen: Vec<SegKind> = Vec::new();
    let mut has_modrm = false;
    let mut imm_bits: u32 = 0;
    for seg in &segs {
        if let Some(prev) = seen.iter().find(|k| **k == seg.kind) {
            return Err(format!(
                "[form.{fname}]: 段 kind `{}` 出现两次（每段至多一次）",
                kind_name(*prev)
            ));
        }
        seen.push(seg.kind);
        // 段内位域并进 form 的字段表（W2 一处展开：位域表 / opcode_field / operand_fields）。
        if let Some(fs) = &seg.fields {
            fields.extend(fs.iter().cloned());
        }
        match seg.kind {
            SegKind::Prefix | SegKind::PrefixIf => {
                // 三种前缀段：
                // ① `bytes = { "0x66" = "opsize16" }`——**字节是常量 + 效果名**（哪个字节代表什么效果）；
                // ② `fields = ["prefix[7:0]"]`——**字节由字段给**（SSE 的 66/F2/F3/0 逐指令不同，
                //    值写在指令的 `match = { prefix = 0xF2 }` 里）；
                // ③ `bytes = ["0xF2", "0xF0"]`——**有序字节列表**（发射序 = 写序；效果名沿用
                //    全局前缀表，W4.4 才收敛到 form）。XACQUIRE+XACQUIRE 这类多前缀指令必须用它：
                //    字典形态按字节字典序排，会把 `0xF2 0xF0` 排反。
                if seg.bytes.is_none() && seg.fields.is_some() {
                    keys.prefix = Some(PrefixKey::One("field".to_string()));
                    // 段内字段已经并入 `fields`（上面统一处理），指令的 `match.prefix` 继续生效。
                    // 效果名/字节校验留给后续片（那时前缀表按 form 显式化）。
                    if seg.fields.as_ref().is_some_and(|f| f.is_empty()) {
                        return Err(format!(
                            "[form.{fname}].prefix: 字段形式的前缀段不能给空的 `fields`"
                        ));
                    }
                    // 跳过下面的 bytes 分支
                } else if let Some(SegmentBytes::Raw(list)) = seg.bytes.clone() {
                    // ③ 有序字节列表：**发射序 = 写序**（效果名沿用全局前缀表，W4.4 才收敛到 form）。
                    if list.is_empty() {
                        return Err(format!("[form.{fname}].prefix: 有序字节列表不能为空"));
                    }
                    let mut out = Vec::new();
                    for b in list {
                        parse_byte(&b).map_err(|e| format!("[form.{fname}].prefix: {e}"))?;
                        out.push(b);
                    }
                    keys.prefix = Some(if out.len() == 1 {
                        PrefixKey::One(out.remove(0))
                    } else {
                        PrefixKey::Many(out)
                    });
                } else {
                    let effects = match seg.bytes.clone() {
                        Some(SegmentBytes::Effects(map)) => map,
                        // 裸字节列表在上面的 `else if` 里已经处理；这里不可能到达。
                        Some(SegmentBytes::Raw(_)) => Vec::new().into_iter().collect(),
                        None => {
                            return Err(format!(
                                "[form.{fname}].prefix: 前缀段必须给 `bytes`（字节 → 效果名字典、\
                             或有序字节列表）或 `fields`（字节由字段给）"
                            ));
                        }
                    };
                    // 效果名是**闭集**（[`PrefixEffect::NAMES`] 是唯一来源）：写错在这里报，
                    // 不留给下游按字符串比对（三处硬编码名字集一旦不同步就是静默漏派发）。
                    //
                    // 降级到经典 `prefix` 键时口径不同：经典键只在 `"opsize"` 处表达语义
                    //（`PrefixEffect::Opsize(_)` ⇔ 经典写法的 `"opsize"`），其余前缀按**字节**写。
                    //
                    // 已知限制（记入执行清单）：经典校验要求 `"opsize"` **单独出现**，所以
                    // "同时有 opsize 与其它前缀"的 form 现在还降不过去；W4 的"前缀表按 form
                    // 显式化"（段成为唯一事实源）会取代该限制。
                    let mut parts = Vec::new();
                    for (byte, effect) in effects {
                        if effect_from_name(&effect).is_none() {
                            return Err(format!(
                                "[form.{fname}].prefix: 未知的前缀效果名 `{effect}`\
                             （可用：{}）",
                                super::model::PrefixEffect::NAMES.join(" / ")
                            ));
                        }
                        parse_byte(&byte).map_err(|e| format!("[form.{fname}].prefix: {e}"))?;
                        if matches!(
                            effect_from_name(&effect),
                            Some(super::model::PrefixEffect::Opsize(_))
                        ) {
                            parts.push("opsize".to_string());
                        } else {
                            parts.push(byte);
                        }
                    }
                    // 单来源写 `One`（与经典写法/序列化往返一致），多来源写 `Many`。
                    keys.prefix = Some(if parts.len() == 1 {
                        PrefixKey::One(parts.remove(0))
                    } else {
                        PrefixKey::Many(parts)
                    });
                }
            }
            SegKind::Escape | SegKind::Const => {
                let raw = match seg.bytes.clone() {
                    Some(SegmentBytes::Raw(v)) => v,
                    Some(SegmentBytes::Effects(_)) => {
                        return Err(format!(
                            "[form.{fname}].escape: 转义段要写裸字节列表（`bytes = [\"0x0F\"]`）"
                        ));
                    }
                    None => {
                        return Err(format!(
                            "[form.{fname}].escape: 转义段必须给 `bytes`（裸字节列表）"
                        ));
                    }
                };
                let mut out = Vec::new();
                for b in raw {
                    out.push(parse_byte(&b).map_err(|e| format!("[form.{fname}].escape: {e}"))?);
                }
                keys.escape = Some(out);
            }
            SegKind::Opsize => {
                let w = seg.width.clone().ok_or_else(|| {
                    format!(
                        "[form.{fname}].opsize: 必须给 `width`（如 \"auto\" / \"max\" / 操作数名 / 32 / 64）"
                    )
                })?;
                keys.opsize = Some(w);
            }
            SegKind::Bitfield => {
                // 通用位域拼装段：段内位域已并入 form.fields。
            }
            SegKind::Rex => {
                keys.rex = Some("auto".to_string());
                if let Some(mode) = seg.mode {
                    keys.rex_w = Some(mode);
                } else {
                    let w_default = seg.fields.as_ref().and_then(|fs| {
                        fs.iter()
                            .find(|f| f.name.as_deref() == Some("w"))
                            .and_then(|f| f.default)
                    });
                    let has_w_field = seg
                        .fields
                        .as_ref()
                        .is_some_and(|fs| fs.iter().any(|f| f.name.as_deref() == Some("w")));
                    keys.rex_w = Some(match (has_w_field, w_default) {
                        (true, None) => RexW::Field,
                        (_, Some(0)) => RexW::Auto,
                        (_, Some(_)) => RexW::Always,
                        (false, None) => RexW::Auto,
                    });
                }
            }
            SegKind::Opcode => {
                // 操作码字段必须叫 `opcode`（值由指令的 `match = { opcode = … }` 给）。
                match form_opcode_field(&fields) {
                    Some(name) => {
                        // **只有定宽 ISA 才写 `opcode_field`**：`validate` 用
                        // `opcode_field.is_some()` 判"这是定宽 ISA"（`is_fixed`），vlen 上写它
                        // 会把校验带进定宽分支。vlen 的操作码值走 `Instruction.opcode`
                        // （由 `lower_stream_instructions` 从 `match` 翻译过来）。
                        if fixed {
                            keys.opcode_field = Some(name);
                        }
                    }
                    None => {
                        return Err(format!(
                            "[form.{fname}].opcode: 段里必须有名为 `opcode` 的字段\
                             （位宽 = 操作码字节数）；它的值由指令的 `match` 给"
                        ));
                    }
                }
            }
            SegKind::Modrm => {
                has_modrm = true;
                if let Some(v) = seg.value {
                    keys.modrm_fixed = Some(v);
                }
                if seg.reg.is_some() || seg.rm.is_some() {
                    keys.modrm = Some(super::model::ModrmMap {
                        reg: seg.reg.clone(),
                        rm: seg.rm.clone(),
                    });
                }
            }
            SegKind::OpcodeReg => {
                // `+r` 形式：opcode 字节 = 基值 | (op0 & 7)，REX.B = op0>>3。
                let base = seg.value.ok_or_else(|| {
                    format!(
                        "[form.{fname}].opcode_reg: `+r` 段必须给 `value`（操作码基值，\
                         低 3 位留给寄存器号）"
                    )
                })?;
                keys.opcode_reg = Some(base);
            }
            SegKind::Vex => {
                let spec = seg.vex_spec();
                if spec.map.is_none() && spec.pp.is_none() && spec.w.is_none() && spec.l.is_none() {
                    return Err(format!(
                        "[form.{fname}].vex: VEX 段至少要给一个来源键\
                         （`map`/`pp`/`w`/`l`）——空头等于没声明"
                    ));
                }
                keys.vex = Some(spec);
            }
            SegKind::Evex => {
                let spec = seg.vex_spec();
                if spec.map.is_none() && spec.pp.is_none() && spec.w.is_none() && spec.l.is_none() {
                    return Err(format!(
                        "[form.{fname}].evex: EVEX 段至少要给一个来源键\
                         （`map`/`pp`/`w`/`l`）——空头等于没声明"
                    ));
                }
                keys.evex = Some(spec);
            }
            SegKind::Sib | SegKind::Disp => {
                // 布局段：**没有**对应的语义键——SIB/位移字节由编码器按内存操作数派生
                //（base/index/scale/disp）。段在这里的价值是"把字节布局写进谱"、
                // 让段内字段进 `form.fields` 参与声明期校验与 `--bits` 清点。
            }
            SegKind::Imm => {
                let fs = seg.fields.as_ref().ok_or_else(|| {
                    format!("[form.{fname}].imm: 立即数段必须给 `fields`（声明宽度）")
                })?;
                for f in fs {
                    imm_bits = imm_bits.max(f.bits());
                }
                keys.imm = Some(imm_bits);
            }
        }
    }
    if !has_modrm {
        // `imm` 之外没有操作数编码段时，不许悄悄留空：stream 形态至少要有 modrm 或 imm。
        let has_operand_seg = segs
            .iter()
            .any(|s| matches!(s.kind, SegKind::Modrm | SegKind::Imm));
        if !has_operand_seg {
            return Err(format!(
                "[form.{fname}]: stream 形态至少要有一段操作数编码（`modrm` 或 `imm`）"
            ));
        }
    }
    form.fields = Some(fields);
    // **段键覆盖、既有键兜底**：form 自己写的语义键（`opsize`/`prefix`/`rex_w`/`escape`…）
    // 必须留下——段只描述"这堆字节怎么排"。整体覆写会把 `opsize = "out"` 这类键冲掉，
    // 后果是解码/编码按错误宽度裁决（实测：`MOV64_RR` 的 `48 89 C1` 被解成 32 位）。
    form.keys = keys.over(&form.keys);
    Ok(())
}

/// form 的字段里名为 `opcode` 者。
fn form_opcode_field(fields: &[FieldDecl]) -> Option<String> {
    fields
        .iter()
        .find(|f| f.name.as_deref() == Some("opcode"))
        .and_then(|f| f.name.clone())
}

fn kind_name(k: SegKind) -> &'static str {
    match k {
        SegKind::Prefix => "prefix",
        SegKind::PrefixIf => "prefix_if",
        SegKind::Escape => "escape",
        SegKind::Const => "const",
        SegKind::Rex => "rex",
        SegKind::Opsize => "opsize",
        SegKind::Bitfield => "bitfield",
        SegKind::Opcode => "opcode",
        SegKind::OpcodeReg => "opcode_reg",
        SegKind::Modrm => "modrm",
        SegKind::Sib => "sib",
        SegKind::Disp => "disp",
        SegKind::Imm => "imm",
        SegKind::Vex => "vex",
        SegKind::Evex => "evex",
    }
}

fn parse_byte(s: &str) -> Result<u8, String> {
    let t = s.trim();
    let v = if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u16::from_str_radix(hex, 16).map_err(|_| format!("`{s}` 不是合法字节（0x00..0xFF）"))?
    } else {
        t.parse::<u16>()
            .map_err(|_| format!("`{s}` 不是合法字节（0x00..0xFF）"))?
    };
    u8::try_from(v).map_err(|_| format!("`{s}` 超出字节范围（0x00..0xFF）"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 段写法与"经典语义键"写法必须降级到**同一份** EncKeys（等价性证明）。
    const STREAM: &str = r#"
[meta]
name = "t"
[encoding]
kind = "prefix_scan"
max_len = 15
[reg.gpr64]
count = 16
[operand.g]
kind = "reg"
class = "gpr64"
[form.S]
segments = [
  { kind = "prefix", bytes = { "0xF0" = "marker" } },
  { kind = "escape", bytes = ["0x0F"] },
  { kind = "rex", fields = ["w[7]", "r[6]", "x[5]", "b[4]"] },
  { kind = "opcode", fields = ["opcode[7:0]"] },
  { kind = "modrm", fields = ["mod[7:6]", "reg[5:3]", "rm[2:0]"] },
]
[inst.N]
form = "S"
match = { opcode = 0x8B }
asm = "n {dst:g:out@reg}, {src:g@rm}"
"#;

    const CLASSIC: &str = r#"
[meta]
name = "t"
[encoding]
kind = "prefix_scan"
max_len = 15
[reg.gpr64]
count = 16
[operand.g]
kind = "reg"
class = "gpr64"
[form.S]
prefix = "0xF0"
escape = [0x0F]
rex = "auto"
rex_w = "field"
[inst.N]
form = "S"
modrm = { reg = "dst", rm = "src" }
asm = "n {dst:g:out}, {src:g}"
"#;

    fn form_of(src: &str) -> Form {
        let m = crate::dsl::parse_and_validate(src).expect("谱合法");
        m.forms.into_iter().find(|f| f.name == "S").expect("form S")
    }

    /// 内存槽已经携带形态信息，绑定中无需再次写方括号。
    #[test]
    fn memory_slot_infers_address_binding() {
        let source = STREAM
            .replace("[form.S]", "[operand.mem]\nkind = \"mem\"\n[form.S]")
            .replace("{src:g@rm}", "{src:mem@rm}");
        let mut model = crate::dsl::parse(&source).expect("语法合法");
        crate::dsl::inline_ops::extract_inline_ops(&mut model).expect("抽取声明");
        let binding = model.instructions[0].bind.as_ref().unwrap();
        assert_eq!(binding.get("rm").map(String::as_str), Some("[src]"));
    }

    /// 变长编码的字段绑定不能被后一个操作数静默覆盖。
    #[test]
    fn competing_stream_bindings_are_rejected() {
        let source = STREAM.replace("{src:g@rm}", "{src:g@reg}");
        let mut model = crate::dsl::parse(&source).expect("语法合法");
        assert!(
            crate::dsl::inline_ops::extract_inline_ops(&mut model)
                .unwrap_err()
                .contains("不能绑定多个操作数")
        );
    }

    #[test]
    fn stream_form_lowers_to_the_same_keys_as_classic() {
        let s = form_of(STREAM);
        assert_eq!(s.keys.prefix, Some(PrefixKey::One("0xF0".into())), "prefix");
        assert_eq!(s.keys.escape, Some(vec![0x0F]), "escape");
        assert_eq!(s.keys.rex.as_deref(), Some("auto"), "rex");
        // 段里 `w` 字段**无默认值** ⇒ 值来自指令的 `match`（经典 `rex_w = "field"`）。
        assert_eq!(s.keys.rex_w, Some(RexW::Field), "rex_w");
        // v23：旧平铺编码键必须在解析期直接拒绝。
        assert!(
            crate::dsl::parse_and_validate(CLASSIC).is_err(),
            "v23 应拒绝平铺 EncKeys"
        );
        // vlen ISA：`opcode_field` 是**定宽**键（`validate` 用它判 `is_fixed`），不设；
        // 指令侧的值由 `match = { opcode = … }` 翻译成 `Instruction.opcode`。
        assert!(s.keys.opcode_field.is_none(), "vlen 不该设 opcode_field");
        // vlen 的 ModRM 发射由操作数驱动 ⇒ form 的 keys 里**不该**被塞一个默认 ModrmMap。
        assert!(s.keys.modrm.is_none(), "modrm 段不应强设 keys.modrm");
        // 段内位域并进了 form.fields（于是 W2 的展开照旧）
        let names: Vec<&str> = s
            .fields
            .as_ref()
            .unwrap()
            .iter()
            .filter_map(|f| f.name.as_deref())
            .collect();
        for n in ["w", "r", "x", "b", "opcode", "mod", "reg", "rm"] {
            assert!(names.contains(&n), "缺字段 {n}：{names:?}");
        }
    }

    #[test]
    fn unknown_segment_kind_lists_the_closed_set() {
        let bad = STREAM.replace("kind = \"escape\"", "kind = \"nope\"");
        let err = format!("{:?}", crate::dsl::parse_and_validate(&bad).unwrap_err());
        assert!(err.contains("unknown variant"), "err: {err}");
        assert!(err.contains("prefix"), "闭集应列在消息里：{err}");
    }

    /// v21 W4.3：段字段值 → 经典标量。指令用 `match = { opcode = … }` 给段字段赋值，
    /// 降级把它翻译成编码器读的 `Instruction.opcode`（**编码器一行不改** ⇒ 字节按构造不变）。
    #[test]
    fn match_opcode_translates_to_instruction_opcode_scalar() {
        let m = crate::dsl::parse_and_validate(STREAM).expect("谱合法");
        let inst = m
            .instructions
            .iter()
            .find(|i| i.name == "N")
            .expect("指令 N");
        assert_eq!(inst.opcode, Some(0x8B), "match.opcode 应翻译成标量");
        assert!(
            !inst
                .fields
                .as_ref()
                .is_some_and(|f| f.contains_key("opcode")),
            "翻译后 match 里不该再留 opcode"
        );
    }
    /// v21 W4.3：变长 ISA 的 `bind` 落到 `modrm`（此前 vlen 完全不读 `bind`，
    /// ModRM 的角色只能靠位置缺省）。
    #[test]
    fn vlen_bind_lands_on_modrm() {
        let m = crate::dsl::parse_and_validate(STREAM).expect("谱合法");
        let inst = m
            .instructions
            .iter()
            .find(|i| i.name == "N")
            .expect("指令 N");
        let modrm = inst.enc.modrm.as_ref().expect("bind 应写进 modrm");
        assert_eq!(
            modrm.reg,
            Some(crate::dsl::model::ModrmReg::Op("dst".into()))
        );
        assert_eq!(modrm.rm.as_deref(), Some("src"));
    }

    /// **v21 W5**：降级重载展开——一条**宽度无关**的规则，引用到两条只在 `word_size` 上
    /// 不同的指令时，自动展开成两条带 `when = { eq = ["rs1_width", …] }` 的规则
    /// （目标第 (4) 项：不必再手写宽度分派）。
    #[test]
    fn width_agnostic_rule_expands_by_word_size() {
        let src = r#"
[meta]
name = "t"
[encoding]
kind = "fixed"
bits = 32
[reg.gpr64]
count = 16
[operand.g]
kind = "reg"
class = "gpr64"
[inst.ADD]
group = "addw"
word_size = 64
opcode = 0x10
asm = "add {dst:g:out}, {src:g}, {src2:g}"
[inst.ADDW]
group = "addw"
word_size = 32
opcode = 0x11
asm = "addw {dst:g:out}, {src:g}, {src2:g}"
[inst.ADDI]
opcode = 0x12
asm = "addi {dst:g:out}, {src:g}, {src2:g}"
[[lower.Copy]]
dispatch = "rs1_width"
insts = ["ADD {g}, {0}, {1}", "ADD {out}, {g}, {1}", "ADDI {out}, {out}, {1}"]
"#;
        let m = crate::dsl::parse_and_validate(src).expect("谱合法");
        let rules: Vec<_> = m
            .lowering
            .iter()
            .filter(|r| r.op.as_str() == "Copy")
            .collect();
        assert_eq!(rules.len(), 2, "应展开成两条（每条候选一条）");
        let mut names: Vec<String> = rules
            .iter()
            .map(|r| r.insts[0].split_whitespace().next().unwrap().to_string())
            .collect();
        names.sort();
        assert_eq!(names, vec!["ADD", "ADDW"], "行首名字应换成各候选名");
        for r in &rules {
            let w = format!("{:?}", r.when);
            assert!(w.contains("rs1_width"), "应带 rs1_width 分派：{w}");
            assert_eq!(
                r.insts[0].split_whitespace().next(),
                r.insts[1].split_whitespace().next(),
                "同一规则的后续重载指令必须使用相同宽度"
            );
            assert!(r.insts[2].starts_with("ADDI "), "不能按前缀替换非重载指令");
        }
    }

    /// **v21 W4.4 守卫**：段里声明的**前缀字节**必须被生效扫描表覆盖，字典形态写了效果名时
    /// 效果必须一致（删 `default_prefix_scan()`、解码条件按 form 前缀段生成之前的安全网）。
    #[test]
    fn segment_prefixes_are_covered_by_the_scan_table() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../isa");
        for (name, file) in [
            ("x86", "x86.toml"),
            ("arm64", "arm64.toml"),
            ("riscv64", "riscv64.toml"),
        ] {
            let text =
                crate::loader::LoadedSpec::load(std::path::Path::new(&format!("{root}/{file}")))
                    .expect("读发行谱")
                    .text;
            let m = crate::dsl::parse_and_validate(&text)
                .unwrap_or_else(|e| panic!("{name} 谱应合法：{e}"));
            let table = effective_prefix_scan(&m);
            for (byte, want) in segment_prefix_bytes(&m).expect("段前缀可抽") {
                let hit = table
                    .iter()
                    .find(|e| e.byte == Some(u64::from(byte)))
                    .unwrap_or_else(|| {
                        panic!("{name}: 段里声明的前缀字节 0x{byte:02X} 不在生效扫描表里")
                    });
                if let Some(want) = want {
                    assert_eq!(
                        hit.effects, want,
                        "{name}: 0x{byte:02X} 的效果与扫描表不一致"
                    );
                }
            }
            // **字段形态**的前缀实际值（`match = { prefix = … }`）也要在表里——
            // 解码靠这些字节区分指令（如 `MOVUPS_*`(0) vs `MOVSS_*`(0xF3)）。
            for byte in match_prefix_bytes(&m) {
                assert!(
                    table.iter().any(|e| e.byte == Some(u64::from(byte))),
                    "{name}: 指令 match.prefix = 0x{byte:02X} 不在生效扫描表里"
                );
            }
        }
    }

    /// v21 W4.3b：**指令级结构段**（选项 B）与经典内联键等价。
    #[test]
    fn instruction_level_segments_match_classic_inline_keys() {
        let stream = r#"
[meta]
name = "t"
[encoding]
kind = "prefix_scan"
max_len = 15
[reg.gpr64]
count = 16
[operand.g]
kind = "reg"
class = "gpr64"
[inst.N]
segments = [
  { kind = "prefix", bytes = ["0xF2"] },
  { kind = "escape", bytes = ["0x0F"] },
  { kind = "modrm" },
]
opcode = 0x10
match = { reg = 2 }
asm = "n {dst:g:out@rm}, {src:g}"
"#;
        let a = crate::dsl::parse_and_validate(stream).expect("段形态合法");
        let ia = &a.instructions[0];
        assert_eq!(ia.opcode, Some(0x10), "opcode");
        assert_eq!(ia.enc.escape, Some(vec![0x0F]), "escape");
        assert_eq!(ia.enc.prefix, Some(PrefixKey::One("0xF2".into())), "prefix");
        assert_eq!(
            ia.enc.modrm,
            Some(crate::dsl::model::ModrmMap {
                reg: Some(crate::dsl::model::ModrmReg::Ext(2)),
                rm: Some("dst".into()),
            }),
            "modrm（扩展码 + rm 绑定）"
        );
    }

    /// 指令级段只接受"能直译成经典键"的 kind：`sib`（布局段）之类仍要放进 form。
    #[test]
    fn instruction_level_segment_rejects_non_structural_kinds() {
        let bad = r#"
[meta]
name = "t"
[encoding]
kind = "prefix_scan"
max_len = 15
[reg.gpr64]
count = 16
[operand.g]
kind = "reg"
class = "gpr64"
[inst.N]
segments = [{ kind = "sib" }]
opcode = 0x10
asm = "n {dst:g:out}"
"#;
        let err = format!("{:?}", crate::dsl::parse_and_validate(bad).unwrap_err());
        assert!(err.contains("不支持"), "err: {err}");
        assert!(err.contains("sib"), "err: {err}");
    }

    #[test]
    fn unknown_prefix_effect_is_rejected_with_the_closed_set() {
        let bad = STREAM.replace("\"0xF0\" = \"marker\"", "\"0xF0\" = \"locked\"");
        let err = format!("{:?}", crate::dsl::parse_and_validate(&bad).unwrap_err());
        assert!(err.contains("locked"), "err: {err}");
        assert!(err.contains("opsize<bits>"), "效果语法应列在消息里：{err}");
    }

    /// `opsize16`（闭集名）降级到经典键的 `"opsize"`（经典口径），单独出现时合法。
    #[test]
    fn opsize16_effect_lowers_to_classic_opsize() {
        let stream = STREAM.replace(
            "{ kind = \"prefix\", bytes = { \"0xF0\" = \"marker\" } },",
            "{ kind = \"prefix\", bytes = { \"0x66\" = \"opsize16\" } },",
        );
        let s = form_of(&stream);
        assert_eq!(
            s.keys.prefix,
            Some(PrefixKey::One("opsize".into())),
            "opsize16 ⇔ 内部 \"opsize\""
        );
    }

    #[test]
    fn vex_segment_without_any_source_key_is_rejected() {
        let bad = STREAM.replace(
            "{ kind = \"opcode\", fields = [\"opcode[7:0]\"] }",
            "{ kind = \"opcode\", fields = [\"opcode[7:0]\"] }, { kind = \"vex\" }",
        );
        let err = format!("{:?}", crate::dsl::parse_and_validate(&bad).unwrap_err());
        assert!(err.contains("vex"), "err: {err}");
        assert!(err.contains("至少要给一个来源键"), "err: {err}");
    }

    #[test]
    fn opcode_reg_segment_needs_value() {
        let bad = STREAM.replace(
            "{ kind = \"opcode\", fields = [\"opcode[7:0]\"] }",
            "{ kind = \"opcode_reg\" }",
        );
        let err = format!("{:?}", crate::dsl::parse_and_validate(&bad).unwrap_err());
        assert!(err.contains("opcode_reg"), "err: {err}");
        assert!(err.contains("value"), "err: {err}");
    }

    /// VEX 段 + `+r` 段 + 布局段（sib/disp）与经典写法等价。
    #[test]
    fn vex_and_opcode_reg_segments_lower_like_classic_keys() {
        let src = r#"
[meta]
name = "t"
[encoding]
kind = "prefix_scan"
max_len = 15
[reg.gpr64]
count = 16
[reg.fpr128]
count = 16
[operand.g]
kind = "reg"
class = "gpr64"
[operand.f]
kind = "reg"
class = "fpr128"
[form.V]
segments = [
  { kind = "vex", map = "field", pp = "0x0F", w = "0", l = "0" },
  { kind = "opcode", fields = ["opcode[7:0]"] },
  { kind = "modrm", fields = ["mod[7:6]", "reg[5:3]", "rm[2:0]"] },
  { kind = "sib", fields = ["scale[7:6]", "index[5:3]", "base[2:0]"] },
  { kind = "disp", fields = ["disp8[7:0]"] },
]
[inst.N]
form = "V"
match = { opcode = 0x58 }
asm = "n {dst:f:out@reg}, {src:f@rm}"
"#;
        let m = crate::dsl::parse_and_validate(src).expect("谱合法");
        let f = m.forms.iter().find(|f| f.name == "V").unwrap();
        let vex = f.keys.vex.as_ref().expect("vex 键");
        assert_eq!(vex.map.as_deref(), Some("field"));
        assert_eq!(vex.pp.as_deref(), Some("0x0F"));
        assert_eq!(vex.w.as_deref(), Some("0"));
        // 布局段的字段也进了 form.fields（参与校验与 --bits 清点）
        let names: Vec<&str> = f
            .fields
            .as_ref()
            .unwrap()
            .iter()
            .filter_map(|x| x.name.as_deref())
            .collect();
        for n in [
            "opcode", "mod", "reg", "rm", "scale", "index", "base", "disp8",
        ] {
            assert!(names.contains(&n), "缺字段 {n}：{names:?}");
        }
    }

    #[test]
    fn duplicate_segment_kind_is_rejected() {
        let bad = STREAM.replace(
            "{ kind = \"modrm\", fields = [\"mod[7:6]\", \"reg[5:3]\", \"rm[2:0]\"] }",
            "{ kind = \"modrm\", fields = [\"rm[2:0]\"] }, { kind = \"modrm\" }",
        );
        let err = format!("{:?}", crate::dsl::parse_and_validate(&bad).unwrap_err());
        assert!(err.contains("modrm"), "err: {err}");
        assert!(err.contains("两次"), "err: {err}");
    }

    #[test]
    fn bad_byte_literal_is_reported() {
        let bad = STREAM.replace("bytes = [\"0x0F\"]", "bytes = [\"0x1FF\"]");
        let err = format!("{:?}", crate::dsl::parse_and_validate(&bad).unwrap_err());
        assert!(err.contains("0x1FF"), "err: {err}");
    }
}

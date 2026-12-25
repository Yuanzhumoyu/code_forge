//! ISA-DSL 静态体检（v19 V4）：**不执行、不编译**，只回答"这份谱里有没有写了却用不上 /
//! 自相矛盾 / 覆盖不到的东西"。
//!
//! 与 `validate` 的分工：`validate` 判"对不对"（错就编译不过），lint 判"干不干净 / 有没有
//! 笔误 / 覆盖率如何"（合法但可疑）。所以 lint 有自己的子命令与退出码（`forge-isa lint`），
//! 且**零误报**是硬要求——凡是有"作者可能故意这么写"空间的规则都不进默认档。
//!
//! 规则清单（V4a/V4b/V4c；全部只看模型 / 合并后的文本，锚到 TOML 行列）。多文件谱走
//! [`lint_loaded`]：结论的行号经 `LoadedSpec::map_line` 落回来源文件，与 `validate` 同口径。
//!
//! 1. `LINT-UNUSED-SLOT`：`[operand.<名字>]` 没有被任何 `asm` 内联声明引用；
//! 2. `LINT-UNUSED-FORM`：`[form.<名>]` 没有被任何指令 / 模板 `body.form` 引用；
//! 3. `LINT-UNUSED-BITFIELD`（V4b）：`[conventions.bitfields]` 的位域名在整份谱里**只出现在
//!    声明处**。判据故意用**文本标识符计数**而不是"遍历模型找引用点"——引用形态太多
//!    （form 的 `operand_fields`、指令/模板 `fields`、编码键、asm 占位符…），枚举必然漏、
//!    漏了就成误报；文本计数的代价只是"注释里提到也算引用"（漏报，可接受）。
//! 4. `LINT-BITFIELD-OVERLAP`（V4c）：**同一条指令的生效字段视图**里两个位域抢同一批位。
//!    必须按"form 预设 ⊕ 指令覆盖"后的**逐指令视图**判定——按整张 `[conventions.bitfields]`
//!    表判会把 riscv 的 `shamt5`/`shamt6`、`funct5`/`funct6`/`funct7`、arm64 的
//!    `op6`+`imm26`、两边的 `word`（全字常量）这类"同一批位的多种解释"全判成错。
//! 5. `LINT-REF-UNUSED`（V4c）：指令声明了 `ref`，但**没有任何** lowering / pattern / emit /
//!    pseudo / spill 模板行首引用它——多态分派用不上它（拼错名字时尤其隐蔽）。
//! 6. `LINT-OP-GAP`（V4c，**需要 `--ops <宿主 op 表>`**）：宿主 op 表里有、本谱既没有
//!    `[[lower.<op>]]` 也没有 `树型匹配` 覆盖的 op。按[方案 §10.3]的口径**三类分开**：
//!    终结指令（生成的 `lower_terminator` 按 `TermKind` 分派，谱里根本不该有）与宿主管线
//!    直查的 op 都**不算**缺口，只有"真缺口"才报（另有 `LintReport::ops_coverage` 给口径）。
//!
//! **一行锚定是近似的**：位域的锚定走 `DeclIndex::anchor`，它会按名字找行——名字若不是
//! 独立标识符（如 `p6` 是 `op6` 的子串），可能落到同一节里邻近的行上。消息里始终带着
//! 位域名，因此不影响可操作性与"零误报"判据。
//!
//! **不重复报解析期已经拦住的东西**：模板行里的键笔误（`typo_key = 1`）在 `TemplateRow` 的
//! `deny_unknown_fields` 下就是硬错误，lint 再报一次只会变成噪声——这条规则写完才发现，
//! 直接删掉（留这条注释给后来者）。
//!
//! [方案 §10.3]: ../../../../docs/archive/forge-isa-dsl-v19-plan.md

use std::collections::{BTreeMap, BTreeSet};

use crate::dsl::diag::DeclIndex;
use crate::dsl::model::{Bitfield, EncKeys, EncodingKind, Instruction, IsaModel};
use crate::report::DiagLine;

/// 宿主 op 表里**由生成的 `lower_terminator` 处理**的 op（按 `TermKind` 分派）。
///
/// 这些 op 在谱里**不该**有 `[[lower.<op>]]`（V0 实测：三份发行谱一个都没有），因此
/// "宿主有而谱里没有"不算缺口。名单与 `forge-codegen` 的 `GenLowerTerminator` 实现集
/// 一一对应；漏一个就会变成误报，多一个会漏报——守卫
/// `tests/lint_shipped.rs::op_gap_matches_section_10_3` 把三谱的缺口数钉成 3/42/95
/// （`VaStart` 于 2026-09-30 进 `ops.toml`、2026-10-01 归入 [`HOST_PIPELINE_OPS`]，
/// 因此"宿主管线"一列由 7 变 8，三谱的缺口数与覆盖数不变）。
pub const TERMINATOR_OPS: [&str; 8] = [
    "Ret",
    "Jmp",
    "Br",
    "Switch",
    "Unreachable",
    "Invoke",
    "Resume",
    "AsmBr",
];

/// 宿主**直查**（不走 `[[lower.<op>]]`）的 op：宿主里有 `Opcode::X` 的专门路径。
///
/// 包括按目标事实展开的位操作、检查算术，以及调用、聚合等专门路径。
/// `VaStart` 按 ABI 保存区和游标布局展开；最终仍依赖目标声明的访存和帧地址能力。
/// 这里表示不需要独立的同名 lowering，不表示任意目标数据都足以完成编译。
pub const HOST_PIPELINE_OPS: [&str; 52] = [
    "Udiv",
    "Urem",
    "Sdiv",
    "Srem",
    "Rotl",
    "Rotr",
    // 五种位操作按源有效位宽展开，不能因删除 ISA 重复算法而被报告为缺口。
    "Clz",
    "Ctz",
    "Popcnt",
    "Bitreverse",
    "Bswap",
    // 数值转换已统一为整数位图合法化，依赖基础运算而非同名 ISA 规则。
    "Fptosi",
    "Fptoui",
    "FptosiSat",
    "FptouiSat",
    "Sitofp",
    "Uitofp",
    // NaN、带符号零及取整在指令选择前统一展开，不依赖 ISA 的同名规则。
    "Fmin",
    "Fmax",
    "Ffloor",
    "Fceil",
    "Ftrunc",
    "Fround",
    // 精确取余先按有效数建立整数循环，无需 ISA 再声明浮点取余规则。
    "Frem",
    "Bitcast",
    // 向量重排已统一为目标 lane 的标量读写，不再需要 ISA 重复声明同名算法。
    "ShuffleVector",
    "ExtractValue",
    "InsertValue",
    "GetElementPtr",
    "LandingPad",
    "VaStart",
    // VaArg 与 VaStart 同由 va_expand 宿主管线按 ABI 游标布局展开为显式 IR。
    "VaArg",
    // v27：内联 `asm!` 的 `InlineAsm` 由**宿主管线**展开（`forge-codegen` 的
    // `pipeline/inline_asm.rs`：约束解析 → 寄存器绑定 → 交给谱的汇编器），谱里同样
    // **没有也不该有** `[[lower.InlineAsm]]`（它带文本与变长操作数，DSL 表达不了）。
    // 归入这一类后，三谱的"真缺口"数不变（x86 的缺口 4 → 3）。
    "InlineAsm",
    // AsmBr 的逐出口捕获由管线读取物理输出，无独立的机器指令。
    "AsmResult",
    // 检查算术由 wide_split 按 TypeStore 位宽展开，数值与标志同时物化。
    "UaddOverflow",
    "SaddOverflow",
    "UsubOverflow",
    "SsubOverflow",
    "UmulOverflow",
    "SmulOverflow",
    // 饱和边界同样来自源类型，复用通用检查算术后逐肢选择。
    "SaddSat",
    "SsubSat",
    "UaddSat",
    "UsubSat",
    // 源类型比较和选择由管线展开；这里只统计归属，不据此证明目标可执行。
    "Smin",
    "Smax",
    "Umin",
    "Umax",
    "Abs",
    "IsNull",
    "IsNotNull",
    "Freeze",
];

/// 在未声明任何向量寄存器（`RegClass::VEC` / `RegCapability::Vector`）的目标上，
/// 由 `forge-codegen` 的 `vector_scalarize` 宿主管线统一标量化展开的向量 IR op。
pub const VECTOR_SCALARIZE_OPS: [&str; 13] = [
    "Vabs",
    "Vadd",
    "Vbitcast",
    "Vbroadcast",
    "Vconcat",
    "Vconst",
    "Vdiv",
    "Vextract",
    "Vinsert",
    "Vmul",
    "Vneg",
    "Vsplit",
    "Vsub",
];

/// lint 档位（v19 V4c）：两项可选输入。
#[derive(Debug, Clone, Default)]
pub struct LintOpts {
    /// 宿主 op 名清单（用 [`host_ops_from_toml`] 从 `ops.toml` 读出）。
    /// 空 = 不做能力缺口检查（`LINT-OP-GAP` 与覆盖率口径都不出现）。
    pub host_ops: Vec<String>,
    /// 报"声明了却没被任何模板行首引用的 `ref`"（`LINT-REF-UNUSED`）。
    ///
    /// **默认关**：`ref` 有"给未来 lowering 预留引用名"的合法用法——实测三份发行谱有
    /// 28 条（arm64 27 条是给该谱"还没写的整数 lowering"留的多态名，x86 1 条
    /// `vmovups` 疑似残留）。这类"预留 vs 残留"只有作者能判，所以不进默认档
    /// （同"零误报是硬要求"的纪律）；写新谱时打开它抓拼错名字最有用。
    pub check_unused_refs: bool,
    /// 报"指令字里没有任何位域覆盖的位段"（`LINT-UNASSIGNED-BITS`，v19 V4d）。
    ///
    /// **默认关**：只对 `kind = "fixed"` 的 ISA 有意义（变长 ISA 的前缀/REX/ModRM 由
    /// 编码器发射、不在位域表里建模）；即便定宽谱，保留位（必须为 0）**故意不声明**
    /// 也是常见写法——因此它是"评审清单"，不是错误判据。
    pub check_unassigned_bits: bool,
    /// 报"同一 op 的多条 lowering 规则发射形状相同、可合并为一条 `vary` 规则"
    /// （`LINT-VARY-CANDIDATE`，v19 V4d，**只建议**）。
    ///
    /// **默认关**：合并与否是风格与可读性取舍（有的谱故意把两行写开、便于各自演进），
    /// 只有作者能判；打开它用来找"该用 `vary` 却手抄了两遍"的族。
    pub suggest_vary: bool,
    /// 报"三条以上手写指令同形状、可合并为一个 `[family.<名>]`"
    /// （`LINT-FAMILY-CANDIDATE`，v28 P1-3，**只建议**）。
    ///
    /// **默认关**：合并与否是可读性取舍（有的谱故意把每条写开、便于逐条演进），只有作者能判；
    /// 打开它用来找"该用族却手抄了 N 遍"的块（riscv 的 `FCVT` 系就是这样收敛的）。
    pub suggest_family: bool,
    /// 报同助记符 + 同操作数类 ⇒ 两条写法都能匹配、只能靠声明序兜（`LINT-ASM-AMBIG`，v21 W7）。
    ///
    /// **默认关**：发行谱有 3 处已知文本歧义（x86 `movzx`、riscv64 `jalr`、arm64 `movz`），
    /// 它们是**真实**的靠声明序兜，修它们属语义取舍 ⇒ 列为评审清单。
    pub check_asm_ambiguity: bool,
}

/// 能力缺口口径（[方案 §10.3] 的四类计数）。只在给了 `--ops` 时出现。
///
/// [方案 §10.3]: ../../../../docs/archive/forge-isa-dsl-v19-plan.md
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpsCoverage {
    /// 本谱 `[[lower.<op>]].op` ∪ `树型匹配` 根 op 覆盖了几条宿主 op。
    pub covered: usize,
    /// 宿主 op 里的终结指令（不进 lowering，不算缺口）。
    pub terminators: usize,
    /// 宿主 op 里由宿主管线直查的（不算缺口）。
    pub host_pipeline: usize,
    /// **真缺口**：宿主有、本谱没有覆盖，也不是上面两类。
    pub gaps: Vec<String>,
}

/// 体检结果：结论 + （可选）能力缺口口径。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LintReport {
    pub findings: Vec<DiagLine>,
    pub ops_coverage: Option<OpsCoverage>,
}

/// 对一个**已加载**的谱文件做体检（解析失败时返回诊断，交给调用方按 `validate` 的样式渲染）。
pub fn lint_source(source: &str) -> Result<Vec<DiagLine>, Vec<DiagLine>> {
    lint_source_opts(source, &LintOpts::default()).map(|r| r.findings)
}

/// 带档位的体检（v19 V4c：`--ops` 走能力缺口检查）。
pub fn lint_source_opts(source: &str, opts: &LintOpts) -> Result<LintReport, Vec<DiagLine>> {
    let model = match crate::dsl::parse_and_validate(source) {
        Ok(m) => m,
        Err(e) => return Err(Vec::from(&e)),
    };
    let idx = DeclIndex::build(source);
    Ok(checks(&model, source, &idx, opts))
}

/// 对**已加载**的谱做体检（支持 `include`）：结论的合并行号映射回来源文件。
///
/// [`lint_source_opts`] 看到的是一份合并文本，行号也指向它；多文件谱里那不是用户
/// 能打开的 `路径:行`。这里与 `report::validate_loaded` 同口径，用
/// [`crate::loader::LoadedSpec::map_line`] 把每条结论（以及解析失败的诊断）落回
/// **真正写那一行的文件**——`forge-isa lint` 因此与 `validate` 一样可点击。
pub fn lint_loaded(
    spec: &crate::loader::LoadedSpec,
    opts: &LintOpts,
) -> Result<LintReport, Vec<DiagLine>> {
    let map = |d: &mut DiagLine| {
        let (file, line) = spec.map_line(d.line);
        d.file = Some(file.display().to_string());
        d.line = line;
    };
    match lint_source_opts(&spec.text, opts) {
        Ok(mut report) => {
            report.findings.iter_mut().for_each(map);
            Ok(report)
        }
        Err(mut diags) => {
            diags.iter_mut().for_each(map);
            Err(diags)
        }
    }
}

/// 从宿主 op 表（`crates/foundation/forge-ir/ops.toml`）里取 op 名清单。
///
/// 只认 `[[op]]` 风格的条目里的 `name = "…"`（其余字段是宿主自己的元数据，DSL 不解释；
/// 复数的 `[[ops]]` 是旧宽松写法，v21 起不再接受）。
/// 这样"宿主能力"始终是**宿主的数据**，DSL 侧不留第二份会漂移的名单。
pub fn host_ops_from_toml(text: &str) -> Result<Vec<String>, String> {
    // 走 serde 的**文档**解析器（与 `dsl::parse` 同一入口）；`Value` 自己的 `FromStr`
    // 在本仓的 `toml` 版本里是"解析单个值"，喂整份文档会报 `unexpected content`。
    let value: toml::Value =
        toml::from_str(text).map_err(|e| format!("宿主 op 表不是合法 TOML：{e}"))?;
    let mut out = Vec::new();
    let collect = |out: &mut Vec<String>, table: &toml::value::Table| {
        if let Some(name) = table.get("name").and_then(|v| v.as_str()) {
            out.push(name.to_string());
        }
    };
    match &value {
        toml::Value::Array(items) => {
            for it in items {
                if let toml::Value::Table(t) = it {
                    collect(&mut out, t);
                }
            }
        }
        toml::Value::Table(t) => {
            // `crates/foundation/forge-ir/ops.toml` 的形态：顶层 `[[op]]`（116 条）。
            // v21（D4 #19）：**唯一拼法** —— 复数的 `[[ops]]` 不再接受（旧的宽松兼容已删，
            // 见 `tests::host_ops_rejects_plural_spelling`），写错直接报错并点名正确拼法。
            let arr = match t.get("op") {
                Some(toml::Value::Array(items)) => Some(items),
                _ => None,
            };
            match arr {
                Some(items) => {
                    for it in items {
                        if let toml::Value::Table(inner) = it {
                            collect(&mut out, inner);
                        }
                    }
                }
                None => {
                    return Err(
                        "宿主 op 表里没读到 `[[op]]` 数组——期望每个 op 一条 + `name = \"…\"`\
                         （v21 起复数 `[[ops]]` 不再接受）"
                            .into(),
                    );
                }
            }
        }
        _ => return Err("宿主 op 表顶层应是 `[[op]]` 数组".into()),
    }
    if out.is_empty() {
        return Err("宿主 op 表里没读到任何 op 名（期望 `[[op]]` + `name = \"…\"`）".into());
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// 位域名在源码里出现的次数（按标识符边界算，避免 `imm1` 命中 `imm12`）。
fn count_ident(source: &str, name: &str) -> usize {
    let bytes = source.as_bytes();
    let mut n = 0;
    let mut from = 0;
    while let Some(rel) = source[from..].find(name) {
        let at = from + rel;
        let before_ok = at == 0 || !is_ident_byte(bytes[at - 1]);
        let end = at + name.len();
        let after_ok = end >= bytes.len() || !is_ident_byte(bytes[end]);
        if before_ok && after_ok {
            n += 1;
        }
        from = end;
    }
    n
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// 全部规则的实现。
fn checks(m: &IsaModel, source: &str, idx: &DeclIndex, opts: &LintOpts) -> LintReport {
    let mut out = Vec::new();

    // ── 1. 未被引用的操作数槽 ──
    let mut used_slots: BTreeSet<String> = BTreeSet::new();
    let mut all_ops: Vec<String> = m
        .instructions
        .iter()
        .flat_map(|i| i.ops.iter().flatten())
        .cloned()
        .collect();
    all_ops.extend(body_ops(m));
    for op in &all_ops {
        if let Some(slot) = op.split(':').nth(1) {
            used_slots.insert(slot.trim().to_string());
        }
    }
    for s in m.operand_slots.iter() {
        if !used_slots.contains(&s.name) {
            out.push(anchor(
                idx,
                &format!("[operand.{}]", s.name),
                "LINT-UNUSED-SLOT",
                format!(
                    "槽 '{}' 没有被任何 `ops` 引用（写了却用不上）——删掉它，或把它写进某条指令的 `ops`",
                    s.name
                ),
            ));
        }
    }

    // ── 2. 未被引用的编码形式 ──
    let mut used_forms: BTreeSet<String> = BTreeSet::new();
    for f in m.instructions.iter().filter_map(|i| i.form.as_ref()) {
        used_forms.insert(f.clone());
    }
    for t in &m.templates {
        if let Some(f) = t
            .body
            .as_ref()
            .and_then(|b| b.get("form"))
            .and_then(|v| v.as_str())
        {
            used_forms.insert(f.to_string());
        }
    }
    for f in m.forms.iter() {
        if !used_forms.contains(&f.name) {
            out.push(anchor(
                idx,
                &format!("[form.{}]", f.name),
                "LINT-UNUSED-FORM",
                format!(
                    "form '{}' 没有被任何指令/模板引用（写了却用不上）——删掉它，或写 `form = \"{}\"`",
                    f.name, f.name
                ),
            ));
        }
    }

    // ── 3. 未被任何地方引用的位域 ──
    //
    // v21 W2 起**声明在 form 的 `fields` 里**，而引用可能是**隐含的**（`operand_fields`
    // 由 `ops` 序按口径 A 派生、不写进 TOML）⇒ 旧的"文本出现次数 ≤ 1"判据会误报
    // （实测：riscv `imm_b`/`imm_j`/`imm_s`/`shamt6`、arm64 各 form 的 `<form>.opcode`）。
    // 新判据 = 文本计数 **且** 不在模型引用集里：
    //   opcode_field + 逐指令 operand_fields + `match` 键 + 槽的多字段落点。
    let mut referenced: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for inst in &m.instructions {
        if let Some(fs) = &inst.fields {
            referenced.extend(fs.keys().cloned());
        }
        let preset = inst
            .form
            .as_ref()
            .and_then(|name| m.forms.iter().find(|f| &f.name == name));
        let enc = inst
            .enc
            .over(&preset.map(|f| f.keys.clone()).unwrap_or_default());
        if let Some(f) = &enc.opcode_field {
            referenced.insert(f.clone());
        }
        referenced.extend(enc.operand_fields.iter().flatten().cloned());
        if let Ok((uses, _)) = crate::dsl::codegen::parse_asm_decl(
            &inst.asm,
            inst.ops.as_deref(),
            &inst.name,
            &m.variant_param_names(),
        ) {
            for op in &uses {
                if let Some(slot) = m.operand_slots.iter().find(|s| s.name == op.slot)
                    && let Some(sfields) = &slot.fields
                {
                    referenced.extend(sfields.iter().cloned());
                }
            }
        }
    }
    for (i, name) in m.conventions.bitfields.keys().enumerate() {
        if !referenced.contains(name) && count_ident(source, name) <= 1 {
            out.push(anchor(
                idx,
                &format!("[conventions.bitfields] #{i} ('{name}')"),
                "LINT-UNUSED-BITFIELD",
                format!(
                    "位域 '{name}' 只出现在声明处——没有任何 form/指令/模板/编码键引用它，删掉它"
                ),
            ));
        }
    }

    // ── 3b. `[form.<名>]` 的字段没有任何指令绑定（v22 ③）──
    //
    // 与位域同口径：**文本标识符计数** + 逐指令的 `referenced` 集合（`opcode_field`、
    // `operand_fields`、操作数槽的 `fields`）。名字在多张 form 里复用时计数 ≥2 ⇒ 不报
    //（lint 的硬要求是零误报，宁可漏报）。
    let mut seen_fields: BTreeSet<String> = BTreeSet::new();
    for form in &m.forms {
        let Some(fields) = &form.fields else { continue };
        for f in fields {
            let Some(name) = f.name.as_deref() else {
                continue;
            };
            if !seen_fields.insert(name.to_string()) {
                continue;
            }
            if !referenced.contains(name) && count_ident(source, name) <= 1 {
                out.push(anchor(
                    idx,
                    &format!("[form.{}]", form.name),
                    "LINT-FORM-FIELD-UNUSED",
                    format!(
                        "form 字段 '{name}' 只出现在声明处——没有任何指令绑定它\
                         （`modrm`/编码键/asm 内联声明都没引用）。删掉它，或补上绑定"
                    ),
                ));
            }
        }
    }

    // ── 4. 同一条指令的字段视图里位域重叠（V4c）──
    out.extend(bitfield_overlaps(m, idx));

    // ── 5. 声明了却没人引用的 `ref`（V4c，`--refs` 才开）──
    if opts.check_unused_refs {
        out.extend(unused_refs(m, idx));
    }

    // ── 6. 能力缺口（V4c，需 `--ops`）──
    let ops_coverage = op_gap(m, opts, idx, &mut out);

    // ── 7. 未指定位（V4d，`--bits` 才开）──
    if opts.check_unassigned_bits {
        out.extend(unassigned_bits(m, idx));
    }

    // ── 8. 可合并为 `vary` 的族（V4d，`--suggest` 才开，只建议）──
    if opts.suggest_vary {
        out.extend(vary_candidates(m, idx));
    }

    // ── 9. asm 歧义（v21 W7，`--ambiguity` 才开）：同助记符 + 同操作数类 ⇒ 靠声明序兜 ──
    if opts.check_asm_ambiguity {
        out.extend(asm_ambiguity(m, idx));
    }

    // ── 10. 可合并为族的手写指令（v28 P1-3，`--suggest` 才开，只建议）──
    if opts.suggest_family {
        out.extend(family_candidates(m, idx));
    }

    LintReport {
        findings: out,
        ops_coverage,
    }
}

// ─────────────────────── 规则 4：位域重叠 ───────────────────────

/// 位域的字位区间（`pieces` 展开成多段；`word` 这类全字常量是单段 `[0, 32)`）。
fn bit_ranges(bf: &Bitfield) -> Vec<(u32, u32)> {
    match &bf.pieces {
        Some(ps) => ps.iter().map(|p| (p.offset, p.offset + p.width)).collect(),
        None => match (bf.offset, bf.width) {
            (Some(o), Some(w)) => vec![(o, o + w)],
            _ => Vec::new(),
        },
    }
}

/// 一条指令**生效的**字段视图：`form` 预设 ⊕ 指令级覆盖后的编码键 + 指令 `fields` 的键
/// （+ 真用 ModRM 时的两个约定字段）→ 位域名 → 字位区间。
///
/// 规则 4（重叠）与规则 7（未指定位）**共用这一份判定**：两处各算一遍必然漂移，
/// 而"视图"正是这两条规则唯一容易写错的地方（按整张表判会误伤合法的多重解释）。
fn used_bit_ranges(m: &IsaModel, inst: &Instruction) -> BTreeMap<String, Vec<(u32, u32)>> {
    let preset = inst
        .form
        .as_ref()
        .and_then(|name| m.forms.iter().find(|f| &f.name == name));
    let enc = inst
        .enc
        .over(&preset.map(|f| f.keys.clone()).unwrap_or_default());
    let empty = std::collections::BTreeMap::new();
    let fields: &std::collections::BTreeMap<String, u64> = inst.fields.as_ref().unwrap_or(&empty);
    let mut names: Vec<String> = fields.keys().cloned().collect();
    if let Some(f) = &enc.opcode_field {
        names.push(f.clone());
    }
    names.extend(enc.operand_fields.iter().flatten().cloned());
    // 注（v21 W2 口径）：**不**把 form 里声明的全部字段算作本指令的覆盖——
    // 那样会让互斥常量（riscv `funct7` vs `aq`/`funct5`、arm64 各 form 的 `opcode`）
    // 在同一条指令的视图里互相重叠（LINT-BITFIELD-OVERLAP 误报）。
    // 代价：form 声明但本指令**未绑定**的槽（如 `I` 形的 `imm12` 对 `mv`）不再算覆盖，
    // 于是 `--bits` 清单会如实变长——那是"这些位按缺省 0 发射"的真实描述，
    // 基线在 `tests/lint_shipped.rs` 里随之上调并注明原因。
    // 多字段落点（`[operand.<名字>].encode` + `fields`）：一个操作数摊到多个位域，
    // `operand_fields` 只写了首字段——其余字段也是这条指令**真的用到**的位，必须进视图，
    // 否则规则 7 会把它们报成"没有任何位域覆盖"（实测 `TBZX` 的 `b5`[31] 被误报）。
    if let Ok((uses, _)) = crate::dsl::codegen::parse_asm_decl(
        &inst.asm,
        inst.ops.as_deref(),
        &inst.name,
        &m.variant_param_names(),
    ) {
        for op in &uses {
            if let Some(slot) = m.operand_slots.iter().find(|s| s.name == op.slot)
                && (slot.fields.is_some() || slot.codec.is_some())
                && let Some(sfields) = &slot.fields
            {
                names.extend(sfields.iter().cloned());
            }
        }
    }
    if (enc.modrm.is_some() || enc.modrm_fixed.is_some())
        && let Some(md) = &m.conventions.modrm
    {
        names.extend(
            [md.reg_field.clone(), md.rm_field.clone()]
                .into_iter()
                .flatten(),
        );
    }
    names.sort();
    names.dedup();
    let mut ranges: BTreeMap<String, Vec<(u32, u32)>> = BTreeMap::new();
    for n in names {
        if let Some(bf) = m.conventions.bitfields.get(&n) {
            ranges.insert(n, bit_ranges(bf));
        }
    }
    ranges
}

/// 逐指令判"两个字段抢同一批位"。消息里给出双方区间，便于直接改 TOML。
///
/// **段内字段（v21 W4 的 stream）不参与**：它们各自属于**自己的段**（前缀字节、REX 字节、
/// ModRM 字节各占一个字节空间），位区间是**段内偏移**而非同一个字里的位——按字内区间判
/// 会把 `prefix`[0,8) 与 `w`[7,8) 判成"抢同一批位"（实测误报）。
fn bitfield_overlaps(m: &IsaModel, idx: &DeclIndex) -> Vec<DiagLine> {
    let mut out = Vec::new();
    // 所有段内字段名（跨全部 form 收集；同名即视为段内字段——段字段名是谱作者的命名空间）。
    let mut seg_fields: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for f in &m.forms {
        if let Some(segs) = &f.segments {
            for s in segs {
                if let Some(fs) = &s.fields {
                    for d in fs {
                        if let Some(n) = &d.name {
                            seg_fields.insert(n.clone());
                        }
                    }
                }
            }
        }
    }
    for inst in &m.instructions {
        let ranges = used_bit_ranges(m, inst);
        let names: Vec<&str> = ranges
            .keys()
            .map(String::as_str)
            .filter(|n| !seg_fields.contains(*n))
            .collect();
        for (i, a) in names.iter().enumerate() {
            for b in names.iter().skip(i + 1) {
                let Some((ra, rb)) = overlapping(&ranges[*a], &ranges[*b]) else {
                    continue;
                };
                out.push(anchor(
                    idx,
                    &format!("[inst.{}]", inst.name),
                    "LINT-BITFIELD-OVERLAP",
                    format!(
                        "位域 '{a}' [{}, {}) 与 '{b}' [{}, {}) 在同一条指令的字段视图里重叠——\
                         两者抢同一批位（编码互相覆盖）；确认哪一个才是这条指令的字段，\
                         或把指令拆成两条（不同字段视图）",
                        ra.0, ra.1, rb.0, rb.1
                    ),
                ));
            }
        }
    }
    out
}

// ─────────────────────── 规则 7：未指定位（`--bits`） ───────────────────────

/// 指令字里**没有任何位域覆盖**的位段（v19 V4d，opt-in）。
///
/// 只对 `kind = "fixed"` 的 ISA 判：变长 ISA（`prefix_scan`）的前缀/REX/ModRM 由编码器
/// 直接发射、本就不在位域表里建模，按表判必成误报（这正是它不进默认档的原因）。
/// 全字常量（`opcode_field = "word"` 之类覆盖整字）自动无缺口。
fn unassigned_bits(m: &IsaModel, idx: &DeclIndex) -> Vec<DiagLine> {
    if m.encoding.kind != EncodingKind::Fixed {
        return Vec::new();
    }
    let Some(bits) = m.encoding.bits else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for inst in &m.instructions {
        // 指令级 `width` 可覆盖 `[encoding].bits`。
        let bits = inst.width.unwrap_or(bits);
        let ranges = used_bit_ranges(m, inst);
        let covered = union_ranges(ranges.values().flatten().copied().collect());
        let gaps = complement_ranges(&covered, bits);
        if gaps.is_empty() {
            continue;
        }
        let shown: Vec<String> = gaps.iter().map(|(a, b)| format!("[{a}, {b})")).collect();
        out.push(anchor(
            idx,
            &format!("[inst.{}]", inst.name),
            "LINT-UNASSIGNED-BITS",
            format!(
                "指令字里有 {} 位没有任何位域覆盖：{}——按缺省 0 发射。若是保留位（必须为 0）\
                 建议显式声明位域并写 0；若是某段真的漏了声明的字段，这里就是那个漏点",
                gaps.iter().map(|(a, b)| b - a).sum::<u32>(),
                shown.join(" ")
            ),
        ));
    }
    out
}

/// 区间的并集（输入不必有序）。
fn union_ranges(mut rs: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    rs.sort_unstable();
    let mut out: Vec<(u32, u32)> = Vec::new();
    for (a, b) in rs {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// `[0, bits)` 里没被覆盖的区间。
fn complement_ranges(covered: &[(u32, u32)], bits: u32) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut cur = 0u32;
    for (a, b) in covered {
        if *a > cur {
            out.push((cur, *a));
        }
        cur = cur.max(*b);
    }
    if cur < bits {
        out.push((cur, bits));
    }
    out.retain(|(a, b)| b > a);
    out
}

// ─────────────────────── 规则 8：可合并为 `vary` 的族（`--suggest`） ───────────────────────

/// 同一 op 的多条 lowering 规则里，**发射形状相同**的成组报出（v19 V4d，opt-in 建议档）。
///
/// 形状 = 逐行的 `助记符 → _`、数字/寄存器/占位符 → 通配后的文本。形状相同的规则只差
/// "哪个值填进去"，正是 `vary = { attr = [...], name = [...] }` 的适用面。
/// **只建议、不当门槛**：`when` 有可能本就要求分开写，合并与否由作者判断。
/// **歧义检查**（v21 W7）：同助记符 + 同操作数类 ⇒ 两条指令的写法**都能匹配**，
/// 到底选谁只能靠**声明序**兜（清单要求：报歧义，不靠声明序兜）。
///
/// 判据是**代理**（真 type_signature 在 codegen 私有）：`asm.render()` 的首字面段（助记符）
/// + `ops` 里各操作数的**类**（如 `gpr`/`fpr`/`imm`）按序拼接。
fn asm_ambiguity(m: &IsaModel, idx: &DeclIndex) -> Vec<DiagLine> {
    let mut seen: Vec<(String, String, String)> = Vec::new();
    let mut out: Vec<DiagLine> = Vec::new();
    for inst in &m.instructions {
        let render = inst.asm.render();
        let mnemonic = match render.find('{') {
            Some(i) => render[..i].trim().to_string(),
            None => render.trim().to_string(),
        };
        let classes: Vec<String> = inst
            .ops
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|o| {
                let mut it = o.split(':');
                let _name = it.next();
                it.next().unwrap_or("").trim().to_string()
            })
            .collect();
        let key = (mnemonic.clone(), classes.join(","), render.to_string());
        if let Some((_, _, other)) = seen.iter().find(|(mn, cl, _)| *mn == key.0 && *cl == key.1) {
            out.push(anchor(
                idx,
                &format!("[inst.{}]", inst.name),
                "LINT-ASM-AMBIG",
                format!(
                    "与 `[{other}]` 同为助记符 `{}` + 同操作数类，两条写法都能匹配 ⇒ \
                     谁中只能靠声明序兜（v21 W7：请让两者的类型签名可区分）",
                    key.0
                ),
            ));
        } else {
            seen.push(key);
        }
    }
    out
}

fn vary_candidates(m: &IsaModel, idx: &DeclIndex) -> Vec<DiagLine> {
    let regs = register_names(m);
    let mut out = Vec::new();
    // 按声明序分 op（`lowering_by_op` 是裁决序，这里要的是声明序下的分组）。
    let mut by_op: BTreeMap<String, Vec<(usize, Vec<String>)>> = BTreeMap::new();
    for (i, rule) in m.lowering.iter().enumerate() {
        by_op
            .entry(rule.op.as_str().to_string())
            .or_default()
            .push((i, rule.insts.iter().map(|l| shape_of(l, &regs)).collect()));
    }
    for (op, rules) in &by_op {
        let mut groups: BTreeMap<Vec<String>, Vec<usize>> = BTreeMap::new();
        for (i, shape) in rules {
            groups.entry(shape.clone()).or_default().push(*i);
        }
        for (_, idxs) in groups {
            if idxs.len() < 2 {
                continue;
            }
            let list: Vec<String> = idxs.iter().map(|i| format!("#{i}")).collect();
            out.push(anchor(
                idx,
                &format!("[[lower.{op}]]"),
                "LINT-VARY-CANDIDATE",
                format!(
                    "第 {} 条规则的发射形状相同（只差助记符/立即数/寄存器）——可用一条 \
                     `vary = {{ attr = [...], name = [...] }}` 规则合并（建议，不是必须）",
                    list.join(" / ")
                ),
            ));
        }
    }
    out
}

// ─────────────────────── 规则 10：可合并为族的手写指令（`--suggest`） ───────────────────────

/// 一条手写指令的**形状**：能被一个 `[family.<名>]` 的"公共属性 + 行参数"原样表达的那部分。
/// 形状相同的指令，恰好对应"公共属性写在族内、助记符与取值按行给"的一个族。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct FamilyShape {
    /// `asm` 去掉开头的助记符字面之后的模板。`asm` 在抽取 pass 之后已是 `{0}`/`{1}` 的
    /// 规范化形态——槽类型与操作数名在 [`FamilyShape::ops`] 里。
    asm: String,
    /// 操作数声明（`名字:槽[:角色]`，按序）：族共享一条 asm，这些必须逐字相同。
    ops: Vec<String>,
    form: String,
    /// `match` 的键名（字典序）；取值不算——那是行参数。
    match_keys: Vec<String>,
    /// 编码键的键路径（字典序）；取值不算。
    enc: Vec<String>,
}

/// `asm` 去掉助记符：第一个 `{` 之前是助记符字面（含 `lock cmpxchg [` 这类多 token 字面）。
/// 操作数前置（`{0} = {1}`）与无操作数的模板没有助记符可参数化 ⇒ `None`。
fn asm_sans_mnemonic(asm: &str) -> Option<&str> {
    let cut = asm.find('{')?;
    (cut > 0).then(|| &asm[cut..])
}

/// 编码键的形状：键路径（表值递归到子键），标量与数组的**取值**不算。
///
/// 与 `report::enc_pairs` 同一条路径——serde 把 `EncKeys` 折成表，不维护第二份键名清单。
fn enc_shape(enc: &EncKeys) -> Vec<String> {
    let Ok(toml::Value::Table(table)) = toml::Value::try_from(enc) else {
        return Vec::new();
    };
    fn walk(prefix: &str, value: &toml::Value, out: &mut Vec<String>) {
        match value {
            toml::Value::Table(t) if !t.is_empty() => {
                for (k, v) in t {
                    walk(&format!("{prefix}{k}."), v, out);
                }
            }
            _ => out.push(prefix.trim_end_matches('.').to_string()),
        }
    }
    let mut out = Vec::new();
    walk("", &toml::Value::Table(table), &mut out);
    out.sort();
    out
}

/// 三条以上**手写**指令同形状 ⇒ 每组一条结论，锚在声明最早的那条上。
///
/// 只看手写指令：族展开出来的实例（`from_template` 有值）已经是参数化的了。多别名 `asm`
/// （数组）不建议——那要靠整值宏提供数组，不是"公共 asm + 行参数"的常见形态。
fn family_candidates(m: &IsaModel, idx: &DeclIndex) -> Vec<DiagLine> {
    // 按声明序收集：组内首成员 = 声明最早的那条。组的先后由形状决定（确定性输出）。
    let mut groups: BTreeMap<FamilyShape, Vec<&Instruction>> = BTreeMap::new();
    for inst in &m.instructions {
        if inst.from_template.is_some() || inst.asm.all().len() != 1 {
            continue;
        }
        let Some(asm) = asm_sans_mnemonic(inst.asm.render()) else {
            continue;
        };
        let preset = inst
            .form
            .as_ref()
            .and_then(|name| m.forms.iter().find(|f| &f.name == name));
        let enc = inst
            .enc
            .over(&preset.map(|f| f.keys.clone()).unwrap_or_default());
        let shape = FamilyShape {
            asm: asm.to_string(),
            ops: inst.ops.clone().unwrap_or_default(),
            form: inst.form.clone().unwrap_or_default(),
            match_keys: inst.fields.iter().flat_map(|f| f.keys().cloned()).collect(),
            enc: enc_shape(&enc),
        };
        groups.entry(shape).or_default().push(inst);
    }
    let mut out = Vec::new();
    for members in groups.into_values() {
        if members.len() < 3 {
            continue;
        }
        let first = &members[0];
        // 成员名单最多点 6 条：16 条的组逐个列出来反而淹没了结论；截断时给出全组条数。
        let shown = members.len().min(7) - 1;
        let mut list = members[1..=shown]
            .iter()
            .map(|i| format!("`{}`", i.name))
            .collect::<Vec<_>>()
            .join("、");
        if members.len() > shown + 1 {
            list.push_str(&format!("…（共 {} 条）", members.len()));
        }
        out.push(anchor(
            idx,
            &format!("[inst.{}]", first.name),
            "LINT-FAMILY-CANDIDATE",
            format!(
                "与 {list} 同形状（form `{}`、同 `match` 键、asm 只差助记符）——可合并为一个 \
                 `[family.<名>]`，助记符与取值按行给（建议，不是必须）；\
                 改写后用 `forge-isa diff` 核对规格不变",
                first.form.as_deref().unwrap_or("（无）")
            ),
        ));
    }
    out
}

/// 谱里出现过的寄存器名（形状归一用）。
fn register_names(m: &IsaModel) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for g in m.reg.values() {
        if let Some(names) = &g.names {
            out.extend(names.iter().cloned());
        }
    }
    out
}

/// 一行的形状：助记符 → `_`，数字/寄存器/`{占位符}` → 通配，其余原样。
fn shape_of(line: &str, regs: &BTreeSet<String>) -> String {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return trimmed.to_string();
    }
    let mut out = String::new();
    for (i, tok) in trimmed.split_whitespace().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if i == 0 {
            out.push('_');
        } else if tok.starts_with('{')
            || tok.chars().next().is_some_and(|c| c.is_ascii_digit())
            || tok.starts_with("-0x")
            || tok.starts_with("0x")
            || regs.contains(tok)
            || regs.contains(tok.trim_end_matches(','))
        {
            out.push('*');
        } else {
            out.push_str(tok);
        }
    }
    out
}

/// 两组字位区间里第一对相交的（无交集返回 `None`）。
fn overlapping(a: &[(u32, u32)], b: &[(u32, u32)]) -> Option<((u32, u32), (u32, u32))> {
    for x in a {
        for y in b {
            if x.0 < y.1 && y.0 < x.1 {
                return Some((*x, *y));
            }
        }
    }
    None
}

// ─────────────────────── 规则 5：未引用的 ref ───────────────────────

/// 模板行首引用到的名字全集（lowering / pattern / emit / pseudo / spill）。
fn referenced_heads(m: &IsaModel) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut add = |lines: &[String]| {
        for l in lines {
            if let Some(h) = crate::dsl::validate::inst_head_ref(l) {
                out.insert(h);
            }
        }
    };
    for l in &m.lowering {
        add(&l.insts);
    }
    for p in &m.pattern {
        add(&p.insts);
    }
    for s in m.spill.values() {
        add(&[s.load.clone(), s.store.clone()]);
    }
    for p in &m.pseudo {
        add(&p.emit);
    }
    out
}

/// 声明了 `ref` 却没有**任何**模板行首引用它：多态分派用不上（拼错名字时尤其隐蔽）。
///
/// 同一个 `ref` 被多条指令共用时只报一次（按名字去重），锚到第一条声明它的指令。
fn unused_refs(m: &IsaModel, idx: &DeclIndex) -> Vec<DiagLine> {
    let mut used = referenced_heads(m);
    // 带有 `dispatch` 的 lowering 规则通过具体指令名间接按其所属 `group` 多态分派，
    // 因此这些指令声明的 `group` 同样属于已使用引用，不应误报 `LINT-REF-UNUSED`。
    let inst_group: BTreeMap<&str, &str> = m
        .instructions
        .iter()
        .filter_map(|inst| inst.reference.as_deref().map(|r| (inst.name.as_str(), r)))
        .collect();
    for rule in &m.lowering {
        if rule.dispatch.is_some() {
            for line in &rule.insts {
                if let Some(head) = line.split_whitespace().next() {
                    let key = head.strip_prefix('@').unwrap_or(head);
                    if let Some(&grp) = inst_group.get(key) {
                        used.insert(grp.to_string());
                    }
                }
            }
        }
    }
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for inst in &m.instructions {
        let Some(r) = &inst.reference else { continue };
        if used.contains(r) || !seen.insert(r.clone()) {
            continue;
        }
        out.push(anchor(
            idx,
            &format!("[inst.{}]", inst.name),
            "LINT-REF-UNUSED",
            format!(
                "ref '{r}' 没有被任何 lowering/pattern/emit/pseudo/spill 模板行首引用——\
                 多态分派用不上它（模板里写的是别的名字？还是可以删掉这条 ref？）"
            ),
        ));
    }
    out
}

// ─────────────────────── 规则 6：能力缺口 ───────────────────────

/// 宿主 op 三类分开报（V4c）：终结指令 / 宿主管线直查 / 真缺口。
fn op_gap(
    m: &IsaModel,
    opts: &LintOpts,
    idx: &DeclIndex,
    out: &mut Vec<DiagLine>,
) -> Option<OpsCoverage> {
    if opts.host_ops.is_empty() {
        return None;
    }
    // 本谱覆盖：`[[lower.<op>]].op` ∪ `树型匹配` 匹配树的根 op。
    let mut covered: BTreeSet<String> = m
        .lowering
        .iter()
        .map(|l| l.op.as_str().to_string())
        .collect();
    for p in &m.pattern {
        if let Ok(tree) = crate::dsl::match_tree::parse(&p.r#match) {
            let mut ops = Vec::new();
            crate::dsl::match_tree::op_names(&tree, &mut ops);
            covered.extend(ops);
        }
    }
    let terminators: BTreeSet<&str> = TERMINATOR_OPS.into_iter().collect();
    let pipeline: BTreeSet<&str> = HOST_PIPELINE_OPS.into_iter().collect();
    // 仅当目标谱完全未声明向量寄存器（>=128 位）时，12 个向量 IR op 由 vector_scalarize 宿主管线承接。
    let has_vector_regs = m
        .reg
        .iter()
        .any(|(cls, group)| cls.bits() >= 128 || group.views.iter().any(|v| v.bits() >= 128));
    let scalarize_ops: BTreeSet<&str> = if has_vector_regs {
        BTreeSet::new()
    } else {
        VECTOR_SCALARIZE_OPS.into_iter().collect()
    };
    let mut gaps = Vec::new();
    let mut n_term = 0;
    let mut n_pipe = 0;
    for op in &opts.host_ops {
        if covered.contains(op) {
            continue;
        }
        if terminators.contains(op.as_str()) {
            n_term += 1;
        } else if pipeline.contains(op.as_str()) || scalarize_ops.contains(op.as_str()) {
            n_pipe += 1;
        } else {
            gaps.push(op.clone());
        }
    }
    gaps.sort();
    for op in &gaps {
        out.push(anchor(
            idx,
            "",
            "LINT-OP-GAP",
            format!(
                "宿主 op '{op}' 在本谱里既没有 `[[lower.<op>]]` 也没有树型匹配覆盖\
                 （真缺口：宿主会把这条 op 交给本 ISA）——补 lowering，或在宿主侧明确拒绝"
            ),
        ));
    }
    let known = opts.host_ops.len();
    Some(OpsCoverage {
        covered: known - n_term - n_pipe - gaps.len(),
        terminators: n_term,
        host_pipeline: n_pipe,
        gaps,
    })
}

/// 模板 `body.ops` 里的槽名（指令通常已展开进 `m.instructions`，这里兜底）。
fn body_ops(m: &IsaModel) -> Vec<String> {
    let mut out = Vec::new();
    for t in &m.templates {
        if let Some(arr) = t
            .body
            .as_ref()
            .and_then(|b| b.get("ops"))
            .and_then(|v| v.as_array())
        {
            out.extend(arr.iter().filter_map(|v| v.as_str()).map(str::to_string));
        }
    }
    out
}

/// 把结论锚回 TOML：消息以路径开头，`DeclIndex::anchor` 据此算出行列。
///
/// `code == "LINT-OP-GAP"` 时路径为空（缺口不属于任何声明），锚到 `1:1`。
fn anchor(idx: &DeclIndex, path: &str, code: &str, msg: String) -> DiagLine {
    let text = if path.is_empty() {
        msg
    } else {
        format!("{path}: {msg}")
    };
    let a = idx.anchor(&text);
    DiagLine {
        file: None,
        code: code.to_string(),
        line: a.line,
        col: a.col,
        msg: text,
        notes: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v22 ③：`[form.<名>]` 的字段没有任何指令绑定 ⇒ 报 `LINT-FORM-FIELD-UNUSED`
    /// （发行谱上必须是 0 条，见 `tests/lint_shipped.rs` 的快照）。
    #[test]
    fn form_field_unused_is_reported() {
        let src = r#"
[meta]
name = "t"
[encoding]
kind = "fixed"
bits = 16
[reg.gpr1]
count = 4
[operand.g]
kind = "reg"
class = "gpr1"
[form.F]
fields = ["opcode[15:12]", "rd[11:9]", "nobody[8:7]"]
[inst.A]
form = "F"
opcode = 1
asm = "a {dst:g#0}"
"#;
        let findings = lint_source(src).expect("谱合法（lint 结论不是错误）");
        let hit = findings
            .iter()
            .find(|d| d.code == "LINT-FORM-FIELD-UNUSED")
            .unwrap_or_else(|| panic!("应报未绑定的 form 字段：{findings:?}"));
        assert!(hit.msg.contains("nobody"), "要点名字段：{}", hit.msg);
        // `opcode`/`rd` 被用了 ⇒ 不该报。
        assert!(
            !findings
                .iter()
                .any(|d| d.msg.contains("'opcode'") || d.msg.contains("'rd'")),
            "用到的字段不该报：{findings:?}"
        );
    }

    const SPEC: &str = r#"
[meta]
name = "linttoy"
[encoding]
kind = "fixed"
bits = 16

[reg.gpr1]
names = ["R0", "R1"]

[operand.g]
kind = "reg"
class = "gpr1"

[operand.unused_slot]
kind = "imm"
bits = 5

[form.RR]
fields = [
  "opcode[15:12]",
  "rd[10:8]",
  "funct3[2:0]",
]

[form.UNUSED_FORM]
fields = [
  "opcode[15:12]",
  "rd[10:8]",
  "funct3[2:0]",
]

[inst.ADD]
form = "RR"
opcode = 1
asm = "add {dst:g:out}"

[family.T]
form = "RR"
opcode = 2
asm = "t {dst:g:out}"
rows = [
  { inst = "T1", match = { funct3 = 0 } },
]
"#;

    /// 前两条规则各报一条：`unused_slot` / `UNUSED_FORM`；在用的 `g`/`RR` 不报。
    #[test]
    fn reports_unused_slot_and_form() {
        let found = lint_source(SPEC).expect("谱本身合法");
        let codes: Vec<&str> = found.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(
            codes,
            vec!["LINT-UNUSED-SLOT", "LINT-UNUSED-FORM"],
            "{found:?}"
        );
        assert!(found[0].msg.contains("unused_slot"), "{}", found[0].msg);
        assert!(found[1].msg.contains("UNUSED_FORM"), "{}", found[1].msg);
        assert!(found[0].line > 1, "锚到了 TOML 行列：{:?}", found[0]);
    }

    #[test]
    fn clean_spec_has_no_findings() {
        let clean = SPEC
            .replace(
                "[operand.unused_slot]\nkind = \"imm\"\nbits = 5\n",
                "",
            )
            .replace(
                "[form.UNUSED_FORM]\nfields = [\n  \"opcode[15:12]\",\n  \"rd[10:8]\",\n  \"funct3[2:0]\",\n]\n\n",
                "",
            );
        assert!(!clean.contains("UNUSED_FORM"));
        let found = lint_source(&clean).expect("谱本身合法");
        assert!(found.is_empty(), "干净谱不该有结论：{found:?}");
    }

    #[test]
    fn invalid_spec_returns_diagnostics_instead() {
        let bad = SPEC.replace("form = \"RR\"", "form = \"NO_SUCH_FORM\"");
        assert!(lint_source(&bad).is_err(), "校验不过时 lint 直接返回诊断");
    }

    /// V4b：只出现在声明处的位域要报；在用的一次都不报（`imm1` 不会命中 `imm12`）。
    #[test]
    fn reports_only_truly_unused_bitfields() {
        let with_dead = SPEC.replace(
            "[form.UNUSED_FORM]\nfields = [\n",
            "[form.UNUSED_FORM]\nfields = [\n  \"dead_bits[5:4]\",\n",
        );
        assert_ne!(with_dead, SPEC, "夹具失效：应能注入 dead_bits");
        let found = lint_source(&with_dead).expect("谱合法");
        let dead: Vec<&DiagLine> = found
            .iter()
            .filter(|d| d.code == "LINT-UNUSED-BITFIELD")
            .collect();
        assert_eq!(dead.len(), 1, "只该报 dead_bits：{found:?}");
        assert!(dead[0].msg.contains("dead_bits"), "{}", dead[0].msg);

        // 与死声明相邻的 `imm1`/`imm12`：名字是前缀关系，不能互相命中。
        assert_eq!(count_ident("imm12 = 1\nimm1 = 2\n", "imm1"), 1);
        assert_eq!(count_ident("imm12 = 1\nimm1 = 2\n", "imm12"), 1);
    }

    /// 解析期已经拦住的东西**不重复报**：模板行键笔误是硬错误（`deny_unknown_fields`）。
    #[test]
    fn row_key_typos_are_validate_errors_not_lint_findings() {
        let bad = SPEC.replace(
            "  { inst = \"T1\", match = { funct3 = 0 } },",
            "  { inst = \"T1\", typo_key = 1 },",
        );
        let err = lint_source(&bad).expect_err("行键笔误必须由 validate 报");
        assert!(
            err.iter().any(|d| d.msg.contains("typo_key")),
            "诊断应点名 typo_key：{err:?}"
        );
    }

    /// V4c-1：**同一条指令的视图**里两个字段抢同一批位才算重叠。
    ///
    /// 关键反面：`op`/`rd` 这类"同一批位的多种解释"只要不在**同一条指令**里共存就不报
    /// （riscv 的 `shamt5`/`shamt6`、arm64 的 `op6`+`imm26` 都是合法的）。
    #[test]
    fn bitfield_overlap_is_per_instruction_view() {
        // 变体 a：`T1` 行里 `funct3`（[0,3)）与新增的 `over`（[2,4)）重叠 → 报。
        let bad = SPEC
            .replace(
                "[form.RR]\nfields = [\n",
                "[form.RR]\nfields = [\n  \"over[3:2]\",\n",
            )
            .replace(
                "  { inst = \"T1\", match = { funct3 = 0 } },",
                "  { inst = \"T1\", match = { funct3 = 0, over = 0 } },",
            );
        let found = lint_source(&bad).expect("谱合法");
        let hits: Vec<&DiagLine> = found
            .iter()
            .filter(|d| d.code == "LINT-BITFIELD-OVERLAP")
            .collect();
        assert_eq!(hits.len(), 1, "只该报一条重叠：{found:?}");
        let msg = &hits[0].msg;
        assert!(
            msg.contains("'funct3'") && msg.contains("'over'") && msg.contains("[inst.T1]"),
            "消息要点名两条字段与指令：{msg}"
        );
        assert!(hits[0].line > 1, "锚到了行列：{hit:?}", hit = hits[0]);

        // 变体 b：同一个 `over` 声明**没人用** → 只有"没用上"结论，没有重叠结论。
        let unused = SPEC.replace(
            "[form.RR]\nfields = [\n",
            "[form.RR]\nfields = [\n  \"over[5:4]\",\n",
        );
        let found = lint_source(&unused).expect("谱合法");
        assert!(
            found.iter().all(|d| d.code != "LINT-BITFIELD-OVERLAP"),
            "没进任何指令视图的位域不该报重叠：{found:?}"
        );
    }

    /// V4c-2：`ref` 未被引用只在 `--refs`（`check_unused_refs`）下报；
    /// 被模板行首（含 `@名字`）引用过的不报。
    #[test]
    fn reports_unreferenced_ref_only_when_opted_in() {
        let doc = |lowering: &str, reference: &str| {
            format!(
                "{SPEC}\n[inst.MOV]\nform = \"RR\"\nopcode = 3\n\
                 asm = \"mov {{dst:g:out}}\"\ngroup = \"{reference}\"\n{lowering}"
            )
        };
        let on = LintOpts {
            check_unused_refs: true,
            ..Default::default()
        };
        // 默认档：一条 `LINT-REF-UNUSED` 都没有（"给未来 lowering 预留"是合法写法）。
        let bad = doc("[[lower.Copy]]\ninsts = [\"ADD {out}\"]\n", "mv");
        let plain = lint_source(&bad).expect("谱合法");
        assert!(
            plain.iter().all(|d| d.code != "LINT-REF-UNUSED"),
            "默认档不该报未引用 ref：{plain:?}"
        );
        // 打开 `--refs`：`group = "mv"` 而 lowering 行首写的是 `ADD` → 报。
        let report = lint_source_opts(&bad, &on).expect("谱合法");
        let hits: Vec<&DiagLine> = report
            .findings
            .iter()
            .filter(|d| d.code == "LINT-REF-UNUSED")
            .collect();
        assert_eq!(hits.len(), 1, "该报一条未引用 ref：{:?}", report.findings);
        assert!(hits[0].msg.contains("'mv'"), "{}", hits[0].msg);

        // lowering 行首改成 `@mv`（引用名形态）→ 不报。
        let good = doc("[[lower.Copy]]\ninsts = [\"@mv {out}\"]\n", "mv");
        let report = lint_source_opts(&good, &on).expect("谱合法");
        assert!(
            report.findings.iter().all(|d| d.code != "LINT-REF-UNUSED"),
            "被 `@名字` 引用过的 ref 不该报：{:?}",
            report.findings
        );
    }

    /// V4c-3：能力缺口三类分开——只有"真缺口"报结论，终结指令/宿主管线只计口径。
    #[test]
    fn op_gap_reports_true_gaps_only() {
        // 宿主 op 表：一条谱里覆盖的（ADD 不是 op 名，用 Copy）、终结指令、宿主管线、两条真缺口。
        let ops = host_ops_from_toml(
            r#"
[[op]]
name = "Copy"
[[op]]
name = "Ret"
[[op]]
name = "Call"
[[op]]
name = "AddrSpaceCast"
[[op]]
name = "TlsAddr"
"#,
        )
        .expect("宿主 op 表");
        assert_eq!(ops, vec!["AddrSpaceCast", "Call", "Copy", "Ret", "TlsAddr"]);

        let src = SPEC.replace(
            "[family.T]",
            "[[lower.Copy]]\ninsts = [\"ADD {out}\"]\n\n[family.T]",
        );
        let report = lint_source_opts(
            &src,
            &LintOpts {
                host_ops: ops.clone(),
                ..Default::default()
            },
        )
        .expect("谱合法");
        let gaps: Vec<&DiagLine> = report
            .findings
            .iter()
            .filter(|d| d.code == "LINT-OP-GAP")
            .collect();
        let names: Vec<String> = gaps
            .iter()
            .map(|d| d.msg.split('\'').nth(1).unwrap_or_default().to_string())
            .collect();
        assert_eq!(
            names,
            vec!["AddrSpaceCast", "Call", "TlsAddr"],
            "只报真缺口：{:?}",
            report.findings
        );
        let cov = report.ops_coverage.expect("给了 --ops 就有口径");
        assert_eq!(
            (
                cov.covered,
                cov.terminators,
                cov.host_pipeline,
                cov.gaps.len()
            ),
            (1, 1, 0, 3)
        );

        // 不给 `--ops`：能力缺口口径与结论都不出现（它是可选输入）。
        let plain = lint_source_opts(&src, &LintOpts::default()).expect("谱合法");
        assert!(plain.ops_coverage.is_none());
        assert!(
            plain.findings.iter().all(|d| d.code != "LINT-OP-GAP"),
            "{:?}",
            plain.findings
        );
    }

    /// v21 D4 #19：宿主 op 表**唯一拼法** = `[[op]]`；复数的 `[[ops]]` 不再宽松兼容
    /// （报错且消息里点名正确拼法）。
    #[test]
    fn host_ops_rejects_plural_spelling() {
        let e = host_ops_from_toml("[[ops]]\nname = \"Copy\"\n").unwrap_err();
        assert!(e.contains("[[op]]"), "错误消息要点名正确拼法，实得：{e}");
    }

    /// `host_ops_from_toml` 的错也要可操作（不是合法 TOML / 没有 op 名）。
    #[test]
    fn host_ops_parse_errors_are_actionable() {
        let e = host_ops_from_toml("not toml = = =").unwrap_err();
        assert!(e.contains("不是合法 TOML"), "{e}");
        let e = host_ops_from_toml("[meta]\nname = \"x\"\n").unwrap_err();
        assert!(e.contains("没读到"), "{e}");
    }

    /// V4d-1：未指定位只在 `--bits` 下报，且只对**定宽** ISA 判（变长 ISA 的前缀/REX/ModRM
    /// 不在位域表里建模，按表判必成误报）。
    #[test]
    fn unassigned_bits_only_fixed_isa_and_opt_in() {
        // 只声明 `op`（[12,16)）与 `rd`（[8,11)）⇒ 缺 [0,8) [11,12) [16,16)…（16 位字）。
        let partial = SPEC.replace(
            "funct3 = { offset = 0, width = 3 }",
            "funct3 = { offset = 0, width = 3 }\n# 让 `rd` 之外的位置留空：见下",
        );
        let on = LintOpts {
            check_unassigned_bits: true,
            ..Default::default()
        };
        // 默认档：没有该码。
        let plain = lint_source(&partial).expect("谱合法");
        assert!(plain.iter().all(|d| d.code != "LINT-UNASSIGNED-BITS"));
        // 开档：`T1`/`ADD` 的指令字（16 位）里 op/rd/funct3 之外还有空位。
        let report = lint_source_opts(&partial, &on).expect("谱合法");
        let hits: Vec<&DiagLine> = report
            .findings
            .iter()
            .filter(|d| d.code == "LINT-UNASSIGNED-BITS")
            .collect();
        assert!(
            !hits.is_empty(),
            "定宽谱该报未指定位：{:?}",
            report.findings
        );
        assert!(
            hits.iter().any(|d| d.msg.contains("[inst.ADD]")),
            "消息要点名指令：{hits:?}"
        );
        // 全覆盖的指令不报：把 `RR` form 的 opcode 字段换成整字常量 `word`（覆盖 [0,16)，
        // 与 `rd` 重叠——那条由规则 4 管，这里只断言"未指定位"不出现）。
        let whole = SPEC.replace(
            "name = \"RR\"\nopcode_field = \"op\"",
            "name = \"RR\"\nopcode_field = \"word\"",
        );
        let whole = whole.replace(
            "[form.RR]\nfields = [\n",
            "[form.RR]\nfields = [\n  \"word[15:0]\",\n",
        );
        let report = lint_source_opts(&whole, &on).expect("谱合法");
        assert!(
            report
                .findings
                .iter()
                .all(|d| d.code != "LINT-UNASSIGNED-BITS"),
            "全字常量不该报未指定位：{:?}",
            report.findings
        );
        // 变长 ISA（prefix_scan）整个不判。
        let vlen = SPEC.replace(
            "kind = \"fixed\"\nbits = 16",
            "kind = \"prefix_scan\"\nmax_len = 8",
        );
        let report = lint_source_opts(&vlen, &on).expect("变长谱合法");
        assert!(
            report
                .findings
                .iter()
                .all(|d| d.code != "LINT-UNASSIGNED-BITS"),
            "变长 ISA 不判未指定位：{:?}",
            report.findings
        );
    }

    /// V4d-2：`vary` 合并建议只在 `--suggest` 下报，形状相同的规则成组一条。
    #[test]
    fn vary_candidates_only_when_opted_in() {
        // 同一 op 两条规则，形状相同（只差助记符：`ADD` vs 模板实例 `T1`）⇒ 一条建议。
        let two = SPEC.replace(
            "[family.T]",
            "[[lower.Iadd]]\nwhen = \"rd == 32\"\ninsts = [\"ADD {out}\"]\n\n\
             [[lower.Iadd]]\nwhen = \"rd == 16\"\ninsts = [\"T1 {out}\"]\n\n\
             [family.T]",
        );
        let on = LintOpts {
            suggest_vary: true,
            ..Default::default()
        };
        let plain = lint_source(&two).expect("谱合法");
        assert!(
            plain.iter().all(|d| d.code != "LINT-VARY-CANDIDATE"),
            "默认档不该给建议：{plain:?}"
        );
        let report = lint_source_opts(&two, &on).expect("谱合法");
        let hits: Vec<&DiagLine> = report
            .findings
            .iter()
            .filter(|d| d.code == "LINT-VARY-CANDIDATE")
            .collect();
        assert_eq!(hits.len(), 1, "同 op 同形状只报一条：{:?}", report.findings);
        assert!(
            hits[0].msg.contains("[[lower.Iadd]]") && hits[0].msg.contains("vary"),
            "{}",
            hits[0].msg
        );
        // 形状不同（行数不同）不报。
        let differ = SPEC.replace(
            "[family.T]",
            "[[lower.Iadd]]\nwhen = \"rd == 32\"\ninsts = [\"ADD {out}\"]\n\n\
             [[lower.Iadd]]\nwhen = \"rd == 16\"\n\
             insts = [\"ADD {out}\", \"T1 {out}\"]\n\n[family.T]",
        );
        let report = lint_source_opts(&differ, &on).expect("谱合法");
        assert!(
            report
                .findings
                .iter()
                .all(|d| d.code != "LINT-VARY-CANDIDATE"),
            "形状不同不该给建议：{:?}",
            report.findings
        );
    }

    /// v28 P1-3：可合并为族的手写指令只在 `--suggest` 下报——三条同形状成**一条**结论，
    /// 锚在声明最早的那条上；族展开出来的实例、两条同形状、form 不同的都不报。
    #[test]
    fn family_candidates_only_when_opted_in() {
        // 三条手写指令：同 form、同 `match` 键、asm 只差助记符。
        let inst = |name: &str, mn: &str, funct3: u32| {
            format!(
                "[inst.{name}]\nform = \"RR\"\nopcode = 1\nmatch = {{ funct3 = {funct3} }}\n\
                 asm = \"{mn} {{dst:g:out}}\"\n\n"
            )
        };
        let three = format!(
            "{}{}{}",
            inst("AAA", "aaa", 1),
            inst("BBB", "bbb", 2),
            inst("CCC", "ccc", 3)
        );
        let on = LintOpts {
            suggest_family: true,
            ..Default::default()
        };

        let src = SPEC.replace("[family.T]", &format!("{three}[family.T]"));
        let plain = lint_source(&src).expect("谱合法");
        assert!(
            plain.iter().all(|d| d.code != "LINT-FAMILY-CANDIDATE"),
            "默认档不该给建议：{plain:?}"
        );
        let report = lint_source_opts(&src, &on).expect("谱合法");
        let hits: Vec<&DiagLine> = report
            .findings
            .iter()
            .filter(|d| d.code == "LINT-FAMILY-CANDIDATE")
            .collect();
        assert_eq!(hits.len(), 1, "同形状三条只报一条：{:?}", report.findings);
        let msg = &hits[0].msg;
        assert!(msg.starts_with("[inst.AAA]"), "锚在声明最早的那条：{msg}");
        assert!(
            msg.contains("`BBB`") && msg.contains("`CCC`"),
            "点名同组成员：{msg}"
        );
        assert!(
            !msg.contains("`T1`") && !msg.contains("`ADD`"),
            "族实例与 `match` 键集不同的指令不进组：{msg}"
        );
        assert!(
            msg.contains("`[family.<名>]`") && msg.contains("forge-isa diff"),
            "要给出做法与核对手段：{msg}"
        );
        assert!(hits[0].line > 1, "锚到了 TOML 行列：{:?}", hits[0]);

        // 两条同形状不报（阈值是三条）。
        let two = SPEC.replace(
            "[family.T]",
            &format!(
                "{}{}[family.T]",
                inst("AAA", "aaa", 1),
                inst("BBB", "bbb", 2)
            ),
        );
        let report = lint_source_opts(&two, &on).expect("谱合法");
        assert!(
            report
                .findings
                .iter()
                .all(|d| d.code != "LINT-FAMILY-CANDIDATE"),
            "两条不该报：{:?}",
            report.findings
        );

        // form 不同 ⇒ 不是一个族的形状：AAA/BBB/CCC 仍是一组，DDD 不进组。
        let ddd = inst("DDD", "ddd", 4).replace("form = \"RR\"", "form = \"UNUSED_FORM\"");
        let src = SPEC.replace("[family.T]", &format!("{three}{ddd}[family.T]"));
        let report = lint_source_opts(&src, &on).expect("谱合法");
        let hits: Vec<&DiagLine> = report
            .findings
            .iter()
            .filter(|d| d.code == "LINT-FAMILY-CANDIDATE")
            .collect();
        assert_eq!(hits.len(), 1, "{:?}", report.findings);
        assert!(!hits[0].msg.contains("`DDD`"), "{}", hits[0].msg);
    }

    /// 多文件谱：结论的行号/文件落回**来源文件**，而不是合并文稿的行号。
    #[test]
    fn lint_loaded_maps_findings_back_to_source_files() {
        let dir =
            std::env::temp_dir().join(format!("forge_isa_lint_loaded_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 两个 include：base1 是合法骨架，base2 里放一个没人用的槽——结论必须指向 base2。
        let base1 = dir.join("base1.toml");
        std::fs::write(
            &base1,
            "[meta]\nname = \"linttoy\"\n[encoding]\nkind = \"fixed\"\nbits = 16\n\
             [reg.gpr1]\nnames = [\"R0\", \"R1\"]\n[operand.g]\nkind = \"reg\"\nclass = \"gpr1\"\n",
        )
        .unwrap();
        let base2 = dir.join("base2.toml");
        std::fs::write(&base2, "[operand.unused_slot]\nkind = \"imm\"\nbits = 5\n").unwrap();
        let root = dir.join("root.toml");
        std::fs::write(
            &root,
            "include = [\"base1.toml\", \"base2.toml\"]\n\
             [form.RR]\nfields = [\"opcode[15:12]\", \"rd[10:8]\", \"funct3[2:0]\"]\n\
             [inst.ADD]\nform = \"RR\"\nopcode = 1\nasm = \"add {dst:g:out}\"\n",
        )
        .unwrap();

        let spec = crate::loader::LoadedSpec::load(&root).expect("谱应能加载");
        assert!(spec.is_multi_file());
        let report = lint_loaded(&spec, &LintOpts::default()).expect("谱合法");
        let hit = report
            .findings
            .iter()
            .find(|d| d.code == "LINT-UNUSED-SLOT")
            .unwrap_or_else(|| panic!("应报未用槽：{:?}", report.findings));
        let file = hit.file.as_deref().expect("结论必须带来源文件");
        assert!(
            file.ends_with("base2.toml"),
            "应指向声明它的 include 文件：{file}"
        );
        assert!(
            hit.line <= 3,
            "应是 base2 内的行号（1–3），不是合并文本的行号：{}",
            hit.line
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

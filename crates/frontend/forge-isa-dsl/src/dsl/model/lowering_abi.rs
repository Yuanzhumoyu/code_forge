//! `[lower.*]`、`[family.*]`、栈帧与 ABI 辅助模型。
use super::*;

// ──────────────────── [lower.<终结 op>] ────────────────────

/// 分支终结指令的 lowering 序列：`[lower.Br]` / `[lower.Jmp]`。
///
/// 与 `[[lower.<op>]]` 分家的原因（实测）：分支的 `then`/`else` 块号只有终结层拿得到
/// （`dfg.term_branch(block)`），per-op 的规则路径没有这个上下文 ⇒ 分支/跳转
/// 的序列写在终结层谱面里，由终结 lowering 消费。
///
/// `insts` 里的符号值除了既有占位符外，还可用 `{true}` / `{false}`（Br 的两个后继块号）
/// 与 `{target}`（Jmp 的目标块号）。
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct TermSeq {
    /// 指令序列（与 `[[lower.<op>]].insts` 同一套占位符/替换语义）。
    pub insts: Vec<String>,
    /// 可选结构化谓词：按分支条件的直接 Icmp 定义取值裁决（见 `validate_terms`）。
    #[serde(default)]
    pub when: Option<toml::Value>,
    /// 显式优先级（与 op 规则/树模式同义；缺省 0）。
    #[serde(default)]
    pub priority: i32,
}

// ──────────────────────── `asm` 写法列表（v21 W7）────────────────────────

/// **`asm` 可接受写法列表**（v21 W7）：第 0 条 = **渲染形态**（反汇编只吐它），
/// 其余是**解析专用备选**（按列表序尝试，第一条整条走通的赢）。
///
/// TOML 两种写法都接受：`asm = "add {dst}, {src}"`（等价于单元素列表）与
/// `asm = ["add {dst}, {src}", "add {src}, {dst}"]`。
///
/// `Deref<Target = str>` 指向**渲染形态** ⇒ 既有"当字符串用"的读取点大多不用改。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsmList(pub Vec<String>);

impl AsmList {
    /// 渲染形态（第 0 条；空列表给空串）。
    pub fn render(&self) -> &str {
        self.0.first().map(|s| s.as_str()).unwrap_or("")
    }

    /// 全部可接受写法（解析按序尝试）。
    pub fn all(&self) -> &[String] {
        &self.0
    }
}

impl std::ops::Deref for AsmList {
    type Target = str;
    fn deref(&self) -> &str {
        self.render()
    }
}

impl AsRef<str> for AsmList {
    fn as_ref(&self) -> &str {
        self.render()
    }
}

impl From<String> for AsmList {
    fn from(s: String) -> Self {
        AsmList(vec![s])
    }
}

impl From<&str> for AsmList {
    fn from(s: &str) -> Self {
        AsmList(vec![s.to_string()])
    }
}

impl PartialEq<str> for AsmList {
    fn eq(&self, other: &str) -> bool {
        self.render() == other
    }
}

impl PartialEq<&str> for AsmList {
    fn eq(&self, other: &&str) -> bool {
        self.render() == *other
    }
}

impl std::fmt::Display for AsmList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.render())
    }
}

impl Serialize for AsmList {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.0.len() == 1 {
            s.serialize_str(self.render())
        } else {
            self.0.serialize(s)
        }
    }
}

impl<'de> Deserialize<'de> for AsmList {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum OneOrMany {
            One(String),
            Many(Vec<String>),
        }
        Ok(match OneOrMany::deserialize(d)? {
            OneOrMany::One(s) => AsmList(vec![s]),
            OneOrMany::Many(v) => AsmList(v),
        })
    }
}

// ──────────────────────── [family.<名>] ────────────────────────

/// 指令族：共享属性直接声明，`asm` 是唯一模板，`rows` 提供变体参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FamilyDecl {
    /// 共享汇编模板；整值宏也可以展开成多个汇编别名。
    pub asm: toml::Value,
    /// 按源码顺序展开，每行以 `inst` 标识指令。
    pub rows: Vec<TemplateRow>,
    /// 与指令相同的公共属性，由展开器按统一键表严格检查。
    #[serde(flatten)]
    pub shared: toml::Table,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    /// 模板名（诊断用；缺省取首行的 `inst`）。
    #[serde(default)]
    pub name: Option<String>,
    /// 内部共享指令体；作者面没有 body 包装，由族的平铺属性填入。
    #[serde(default)]
    pub body: Option<toml::Table>,
    /// 行：每行一条指令实例（`inst` 必填，其余键即指令字段）。
    pub rows: Vec<TemplateRow>,
    /// 是否由 `[family.<名>]` 降级而来（v21 W5，内部字段）：诊断锚点据此打印
    /// `[family.X]`（源里真实存在的节），而不是内部载体名 `[family.<名>]`。
    #[serde(default, skip)]
    pub from_family: bool,
}

/// 模板的一行：`inst` 是实例名，其余键为指令属性或被共享宏引用的参数。
///
/// 行参数是开放集合，由宏引用集与指令属性表共同检查；未引用的未知键直接报错。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TemplateRow {
    /// 实例名（进 `Inst` 枚举与指令表；全 ISA 唯一）。
    pub inst: String,
    /// 该行的指令字段。
    #[serde(flatten)]
    pub fields: toml::Table,
}

impl Template {
    /// 模板的展示名只用于诊断，不自动注入指令的语义分组。
    pub fn label(&self, index: usize) -> String {
        self.name
            .clone()
            .or_else(|| self.rows.first().map(|r| r.inst.clone()))
            .unwrap_or_else(|| format!("#{index}"))
    }

    /// 先编译共享宏，再按行展开；行内的合法指令属性永远不会被误删成参数。
    pub fn expand(&self, index: usize) -> Result<Vec<Instruction>, String> {
        let label = self.label(index);
        let path = format!("[family.{label}]");
        if self.rows.is_empty() {
            return Err(format!("{path}: rows 不能为空（至少要一行）"));
        }
        let shared = self.body.clone().unwrap_or_default();
        for key in shared.keys() {
            if !crate::schema::is_instruction_key(key) {
                return Err(format!(
                    "{path}: 未知共享属性 `{key}`；公共属性直接写在族内，不再接受 body/vary/params"
                ));
            }
        }
        let template = super::template_macro::MacroTemplate::compile(&shared, &path)?;
        let mut names = std::collections::BTreeSet::new();
        let mut out = Vec::with_capacity(self.rows.len());
        for (row_index, row) in self.rows.iter().enumerate() {
            let context = format!("{path}.rows[{row_index}] 变体 `{}`", row.inst);
            if row.inst.trim().is_empty() || !names.insert(&row.inst) {
                return Err(format!("{context}：inst 不能为空或重复"));
            }
            let mut overrides = toml::Table::new();
            for (key, value) in &row.fields {
                if key == "asm" {
                    return Err(format!(
                        "{context}：行内不能覆盖 asm，请使用共享 asm 的参数或片段"
                    ));
                }
                if crate::schema::is_instruction_key(key) {
                    overrides.insert(key.clone(), value.clone());
                } else if !template.parameters.contains(key) {
                    return Err(format!(
                        "{context}：未知宏参数或指令属性 `{key}`，共享模板没有引用该参数"
                    ));
                }
            }
            let mut vars = row.fields.clone();
            vars.insert("inst".into(), toml::Value::String(row.inst.clone()));
            let table = template.expand(&vars, &overrides, &context)?;
            let mut inst: Instruction = toml::Value::Table(table).try_into().map_err(|e| {
                format!(
                    "{context}：展开后的指令字段非法（模板位置：{path}；{}）：{e}",
                    template.describe_parameters()
                )
            })?;
            inst.name = row.inst.clone();
            inst.from_template = Some(label.clone().into());
            out.push(inst);
        }
        Ok(out)
    }
}

impl IsaModel {
    /// 展开全部 `[family.<名>]`：实例拼进 `instructions`。
    ///
    /// 在**解析期**调用（`parse` 在展开 `lowering.vary` 之后），因此下游（校验/生成）
    /// 只看到普通指令与它们的 `ref`——生成器无需感知模板。
    pub fn expand_templates(&mut self) -> Result<(), String> {
        if self.templates.is_empty() {
            return Ok(());
        }
        let mut expanded: Vec<Instruction> = Vec::new();
        for (i, t) in self.templates.iter().enumerate() {
            expanded.extend(t.expand(i)?);
        }
        self.instructions.extend(expanded);
        Ok(())
    }

    /// 把 `kind = "bits"` 槽引用的**命名位集合表**摊平进槽（解析期一次）。
    ///
    /// `[enum.<表名>]（`kind = \"bits\"`）` 是**数据**（名字 → 位），DSL 不认识任何具体名字；
    /// 摊平后生成器只读 `slot.table_entries`，反汇编渲染按**名字字典序**拼串（确定性，
    /// 与 `[enum.cond]` 的"同码取字母序最小名"同一口径）。
    pub fn resolve_bitset_tables(&mut self) -> Result<(), String> {
        for s in self.operand_slots.iter_mut() {
            if s.kind != OperandKind::Bits {
                continue;
            }
            let path = format!("[operand.{}]", s.name);
            let Some(tname) = s.table.clone() else {
                return Err(format!(
                    "{path}: kind = \"bits\" 的槽必须给 `table`（[enum.<表名>]（`kind = \"bits\"`））"
                ));
            };
            let Some(entries) = self
                .conventions
                .bitsets
                .as_ref()
                .and_then(|bs| bs.get(&tname))
            else {
                return Err(format!(
                    "{path}: 位集合表 '{tname}' 未在 [enum.<表名>]（`kind = \"bits\"`）里声明"
                ));
            };
            if entries.is_empty() {
                return Err(format!("{path}: 位集合表 '{tname}' 是空的"));
            }
            s.table_entries = entries.iter().map(|(k, v)| (k.clone(), *v)).collect();
        }
        Ok(())
    }

    /// 把 `kind = "imm"` + `names` 的槽引用的**命名立即数表**摊平进槽（解析期一次）。
    ///
    /// `[conventions.imm_names.<table>]` 是**数据**（名字 → 值），DSL 不认识任何具体名字；
    /// 摊平后生成器只读 `slot.name_entries`（BTreeMap 的序 = 名字字典序，渲染取同值多名里
    /// 字典序最小者，确定性与 `[enum.cond]` 同口径）。
    pub fn resolve_imm_name_tables(&mut self) -> Result<(), String> {
        for s in self.operand_slots.iter_mut() {
            let Some(tname) = s.names.clone() else {
                continue;
            };
            let path = format!("[operand.{}]", s.name);
            if s.kind != OperandKind::Imm {
                return Err(format!(
                    "{path}: `names` 只对 kind = \"imm\" 的槽有意义（本槽是 {:?}）",
                    s.kind
                ));
            }
            let Some(entries) = self
                .conventions
                .imm_names
                .as_ref()
                .and_then(|t| t.get(&tname))
            else {
                return Err(format!(
                    "{path}: 命名立即数表 '{tname}' 未在 [enum.<表名>] 里声明"
                ));
            };
            if entries.is_empty() {
                return Err(format!("{path}: 命名立即数表 '{tname}' 是空的"));
            }
            s.name_entries = entries.iter().map(|(k, v)| (k.clone(), *v)).collect();
        }
        Ok(())
    }
}

// ──────────────────────── [[lower.<op>]] ────────────────────────

/// 指令选择规则。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lowering {
    /// IR 操作名（v21 W6-a 起**由 `[[lower.<名字>]]` 的表头填**，不再是 TOML 键）。
    ///
    /// 历史：v18 S5 曾支持名单（`op = ["Copy", "Uextend", "Freeze"]` = 一份序列服务多条 op），
    /// **v21 W6-a 起名单机制删除**（口径：一个名字一块，复用交给 `[family.*]`/`vary`）——
    /// 名单在迁移期展开成了多块。
    #[serde(skip)]
    pub op: String,
    /// 符号化指令模板：`"{out} = MOV_R_RM {0}, {1}"`。
    pub insts: Vec<String>,
    /// 半开模板范围在分配前折为固定物理指令，编码时连续展开。
    #[serde(default)]
    pub fixed_sequence: Option<FixedSequenceDecl>,
    /// 结构化谓词（宽度条件化 lowering）。
    #[serde(default)]
    pub when: Option<toml::Value>,
    /// 参数化行表：各列表**等长**，按下标 zip 成行展开成多条具体规则。
    ///
    /// 键分两类：
    /// - 名字在 [`crate::dsl::pred::PRED_ATTRS`] 里 → 该行自动追加
    ///   `eq = [键, 值]` 到 `when`，**且**可在模板里用 `{键}` 引用；
    /// - 其余 → 纯替换变量（只在模板里用 `{键}`）。
    ///
    /// 消除"一个 op 一堆只差助记符的规则"：x86 `Vadd` 8 条（4 elem × 2 宽度）
    /// → 2 条，`Fcmp` 32 条（16 cond × 2 elem）→ 4 条。
    #[serde(default)]
    pub vary: Option<BTreeMap<String, Vec<VaryValue>>>,
    /// **显式临时寄存器**（v21 W6，可选）：`["g1:gpr", "f1:fpr"]`。
    ///
    /// 声明了它 ⇒ 本规则**必须**用显式集合（出现未声明的 `{gN}`/`{fN}` ⇒ 编译期报错）；
    /// 不声明 ⇒ 沿用旧行为（按 `g`/`f` 前缀 + 数字推断类别）。**不强制迁移**。
    #[serde(default, rename = "temps")]
    pub temps: Option<Vec<String>>,
    /// **重载分派键**（v21 W5，可选）：本规则的宽度分派用哪个谓词属性做叶子，
    /// 缺省 `rs1_width`；用于"按结果宽度分派"（`rd`/`rd_vec`）或"按源向量宽度分派"（`rs1_vec`）。
    #[serde(default, rename = "dispatch")]
    pub dispatch: Option<String>,
    /// 显式优先级（缺省 0，大者先试）。规则**排序不依赖声明序**：
    /// 按 (priority 降, 谓词叶子数降, 声明序升) 裁决。
    ///
    /// 只在"故意让更宽的规则赢过更具体的规则"时才需要——例如 x86 `Vextract`
    /// 的 lane 0 快路径（`imm0 == 0` 两个约束）必须压过 V256 通路
    /// （`rd/elem/imm0` 三个约束）。其余场合留空，让特异性自动裁决。
    #[serde(default)]
    pub priority: Option<i32>,
}

/// **v21 W6-a：选择层的一节**（`[[lower.<名字>]]`，表头 = 名字）——**一张表三样东西**，
/// 由**名字**与 **`match` 的有无**路由 ✗（口径见执行清单 §8「W6-a」✗）：
///
/// 1. **名字是 Jmp／Br** ⇒ [`TermSeq`]，可用 `{true}`/`{false}`/`{target}`；
///    Ret 专用模板已删除，其他终结名在校验期明确拒绝。
/// 2. **有 `match`** ⇒ [`Pattern`]（树型多指令匹配 ✗，名字是作者起的模式名 ✗）；
/// 3. **其余** ⇒ [`Lowering`]（op 规则 ✗，**名字就是 op 名** ✗）。
///
/// 两种非终结形态共用的键 ✗：`insts` / `when` / `priority`；只对 op 规则有意义的键 ✗：
/// `vary` / `temps` / `dispatch` / `fixed_sequence`；只对树模式有意义的键 ✗：`only_variants`（写在别的形态上
/// ⇒ 解析期报错 ✗）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LowerDecl {
    /// 匹配树（`"Fadd(Fmul(a,b),c)"`）；**有它 = 树模式**。
    #[serde(rename = "match", default)]
    pub r#match: Option<String>,
    /// 发射序列模板（三种形态共用；缺了 ⇒ 报错，因为没有东西可发）。
    pub insts: Vec<String>,
    /// 只用于 op 规则的固定物理序列，不接受虚拟临时值或控制流终结。
    #[serde(default)]
    pub fixed_sequence: Option<FixedSequenceDecl>,
    /// 结构化谓词（终结序列不支持 ⇒ 报错）。
    #[serde(default)]
    pub when: Option<toml::Value>,
    /// 参数化行表（只对 op 规则有意义）。
    #[serde(default)]
    pub vary: Option<BTreeMap<String, Vec<VaryValue>>>,
    /// 显式临时寄存器（只对 op 规则有意义）。
    #[serde(default, rename = "temps")]
    pub temps: Option<Vec<String>>,
    /// 重载分派键（只对 op 规则有意义）。
    #[serde(default, rename = "dispatch")]
    pub dispatch: Option<String>,
    /// 显式优先级（op 规则与树模式共用，语义相同）。
    #[serde(default)]
    pub priority: Option<i32>,
    /// **只对树模式**：只在给定参数取值下存在（v19 V5）。
    #[serde(default)]
    pub only_variants: Option<VariantGate>,
}

/// 后期编码片段的声明。范围按 insts 模板行计数，端序、字长与指针宽度不参与索引。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixedSequenceDecl {
    /// 非空半开模板范围：[起始行号, 结束行号]，行号从零开始。
    pub range: [usize; 2],
    /// 每项为 [分支模板行, 目标模板边界]，只允许本片段的受检边界。
    /// 注释和空行不编码，生成时与 range 共用行号投影。
    #[serde(default)]
    pub branches: Vec<[usize; 2]>,
    /// 包含调用时必须声明其契约；无调用时省略。
    #[serde(default)]
    pub call: Option<SequenceCall>,
}

/// 普通辅助调用查实际 ABI，特殊保存协议直接声明物理寄存器；两者只能选一项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SequenceCall {
    /// 目标 ABI 注册表中的实际被调方约定名，保存规则与外层函数独立。
    #[serde(default)]
    pub abi: Option<String>,
    /// 特殊调用协议的完整物理破坏集合；显式空列表表示全部保存。
    #[serde(default)]
    pub clobbers: Option<Vec<String>>,
}

/// `[lower.<名字>]` 里"名字是终结 op"的判定集合（与终结层一致 ✗）。
pub fn is_term_name(name: &str) -> bool {
    matches!(
        name,
        "Ret" | "Jmp" | "Br" | "BrCmp" | "Switch" | "Unreachable" | "Invoke"
    )
}

/// `vary` 的取值：整数（可作谓词值）或字符串（只作模板替换）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum VaryValue {
    Int(i64),
    Str(String),
}

impl VaryValue {
    /// 模板替换用的文本。
    pub fn as_text(&self) -> String {
        match self {
            VaryValue::Int(v) => v.to_string(),
            VaryValue::Str(s) => s.clone(),
        }
    }
    /// 谓词值（仅整数可用）。
    pub fn as_int(&self) -> Option<i64> {
        match self {
            VaryValue::Int(v) => Some(*v),
            VaryValue::Str(_) => None,
        }
    }
}

impl IsaModel {
    /// 按 op 分组的 lowering 规则，**每组内按裁决序排好**：
    /// `(priority 降, 谓词叶子数降, 声明序升)`。
    ///
    /// 排序取代"声明序首匹配"：作者不再需要记住"兜底规则必须写在最后"，
    /// 也不会因为插入一条规则的位置不对而静默改变分派。校验器与生成器读同一
    /// 个顺序（唯一事实源在此），故编译期报出的死规则就是运行期真的死规则。
    /// op 之间保持首次出现的声明序（生成代码的 match arm 顺序稳定）。
    pub fn lowering_by_op(&self) -> Vec<(&str, Vec<&Lowering>)> {
        let mut by_op: Vec<(&str, Vec<(usize, &Lowering)>)> = Vec::new();
        for (i, rule) in self.lowering.iter().enumerate() {
            let op = rule.op.as_str();
            match by_op.iter_mut().find(|(o, _)| *o == op) {
                Some((_, rules)) => rules.push((i, rule)),
                None => by_op.push((op, vec![(i, rule)])),
            }
        }
        by_op
            .into_iter()
            .map(|(op, mut rules)| {
                rules.sort_by_key(|(i, r)| {
                    let leaves = r
                        .when
                        .as_ref()
                        .and_then(|v| crate::dsl::pred::parse(v).ok())
                        .map(|p| crate::dsl::pred::leaf_count(&p))
                        .unwrap_or(0);
                    (-r.priority.unwrap_or(0) as i64, -(leaves as i64), *i as i64)
                });
                (op, rules.into_iter().map(|(_, r)| r).collect())
            })
            .collect()
    }
}

impl IsaModel {
    /// 谓词属性全集：核心属性（[`super::pred::PRED_ATTRS`]）+ `[pred.<名>]` 名。
    ///
    /// 校验器与 `vary` 的"键是谓词属性还是纯替换变量"判定同读这一份。
    /// `树型匹配` 的裁决序（返回**声明下标**的排序结果）：v18 S5c 起与
    /// `[[lower.<op>]]` 用同一套键——(`priority` 降, 匹配树 Op 节点数降, `when` 谓词
    /// 叶子数降, 声明序升)；后两者合起来就是"特异性降序"。
    ///
    /// codegen（生成 `__PATTERNS` 表与分派臂）与校验器（死模式检测）**共读这一份**，
    /// 消除"两边各排一次、排法不一致"的风险。
    pub fn pattern_order(&self) -> Result<Vec<usize>, String> {
        let mut keys: Vec<(i32, i32, i32)> = Vec::with_capacity(self.pattern.len());
        for p in self.pattern.iter() {
            let tree = crate::dsl::match_tree::parse(&p.r#match).map_err(|e| {
                format!(
                    "[[lower.{}]].match: {e}",
                    p.name.as_deref().unwrap_or("<op>")
                )
            })?;
            let mut nodes = 0usize;
            fn count(n: &crate::dsl::match_tree::MatchNode, acc: &mut usize) {
                if let crate::dsl::match_tree::MatchNode::Op { args, .. } = n {
                    *acc += 1;
                    for a in args {
                        count(a, acc);
                    }
                }
            }
            count(&tree, &mut nodes);
            let leaves = match &p.when {
                None => 0,
                Some(v) => {
                    let pred = crate::dsl::pred::parse(v).map_err(|e| {
                        format!(
                            "[[lower.{}]].when: {e}",
                            p.name.as_deref().unwrap_or("<op>")
                        )
                    })?;
                    crate::dsl::pred::leaf_count(&pred)
                }
            };
            keys.push((p.priority.unwrap_or(0), nodes as i32, leaves as i32));
        }
        let mut order: Vec<usize> = (0..self.pattern.len()).collect();
        order.sort_by_key(|&i| (-keys[i].0, -keys[i].1, -keys[i].2, i));
        Ok(order)
    }

    pub fn pred_attr_names(&self) -> Vec<String> {
        let mut out: Vec<String> = super::pred::PRED_ATTRS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        out.extend(self.derive.iter().map(|d| d.name.clone()));
        out
    }

    /// `[meta].variants` 声明的参数名（v19 V5）：模板里 `{参数名}` 的合法名字集。
    ///
    /// 只读投影用：`asm`/`[[lower.<op>]].insts` 里的参数占位符由投影期替换，走到校验期
    /// 还剩占位符 = 本次没传该参数（[`super::codegen::parse_asm_decl`] 据此报可操作的错）。
    pub fn variant_param_names(&self) -> std::collections::BTreeSet<String> {
        self.meta
            .variants
            .as_ref()
            .map(|v| v.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// 展开 `[pred.<名>]`（解析期）：把 `expr` 解析成谓词 AST，存进
    /// `derived_preds`（下游只认展开后的谓词）。
    ///
    /// 错误（Parse 阶段，消息可直接锚到声明）：名称为空/重复/与核心属性重名、
    /// `expr` 不是合法谓词。**派生只能引用核心属性**（不支持派生引用派生）——
    /// 那样做要么得给"属性名出现在值位置"设计代换语义（`eq = [is_64, 0]` 该展开成
    /// 什么？），要么得引入递归求值；两者都会把"谓词是纯数据"这条边界弄糊，
    /// 所以这里直接拒绝，由校验器给出明确错误。
    pub fn expand_derives(&mut self) -> Result<(), String> {
        if self.derive.is_empty() {
            return Ok(());
        }
        let mut out: BTreeMap<String, super::pred::Pred> = BTreeMap::new();
        for d in &self.derive {
            if d.name.trim().is_empty() {
                return Err("[[pred.<名>]]: name 不能为空".into());
            }
            if super::pred::PRED_ATTRS.contains(&d.name.as_str()) {
                return Err(format!(
                    "[pred.{}]: 名字与核心谓词属性重名（核心属性：{}）——换个名字，别遮蔽它",
                    d.name,
                    super::pred::PRED_ATTRS.join(" / ")
                ));
            }
            let pred =
                super::pred::parse(&d.expr).map_err(|e| format!("[pred.{}] expr: {e}", d.name))?;
            if out.insert(d.name.clone(), pred).is_some() {
                return Err(format!("[pred.{}]: 名字重复", d.name));
            }
        }
        self.derived_preds = out;
        Ok(())
    }
}

impl Lowering {
    /// `[[lower.<op>]].vary` 的 zip 语义：校验非空、各列表等长后按下标组合成行，
    /// 返回每行的键值表；指令族不使用此机制。
    pub fn zip_vary(
        path: &str,
        vary: &BTreeMap<String, Vec<VaryValue>>,
    ) -> Result<Vec<BTreeMap<String, VaryValue>>, String> {
        if vary.is_empty() {
            return Err(format!("{path}: 不能为空表"));
        }
        let rows = vary.values().next().map(Vec::len).unwrap_or(0);
        if rows == 0 {
            return Err(format!("{path}: 列表不能为空"));
        }
        for (k, v) in vary {
            if v.len() != rows {
                return Err(format!(
                    "{path}: 各列表必须等长（按下标 zip 成行）——'{k}' 长 {} ≠ {rows}",
                    v.len()
                ));
            }
        }
        let mut out = Vec::with_capacity(rows);
        for row in 0..rows {
            let mut m = BTreeMap::new();
            for (k, v) in vary {
                m.insert(k.clone(), v[row].clone());
            }
            out.push(m);
        }
        Ok(out)
    }

    /// 展开 `vary` 行表 → 多条具体规则（无 `vary` 时返回自身单元素）。
    ///
    /// 每行：模板里 `{键}` 换成该行取值；键若是谓词属性（`PRED_ATTRS`）则
    /// 额外把 `eq = [键, 值]` 合入 `when`（与原 `when` 取 `and`）。
    /// zip 语义由 [`Lowering::zip_vary`] 统一实现。
    pub fn expand_vary(&self, pred_attrs: &[String]) -> Result<Vec<Lowering>, String> {
        let Some(vary) = &self.vary else {
            return Ok(vec![self.clone()]);
        };
        let path = format!("[[lower.{}]].vary", self.op.as_str());
        let zipped = Self::zip_vary(&path, vary)?;
        let mut out = Vec::with_capacity(zipped.len());
        for row in &zipped {
            let mut insts = self.insts.clone();
            let mut extra: Vec<String> = Vec::new();
            for (k, val) in row {
                let needle = format!("{{{k}}}");
                let text = val.as_text();
                for line in insts.iter_mut() {
                    if line.contains(&needle) {
                        *line = line.replace(&needle, &text);
                    }
                }
                if pred_attrs.iter().any(|a| a == k) {
                    let iv = val.as_int().ok_or_else(|| {
                        format!("{path}: '{k}' 是谓词属性，取值必须是整数，got {val:?}")
                    })?;
                    extra.push(format!("{k} == {iv}"));
                }
            }
            let when = crate::dsl::pred::combine_and_str(self.when.as_ref(), &extra)?;
            out.push(Lowering {
                op: self.op.clone(),
                insts,
                fixed_sequence: self.fixed_sequence.clone(),
                when,
                vary: None,
                dispatch: self.dispatch.clone(),
                temps: None,
                priority: self.priority,
            });
        }
        Ok(out)
    }
}

// ───────────────────────── 树型匹配 ─────────────────────────

/// 树型多指令匹配（S6）：声明一棵 IR **匹配树**（`match = "Fadd(Fmul(a,b),c)"`）
/// 与一段发射序列（`insts`）。运行期 lowering 驱动在块内逆序预扫时，把命中
/// 整棵子树的 IR 值合并成一次 `lower_pattern` 发射（叶变量按 DFS 序绑定为
/// `{N}` 输入），跳过被 consumed 的内部节点。无 `树型匹配` 的 ISA 零开销。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pattern {
    /// 声明它的 `[[lower.<块名>]]` 块名（**内部**：只用于诊断前缀 `[[lower.X]]`，
    /// 让"树模式的错误"能锚到写它的那一块；不是用户写的键）。
    #[serde(skip)]
    pub name: Option<String>,
    /// 匹配树字符串（根必须是 Op 调用，变量是裸标识符）。见
    /// [`crate::dsl::match_tree::parse`]。
    #[serde(rename = "match")]
    pub r#match: String,
    /// 显式优先级（缺省 0，大者先试）——与 `[[lower.<op>]].priority` **同语义**（v18 S5c）。
    ///
    /// 裁决序 = (`priority` 降, 匹配树 Op 节点数降, `when` 谓词叶子数降, 声明序升)；
    /// 只在"故意让更宽的模式赢过更具体的模式"时才需要。
    #[serde(default)]
    pub priority: Option<i32>,
    /// 根指令派生属性上的结构化谓词（与 `[[lower.<op>]].when` 同语法）——
    /// 两个结构相同、只差守卫（如 f32 vs f64）的模式靠它区分。
    #[serde(default)]
    pub when: Option<toml::Value>,
    /// 发射序列模板：叶变量 `{名字}` 与 `{out}`（codegen 把 `{名字}` 改写成
    /// 树 DFS 序的 `{N}` 后交给 lowering 发射器）。
    pub insts: Vec<String>,
    /// **只在给定参数取值下存在**（v19 V5）——见 [`variants_keep`]。
    #[serde(default)]
    pub only_variants: Option<VariantGate>,
}

/// 调用约定。
/// 参数槽位分配规则。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ArgSlot {
    /// 缺省（riscv SysV）：int/float 各自独立推进——int 序列 RCX/RDX/… 与
    /// float 序列 XMM0/… 分开计数。
    #[default]
    ByClass,
    /// Windows x64：int/float 共享位置计数——参数 i 用 GPR{i}/XMM{i}
    /// （第 2 参数即使第 1 个是整数也用 XMM1）。
    ByPosition,
}

/// 帧布局模式（[machine.frame].layout）：决定 callee-saved 保存槽相对帧的位置。
/// 其余帧数值（min_frame_bytes / callee_saved_bytes / stack_slot_shift）全部
/// 由运行期从本模式 + 固定保存区 + callee_saved 表**推导**（pipeline/
/// frame_layout.rs::frame_layout_info），不再在 TOML 里手工写魔法数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LayoutMode {
    /// fp-outside（缺省，x86/demo）：callee-saved 用硬件 push 在帧指针**上方**
    /// （帧外）。spill 槽 sp_base = -(frame) - callee_saved_bytes、栈槽基准
    /// fp - callee_saved_bytes。
    #[default]
    #[serde(rename = "fp-outside")]
    FpOutside,
    /// fp-inside（riscv）：ra/fp/callee-saved 保存槽在帧**内顶部**
    /// （@push_callee 的 SD 到 [sp+frame-fp_push-(k+1)*8]，帧分配覆盖到固定
    /// 最小帧）。spill 槽 sp_base = -(frame)（帧内底部）、栈槽平移 = fp_push。
    #[serde(rename = "fp-inside")]
    FpInside,
}

/// 栈增长方向（支持 PA-RISC 等向上增长栈架构）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackGrowth {
    /// 向低地址增长（x86 / ARM / RISC-V / PowerPC / s390x）。
    #[default]
    Down,
    /// 向高地址增长（PA-RISC 等）。
    Up,
}

/// 帧布局配置（[machine.frame]）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AbiFrame {
    /// 调用指令实际压栈量（字节）；寄存器保存返回地址的目标为 0。
    /// 栈对齐来自 ABI 计划，本字段仅描述调用指令改变 SP 的机器事实。
    #[serde(default)]
    pub call_push_bytes: u32,
    /// 后端自己的 DWARF 入口契约与物理视图映射；无架构名推断。
    #[serde(default)]
    pub unwind: Option<FrameUnwind>,
    /// 栈指针寄存器名（"RSP"）。
    pub sp: String,
    /// 帧指针寄存器名（"RBP"；None = 无帧指针）。
    #[serde(default)]
    pub fp: Option<String>,
    /// 帧布局模式（见 [`LayoutMode`]；缺省 fp-outside）。
    #[serde(default)]
    pub layout: LayoutMode,
    /// 序言固定保存的物理寄存器视图，按从栈顶向下的顺序排列。
    /// 槽大小/对齐由视图与搬运能力计算；不以地址宽度猜测 FP 或返回地址宽度。
    #[serde(default)]
    pub saved: Vec<String>,
    /// @frame_alloc 的立即数取负（riscv `addi sp, sp, -N`：ADDI 是加法指令、
    /// 帧分配需负偏移；x86 用 SUB 语义不需要）。缺省 false。
    #[serde(default)]
    pub alloc_neg: bool,
    /// 大帧访存的专用地址暂存寄存器；必须属于地址类并列入 machine.fixed，
    /// 不得与 spill 值暂存、SP、FP 或链接寄存器重合。与 address_add 成对声明。
    #[serde(default)]
    pub address_scratch: Option<String>,
    /// 地址类的纯三操作数加法；无符号立即数时由 address_sub 覆盖负偏移。
    /// 生成器按各指令的字节范围分块；不假定地址为 64 位。
    #[serde(default)]
    pub address_add: Option<String>,
    /// 加法只有无符号立即数时，负坐标使用显式减法指令；不伪造编码或截断位移。
    #[serde(default)]
    pub address_sub: Option<String>,
    /// 帧超过阈值时先逐页探测再分配；内联序列或专用调用协议由机器声明。
    /// 栈保护页属于目标执行环境，不能仅凭宿主操作系统决定是否探测。
    #[serde(default)]
    pub stack_probe: Option<StackProbe>,
    /// 栈增长方向（默认 `down`，向低地址增长；`up` 支持向高地址增长的架构）。
    #[serde(default)]
    pub stack_growth: StackGrowth,
    /// 调用/分支延迟槽指令数（默认 0；MIPS / SPARC 等架构可设为 1）。
    #[serde(default)]
    pub delay_slot: u8,
}

/// 每个映射的列按对应寄存器组顺序排列；不是编码索引加固定偏移。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameUnwind {
    pub return_register: u32,
    pub return_bytes: u16,
    pub cfa_offset: i64,
    #[serde(default)]
    pub return_offset: Option<i64>,
    pub registers: BTreeMap<String, UnwindRegisterGroup>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnwindRegisterGroup {
    /// 具名寄存器 → DWARF 列；无展开状态的常量寄存器无需伪造列号。
    pub columns: BTreeMap<String, u32>,
    /// DWARF 列的完整宽度；物理组可以只保存其中低位部分。
    pub register_bytes: u16,
}

/// `[machine.frame.stack_probe]`：序言里"分配前先探栈"的机器事实。
///
/// 内联序列与辅助调用二选一，两者都保持探测前 SP。入口活值由物理拓扑及
/// SP 搬运模板统一保存；完整下降深度包括正常帧的外置保存和前缀。
/// 核心不按 ISA 名、宿主平台或指针位宽推断指令与调用协议。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StackProbe {
    /// 无需探测的最大下降字节数；包括外置保存与前缀，不默认宿主页大小。
    /// 也约束探测前临时保存、对齐填充与调用指令压栈的总量。
    pub threshold: u32,
    /// 调用前的纯寄存器物化序列。操作数为具名寄存器、立即数、{symbol}
    /// 或含 {size} 的整数表达式；可分多条装载地址和大小。
    pub setup: Vec<String>,
    /// 无调用的完整探测程序，支持具名标签；只能读取内存，不能写 SP 或调用。
    /// 所有读取的寄存器必须由 setup 初始化或为入口 SP，避免分支绕过初始化。
    #[serde(default)]
    pub inline: Vec<String>,
    /// 辅助函数调用协议；与 inline 互斥，不套用普通 C ABI。
    #[serde(default)]
    pub call: Option<StackProbeCall>,
}

/// `[machine.frame.stack_probe.call]`：后端自有辅助函数的调用协议。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StackProbeCall {
    /// 每个 {symbol} 操作数使用所在指令声明的命名绝对重定位。
    pub symbol: String,
    /// 调用指令模板，操作数必须完整；输入必须由 setup 初始化。
    pub instruction: String,
    /// helper 读取的寄存器（不包含 call 指令自身已经声明的输入）。
    pub inputs: Vec<String>,
    /// helper 破坏的寄存器；setup/call 的显式和隐式写入由指令元数据另行合并。
    pub clobbers: Vec<String>,
    /// 调用前 SP 的对齐契约：SP % stack_align == stack_residue。
    /// 无对齐要求显式写 1/0；不能套用普通函数 ABI 的对齐。
    pub stack_align: u32,
    pub stack_residue: u32,
}

// ───────────────────────── [emit] ─────────────────────────

/// `[emit]` ——**剩下的只有机器事实**（v20 A4：序/尾声不再由谱写）。
///
/// 序言/尾声（保存谁、帧多大、怎么建立帧指针）是**调用约定**的事，由生成器按
/// `[machine.frame]` / `[machine]` + 角色
/// （`push`/`pop`/`frame_alloc`/`frame_free`/`frame_set`/`callee_save`/`callee_load`/`ret`）
/// 生成；谱里只剩"`.align` 怎么填"与"要不要独立尾声标签"这类事实。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmitSection {
    /// `.align N` 伪指令的填充字节（缺省 0x00）。
    #[serde(default)]
    pub align_pad: Option<u8>,
    /// 是否生成独立尾声标签 + return 块的 epilogue 跳转（缺省 true =
    /// x86 语义：return block 经 epilogue_jump 跳到统一尾声）。定宽 ISA
    /// 无 JMP 指令时可设 false：return block 直接 fall-through 到尾声
    /// （仅单 return block 函数安全）。
    #[serde(default)]
    pub epilogue_label: Option<bool>,
    /// **函数入口对齐**（字节；缺省 = 现状,即编码边界）。与编码边界取最小公倍数，
    /// 由对象/JIT 布局落实（不在函数体内插字节）。
    #[serde(default)]
    pub function_align: Option<u32>,
    /// **热循环对齐**（字节；0/缺省 = 关闭）。发射侧在 CFG 回边识别出的**自然循环
    /// 所有块**（头 + 循环体）之前用 `align_fill` 填充到该对齐。非零时必须提供
    /// `align_fill`，且其长度整除本值。
    #[serde(default)]
    pub loop_align: Option<u32>,
    /// 对齐填充的**字节序列**（一般是一条 NOP 的编码）。长度须整除
    /// `loop_align`；为空 ⇒ 不做对齐。
    #[serde(default)]
    pub align_fill: Option<Vec<u8>>,
    /// 每函数对齐填充的**总字节预算**（缺省 4096）：超出后按块发射序确定性停止。
    #[serde(default)]
    pub align_budget: Option<u32>,
}

// ───────────────────────── [spill.*] ─────────────────────────

/// **`[machine.spill.<模板名>]` 的体**（v21 W9）：溢出/回填模板。
///
/// 表头 = 模板名（任意名字，不再是 `GPR`/`FPR<bytes>` 命名合同）；`class` 指向
/// 它**服务**的寄存器类（已声明 `[reg.<组名>]` 的组名，或向量档 `vec512` 这种
/// 由 `[meta].vector_tiers` 定义的类）。分派按 `class` 的**族与宽度**做。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineSpill {
    /// 保存该视图时要求的最小地址对齐；省略表示支持字节对齐。
    #[serde(default)]
    pub align: Option<u32>,
    /// 该模板服务的寄存器类（组名或向量档名）。
    pub class: String,
    /// 加载指令模板（`{0}` = 目标寄存器，`{1}` = 帧偏移）。
    pub load: String,
    /// 存储指令模板（`{0}` = 源寄存器，`{1}` = 帧偏移）。
    pub store: String,
    /// 基址寄存器名（"RBP"）。
    #[serde(default)]
    pub base: Option<String>,
    /// **显式槽宽（字节）**：模板服务的值宽度，覆盖由 `class` 推出的类宽。
    /// 用于同一寄存器类存两种宽度（如 riscv `fpr32` 值池里的 f32/f64，
    /// FLD/FSD 都是 64 位载体）；不写 = 沿用类宽。
    #[serde(default, alias = "width", alias = "word_size")]
    pub bytes: Option<u16>,
    /// **只在给定参数取值下存在**（v19 V5）——见 [`variants_keep`]。
    #[serde(default)]
    pub when: Option<VariantGate>,
    /// 溢出槽偏移的**基准寄存器**（v27 M6-106）：缺省（或 `"fp"`）= 帧指针；
    /// `"sp"` = 栈指针。选 `"sp"` 时管线把偏移换算成 `frame + fp_offset`（fp-inside
    /// 布局下恒为非负、按槽宽对齐），模板须用**无符号 scaled imm12** 访存形态
    /// （如 A64 `LDRX {0}, SP, {1}`）——大帧（> ±256B）靠它，而不是 imm9。
    #[serde(default)]
    pub offset_base: Option<String>,
}

/// 溢出槽模板：load/store 指令 + 基址寄存器（内部载体；TOML 面是
/// `[machine.spill.<模板名>]`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpillTemplate {
    #[serde(default)]
    pub align: Option<u32>,
    /// 该模板服务的**寄存器类**（v21 W9 起由 `class` 声明；分派按它的族与宽度）。
    pub class: RegClass,
    /// 显式槽宽（字节）；`Some` 时覆盖 `class` 推出的类宽（见 [`MachineSpill::bytes`]）。
    #[serde(default)]
    pub bytes: Option<u16>,
    /// 加载指令模板（`{0}` = 目标寄存器，`{1}` = 帧偏移——spill 生成时替换）。
    pub load: String,
    /// 存储指令模板（`{0}` = 源寄存器，`{1}` = 帧偏移）。
    pub store: String,
    /// 基址寄存器名（"RBP"）。
    #[serde(default)]
    pub base: Option<String>,
    /// **只在给定参数取值下存在**（v19 V5）——见 [`variants_keep`]。
    #[serde(default)]
    pub only_variants: Option<VariantGate>,
    /// 偏移基准（`Some("sp")` = 栈指针；`None` = 帧指针）。口径见 [`MachineSpill::offset_base`]。
    #[serde(default)]
    pub offset_base: Option<String>,
}

// ───────────────────────── 变体条件（v19 V5） ─────────────────────────

/// **变体条件**：参数名 → 允许取值集合（`[meta].variants` 声明域的子集）。
///
/// 六处声明共用同一类型与同一判定（[`variants_keep`]）：`[inst.<名>]` /
/// `[family.<名>].body` 与 `rows` / `[emit.prologue|epilogue]` / `[spill.*]` /
/// `[asm.pseudo.<名>]` / `树型匹配`——凡"承载指令引用的声明"都能标。
pub type VariantGate = BTreeMap<String, Vec<i64>>;

/// `only_variants` 的统一判定：给定投影参数，本声明是否仍然存在。
///
/// 语义（**唯一一处实现**，别再各节重写）：
///
/// - `gate = None`（没标）⇒ 任何变体下都在；
/// - 只对**调用方传了的参数**做排除——表里提到 `xlen` 但调用方只传 `ext` 时，
///   `xlen` 不构成排除（"只关心自己传的那些"）。
pub fn variants_keep(gate: Option<&VariantGate>, params: &BTreeMap<String, i64>) -> bool {
    gate.is_none_or(|ov| {
        ov.iter()
            .all(|(k, allowed)| params.get(k).is_none_or(|v| allowed.contains(v)))
    })
}

/// 字段值的**按变体分派**形态（出路 2 第①步：纯附加键，暂时没有读取者）。
///
/// `by` = 参数取值 → 字段值；`default` = 参数未命中、或压根不传参数时的取值。
/// 解析点将来只在投影通路（见 docs/archive/isa-dsl-variant-field-values.md）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VariantFieldValue {
    /// 参数名（如 `xlen`）；空串 = 永不命中 ⇒ 一律取 `default`。
    #[serde(default)]
    pub param: String,
    pub by: std::collections::BTreeMap<i64, u64>,
    pub default: u64,
}
/// IR 整数条件的**逆**（宿主契约层：与 ISA 无关，编码仍由谱的数据决定）。
///
/// v21 W6：`{cc_inv}` 占位符用它把"IR 条件"翻成"逆条件"，再去 `[enum.cond]` 反查本 ISA 编码
/// ——替换原先按位取反的硬编码（那只对 x86 的 `code ^ 1` 成立）。
pub fn ir_inverse_cond(name: &str) -> Option<&'static str> {
    Some(match name {
        "eq" => "ne",
        "ne" => "eq",
        "slt" => "sge",
        "sge" => "slt",
        "sgt" => "sle",
        "sle" => "sgt",
        "ult" => "uge",
        "uge" => "ult",
        "ugt" => "ule",
        "ule" => "ugt",
        _ => return None,
    })
}

/// 终结模板只处理分支；返回值交付由 ABI 计划与通用搬运能力负责。
/// 未接线的终结种类和条件必须拒绝，不能接受不会消费的声明。
pub fn check_term_lowering_supported(m: &IsaModel) -> Result<(), String> {
    let Some(lower) = m.lower_terms.as_ref() else {
        return Ok(());
    };
    for op in lower.keys() {
        if op == "Ret" {
            return Err(
                "[lower.Ret] 已删除：返回值按 ABI 计划使用通用寄存器搬运，返回指令由尾声发射"
                    .into(),
            );
        }
        if !matches!(op.as_str(), "Jmp" | "Br" | "BrCmp") {
            return Err(format!(
                "[lower.{op}]: 该终结 lowering 尚未支持（v21 W6 进行中）——已接线的有 \
                  `[lower.Jmp]`/`[lower.Br]`/`[lower.BrCmp]`"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod ir_inverse_cond_tests {
    use super::ir_inverse_cond;

    #[test]
    fn pairs_are_involutive_and_total_on_host_names() {
        for n in [
            "eq", "ne", "slt", "sge", "sgt", "sle", "ult", "uge", "ugt", "ule",
        ] {
            let inv = ir_inverse_cond(n).expect("宿主条件名都有逆");
            assert_eq!(ir_inverse_cond(inv), Some(n), "{n} 的逆应可逆");
            assert_ne!(inv, n, "{n} 的逆不该是自己");
        }
        assert_eq!(ir_inverse_cond("nope"), None);
    }
}

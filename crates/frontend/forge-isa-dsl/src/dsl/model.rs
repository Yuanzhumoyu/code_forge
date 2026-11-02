//! ISA-DSL ISA 模型 — 唯一 DSL 模型（严格 TOML，无 v11 字符串语法层）。
//!
//! 设计原则：
//! - 一切用户语法都是 TOML 数据：命名位域（SLEIGH 风格）、编码形式（语义键组合）、
//!   结构化谓词（`when`，迭代 4 定型）。仅 `asm`/`lowering.insts`/`emit.insts`
//!   保留模板字符串（带 `{0}`/`{name}` 占位符，语法在文档中定义）。
//! - `deny_unknown_fields`：未知键/表一律报错（严格 TOML；v11 文件必然无法解析）。
//! - 位域位置从 `[conventions.bitfields]` 推导，指令不再写位偏移；
//!   ModRM/REX/VEX 等 x86 机制降级为 form 的**语义键**（`modrm = "rr"` 等），
//!   实现为 forge-dsl 内部函数，语义键集合在迭代 3/4 定型。

use super::field_decl::FieldDecl;
use super::shared::group_names;
use quote::quote;
use serde::{Deserialize, Serialize, de::Visitor};
use std::{
    collections::BTreeMap,
    fmt::{self, Display},
    str::FromStr,
};

/// **机器事实**（v20 A5）：`[machine]` —— 只描述"这台机器是什么样"。
///
/// 两条纪律：① 这里**不放任何约定内容**（参数池 / 返回池 / callee-saved / sret 槽 /
/// 栈参数布局都在 `AbiRules`（平台无关规则）与 `AbiBinding`（(ISA, 约定) 的寄存器）里）；
/// ② 键名与旧键**不同名**（v21 W9 又统一收短为 `scratch` ← `spill_scratch`、
/// `fixed` ← `fixed_regs`、`link` ← `link_reg`），避免"两处都写、谁生效"的含糊。
/// **迁移期已收尾（2026-09-27）**：`[abi]` 的同义旧键已删除——写旧键现在报未知键，
/// 所以本节就是这些事实的**唯一来源**。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct MachineSection {
    /// 不可分配的**固定用途**寄存器（zero / ra / gp / tp / SP 之外的平台寄存器…）。
    #[serde(default)]
    pub fixed: Vec<String>,
    /// 溢出与栈参数收参用的 **scratch** 寄存器（emission 的 spill load/store 也用它）。
    #[serde(default)]
    pub scratch: Vec<String>,
    /// **链接寄存器**（call 写入的返回地址；riscv `X1` / arm64 `X30`）。
    #[serde(default)]
    pub link: Option<String>,
    /// **主 GPR 类**（`[reg.*]` 的**组名**，如 `"gpr64"`）。宽度由组名承载
    /// （`gpr64` = 64 位），不再另写宽度键。缺省 = 已声明 GPR 组中最宽者。
    #[serde(default)]
    pub gpr: Option<String>,
    /// **主 FPR 类**（组名，如 `"fpr128"` = XMM）。缺省 = 128 位组优先，其次最宽；
    /// 无 FPR 组 ⇒ `None`。x86 的 ZMM 组不得把 SSE/ABI 占位基准带偏，所以显式写。
    #[serde(default)]
    pub fpr: Option<String>,
    /// **地址/指针类**（组名）。缺省 = 主 GPR 类。
    #[serde(default)]
    pub addr: Option<String>,

    /// **原生支持的整数位宽**（升序；v27 M5）。legalize 的"最近位宽补位"按它决定升位目标，
    /// 以及在超过最大位宽时按几个字拆分。缺省 = `[8, 16, 32, 64]`。
    ///
    /// 位宽**无上限**：这里只声明"原生支持"，非原生位宽由 legalize 消除，
    /// 不需要在谱里为每个位宽写规则。
    #[serde(default)]
    pub int_widths: Vec<u16>,

    /// **是否有原生进位/借位指令**（x86 `ADC/SBB`、AArch64 `ADCS/SBCS`）。
    /// `true` ⇒ 宽加/宽减优先用进位链；`false` ⇒ 用 `icmp` + `add` 组合。缺省 `false`。
    #[serde(default)]
    pub multiword_carry: bool,
    /// **哪条指令是"寄存器 ← 寄存器"搬移**（`[inst.<名>]`，v27 M6）。
    ///
    /// 用途：块参数拷贝。lowering 过去靠"让块参数复用跳转实参的寄存器"省掉拷贝，
    /// 但**同一个值喂多个块参数**时这条捷径不成立（两个参数拿到同一个寄存器，
    /// 语义塌掉）。正解是"参数独立寄存器 + 终结符处发显式拷贝"，而生成器要造一条
    /// 搬移指令就必须知道谱里哪条是搬移——所以由谱显式声明（x86 = `MOV_R_RM`）。
    ///
    /// 缺省 `None` ⇒ 该 ISA 不支持块参数拷贝（调用方必须退回旧的别名路径）。
    #[serde(default)]
    pub reg_move: Option<String>,
    /// **整数值池类**（组名）。缺省 = 主 GPR 类。
    #[serde(default)]
    pub value_gpr: Option<String>,
    /// **浮点值池类**（组名）。缺省 = `fpr64` 组（f64 值池宽），无则 `None`。
    /// **不得**按"最宽 FPR 组"推导（x86 最宽是 ZMM、`fpr64` 是 MMX 视图）。
    #[serde(default)]
    pub value_fpr: Option<String>,
    /// **帧形状**（`[machine.frame]`）：栈指针/帧指针寄存器名、帧布局模式、
    /// 帧指针保存槽字节数、帧分配立即数是否取负。
    /// 这些是"这台机器怎么建帧"，不是约定内容（保存谁、栈参数怎么排才是约定）。
    #[serde(default)]
    pub frame: Option<AbiFrame>,
    /// **帧填充**（字节，机器事实，v20 A5-3）：`sub rsp` 之外还要多减的字节数，
    /// 使 call 点的 `rsp` 回到 `[machine.stack].align` 对齐。
    ///
    /// 为什么是**机器事实**：它由这台机器的帧机制（fp-outside 的
    /// `push fp` + 推入 callee-saved 的次数）与入口 `rsp` 的模数共同决定；
    /// x86（`push rbp` + 7 次 `push` = 8 次偶数推入 ⇒ 入口 `rsp ≡ 8`）需要 8，
    /// riscv/arm64（fp-inside、显式 `sub sp`）不需要 ⇒ 0。
    /// **约定侧**的同名字段仍在 `AbiRules::frame_padding`（规则随约定而变，进 plan）；
    /// 管线优先读 plan，无 plan 时才回退到这里（与 `callee_save_slots` 同一套路）。
    #[serde(default)]
    pub padding: Option<i32>,
    /// **寄存器位置的计数规则**（机器事实，v20 A5-3）：`by-class`（缺省；riscv SysV /
    /// AAPCS64 —— int/float 各自独立推进）/ `by-position`（Windows x64 —— int/float
    /// 共用位置游标，参数 i 用 GPR{i}/XMM{i}）。
    ///
    /// 为什么是**机器事实**：它描述"这台机器的谱面缺省约定怎么数位置"，供**没有 plan 的
    /// 回退路径**（夹具/未注册约定的宿主）使用；**约定侧**的正式位置是
    /// `AbiRules::position`（进 plan 的 `AbiPlan::position`，管线与生成器优先读）。
    /// 键从 `[abi].arg_slot` 迁来（同名同义，旧键已删除）。
    #[serde(default)]
    pub arg_place: Option<ArgSlot>,
    /// **向量 by-ref 阈值**（字节，机器事实，v20 A5-3，原 `[[abi.arg_class]] strategy =
    /// "by-ref" limit = <位>`）：**超过**此字节的向量参数/返回按引用传（调用方栈上副本 +
    /// 传指针）。`None`（缺省）= 不启用（宽向量参数/返回会被拒绝）。
    #[serde(default)]
    pub byref_bytes: Option<u16>,
    /// **栈与对齐**（v21 W9：`[machine.stack]`，单位**位**）——解析期降级进内部
    /// [`StackSection`]（字节口径）。
    #[serde(default)]
    pub stack: Option<MachineStack>,
    /// **代码对齐与尾声标签**（v21 W9：`[machine.text]`）——解析期降级进内部
    /// [`IsaModel::emit`]。
    #[serde(default)]
    pub text: Option<EmitSection>,
    /// **类型 → 寄存器组名**（v21 W9：`[machine.classes]`）——解析期降级进内部
    /// [`IsaModel::types`]。
    #[serde(default)]
    pub classes: Option<BTreeMap<String, String>>,
    /// **溢出模板**（v21 W9：`[machine.spill.<模板名>]`）——解析期降级进内部
    /// [`IsaModel::spill`]（表头 = 模板名，`class` 指向服务的类）。
    #[serde(default)]
    pub spill: BTreeMap<String, MachineSpill>,
}

/// **降级重载展开**（v21 W5，目标第 (4) 项的前置）：一条 `[[lower.<op>]]` 规则**没有 `when`**、
/// 且它的指令名解析到多条**只在 `word_size` 上不同**的指令时，展开成"每条候选一条规则"，
/// 各自加 `when = { eq = ["rs1_width", <该候选的 word_size>] }`，并把行首名字换成该候选名。
///
/// 作者因此只写一条宽度无关的规则，**不必再手写宽度分派**。有 `when` 的规则不动（作者显式意图）；
/// 候选缺 `word_size` 或值不唯一时也不动。
pub fn expand_lowering_overloads(m: &mut IsaModel) -> Result<(), String> {
    let mut cands: std::collections::BTreeMap<String, Vec<(String, u16)>> =
        std::collections::BTreeMap::new();
    for inst in &m.instructions {
        let Some(w) = inst.word_size else {
            continue;
        };
        for key in [Some(inst.name.clone()), inst.reference.clone()]
            .into_iter()
            .flatten()
        {
            cands.entry(key).or_default().push((inst.name.clone(), w));
        }
    }
    // 只保留"候选都带 word_size 且值互不相同"的族名（否则无从分派）
    cands.retain(|_, v| {
        let ws: std::collections::BTreeSet<u16> = v.iter().map(|(_, w)| *w).collect();
        v.len() >= 2 && ws.len() == v.len()
    });
    if cands.is_empty() {
        return Ok(());
    }
    // **名字 → 族名**：规则行首通常写的是**指令名**（如 `ADD`），族名（`group`）才是
    // 多态引用名 ⇒ 先用名字定位指令，再取其族名下的候选。
    let mut name_to_ref: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    for inst in &m.instructions {
        if let Some(r) = &inst.reference {
            name_to_ref.insert(inst.name.clone(), r.clone());
        }
    }
    let old = std::mem::take(&mut m.lowering);
    let mut out = Vec::with_capacity(old.len());
    for rule in old {
        // 作者**已经**在 `when` 里分派宽度时不接管（那是显式意图）；否则（无 `when`，或
        // `when` 只分派别的键如 `cond`）由本展开补上 `rs1_width` 叶子。
        let has_width_leaf = rule
            .when
            .as_ref()
            .map(|w| {
                let k = rule
                    .dispatch
                    .clone()
                    .unwrap_or_else(|| "rs1_width".to_string());
                toml::to_string(w).unwrap_or_default().contains(&k)
            })
            .unwrap_or(false);
        if has_width_leaf {
            out.push(rule);
            continue;
        }
        // **必须显式 opt-in**：只有规则自己写了 `dispatch` 才展开，缺省**一律不动**。
        // 理由（x86 实测）：给某族补 `group` 后，**既有**那些"引用它们、没写宽度叶子"的规则
        // 若被自动展开，就会从"对任意宽度适用"变成"只在某一档适用" ⇒ 覆盖丢失 ⇒ JIT 崩。
        let disp_key = match rule.dispatch.clone() {
            Some(k) => k,
            None => {
                out.push(rule);
                continue;
            }
        };
        // 行首名**只从第一条非空非注释行**取，且展开时**只改那一行**——
        // 否则同一段序列里别的行若恰好以同名开头（如 `ADDI` 以 `ADD` 开头）会被误改。
        let head_idx = rule
            .insts
            .iter()
            .position(|l| !l.trim().is_empty() && !l.trim().starts_with('#'));
        let head = head_idx
            .map(|i| {
                rule.insts[i]
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_string()
            })
            .unwrap_or_default();
        // head 可能是**指令名**（取其族名）或**族名**本身
        let grp_key = name_to_ref
            .get(&head)
            .cloned()
            .unwrap_or_else(|| head.clone());
        let Some(list) = cands.get(&grp_key).cloned() else {
            out.push(rule);
            continue;
        };
        for (name, w) in list {
            let mut r = rule.clone();
            if let Some(hi) = head_idx {
                r.insts[hi] = match r.insts[hi].trim_start().strip_prefix(&head) {
                    Some(rest) => format!("{name}{rest}"),
                    None => r.insts[hi].clone(),
                };
            }
            // 把 `rs1_width` 叶子**合并**进原有 `when`（原 `when` 作为 `and` 的一项）
            let leaf = toml::Value::Table(
                [(
                    "eq".to_string(),
                    toml::Value::Array(vec![
                        toml::Value::String(disp_key.clone()),
                        toml::Value::Integer(i64::from(w)),
                    ]),
                )]
                .into_iter()
                .collect(),
            );
            r.when = Some(match r.when.take() {
                None => leaf,
                Some(prev) => toml::Value::Table(
                    [("and".to_string(), toml::Value::Array(vec![prev, leaf]))]
                        .into_iter()
                        .collect(),
                ),
            });
            out.push(r);
        }
    }
    m.lowering = out;
    Ok(())
}
impl IsaModel {
    /// 溢出 scratch：`[machine].scratch`（**唯一来源**，v20 A5-3 起
    /// `[abi].scratch` 已删除；v21 W9 改名自 `spill_scratch`）。
    pub fn machine_scratch(&self) -> &[String] {
        self.machine
            .as_ref()
            .map(|m| m.scratch.as_slice())
            .unwrap_or(&[])
    }

    /// 固定用途寄存器：`[machine].fixed`（唯一来源；`[abi].reserved` 已删除；
    /// v21 W9 改名自 `fixed_regs`）。
    pub fn machine_reserved(&self) -> &[String] {
        self.machine
            .as_ref()
            .map(|m| m.fixed.as_slice())
            .unwrap_or(&[])
    }

    /// 链接寄存器：`[machine].link`（唯一来源；`[abi].call_ret_reg` 已删除；
    /// v21 W9 改名自 `link_reg`）。
    pub fn machine_link_reg(&self) -> Option<&str> {
        self.machine.as_ref().and_then(|m| m.link.as_deref())
    }

    /// 帧形状：`[machine].frame`（唯一来源；`[abi.frame]` 已删除）。
    ///
    /// **所有**读帧形状的地方都必须走这里——包括只读其中一两个键的
    /// （`sp`/`fp`/`layout`/`fp_push_bytes`/`alloc_neg`），免得出现
    /// "一半读新表、一半读旧表"的分裂。
    pub fn machine_frame(&self) -> Option<&AbiFrame> {
        self.machine.as_ref().and_then(|m| m.frame.as_ref())
    }

    /// 帧填充字节数（机器事实）：`[machine].padding`（v21 W9 改名自 `frame_padding`），缺省 0。
    ///
    /// 生成物的 `TargetABI::frame_padding()` 读它（无 plan 的回退值）；有 plan 时
    /// 管线用 plan 的 `frame_padding`（来源 = 约定侧 `AbiRules::frame_padding`）。
    pub fn machine_frame_padding(&self) -> i32 {
        self.machine.as_ref().and_then(|m| m.padding).unwrap_or(0)
    }

    /// 寄存器位置的计数规则（机器事实）：`[machine].arg_place`（v21 W9 改名自 `arg_slot`），
    /// 缺省 `ByClass`。
    ///
    /// 生成物的 `TargetABI::arg_placement()` 读它；生成器据此选"按类各自计数"还是
    /// "按位置共享计数"的发射形态（无 plan 的回退路径；有 plan 时以 `AbiPlan::position`
    /// 为准——守卫 `abi_target_real::machine_arg_slot_agrees_with_the_plan` 钉住两者同值）。
    pub fn machine_arg_slot(&self) -> ArgSlot {
        self.machine
            .as_ref()
            .and_then(|m| m.arg_place)
            .unwrap_or_default()
    }

    /// 向量 by-ref 阈值（字节，机器事实）：`[machine].byref_bytes`（v21 W9 改名自
    /// `vector_by_ref_bytes`）。
    pub fn machine_vector_by_ref_bytes(&self) -> Option<u16> {
        self.machine.as_ref().and_then(|m| m.byref_bytes)
    }
}

/// ISA-DSL 顶层模型。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IsaModel {
    pub meta: Meta,
    /// 多文件组合（`include = [...]`，v18 S7d，见 `forge_isa_dsl::loader`）。
    ///
    /// **由 loader 消费**：合并后的文本里不再出现该键（所以正常路径下这里恒为空）。
    /// 在模型里登记它，是为了让 JSON Schema / 编辑器补全 / 文档键表认识这个键；
    /// 若有人绕过 loader 直接把**裸文本**交给解析器，校验会明确报错（见
    /// `validate_all`），不会静默忽略。
    #[serde(default)]
    pub include: Vec<String>,
    /// 显式覆盖（`[[override]]`，v18 S7d；`override` 是 Rust 保留字 → 生字段名 `r#override`）。
    /// 同上：由 loader 消费，正常路径恒为空。
    #[serde(default)]
    pub r#override: Vec<OverrideDef>,
    /// 指令编码宽度三态（`[encoding]`，v18 S4）。**可省**：省略 = 缺省
    /// `kind = "fixed"` 且**不给 bits**（尚未声明字长的骨架文档），真正需要字长的
    /// 生成期会在 `inst_bytes()` 处明确报错——省略整段不会被静默当成定宽 32。
    #[serde(default)]
    pub encoding: Encoding,
    /// 寄存器组（`[reg.NAME]`）。
    pub reg: BTreeMap<RegClass, RegGroup>,
    /// ISA 约定（位域/ModRM/REX/操作数宽度前缀）。
    #[serde(default)]
    pub conventions: Conventions,
    /// 类型 → 寄存器类的**显式映射**（内部载体；TOML 面是 `[machine.classes]`）。
    ///
    /// 键 = 类型名（`bool`/`i8`/`i16`/`i32`/`i64`/`i128`/`f16`/`f32`/`f64`/
    /// `f128`/`ptr`/`v64`/`v128`/`v256`），值 = 已声明 `[reg.*]` 组名，或
    /// `"unsupported"`（显式拒绝该类型）。显式条目**优先于**通用值池规则，
    /// 使"非常规映射"成为 ISA 数据而不是宿主代码：
    /// 软浮点（`f64 = "gpr8"`）、1 字节地址（`ptr = "gpr1"`）等。
    /// 未列出的类型走通用规则（族 + 宽度 ≤ 值池/寄存器文件存在性）。
    #[serde(default, skip)]
    pub types: Option<BTreeMap<String, String>>,
    /// 栈与对齐（内部载体；TOML 面是 `[machine.stack]`，**单位是位**）。
    /// 取代散落在 `[meta]`/`[abi]` 的同类键（2026-09-13 归并；v21 W9 改为 `[machine.stack]`）。
    #[serde(default, skip)]
    pub stack: Option<StackSection>,
    /// 操作数槽（v21 W3：用户面是 `[operand.<名字>]` 表，由
    /// [`crate::dsl::operand_decl::lower_operand_layer`] 降级成本数组）。
    #[serde(skip)]
    pub operand_slots: Vec<OperandSlot>,
    /// **v21 W3 操作数声明**（`[operand.<名字>]`）：键名即槽名。
    #[serde(default, rename = "operand")]
    pub operands: BTreeMap<String, OperandDecl>,
    /// **v28 M1 占位符定义**（`[placeholder.<名字>] expr = "…"`）。
    ///
    /// 表达式只能引用固定原语源/原语函数或其它定义；生成期求值，不写 Rust 代码。
    /// 旧 66 个名字由 [`crate::dsl::codegen::placeholder`] 的内置数据文件提供。
    #[serde(default, rename = "placeholder")]
    pub placeholder_decls: BTreeMap<String, PlaceholderDecl>,
    /// **v21 W3b 命名取值表**（`[enum.<表名>]`）：统一原 `[enum.cond]` /
    /// `[conventions.bitsets.*]` / `[conventions.imm_names.*]` 三张表，由
    /// [`crate::dsl::enum_decl::lower_enum_layer`] 降级回内部三处。
    #[serde(default, rename = "enum")]
    pub enums: BTreeMap<String, EnumDecl>,
    /// **两类条件码表**（v21 W6+ 丙；由 `enum_decl` 在解析期填充，不是 TOML 键）。
    #[serde(skip)]
    pub cond_tables: CondTables,
    /// **v21 W10：编码形式声明**（`[form.<名>]`，表头 = 形式名）——解析期降级进内部
    /// [`IsaModel::forms`]（**按源码声明序**展开：`BTreeMap` 是字母序，而声明序影响
    /// 别名/lowering 的解析结果）。
    #[serde(default, rename = "form")]
    pub form_decls: BTreeMap<String, Form>,
    /// 编码形式（**内部载体**，v21 W10 起 TOML 面是 `[form.<名>]`）。
    #[serde(default, skip)]
    pub forms: Vec<Form>,
    /// **v21 W10：指令声明**（`[inst.<名>]`，表头 = 指令名）——解析期降级进内部
    /// [`IsaModel::instructions`]（**按源码声明序**展开：`BTreeMap` 是字母序，而指令的
    /// 声明序决定别名首匹配与解码分派）。**保留不清空** ⇒ 模型序列化写回 `[inst.<名>]`，
    /// `serialize → parse` 往返无损。
    #[serde(default, rename = "inst")]
    pub inst_decls: BTreeMap<String, Instruction>,
    /// 指令（**内部载体**，v21 W10 起 TOML 面是 `[inst.<名>]`）。
    #[serde(default, skip)]
    pub instructions: Vec<Instruction>,

    /// **指令族**（v21 W5，`[family.<名>]`）：唯一复用机制（`body` + `rows` + 将来 `vary`）。
    /// **族名同时是"多态引用名"**（即指令上的 `group`）——解析期**降级**成一条
    /// [`Template`]，代码生成无需知道 `family` 的存在。
    #[serde(default, rename = "family")]
    pub families: Option<std::collections::BTreeMap<String, FamilyDecl>>,

    /// 参数化指令模板（**内部载体**，v21 W5 起不再是 TOML 面）。
    ///
    /// `[family.<名>]` 在解析期降级进这里，再展开为指令 + 别名；TOML 里写 `[family.<名>]`
    /// 会被未知键守卫拒绝（`serde(skip)`）。
    #[serde(default, skip)]
    pub templates: Vec<Template>,
    /// 终结指令 lowering（**内部载体**，v21 W6-a 起 TOML 面是 `[lower.<名字>]`）。
    /// 解析期由 `[lower.*]` 里"名字是终结 op"的那些块填。
    #[serde(default, skip)]
    pub lower_terms: Option<BTreeMap<String, Vec<TermSeq>>>,

    /// 重定位表（内部载体；TOML 面是 `[asm.reloc.<名>]`）：指令用 `reloc = "<name>"` 引用。
    #[serde(default, skip)]
    pub reloc: Vec<RelocDef>,

    /// **v21 W10：命名谓词声明**（`[pred.<名>]`，表头 = 属性名）——解析期降级进内部
    /// [`IsaModel::derive`]（**按源码声明序**展开，展开在 `expand_derives` 之前完成）。
    /// 保留不清空：它是"面"的存储 ⇒ 模型序列化写回 `[pred.<名>]`，往返无损。
    #[serde(default, rename = "pred")]
    pub pred_decls: BTreeMap<String, DeriveDef>,
    /// **v21 W6-a：选择层声明**（`[[lower.<名字>]]`，表头 = 名字）——一张表三种东西，由
    /// **`match` 的有无**与**名字**路由（口径见执行清单 §8「W6-a」✗）：名字是终结 op
    /// ⇒ 终结序列 ✗；写了 `match` ⇒ 树模式 ✗；其余 ⇒ op 规则（**名字就是 op 名** ✗）。
    ///
    /// **同名可以有多块** ✗（`[[lower.Iadd]]` 出现多次 ✗）——一个 op 本来就可能有多条规则
    /// （按 `when` 宽度/元素分派 ✗，x86 实测 `Vextract` 24 条、`Fcmp` 16 条 ✗）✗；
    /// 这是**数组**而不是单表的原因 ✗。
    /// 解析期降级进内部 [`IsaModel::lowering`]/[`IsaModel::pattern`]/[`IsaModel::lower_terms`]
    /// （**按源码声明序**展开 ✗——声明序是裁决的最后一档 ✗）。保留不清空 ⇒ 序列化写回
    /// `[[lower.*]]`，往返无损 ✗。
    #[serde(default, rename = "lower")]
    pub lower_decls: BTreeMap<String, Vec<LowerDecl>>,
    /// 派生谓词属性（**内部载体**，v21 W10 起 TOML 面是 `[pred.<名>]`；
    /// v18 S3f 引入时叫 `[pred.<名>]`）：给 `when` 用的命名布尔属性。
    #[serde(default, skip)]
    pub derive: Vec<DeriveDef>,

    /// 展开后的派生谓词（解析期由 [`IsaModel::expand_derives`] 填；不进 TOML）。
    #[serde(skip, default)]
    pub derived_preds: BTreeMap<String, super::pred::Pred>,

    /// 汇编器伪指令（`[asm.pseudo.<名>]`，v18 S3e：汇编期的文本级多指令展开）。
    ///
    /// v21 W7 起它是**内部载体**：TOML 面是 `[asm.pseudo.<名>]`（表头 = 名字，
    /// 旧键 `[asm.pseudo.<名>]` 已被拒），解析期由 [`AsmSection`] 降级填进来。
    #[serde(default, skip)]
    pub pseudo: Vec<PseudoDef>,

    /// **汇编器侧数据**（v21 W7）：`[asm]` 下的按名字索引的表（表头 = 名字）。
    /// 解析期降级进 `pseudo`/…，不留第二份事实。
    #[serde(default)]
    pub asm: Option<AsmSection>,

    /// 指令选择规则（**内部载体**，v21 W6-a 起 TOML 面是 `[[lower.<名字>]]`）。
    #[serde(default, skip)]
    pub lowering: Vec<Lowering>,
    /// 树型多指令匹配（**内部载体**，v21 W6-a 起 TOML 面是 `[[lower.<模式名>]]`）：
    /// 一根 IR 值被匹配进整棵子树后，整块子树合并成一段发射序列。空 = 无此能力（零开销）。
    #[serde(default, skip)]
    pub pattern: Vec<Pattern>,
    /// **机器事实**（v20 A5）：`[machine]`——固定用途寄存器 / 溢出 scratch / 链接寄存器。
    #[serde(default)]
    pub machine: Option<MachineSection>,
    /// 序言/尾声（内部载体；TOML 面是 `[machine.text]`）。
    #[serde(default, skip)]
    pub emit: Option<EmitSection>,
    /// 溢出模板（内部载体；TOML 面是 `[machine.spill.<模板名>]`）。
    #[serde(default, skip)]
    pub spill: BTreeMap<String, SpillTemplate>,

    /// 数据化测试向量（`[[vectors]]`，v19 V3）：作者直接写"这条文本该编成这几个字节"
    /// 或"这条必须报错"，生成期翻成 `__spec_tests` 里的用例（见
    /// `dsl::codegen::spec::gen_vector_tests`），因此**不再需要手抄 Rust 黄金值表**。
    #[serde(default)]
    pub vectors: Vec<Vector>,
}

/// 一条测试向量（`[[vectors]]`，v19 V3）。
///
/// **形态由字段组合决定**（非法组合在解析期明确报错，见 `validate::validate_vectors`）：
///
/// | 写法 | 断言 |
/// | --- | --- |
/// | `asm` + `bytes` | `assemble(asm)` → `encode` **逐字节等于** `bytes`；`decode(bytes)` 吃满且再编码一致 |
/// | `asm` + `error` | `assemble` 或 `encode` 必须失败，且消息**包含** `error` 子串 |
/// | `bytes` + `error = "DECODE"`（可带 `partial`） | `decode(bytes)` 必须失败；`partial` 额外要求 `decode_partial` 在吃掉 `partial` 字节处 `Err(partial)` |
/// | `bytes`（单独） | `decode(bytes)` 必须成功，且再编码逐字节等于 `bytes`（解码正向） |
///
/// `bytes` 的元素是 TOML 整数、范围 `0..=255`；长度由向量自己声明（定宽 ISA 会被
/// 校验钉成字长，变长 ISA 不猜）。`comment` 只进生成用例的文档注释。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Vector {
    /// 汇编文本（正向 / 汇编错误向量必填）。
    #[serde(default)]
    pub asm: Option<String>,
    /// 期望字节（正向 / 解码向量）或待解码字节（解码负向）。
    #[serde(default)]
    pub bytes: Option<Vec<i64>>,
    /// 负向向量的期望错误：`"DECODE"`（解码必须失败）或错误消息里的**稳定子串**。
    #[serde(default)]
    pub error: Option<String>,
    /// 解码负向：`decode_partial` 期望吃掉的字节数（必须与 `error = "DECODE"` 同用）。
    #[serde(default)]
    pub partial: Option<usize>,
    /// 备注（进生成用例的 doc 注释；不参与断言）。
    #[serde(default)]
    pub comment: Option<String>,
}

// ─────────────────── 宽度/类派生（元数据单点，禁止代码内写死）───────────────────
//
// 设计契约（2026-09-12 去「宽度写死」）：寄存器类、宽度、栈槽单位一律从
// `[meta]`/`[reg.*]`/`[abi.*]` 派生；**缺组即 Err**（fail-closed），绝不静默
// 回退到 `GPR(8)`/`GPR(4)`/`"RAX"`/`"RBP"` 这类 x86 缺省——1 字节寄存器的
// ISA 曾因这些回退而"生成成功但语义错误"。

impl IsaModel {
    /// 校验显式宽度键指向的组是否存在。
    pub(crate) fn require_group(&self, rc: RegClass, key: &str) -> Result<RegClass, String> {
        if self.reg.contains_key(&rc) {
            Ok(rc)
        } else {
            Err(format!(
                "{key} = {} 没有对应的 [reg.{rc}] 寄存器组（组名必须指向已声明组）",
                rc.bits()
            ))
        }
    }

    /// 主 GPR 组的**分配池大小**：`[reg.<主 GPR 组>].alloc_count`，缺省 = 组大小。
    ///
    /// 见 [`RegGroup::alloc_count`]——APX 的 EGPR（r16..r31）能编码但不进分配池：
    /// 分配器一旦用了它们，JIT 产物在没有 APX 的机器上就是非法指令。
    /// 按**寄存器名**反查它所属的组/类（`[reg.<名>]` 的显式 `names` 或 `prefix`+序号）。
    ///
    /// v27 M6-108：栈实参收参的"按位写回"需要 scratch 寄存器的**类与宽度**来走统一
    /// spill 机制——谱里的 scratch 是物理名，这里把它折回类，不写死"就是 GPR64"。
    pub(crate) fn reg_class_of_name(&self, name: &str) -> Option<RegClass> {
        for (class, g) in &self.reg {
            if let Some(names) = &g.names
                && names.iter().any(|n| n == name)
            {
                return Some(*class);
            }
            if let Some(prefix) = &g.prefix
                && let Some(rest) = name.strip_prefix(prefix.as_str())
                && !rest.is_empty()
                && rest.chars().all(|c| c.is_ascii_digit())
            {
                return Some(*class);
            }
        }
        None
    }
    pub(crate) fn gpr_alloc_count(&self) -> Result<u32, String> {
        let cls = self.main_gpr_class()?;
        let n = self.names_of(cls)?.len() as u32;
        let cap = self
            .reg
            .get(&cls)
            .and_then(|g| g.alloc_count)
            .map_or(n, u32::from);
        if cap > n {
            return Err(format!(
                "[reg.{cls}].alloc_count = {cap} 超过组大小 {n}（分配池不能比寄存器文件大）"
            ));
        }
        Ok(cap)
    }

    /// 主 GPR 类：`[machine].gpr`（组名）> 已声明 GPR 组中最宽者 > Err。
    /// 主 GPR 类是 GPR 名字/索引解析的**唯一锚点**（取代历史 `GPR(8).or(GPR(4))`）。
    /// 宽度只在组名里（`gpr64` = 64 位），不再有 `[meta].default_gpr_width`。
    pub(crate) fn main_gpr_class(&self) -> Result<RegClass, String> {
        if let Some(name) = self.machine.as_ref().and_then(|m| m.gpr.as_deref()) {
            return self.group_by_name(name, "[machine].gpr");
        }
        self.reg
            .keys()
            .filter(|rc| matches!(rc, RegClass::GPR(_)))
            .max_by_key(|rc| rc.bits())
            .copied()
            .ok_or_else(|| {
                "[reg.*]/[machine]: 未声明任何 GPR 组（如 [reg.gpr64]）——整数/地址寄存器组是必需的"
                    .to_string()
            })
    }

    /// 主 FPR 类：`[machine].fpr`（组名）> 128 位组优先（XMM 基准），其次最宽 > None。
    pub(crate) fn main_fpr_class(&self) -> Result<Option<RegClass>, String> {
        if let Some(name) = self.machine.as_ref().and_then(|m| m.fpr.as_deref()) {
            return Ok(Some(self.group_by_name(name, "[machine].fpr")?));
        }
        // 128 位组优先于"更宽"（x86 的 ZMM 组不得改变 SSE/ABI 占位基准）。
        Ok(self
            .reg
            .keys()
            .filter(|rc| matches!(rc, RegClass::FPR(_)))
            .max_by_key(|rc| {
                if rc.bits() == 128 {
                    u16::MAX
                } else {
                    rc.bits()
                }
            })
            .copied())
    }

    /// 地址/指针类：`[machine].addr` > 主 GPR 类。
    /// 用于 MemRef base/index、`lea`、sp/fp、帧地址计算与地址类槽。
    pub(crate) fn addr_class(&self) -> Result<RegClass, String> {
        if let Some(name) = self.machine.as_ref().and_then(|m| m.addr.as_deref()) {
            return self.group_by_name(name, "[machine].addr");
        }
        self.main_gpr_class()
    }

    /// 按 `[reg.<名>]` **组名**解析寄存器类（`[machine]` 的指针键用）。
    /// 组名本身承载宽度（`gpr64` = 64 位）；组必须已声明，否则报错点名该键。
    fn group_by_name(&self, name: &str, key: &str) -> Result<RegClass, String> {
        let rc: RegClass = name
            .parse()
            .map_err(|e: String| format!("{key} = \"{name}\" 不是合法的寄存器组名：{e}"))?;
        self.require_group(rc, key)
    }

    /// 前缀扫描表：`[conventions.prefix_scan]` > 缺省表（x86 风格前缀链）。
    pub(crate) fn prefix_scan_entries(&self) -> Vec<PrefixScanEntry> {
        self.conventions.prefix_scan.clone().unwrap_or_default()
    }

    /// **地址尺寸覆盖**：`[conventions.prefix_scan]` 里声明 `addr32`（→ 4 字节地址）
    /// 或 `addr16`（→ 2 字节地址）效果的那条前缀 ⇒ `(前缀字节, 覆盖后的地址宽度/字节)`。
    ///
    /// 这是"地址寄存器宽度 ≠ `[meta].addr_width` 时该发哪个前缀"的**数据**：x86 在
    /// 64 位模式下 `[eax]` 走 32 位地址 ⇒ 发 `0x67`；解码侧看到它就把 base/index 建成
    /// 32 位地址类。一个 ISA **只支持一个**覆盖宽度（声明两个不同的 ⇒ 报错）。
    ///
    /// **只看谱自己声明的表**（缺省扫描集不含它）：覆盖宽度要落到一个真实的 GPR 组上
    /// （`require_group`），不能由"缺省 = x86 集"隐式强加给别的 prefix_scan 谱。
    /// 没声明 ⇒ 该前缀字节不被扫描集认识，解码在这一字节就失败（fail-closed）。
    pub(crate) fn addr_size_override(&self) -> Result<Option<(u8, u16)>, String> {
        let Some(entries) = &self.conventions.prefix_scan else {
            return Ok(None);
        };
        let mut found: Option<(u8, u16)> = None;
        for (i, e) in entries.iter().enumerate() {
            for fx in &e.effects {
                let PrefixEffect::AddrSize(bits) = *fx else {
                    continue;
                };
                // 位宽 → 字节（解析期已保证是 8 的整数倍）；这个宽度必须有对应的
                // GPR 组（`require_group`，见 `machine.rs` 的 `__ADDR_CLASS_OVR`）。
                let w = bits / 8;
                let name = fx.name();
                let Some(b) = e.byte else {
                    return Err(format!(
                        "[conventions.prefix_scan][{i}]: `{name}` 需要 `byte`（地址尺寸覆盖是单字节前缀）"
                    ));
                };
                match found {
                    Some((pb, pw)) if (pb, pw) != (b as u8, w) => {
                        return Err(format!(
                            "[conventions.prefix_scan][{i}]: 已有地址尺寸覆盖 0x{pb:02X}/{pw} 字节，\
                             又声明 0x{b:02X}/{w} 字节——一个 ISA 只支持一个地址尺寸覆盖宽度"
                        ));
                    }
                    _ => found = Some((b as u8, w)),
                }
            }
        }
        Ok(found)
    }

    /// 宿主「整数值寄存器池」类：`[machine].value_gpr` > 主 GPR 类。
    pub(crate) fn value_gpr_class(&self) -> Result<RegClass, String> {
        if let Some(name) = self.machine.as_ref().and_then(|m| m.value_gpr.as_deref()) {
            return self.group_by_name(name, "[machine].value_gpr");
        }
        self.main_gpr_class()
    }

    /// 宿主「浮点值寄存器池」类：`[machine].value_fpr` > `fpr64` 组
    /// （历史 `FPR64` 语义：f64 值池宽）> None（未声明该宽度组）。
    /// 注意：**不得**按"最宽 FPR 组"推导（x86 最宽是 ZMM，且 `fpr64` 是 MMX 视图）。
    pub(crate) fn value_fpr_class(&self) -> Result<Option<RegClass>, String> {
        if let Some(name) = self.machine.as_ref().and_then(|m| m.value_fpr.as_deref()) {
            return Ok(Some(self.group_by_name(name, "[machine].value_fpr")?));
        }
        Ok(Some(RegClass::FPR(64)).filter(|rc| self.reg.contains_key(rc)))
    }

    /// ABI 栈槽单位（字节）：`[stack].slot` > 地址类**字节**宽。
    pub(crate) fn slot_bytes(&self) -> Result<u16, String> {
        match self.stack.as_ref().and_then(|s| s.slot) {
            Some(b) => Ok(b),
            None => Ok(self.addr_class()?.bytes()),
        }
    }

    /// 栈对齐（字节）：`[stack].align` > 槽单位。
    pub(crate) fn stack_align(&self) -> Result<u32, String> {
        match self.stack.as_ref().and_then(|s| s.align) {
            Some(a) => Ok(a),
            None => Ok(self.slot_bytes()? as u32),
        }
    }

    /// 帧指针保存槽字节数：`[stack].fp_save` > 地址类**字节**宽
    /// （x86/riscv64/arm64/demo 均为 8，与历史常量 `frame_pointer_overhead() = 8` 一致）。
    pub(crate) fn fp_overhead_bytes(&self) -> Result<u16, String> {
        match self.stack.as_ref().and_then(|s| s.fp_save) {
            Some(b) => Ok(b),
            None => Ok(self.addr_class()?.bytes()),
        }
    }

    /// **定宽**指令字长（字节）：`ceil([encoding].bits / 8)`。
    ///
    /// **无宽度白名单、无上限**：任何 ≥ 1 位的字宽都成立（含非 8 倍数位宽，如
    /// 12 位 = 2 字节；尾部填充位必须为 0——生成代码的"补集零 guard"保证）。
    /// 字宽是 ISA 数据：encode/decode 的读写宽度与定宽 label/global fixup 的
    /// `RelocKind` 宽度都由它派生（历史实现把字面量 4 写死在
    /// `codegen/mod.rs`/`machine.rs`）。
    ///
    /// 生成代码把指令字表示为**字节数组**（`[u8; ceil(位/8)]`，LE 位序），所以
    /// 字长不受任何机器字限制。唯一的天然边界是**单个位域 ≤ 64 位**：位域值承载
    /// 在 `Inst` 的 `i64` 操作数与 u64 常量键上，> 64 位的单域需要更宽的值表示
    /// （与字长无关——一个字可以有很多 ≤64 位的域）。
    ///
    /// 仅 `kind = "fixed"` 可用（mixed/prefix_scan 没有单一字长）。
    pub(crate) fn inst_bytes(&self) -> Result<u32, String> {
        match self.encoding.kind {
            EncodingKind::Fixed => {}
            EncodingKind::Mixed => {
                return Err(
                    "[encoding]: kind = \"mixed\" 的 ISA 没有单一指令字长（按 `width` 逐指令取）"
                        .into(),
                );
            }
            EncodingKind::PrefixScan => {
                return Err(
                    "[encoding]: kind = \"prefix_scan\" 的 ISA 没有固定指令字长（inst_bytes 不可用）"
                        .into(),
                );
            }
        }
        let bits = self.encoding.bits.ok_or_else(|| {
            "[encoding].bits 缺失：kind = \"fixed\" 必须声明指令字宽（位；8/16/32/64/任意）"
                .to_string()
        })?;
        if bits == 0 {
            return Err("[encoding].bits must be > 0".into());
        }
        Ok(bits.div_ceil(8))
    }

    /// 变长（mixed / prefix_scan）？
    pub(crate) fn is_variable_length(&self) -> bool {
        !matches!(self.encoding.kind, EncodingKind::Fixed)
    }

    /// 前缀扫描式变长（x86 风格：长度由前缀链决定）？
    ///
    /// 只有这种编码走 `codegen/vlen.rs` 的定长切片译码路径；`mixed`
    /// （按字长分组编码）与 `fixed` 共用定长位域编解码。
    pub(crate) fn is_prefix_scan(&self) -> bool {
        matches!(self.encoding.kind, EncodingKind::PrefixScan)
    }

    /// 该指令的字长（字节）：`width`（位，逐指令）> `[encoding].bits`（缺省字长）。
    ///
    /// `kind = "fixed"` 时 `width` 允许显式重复 `bits`（便于单指令自解释），
    /// 但不允许与 `bits` 不一致。
    pub(crate) fn inst_width_bytes(&self, inst: &Instruction) -> Result<u32, String> {
        let bits = match inst.width.or(self.encoding.bits) {
            Some(b) => b,
            None => {
                return Err(format!(
                    "[inst.{}]: 缺少指令字长——`kind = \"mixed\"` 时必须给 `width`（或给 [encoding].bits 作缺省字长）",
                    inst.name
                ));
            }
        };
        if bits == 0 {
            return Err(format!("[inst.{}]: width must be > 0", inst.name));
        }
        Ok(bits.div_ceil(8))
    }

    /// 全部允许的指令字长（字节，升序去重）——`fixed` 一个、`mixed` 若干、`prefix_scan` 空。
    pub(crate) fn encoding_width_bytes(&self) -> Vec<u32> {
        let mut out: Vec<u32> = match self.encoding.kind {
            EncodingKind::Fixed => self.encoding.bits.into_iter().collect(),
            EncodingKind::Mixed => self.encoding.widths.clone(),
            EncodingKind::PrefixScan => Vec::new(),
        }
        .into_iter()
        .map(|b| b.div_ceil(8))
        .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// 向量类字节档位（升序）：`[meta].vector_tiers` > `[16, 32, 64]`
    /// （x86 XMM/YMM/ZMM 语义；缺省值即历史 `reg_class_for` 的三档硬编码）。
    pub(crate) fn vector_tiers(&self) -> Vec<u16> {
        self.meta
            .vector_tiers
            .clone()
            .unwrap_or_else(|| vec![16, 32, 64])
    }

    /// `[types]` 的显式条目 → `(类型名, 目标)`；`None` = 该表未声明。
    /// 目标：`Ok(Some(rc))` = 映射到类、`Ok(None)` = 显式 `"unsupported"`。
    pub(crate) fn explicit_type_map(&self) -> Result<Vec<(String, Option<RegClass>)>, String> {
        let Some(map) = &self.types else {
            return Ok(Vec::new());
        };
        let mut out = Vec::with_capacity(map.len());
        for (ty, target) in map {
            if type_id_ident(ty).is_none() {
                return Err(format!(
                    "[types].{ty}: 未知类型名（可用：bool/i8/i16/i32/i64/i128/f16/f32/f64/f128/ptr/v64/v128/v256/void）"
                ));
            }
            let t = target.trim();
            if t.eq_ignore_ascii_case("unsupported") {
                out.push((ty.clone(), None));
                continue;
            }
            let rc: RegClass = t
                .parse()
                .map_err(|_| format!("[types].{ty}: 无法解析寄存器类 \"{target}\""))?;
            if !self.reg.contains_key(&rc) {
                return Err(format!(
                    "[types].{ty} = \"{target}\": 该寄存器组未声明（必须指向已声明 [reg.*]）"
                ));
            }
            out.push((ty.clone(), Some(rc)));
        }
        Ok(out)
    }

    /// 向量 by-value 阈值（**字节**，机器事实，v20 A5-3）：`[machine].byref_bytes`。
    /// **超过**此字节的向量参数/返回按引用传（调用方栈上副本 + 传指针）。`None` = 本 ISA
    /// 不启用 by-ref（宽向量参数/返回将被拒绝）。原 `[[abi.arg_class]] strategy = "by-ref"
    /// limit = <位>` 的派生已下线（`[abi]` 整节删除）。
    pub(crate) fn vector_by_ref_limit_bytes(&self) -> Result<Option<u16>, String> {
        Ok(self.machine_vector_by_ref_bytes())
    }

    /// 指定组的寄存器名列表（缺组 → Err）。
    pub(crate) fn names_of(&self, rc: RegClass) -> Result<Vec<String>, String> {
        match self.reg.get(&rc) {
            Some(g) => group_names(g),
            None => Err(format!("[reg.{rc}] 未声明（引用该寄存器类但没有对应组）")),
        }
    }

    /// 指定组的 `名字 → 物理索引` 表（base_index + 组内序号）。
    /// 取代历史在 `integration.rs` 内重复两遍、且锚定 `GPR(8)/GPR(4)` 的映射。
    pub(crate) fn name_to_idx(
        &self,
        rc: RegClass,
    ) -> Result<std::collections::HashMap<String, u32>, String> {
        let base = self.reg.get(&rc).and_then(|g| g.base_index).unwrap_or(0);
        Ok(self
            .names_of(rc)?
            .into_iter()
            .enumerate()
            .map(|(i, n)| (n, i as u32 + base))
            .collect())
    }

    /// 主 GPR 类的 `名字 → 索引` 表（sp/fp/scratch/callee_saved/物理 clobber 解析用）。
    pub(crate) fn main_gpr_name_to_idx(
        &self,
    ) -> Result<std::collections::HashMap<String, u32>, String> {
        self.name_to_idx(self.main_gpr_class()?)
    }
}

// ─────────────────────────── [meta] ───────────────────────────

/// ISA 元信息。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Meta {
    /// ISA 名（派生生成模块名：小写 + `-`→`_`）。
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
    /// **参数化变体声明**（v19 V5）：参数名 → 允许取值集合。
    ///
    /// 传了 `params`（宏参数 `params = { xlen = 32 }` / CLI `--params xlen=32`）时：
    /// 每个参数都必须在**本表**里声明、取值必须落在声明域内；逐指令 / 模板行的
    /// `only_variants` 据此做**只读投影**（丢掉不匹配的条目）。
    #[serde(default)]
    pub variants: Option<BTreeMap<String, Vec<i64>>>,
    #[serde(default = "default_endian")]
    pub endian: Endian,
    /// 默认模式（x86 64 位模式 = 64）。
    #[serde(default = "default_mode")]
    pub mode: u8,
    /// 控制寄存器解析是否大小写不敏感。
    #[serde(default)]
    pub case_insensitive_regs: Option<bool>,
    /// 行注释起始字符（缺省 "#"）。
    #[serde(default = "default_comment_char")]
    pub comment_char: String,
    /// 标签定义后缀（缺省 ":"；如 "foo:"）。
    #[serde(default = "default_label_suffix")]
    pub label_suffix: String,
    /// 助记符大小写策略（缺省 insensitive）。
    #[serde(default)]
    pub mnemonic_case: MnemonicCase,
    /// 立即数前缀（缺省无；x86 AT&T 可设 "$"，ARM 可设 "#"）。
    #[serde(default)]
    pub imm_prefix: Option<String>,
    /// 伪指令前缀（缺省 "."）。
    #[serde(default = "default_directive_prefix")]
    pub directive_prefix: String,
    /// 向量类字节档位（升序；`TargetRegInfo::vector_tiers`）。
    /// 缺省 = `[16, 32, 64]`（x86 XMM/YMM/ZMM 语义）。向量类型按字节数夹到
    /// "最小的 ≥ 请求值的档位"，超过最大档 → 生成/编译期 `Unsupported`。
    #[serde(default)]
    pub vector_tiers: Option<Vec<u16>>,
}

/// **`[machine.stack]` 的体**（v21 W9）：栈槽单位 / 栈对齐 / 帧指针保存槽，
/// **单位一律是位**（解析期 ÷8 降级进内部 [`StackSection`] 的字节口径）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct MachineStack {
    /// ABI 栈槽单位（**位**）。缺省 = 地址类宽度。
    #[serde(default)]
    pub slot: Option<u32>,
    /// 栈对齐（**位**）。缺省 = `slot`。
    #[serde(default)]
    pub align: Option<u32>,
    /// 帧指针保存槽（**位**）。缺省 = 地址类宽度。
    #[serde(default)]
    pub fp_save: Option<u32>,
}

/// `[stack]`（v21 W9 起 TOML 面是 `[machine.stack]`，**单位是位**）——内部为字节口径。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct StackSection {
    /// ABI 栈槽单位（**字节**）。缺省 = 地址类宽度。
    /// alloca/聚合拆分/传参栈槽/spill 槽对齐与步长都用它。
    #[serde(default)]
    pub slot: Option<u16>,
    /// 栈对齐（**字节**）。缺省 = `slot`。
    #[serde(default)]
    pub align: Option<u32>,
    /// 帧指针保存槽字节数（`RegInfo::frame_pointer_overhead`）。
    /// 缺省 = 地址类宽度（x86/riscv64/arm64/demo = 8）。
    #[serde(default)]
    pub fp_save: Option<u16>,
}

fn default_comment_char() -> String {
    "#".into()
}

fn default_label_suffix() -> String {
    ":".into()
}

fn default_directive_prefix() -> String {
    ".".into()
}

/// 助记符大小写策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MnemonicCase {
    /// 大小写不敏感（缺省；assemble 时统一小写匹配）。
    #[default]
    Insensitive,
    /// 大小写敏感（精确匹配模板首词）。
    Sensitive,
}

fn default_endian() -> Endian {
    Endian::Little
}

fn default_mode() -> u8 {
    64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Endian {
    Little,
    Big,
}

// ─────────────────────────── [reg.*] ───────────────────────────
#[allow(clippy::upper_case_acronyms)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RegClass {
    /// 通用整数寄存器，payload = 字节宽度（任意 ISA 自定义宽度）。
    GPR(u16),
    /// 浮点寄存器，payload = 字节宽度。
    FPR(u16),
    /// 向量寄存器，payload = 字节宽度。
    VEC(u16),
    /// 掩码寄存器（如 x86 AVX-512 k0-k7），payload = 字节宽度。
    KReg(u16),
}

/// `[types]` 允许的类型名（与 forge-ir `TypeId` 常量一一对应）。
pub(crate) fn type_id_ident(s: &str) -> Option<&'static str> {
    Some(match s {
        "void" => "VOID",
        "bool" => "BOOL",
        "i8" => "I8",
        "i16" => "I16",
        "i32" => "I32",
        "i64" => "I64",
        "i128" => "I128",
        "f16" => "F16",
        "f32" => "F32",
        "f64" => "F64",
        "f128" => "F128",
        "ptr" => "PTR",
        "v64" => "V64",
        "v128" => "V128",
        "v256" => "V256",
        _ => return None,
    })
}

/// 类型名的字节宽（`[types]` 映射的健全性校验用）。`ptr` 由调用方按 ISA
/// 地址宽判定（传 `None` 表示"按地址宽，跳过比较"）；`void`/`bool` 记 1。
pub(crate) fn type_name_bytes(s: &str) -> Option<u16> {
    Some(match s {
        "void" | "bool" | "i8" => 1,
        "f16" | "i16" => 2,
        "i32" | "f32" => 4,
        "i64" | "f64" => 8,
        "i128" | "f128" => 16,
        "v64" => 8,
        "v128" => 16,
        "v256" => 32,
        "ptr" => return None, // 由 ISA 地址宽决定
        _ => return None,
    })
}

impl RegClass {
    /// 位宽（payload；与 `forge_ir::RegClass` 的口径一致）。
    pub fn bits(&self) -> u16 {
        match self {
            RegClass::GPR(w) | RegClass::FPR(w) | RegClass::VEC(w) | RegClass::KReg(w) => *w,
        }
    }

    /// 字节宽（由位宽派生；栈/帧/溢出口径用）。
    pub fn bytes(&self) -> u16 {
        self.bits().div_ceil(8)
    }
}

impl FromStr for RegClass {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(width) = s.strip_prefix("gpr") {
            if width.is_empty() {
                return Ok(RegClass::GPR(32));
            }
            let width: u16 = width
                .parse()
                .map_err(|e: std::num::ParseIntError| e.to_string())?;
            Ok(RegClass::GPR(width))
        } else if let Some(width) = s.strip_prefix("fpr") {
            if width.is_empty() {
                return Ok(RegClass::FPR(32));
            }
            let width: u16 = width
                .parse()
                .map_err(|e: std::num::ParseIntError| e.to_string())?;
            Ok(RegClass::FPR(width))
        } else if let Some(width) = s.strip_prefix("vec") {
            let width: u16 = width
                .parse()
                .map_err(|e: std::num::ParseIntError| e.to_string())?;
            Ok(RegClass::VEC(width))
        } else if let Some(width) = s.strip_prefix("kreg") {
            if width.is_empty() {
                return Ok(RegClass::KReg(64));
            }
            let width: u16 = width
                .parse()
                .map_err(|e: std::num::ParseIntError| e.to_string())?;
            Ok(RegClass::KReg(width))
        } else {
            Err("invalid reg class".to_string())
        }
    }
}

impl fmt::Display for RegClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegClass::GPR(width) => write!(f, "gpr{}", width),
            RegClass::FPR(width) => write!(f, "fpr{}", width),
            RegClass::VEC(width) => write!(f, "vec{}", width),
            RegClass::KReg(width) => write!(f, "kreg{}", width),
        }
    }
}

impl Serialize for RegClass {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

struct RegClassVisitor;

impl<'de> Visitor<'de> for RegClassVisitor {
    type Value = RegClass;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a string like 'gpr2', 'fpr4', 'vec8', or 'kreg8'")
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        // We use our FromStr implementation to parse the string.
        RegClass::from_str(value)
            .map_err(|_| E::custom(format!("invalid format for RegClass: '{}'", value)))
    }
}

impl<'de> Deserialize<'de> for RegClass {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_str(RegClassVisitor)
    }
}

impl quote::ToTokens for RegClass {
    fn to_tokens(&self, tokens: &mut proc_macro2::TokenStream) {
        let class = match self {
            RegClass::GPR(w) => quote! { forge_ir::RegClass::GPR(#w)},
            RegClass::FPR(w) => quote! { forge_ir::RegClass::FPR(#w)},
            RegClass::VEC(w) => quote! { forge_ir::RegClass::VEC(#w)},
            RegClass::KReg(w) => quote! { forge_ir::RegClass::KReg(#w)},
        };
        tokens.extend(class);
    }
}

/// 寄存器组。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegGroup {
    /// 显式寄存器名；缺省时由 `prefix` + 序号生成。
    #[serde(default)]
    pub names: Option<Vec<String>>,
    /// 生成名称的前缀（"R" → R0, R1, ...）。
    #[serde(default)]
    pub prefix: Option<String>,
    /// 首成员物理寄存器号偏移（x86 gpr8h 用 4）。
    #[serde(default)]
    pub base_index: Option<u32>,
    /// 组内寄存器数（仅 `names` 缺省时需要）。
    #[serde(default)]
    pub count: Option<u16>,
    /// **进分配池的寄存器个数**（缺省 = 全组）。只对**主 GPR 组**有意义。
    ///
    /// 为什么需要：APX 让 x86 的 GPR 文件有 32 个寄存器（r16..r31 = EGPR），但
    /// **能编码 ≠ 该分配**——本后端不假设跑它的 CPU 支持 APX，ABI 也不认它们；
    /// 一旦分配器用了 r16+，JIT 产物在没有 APX 的机器上是**非法指令**（实测
    /// `STATUS_ILLEGAL_INSTRUCTION`）。于是这个数字是"这台机器实际拿来分配的
    /// 通用寄存器数"，其余只供谱里**显式**编码（`mov r16d, eax` 这类写法仍然成立）。
    #[serde(default)]
    pub alloc_count: Option<u16>,
    /// **别名表**：`别名 = 组内下标`（人体工学：别名不必与主名等长对齐，也不再靠下标猜；
    /// 一个寄存器可以有多个别名——riscv `x8` 既是 `s0` 也是 `fp`）。
    ///
    /// 用途单一：**汇编解析认别名**（`Reg::from_str`），**渲染仍用主名**
    /// （反汇编输出 `x10`，不是 `a0`）。别名与主名一样受
    /// `[meta].case_insensitive_regs` 影响。
    #[serde(default)]
    pub aliases: Option<BTreeMap<String, u32>>,
}

// ─────────────────────── [conventions.*] ───────────────────────

/// ISA 约定。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Conventions {
    /// 命名位域（SLEIGH 风格），form/指令引用。
    #[serde(skip)]
    pub bitfields: BTreeMap<String, Bitfield>,
    /// ModRM 结构约定（x86 家族）。
    #[serde(default)]
    pub modrm: Option<ModrmConvention>,
    /// 条件码表：**键 = 本 ISA 汇编/反汇编可见的条件名**（`e`/`z`/`b`/…），
    /// 每条给出编码与它实现的 IR 条件（见 [`CondEntry`]）。
    ///
    /// 三种用途共用这一张表（不需要第二处声明）：
    ///
    /// 1. 汇编：`cond` 槽解析这些名字；
    /// 2. 反汇编：编码 → 该编码**字母序最小**的名字（渲染用）；
    /// 3. lowering：`{cc}` 占位符 = 当前 IR 条件 → 本 ISA 编码，按 `ir` 字段查表。
    ///
    /// 缺省（未声明）= 该 ISA 不能用 `cond` 槽、也不能在 lowering 里用 `{cc}`
    /// （**不再回退 x86 的 16 项表**；真的用到就报错）。
    /// v21 W3b：由 [enum.<表名>]（带 ir 的那张）降级而来。
    #[serde(skip)]
    pub cond: Option<BTreeMap<String, CondEntry>>,
    /// **命名位集合表**（`kind = "bits"` 的槽用）：表名 → （名字 → 位）。
    ///
    /// 源文本里一个操作数由**若干名字拼接**而成（RISC-V `fence` 的 `iorw` = i|o|r|w），
    /// 编码取各位的**按位或**；解码按名字的**字典序**把位复现成名字串（确定性渲染，
    /// 与 `cond` 的"同码取字母序最小名"同一口径）。
    ///
    /// 表是**数据**：DSL 不认识任何具体名字（i/o/r/w 只是某份谱里的一行）。
    /// v21 W3b：由 [enum.<表名>] kind = "bits" 降级而来。
    #[serde(skip)]
    pub bitsets: Option<BTreeMap<String, BTreeMap<String, u64>>>,
    /// **命名立即数表**（`kind = "imm"` + `names` 的槽用）：表名 → （名字 → 值）。
    ///
    /// 与 [`Self::bitsets`] 的分工：位集合是"**若干名字的拼接**、编码取按位或"（`iorw`），
    /// 本表是"**一个名字 = 一个值**"（RISC-V 的 CSR 名 `mstatus` = 0x300、浮点舍入模式
    /// `rtz` = 1）。源文本写表里的名字或普通字面量都行；渲染时值在表里就写名字
    /// （**同值多名取字典序最小者**，与 `cond` 的口径一致），保证 `disassemble → assemble`
    /// 闭合。
    ///
    /// 表是**数据**：DSL 不认识任何具体名字（`mstatus`/`rtz` 只是某份谱里的一行）。
    /// v21 W3b：由 [enum.<表名>]（值表）降级而来。
    #[serde(skip)]
    pub imm_names: Option<BTreeMap<String, BTreeMap<String, i64>>>,
    /// 变长解码前缀扫描表：条目 = 单字节或范围 + 效果集
    /// （"opsize16"/"lock"/"repe"/"repne"/"addr16"/"rex"）。缺省 = x86 扫描集。
    #[serde(default)]
    pub prefix_scan: Option<Vec<PrefixScanEntry>>,
    /// 内存操作数文本模板（v16；v20 V10 起为**列表**）：
    /// `{base}`/`{index}`/`{scale}`/`{disp}`/`{size}` 占位符 + 字面标点。
    /// 第 0 条 = 反汇编渲染形态，其余是解析专用备选（按序尝试）。缺省 =
    /// 单条 `"[{base}+{index}*{scale}+{disp}]"`（x86 现行为）。
    #[serde(default)]
    pub mem: Option<MemTemplate>,
    /// **立即数修饰函数**（v20 V10；v21 W7 起 TOML 面是 `[asm.immfn.<名>]`）：谱自己声明的
    /// 表达式修饰，例 `%hi(x)`、`:lower16:x`、`hi(x)`。DSL 不认识任何具体修饰名——文本形态与
    /// 值语义全在这张表里（见 [`ImmFnDef`]）。缺省 = 没有任何修饰。
    ///
    /// **内部载体**：只由 [`AsmSection`] 降级时写入（表头 → `name`），旧键
    /// `[asm.immfn.<名>]` 已被拒。
    #[serde(default, skip)]
    pub imm_fn: Option<Vec<ImmFnDef>>,
}

/// 立即数**修饰函数**：汇编期表达式里的一种"包裹写法"
/// （`[asm.immfn.<名>]`）。
///
/// 一个修饰 = 两行数据（v21 W7 起 `text` 可为**多拼写** `texts` 列表）：
///
/// ```toml
/// [asm.immfn.<名>]
/// name = "hi"                  # 名字（诊断/文档用；不参与文本匹配）
/// text = "%hi({0})"            # 源文本形态：`{0}` 处是内层表达式
/// expr = "({0} + 0x800) >> 12" # 值语义：`{0}` 处是内层表达式的**值**
///
/// [asm.immfn.<名>]
/// name = "abs_g0"
/// texts = ["#:abs_g0:{0}", ":abs_g0:{0}"]  # 同一语义的多种写法（如带/不带 `#`）
/// expr = "{0}"
/// ```
///
/// `text` 与 `texts` **只能给一个**；`texts` 的非空列表 = 多条**等价**写法
/// （共同一个 `expr`、共同一个名字 ⇒ 值语义与诊断名唯一）。
///
/// 刻意**不带任何 ISA 知识**：GAS/RISC-V 的 `%hi`/`%lo`、GAS/ARM 的 `:lower16:`、
/// MIPS 的 `hi(x)` 都只是各自谱里的两行；`text` 允许前缀/后缀/两侧都有字面，
/// `expr` 用**既有表达式语言**求值（可含任意算术，也可再用别的修饰）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImmFnDef {
    /// 名字（唯一的诊断名；不参与文本匹配）。
    pub name: String,
    /// 源文本形态：`{0}` = 内层表达式的位置（其余是照原样匹配的字面 token）。
    #[serde(default)]
    pub text: Option<String>,
    /// **多拼写**（v21 W7）：同一语义的若干等价写法（与 `text` 互斥）。
    #[serde(default)]
    pub texts: Option<Vec<String>>,
    /// 值语义：`{0}` = 内层表达式的值，按既有表达式语言求值。
    pub expr: String,
}

impl ImmFnDef {
    /// 全部**等价写法**（`texts` 优先；都没有 ⇒ 空表，由校验报错）。
    pub fn all_texts(&self) -> Vec<&str> {
        match (&self.texts, &self.text) {
            (Some(v), _) => v.iter().map(|s| s.as_str()).collect(),
            (None, Some(t)) => vec![t.as_str()],
            (None, None) => Vec::new(),
        }
    }
}

/// 内存操作数文本模板（v16/S9；v20 V10 起为**列表**）：组件占位符序列，同时派生
/// 汇编解析器与反汇编渲染器（见 `codegen::mem` 模块文档）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemTemplate {
    /// 模板列表。**第 0 条用于反汇编渲染**（渲染必须唯一）；解析按列表序逐条尝试，
    /// 第一条整条走通的赢。真实汇编里同一操作数的几种合法写法（`[base+disp]` 与
    /// `disp[base]`）各写一条，不必塞进同一条模板。
    pub templates: Vec<String>,
    /// `{size}` 组件接受的关键字（如 `"qword ptr"`），大小写按 `[meta].mnemonic_case`。
    /// 解析时吃掉一个（缺席不算错）；**值不进 `MemRef`**——操作数宽度由槽/`opsize`
    /// 决定，尺寸前缀只是给人读的冗余提示，渲染时输出空串。
    ///
    /// **只由 `[operand.<mem>].size_words` 写入**（v21 W7）：TOML 里不再接受
    /// `[conventions.mem].size_keywords` 这个旧键——`operand_decl` 降级时填进来。
    #[serde(default, skip)]
    pub size_keywords: Vec<String>,
}

/// IR 整数条件的规范名（与 `forge_ir::INTCC_NAMES` / `IntCC::mnemonic()` 一一对应）。
///
/// 这是**宿主契约**、不是 ISA 数据：`[enum.cond]` 的 `ir` 字段用它作键空间。
/// forge-dsl 是 proc-macro crate（不依赖 forge-ir），故在此复述一份；两边的
/// 一致性由 x86 编译期校验 + 三架构 JIT 矩阵的比较用例端到端守着（若名字漂移，
/// 该 ISA 的 `{cc}` 会退化成 0 = 溢出条件，矩阵立刻红）。
pub const IR_INT_COND_NAMES: [&str; 10] = [
    "eq", "ne", "slt", "sle", "sgt", "sge", "ult", "ule", "ugt", "uge",
];

/// IR 的 16 个浮点比较谓词助记符（与 `FloatCC::mnemonic()` 同名；v21 W6+ 丙）。
///
/// 整数条件与浮点谓词是**两类固定的表**（不是任意命名）：条件槽的**银行**由它用的
/// 表决定——整数表 ⇒ 生成物字段类型 `IntCC`，浮点表 ⇒ `FloatCC`。
/// `ugt`/`uge`/`ult`/`ule` 两个枚举同名 ⇒ **不参与**银行判定（只按各自独有的名字判）。
pub const IR_FLOAT_COND_NAMES: [&str; 16] = [
    "ord", "uno", "oeq", "one", "olt", "ole", "ogt", "oge", "false", "true", "ueq", "ugt", "uge",
    "ult", "ule", "une",
];

/// **标志位条件**的规范助记符表（v21 W6+ 甲 ✗）——**这是 DSL 自己的词汇，不在 IR 里** ✗。
///
/// 为什么不属于 IR ✗：`IntCC`/`FloatCC` 是**值的比较谓词**（`a < b` 这类 ✗），而
/// 溢出/进位/符号/奇偶是**算术把标志位写成了什么** ✗ —— 两者语义差得远 ✗，而且 **IR 层
/// 根本用不到标志条件** ✗（它不产生"读 OF"这类操作 ✗）。所以标志条件由 **DSL 生成** ✗：
/// 谱里的标志位表用 `ir = "…"` 指到这里的名字 ✗，生成物里得到一个**本 ISA 自己的**
/// `FlagCC` 枚举（`forge_ir::FlagCC` **不存在** ✗）。
///
/// 变体名 = 助记符 = 谱里 `ir` 写的东西 ✗；`al`/`nv`（恒真/恒假 ✗）是条件码空间里的
/// **退化成员** ✗ —— A64 的 16 个条件各占一个码 ✗，所以也要能表达 ✗。
pub const FLAG_COND_NAMES: [&str; 10] = ["o", "no", "c", "nc", "s", "ns", "p", "np", "al", "nv"];

/// 条件码表的**银行**（v21 W6+）——固定三类，不用字符串键。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CondBank {
    /// 整数条件（`eq`/`slt`/…）⇒ 生成物字段类型 `IntCC`。
    #[default]
    Int,
    /// 浮点谓词（`oeq`/`uno`/…）⇒ 生成物字段类型 `FloatCC`。
    Float,
    /// **标志位条件**（`o`/`no`/`c`/`nc`/`s`/`ns`/`p`/`np`；v21 W6+ 甲）⇒ 字段类型 `FlagCC`。
    Flag,
}

impl CondBank {
    /// 诊断里用的名字（= TOML 键里写的值）。
    pub fn label(self) -> &'static str {
        match self {
            CondBank::Int => "int",
            CondBank::Float => "float",
            CondBank::Flag => "flag",
        }
    }

    /// **按表内容判定银行**：只看三个枚举**各自独有**的 IR 助记符
    ///（`ugt`/`uge`/`ult`/`ule` 在整数与浮点两边同名 ⇒ 不参与判定；标志位的 8 个名字
    /// 与另外两个枚举**都不重名** ⇒ 单独出现即定案）。
    pub fn detect(table: &BTreeMap<String, CondEntry>, name: &str) -> Result<Self, String> {
        let has = |ir: &str| {
            table
                .iter()
                .any(|(k, e)| e.ir_condition(k.as_str()) == Some(ir))
        };
        let int_only = IR_INT_COND_NAMES
            .iter()
            .any(|n| !IR_FLOAT_COND_NAMES.contains(n) && !FLAG_COND_NAMES.contains(n) && has(n));
        let fpr_only = IR_FLOAT_COND_NAMES
            .iter()
            .any(|n| !IR_INT_COND_NAMES.contains(n) && !FLAG_COND_NAMES.contains(n) && has(n));
        let flag_only = FLAG_COND_NAMES.iter().any(|n| has(n));
        let kinds = [int_only, fpr_only, flag_only]
            .iter()
            .filter(|x| **x)
            .count();
        match kinds {
            0 => {
                // 没有**定论**（空表、只有纯别名、或只出现两个枚举共有的助记符）⇒ 按约定名当
                // **整数**表：`[enum.cond]` 就是整数条件的约定名，而浮点/标志位表必然带独有名。
                Ok(CondBank::Int)
            }
            1 if int_only => Ok(CondBank::Int),
            1 if fpr_only => Ok(CondBank::Float),
            1 => Ok(CondBank::Flag),
            _ => Err(format!(
                "`[enum.{name}]` 同时含多类条件（整数 / 浮点谓词 / 标志位）——一张表只能一个银行，\
                 请拆开（如 `[enum.cond]` + `[enum.fcond]` + `[enum.flagcond]`）"
            )),
        }
    }
}

/// **三张条件码表**（v21 W6+）：每类最多一张，按银行取用。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CondTables {
    /// 整数条件表（约定名 `[enum.cond]`）。
    pub int: Option<BTreeMap<String, CondEntry>>,
    /// 浮点谓词表（如 `[enum.fcond]`）。
    pub float: Option<BTreeMap<String, CondEntry>>,
    /// **标志位条件表**（如 `[enum.flagcond]`；v21 W6+ 甲）。
    pub flag: Option<BTreeMap<String, CondEntry>>,
}

impl CondTables {
    /// 取某银行那张表。
    pub fn get(&self, bank: CondBank) -> Option<&BTreeMap<String, CondEntry>> {
        match bank {
            CondBank::Int => self.int.as_ref(),
            CondBank::Float => self.float.as_ref(),
            CondBank::Flag => self.flag.as_ref(),
        }
    }

    /// 放进某银行（返回**旧的**那张，非空 = 同类重复 ⇒ 调用方报错）。
    pub fn set(
        &mut self,
        bank: CondBank,
        t: BTreeMap<String, CondEntry>,
    ) -> Option<BTreeMap<String, CondEntry>> {
        match bank {
            CondBank::Int => self.int.replace(t),
            CondBank::Float => self.float.replace(t),
            CondBank::Flag => self.flag.replace(t),
        }
    }
}

/// 条件码表的一条：本 ISA 的条件名 → 编码（+ 它实现哪个 IR 条件）。
///
/// 允许两种写法（同一张表，值的长短写法）：
///
/// ```toml
/// [enum.cond]
/// eq  = 4                              # 简写 = { code = 4 }；`ir` 取键名
/// e   = { code = 4, ir = "eq" }        # 全写：汇编名 `e` 实现 IR 条件 `eq`
/// z   = { code = 4 }                   # 纯汇编别名（不映射 IR 条件）
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CondEntry {
    /// 本 ISA 的编码（进 `cond` 槽 / opcode 低 4 位）——**0..=15**（4 位字段）。
    pub code: u64,
    /// 该名对应的 IR 整数条件（[`IR_INT_COND_NAMES`] 之一）。
    ///
    /// 缺省 = 键名本身（键名恰是 IR 条件名时，如 `eq = 4`）；`ir = ""` 显式声明
    /// "纯汇编别名，不映射 IR 条件"。
    #[serde(default)]
    pub ir: Option<String>,
}

impl CondEntry {
    /// 该条目映射的 IR 条件名：显式 `ir`，或键名恰为规范名时的键名；纯别名 → `None`。
    pub fn ir_condition<'a>(&'a self, key: &'a str) -> Option<&'a str> {
        match self.ir.as_deref() {
            Some("") => None,
            Some(x) => Some(x),
            None if IR_INT_COND_NAMES.contains(&key) => Some(key),
            None => None,
        }
    }
}

/// `[enum.cond]` 的值：整数简写或 [`CondEntry`]（`untagged`）。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum CondEntryOrCode {
    Code(u64),
    Entry(CondEntry),
}

impl From<CondEntryOrCode> for CondEntry {
    fn from(v: CondEntryOrCode) -> Self {
        match v {
            CondEntryOrCode::Code(code) => CondEntry { code, ir: None },
            CondEntryOrCode::Entry(e) => e,
        }
    }
}

impl IsaModel {
    /// `[enum.cond]` 的"IR 条件 → 本 ISA 编码"有序表（按 [`IR_INT_COND_NAMES`]
    /// 的规范顺序，只含已映射的条件）。
    ///
    /// lowering 的 `{cc}` 占位符按这个顺序发 match 臂；校验器用"是否覆盖全部 10 个"
    /// 决定一个用到 `{cc}` 的 ISA 是否可以编译。
    /// 某银行的「IR 条件 → 机器码」有序表（按 IR 条件名序；纯别名不出现）。
    ///
    /// 短形式（`eq = 4`）的 `ir` 缺省为**键名本身** ⇒ 用 [`CondEntry::ir_condition`] 判。
    pub fn cond_ir_codes_of(&self, bank: CondBank) -> Vec<(&'static str, u64)> {
        let Some(table) = self.cond_tables.get(bank) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for ir in IR_INT_COND_NAMES
            .iter()
            .chain(IR_FLOAT_COND_NAMES.iter())
            .chain(FLAG_COND_NAMES.iter())
        {
            if let Some((_, e)) = table
                .iter()
                .find(|(k, e)| e.ir_condition(k.as_str()) == Some(*ir))
            {
                out.push((*ir, e.code));
            }
        }
        out
    }

    /// **整数**条件表的「IR 条件 → 机器码」（=`cond_ir_codes_of(CondBank::Int)`）。
    ///
    /// lower 的 `{cc}` 占位符按这个顺序发 match 臂；校验器用"是否覆盖全部 10 个"
    /// 决定一个用到 `{cc}` 的 ISA 是否可以编译。
    pub fn cond_ir_codes(&self) -> Vec<(&'static str, u64)> {
        self.cond_ir_codes_of(CondBank::Int)
    }
}

/// `[conventions.prefix_scan].effects` 的**效果**（谱里写成字符串，模型里是枚举）。
///
/// 为什么是枚举而不是 `Vec<String>`：效果是**闭集**，而"效果名"在生成器、校验器、
/// 模型查询里各比一次字符串——三处硬编码的名字集一旦不同步就是静默漏派发。枚举把
/// 取值域钉在类型上，穷尽匹配由编译器兜底。
///
/// **带值变体**表示"同一个效果、参数不同"的那一族（不是两个效果）：
/// `addr32`/`addr16` 都是"地址尺寸覆盖"，只有位宽不同 ⇒ [`PrefixEffect::AddrSize`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefixEffect {
    /// 操作数尺寸前缀（x86 `0x66`）：`__opsize` 置 16 位。
    Opsize16,
    /// LOCK（x86 `0xF0`）。
    Lock,
    /// REP / REPE（x86 `0xF3`）。
    Repe,
    /// REPNE（x86 `0xF2`）。
    Repne,
    /// 地址尺寸覆盖（x86 `0x67`）：地址改按该**位宽**解（32 或 16）。
    /// 值 = 位宽（与谱里的名字 `addr32`/`addr16` 同一口径；模型内部用**字节**，
    /// 两者在 [`IsaModel::addr_size_override`] 一处换算）。
    AddrSize(u16),
    /// REX（`0x40..0x4F`）：3 位扩展 + W，另加 `__opsize = 8`。
    Rex,
    /// APX 的 REX2（`0xD5` + 1 字节 payload）：**吃两个字节**，5 位寄存器字段
    /// （R4/X4/B4）+ `M0` 映射位（取代 `0F` 字节）。
    Rex2,
}

impl PrefixEffect {
    /// 谱里能写的全部**定值**效果名（带值变体另按 `addr<位宽>` 拼）。
    /// 这是诊断与文档的**唯一**来源。
    pub const NAMES: [&'static str; 8] = [
        "opsize16", "lock", "repe", "repne", "addr32", "addr16", "rex", "rex2",
    ];

    /// 谱里的写法（`AddrSize(n)` ⇒ `addr<n>`，与解析同一套拼法）。
    pub fn name(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Opsize16 => "opsize16".into(),
            Self::Lock => "lock".into(),
            Self::Repe => "repe".into(),
            Self::Repne => "repne".into(),
            Self::AddrSize(bits) => format!("addr{bits}").into(),
            Self::Rex => "rex".into(),
            Self::Rex2 => "rex2".into(),
        }
    }

    /// 这条效果**多吃几个字节**（除前缀字节本身）：只有 REX2 吃 1 个（它的 payload）。
    pub fn extra_bytes(self) -> usize {
        usize::from(self == Self::Rex2)
    }
}

impl TryFrom<&str> for PrefixEffect {
    type Error = String;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        // `addr<位宽>` 是**一支**效果（不是枚举里再加变体）：解析按"前缀 + 位宽"，
        // 位宽必须是 8 的整数倍（下面 `addr_size_override` 要把位换算成字节）；
        // 位宽有没有对应的寄存器组，由模型那边查组时 fail-closed。
        if let Some(digits) = s.strip_prefix("addr")
            && let Ok(bits) = digits.parse::<u16>()
        {
            if bits == 0 || bits % 8 != 0 {
                return Err(format!(
                    "invalid effect '{s}': 地址尺寸覆盖的位宽要是 8 的正整数倍"
                ));
            }
            return Ok(Self::AddrSize(bits));
        }
        match s {
            "opsize16" => Ok(Self::Opsize16),
            "lock" => Ok(Self::Lock),
            "repe" => Ok(Self::Repe),
            "repne" => Ok(Self::Repne),
            "rex" => Ok(Self::Rex),
            "rex2" => Ok(Self::Rex2),
            other => Err(format!(
                "unknown effect '{other}'（可选：{}）",
                Self::NAMES.join("/")
            )),
        }
    }
}

impl<'de> Deserialize<'de> for PrefixEffect {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::try_from(s.as_str()).map_err(serde::de::Error::custom)
    }
}

impl Serialize for PrefixEffect {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.name())
    }
}

/// 前缀扫描条目：`byte`（单字节）与 `range`（如 "0x40..0x4F"）二选一。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrefixScanEntry {
    #[serde(default)]
    pub byte: Option<u64>,
    /// "0x40..0x4F" / "0x40..=0x4F"（闭区间）。
    #[serde(default)]
    pub range: Option<String>,
    /// 效果（见 [`PrefixEffect`]）。
    pub effects: Vec<PrefixEffect>,
}

/// 缺省前缀扫描集（`[conventions.prefix_scan]` 未声明时使用；x86 风格前缀链）。
///
/// **不含地址尺寸覆盖**（0x67）：那个效果要落到具体的 GPR 组（`addr32`），是**谱自己
/// 声明的数据**——由缺省表隐式强加会让别的 prefix_scan 谱去找一个它没有的寄存器组。
/// 没声明的谱遇到 0x67 会在该字节解码失败（fail-closed，不静默当 64 位地址）。
/// 命名位域：定宽 ISA 的编码单元。
///
/// 二选一（校验强制）：
/// - 单一位段：`{ offset, width }`；
/// - 散布位段：`{ pieces = [ { offset, width, shift }, ... ] }` —— 立即数分段
///   放置（S/U/B/J 型）。编码：`word |= ((value >> shift) & mask) << offset`；
///   解码：`value |= ((word >> offset) & mask) << shift`（可逆）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bitfield {
    #[serde(default)]
    pub offset: Option<u32>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub pieces: Option<Vec<BitfieldPiece>>,
}

/// 散布位段的一块：`value >> shift` 取 `width` 位，放置于 `offset`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BitfieldPiece {
    pub offset: u32,
    pub width: u32,
    /// 放置前的右移（缺省 0）。
    #[serde(default)]
    pub shift: u32,
}

/// ModRM 约定（表存在即启用）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModrmConvention {
    /// 持有 ModRM.reg（3 位）的位域名（定宽 ISA）。
    #[serde(default)]
    pub reg_field: Option<String>,
    /// 持有 ModRM.rm（3 位，+REX.X 扩展第 4 位）的位域名（定宽 ISA）。
    #[serde(default)]
    pub rm_field: Option<String>,
    /// 必须强制带位移的 base 寄存器号（mod=00+rm=101 是 RIP-relative，
    /// 无法表达 [base]；x86 = [5, 13]）。
    #[serde(default)]
    pub force_disp_base: Vec<u8>,
}

// ──────────────────── [operand.<名字>]（v21 W3） ────────────────────

/// v21 W3：**值类别**（取代 `float = true` 这类一次性布尔开关）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueKind {
    /// 整数值（缺省）。
    Int,
    /// IEEE-754 位模式存储的浮点立即数。
    Float,
    /// 任意位模式（不解释符号）。
    Bits,
}

/// v21 W3：**字面量读法**（取代 `wrap = true`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiteralKind {
    /// 按 W 位**位模式**读：有符号槽也收无符号写法、反之亦然。
    Bits,
    /// 按槽的 `signed` 读（缺省）。
    Signed,
}

/// v21 W3：**符号引用**声明（合并原 `symbols` / `require_symbol` / `imm_fns`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SymbolDecl {
    /// 允许符号引用（原 `symbols`）。
    #[serde(default)]
    pub allow: Option<bool>,
    /// **必须**是符号引用（原 `require_symbol`）。
    #[serde(default)]
    pub require: Option<bool>,
    /// 只接受这些立即数修饰（原 `imm_fns`；空 = 全部）。
    #[serde(default)]
    pub modifiers: Option<Vec<String>>,
}

/// v21 W3b：**命名取值表的类别**。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EnumKind {
    /// 一个名字 = 一个值（原 `[conventions.imm_names.*]`；带 `ir` 的那张是条件码表）。
    Value,
    /// 若干名字的**拼接**，编码取按位或（原 `[conventions.bitsets.*]`）。
    Bits,
}

/// v21 W3b：命名取值表的一条。两种写法：`z = 4` 与 `e = { code = 4, ir = "eq" }`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EnumEntry {
    /// 简写：直接给值。
    Value(i64),
    /// 完整：值 + 可选 IR 条件（`ir` = 该名实现的 IR 整数条件，仅比较类需要）。
    Table {
        #[serde(default)]
        code: Option<i64>,
        #[serde(default)]
        ir: Option<String>,
    },
}

/// v21 W3b：**`[enum.<表名>]` 声明**——统一原三张表（`cond` / `bitsets` / `imm_names`）。
///
/// 判定规则（见 `enum_decl::lower_enum_layer`）：`kind = "bits"` ⇒ 位集合表；条目里出现
/// `ir` ⇒ 条件码表（**全局只能有一张**）；否则 ⇒ 命名立即数表。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct EnumDecl {
    #[serde(default)]
    pub kind: Option<EnumKind>,
    /// 名字 → 条目（`deny_unknown_fields` 与 `flatten` 不能共存，故此处从宽）。
    #[serde(flatten)]
    pub entries: BTreeMap<String, EnumEntry>,
}

/// 槽的寄存器组：**一个组名或一组组名**共用 `class` 键（v21 W4 / D4 #16）。
///
/// ```toml
/// class = "gpr64"                     # 单一形态
/// class = ["gpr16", "gpr32", "gpr64"] # 联合形态（多宽度/多类型）
/// ```
///
/// `classes` 键**已删除**（写了会被 `deny_unknown_fields` 拒）——同一个事实两个键名，
/// 读者要先知道哪个优先；现在只有一个键、两种写法。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ClassField {
    One(RegClass),
    Many(Vec<RegClass>),
}

impl ClassField {
    /// 归一成集合：单一形态 = 单元素列表。
    pub fn to_vec(&self) -> Vec<RegClass> {
        match self {
            ClassField::One(c) => vec![*c],
            ClassField::Many(v) => v.clone(),
        }
    }
}

/// v28 M1：**占位符定义**（`[placeholder.<名字>]`）。
///
/// `expr` 是受限表达式（见 `codegen/placeholder.rs` 模块头）；表头名即模板里
/// `{名字}` 的 token。旧 66 个名字由内置数据文件提供，谱内定义不得覆盖原语名。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaceholderDecl {
    pub expr: String,
}

/// v21 W3：**操作数声明**（`[operand.<名字>]`）。
///
/// 键名即槽名；8 个一次性开关收敛成 5 个正交键 `bits`/`signed`/`range`/`unit`/`value`，
/// 外加语义子表 `enum`/`suffix`/`symbol`/`text`。由
/// [`crate::dsl::operand_decl::lower_operand_layer`] 降级成内部的 [`OperandSlot`]。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperandDecl {
    pub kind: OperandKind,
    /// **cond 槽用哪张条件表**（v21 W6+ 丙；`kind = "cond"` 才有意义）：
    /// `int`（缺省）⇒ 整数条件表，`float` ⇒ 浮点谓词表。字段类型随之定。
    #[serde(default)]
    pub cond_bank: Option<CondBank>,
    /// 值宽度（位）——原 `width`。
    #[serde(default)]
    pub bits: Option<u32>,
    #[serde(default)]
    pub signed: Option<bool>,
    /// 值域 `[lo, hi]`——原 `min` + `max` 合一。
    #[serde(default)]
    pub range: Option<(i64, i64)>,
    /// 源值单位（原 `unit`）。
    #[serde(default)]
    pub unit: Option<u32>,
    /// 值类别（原 `float`）。
    #[serde(default)]
    pub value: Option<ValueKind>,
    /// 字面量读法（原 `wrap`）。
    #[serde(default)]
    pub literal: Option<LiteralKind>,
    /// 命名取值表名——原 `table`（bits）/ `names`（imm）。见 `[enum.*]`（W3b）。
    #[serde(default, rename = "enum")]
    pub enum_table: Option<String>,
    /// 排列后缀 → 代码值（原 `arrangement`）。
    #[serde(default)]
    pub suffix: Option<BTreeMap<String, i64>>,
    /// 符号引用声明（原 `symbols` / `require_symbol` / `imm_fns`）。
    #[serde(default)]
    pub symbol: Option<SymbolDecl>,
    /// **8 位寄存器编码**（原 `byte_reg = true`）：索引 4-7 必须强制 REX。
    ///
    /// 设计文档原打算把它挂到 `[reg.*].rex_required`，但 x86 `setcc` 实证推翻：
    /// 它的 rm 用 64 位名字（`class = "gpr64"`）却按 8 位寄存器编码 ⇒ 这是**槽**的事实。
    #[serde(default)]
    pub byte: Option<bool>,
    /// 31 号寄存器 = ZR（原 `zr31 = true`）。
    #[serde(default)]
    pub zero: Option<bool>,
    /// 31 号寄存器 = SP（`zero` 的反面；原 `zr31 = false`）。
    #[serde(default)]
    pub sp: Option<bool>,
    /// 内存文本形态（原 `[conventions.mem].templates`）：第 0 条 = 渲染形态。
    #[serde(default)]
    pub text: Option<Vec<String>>,
    /// 内存尺寸关键字（原 `[conventions.mem].size_keywords`）。
    #[serde(default)]
    pub size_words: Option<Vec<String>>,
    /// 多字段落点方案（`"slice"`）+ `fields` 声明序 = 取值序。
    #[serde(default)]
    pub encode: Option<SlotEncode>,
    #[serde(default)]
    pub fields: Option<Vec<String>>,
    #[serde(default)]
    pub roles: Option<OperandRole>,
    /// reg：所属寄存器组——**一个组名或一组组名**（v21 W4/D4 #16）。
    #[serde(default)]
    pub class: Option<ClassField>,
}

// ──────────────────── 内部降级后的槽 ────────────────────

/// 操作数槽：指令操作数的抽象类别（v21 W3 起由 `[operand.<名字>]` 降级而来，
/// 用户面不再有 `[operand.<名字>]`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperandSlot {
    pub name: String,
    pub kind: OperandKind,
    /// 该 cond 槽的**银行**（v21 W6+ 丙）：由 `[operand.<名>].cond_bank` 归一而来。
    #[serde(skip)]
    pub cond_bank: CondBank,
    /// reg：可接纳的寄存器组集合（多宽度/多类型）。声明面只有一个 `class` 键
    /// （`class = "gpr64"` 或 `class = ["gpr16","gpr32"]`），归一后都落在这里。
    /// 空 = 任意寄存器类（不推荐，会吞掉更具体的重载形式）。
    #[serde(default)]
    pub classes: Option<Vec<RegClass>>,
    /// reg：**恰好一个**寄存器组时的快捷字段（内部规范化产物，与 `classes` 同源）。
    ///
    /// 老代码读 `slot.class` 的地方不少（"这个槽是不是固定 GPR 类"），保留它是为了
    /// 不改那些语义——但**声明面没有第二个键**：`class = [...]` 与 `class = "…"` 都写
    /// 在 `class` 上（v21 W4/D4 #16）。
    #[serde(default)]
    pub class: Option<RegClass>,
    /// reg：**该槽把 31 号视为 ZR 而不是 SP**（A64 shifted-register 形态的专属语义）。
    ///
    /// 两侧一起变 ✓（**只改匹配会让解码把 `xzr` 渲染回 `sp`，镜像同一个 bug**）：
    /// 匹配侧拒收 `SP`/`WSP` 两种拼写（`XZR`/`WZR` 照收），渲染侧把 31 号出成 `XZR`/`WZR`。
    /// 依据：`add w1, wsp, w3` 上游走 extended 形态（`bit21 = 1` + `option = uxtw`），
    /// 而 shifted 形态里 SP 非法 ⇒ 谱必须能把这类槽钉成 ZR 视图。
    #[serde(default)]
    pub zr31: Option<bool>,
    /// reg：8 位寄存器操作数（spl/bpl/sil/dil 无 REX 时编码为 ah/ch/dh/bh，
    /// 索引 4-7 必须强制 REX 前缀）。
    #[serde(default)]
    pub byte_reg: Option<bool>,
    /// imm：值宽度（位）。
    #[serde(default)]
    pub width: Option<u32>,
    /// imm：有符号（缺省 false）。
    #[serde(default)]
    pub signed: Option<bool>,
    /// imm：允许浮点立即数（IEEE-754 位模式存储）。
    #[serde(default)]
    pub float: Option<bool>,
    /// imm：最小值约束（缺省 = 按 width/signed 推导）。
    #[serde(default)]
    pub min: Option<i64>,
    /// imm：最大值约束（缺省 = 按 width/signed 推导）。
    #[serde(default)]
    pub max: Option<i64>,
    /// imm：**字面量按 W 位位模式读**（缺省 false）。
    ///
    /// 打开后汇编器额外接受"另一种读数"里的字面量（有符号槽收无符号写法、无符号槽
    /// 收负数写法），并**规范化到 `signed` 指定的那种读数**再进编码。解码、反汇编
    /// 渲染与生成期自测的边界检查仍用 [`Self::imm_range`] 的**规范**值域——所以
    /// `add rax, -12` 的文本与字节逐字节不变。
    ///
    /// x86 `imm32` 是 32 位位模式：`0x90909090` 与 `-1869574000` 是同一批字节，
    /// GAS/LLVM 两种写法都收——打开后 `add eax, 0x90909090` 才能汇编。
    /// 超出 W 位**仍然报错**（不静默截断/掩码）。
    #[serde(default)]
    pub wrap: Option<bool>,
    /// imm/label：**源值单位**（缺省 1；只对 `imm`/`label` 槽有意义）。
    ///
    /// 源文本与 `Inst` 字段里的值以**字节**计，而编码字段以 `unit` 字节为 1 个单位
    /// （编码值 = 源值 / unit）。分支偏移就是这么定义的：A64 的 `b #28` 是**字节**偏移，
    /// 字段 `imm26` 数的是 4 字节字（`28 / 4 = 7`），`cbz`（imm19）/`tbz`（imm14）同理；
    /// x86 的 `jmp rel32` 是字节单位（缺省 1）。这也正是本仓库定宽 ISA 的
    /// 的口径（`imm = offset >> 2`）——于是"汇编器里的数字写法"与"编译器打补丁"同单位。
    ///
    /// 连带语义（全部由本字段派生，谱里不写第二遍）：
    /// ① 值域按源单位给（[`Self::imm_range`] = 字段值域 × unit），越界报错；
    /// ② 源值不是 `unit` 的整数倍 ⇒ 汇编不匹配（不静默取整）；
    /// ③ 解码把字段值**乘回** unit ⇒ `Inst` 字段与 `disassemble` 渲染始终是源单位，
    ///    `disassemble → assemble` 照旧闭合；
    /// ④ 符号标签回填 `块下标 × unit`（= 该块的字节偏移；unit = 1 时就是块下标本身）。
    #[serde(default)]
    pub unit: Option<u32>,
    /// 该槽可承担的角色；**不写 = 不限制**（任何方向的操作数都能用这个槽）。
    ///
    /// **一个 [`OperandRole`] 就够，不需要集合**：`inout`（读改写）在语义上已经涵盖
    /// `in` 与 `out`，旧的 `["in", "out"]` / `["in", "out", "inout"]` 与 `"inout"` 是
    /// 同一件事的三种拼法（前两种都得靠"把 inout 也列出来"才能接受读改写操作数）。
    /// 判定口径：声明 `inout` 的槽接受 `in`/`out`/`inout` 三种操作数声明，声明 `in` 的
    /// 槽只接受 `in`，声明 `out` 的槽只接受 `out`。
    #[serde(default)]
    pub roles: Option<OperandRole>,
    /// imm/label：**值的多字段编码方案**（缺省 None = 单字段，落 `operand_fields` 那一个）。
    ///
    /// 声明它 + [`Self::fields`] 后，一个操作数的值会**摊到多个位域**上——这是"编码方案
    /// 由谱声明、实现由 DSL 提供"的那类能力（同 `kind = "cond"`/`wrap`/`unit`）：
    ///
    /// - [`SlotEncode::Slice`]：**位切片**——按 `fields` 的**声明序**把值从低位切起，
    ///   每段长度 = 该位域的宽度（`b40`(5 位) + `b5`(1 位) 正好吃完 6 位的位序号）。
    ///   解码反向拼回。A64 `tbz/tbnz` 的位序号（`b5` 在 bit31、`b40` 在 [4:0]）就是它。
    ///
    /// 单字段槽（绝大多数）不写这两个键，生成物与从前逐字相同。
    #[serde(default)]
    pub encode: Option<SlotEncode>,
    /// 多字段落点：目标位域名，**声明序 = 取值的顺序**（见 [`Self::encode`]）。
    /// 表单 `operand_fields` 里这一项仍写**首字段**（`fields[0]`，校验期一致）。
    #[serde(default)]
    pub fields: Option<Vec<String>>,
    /// imm/label：值可以是**符号引用**（`%hi(foo)` 这类；缺省 false）。
    ///
    /// 打开后：解析时未知 ident 被记成"符号引用 + 当前立即数修饰"，当 0 参与算术（`.equ`
    /// 常量仍然优先），整条命中后由两遍回填解析成"标签的块下标（或 `.` 的自引用）"并**过一遍
    /// 修饰**（`%hi(foo)` = `hi(foo 的块下标)`）。未打开的槽照旧"未知 ident 即不匹配"——能力是
    /// 声明的，不是隐含的。
    ///
    /// 只对 `imm`/`label` 槽有意义，且要求 `unit == 1`（否则"修饰作用于块下标还是字节偏移"
    /// 有歧义，校验期直接拒）。
    #[serde(default)]
    pub symbols: Option<bool>,
    /// **必须**是符号（或带修饰的）引用（`require_symbol`）：本槽**只**接受符号写法。
    ///
    /// 用途是**重定位修饰形态**（A64 的 `add x0, x0, #:lo12:sym`）：符号位置必须开在
    /// `unit == 1` 的槽上（见上一条），而"立即数槽"的候选特异性**按接受域**裁决——
    /// unit 更细的槽接受域更窄 ⇒ 它会**优先命中**，把数值写法也接走（`ldr x0, [x1, #8]`
    /// 会被编成字段 8 而不是 1，静默错编码）。打开本开关后该槽在"没记到符号"时**直接不匹配**，
    /// 数值写法自然落回数值槽。要求 `symbols = true`（校验期）。
    #[serde(default, rename = "require_symbol")]
    pub require_symbol: Option<bool>,
    /// **只接受这些立即数修饰**（`imm_fns` = `[asm.immfn.<名>].name` 的子集；空/省略 = 全部）。
    ///
    /// 为什么需要：修饰是**全局**的表（`[asm.immfn.<名>]`），但有些 ISA 里**修饰名决定字段值**——
    /// A64 的 `movz/movk/movn` 就是例子：`#:abs_g0:foo` 的 `hw = 0`、`#:abs_g1:foo` 的 `hw = 1`……
    /// 若不按槽过滤，`movz … #:abs_g2:foo` 会被 `hw = 0` 的变体接走、**静默写错 hw**。
    /// 要求 `symbols = true`（本键只是把该槽收窄到一部分修饰）。
    #[serde(default, rename = "imm_fns")]
    pub imm_fns: Option<Vec<String>>,
    /// **可选排列后缀**（NEON：`v0.16b` / `v1.8h`）——排列是**槽的参数**，不是指令的身份。
    ///
    /// 形状：`排列名 = 代码值`（**与既有的 `encode = "slice"` 机制对齐**，不引入第二张映射表）：
    ///
    /// ```toml
    /// [operand.<名字>]
    /// name = "v"
    /// kind = "reg"
    /// class = "fpr16"
    /// arrangement = { "8b" = 0, "16b" = 1, "4h" = 2, "8h" = 3, "2s" = 4, "4s" = 5, "2d" = 6 }
    /// encode = "slice"                 # 代码值按 fields 声明序从最低位切起
    /// fields = ["vq", "vsize"]         # 例：16b ⇒ vq=1, vsize=0（代码 1 = 0b001）
    /// ```
    ///
    /// **为什么这么设计**（2026-10-07 破坏性重设计）：此前把排列展开成"每族 × 每排列一条指令"
    /// （A64 NEON 约 100 条，彼此只差 `Q`/`size`）——既冗余，又**接不住语料主流写法**
    /// （`add v0.16b, v1.16b, v2.16b` 的助记符**不带**后缀）。改成槽参数后：**一条指令覆盖全排列**，
    /// 后缀真正进**编码依据**（不是被"吃掉"丢掉），且复用既有 `slice` 编解码，零新机制。
    ///
    /// 只对 `kind = "reg"` 有意义；键名必须是 `<数字><b|h|s|d>`；代码值必须**互不相同**
    /// 且能由 `fields` 的位宽装下（都在校验期钉死）。空/省略 = 本槽**不带**后缀（照旧行为）。
    #[serde(default)]
    pub arrangement: Option<std::collections::BTreeMap<String, i64>>,
    /// bits：本槽用的命名位集合表名（`[enum.<表名>]（`kind = \"bits\"`）`）。
    #[serde(default)]
    pub table: Option<String>,
    /// imm：本槽用的**命名立即数表**名（`[conventions.imm_names.<table>]`）。
    ///
    /// 打开后这一格既收表里的名字（`csrrs t1, mstatus, zero`）、也收普通字面量
    /// （`csrrs t2, 0xF11, zero`）；渲染时值在表里就写名字。只对 `kind = "imm"` 有意义。
    #[serde(default)]
    pub names: Option<String>,
    /// bits：**解析期从表里摊平出来的条目**（名字 → 位，按名字字典序）。
    /// 生成器与反汇编直接用这份，不再回头查表（见 [`IsaModel::resolve_bitset_tables`]）。
    #[serde(skip)]
    pub table_entries: Vec<(String, u64)>,
    /// imm：**解析期从命名立即数表里摊平出来的条目**（名字 → 值，按名字字典序）。
    /// 与 `table_entries` 同款：生成器与反汇编只读这份（见
    /// [`IsaModel::resolve_imm_name_tables`]）。
    #[serde(skip)]
    pub name_entries: Vec<(String, i64)>,
}

impl OperandSlot {
    /// 唯一寄存器组：恰好一个类时给出它，0 个或多个 → None
    /// （联合形态由 [`OperandSlot::classes`] 表达）。
    pub fn class(&self) -> Option<RegClass> {
        match &self.classes {
            Some(cs) if cs.len() == 1 => Some(cs[0]),
            _ => None,
        }
    }

    /// 规范化寄存器约束集：`classes`；只有 `class`（单类）时折成单元素；空 → None
    /// （任意寄存器类）。
    pub fn classes(&self) -> Option<Vec<RegClass>> {
        if let Some(cs) = &self.classes {
            return Some(cs.clone());
        }
        self.class.map(|c| vec![c])
    }

    /// 源值单位（缺省 1）。非 imm/label 槽恒为 1。
    pub fn unit(&self) -> i64 {
        match self.kind {
            OperandKind::Imm | OperandKind::Label => self.unit.unwrap_or(1) as i64,
            _ => 1,
        }
    }

    /// `unit` 是 2 的幂 ⇒ 编码值 = 源值 >> `unit_shift()`（校验期保证 2 的幂）。
    pub fn unit_shift(&self) -> u32 {
        self.unit().trailing_zeros()
    }

    /// 立即数/标签槽的值域：(min, max)，已按 `unit` 放大到**源单位**。
    pub fn imm_range(&self) -> Option<(i64, i64)> {
        if self.kind != OperandKind::Imm && self.kind != OperandKind::Label {
            return None;
        }
        let w = self.width.unwrap_or(64);
        let (lo, hi) = if self.signed.unwrap_or(false) && w < 64 {
            let half = 1i64 << (w - 1);
            (-half, half - 1)
        } else if w >= 64 {
            (i64::MIN, i64::MAX)
        } else {
            (0, (1i64 << w) - 1)
        };
        // 显式 `min`/`max` 与推导值域同一口径（都是**源单位**的约束）。
        let u = self.unit();
        Some((
            self.min
                .map(|v| v.saturating_mul(u))
                .unwrap_or_else(|| lo.saturating_mul(u)),
            self.max
                .map(|v| v.saturating_mul(u))
                .unwrap_or_else(|| hi.saturating_mul(u)),
        ))
    }

    /// 立即数槽的**接受**值域：`wrap` 打开时 = W 位位模式两种读数的并集。
    ///
    /// 用途分开：`imm_range()` 是**规范**值域（解码符号扩展、反汇编渲染、生成期
    /// 自测的 min/max 边界），本方法只放宽**汇编解析**能收下的字面量；规范化参数见
    /// [`Self::imm_wrap_modulus`]。未开 `wrap` ⇒ 与 `imm_range()` 相同。
    pub fn imm_accept_range(&self) -> Option<(i64, i64)> {
        let (lo, hi) = self.imm_range()?;
        if self.unit() != 1 {
            // `unit` 缩放与 `wrap`（x86 imm32 的位模式两读数）不是一回事，不叠加。
            return Some((lo, hi));
        }
        let Some(m) = self.imm_wrap_modulus() else {
            return Some((lo, hi));
        };
        Some((lo.min(-(m >> 1)), hi.max(m - 1)))
    }

    /// `wrap` 的回绕模 `2^W`（未开 `wrap`、或宽度 ≥ 64 ⇒ `None` = 不回绕）。
    ///
    /// 解析后按它规范化到 `signed` 的读数：`v > 规范上界 ⇒ v - 2^W`、
    /// `v < 规范下界 ⇒ v + 2^W`。
    pub fn imm_wrap_modulus(&self) -> Option<i64> {
        if !self.wrap.unwrap_or(false) {
            return None;
        }
        let w = self.width.unwrap_or(64);
        if w == 0 || w >= 64 {
            return None;
        }
        Some(1i64 << w)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OperandKind {
    Reg,
    Imm,
    Mem,
    Label,
    Cond,
    /// **命名位集合**：源文本 = `[enum.<表名>]（`kind = \"bits\"`）` 里若干名字的**拼接**
    /// （贪心最长匹配，整串吃干净才算命中），编码值 = 各位的按位或。
    /// 槽必须给 `table` 与 `width`。
    Bits,
}

/// 值的**多字段编码方案**（`[operand.<名字>].encode`）。
///
/// 一个操作数的值 → 多个位域（反向亦然）。方案由**谱按名字选择**，实现由 DSL 提供——
/// 与 `kind = "cond"`/`wrap`/`unit` 同类：能力是声明的，不是隐含的；没声明的谱生成物
/// 逐字不变。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotEncode {
    /// **位切片**：按 `fields` 的**声明序**从值的最低位切起，每段长度 = 该位域宽度；
    /// 解码把各段拼回。用于"一个数被拆到不相邻的两个位域"的编码（A64 `tbz`/`tbnz` 的
    /// 位序号 = `b40`[4:0] + `b5`[31]）。
    ///
    /// 前提：各字段宽度之和 == 槽的 `width`（校验期钉死，切完不剩也不缺）。
    Slice,
    /// **逻辑立即数**（"位掩码立即数"）：值必须是"一段连续 1 循环填充整个宽度"的位模式
    /// （A64/ARM32 的逻辑运算立即数就是这样定义的），编码成三分量
    /// `N`(1 位) / `immr`(6 位) / `imms`(6 位)——`fields` 按这个顺序给三个位域，
    /// 槽的 `width` = 元素/寄存器宽度（32 或 64）。
    ///
    /// 这是**非线性**映射（由值的位结构反算分量），故不做位切片；不可编码的值
    /// （全 0、全 1、非"连续 1 段"）在编码期报错。
    LogicalImm,
}

impl SlotEncode {
    /// 人类可读名称（诊断用）。
    pub fn name(self) -> &'static str {
        match self {
            SlotEncode::Slice => "slice",
            SlotEncode::LogicalImm => "logical_imm",
        }
    }

    /// 生成期自测的**代表值**：方案保证它一定可编码（`logical_imm` 的 0/全 1 不可编码，
    /// 取最低位单个 1 恒合法）。
    pub fn sample_value(self) -> i64 {
        match self {
            SlotEncode::Slice => 0,
            SlotEncode::LogicalImm => 1,
        }
    }

    /// 是否要生成"立即数边界"风味（lo/hi）：位切片是线性的，边界有意义；
    /// `logical_imm` 可编码集不是区间，按 lo/hi 采样只会取到不可编码的值。
    pub fn wants_boundary_flavors(self) -> bool {
        matches!(self, SlotEncode::Slice)
    }
}

impl OperandKind {
    /// 人类可读名称（错误消息用）。
    pub fn kind_name(self) -> &'static str {
        match self {
            OperandKind::Reg => "reg",
            OperandKind::Imm => "imm",
            OperandKind::Mem => "mem",
            OperandKind::Label => "label",
            OperandKind::Cond => "cond",
            OperandKind::Bits => "bits",
        }
    }
}

/// 操作数角色。
///
/// - `in`：只读源
/// - `out`：只写目标
/// - `inout`：读改写（同时是源与目标，如 x86 `ADD RM, R` 的 RM、`XCHG`）——
///   减少模板里同一操作数重复声明 in/out 的冗余。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OperandRole {
    In,
    Out,
    InOut,
}

// ──────────────────── [form.<名>] / 编码语义键 ────────────────────

/// 变长 ISA 的**固定前缀来源**（`prefix` 键）。
///
/// - `"field"`：取 `fields.prefix` 的字节（SSE 的 66/F2/F3/0 就是这么表达的）；
/// - `"opsize"`：由操作数宽度驱动的 66（不在 `prefix` 处发射，见 `has_opsize`）；
/// - 数字字符串：固定字节；
/// - **列表**：**多条前缀**，按书写顺序发射。x86 的"锁 + 内存序提示"就是两条
///   （`acquire lock add …` = `F2` + `F0`，`release lock …` = `F3` + `F0`）：
///   编码按序发，解码按各条对应的**前缀扫描标志**逐个判（顺序无关）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PrefixKey {
    /// 单个来源：`prefix = "field"` / `prefix = "0x66"` / `prefix = "opsize"`。
    One(String),
    /// 多个来源：`prefix = ["0xF2", "0xF0"]`。
    Many(Vec<String>),
}

impl PrefixKey {
    /// 各个来源（书写序）。
    pub fn parts(&self) -> &[String] {
        match self {
            Self::One(s) => std::slice::from_ref(s),
            Self::Many(v) => v,
        }
    }
}

/// 编码语义键集合——`[form.<名>]`（预设）与 `[inst.<名>]`（逐键覆盖）
/// **共用同一组字段**。
///
/// v14 之前 form 是"必须预先命名的组合点"，指令只能覆盖 opsize/rex_w/vex 三个
/// 键，于是每出现一个新组合就得新起一个 form 名——x86 47 个 form 里 17 个只被
/// 一条指令用，命名已到 `MRR_0F_NOOS_MEM` 与 `MRR_MEM_0F_NOOS` 并存（只差
/// `rex_w`）的程度。v15 起 form 退化为**可选混入的预设**，任意键都能在指令上
/// 覆盖，组合不再需要命名。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EncKeys {
    /// ModRM 结构映射（v15）：`{ reg = <操作数名 | 固定扩展码>, rm = <操作数名> }`；
    /// `rm` 加方括号（`"[base]"`）= 内存形式（mod≠11），与 asm 里 `[{base}]` 同形。
    ///
    /// 取代 v14 的六个魔法串（`rr`/`rr_rev`/`rr_src2`/`ext`/`rm_mem`/`rm_memref`）
    /// ——它们把"哪个操作数进 reg 字段、哪个进 rm 字段"编进了一个不透明的名字，
    /// 读者必须回查生成器才知道 `rr_src2` 是 reg=op0+rm=op2。现在直接写名字。
    /// 内存形式的两种风味由 `rm` 引用的槽 kind 区分：`mem` 槽 → 带
    /// base/disp/index/scale；`reg` 槽 → 仅 `[base]`（disp 恒 0）。
    #[serde(default)]
    pub modrm: Option<ModrmMap>,
    /// 固定 ModRM 字节（无操作数指令如 MFENCE 0F AE F0：mod=11/reg/rm 全固定）。
    #[serde(default)]
    pub modrm_fixed: Option<u64>,
    /// REX 发射策略（"auto" | "never" | ...）。
    #[serde(default)]
    pub rex: Option<String>,
    /// VEX 结构（map/pp/l 来源）。
    #[serde(default)]
    pub vex: Option<VexSpec>,
    /// EVEX 结构（AVX-512；复用 [`VexSpec`] 数据键 map/pp/w/l，l=0/1/2 →
    /// L'L=128/256/512 位）。
    #[serde(default)]
    pub evex: Option<VexSpec>,
    /// 变长：固定前缀来源（见 [`PrefixKey`]）。缺省无前缀。
    #[serde(default)]
    pub prefix: Option<PrefixKey>,
    /// 变长：编码宽度语义（见 [`Opsize`]）。
    #[serde(default)]
    pub opsize: Option<Opsize>,
    /// 变长：REX.W 位来源（枚举——未知值由 serde 报错并列出候选）。
    #[serde(default)]
    pub rex_w: Option<RexW>,
    /// 变长：opcode 含寄存器低 3 位（`+r` 形式：50+r/push、58+r/pop、
    /// B8+r/mov_imm64、C8+r/bswap）。opcode 字节 = 基值 | (op0 & 7)；
    /// REX.B = op0>>3；无 ModRM。
    #[serde(default)]
    pub opcode_reg: Option<u64>,
    /// 变长：尾部立即数宽度（位；如 32）。指令最后操作数（imm 槽）编码于此。
    #[serde(default)]
    pub imm: Option<u32>,
    /// 强制 escape 字节（x86：[0x0F]）。
    #[serde(default)]
    pub escape: Option<Vec<u8>>,
    /// 定宽：主 opcode 所在位域名。
    #[serde(skip)]
    pub opcode_field: Option<String>,
    /// 定宽：按操作数位置绑定位域名（第 i 个操作数 → bitfields[i]）。
    /// 操作数少于该列表时，多余位域取 `fields` 固定值或隐式 0。
    #[serde(skip)]
    pub operand_fields: Option<Vec<String>>,
}

impl EncKeys {
    /// 逐键覆盖：`self`（指令级）优先，缺省取 `base`（form 预设）。
    pub fn over(&self, base: &EncKeys) -> EncKeys {
        macro_rules! pick {
            ($f:ident) => {
                self.$f.clone().or_else(|| base.$f.clone())
            };
        }
        EncKeys {
            modrm: pick!(modrm),
            modrm_fixed: pick!(modrm_fixed),
            rex: pick!(rex),
            vex: pick!(vex),
            evex: pick!(evex),
            prefix: pick!(prefix),
            opsize: pick!(opsize),
            rex_w: pick!(rex_w),
            opcode_reg: pick!(opcode_reg),
            imm: pick!(imm),
            escape: pick!(escape),
            opcode_field: pick!(opcode_field),
            operand_fields: pick!(operand_fields),
        }
    }
}

/// 编码形式预设（v21 W10：TOML 面是 `[form.<名>]`，**表头即形式名**）：具名的
/// [`EncKeys`]，指令用 `form = "名字"` 混入。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Form {
    /// 形式名（**内部载体**：由 `[form.<名>]` 的表头填；TOML 里不再写 `name`）。
    #[serde(skip)]
    pub name: String,
    /// **v21 W2 字段声明列表**：就地声明位域（类型/位区间/接口名/默认值），
    /// 取代 `opcode_field` + `operand_fields` + `[conventions.bitfields]` 三处往返。
    /// 见 [`crate::dsl::field_decl`]。
    #[serde(default)]
    pub fields: Option<Vec<FieldDecl>>,
    /// **v21 W4 段（stream）形态**：有序段 = 发射序，每段自带 `kind` 与自己的字节布局。
    ///
    /// 与设计文档的偏离（记入执行清单）：段用**内联表数组**而不是"`segments = [名字…]`
    /// + 命名子表"——`[form.<名>]` 是数组元素，子表路径在 TOML 里有二义性；顺序即发射序
    ///   也免去"名字列表 + 子表"两处重复。段是闭集，见 [`SegKind`]。
    ///
    /// 只降级 `kind = "stream"` 的 form；`bits`（缺省）路径不看它。
    #[serde(default)]
    pub segments: Option<Vec<SegmentDecl>>,
    /// **声明注释**（v21，2026-10-08；可选）：这条 form 预设的共享注释，`form = "…"`
    /// 的指令**继承**它（指令自己写了 `doc` 则覆盖）。插值与报错规则同
    /// [`Instruction::doc`]（见 [`crate::dsl::doc`]）。
    #[serde(default)]
    pub doc: Option<String>,
    #[serde(flatten)]
    pub keys: EncKeys,
}

/// **v21 W4 段 kind 闭集**：这堆字节在指令流里扮演什么角色。
///
/// 枚举而不是自由串——写错由 serde 直接报 "unknown variant" 并列出闭集；
/// 每段用 W2 的同一套字段语法声明自己的字节布局（`fields`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegKind {
    /// 前缀字节 → 效果名（`opsize`/`lock`/`repe`/`repne`/`addr16`…）。
    Prefix,
    /// 转义字节（x86 的 `0x0F` 等）。
    Escape,
    /// REX 字节（W/R/X/B 位）。
    Rex,
    /// 操作码字节。
    Opcode,
    /// 操作码内联寄存器低 3 位（`+r` 形式）。
    OpcodeReg,
    /// ModRM 字节。
    Modrm,
    /// SIB 字节。
    Sib,
    /// 位移。
    Disp,
    /// 立即数。
    Imm,
    /// VEX 头。
    Vex,
    /// EVEX 头。
    Evex,
}

/// v21 W4：**指令流里的一段**（`segments = [{ kind = …, … }, …]`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SegmentDecl {
    pub kind: SegKind,
    /// 段内位域（W2 的同一套语法：`"u1[7]:w"`）。
    #[serde(default)]
    pub fields: Option<Vec<FieldDecl>>,
    /// 固定字节/字节 → 效果名（`prefix`：`{ "0x66" = "opsize" }`；`escape`：`["0x0F"]`）。
    #[serde(default)]
    pub bytes: Option<SegmentBytes>,
    /// `opcode_reg`：操作码基值（`+r` 形式）。
    #[serde(default)]
    pub value: Option<u64>,
    /// `vex`/`evex` 段：头字段来源（与 `[forms].vex` 是**同一组键**，降级后原样搬过去）。
    #[serde(default)]
    pub map: Option<String>,
    #[serde(default)]
    pub pp: Option<String>,
    #[serde(default)]
    pub w: Option<String>,
    #[serde(default)]
    pub l: Option<String>,
    #[serde(default)]
    pub b: Option<String>,
    #[serde(default)]
    pub z: Option<String>,
    #[serde(default)]
    pub disp_scale: Option<String>,
}

impl SegmentDecl {
    /// `vex`/`evex` 段的头字段（降级到既有 [`VexSpec`]）。
    pub fn vex_spec(&self) -> VexSpec {
        VexSpec {
            map: self.map.clone(),
            pp: self.pp.clone(),
            w: self.w.clone(),
            l: self.l.clone(),
            b: self.b.clone(),
            z: self.z.clone(),
            disp_scale: self.disp_scale.clone(),
        }
    }

    /// 是否是"只有布局、没有语义键"的段（`sib`/`disp`：字节由编码器按内存操作数派生）。
    pub fn is_layout_only(&self) -> bool {
        matches!(self.kind, SegKind::Sib | SegKind::Disp)
    }
}

/// 段的字节声明：效果名字典（前缀）或裸字节列表（转义）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SegmentBytes {
    /// 字节 → 效果名（`{ "0x66" = "opsize" }`）。
    Effects(BTreeMap<String, String>),
    /// 裸字节（`["0x0F"]`）。
    Raw(Vec<String>),
}

/// ModRM 映射：哪个操作数进 `reg` 字段、哪个进 `rm` 字段。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModrmMap {
    /// `reg` 字段来源：操作数名，或固定扩展码（`/digit` 形式的整数）。
    /// 缺省 = 首个操作数（`ops[0]`）——多数指令 reg 字段就是 op0（S3 约定
    /// "数组序 = 编码序"，reg 恒在 op0）。
    #[serde(default)]
    pub reg: Option<ModrmReg>,
    /// `rm` 字段来源：操作数名；`"[名字]"` = 内存形式（mod≠11）。
    /// 缺省 = 最后操作数（2 操作数→op1、3 操作数 VEX/EVEX→op2）。
    #[serde(default)]
    pub rm: Option<String>,
}

impl ModrmMap {
    /// `rm` 是否内存形式，以及去掉方括号后的操作数名；`None` = 缺省（最后操作数，
    /// 非内存形式）。
    pub fn rm_operand(&self) -> (bool, Option<&str>) {
        match &self.rm {
            None => (false, None),
            Some(t) => {
                let t = t.trim();
                match t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
                    Some(inner) => (true, Some(inner.trim())),
                    None => (false, Some(t)),
                }
            }
        }
    }
}

/// `modrm.reg` 的两种来源。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ModrmReg {
    /// 固定扩展码（x86 的 `/0`..`/7`）——无操作数占用 reg 字段。
    Ext(u64),
    /// 操作数名。
    Op(String),
}

/// REX.W 位来源（x86-64）。
///
/// v14 前是自由字符串 + 手写 validate 分支；改枚举后未知值由 serde 直接报
/// "unknown variant" 并列出候选，且带 TOML 行号。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RexW {
    /// opsize == 64 位时置 1（多数算术/传送）。
    Auto,
    /// 取指令 `fields.w`（SSE/VEX 系：W 位是 opcode 的一部分）。
    Field,
    /// 恒置 1（`+r` 形式的 mov_imm64 / bswap）。
    Always,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Opsize {
    Slot(u16),
    Reg(u16),
    /// `opsize = "<操作数名>"`：取该命名操作数的寄存器宽度。
    ///
    /// 自解释形态，取代 `"s<N>"` 的位置引用——`opsize = "dst"` 一眼看出取的是
    /// 目的操作数。`collect_inst_infos` 里按 `ops` 声明序解析成 [`Opsize::Slot`]，
    /// 下游只见索引。
    Named(String),
    /// `opsize = "max"`：宽度 = 全部 Reg 操作数宽度的**最大值**。
    ///
    /// 用于两个源槽都不是"结果"的同宽指令（x86 CMP/TEST：`cmp r/m, r` 两操作数
    /// 必须同宽，没有目的槽可取）。IR 层允许混宽（`TypeId::upcast`：
    /// `icmp(PTR, I32)`），取任一单槽宽度都会按较窄者编码——32 位 CMP 只比低半，
    /// 高半非 0 的指针与 0 判等为真。取宽者 = upcast 结果宽度 = 正确比较宽度。
    ///
    /// 汇编文本路径不受影响：多类 GPR 槽的宽度一致性检查同样对 `max` 生效
    /// （`cmp RAX, EBX` 仍拒绝），只有 IR 降级产生的混宽组合走取宽语义。
    Max,
    /// `opsize = "out"`：取**唯一** `out`/`inout` 角色的 Reg 操作数宽度。
    ///
    /// 目的操作数是"这条指令作用于目的宽度"的自然缺省——取代 `"s0"` 的位置引用
    /// （`s0` 在 `*_RM_R` 家族恰好是**源**，得靠 5 条指令逐一覆盖 `"dst"`）。
    /// 0 个或多个 out 操作数 → 编译期报错（改 `"max"` 或显式操作数名）。
    /// `collect_inst_infos` 里按角色解析成 [`Opsize::Slot`]，下游只见索引。
    Out,
    /// `opsize = "auto"`：宽度 = **第一个 Reg 操作数**的宽度（v21 W4 / D4 #14）。
    ///
    /// 自解释形态，取代 `"s<N>"`：**共享 form** 上没法点名某个操作数（`ops` 在用的指令上
    /// 声明），而"由寄存器操作数驱动宽度"才是这些 form 的真实语义（内存操作数不携带宽度）。
    /// 没有 Reg 操作数 → 编译期报错（显式写名字或位宽）。
    /// `collect_inst_infos` 里解析成 [`Opsize::Slot`]，下游只见索引。
    Auto,
}

impl Default for Opsize {
    fn default() -> Self {
        Self::Slot(0)
    }
}

impl FromStr for Opsize {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "max" {
            return Ok(Self::Max);
        }
        if s == "out" {
            return Ok(Self::Out);
        }
        if s == "auto" {
            return Ok(Self::Auto);
        }
        // v21 W4 / D4 #14：`"s<N>"` 的位置写法**已删除** —— 它靠"第几个操作数"决定语义
        // （历史事故：`s0` 在 `*_RM_R` 家族恰好是**源**，把 64 位指针截成 32 位）。
        // 改用 `"out"`（唯一 out/inout 角色）、操作数名，或共享 form 上的 `"auto"`。
        if s.starts_with('s') && s.len() > 1 && s[1..].chars().all(|c| c.is_ascii_digit()) {
            return Err(format!(
                "opsize = \"{s}\" 的位置写法已删除（v21 W4）：改写成 \"out\"（取唯一 out/inout 角色）、\
                 该操作数的**名字**，或共享 form 上的 \"auto\"（第一个 Reg 操作数驱动宽度）"
            ));
        }
        // "s<N>" / "r<N>" 是位置/字节形态；其余非空字符串 = 命名操作数引用
        let digits = s.get(1..).unwrap_or("");
        let n: u16 = match digits.parse() {
            Ok(n) if !digits.is_empty() => n,
            _ => {
                return if s.is_empty() {
                    Err("opsize must not be empty".to_string())
                } else {
                    Ok(Self::Named(s.to_string()))
                };
            }
        };
        match s.chars().next() {
            // "r<字节>" 是 v14 及以前的写法（r8 = 8 字节 = 64 位），与
            // `[conventions]` 的位单位互相矛盾。v15 起固定宽度写**裸整数位宽**
            // （`opsize = 64`），这里保留读旧值的能力只为给出明确的迁移提示。
            Some('r') => Err(format!(
                "opsize = \"r{n}\" 是字节单位的旧写法，改写成位宽整数 opsize = {}",
                n as u32 * 8
            )),
            _ => Ok(Self::Named(s.to_string())),
        }
    }
}

impl Opsize {
    /// 裸整数 → 固定宽度（**位**；内部按字节存，与 `PhysReg::width()` 同单位）。
    fn from_bits(bits: u64) -> Result<Self, String> {
        if bits == 0 || !bits.is_multiple_of(8) {
            return Err(format!("opsize = {bits} 必须是 8 的正整数倍（位宽）"));
        }
        Ok(Self::Reg((bits / 8) as u16))
    }
}

impl Display for Opsize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Opsize::Slot(idx) => write!(f, "s{}", idx),
            // 序列化回位宽整数形态（往返一致）
            Opsize::Reg(bytes) => write!(f, "{}", *bytes as u32 * 8),
            Opsize::Named(n) => write!(f, "{n}"),
            Opsize::Max => write!(f, "max"),
            Opsize::Out => write!(f, "out"),
            Opsize::Auto => write!(f, "auto"),
        }
    }
}

impl Serialize for Opsize {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        // 固定宽度序列化为整数位宽（与 TOML 写法一致，往返无损）
        match self {
            Opsize::Reg(bytes) => serializer.serialize_u64(*bytes as u64 * 8),
            other => serializer.serialize_str(&other.to_string()),
        }
    }
}

struct OpsizeVisitor;

impl<'de> Visitor<'de> for OpsizeVisitor {
    type Value = Opsize;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        write!(
            formatter,
            r#"an opsize: bit width integer (16/32/64), "out", "auto" or "max""#
        )
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Self::Value::from_str(v).map_err(|e| E::custom(format!("invalid opsize: {}", e)))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Opsize::from_bits(v).map_err(|e| E::custom(format!("invalid opsize: {e}")))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        if v < 0 {
            return Err(E::custom("invalid opsize: 位宽不能为负"));
        }
        self.visit_u64(v as u64)
    }
}

impl<'de> Deserialize<'de> for Opsize {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_any(OpsizeVisitor)
    }
}

/// VEX 字段来源声明（迭代 4）。
///
/// map/pp/w/l 每个值为：数字（固定）或 `"field"`（取指令 `fields.vex_map`/
/// `vex_pp`/`vex_w`/`vex_l`，缺省 0）。vvvv 语义由操作数数量决定：
/// 3 操作数（VEX_RRV 类）→ vvvv = ~op2；2 操作数 → vvvv = 0x0F（无源）。
/// EVEX 复用本结构（`form.evex`），额外键 b（broadcast）与 disp_scale
/// （压缩位移缩放 N）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VexSpec {
    /// VEX.mmmmm 来源（数字或 "field"）。
    #[serde(default)]
    pub map: Option<String>,
    /// VEX.pp 来源。
    #[serde(default)]
    pub pp: Option<String>,
    /// VEX.W 来源。
    #[serde(default)]
    pub w: Option<String>,
    /// VEX.L 来源（EVEX：L'L 值 0/1/2 → 128/256/512 位）。
    #[serde(default)]
    pub l: Option<String>,
    /// EVEX 专用：broadcast 位（"0"/"1" 或 "field" → fields.evex_b）。
    #[serde(default)]
    pub b: Option<String>,
    /// EVEX 专用：零掩码位 z（"0"/"1" 或 "field" → fields.evex_z；P2 bit7）。
    #[serde(default)]
    pub z: Option<String>,
    /// EVEX 专用：压缩位移缩放 N（"1"/"2"/"4"/"8"/"16"/"32"/"64"；
    /// "field" → fields.evex_disp_scale；缺省 1 = 不缩放）。
    #[serde(default)]
    pub disp_scale: Option<String>,
}

// ──────────────────── [inst.<名>] ────────────────────

/// 单条指令（v21 W10：TOML 面是 `[inst.<名>]`，**表头即指令名**）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instruction {
    /// 内部 Rust 标识符（Inst 变体名；与汇编助记符解耦，可含语义后缀）。
    /// **内部载体**（v21 W10）：由 `[inst.<名>]` 的表头填，TOML 里不再写 `name`。
    #[serde(skip)]
    pub name: String,
    /// 编码预设名（`[form.<名>]`）。**可省略**——省略时全部编码键由本指令的
    /// [`EncKeys`] 直接给出（组合不需要预先命名一个 form）。
    #[serde(default)]
    pub form: Option<String>,
    /// 主 opcode（值或首个 opcode 字节）。
    #[serde(default)]
    pub opcode: Option<u64>,
    /// **v21 W4.3b 指令级段**（选项 B）：不依赖 form 的指令可以直接声明**结构段**
    /// （`escape`/`prefix`/`modrm`；段内**不给字段**——opcode 值仍走上面的 `opcode` 标量，
    /// 操作数到 reg/rm 的绑定走 `bind`）。需要布局字段的场合请用 form。
    #[serde(default)]
    pub segments: Option<Vec<SegmentDecl>>,
    /// **固定字段值**（funct3/funct7/前缀字节/vex 键…），按位域名或编码键名引用。
    /// TOML 键是 `match`（v21 W2.1 改名；旧的 `fields` 键让位给"字段声明列表"）。
    #[serde(rename = "match", default)]
    pub fields: Option<BTreeMap<String, u64>>,
    /// **v21 W2 字段声明列表**（本指令自己的，补充/覆盖 form 的）。
    #[serde(rename = "fields", default)]
    pub field_decls: Option<Vec<FieldDecl>>,
    /// **操作数 → 字段名**的绑定（**内部载体**：`#[serde(skip)]`——TOML 里没有 `bind` 键了）。
    /// 由 `inline_ops` 抽取 pass 从 `asm` 里的 `{@字段:槽[:角色]}` 回填；变长 ISA 的方向是
    /// "字段 → 操作数"、定宽是"操作数 → 字段"（两向都由下游按 `[encoding].kind` 解读）。
    #[serde(skip)]
    pub bind: Option<BTreeMap<String, String>>,
    /// **命名操作数声明**（v15）：每项 `"名字:槽[:角色]"`，**数组序 = 编码序**
    /// （modrm reg/rm、定宽位域绑定都按这个序）。角色缺省 `in`。
    ///
    /// 声明与打印从此分离：`asm` 只用 `{名字}` **引用**操作数，不再内联声明。
    /// v14 的写法把两件事塞在一起——`asm = "add {1:[gprx:inout]}, {0:[gprx:in]}"`
    /// 里索引与打印序解耦，读者无法从**位置写法** `opsize = "s0"`（v21 W4 已删除）
    /// 看出 s0 是源还是目的
    /// （ADD_RM_R 里恰好是**源**，这正是 v14 那个 32 位截断指针 bug 的根源）。
    /// 现在写 `opsize = "dst"`（操作数名）、`"out"`（唯一 out/inout 角色）或共享 form 上的
    /// `"auto"`（第一个 Reg 操作数驱动），三种都自解释。
    ///
    /// **v22：`ops` 是内部载体**——`#[serde(skip)]`：TOML 里**没有**这个键了（写了报未知键）。
    /// 作者面写 `asm` 内联声明 `{名字:槽[:角色]}`，本字段由 `inline_ops` 抽取 pass 回填，
    /// 下游（字段绑定/报告/生成器）继续按老样子读它。
    #[serde(skip)]
    pub ops: Option<Vec<String>>,
    /// 汇编模板（完整格式）。**必填**（v17：回退自动派生，asm 就地显性编写）。
    /// 有 `ops` 时用 `{名字}` 引用；无 `ops` 时用 `{i:[槽:角色]}` 内联声明。
    pub asm: AsmList,
    /// 结构化谓词（迭代 4 定型：{ and = [...], eq = [...] }）。
    #[serde(default)]
    pub when: Option<toml::Value>,
    /// **指令级编码键覆盖**（逐键压过 `form` 预设，见 [`EncKeys`]）。
    /// 组合不再需要预先命名一个 form——直接在指令上写差异那一两个键。
    #[serde(flatten)]
    pub enc: EncKeys,
    /// 效果标签（缺省空 = 无声明）。驱动 `MachineInst::effects` /
    /// `is_branch` / `is_call` / `is_ret` / `is_move`（TargetMachine 集成）。
    #[serde(default)]
    pub effect: Vec<Effect>,
    /// 语义角色声明（见 [`Role`]/[`RoleDecl`]）——生成器按角色查指令，取代 `[abi]`
    /// 的 13 个 `*_inst` 名指针与 v14 的 `tags` 字符串标签。
    /// 无宽度语义的角色全 ISA 唯一；有宽度语义的角色按 **(角色, 位宽)** 唯一。
    #[serde(default)]
    pub roles: Vec<RoleDecl>,
    /// **数据宽度**（位，v20 V8）：这条指令搬多少位的值——**搬运族派生的唯一人写数据**。
    ///
    /// 写了它 = "本指令是一条 W 位的值搬运"。方向（谁进谁出）、寄存器族、立即数/内存
    /// **全部由操作数结构派生**（槽 `kind`/`class` + 槽角色 `in`/`out`/`inout`）——
    /// 因此 `gpr_mov`/`fpr_mov`/`vec_mov`/`gpr_mov_imm`/`fpr_to_gpr_mov`/
    /// `gpr_to_fpr_mov`/`wide_vec_load`/`wide_vec_store` 这些手写角色**已删除**
    /// （见 `dsl/codegen/moves.rs`）。
    ///
    /// 为什么宽度不能一起派生：**它不在操作数结构里**。x86 的 `MOVSS`/`MOVSD`
    /// 共用 `fpr16`(xmm) 槽、riscv 的 `FSGNJ_S`/`FSGNJ_D` 共用 `fpr4` 槽、
    /// aarch64 的 `FMOV_S`/`FMOV_D` 共用 `f8` 槽——槽只说明"哪个寄存器族"，
    /// 分不出 32/64。宽度是数据，不是名字的一部分（v18 S9 的教训）。
    ///
    /// 与 [`Instruction::width`]（**指令字长**，编码宽度）是两件事，别混。
    ///
    /// 约束：只能写在**纯搬运**指令上（一个目的槽 + 一个来源槽；形状不干净 ⇒ 生成期报错）。
    #[serde(default, rename = "data_width")]
    pub data_width: Option<u16>,
    /// **声明注释**（v21，2026-10-08；可选）：进生成物 `Inst` 变体的 `#[doc = …]`，
    /// 也进 `forge-isa insts`/`explain` 报告。
    ///
    /// 支持 `{}` 插值（固定小集 + 操作数派生，见 `crate::dsl::doc`）；写错占位符
    /// **报错**。继承顺序：本字段 > family `body.doc`（展开时已写进这里）> `[form].doc`。
    #[serde(default)]
    pub doc: Option<String>,
    /// **字宽**（v21 W5，位）：本条**指令形态**所操作的数据宽度。
    ///
    /// 与 [`Instruction::data_width`]（纯搬运专用，供搬移族派生）是**两件事**：
    /// `word_size` 的消费者是**降级重载**——一条 `[[lower.<op>]]` 规则引用的名字若解析到
    /// 多条只在 `word_size` 上不同的指令，引擎按操作数实际宽度**自动选行**，
    /// 作者不必再手写 `when = { eq = ["rs1_width", …] }`。
    #[serde(default, rename = "word_size")]
    pub word_size: Option<u16>,
    /// 隐式破坏的物理寄存器名（如 cqo 的 RDX、idiv 的 RAX/RDX）——regalloc
    /// 在本指令点避开（MachineInst::clobbers）。与 lowering 模板的显式物理
    /// 寄存器（collect_phys_clobbers）互补：这是指令自身的隐式写。
    #[serde(default)]
    pub implicit_regs: Option<Vec<String>>,
    /// **重定位引用名**（`reloc`，v18 S3d）：GlobalAddr lowering 专用指令声明它用哪个
    /// `[asm.reloc.<名>]` 表项——生成器据此发 encoder reloc arm，不按指令名特判。
    /// 重定位的"语义"（absolute/pc_relative）与绑定的槽都在表里，指令只写名字。
    #[serde(default, rename = "reloc")]
    pub reloc: Option<String>,
    /// **指令字长**（位，v18 S4）：`kind = "mixed"` 时逐指令给；`kind = "fixed"` 时
    /// 可省略（取 `[encoding].bits`），显式给出时必须与之一致。
    #[serde(default)]
    pub width: Option<u32>,
    /// **只在给定参数取值下存在**（v19 V5，只读投影）：参数名 → 允许取值集合。
    ///
    /// `params` 为空时**不过滤**（默认行为逐字节不变）；给了 `params` 时，本表里任一参数
    /// 的取值不在允许集合内 ⇒ 整条指令丢掉。参数名必须在 `[meta].variants` 里声明过。
    /// 判定实现只有一处：[`variants_keep`]。
    #[serde(default)]
    pub only_variants: Option<VariantGate>,
    /// 按变体分派的字段值（`fields_variant`，出路 2 第①步：纯附加、暂无读取者）。
    #[serde(default, rename = "fields_variant")]
    pub fields_variant: Option<std::collections::BTreeMap<String, VariantFieldValue>>,
    /// 展开来源（v18 S2）：由 `[family.<名>]` 展开而来时记下模板名。
    ///
    /// 不参与序列化（`serde(skip)`）；诊断据此把错误锚回**模板声明行**而不是
    /// 指向 `[inst.<名>]` 节头。
    #[serde(skip, default)]
    pub from_template: Option<Box<str>>,
    /// **族名**（`group`，v21 W5；v18 里叫 `ref`）：lowering/pattern/emit 模板行首可用它指向本指令；
    /// **多条指令共用一个族名** 即"多态引用"（按操作数签名分派）——原先的
    /// `别名清单（更早的机制）` 就是"几条指令共用同一个族名"。
    #[serde(default, rename = "group")]
    pub reference: Option<String>,
}

/// `[encoding]` — 指令编码宽度**三态**（v18 S4，取代 `[meta].default_inst_width` /
/// `variable_length` / `max_inst_len` / `default_opsize`）。
///
/// ```toml
/// [encoding]
/// kind = "fixed"          # fixed | mixed | prefix_scan
/// bits = 32               # fixed：字长（位，任意 ≥ 1）
/// # mixed：widths = [16, 32]（允许的字长集；指令逐条给 width，缺省取 bits）
/// # prefix_scan：max_len = 15（最长字节数；前缀扫描表在 [conventions.prefix_scan]）
/// # default_opsize = 32   # 可选：无显式 opsize 的 form 在 decode 时的 __opsize 初值
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Encoding {
    /// 三态之一。
    pub kind: EncodingKind,
    /// `fixed`：指令字长（位）；`mixed`：可选缺省字长（指令 `width` 缺省时用它）。
    #[serde(default)]
    pub bits: Option<u32>,
    /// `mixed`：允许的字长集（位；非空、> 0；解码按升序尝试）。
    #[serde(default)]
    pub widths: Vec<u32>,
    /// `prefix_scan`：最长指令字节数（缺省 15）。
    #[serde(default)]
    pub max_len: Option<u8>,
    /// 缺省 opsize（位；如 32/64）。无显式 opsize 语义的 form 在 decode 时的
    /// `__opsize` 初始值（影响 REX.W/宽度 guard 的缺省判定）。缺省 None
    /// = 现状（decode 初始 4 = 32 位）。**位**为单位；生成代码里的 `__opsize`
    /// 是**字节**（= 本值 / 8）。
    #[serde(default)]
    pub default_opsize: Option<u8>,
}

/// 指令编码的三种形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EncodingKind {
    /// 单一字长（riscv64/arm64 与各 demo 夹具）。
    Fixed,
    /// 混合字长（如 RVC/Thumb：16 与 32 位共存）——解码按 `widths` 升序尝试。
    Mixed,
    /// 变长 + 前缀扫描（x86：1..=15 字节，扫描表在 `[conventions.prefix_scan]`）。
    PrefixScan,
}

/// `[encoding]` 段的默认值：`kind = "fixed"` 但**不给 bits** ⇒ 定宽路径会在
/// `inst_bytes()` 处明确报错（"必须声明字宽"），因此省略整段不会被静默当成定宽 32。
impl Default for Encoding {
    fn default() -> Self {
        Self {
            kind: EncodingKind::Fixed,
            bits: None,
            widths: Vec::new(),
            max_len: None,
            default_opsize: None,
        }
    }
}

/// 指令的**语义角色**（v15-S4）。
///
/// 生成器需要"某个语义位置上的指令"时按角色查表。v14 是反过来的：`[abi]` 里
/// 13 个 `*_inst` 键存指令**名字**，生成器 `unwrap_or_else(|| "MOV_RM8_R64")`
/// 兜底——共 16 处 x86 指令名硬编码，于是 x86 靠默认"恰好能跑"、非 x86 必须逐个
/// 覆盖。角色化之后：指令自己声明担任什么角色，缺角色 → 明确的 `Unsupported`，
/// 不会静默去查一个别的 ISA 的名字。`tags`（宽向量 by-ref 那几个）一并并入。
///
/// 每个角色全 ISA 唯一（validate 强制）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// 直接调用（函数符号 reloc）。
    Call,
    /// 间接调用（寄存器/内存目标）。
    CallIndirect,
    /// 返回。
    Ret,
    /// 无条件跳转。
    Jump,
    /// 条件分支。
    Branch,
    /// 条件测试（Branch 的 test-cond 序列）。
    Test,
    /// 硬件 push（callee-saved 保存；缺则回退 `[spill.*]` store 模板）。
    Push,
    /// 硬件 pop。
    Pop,
    /// 帧分配（`sp ← sp - frame_size`；符号由 `[machine.frame].alloc_neg` 定，
    /// 因为 riscv 用 `addi sp, sp, -N`、x86 用 `sub rsp, N`）。
    FrameAlloc,
    /// 帧释放（`sp ← sp + frame_size`）。
    FrameFree,
    /// 建立/恢复帧指针（v20 A4）：`in` 槽 = 源、`out` 槽 = 目标，可带 imm。
    ///
    /// 序言里把 **fp ← sp**（x86 `mov rbp, rsp`）/ **fp ← sp + frame_size**
    /// （riscv `addi x8, x2, frame`、arm64 `addimmx x29, sp, frame`）；
    /// 尾声里把 **sp ← fp**（push 机制；同一条指令、方向反过来绑）。
    FrameSet,
    /// 把寄存器保存到帧里（v20 A4，store_to_frame 机制）：Reg 槽[0] = 值、
    /// Reg 槽[1] = 基址、Imm 槽[0] = 偏移（riscv `sd`、arm64 `sturx`）。
    CalleeSave,
    /// 从帧里恢复寄存器（v20 A4）：形状同 [`Role::CalleeSave`]，load 方向。
    CalleeLoad,
    /// 尾声跳转（缺省用 `jump`；需要不同指令时单独声明）。
    EpilogueJump,
    /// 帧内 `[FP+disp]` 地址计算（sret / by-ref 临时槽）。
    FrameAddr,
    /// 栈参数收参 load（第 5+ 个参数从 `[FP+shadow+…]` 取）。
    StackArgLoad,
    /// 栈参数传参 store（调用方把第 5+ 个参数写到 `[SP+shadow+…]`）。
    StackArgStore,
    /// **按值栈实参拷贝**用的寄存器地址 load（A2′，x86 `MOV_R_MEM`）：Reg 槽 = 目的、
    /// 地址寄存器（模板形如 `mov {dst}, [{src}]`）。与 `StackArgLoad` 分工：那条的地址
    /// 建模成 MemRef（**物理**基址，只够读帧内固定位置），这条的地址是**寄存器槽**
    /// （可以是被 regalloc 分配的虚拟指针）。
    ArgBytesLoad,
    /// 按值栈实参拷贝用的**立即数 → 寄存器**（地址步长；x86 `MOV_REG_IMM64`）。
    ArgBytesImm,
    /// 按值栈实参拷贝用的**寄存器加**（推进源地址；x86 `ADD_RM_R`，`dst` 为 inout）。
    ArgBytesAdd,
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 与 serde 的 snake_case 命名一致（错误消息里直接给 TOML 写法）
        let s = serde_json_name(self);
        f.write_str(s)
    }
}

/// 角色的 TOML 写法（snake_case）。
fn serde_json_name(r: &Role) -> &'static str {
    match r {
        Role::Call => "call",
        Role::CallIndirect => "call_indirect",
        Role::Ret => "ret",
        Role::Jump => "jump",
        Role::Branch => "branch",
        Role::Test => "test",
        Role::Push => "push",
        Role::Pop => "pop",
        Role::FrameAlloc => "frame_alloc",
        Role::FrameFree => "frame_free",
        Role::FrameSet => "frame_set",
        Role::CalleeSave => "callee_save",
        Role::CalleeLoad => "callee_load",
        Role::EpilogueJump => "epilogue_jump",
        Role::FrameAddr => "frame_addr",
        Role::StackArgLoad => "stack_arg_load",
        Role::StackArgStore => "stack_arg_store",
        Role::ArgBytesLoad => "arg_bytes_load",
        Role::ArgBytesImm => "arg_bytes_imm",
        Role::ArgBytesAdd => "arg_bytes_add",
    }
}

/// 角色**声明**（`[inst.<名>].roles` 的条目，v18 S9；v20 A6 加类限定）。
///
/// 两种写法，同一个机制：
///
/// - `"callee_save"` —— 无类语义的角色（唯一即可）；
/// - `{ role = "callee_save", class = "fpr" }` —— **有寄存器类**语义的角色：
///   同一个能力在 GPR 与 FPR 上要用**不同指令**时分开申报（arm64 的
///   `STURX`/`STURD` 都是"保存到帧"，但只能存各自类别的寄存器）。
///
/// **宽度不在这里**（v20 V8 起）：搬运族的宽度写在指令的 `data_width` 上，
/// 由 `dsl/codegen/moves.rs` 连同方向/寄存器族一起派生——`roles` 只留
/// **操作数结构说不出来**的语义（"这条指令是干什么用的"：调用/返回/跳转/
/// 帧/栈参数/保存恢复）。同一个能力在两类寄存器上要用不同指令时才写 `class`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RoleDecl {
    /// 无类语义：`roles = ["ret"]`。
    Plain(Role),
    /// 表写法：`{ role = "callee_save", class = "fpr" }`。
    Table {
        role: Role,
        /// 寄存器类限定（缺省 = 不限类，按"裸能力"参与解析）。
        #[serde(default)]
        class: Option<RoleClass>,
    },
}

/// 角色申报里的**寄存器类限定**（v20 A6）。
///
/// 只区分发射侧真正要分派的两族：同一个能力（如"存到帧"）在 GPR 与 FPR 上
/// 要用不同指令。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoleClass {
    /// 通用寄存器（整数/指针）。
    Gpr,
    /// 浮点/向量寄存器文件里的标量或向量寄存器。
    Fpr,
}

impl RoleClass {
    /// TOML/诊断里用的名字。
    pub fn name(self) -> &'static str {
        match self {
            RoleClass::Gpr => "gpr",
            RoleClass::Fpr => "fpr",
        }
    }
}

impl RoleDecl {
    /// 角色本体。
    pub fn role(&self) -> Role {
        match self {
            RoleDecl::Plain(r) => *r,
            RoleDecl::Table { role, .. } => *role,
        }
    }
    /// 声明的类限定（无类语义 → None = 不限类）。
    pub fn class(&self) -> Option<RoleClass> {
        match self {
            RoleDecl::Plain(_) => None,
            RoleDecl::Table { class, .. } => *class,
        }
    }
    /// 是否就是这个角色（不比较类；按类选请用 `role_name_for_class`）。
    pub fn is(&self, r: Role) -> bool {
        self.role() == r
    }
}

impl fmt::Display for RoleDecl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RoleDecl::Plain(r) => f.write_str(serde_json_name(r)),
            RoleDecl::Table { role, class } => {
                f.write_str(serde_json_name(role))?;
                if let Some(c) = class {
                    write!(f, "={}", c.name())?;
                }
                Ok(())
            }
        }
    }
}

/// 指令效果标签。
///
/// v14 前是自由字符串，生成器 `match e.as_str()` 的兜底分支把打错的标签静默
/// 变成 `EffectKind::Custom(0)`（既不报错也不生效）。改枚举后未知标签由 serde
/// 直接拒绝并列出候选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    /// 无副作用纯运算。
    Pure,
    /// 读内存。
    Read,
    /// 写内存。
    Write,
    /// 条件分支（+ Label 槽 → branch_targets）。
    Branch,
    /// 无条件跳转（+ Label 槽 → branch_targets）。
    Jump,
    /// 调用。
    Call,
    /// 返回。
    Ret,
    /// 陷入（ud2/ebreak——`Trap` lowering 取无操作数的那条）。
    Trap,
    /// 纯寄存器移动（regalloc 的 coalesce 依据；效果语义等同 `Pure`）。
    Move,
}

/// `[asm.pseudo.<名>]` — 汇编器伪指令（v18 S3e；v20 V10 改 `asm` 声明形态）。
///
/// 汇编期的**文本级**多指令展开（`.equ`/`.macro` 的结构化兄弟）：不碰编码器、
/// 不碰 lowering——`parse_insts` 遇到与某条伪指令的 `asm` **前导字面**对得上的行，
/// 就按该模板切实参、逐行代入 `emit` 模板，再让**同一套汇编器**装配展开出的每一行。
///
/// ```toml
/// [asm.pseudo.<名>]
/// name = "li"                     # 声明标识（唯一即可；与写法无关，诊断/变体门用它）
/// asm  = "li {rd}, {imm}"         # **书写规范**（与 [inst.<名>].asm 同义）：`{名字}` 就是参数
/// emit = [                        # 展开行；`{名字}` 只能引用 asm 里声明过的参数
///   "lui {rd}, (({imm} + 0x800) >> 12)",
///   "addi {rd}, {rd}, ((({imm} + 0x800) & 0xfff) - 0x800)",
/// ]
/// ```
///
/// 规则：
///
/// - **`name` 只是标识**：非空、唯一即可，不必出现在写法里（`name = "load_imm"` +
///   `asm = "li {rd}, {imm}"` 合法）。分派看**写法**：`asm` 首段的首词是分派键，
///   运行时按它选候选（同键多条写法按声明序逐个试）；
/// - **参数表就是 `asm` 里的 `{名字}`**（按首次出现序）——不再有第二份 `params`
///   清单：改一处就够，名字对不上是**校验期错误**而不是运行期静默错替换；
/// - 汇编期按 `asm` 的**字面段**切实参（`li x1, (a + b)` 与内存操作数都能写）：
///   字面分隔符少一个 / 多一段 / 尾部多东西都是**报错**（回显写法），不是"整行不匹配"；
/// - `emit` 行就是普通汇编文本，其中的**算术表达式由既有表达式求值器求值**
///   （`+ - * / % << >> & | ^ ~`、括号、`.equ` 符号）——本能力不引入新的表达式语言；
/// - 实参是**文本**：写 `{imm}` 做算术时请自己加括号（`({imm} + 0x800)`），否则会
///   撞上运算符优先级；
/// - `emit` 行可以是**别的伪指令**（递归展开，深度上限 16 防环）；
/// - 单指令 `assemble()` API 只接受**展开成 1 条指令**的伪指令；多条要用
///   `TargetAssembler::parse_insts`（整段汇编）。
///
/// 未实现（如实记录）：按谓词分派同名多条（汇编期没有 IR 属性可判）、
/// `pseudo_fold`（反汇编折叠回伪指令——那是指令级模式识别，属另一件事）。
/// **`[asm.pseudo.<名>]` 的体**（v21 W7）：表头就是 [`PseudoDef::name`]。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PseudoBody {
    /// 书写模板（`li {rd}, {imm}`）：首段首词是**分派键**，`{名字}` 就是参数。
    pub asm: AsmList,
    /// 展开模板行（至少一行；`{参数}` 会被实参文本替换）。
    pub emit: Vec<String>,
    /// **只在给定参数取值下存在**（v19 V5）——见 [`variants_keep`]。
    #[serde(default)]
    pub only_variants: Option<VariantGate>,
}

/// **`[asm.immfn.<名>]` 的体**（v21 W7）：表头就是修饰名。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImmFnBody {
    /// 同一语义的若干**等价写法**（至少一条）：`{0}` = 内层表达式的位置。
    pub texts: Vec<String>,
    /// 值语义：`{0}` = 内层表达式的值，按既有表达式语言求值。
    pub expr: String,
}

/// **`[asm.reloc.<名>]` 的体**（v21 W8）：表头就是重定位名。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelocBody {
    /// 宿主语义——有限集合，新增语义才需要宿主代码。
    pub semantics: RelocSemantics,
    /// 绑定的操作数槽（须是 `kind = "imm"` 的槽）。**省略** = 仅给该指令的
    /// **label 槽**外部引用命名（v27 M6-98：`BL` 的 `call26`），对象层按
    /// `(格式, 名字)` 查目标约定的链接器重定位类型表。
    #[serde(default)]
    pub operand: Option<String>,
    /// 重定位值的链接期加减（缺省 0）。
    #[serde(default)]
    pub addend: Option<i64>,
    /// **值变换**（v21 W8，可选）：先把 `d = target − site + addend` 过一遍该
    /// `[asm.immfn.<名>]` 的 `expr` 再放进 `operand` 的位段（riscv 的 hi/lo）。
    #[serde(default)]
    pub via: Option<String>,
    /// **补丁宽度（字节）**（v27 M6-112，可选）：绝对重定位的补丁区间宽度。
    /// 缺省 = 槽宽（x86 `MOVABS_GLOBAL` 的 imm64 ⇒ 8）。A64 的 MOVW 族是
    /// **指令字补丁**（16 位立即数嵌在 4 字节指令里），必须显式写 4。
    #[serde(default)]
    pub width: Option<u32>,
    /// **fixup 落点**（v27 M6-112，可选）：`slot`（缺省，指令末尾该槽的字节区间）
    /// 或 `inst`（指令起始，配合 `width` 用——A64 MOVW 重定位指向整条指令）。
    #[serde(default)]
    pub fixup: Option<RelocFixup>,
}

/// **汇编器侧数据**（v21 W7/W8）：`[asm]` —— 按名字索引的表（**表头 = 名字**，
/// 与 `[family.<名>]` 同一形态）。
///
/// 解析期降级进既有内部载体：`[asm.pseudo.<名>]` → [`IsaModel::pseudo`]、
/// `[asm.immfn.<名>]` → [`Conventions::imm_fn`]、`[asm.reloc.<名>]` → [`IsaModel::reloc`]；
/// 因此生成器与校验只见内部表示（与 `[family.<名>]` → `templates` 同一手法）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsmSection {
    /// 伪指令（`[asm.pseudo.<名>]` 的 v21 新居）：表头 = 名字。
    #[serde(default)]
    pub pseudo: BTreeMap<String, PseudoBody>,
    /// 立即数修饰（`[asm.immfn.<名>]` 的 v21 新居）：表头 = 修饰名。
    #[serde(default)]
    pub immfn: BTreeMap<String, ImmFnBody>,
    /// 重定位（`[asm.reloc.<名>]` 的 v21 新居）：表头 = 重定位名。
    #[serde(default)]
    pub reloc: BTreeMap<String, RelocBody>,
}

/// 汇编器伪指令（`[asm.pseudo.<名>]`，v18 S3e）：汇编期的文本级多指令展开。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PseudoDef {
    /// 声明标识：非空、**唯一**即可（诊断与变体门用它；与 `asm` 的写法无关）。
    pub name: String,
    /// 书写模板（`li {rd}, {imm}`）：首段首词是**分派键**，`{名字}` 就是参数。
    pub asm: AsmList,
    /// 展开模板行（至少一行；`{参数}` 会被实参文本替换）。
    pub emit: Vec<String>,
    /// **只在给定参数取值下存在**（v19 V5）——见 [`variants_keep`]。
    #[serde(default)]
    pub only_variants: Option<VariantGate>,
}

/// `[pred.<名>]` — 派生谓词属性（v18 S3f）。
///
/// 给 `[[lower.<op>]]`/`树型匹配` 的 `when` 用一个**有名字的布尔属性**，值 = 1/0：
///
/// ```toml
/// [pred.<名>]
/// name = "is_64"
/// expr = { eq = ["rs1_width", 64] }
///
/// [[lower.<op>]]
/// op = "Iadd"
/// when = { eq = ["is_64", 1] }
/// ```
///
/// 规则：
///
/// - `expr` 就是普通的结构化谓词（与 `when` 同一套语法与校验）；
/// - 派生可以引用**别的派生**（解析期展开成基础属性上的表达式，故不是递归求值）；
/// - 名字不得与[核心属性](super::pred::PRED_ATTRS)重名（否则静默遮蔽）；
/// - 依赖属性缺失时该派生为**假**（与核心属性"未知即假"一致）。
///
/// 展开在解析期完成，下游（校验/生成）只看到基础属性上的谓词——生成器不改判定逻辑。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeriveDef {
    /// 属性名（`when` 里按此引用）。
    /// **内部载体**（v21 W10）：由 `[pred.<名>]` 的表头填，TOML 里不再写 `name`。
    #[serde(skip)]
    pub name: String,
    /// 谓词表达式（与 `[[lower.<op>]].when` 同语法）。
    pub expr: toml::Value,
}

/// `[asm.reloc.<名>]` — 重定位表项（v18 S3d，取代 `GlobalReloc` 枚举）。
///
/// 指令只写 `reloc = "<name>"` 引用本表；**语义是宿主契约**（有限、ISA 无关：
/// [`RelocSemantics`]），"这条指令把重定位值编进哪个槽"是本表的数据。
///
/// ```toml
/// [asm.reloc.<名>]
/// name = "abs64"                 # 指令引用：reloc = "abs64"
/// semantics = "absolute"         # 宿主语义（absolute / pc_relative）
/// slot = "imm64"                 # 绑定到哪个操作数槽（fixup 落点由它派生）
/// addend = 0                     # 可选：重定位值的链接期加减
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelocDef {
    /// 引用名（指令的 `reloc` 字段用它；全 ISA 唯一）。
    pub name: String,
    /// 宿主语义——有限集合，新增语义才需要宿主代码。
    pub semantics: RelocSemantics,
    /// 绑定的操作数槽（须是 `kind = "imm"` 的槽）。**略 = 仅命名**（label 槽外部
    /// 引用用，v27 M6-98）。
    #[serde(default)]
    pub operand: Option<String>,
    /// 重定位值的链接期加减（缺省 0）。
    #[serde(default)]
    pub addend: Option<i64>,
    /// **值变换**（v21 W8，可选）：`d = target − site + addend` 先过该 `[asm.immfn.<名>]`
    /// 的 `expr` 再进字段（riscv 的 hi/lo 走这条路，于是宿主补丁器可整条删除）。
    #[serde(default)]
    pub via: Option<String>,
    /// 见 [`RelocBody::width`]。
    #[serde(default)]
    pub width: Option<u32>,
    /// 见 [`RelocBody::fixup`]。
    #[serde(default)]
    pub fixup: Option<RelocFixup>,
}

/// 绝对重定位的 **fixup 落点**（v27 M6-112）。
///
/// - `slot`（缺省）：指令末尾该槽的字节区间——x86 `MOVABS_GLOBAL` 的 imm64；
/// - `inst`：指令**起始**（补丁宽度由 `width` 给）——A64 的 MOVW/MOVN 族，链接器
///   改写整条指令字里的 16 位立即数位段（R_AARCH64_MOVW_UABS_G0..G3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RelocFixup {
    /// 指令末尾该槽的字节区间（缺省）
    #[default]
    Slot,
    /// 指令起始（配合 `width`）
    Inst,
}

/// 重定位的**宿主语义**（与宿主 `RelocKind` 一一对应）。
///
/// - `absolute`：把符号的绝对地址写进本指令绑定的槽（fixup = 指令末尾该槽的
///   字节区间 ⇒ 槽宽即补丁宽度，如 x86 `MOVABS_GLOBAL` 的 imm64）；
/// - `pc_relative`：写 `目标 − 指令起始`（fixup = 指令起始；补丁宽度 = 指令字长）。
///   具体落到哪些位段由**该 ISA 的 reloc patcher** 决定（riscv 按 opcode 分写
///   hi20/lo12，arm64 写 imm26/imm19）——那是 ISA 数据之外唯一的宿主代码，
///   "新增语义才需要宿主代码"这条边界由本枚举守住。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelocSemantics {
    /// 绝对地址（宿主 `RelocKind::Absolute(槽字节数)`）。
    Absolute,
    /// PC 相对（宿主 `RelocKind::Relative(指令字长, 0)`）。
    PcRelative,
}

/// `[[override]]` 表项（v18 S7d）：`key` = 点分路径，`value` = 新值。
///
/// 与 `include` 一样属于**组合键**：loader 用它替换被包含文件里的旧行，
/// 合并文本里既没有 `[[override]]` 块、也没有旧行。模型登记只为 schema/文档一致。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverrideDef {
    /// 点分路径，如 `meta.version` / `conventions.cond.eq.code`。
    pub key: String,
    /// 新值（TOML 标量或数组；loader 渲染成 `key = <值>` 一行）。
    pub value: toml::Value,
}

/// 操作数使用：**DSL 声明的名字** + 槽 + 角色（`asm = "add {dst:r:out}, {src:r}"`）。
///
/// 名字是作者面唯一的事实源：它既是 `asm` 模板里的占位符名（`{dst}`），
/// 也是**生成的 `Inst` 变体字段名**（v18 S7d）。编码位置（位域名 / modrm 角色）
/// 另行派生，不再借用名字——历史实现把"位域名"直接当字段名，于是
/// `asm = "add {dst:r:out}, {src:r}"` 生成出 `Inst::Iadd { dst, src }`：
/// 作者写的名字在用户面**完全没有意义**。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperandUse {
    /// `ops` 里声明的操作数名（= `asm` 占位符名 = 生成字段名）。
    pub name: String,
    /// [operand.<名字>] 槽名。
    pub slot: String,
    /// 角色覆盖（缺省 "in"）。
    #[serde(default)]
    pub role: Option<OperandRole>,
}

// ──────────────────── [lower.<终结 op>] ────────────────────

/// **终结指令的 lowering 序列**（v21 W6）：`[lower.Br]` / `[lower.Jmp]` / `[lower.Ret]`。
///
/// 与 `[[lower.<op>]]` 分家的原因（实测）：分支的 `then`/`else` 块号只有终结层拿得到
/// （`dfg.term_branch(block)`），per-op 的规则路径没有这个上下文 ⇒ 分支/跳转/返回
/// 的序列写在终结层谱面里，由终结 lowering 消费。
///
/// `insts` 里的符号值除了既有占位符外，还可用 `{true}` / `{false}`（Br 的两个后继块号）
/// 与 `{target}`（Jmp 的目标块号）。
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct TermSeq {
    /// 指令序列（与 `[[lower.<op>]].insts` 同一套占位符/替换语义）。
    pub insts: Vec<String>,
    /// **返回形态条件**（v21 W6 乙）：终结规则按 **IR 语义** 分支 ✗。
    ///
    /// 只有 `[lower.Ret]` 需要它（`Jmp`/`Br` 的序列与返回值无关 ✗）。
    #[serde(default)]
    pub when: Option<RetWhen>,
    /// **多值返回的「整数分量」搬运模板**（v21 W6 乙 ✗）：对每个结果**重复一次** ✗，
    /// 里面的 `{retN}` = 第 k 个返回槽、`{retN_src}` = 第 k 个结果值 ✗。
    #[serde(default)]
    pub r#move: Option<Vec<String>>,
    /// **多值返回的「浮点分量」搬运模板**（同上 ✗）；按分量的**位宽**选规则 ✗
    /// （x86：32 位 `MOVSS` / 64 位 `MOVSD` ✗）。
    #[serde(default)]
    pub movef: Option<Vec<String>>,
}

/// `[lower.Ret].when` 的**数据化**条件（v21 W6 乙）。
///
/// **不是** `ret_kind = "int"|"f32"|"f64"` 那种枚举——那样把宽度写死了：f8/f16/f128、
/// i8…i128、任意宽度指针都无法表达，违背本库"**宽度是数据**"的纪律 ✗。
/// 这里四个键各说一件事，宽度是**任意整数**：
///
/// ```toml
/// [[lower.Ret]]
/// when = { bank = "fpr", width = 32 }      # 32 位浮点返回
/// insts = ["MOVSS {retf}, {retf_src}"]
///
/// [[lower.Ret]]
/// when = { bank = "gpr" }                   # 任意整数/指针宽度（不写 width ⇒ 不限）
/// insts = ["MOV_RM8_R64 {ret_src}, {ret}"]
/// ```
///
/// 规则**具体优先**：(条件键个数降, 声明序升 ✗)——写了 `width` 的赢过没写的 ✗，
/// 于是"一条通用 + 若干特例"是自然写法（x86 的 GPR 搬运靠 `gprx` 视图天然宽度无关 ✗，
/// 而 `MOVSS`/`MOVSD` 是两条指令 ⇒ 各写一条 ✗）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetWhen {
    /// 返回值所在的**寄存器银行**（IR 侧封闭集）：`"gpr"` | `"fpr"` | `"vec"`。
    #[serde(default)]
    pub bank: Option<String>,
    /// 返回值的**位宽**（数据，不是枚举）：任意正整数（8/16/32/64/128/…）。
    #[serde(default)]
    pub width: Option<u32>,
    /// 是否**按引用**返回（ABI 的 sret 形态）。
    #[serde(default)]
    pub by_ref: Option<bool>,
    /// 是否**多值**返回。
    #[serde(default)]
    pub multi: Option<bool>,
}

impl RetWhen {
    /// 条件里实际写了几个键（**具体度**，用于规则裁决 ✗）。
    pub fn specificity(&self) -> usize {
        [
            self.bank.is_some(),
            self.width.is_some(),
            self.by_ref.is_some(),
            self.multi.is_some(),
        ]
        .iter()
        .filter(|b| **b)
        .count()
    }

    /// 给诊断用的可读描述。
    pub fn describe(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(b) = &self.bank {
            parts.push(format!("bank = \"{b}\""));
        }
        if let Some(w) = self.width {
            parts.push(format!("width = {w}"));
        }
        if let Some(b) = self.by_ref {
            parts.push(format!("by_ref = {b}"));
        }
        if let Some(m) = self.multi {
            parts.push(format!("multi = {m}"));
        }
        if parts.is_empty() {
            "(空条件)".to_string()
        } else {
            parts.join(", ")
        }
    }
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

/// 参数化指令模板（v18 S2）：**一处声明 → N 条具体指令**，本 DSL 唯一的"指令分组"机制。
///
/// 取代 v17 的三套并行机制（`族变体（更早的机制）` / `别名清单（更早的机制）` / 早期 `[family.<名>]` 的平行
/// 参数表）——用户明确要求"只能保留一个，不然容易导致使用负担"。
///
/// - **行（`[family.<名>].rows`）是唯一的事实载体**：每行一条指令，键值都是 TOML 值
///   （可嵌套数组/表），不需要人工对齐多列平行列表；
/// - **`body` 是共享默认值**：行的同名字段覆盖它，表（如 `fields`/`modrm`）**递归合并**；
///   不给 `body` 就是"一组各自独立的指令"（原先 `别名清单（更早的机制）` 的场景）；
/// - **插值**：字符串可写 `{键}`（该行的键）与 `{inst}`（实例名），`{键.lower}` 取小写
///   （原先 `族变体（更早的机制）` 的"变体名小写即助记符"由此显式表达）；
///   **整串恰为一个占位符**时保留值的类型（`opcode = "{opcode}"` 仍是整数）；
/// - **`ref`**：行（或 `body`）上的**引用名**——多条指令共用一个 `ref` 即"多态引用"
///   （lowering/pattern/emit 行首可用，按操作数签名分派）；原先的 `别名清单（更早的机制）` 就是
///   "几条指令共用同一个 ref"。
///   **`[family.<名>]`**（v21 W5）：族名来自表键；`body`/`rows` 与 [`Template`] 同形。
///
/// 解析期降级：每个族展开成一条 `Template { name: <族名>, … }`，并让族名成为各行的
/// `group`（行里没显式写时）——"族名即多态引用名"。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FamilyDecl {
    /// 共享指令体（指令字段的默认值；可省略）。
    #[serde(default)]
    pub body: Option<toml::Table>,
    /// 行：每行一条指令实例（`inst` 必填，其余键即指令字段）。
    /// 与 `vary` **互斥**（写了 `vary` 就不需要 `rows`）。
    #[serde(default)]
    pub rows: Vec<TemplateRow>,
    ///   **`vary` 行表**（v21 W5）：与 `[[lower.<op>]].vary` **同一类型、同一 zip 语义**
    /// （`Lowering::zip_vary`）。约定：`name` 列表给每行的指令名 `inst`，其余键成为该行的字段。
    /// 与显式 `rows` **互斥**（同时给会报错）。
    #[serde(default)]
    pub vary: Option<BTreeMap<String, Vec<VaryValue>>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    /// 模板名（诊断用；缺省取首行的 `inst`）。
    #[serde(default)]
    pub name: Option<String>,
    /// 共享指令体（指令字段的默认值；可省略）。
    #[serde(default)]
    pub body: Option<toml::Table>,
    /// 行：每行一条指令实例（`inst` 必填，其余键即指令字段）。
    pub rows: Vec<TemplateRow>,
    /// 是否由 `[family.<名>]` 降级而来（v21 W5，内部字段）：诊断锚点据此打印
    /// `[family.X]`（源里真实存在的节），而不是内部载体名 `[family.<名>]`。
    #[serde(default, skip)]
    pub from_family: bool,
}

/// 模板的一行：`inst` = 实例名，其余键是**任意指令字段**（可含 `ref`）。
///
/// 故意**不** `deny_unknown_fields`：行键空间就是指令字段空间，由 `Instruction` 的反序列化
/// 拒绝拼错的键（错误消息点名哪一行/哪个实例）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TemplateRow {
    /// 实例名（进 `Inst` 枚举与指令表；全 ISA 唯一）。
    pub inst: String,
    /// 该行的指令字段。
    #[serde(flatten)]
    pub fields: toml::Table,
}

/// 表递归合并：`src` 覆盖 `dst`；两边都是表时递归，其它情况整体替换。
pub(crate) fn deep_merge(dst: &mut toml::Table, src: &toml::Table) {
    for (k, v) in src {
        match (dst.get_mut(k), v) {
            (Some(toml::Value::Table(d)), toml::Value::Table(s)) => deep_merge(d, s),
            _ => {
                dst.insert(k.clone(), v.clone());
            }
        }
    }
}

/// 值的文本形态（插值用）：字符串原样，其余用 TOML 文本。
fn value_text(v: &toml::Value) -> String {
    match v {
        toml::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// 把字符串里的 `{键}` / `{键.lower}` 换成该行的取值。
///
/// - **只替换"行里真有这个键"的占位符**：其余 `{…}` 原样保留（那是内层 DSL 的占位符，
///   如 `asm` 里的 `{rd}`/`{imm}`——由操作数校验负责它们的正确性）；
/// - 整串恰为一个占位符 ⇒ 直接返回该值（**保留类型**）；
/// - 否则做文本替换后继续递归（支持多个占位符与混合文本）。
fn subst(v: &toml::Value, vars: &toml::Table, path: &str) -> Result<toml::Value, String> {
    let _ = path;
    match v {
        toml::Value::String(s) => {
            let mut pos = 0usize;
            while let Some(rel_open) = s[pos..].find('{') {
                let open = pos + rel_open;
                // **按深度**找配对的 `}`：占位符可以**嵌套**（内联声明把"槽名本身是行键插值"
                // 写进模板，形如 `{src:{slot}}`）。取第一个 `}` 会把外层截成 `src:{slot`
                // ⇒ 内层的 `{slot}` 永远替换不到 ⇒ 校验报 `operand slot '{slot' is not declared`。
                let mut depth = 0i32;
                let mut close = None;
                for (i, c) in s[open..].char_indices() {
                    match c {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                close = Some(open + i);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let Some(close) = close else {
                    break;
                };
                let raw = &s[open + 1..close];
                let (key, lower) = match raw.strip_suffix(".lower") {
                    Some(k) => (k, true),
                    None => (raw, false),
                };
                if let Some(val) = vars.get(key) {
                    let resolved = if lower {
                        toml::Value::String(value_text(val).to_lowercase())
                    } else {
                        val.clone()
                    };
                    if open == 0 && close == s.len() - 1 {
                        return Ok(resolved);
                    }
                    let mut next = String::with_capacity(s.len());
                    next.push_str(&s[..open]);
                    next.push_str(&value_text(&resolved));
                    next.push_str(&s[close + 1..]);
                    return subst(&toml::Value::String(next), vars, path);
                }
                // 不是本行的键 ⇒ 可能是**内层**占位符的外层（`{src:{slot}}`）⇒ 进它内部继续找
                //（`pos = open + 1` 而不是 `close + 1`，否则内层被整块跳过）。
                pos = open + 1;
            }
            Ok(v.clone())
        }
        toml::Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(subst(it, vars, path)?);
            }
            Ok(toml::Value::Array(out))
        }
        toml::Value::Table(t) => {
            let mut out = toml::map::Map::new();
            for (k, val) in t {
                out.insert(k.clone(), subst(val, vars, path)?);
            }
            Ok(toml::Value::Table(out))
        }
        other => Ok(other.clone()),
    }
}

/// 收集值里引用的插值键（`{key}` / `{key.lower}`），递归进数组与表。
///
/// v22：占位符可以**嵌套**——`asm = "{mn} {dst:gprx:out}, {src:{slot}}"` 里的 `{slot}` 在
/// 外层占位符**内部**（这是内联声明把"槽名本身是行键插值"写进模板后的常态）。按**深度**
/// 逐层收集，否则 `slot` 会被漏掉，行键 `slot = "r8"` 就被当成指令字段而报
/// `unknown field`。
fn referenced_keys(v: &toml::Value, out: &mut std::collections::BTreeSet<String>) {
    match v {
        toml::Value::String(s) => {
            let mut stack: Vec<usize> = Vec::new();
            for (i, c) in s.char_indices() {
                match c {
                    '{' => stack.push(i),
                    '}' => {
                        if let Some(open) = stack.pop() {
                            let raw = s[open + 1..i].trim();
                            let key = raw.strip_suffix(".lower").unwrap_or(raw).trim();
                            if !key.is_empty() {
                                out.insert(key.to_string());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        toml::Value::Array(items) => {
            for it in items {
                referenced_keys(it, out);
            }
        }
        toml::Value::Table(t) => {
            for (_, val) in t {
                referenced_keys(val, out);
            }
        }
        _ => {}
    }
}

impl Template {
    /// 模板的展示名（诊断用）。
    pub fn label(&self, index: usize) -> String {
        self.name
            .clone()
            .or_else(|| self.rows.first().map(|r| r.inst.clone()))
            .unwrap_or_else(|| format!("#{index}"))
    }

    /// 展开为指令列表（每行一条）。
    ///
    /// 行键分三类（规则由 `body` 唯一决定）：
    ///
    /// - `body` 里**有**这个键 ⇒ 行值覆盖它（表递归合并）；
    /// - `body` 里**没有**、但 body 的字符串用 `{键}` 引用了它 ⇒ **纯参数**，
    ///   只参与插值、不进指令字段（如 `slot = "r64"`）；
    /// - 其余（body 没有、也没被引用）⇒ 当作**指令字段**（拼错会被 `Instruction`
    ///   的反序列化点名拒绝，例如把 `slot` 写成 `slott`）。
    pub fn expand(&self, index: usize) -> Result<Vec<Instruction>, String> {
        let label = self.label(index);
        // v21 W5：族降级来的载体锚到源里真实存在的 `[family.<名>]` 节（否则
        // `push_anchored` 找不到节、诊断行号退化成 1）。两种来源（族降级 / 直接
        // 声明）锚的是**同一个** `[family.<名>]` 节——v21 把族节名统一之后这里不再
        // 有分支（曾是 `[templates.<名>]` 对 `[family.<名>]`）。
        let path = format!("[family.{label}]");
        if self.rows.is_empty() {
            return Err(format!("{path}: rows 不能为空（至少要一行）"));
        }
        let body = self.body.clone().unwrap_or_default();
        let mut referenced = std::collections::BTreeSet::new();
        for (_, v) in &body {
            referenced_keys(v, &mut referenced);
        }
        let mut out = Vec::with_capacity(self.rows.len());
        for (r, row) in self.rows.iter().enumerate() {
            if row.inst.trim().is_empty() {
                return Err(format!("{path}: 第 {r} 行的 `inst` 不能为空"));
            }
            let mut table = body.clone();
            for (k, v) in &row.fields {
                if !body.contains_key(k) && referenced.contains(k) {
                    continue; // 纯参数：只参与插值
                }
                match (table.get_mut(k), v) {
                    (Some(toml::Value::Table(dst)), toml::Value::Table(src)) => {
                        deep_merge(dst, src)
                    }
                    _ => {
                        table.insert(k.clone(), v.clone());
                    }
                }
            }
            let mut vars = row.fields.clone();
            vars.insert("inst".to_string(), toml::Value::String(row.inst.clone()));
            for (_, v) in table.iter_mut() {
                *v = subst(v, &vars, &path)?;
            }
            // v21 W10：实例名不再经 TOML 的 `name` 键注入（`Instruction.name` 已是内部
            // 载体 ⇒ 写它会被 `deny_unknown_fields` 拒），反序列化后直接赋值。
            let mut inst: Instruction = toml::Value::Table(table)
                .try_into()
                .map_err(|e| format!("{path}: 行 '{name}' 的字段非法：{e}", name = row.inst))?;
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
/// 1. **名字是终结 op**（`Ret`/`Jmp`/`Br`/`Switch`/`Unreachable`/`Invoke` ✗）⇒
///    [`TermSeq`]（终结层序列 ✗，可用 `{true}`/`{false}`/`{target}` ✗）；
/// 2. **有 `match`** ⇒ [`Pattern`]（树型多指令匹配 ✗，名字是作者起的模式名 ✗）；
/// 3. **其余** ⇒ [`Lowering`]（op 规则 ✗，**名字就是 op 名** ✗）。
///
/// 两种非终结形态共用的键 ✗：`insts` / `when` / `priority`；只对 op 规则有意义的键 ✗：
/// `vary` / `temps` / `dispatch`；只对树模式有意义的键 ✗：`only_variants`（写在别的形态上
/// ⇒ 解析期报错 ✗）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LowerDecl {
    /// 匹配树（`"Fadd(Fmul(a,b),c)"`）；**有它 = 树模式**。
    #[serde(rename = "match", default)]
    pub r#match: Option<String>,
    /// 发射序列模板（三种形态共用；缺了 ⇒ 报错，因为没有东西可发）。
    pub insts: Vec<String>,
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
    #[serde(default)]
    pub r#move: Option<Vec<String>>,
    #[serde(default)]
    pub movef: Option<Vec<String>>,
}

/// `[lower.<名字>]` 里"名字是终结 op"的判定集合（与终结层一致 ✗）。
pub fn is_term_name(name: &str) -> bool {
    matches!(
        name,
        "Ret" | "Jmp" | "Br" | "Switch" | "Unreachable" | "Invoke"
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
    /// **`vary` 的 zip 语义**（v21 W5）：`[[lower.<op>]].vary` 与 `[family.<名>].vary`
    /// **共用这唯一一处实现**——校验（非空、各列表等长）后按下标 zip 成行，
    /// 返回"每行一列键 → 取值"。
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
    /// **zip 语义在 [`Lowering::zip_vary`]**（与 `family.vary` 共用，勿复制）。
    pub fn expand_vary(&self, pred_attrs: &[String]) -> Result<Vec<Lowering>, String> {
        let Some(vary) = &self.vary else {
            return Ok(vec![self.clone()]);
        };
        let path = format!("[[lower.{}]].vary", self.op.as_str());
        let zipped = Self::zip_vary(&path, vary)?;
        let mut out = Vec::with_capacity(zipped.len());
        for row in &zipped {
            let mut insts = self.insts.clone();
            let mut extra: Vec<toml::Value> = Vec::new();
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
                    extra.push(toml::Value::Table(
                        [(
                            "eq".to_string(),
                            toml::Value::Array(vec![
                                toml::Value::String(k.clone()),
                                toml::Value::Integer(iv),
                            ]),
                        )]
                        .into_iter()
                        .collect(),
                    ));
                }
            }
            let when = match (&self.when, extra.len()) {
                (base, 0) => base.clone(),
                (None, 1) => Some(extra.remove(0)),
                (base, _) => {
                    let mut all = Vec::with_capacity(extra.len() + 1);
                    if let Some(b) = base {
                        all.push(b.clone());
                    }
                    all.append(&mut extra);
                    Some(toml::Value::Table(
                        [("and".to_string(), toml::Value::Array(all))]
                            .into_iter()
                            .collect(),
                    ))
                }
            };
            out.push(Lowering {
                op: self.op.clone(),
                insts,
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
/// 由运行期从本模式 + fp_push_bytes + callee_saved 表**推导**（pipeline/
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

/// 帧布局配置（[machine.frame]）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AbiFrame {
    /// 栈指针寄存器名（"RSP"）。
    pub sp: String,
    /// 帧指针寄存器名（"RBP"；None = 无帧指针）。
    #[serde(default)]
    pub fp: Option<String>,
    /// 帧布局模式（见 [`LayoutMode`]；缺省 fp-outside）。
    #[serde(default)]
    pub layout: LayoutMode,
    /// prologue 在帧指针上方 push 的字节数（帧指针保存槽；x86 = 8）。
    #[serde(default)]
    pub fp_push_bytes: Option<u32>,
    /// @frame_alloc 的立即数取负（riscv `addi sp, sp, -N`：ADDI 是加法指令、
    /// 帧分配需负偏移；x86 用 SUB 语义不需要）。缺省 false。
    #[serde(default)]
    pub alloc_neg: bool,
    /// **栈探测**（v27 M6-78）：帧超过阈值时先逐页触摸再分配——Windows 上单条
    /// `sub rsp, 帧大小` 会**跳过 guard page**，首次深访栈即 AV（实测同一二进制随机崩）。
    /// 没有这个需求的谱不声明（其它平台不申报）。
    #[serde(default)]
    pub stack_probe: Option<StackProbe>,
}

/// `[machine.frame.stack_probe]`：序言里"分配前先探栈"的机器事实。
///
/// 生成器只按这里给的**指令名 + 字段**拼三条指令，不写死任何平台细节：
/// `sym_inst` 把探测函数地址装进 `sym_reg`（**绝对地址**，v27 M6-80 起不再用 rel32——
/// JIT 代码页与可执行文件可能相距远超 ±2GB，见 `WORKAROUNDS.md` `WA-51`），
/// `size_inst` 把帧大小放进 `size_reg`（win64 的 `__chkstk` 从 RAX 取分配量），
/// `call_reg_inst` 经寄存器间接调用。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StackProbe {
    /// 探测函数符号（x86_64-windows = `"__chkstk"`）。
    pub symbol: String,
    /// 触发阈值（字节）。缺省 4096（一页）。
    #[serde(default)]
    pub threshold: Option<u32>,
    /// 把符号**绝对地址**装进寄存器的指令（x86 = `"MOVABS_GLOBAL"`，带 `abs64` 重定位）。
    pub sym_inst: String,
    /// `sym_inst` 里接收符号地址的寄存器名（x86 = `"R11"`，调用者保存、入口未被占用）。
    pub sym_reg: String,
    /// 把帧大小放进寄存器的指令（x86 = `"MOV_REG_IMM64"`）。
    pub size_inst: String,
    /// `size_inst` 里接收帧大小的寄存器名（x86 = `"RAX"`）。
    pub size_reg: String,
    /// 寄存器间接调用指令（x86 = `"CALL_RM"`）。
    pub call_reg_inst: String,
    /// `call_reg_inst` 里承载调用目标的寄存器名（x86 = `"R11"`）。
    pub call_reg: String,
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

/// v21 W6 的安全闸：`[lower.*]` 目前接线并验证等价的是 `Jmp` / `Br` / `Ret`（整数返回 ✗）。
///
/// `Switch`/`Unreachable`/`Invoke` 还没接 ✗；`Ret` 的**浮点 / ≤16B 向量 / >16B sret / 多值**
/// 四种返回形态仍在生成器里（分片进行中 ✗，见执行清单 §8）——写了 `ret_kind = "float"` 之类
/// 目前**不会**被消费 ⇒ 这里也拒绝那些种类，避免"谱写了却静默不生效" ✗。
pub fn check_term_lowering_supported(m: &IsaModel) -> Result<(), String> {
    let Some(lower) = m.lower_terms.as_ref() else {
        return Ok(());
    };
    for (op, rules) in lower {
        if !matches!(op.as_str(), "Jmp" | "Br" | "Ret") {
            return Err(format!(
                "[lower.{op}]: 该终结 lowering 尚未支持（v21 W6 进行中）——已接线的有 \
                 `[lower.Jmp]`/`[lower.Br]`/`[lower.Ret]`（后者目前只有整数返回 ✗）"
            ));
        }
        if op == "Ret" {
            for r in rules {
                let Some(w) = &r.when else { continue };
                // 银行：IR 侧封闭集三选一（`vec` = 按值向量返回，**必须**配 `by_ref = false` ✗，
                // 否则会连 >16B 的 sret 形态一起匹配 ✗）。
                if let Some(b) = &w.bank
                    && !matches!(b.as_str(), "gpr" | "fpr" | "vec")
                {
                    return Err(format!(
                        "[lower.Ret].when.bank = \"{b}\": 未知银行（可用 gpr/fpr/vec ✗）"
                    ));
                }
                if w.bank.as_deref() == Some("vec") && w.by_ref.is_none() {
                    return Err(
                        "[lower.Ret].when.bank = \"vec\": 必须同时写 `by_ref`（`false` = 按值向量，\
                         `true` = >16B 的 sret 形态；后者还没下放 ✗）"
                            .to_string(),
                    );
                }
                // 按引用返回（sret）用 `by_ref = true` 表达，**只对 `vec` 银行有意义**
                // （`>16B` 向量的落点是隐藏指针 ✗）；写成别的银行的条件恒不成立 ⇒ 拒。
                if w.by_ref == Some(true) && w.bank.as_deref() != Some("vec") {
                    return Err(
                        "[lower.Ret].when.by_ref = true: 只对 `bank = \"vec\"`（>16B 向量按引用返回）\
                         有意义——别的银行的返回值不按引用 ✗"
                            .to_string(),
                    );
                }
                // 多值返回：逐分量搬运模板（`move` = 整数分量、`movef` = 浮点分量 ✗）
                // **必须给至少一个**，否则规则命中了却没有搬运可发 ✗。
                if w.multi == Some(true) && r.r#move.is_none() && r.movef.is_none() {
                    return Err(
                        "[lower.Ret].when.multi = true: 需要 `move`（整数分量）或 `movef`（浮点分量）\
                         的逐分量搬运模板——多值返回没有单一 `insts` 序列 ✗"
                            .to_string(),
                    );
                }
                if w.multi == Some(true) && w.by_ref == Some(true) {
                    return Err(
                        "[lower.Ret]: `multi = true` 与 `by_ref = true` 不能同时写（按引用返回是单值形态 ✗）"
                            .to_string(),
                    );
                }
            }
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

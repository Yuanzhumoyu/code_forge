//! ISA 根模型、元信息、`[machine]` 与 `[reg.*]` / `[codec.*]` 数据结构。
use super::*;

/// 不同变体的整数能力列表。必须覆盖所引用参数的整个声明域；不使用默认猜测。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntegerWidthsVariant {
    pub param: String,
    pub by: BTreeMap<i64, Vec<u16>>,
}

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
    /// 源语言汇编约束：寄存器载体、文本视图、可选子集和修饰符均属于目标声明。
    #[serde(default)]
    pub asm: BTreeMap<String, AsmRegisterClass>,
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
    /// 以及在超过最大位宽时按几个字拆分。缺省为空，仅允许汇编／解码用途。
    ///
    /// 这里只声明原生计算宽度，非原生位宽由 legalize 消除，不必逐一枚举。
    /// DSL 校验列表形态；宿主编译器另行检查其计算肢实现边界。
    #[serde(default)]
    pub int_widths: Vec<u16>,
    /// 参数化目标显式覆盖计算能力；默认档仍取 int_widths，不能由 xlen 名字猜测。
    #[serde(default)]
    pub int_widths_variant: Option<IntegerWidthsVariant>,

    /// **是否有原生进位/借位指令**（x86 `ADC/SBB`、AArch64 `ADCS/SBCS`）。
    /// `true` ⇒ 宽加/宽减优先用进位链；`false` ⇒ 用 `icmp` + `add` 组合。缺省 `false`。
    #[serde(default)]
    pub multiword_carry: bool,
    /// **整数值池类**（组名）。缺省 = 主 GPR 类。
    #[serde(default)]
    pub value_gpr: Option<String>,
    /// **浮点值池类**（具名组或显式 views）。缺省为主 FPR 类，未声明则 None。
    #[serde(default)]
    pub value_fpr: Option<String>,
    /// **帧形状**（`[machine.frame]`）：栈指针/帧指针寄存器名、帧布局模式、
    /// 帧指针保存槽字节数、帧分配立即数是否取负。
    /// 这些是"这台机器怎么建帧"，不是约定内容（保存谁、栈参数怎么排才是约定）。
    #[serde(default)]
    pub frame: Option<AbiFrame>,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AsmRegisterClass {
    pub carrier: String,
    pub spelling: String,
    /// 缺省等于载体位宽；受限子寄存器类可收窄，文本名字不参与类型容量判定。
    #[serde(default)]
    pub max_bits: Option<u16>,
    #[serde(default)]
    pub registers: Vec<String>,
    #[serde(default)]
    pub modifiers: BTreeMap<char, String>,
}

/// 显式 dispatch 将整个 lowering 序列实例化到同一个语义宽度。首条指令的族
/// 提供候选宽度；序列中其他重载族必须也有对应宽度，非重载指令保持原样。
/// 只替换完整行首标识符，避免 ADD 误匹配 ADDI；when 中已有宽度选择时不展开。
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
        // 首条指令只决定候选集合；序列中每个重载指令都必须使用同一档宽度。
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
        for (_, w) in list {
            let mut r = rule.clone();
            for line in &mut r.insts {
                let trimmed = line.trim_start();
                let Some(token) = trimmed.split_whitespace().next() else {
                    continue;
                };
                if token.starts_with('#') {
                    continue;
                }
                let family = name_to_ref.get(token).map(String::as_str).unwrap_or(token);
                let Some(variants) = cands.get(family) else {
                    continue;
                };
                let name = variants.iter().find(|(_, bits)| *bits == w).map(|(name, _)| name)
                    .ok_or_else(|| format!("lower.{} dispatch {disp_key}={w}: family `{family}` has no matching width", rule.op))?;
                *line = format!("{name}{}", &trimmed[token.len()..]);
            }
            // 把分派宽度约束合并进原有 `when` 表达式字符串
            let leaf = format!("{disp_key} == {w}");
            r.when = crate::dsl::pred::combine_and_str(r.when.as_ref(), &[leaf])?;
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
    /// （`sp`/`fp`/`layout`/`saved`/`alloc_neg`），免得出现
    /// "一半读新表、一半读旧表"的分裂。
    pub fn machine_frame(&self) -> Option<&AbiFrame> {
        self.machine.as_ref().and_then(|m| m.frame.as_ref())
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
    /// **通用任意 ISA 声明式可逆操作数编解码器**（`[codec.<名字>]`）。
    ///
    /// 通过双向位运算表达式（支持 `rotl`/`rotr`/`clz`/`ctz`/`popcnt`）把任意非均匀
    /// 立即数/掩码编码（如 AArch64 逻辑立即数、ARM32 旋转立即数、PowerPC 掩码）数据化。
    #[serde(default, rename = "codec")]
    pub codecs: BTreeMap<String, CodecDecl>,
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

    /// 指令族（`[family.<名>]`）：共享 ASM 宏与逐行变体，公共属性直接声明。
    /// 解析期**降级**成一条 [`Template`] 并展开为指令，代码生成无需知道 `family` 的存在。
    /// 族名**只用于组织与诊断**，不会自动成为指令的 `group`——多态引用要在指令/行上显式声明。
    #[serde(default, rename = "family")]
    pub families: Option<std::collections::BTreeMap<String, FamilyDecl>>,

    /// 参数化指令模板（**内部载体**，v21 W5 起不再是 TOML 面）。
    ///
    /// `[family.<名>]` 在解析期降级进这里，再展开为指令 + 别名。TOML 面是 `family`；
    /// 被挡在外面的是内部键 `templates` 本身（`serde(skip)`，写它会被未知键守卫拒绝）。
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
    /// 指令流有效字节序：`[encoding].inst_endian` 优先，缺省回退 `[meta].endian`。
    pub fn effective_inst_endian(&self) -> Endian {
        self.encoding.inst_endian.unwrap_or(self.meta.endian)
    }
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

    /// 前缀扫描表只读谱声明；未声明表示空表，没有隐式 ISA 规则。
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
    /// 只看谱声明的表：覆盖宽度要落到一个真实的 GPR 组上（`require_group`），
    /// 不能把某个已有后端的地址类隐式强加给新谱。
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

    /// 值池指向真实来源；允许无独立汇编名的显式视图，不借用同宽编码组。
    pub(crate) fn value_fpr_class(&self) -> Result<Option<RegClass>, String> {
        if let Some(name) = self.machine.as_ref().and_then(|m| m.value_fpr.as_deref()) {
            let class = name.parse::<RegClass>()?;
            if !super::register_alloc::sources(self)?.contains_key(&class) {
                return Err(format!(
                    "[machine].value_fpr = {name} has no declared physical view"
                ));
            }
            return Ok(Some(class));
        }
        self.main_fpr_class()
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

    /// 向量类字节档位由声明的组或 views 派生，不再隐式增加 XMM/YMM/ZMM 三档。
    pub(crate) fn vector_tiers(&self) -> Vec<u16> {
        self.meta.vector_tiers.clone().unwrap_or_else(|| {
            let mut tiers: Vec<_> = self
                .reg
                .iter()
                .flat_map(|(class, group)| std::iter::once(class).chain(&group.views))
                .filter_map(|class| match class {
                    RegClass::VEC(_) => Some(class.bytes()),
                    _ => None,
                })
                .collect();
            tiers.sort_unstable();
            tiers.dedup();
            tiers
        })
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
        // 名字解析可能早于拓扑校验；不能依赖后续校验挡住索引溢出。
        self.names_of(rc)?
            .into_iter()
            .enumerate()
            .map(|(i, n)| {
                u32::try_from(i)
                    .ok()
                    .and_then(|i| base.checked_add(i))
                    .map(|index| (n, index))
                    .ok_or_else(|| format!("[reg.{rc}].base_index: physical index overflow"))
            })
            .collect()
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
    /// **语法版本声明**（v28 P1-6，可选）：形如 `"v22"`。声明得比本工具链新 ⇒ 校验期报错
    /// （谱可能用了这里还不认识的语法）；声明得旧 ⇒ 合法——只要写法仍是现行语法，
    /// 遇到未知键时诊断会带上"谱声明 vNN、现行 v22"的对照提示。不写 = 不做任何推断。
    #[serde(default)]
    pub dsl: Option<String>,
    /// **参数化变体声明**（v19 V5）：参数名 → 允许取值集合。
    ///
    /// 传了 `params`（宏参数 `params = { xlen = 32 }` / CLI `--params xlen=32`）时：
    /// 每个参数都必须在**本表**里声明、取值必须落在声明域内；逐指令 / 模板行的
    /// `only_variants` 据此做**只读投影**（丢掉不匹配的条目）。
    #[serde(default)]
    pub variants: Option<BTreeMap<String, Vec<i64>>>,
    /// 根谱选择的默认变体；显式参数可覆盖，但二者都必须属于声明域。
    /// 共享编码文件不用指定发行目标，使用者也无需重复传 XLEN 等参数。
    #[serde(default)]
    pub variant_defaults: BTreeMap<String, i64>,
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
    /// 缺省从声明的向量视图派生。向量类型按字节数夹到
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
    /// 谱声明的开放式自定义寄存器类（任意 `<前缀><位宽>`，如 `cr4`、`addr24`、`pred16`、`acc40`）。
    Custom { id: u16, bits: u16 },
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
            RegClass::GPR(w)
            | RegClass::FPR(w)
            | RegClass::VEC(w)
            | RegClass::KReg(w)
            | RegClass::Custom { bits: w, .. } => *w,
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
        } else if let Some(rest) = s.strip_prefix("custom_") {
            // 序列化往返形式：`custom_<4位十六进制id>_<位宽>`。
            let (id_hex, bits_str) = rest
                .split_once('_')
                .ok_or_else(|| format!("invalid custom reg class '{s}'"))?;
            let id = u16::from_str_radix(id_hex, 16)
                .map_err(|e| format!("invalid custom reg class id in '{s}': {e}"))?;
            let bits: u16 = bits_str
                .parse()
                .map_err(|e: std::num::ParseIntError| e.to_string())?;
            if bits == 0 {
                return Err(format!("reg class width must be > 0 in '{s}'"));
            }
            Ok(RegClass::Custom { id, bits })
        } else {
            // v23 开放式寄存器类：接受任意 `<ascii前缀><正整数位宽>`（如 `cr4`、`addr24`、`pred16`）。
            let split = s
                .bytes()
                .rposition(|b| !b.is_ascii_digit())
                .map(|i| i + 1)
                .unwrap_or(0);
            if split == 0 || split == s.len() {
                return Err(format!("invalid reg class '{s}'"));
            }
            let prefix = &s[..split];
            let width_str = &s[split..];
            if !prefix
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic())
                || !prefix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return Err(format!("invalid reg class '{s}'"));
            }
            let bits: u16 = width_str
                .parse()
                .map_err(|e: std::num::ParseIntError| e.to_string())?;
            if bits == 0 {
                return Err(format!("reg class width must be > 0 in '{s}'"));
            }
            // FNV-1a 32-bit 折叠为确定性 16 位类 ID。
            let mut hash: u32 = 0x811c_9dc5;
            for b in prefix.as_bytes() {
                hash ^= u32::from(*b);
                hash = hash.wrapping_mul(0x0100_0193);
            }
            let id = ((hash >> 16) ^ (hash & 0xFFFF)) as u16;
            Ok(RegClass::Custom { id, bits })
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
            RegClass::Custom { id, bits } => write!(f, "custom_{:04x}_{}", id, bits),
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
            RegClass::Custom { id, bits } => {
                quote! { forge_ir::RegClass::Custom { id: #id, bits: #bits } }
            }
        };
        tokens.extend(class);
    }
}

/// 寄存器组。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegGroup {
    /// 同一组编码号可承载的其它值视图。无独立汇编名，存储位置沿用本组；
    /// 每个值类只能由一个组提供，不能按整数／浮点族隐式借用主组。
    #[serde(default)]
    pub views: Vec<RegClass>,
    /// 物理存储映射；缺省是此声明组自身的独立文件，不按 GPR/FPR 类别猜别名。
    #[serde(default)]
    pub storage: Option<RegisterStorage>,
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
    /// **进分配池的寄存器个数**（缺省 = 全组）。本组及 views 共享此能力上限；
    /// 0 表示仅供显式编码，不参与值分配。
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
    /// 开放式寄存器能力标签（如 `allocatable`/`value`/`address`/`predicate`/`flags`/`special`），
    /// 支持地址/数据寄存器分离架构（m68k）、显式条件码寄存器（PowerPC CR / s390x）与谓词寄存器。
    #[serde(default)]
    pub capabilities: Vec<RegCapability>,
    /// 若本组由更窄寄存器的相邻对组成（如 AVR 8 位对 → 16 位对、ARM 双字对），声明成员组名。
    #[serde(default)]
    pub pair_of: Option<String>,
}

/// 寄存器组能力标签（开放式寄存器拓扑描述）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegCapability {
    Allocatable,
    Value,
    Address,
    Predicate,
    Flags,
    Special,
}

/// 声明式可逆操作数编解码器（`[codec.<名字>]`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodecDecl {
    /// 编码后的目标位宽（位）。
    pub bits: u32,
    /// 可选编码合法性前置条件表达式（以 `val` 为输入，结果为 `bool`）。
    #[serde(default)]
    pub guard: Option<String>,
    /// 编码表达式：把源立即数 `val: u64` 映射为编码字段位模式 `u64`。
    pub encode: String,
    /// 解码表达式：把编码字段位模式 `raw: u64` 还原为源立即数 `i64`。
    pub decode: String,
    /// 可选解码合法性前置条件表达式（以 `raw: u64` 为输入，结果为 `bool`），
    /// 用于同 opcode 别名候选互斥或过滤非法位型。
    #[serde(default)]
    pub decode_guard: Option<String>,
    /// 可选生成期自测代表值（用于可编码集非连续区间的非线性编解码器）。
    #[serde(default)]
    pub sample: Option<i64>,
}

/// 同一个 file 与 index 标识同一物理资源；index 按组内序号递增，
/// 独立于 base_index 编码号。offset 是值在资源内的低有效位偏移。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterStorage {
    pub file: String,
    #[serde(default)]
    pub index: u32,
    #[serde(default)]
    pub offset: u32,
    /// 写入的半开位区间，缺省只写值区间；有清零扩展的视图必须显式扩大。
    #[serde(default)]
    pub write: Option<[u32; 2]>,
}

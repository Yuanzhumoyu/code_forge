//! Reg 枚举 / MachineInst / TargetEncoder / Decoder / Disassembler /
//! Assembler 生成（TargetMachine 集成层的一部分）。
//!
//! 从 `integration.rs` 拆分（原 236-1257 行）。复用父模块的 `InstInfo` 与
//! `shared::group_names`、model 类型。

use super::super::model::*;
use super::super::shared::group_names;
use super::InstInfo;
use super::machine_moves::gen_reg_move;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};

// ─────────────────────── Reg 枚举（物理寄存器）───────────────────────

/// 从 `[reg.*]` 生成物理寄存器枚举 + PhysReg impl + 默认值类常量。
/// 变体 = 全部寄存器组的全部寄存器名；物理编号 = 组内索引 + base_index
/// （多宽度视图组可 base_index=0 共享同一物理编号——x86 的 EAX/RAX 等）。
/// GPR 组按宽度降序排列（64 位主组在前），FPR 组在后。
pub(crate) fn gen_reg_enum(model: &IsaModel) -> Result<TokenStream, String> {
    // 收集 (组名, 寄存器名列表, base_index)
    let mut groups: Vec<(RegClass, Vec<String>, u32)> = Vec::new();
    for (reg_class, g) in &model.reg {
        let names = group_names(g)?;
        groups.push((*reg_class, names, g.base_index.unwrap_or(0)));
    }
    // GPR 在前（按宽度降序：64 → 32 → 16 → 8），FPR 在后（保持组序）
    groups.sort_by(|(a, ..), (b, ..)| a.cmp(b).reverse());

    let mut variants: Vec<syn::Ident> = Vec::new();
    let mut to_index_arms: Vec<TokenStream> = Vec::new();
    let mut class_arms: Vec<TokenStream> = Vec::new();
    let mut width_arms: Vec<TokenStream> = Vec::new();
    // from_index：GPR 区 → 主 GPR 视图；FPR 区 → 浮点视图。默认值类在下面
    // 用**元数据派生**（`IsaModel::main_gpr_class`/`main_fpr_class`），不在此处
    // 按"已声明组最宽"手推。
    for (reg_class, names, base) in &groups {
        for (i, n) in names.iter().enumerate() {
            let v = format_ident!("{n}");
            let idx = i as u32 + base;
            variants.push(v.clone());
            to_index_arms.push(quote! { Reg::#v => #idx });
            let (cls, width) = match reg_class {
                RegClass::GPR(w) => (quote! { forge_ir::RegClass::GPR(#w)}, w),
                RegClass::FPR(w) => (quote! { forge_ir::RegClass::FPR(#w)}, w),
                RegClass::VEC(w) => (quote! { forge_ir::RegClass::VEC(#w)}, w),
                RegClass::KReg(w) => (quote! { forge_ir::RegClass::KReg(#w)}, w),
                RegClass::Custom { id, bits } => (
                    quote! { forge_ir::RegClass::Custom { id: #id, bits: #bits } },
                    bits,
                ),
            };
            class_arms.push(quote! { Reg::#v => #cls });
            // 宽度（位）：opsize 推导与 decode 宽度视图用
            width_arms.push(quote! { Reg::#v => #width });
        }
    }
    // 主组 = **元数据派生**（`[meta]` 显式宽度键 > 最宽已声明组；缺 GPR 组
    // 即 Err）。历史实现取 `GPR(8).or(GPR(4)).unwrap_or(8)`——1 字节寄存器
    // ISA 两者都不存在，会拿到一个不存在的类（并让名字表全空）。
    let gpr_main = model.main_gpr_class()?;
    // 无 FPR 组（arm64/demo）= FPR(8)：`from_index` 的 FPR 视图按 FPR 区映射，
    // 不需要同名宽度组（历史 `unwrap_or(8)` 语义，保留）。
    let fpr_main = model.main_fpr_class()?.unwrap_or(RegClass::FPR(64));
    // 地址类 / 值池 / 栈槽单位 / 帧开销（全部元数据驱动，缺组即 Err）。
    let addr_class = model.addr_class()?;
    let value_gpr = model.value_gpr_class()?;
    // 必须与可分配类表同源；只声明窄浮点文件时，值类不能越过其容量。
    let value_fpr = model.value_fpr_class()?.unwrap_or(fpr_main);
    let slot_bytes = model.slot_bytes()?;
    let vector_tiers = model.vector_tiers();
    let n_tiers = vector_tiers.len();
    // 浮点值池是否存在；向量能力由显式向量视图独立提供，不借用此门槛。
    let has_fp_file = model.main_fpr_class()?.is_some();
    let fpr_pool_opt: Option<RegClass> = if has_fp_file { Some(value_fpr) } else { None };
    let fpr_pool_toks = match fpr_pool_opt {
        Some(c) => quote! { Some(#c) },
        None => quote! { None },
    };
    // `[types]` 显式映射（B2）：类型 → 类的 ISA 数据。生成 `__TYPE_MAP` 常量，
    // `class_for_type` 先查它（显式条目**优先于**通用值池规则），`type_map()`
    // 让 lowering 的 `reg_class_for` 也走同一份数据。
    let mut type_map_entries: Vec<TokenStream> = Vec::new();
    for (ty, target) in model.explicit_type_map()? {
        let Some(rc) = target else {
            continue; // 显式 unsupported：不进映射表（由值池门返回 None）
        };
        let ident = crate::dsl::model::type_id_ident(&ty)
            .ok_or_else(|| format!("[types].{ty}: 未知类型名"))?;
        let tid = format_ident!("{ident}");
        type_map_entries.push(quote! { (forge_ir::TypeId::#tid, #rc) });
    }
    let n_type_map = type_map_entries.len();

    // 默认值类：主 GPR 组宽度 / FPR 组宽度
    let gpr_class = quote! { #gpr_main };
    let fpr_class = quote! { #fpr_main };
    let addr_toks = quote! { #addr_class };
    // 地址尺寸覆盖（`[conventions.prefix_scan]` 的 `addr32`/`addr16` 效果，x86 = 0x67）：
    // 只在变长（prefix_scan）ISA 上有意义。缺省地址类之外再给出**覆盖地址类**，
    // 编解码两侧据此换 base/index 的宽度（`[eax]` ≠ `[rax]`）。
    let addr_ovr_class = if model.is_prefix_scan() {
        match model.addr_size_override()? {
            // `addr_size_override` 返回的第二个值是**字节**宽（前缀语义都是字节），
            // 而组名/payload 是位 ⇒ 这里 ×8 换算。
            Some((_, bytes)) => Some(
                model.require_group(RegClass::GPR(bytes.saturating_mul(8)), "地址尺寸覆盖前缀")?,
            ),
            None => None,
        }
    } else {
        None
    };
    let addr_classes_toks = match addr_ovr_class {
        Some(ovr) => quote! {
            /// 地址尺寸覆盖前缀选中的**地址类**（宽度 = 覆盖宽度的 GPR 组）。
            pub(crate) const __ADDR_CLASS_OVR: forge_ir::RegClass = #ovr;
            /// 内存 base/index 可用的地址类：缺省地址类 + 覆盖地址类。
            pub(crate) const __ADDR_CLASSES: &[forge_ir::RegClass] = &[#addr_toks, #ovr];
        },
        None => quote! {
            /// 内存 base/index 可用的地址类（本 ISA 没有地址尺寸覆盖 ⇒ 只有缺省）。
            pub(crate) const __ADDR_CLASSES: &[forge_ir::RegClass] = &[#addr_toks];
        },
    };
    let value_gpr_toks = quote! { #value_gpr };
    let value_fpr_toks = quote! { #value_fpr };

    // from_index_grp：按组名 + 索引构造 Reg（decode 宽度视图 / assemble 组视图）。
    // 覆盖全部组（含宽度视图组 gpr8/16/32/64 与浮点组）。
    let mut grp_arms: Vec<TokenStream> = Vec::new();
    for (reg_class, names, base) in &groups {
        let gname_lit = syn::LitStr::new(&reg_class.to_string(), proc_macro2::Span::call_site());
        let mut idx_arms: Vec<TokenStream> = Vec::new();
        let mut fb: Option<syn::Ident> = None;
        for (i, n) in names.iter().enumerate() {
            let v = format_ident!("{n}");
            let idx = i as u32 + base;
            idx_arms.push(quote! { #idx => Reg::#v });
            if fb.is_none() {
                fb = Some(v);
            }
        }
        // 组内索引越界兜底 = 该组首个寄存器（组名由 TOML 决定，**不写死 x86
        // 的 "RAX"**；组为空由 `group_names` 在生成期报错，这里到不了）。
        let Some(fb) = fb else {
            return Err(format!(
                "[reg.{reg_class}]: 组内没有寄存器名——无法生成 from_index_grp 兜底"
            ));
        };
        grp_arms.push(quote! {
            #gname_lit => match idx { #(#idx_arms,)* _ => Reg::#fb }
        });
    }

    Ok(quote! {
        /// 默认整数值类（lowering 中 alloc_xreg 的默认目标类；元数据驱动）。
        pub(crate) const __DEFAULT_GPR_CLASS: forge_ir::RegClass = #gpr_class;
        /// 默认浮点值类（ABI/SSE 占位基准）。
        pub(crate) const __DEFAULT_FPR_CLASS: forge_ir::RegClass = #fpr_class;
        /// 地址/指针类（MemRef base/index、`lea`、sp/fp、帧地址）。
        pub(crate) const __ADDR_CLASS: forge_ir::RegClass = #addr_toks;
        #addr_classes_toks
        /// 宿主整数值寄存器池类（值 XReg/零值/临时 vreg）。
        pub(crate) const __VALUE_GPR_CLASS: forge_ir::RegClass = #value_gpr_toks;
        /// 宿主浮点值寄存器池类（f64 值池宽；≠ `__DEFAULT_FPR_CLASS`）。
        pub(crate) const __VALUE_FPR_CLASS: forge_ir::RegClass = #value_fpr_toks;
        /// 浮点值池（**None = 本 ISA 未声明任何浮点寄存器组**）：
        /// 值池门据此拒绝 FPR 类型；VEC 使用独立的向量能力声明。
        pub(crate) const __VALUE_FPR_POOL: Option<forge_ir::RegClass> = #fpr_pool_toks;
        /// ABI 栈槽单位（字节）。
        pub(crate) const __SLOT_BYTES: u16 = #slot_bytes;
        /// 向量类字节档位（升序；`TargetRegInfo::vector_tiers`）。
        pub(crate) const __VECTOR_TIERS: [u16; #n_tiers] = [#(#vector_tiers),*];
        /// `[types]` 显式类型→类映射（B2；空 = 全部走通用值池规则）。
        pub(crate) const __TYPE_MAP: [(forge_ir::TypeId, forge_ir::RegClass); #n_type_map] =
            [#(#type_map_entries),*];

        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Reg { #(#variants),* }

        impl forge_ir::PhysReg for Reg {
            fn to_index(self) -> u32 {
                match self { #(#to_index_arms,)* }
            }
            fn from_index(idx: u32, class: forge_ir::RegClass) -> Self {
                <Self as TryFrom<RegRef>>::try_from(RegRef::new(class,idx)).unwrap()
            }
            fn class(self) -> forge_ir::RegClass {
                match self { #(#class_arms,)* }
            }
            /// 寄存器宽度（位）：opsize 前缀推导与 decode 宽度视图选择。
            fn width(self) -> u16 {
                match self { #(#width_arms,)* }
            }
        }
    })
}

// ─────────────────────── MachineInst impl ───────────────────────

pub(crate) fn gen_machine_inst(
    infos: &[InstInfo],
    model: &IsaModel,
) -> Result<TokenStream, String> {
    // v18 S8a：8 个"每指令一条臂"的方法 → **一行形状表** + 两个紧凑字段访问器。
    // 见 `__Shape`：`uses`/`defs`（Reg 字段序号）、`def_reuse`（def 的 ReuseInput 目标）、
    // `n_regs`（Reg 字段个数，= reg_field/settable 的域）、`classes`（每 Reg 字段的
    // 槽类索引：0 = 多类槽用运行期 class，n = `__SLOT_CLASSES[n-1]`）、
    // `effects`（effect 序列索引，0xFF = 空）。
    let mut shape_rows: Vec<TokenStream> = Vec::new();
    let mut shape_index_arms: Vec<TokenStream> = Vec::new();
    let mut reg_slot_arms: Vec<TokenStream> = Vec::new();
    let mut set_reg_slot_arms: Vec<TokenStream> = Vec::new();
    // 去重的槽类表（`__SLOT_CLASSES`）与 effect 序列表（`__EFFECT_SETS`）。
    let mut slot_classes: Vec<TokenStream> = Vec::new();
    let mut slot_class_texts: Vec<String> = Vec::new();
    let mut effect_sets: Vec<TokenStream> = Vec::new();
    let mut effect_set_texts: Vec<String> = Vec::new();
    let mut branch_arms = Vec::new();
    // `is_unconditional_branch`：effects 含 `Jump` **且不含** `Branch` 的指令。
    let mut uncond_arms: Vec<TokenStream> = Vec::new();
    let mut call_arms = Vec::new();
    let mut ret_arms = Vec::new();
    let mut move_arms = Vec::new();
    let mut branch_targets_arms = Vec::new();
    let mut implicit_arms: Vec<TokenStream> = Vec::new();
    let mut feature_arms: Vec<TokenStream> = Vec::new();
    // 隐式写按全部声明的物理视图解析，保留类与编号，不局限于主 GPR。

    for info in infos {
        let vn = &info.vn;
        if !info.inst.requires.is_empty() {
            let features = &info.inst.requires;
            feature_arms.push(quote! { Inst::#vn { .. } => &[#(#features),*] });
        }
        // effect 标签（本循环多处用：is_branch/is_call/is_ret/effects/is_move）
        let eff = &info.inst.effect;
        // clobbers：指令隐式破坏的物理寄存器（cqo 的 RDX、idiv 的
        // RAX/RDX）→ MachineInst::clobbers（regalloc 在本指令点避开）。
        // 名字解析 **fail-closed**：解析不到即生成期报错。
        {
            let mut registers = super::label_sequence::clobbers(info, infos, model)?;
            for r in info.inst.clobbers.as_deref().unwrap_or(&[]) {
                let (class, idx) = crate::dsl::register_alloc::named(model, r)
                    .map_err(|e| format!("[inst.{}].clobbers: {e}", info.inst.name))?;
                if !registers.contains(&(class, idx)) {
                    registers.push((class, idx));
                }
            }
            let entries: Vec<TokenStream> = registers
                .iter()
                .map(|(class, idx)| quote! { forge_ir::RegClobber::all(#idx, #class) })
                .collect();
            if !entries.is_empty() {
                implicit_arms.push(quote! { Inst::#vn { .. } => {
                    const CLOBBERS: &[forge_ir::RegClobber] = &[#(#entries),*];
                    CLOBBERS
                } });
            }
        }

        // Reg 操作数按操作数序收集角色（操作数级 role 优先，缺省 In）。
        // `reg_field` 序号 = 该变体 Reg 操作数的位置序（lowering 同序 map_reg_field），
        // 因此 uses/defs 存的是**序号**（不是字段名），访问器再按序号取字段值。
        let mut use_idxs: Vec<u8> = Vec::new();
        let mut def_idxs: Vec<u8> = Vec::new();
        let mut reg_fields: Vec<(usize, &syn::Ident, &OperandSlot)> = Vec::new();
        let mut reg_field_names: Vec<&str> = Vec::new();
        let mut mem_fields: Vec<&syn::Ident> = Vec::new();
        for (op_name, fid, slot, role) in info.operands.iter() {
            if slot.kind == OperandKind::Reg {
                let idx = reg_fields.len();
                match role {
                    OperandRole::In => use_idxs.push(idx as u8),
                    OperandRole::Out => def_idxs.push(idx as u8),
                    OperandRole::InOut => {
                        use_idxs.push(idx as u8);
                        def_idxs.push(idx as u8);
                    }
                }
                reg_fields.push((idx, fid, slot));
                reg_field_names.push(op_name.as_str());
            } else if slot.kind == OperandKind::Mem {
                mem_fields.push(fid);
            }
        }
        let n_plain_regs = reg_fields.len();
        let n_regs = n_plain_regs + mem_fields.len() * 2;
        let fids: Vec<&syn::Ident> = reg_fields.iter().map(|(_, f, _)| *f).collect();
        // def 的 ReuseInput：优先采用显式声明的 `tied = [["dst", "src"]]`，
        // 否则 InOut 字段复用它在 use 列表里的位置（两地址指令）。
        let def_reuse: Vec<u8> = def_idxs
            .iter()
            .map(|d| {
                let dst_name = reg_field_names[*d as usize];
                if let Some((_, src_name)) = info.inst.tied.iter().find(|(dn, _)| dn == dst_name)
                    && let Some(src_field) = reg_field_names.iter().position(|n| n == src_name)
                    && let Some(use_pos) =
                        use_idxs.iter().position(|u| usize::from(*u) == src_field)
                {
                    return use_pos as u8;
                }
                use_idxs
                    .iter()
                    .position(|u| u == d)
                    .map(|p| p as u8)
                    .unwrap_or(0xFF)
            })
            .collect();
        // 每 Reg 字段的槽类编码：单类槽 → 索引+1；多类槽（class=None）→ 0。
        let mut class_codes: Vec<u8> = Vec::with_capacity(n_regs);
        for (_, _, slot) in &reg_fields {
            match slot.class() {
                Some(_) => {
                    let expr = super::reg_class_expr(slot);
                    let text = expr.to_string();
                    let idx = match slot_class_texts.iter().position(|x| *x == text) {
                        Some(i) => i,
                        None => {
                            slot_classes.push(super::reg_class_expr(slot));
                            slot_class_texts.push(text);
                            slot_classes.len() - 1
                        }
                    };
                    class_codes.push(idx as u8 + 1);
                }
                None => class_codes.push(0),
            }
        }
        // 每个 MemRef 字段的 base/index 子槽使用目标地址类（`__ADDR_CLASS`）。
        let mut mem_use_idxs: Vec<u8> = Vec::with_capacity(mem_fields.len() * 2);
        if !mem_fields.is_empty() {
            let addr_expr = quote! { __ADDR_CLASS };
            let addr_text = addr_expr.to_string();
            let addr_code = match slot_class_texts.iter().position(|x| *x == addr_text) {
                Some(i) => i as u8 + 1,
                None => {
                    slot_classes.push(addr_expr);
                    slot_class_texts.push(addr_text);
                    slot_classes.len() as u8
                }
            };
            for k in 0..mem_fields.len() {
                let base_idx = (n_plain_regs + k * 2) as u8;
                let index_idx = base_idx + 1;
                mem_use_idxs.push(base_idx);
                mem_use_idxs.push(index_idx);
                class_codes.push(addr_code);
                class_codes.push(addr_code);
            }
        }

        // effects：按 TOML 声明序取 effect 序列（0xFF = 空），同序去重。
        let eff_kinds: Vec<TokenStream> = eff
            .iter()
            .map(|e| match e {
                Effect::Pure | Effect::Move => quote! { crate::prelude::EffectKind::Pure },
                Effect::Read => quote! { crate::prelude::EffectKind::Read },
                Effect::Write => quote! { crate::prelude::EffectKind::Write },
                Effect::Branch => quote! { crate::prelude::EffectKind::Branch },
                Effect::Jump => quote! { crate::prelude::EffectKind::Jump },
                Effect::Call => quote! { crate::prelude::EffectKind::Call },
                Effect::Ret => quote! { crate::prelude::EffectKind::Ret },
                Effect::Trap => quote! { crate::prelude::EffectKind::Trap },
            })
            .collect();
        let eff_idx: u8 = if eff_kinds.is_empty() {
            0xFF
        } else {
            let text = quote! { #(#eff_kinds),* }.to_string();
            match effect_set_texts.iter().position(|x| *x == text) {
                Some(i) => i as u8,
                None => {
                    effect_sets.push(quote! { &[#(#eff_kinds),*] });
                    effect_set_texts.push(text);
                    (effect_sets.len() - 1) as u8
                }
            }
        };

        // 形状行 + 两个字段访问器（`[f1, f2][i]`：Reg 字段序 = reg_field 序号）。
        let uses_lit = use_idxs
            .iter()
            .map(|i| proc_macro2::Literal::u8_unsuffixed(*i));
        let defs_lit = def_idxs
            .iter()
            .map(|i| proc_macro2::Literal::u8_unsuffixed(*i));
        let reuse_lit = def_reuse
            .iter()
            .map(|i| proc_macro2::Literal::u8_unsuffixed(*i));
        let cls_lit = class_codes
            .iter()
            .map(|i| proc_macro2::Literal::u8_unsuffixed(*i));
        let mem_uses_lit = mem_use_idxs
            .iter()
            .map(|i| proc_macro2::Literal::u8_unsuffixed(*i));
        let mut rewrite_slots: Vec<TokenStream> = reg_fields
            .iter()
            .map(|(_, _, slot)| {
                let classes = slot.classes().unwrap_or_default();
                let accepts = super::register_encoding::accepts_expr(slot, quote! { reg });
                quote! { (&[#(#classes),*], |reg: Reg| #accepts) }
            })
            .collect();
        for _ in 0..mem_fields.len() {
            // MemRef 的 base / index 子槽均接受目标地址类寄存器。
            rewrite_slots.push(quote! { (&[__ADDR_CLASS], |_reg: Reg| true) });
            rewrite_slots.push(quote! { (&[__ADDR_CLASS], |_reg: Reg| true) });
        }
        let n_regs_lit = proc_macro2::Literal::u8_unsuffixed(n_regs as u8);
        let eff_lit = proc_macro2::Literal::u8_unsuffixed(eff_idx);
        let def_flag_groups: Vec<&str> = info
            .inst
            .flags
            .as_ref()
            .map(|f| f.defs.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let use_flag_groups: Vec<&str> = info
            .inst
            .flags
            .as_ref()
            .map(|f| f.uses.iter().map(String::as_str).collect())
            .unwrap_or_default();
        shape_rows.push(quote! {
            __Shape {
                uses: &[#(#uses_lit),*],
                mem_uses: &[#(#mem_uses_lit),*],
                defs: &[#(#defs_lit),*],
                def_reuse: &[#(#reuse_lit),*],
                n_regs: #n_regs_lit,
                classes: &[#(#cls_lit),*],
                rewrite_slots: &[#(#rewrite_slots),*],
                effects: #eff_lit,
                def_flag_groups: &[#(#def_flag_groups),*],
                use_flag_groups: &[#(#use_flag_groups),*],
            }
        });
        let row_idx = shape_rows.len() - 1;
        shape_index_arms.push(quote! { Inst::#vn { .. } => #row_idx });
        if reg_fields.is_empty() && mem_fields.is_empty() {
            reg_slot_arms.push(quote! { Inst::#vn { .. } => None });
            set_reg_slot_arms.push(quote! { Inst::#vn { .. } => false });
        } else if mem_fields.is_empty() {
            // 字段名来自用户，局部绑定单独命名，避免 reg/i 等字段遮蔽参数。
            let locals: Vec<_> = (0..fids.len())
                .map(|n| format_ident!("__field_{n}"))
                .collect();
            // 注意两层解引用：`&self` 上的匹配让 `fid` 绑定成 `&Reg`，
            // 于是 `[fid, …]` 是 `[&Reg; n]`，`.get(i)` 给 `Option<&&Reg>`，
            // 两次 `.copied()` 才回到 `Option<Reg>`。
            reg_slot_arms.push(
                quote! { Inst::#vn { #(#fids: #locals),*, .. } => [#(#locals),*].get(i).copied().copied() },
            );
            // 可写侧**不能**返回 `Option<&mut Reg>`：`[fid, …]` 是临时数组，
            // 从它里面取出的 `&mut Reg` 生命周期被绑定到该临时值（E0515）。
            // 改成"就地写入 + 报告是否命中"，写动作发生在数组存活期内。
            set_reg_slot_arms.push(
                quote! { Inst::#vn { #(#fids: #locals),*, .. } => match [#(#locals),*].get_mut(i) {
                    Some(r) => { **r = reg; true }
                    None => false,
                } },
            );
        } else {
            // 同时包含 Reg 字段与 MemRef 字段：前 `n_plain_regs` 为普通 Reg，
            // 其后每对 `(base, index)` 对应一个 MemRef 字段的基址与变址寄存器。
            let locals: Vec<_> = (0..fids.len())
                .map(|n| format_ident!("__field_{n}"))
                .collect();
            let mem_locals: Vec<_> = (0..mem_fields.len())
                .map(|n| format_ident!("__mem_{n}"))
                .collect();
            let mut get_arms: Vec<TokenStream> = Vec::new();
            let mut set_arms: Vec<TokenStream> = Vec::new();
            for (idx, loc) in locals.iter().enumerate() {
                get_arms.push(quote! { #idx => Some(*#loc) });
                set_arms.push(quote! { #idx => { *#loc = reg; true } });
            }
            for (k, mloc) in mem_locals.iter().enumerate() {
                let base_i = n_plain_regs + k * 2;
                let index_i = base_i + 1;
                get_arms.push(quote! { #base_i => #mloc.base });
                get_arms.push(quote! { #index_i => #mloc.index });
                set_arms.push(quote! { #base_i => { #mloc.base = Some(reg); true } });
                set_arms.push(quote! { #index_i => { #mloc.index = Some(reg); true } });
            }
            reg_slot_arms.push(quote! {
                Inst::#vn { #(#fids: #locals,)* #(#mem_fields: #mem_locals,)* .. } => match i {
                    #(#get_arms,)*
                    _ => None,
                }
            });
            set_reg_slot_arms.push(quote! {
                Inst::#vn { #(#fids: #locals,)* #(#mem_fields: #mem_locals,)* .. } => match i {
                    #(#set_arms,)*
                    _ => false,
                }
            });
        }

        // effect → is_branch/is_call/is_ret/effects
        let is_jumpy = |e: &&Effect| matches!(e, Effect::Branch | Effect::Jump);
        if eff.iter().any(|e| is_jumpy(&e)) {
            branch_arms.push(quote! { Inst::#vn { .. } => true });
        }
        // 无条件跳转 = 含 `Jump`、不含 `Branch`。跨块 CFG 用它决定要不要加
        // "顺序落下"的边（见 `MachineInst::is_unconditional_branch` 的说明）。
        if eff.contains(&Effect::Jump) && !eff.contains(&Effect::Branch) {
            uncond_arms.push(quote! { Inst::#vn { .. } => true });
        }
        if eff.contains(&Effect::Call) {
            call_arms.push(quote! { Inst::#vn { .. } => true });
        }
        if eff.contains(&Effect::Ret) {
            ret_arms.push(quote! { Inst::#vn { .. } => true });
        }
        // branch_targets：effect Branch/Jump 且有 Label 槽 → 提取为 Block
        if eff.iter().any(|e| is_jumpy(&e))
            && let Some(fid) = info
                .operands
                .iter()
                .find(|(_, _, s, _)| s.kind == OperandKind::Label)
                .map(|(_, fid, _, _)| fid)
        {
            branch_targets_arms.push(quote! {
                Inst::#vn { #fid, .. } => smallvec::smallvec![crate::prelude::Block::new(*#fid as u32)]
            });
        }
        // is_move：effect 含 "Move"（纯寄存器移动，TOML 显式声明）且
        // 1 def + 1 use。**删除指令名前缀启发式**（MOV_/MOVR）——语义由
        // effect 标签表达，与指令名解耦（LLVM TableGen flags 同思路）。
        let is_move_decl = eff.contains(&Effect::Move);
        if is_move_decl && def_idxs.len() == 1 && use_idxs.len() == 1 {
            let d = fids[usize::from(def_idxs[0])];
            let u = fids[usize::from(use_idxs[0])];
            if d != u {
                move_arms.push(
                    quote! { Inst::#vn { #d, #u, .. } => Some((#d.to_index(), #u.to_index())) },
                );
            }
        }
    }

    // `Inst::Raw` 用一行空形状（表尾）。
    shape_rows.push(quote! {
        __Shape {
            uses: &[], mem_uses: &[], defs: &[], def_reuse: &[], n_regs: 0, classes: &[], rewrite_slots: &[], effects: 0xFF,
                def_flag_groups: &[], use_flag_groups: &[],
        }
    });
    let raw_row = shape_rows.len() - 1;
    shape_index_arms.push(quote! { Inst::Raw(_) => #raw_row });
    shape_index_arms.push(quote! { Inst::FixedSequence(_) => #raw_row });
    reg_slot_arms.push(quote! { Inst::Raw(_) => None });
    reg_slot_arms.push(quote! { Inst::FixedSequence(_) => None });
    set_reg_slot_arms.push(quote! { Inst::Raw(_) => false });
    set_reg_slot_arms.push(quote! { Inst::FixedSequence(_) => false });

    let reg_move_body = gen_reg_move(infos)?;
    let move_helpers = super::machine_moves::helpers();

    Ok(quote! {
        #move_helpers
        /// 每条指令的**形状**（v18 S8a）：uses/defs/reg_field/约束/effect 的单一事实源。
        ///
        /// 此前 8 个方法各自生成一套"每指令一条臂"的 match（x86 合计 ~185 KB）；
        /// 现在只有这一张表 + 两个字段访问器，方法是通用循环。
        #[derive(Clone, Copy)]
        pub(crate) struct __Shape {
            /// Reg 字段序号（use 角色），按字段序。
            pub uses: &'static [u8],
            /// MemRef 的 `(base, index)` 子槽序号（运行期非 None 时作为 Use 暴露）。
            pub mem_uses: &'static [u8],
            /// Reg 字段序号（def 角色），按字段序。
            pub defs: &'static [u8],
            /// 与 `defs` 等长：0xFF = `OperandConstraint::Any`，否则 = 复用的 use 位置。
            pub def_reuse: &'static [u8],
            /// Reg 字段个数（= `reg_field`/`is_reg_field_settable` 的域）。
            /// 可改写性只由这里决定：非 Reg 字段（立即数/内存/标签）不可改写，
            /// regalloc 对落在不可改写字段上的 spilled def 是 fail-closed 报错（WA-40）。
            pub n_regs: u8,
            /// 与 Reg 字段序等长：0 = 多类槽（用运行期 class），n = `__SLOT_CLASSES[n-1]`。
            pub classes: &'static [u8],
            /// 物理回填共用操作数编码准入表，不以同号寄存器猜测另一种视图。
            pub rewrite_slots: &'static [(&'static [forge_ir::RegClass], fn(Reg) -> bool)],
            /// `__EFFECT_SETS` 下标（0xFF = 无 effect）。
            pub effects: u8,
            /// 指令隐式写入的条件标志组列表（如 `["EFLAGS"]` / `["CR0"]`）。
            pub def_flag_groups: &'static [&'static str],
            /// 指令隐式读取的条件标志组列表（如 `["EFLAGS"]` / `["CR1"]`）。
            pub use_flag_groups: &'static [&'static str],
        }
        static __SHAPES: &[__Shape] = &[ #(#shape_rows),* ];
        static __SLOT_CLASSES: &[forge_ir::RegClass] = &[ #(#slot_classes),* ];
        static __EFFECT_SETS: &[&[crate::prelude::EffectKind]] = &[ #(#effect_sets),* ];
        impl Inst {
            #[inline]
            fn __shape(&self) -> &'static __Shape {
                &__SHAPES[match self { #(#shape_index_arms,)* }]
            }
            /// 第 i 个 **Reg 字段**的值（越界 = None）。i 是 `reg_field` 序号。
            #[inline]
            fn __reg_slot(&self, i: usize) -> Option<Reg> {
                match self { #(#reg_slot_arms,)* }
            }
            /// 把第 i 个 Reg 字段写成 `reg`（越界 = 不写，返回 false）。
            /// i 是 `reg_field` 序号。
            #[inline]
            fn __set_reg_slot(&mut self, i: usize, reg: Reg) -> bool {
                match self { #(#set_reg_slot_arms,)* }
            }
        }
        impl crate::prelude::MachineInst for Inst {
            fn encoded_sequence(&self) -> Option<&[Self]> {
                match self { Inst::FixedSequence(sequence) => Some(sequence.instructions()), _ => None }
            }
            fn call_clobbers(&self) -> Option<&[forge_ir::RegClobber]> {
                match self { Inst::FixedSequence(sequence) => sequence.call_clobbers(), _ => None }
            }
            fn required_features(&self) -> &'static [&'static str] {
                match self { #(#feature_arms,)* _ => &[] }
            }
            fn effects(&self) -> smallvec::SmallVec<[crate::prelude::EffectKind; 2]> {
                if let Inst::FixedSequence(sequence) = self { return sequence.effects(); }
                let mut out = smallvec::SmallVec::new();
                if let Some(set) = __EFFECT_SETS.get(usize::from(self.__shape().effects)) {
                    out.extend_from_slice(set);
                }
                out
            }
            fn is_branch(&self) -> bool {
                match self { #(#branch_arms,)* _ => false }
            }
            /// **无条件跳转**（`effect = ["Jump"]` 且不含 `Branch`）：执行后一定不顺序
            /// 落到下一条指令。跨块 CFG 据此决定要不要加 fallthrough 边（漏加会少一条
            /// 控制流边 ⇒ 活值被判死；所以缺省实现是 `false`＝保守假设可能落下）。
            fn is_unconditional_branch(&self) -> bool {
                match self { #(#uncond_arms,)* _ => false }
            }
            fn branch_targets(&self) -> smallvec::SmallVec<[crate::prelude::Block; 2]> {
                match self { #(#branch_targets_arms,)* _ => smallvec::smallvec![] }
            }
            fn is_call(&self) -> bool {
                match self { Inst::FixedSequence(sequence) => sequence.is_call(), #(#call_arms,)* _ => false }
            }
            fn is_ret(&self) -> bool {
                match self { #(#ret_arms,)* _ => false }
            }
            fn clobbers(&self) -> &[forge_ir::RegClobber] {
                match self { Inst::FixedSequence(sequence) => sequence.clobbers(), #(#implicit_arms,)* _ => &[] }
            }
            fn has_side_effects(&self) -> bool {
                if let Inst::FixedSequence(sequence) = self { return sequence.has_side_effects(); }
                self.is_call() || self.is_ret() || self.is_branch() || self.memory_access().is_some()
            }
            fn is_move(&self) -> Option<(u32, u32)> {
                match self { #(#move_arms,)* _ => None }
            }
            fn def_flag_groups(&self) -> &'static [&'static str] {
                self.__shape().def_flag_groups
            }
            fn use_flag_groups(&self) -> &'static [&'static str] {
                self.__shape().use_flag_groups
            }
            fn defs_flags(&self) -> bool {
                if let Inst::FixedSequence(sequence) = self {
                    return sequence.instructions().iter().any(|i| i.defs_flags());
                }
                !self.__shape().def_flag_groups.is_empty()
            }
            fn uses_flags(&self) -> bool {
                if let Inst::FixedSequence(sequence) = self {
                    return sequence.instructions().iter().any(|i| i.uses_flags());
                }
                !self.__shape().use_flag_groups.is_empty()
            }
            /// 按请求能力、物理拓扑及实际编码选择搬运；虚拟落点不要求编号从零开始。
            fn make_reg_move(
                dst: crate::machine::inst::MoveOperand,
                src: crate::machine::inst::MoveOperand,
                width: u16,
                features: &crate::TargetFeatures,
            ) -> Result<Self, crate::IrError> {
                #reg_move_body
            }
            /// **操作数表**（v23 M4 的单一模型）：uses/defs 的**字段序** + 各自的
            /// 占位槽/声明类/约束/角色/可改写性。`uses`/`defs`/`*_constraints`/`reg_field`
            /// 现在都由它派生，因此"两处必须逐条对齐"这件事在结构上不存在。
            fn operands(&self) -> smallvec::SmallVec<[crate::machine::inst::InstOperand; 4]> {
                if let Inst::FixedSequence(sequence) = self { return sequence.operands(); }
                fn __op(
                    sh: &__Shape,
                    f: u8,
                    slot: Option<u32>,
                    constraint: crate::machine::inst::OperandConstraint,
                    role: crate::machine::inst::OperandRole,
                ) -> crate::machine::inst::InstOperand {
                    crate::machine::inst::InstOperand {
                        field: f,
                        slot,
                        class: match sh.classes.get(usize::from(f)).copied().unwrap_or(0) {
                            0 => None,
                            code => Some(__SLOT_CLASSES[usize::from(code) - 1]),
                        },
                        constraint,
                        role,
                        settable: usize::from(f) < usize::from(sh.n_regs),
                    }
                }
                let sh = self.__shape();
                let mut out = smallvec::SmallVec::new();
                for &f in sh.uses {
                    out.push(__op(
                        sh,
                        f,
                        self.__reg_slot(usize::from(f)).map(|r| r.to_index()),
                        crate::machine::inst::OperandConstraint::Any,
                        crate::machine::inst::OperandRole::Use,
                    ));
                }
                for &f in sh.mem_uses {
                    if let Some(r) = self.__reg_slot(usize::from(f)) {
                        out.push(__op(
                            sh,
                            f,
                            Some(r.to_index()),
                            crate::machine::inst::OperandConstraint::Any,
                            crate::machine::inst::OperandRole::Use,
                        ));
                    }
                }
                for (k, &f) in sh.defs.iter().enumerate() {
                    let code = sh.def_reuse.get(k).copied().unwrap_or(0xFF);
                    let constraint = if code == 0xFF {
                        crate::machine::inst::OperandConstraint::Any
                    } else {
                        crate::machine::inst::OperandConstraint::ReuseInput(usize::from(code))
                    };
                    out.push(__op(
                        sh,
                        f,
                        self.__reg_slot(usize::from(f)).map(|r| r.to_index()),
                        constraint,
                        crate::machine::inst::OperandRole::Def,
                    ));
                }
                out
            }
            fn reg_field(&self, i: usize) -> u32 {
                if let Inst::FixedSequence(sequence) = self {
                    return sequence.operands().iter().find(|o| usize::from(o.field) == i)
                        .and_then(|o| o.slot).unwrap_or(0);
                }
                self.__reg_slot(i).map_or(0, |r| r.to_index())
            }
            fn reg_field_physical(&self, i: usize) -> Option<forge_ir::PReg> {
                if let Inst::FixedSequence(sequence) = self {
                    return sequence.operands().iter().find(|o| usize::from(o.field) == i)
                        .and_then(|o| Some(forge_ir::PReg::new(o.slot?, o.class?)));
                }
                self.__reg_slot(i).map(|r| forge_ir::PReg::new(r.to_index(), r.class()))
            }
            fn set_reg_field(&mut self, i: usize, preg: forge_ir::PReg, class: forge_ir::RegClass)
                -> Result<(), crate::IrError> {
                let sh = self.__shape();
                let error = || crate::IrError::Unsupported(format!(
                    "cannot rewrite register field {i}: physical={preg:?}, value={class:?}, instruction={self:?}"));
                let (classes, accepts) = sh.rewrite_slots.get(i).ok_or_else(error)?;
                // 单类编码槽的语义宽度由指令规定；多类槽按值宽选最窄合法视图。
                // 类别允许不同（位搬运），物理资源与写入范围必须不变。
                let mut views = __machine_views(preg, classes, sh.defs.contains(&(i as u8)));
                views.retain(|r| accepts(*r)
                    && (classes.len() == 1 || r.class().bits() >= class.bits()));
                views.sort_by_key(|r| r.class().bits());
                let reg = views.first().copied().ok_or_else(error)?;
                self.__set_reg_slot(i, reg);
                Ok(())
            }
            fn is_reg_field_settable(&self, i: usize) -> bool {
                i < usize::from(self.__shape().n_regs)
            }
        }
    })
}

// ─────────────────────── TargetEncoder ───────────────────────

pub(crate) fn gen_encoder(infos: &[InstInfo], model: &IsaModel) -> Result<TokenStream, String> {
    // 变长（x86）：label 槽是尾部连续 imm（REL32 form.imm），fixup 位置 =
    // 指令末尾 - imm_bytes，reloc = Relative(4,-4)（相对下一条指令）。
    // 定宽（riscv）：label 槽（off_j/off_b）是散布位段，fixup 位置 = 指令
    // 起始，相对指令地址本身；位段重排由 relocation 模块生成。
    // fixed 与 mixed 的 label 槽都散布在位段中（fixup 从指令起始算），
    // 只有 prefix_scan 的 label 是尾部连续 imm。
    let fixed = !model.is_prefix_scan();
    // 位段 fixup 覆盖本指令字长，连续整数 fixup 覆盖声明的立即数字段。
    // 含 Label 槽的指令：encode 后对 fixup 位置 use_label_at（块号 → 实际偏移）。
    let mut label_arms: Vec<TokenStream> = Vec::new();
    for info in infos {
        let vn = &info.vn;
        // 找 Label 槽的操作数 (位置, fid)
        if let Some(fid) = info
            .operands
            .iter()
            .find(|(_, _, s, _)| s.kind == OperandKind::Label)
            .map(|(_, fid, _, _)| fid)
        {
            let sequence = super::label_sequence::emission(info, infos, model)?;
            let imm_bytes = (info.form.imm.unwrap_or(0) / 8) as usize;
            // 该指令若把 label 槽声明成某条 `[asm.reloc.<名>]`（仅命名形态），
            // 外部符号（rel < 0）的重定位就带上这个名字——对象层按
            // `(格式, 名字)` 查目标约定的链接器重定位类型（v27 M6-98）。
            // 内部标签保留同一名字、语义和 addend，不能另造一份分支规则。
            let def = info
                .inst
                .reloc
                .as_deref()
                .map(|name| {
                    model
                        .reloc
                        .iter()
                        .find(|d| d.name == name)
                        .ok_or_else(|| format!("unknown label relocation {name}"))
                })
                .transpose()?;
            let addend = def.and_then(|d| d.addend).unwrap_or(0);
            let width = if fixed {
                model.inst_width_bytes(&info.inst)?
            } else {
                u32::try_from(imm_bytes).map_err(|_| "label field width overflow")?
            };
            if width == 0 {
                return Err("label relocation requires a nonzero field width".into());
            }
            let semantics = def.map_or(RelocSemantics::PcRelative, |d| d.semantics);
            let relative = semantics.address_is_relative(def.and_then(|d| d.pc_relative))?;
            let adjustment = if fixed || !relative {
                0
            } else {
                i8::try_from(-i64::from(width))
                    .map_err(|_| "PC adjustment exceeds relocation format")?
            };
            let kind = super::relocation::kind(
                semantics,
                width,
                relative,
                adjustment,
                def.map_or(0, |d| d.page_bits),
            );
            let reloc_name_tok = match info.inst.reloc.as_deref() {
                Some(n) => {
                    let lit = syn::LitStr::new(n, proc_macro2::Span::call_site());
                    quote! { Some(#lit) }
                }
                None => quote! { None },
            };
            if fixed {
                // 定宽：label 槽散布在位段中，fixup = 指令起始（patcher 按
                // ISA 重编码位段；Relative(字长,0) = 相对指令地址本身）。
                label_arms.push(quote! {
                    Inst::#vn { .. } => {
                        #sequence
                        let bytes = encode(inst).map_err(|e| crate::EncodeError::Other(e))?;
                        let rel = match inst {
                            Inst::#vn { #fid, .. } => *#fid,
                            _ => unreachable!(),
                        };
                        let symbol = if rel < 0 {
                            Some(sink.address_symbol(rel).map_err(|e| crate::EncodeError::Other(e.to_string()))?)
                        } else { None };
                        let __base = sink.offset();
                        sink.put_bytes(&bytes);
                        if let Some(symbol) = symbol {
                            // 标签与地址槽共用符号表，不能将负键重新解释为模块函数编号。
                            sink.add_reloc_ex(
                                __base,
                                #kind,
                                #reloc_name_tok,
                                symbol,
                                #addend,
                            );
                        } else {
                            sink.use_label_at_ex(__base, crate::emit::LabelRef::from_id(rel as u32), #kind, #reloc_name_tok, #addend);
                        }
                        Ok(())
                    }
                });
            } else {
                label_arms.push(quote! {
                    Inst::#vn { .. } => {
                        #sequence
                        let bytes = encode(inst).map_err(|e| crate::EncodeError::Other(e))?;
                        let rel = match inst {
                            Inst::#vn { #fid, .. } => *#fid,
                            _ => unreachable!(),
                        };
                        let symbol = if rel < 0 {
                            Some(sink.address_symbol(rel).map_err(|e| crate::EncodeError::Other(e.to_string()))?)
                        } else { None };
                        let __base = sink.offset();
                        let total = bytes.len();
                        let fixup = __base + total - #imm_bytes;
                        sink.put_bytes(&bytes);
                        if let Some(symbol) = symbol {
                            // 标签与地址槽共用符号表，不能将负键重新解释为模块函数编号。
                            sink.add_reloc_ex(
                                fixup,
                                #kind,
                                #reloc_name_tok,
                                symbol,
                                #addend,
                            );
                        } else {
                            sink.use_label_at_ex(fixup, crate::emit::LabelRef::from_id(rel as u32), #kind, #reloc_name_tok, #addend);
                        }
                        Ok(())
                    }
                });
            }
        }
    }
    let label_arms = label_arms;
    // 地址指令从谱表读取语义，负操作数只查本函数交付的符号表，保留真实身份。
    // 固定/混合编码定位完整指令字，prefix_scan 定位尾部连续整数，后端不再参与地址计算。
    let mut global_arms: Vec<TokenStream> = Vec::new();
    let mut symbolic_encoding_arms = Vec::new();
    for info in infos {
        let Some(field) = super::relocation::symbol_field(info, model)? else {
            continue;
        };
        let vn = &info.vn;
        let slot_fid = &field.field;
        let reloc_name = &field.name;
        let width = proc_macro2::Literal::u32_unsuffixed(field.width);
        let kind = &field.kind;
        let addend = field.addend;
        let marker = field.marker;
        symbolic_encoding_arms.push(quote! {
            Inst::#vn { #slot_fid: imm, .. } if *imm < 0 => {
                let mut numeric = inst.clone();
                match &mut numeric {
                    Inst::#vn { #slot_fid, .. } => *#slot_fid = 0,
                    _ => unreachable!(),
                }
                encode(&numeric)
            }
        });
        let body = quote! {
            let imm = match inst {
                Inst::#vn { #slot_fid, .. } => *#slot_fid,
                _ => unreachable!(),
            };
            if #marker && imm >= 0 {
                return Err(crate::EncodeError::Other("link marker requires a symbol identity".into()));
            }
            let symbol = if imm < 0 {
                Some(sink.address_symbol(imm)
                    .map_err(|e| crate::EncodeError::Other(e.to_string()))?)
            } else { None };
            let bytes = __encode_relocatable(inst).map_err(crate::EncodeError::Other)?;
            let start = sink.offset();
            let field_offset = if #fixed { 0 } else {
                bytes.len().checked_sub(#width as usize)
                    .ok_or_else(|| crate::EncodeError::Other("relocation field exceeds instruction".into()))?
            };
            sink.put_bytes(&bytes);
            if let Some(symbol) = symbol {
                sink.add_reloc_ex(start + field_offset, #kind, Some(#reloc_name),
                    symbol, #addend);
            }
            Ok(())
        };
        global_arms.push(quote! { Inst::#vn { .. } => { #body } });
    }
    let global_arms = global_arms;
    Ok(quote! {
        // 与 LLVM MC 的符号 fixup 一样，数值编码只接收零占位，符号保留在重定位中。
        // 普通发射与固定序列测长共用此策略；单位、位宽和字段来自 DSL 声明。
        fn __encode_relocatable(inst: &Inst) -> Result<Vec<u8>, String> {
            match inst {
                #(#symbolic_encoding_arms,)*
                _ => encode(inst),
            }
        }

        // 直接帧编码与普通编码器使用同一请求能力。保持纯 encode 不受 CPU 限制，
        // 便于交叉汇编；只有进入编译发射时才验证执行前提。
        fn __encode_for_sink(inst: &Inst, sink: &crate::CodeSink) -> Result<Vec<u8>, String> {
            sink.check_instruction(inst).map_err(|error| error.to_string())?;
            encode(inst)
        }

        pub struct Encoder;

        impl Encoder {
            fn emit(
                inst: &Inst,
                sink: &mut crate::CodeSink,
                __expand_labels: bool,
            ) -> Result<(), crate::EncodeError> {
                sink.check_instruction(inst)?;
                match inst {
                    Inst::FixedSequence(sequence) => sink.transaction(|sink| {
                        let instructions = __resolve_sequence(sequence, __encode_relocatable)
                            .map_err(crate::EncodeError::Other)?;
                        for (index, child) in instructions.iter().enumerate() {
                            if sequence.branches().iter().any(|link| link[0] == index) {
                                // 已解析的局部偏移是立即数，不能再次解释为函数块号。
                                let bytes = encode(child).map_err(crate::EncodeError::Other)?;
                                sink.put_bytes(&bytes);
                            } else {
                                Self::emit(child, sink, true)?;
                            }
                        }
                        Ok(())
                    }),
                    #(#label_arms)*
                    #(#global_arms)*
                    _ => {
                        let bytes = encode(inst).map_err(|e| crate::EncodeError::Other(e))?;
                        sink.put_bytes(&bytes);
                        Ok(())
                    }
                }
            }
        }

        impl crate::machine::encoder::TargetEncoder for Encoder {
            type Inst = Inst;

            fn encode(
                &self,
                inst: &Self::Inst,
                _reg_map: &crate::AllocResult,
                sink: &mut crate::CodeSink,
            ) -> Result<(), crate::EncodeError> {
                Self::emit(inst, sink, true)
            }

            fn encode_to_bytes(
                &self,
                inst: &Self::Inst,
                _reg_map: &crate::AllocResult,
            ) -> Result<Vec<u8>, crate::EncodeError> {
                encode(inst).map_err(|e| crate::EncodeError::Other(e))
            }
        }
    })
}

// ─────────────────────── TargetDecoder ───────────────────────

pub(crate) fn gen_decoder() -> TokenStream {
    quote! {
        pub struct Decoder;

        impl crate::machine::decoder::TargetDecoder for Decoder {
            type Inst = Inst;

            fn decode(&self, bytes: &[u8]) -> Result<(Self::Inst, usize), crate::machine::decoder::DecodeError> {
                // E：decode 错误带**部分匹配偏移**（变长 ISA 的前缀已消费字节数；
                // 定宽失败 → 0）。硬契约：成功路径 decode(encode(x)) == x。
                decode_partial(bytes).map_err(|n| {
                    crate::machine::decoder::DecodeError::InvalidBytes(n)
                })
            }
        }
    }
}

// ─────────────────────── TargetDisassembler ───────────────────────

pub(crate) fn gen_disasm(_infos: &[InstInfo]) -> Result<TokenStream, String> {
    Ok(quote! {
        pub struct Disassembler;

        impl crate::machine::disasm::TargetDisassembler for Disassembler {
            type Inst = Inst;

            fn disassemble(&self, inst: &Self::Inst) -> String {
                disassemble(inst)
            }
        }
    })
}

// ─────────────────────── TargetAssembler ───────────────────────

/// `[asm.pseudo.<名>]` 的展开助手（v18 S3e；v20 V10 按 `asm` 模板切实参与分派）。
///
/// 生成两类东西：
///
/// - 每条伪指令一个**捕获函数** `__pseudo_cap<i>(rest)`：按它的 `asm` 模板切出实参、
///   代入 `emit` 得到展开行。同一条写法（分派键相同）只有一条时失败**硬报**（回显写法
///   与缺哪个字面）；有多条候选时返回 `Ok(None)` 让兄弟候选继续试（都试不中再一起报）。
/// - `__pseudo_expand(line, depth, out)`：先按**行首整词**找同分派键的候选（分派键 =
///   模板首段的首词，**不是 `name`**——`name` 只是声明标识），逐个试捕获函数；
///   命中就把展开行**递归**再展开一次（emit 行可以是别的伪指令），深度上限 16。
///
/// 切参不是"按逗号位置猜"：字面段（`, `、`(`、`)`…）是模板写死的，缺一个/多一段/
/// 尾部多东西都当场报错（或整条不像这条写法），与 `[inst.<名>]` 的 asm 扫描同一套
/// "照模板匹配"的直觉。没有 `[asm.pseudo.<名>]` 的 ISA 返回空 token（生成物逐字不变）。
pub(crate) fn gen_pseudo_helpers(model: &IsaModel) -> TokenStream {
    if model.pseudo.is_empty() {
        return quote! {};
    }
    use crate::dsl::codegen::asm::{
        NamedSeg, named_dispatch_key, named_params, parse_named_template,
    };
    let ci = matches!(model.meta.mnemonic_case, MnemonicCase::Insensitive);
    /// 一条伪指令的生成期视图：声明 + 解析好的模板/参数表/分派键。
    struct Item<'a> {
        p: &'a crate::dsl::model::PseudoDef,
        segs: Vec<NamedSeg>,
        params: Vec<String>,
        key: String,
    }
    // 解析成条目（形状非法由校验期报过；这里跳过，保持生成不 panic）。
    let items: Vec<Item> = model
        .pseudo
        .iter()
        .filter_map(|p| {
            let segs = parse_named_template(&p.asm).ok()?;
            let key = named_dispatch_key(&segs)?;
            let params = named_params(&segs);
            Some(Item {
                p,
                segs,
                params,
                key,
            })
        })
        .collect();
    // 按分派键分组（保持声明序）：同键 = 同一个行首词下的多条写法。
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for (slot, it) in items.iter().enumerate() {
        let hit = groups.iter_mut().find(|(k, _)| {
            if ci {
                k.eq_ignore_ascii_case(it.key.as_str())
            } else {
                k.as_str() == it.key.as_str()
            }
        });
        match hit {
            Some((_, v)) => v.push(slot),
            None => groups.push((it.key.clone(), vec![slot])),
        }
    }
    // 每条伪指令一个捕获函数（单候选 = 硬报；多候选 = soft）。
    let cap_fns: Vec<TokenStream> = items
        .iter()
        .enumerate()
        .map(|(slot, it)| {
            let hard = groups.iter().any(|(_, v)| v.len() == 1 && v[0] == slot);
            gen_pseudo_capture(slot, it.p, &it.segs, &it.params, hard, ci)
        })
        .collect();
    // 分派臂：行首词命中该组 ⇒ 逐个试。
    let mut arms: Vec<TokenStream> = Vec::new();
    for (key, slots) in &groups {
        let key_lit = syn::LitStr::new(key, proc_macro2::Span::call_site());
        let head_match = if ci {
            quote! { head.eq_ignore_ascii_case(#key_lit) }
        } else {
            quote! { head == #key_lit }
        };
        let multi = slots.len() > 1;
        let cands_decl = if multi {
            quote! { let mut __cands: Vec<&str> = Vec::new(); }
        } else {
            quote! {}
        };
        let mut bodies: Vec<TokenStream> = Vec::new();
        for slot in slots {
            let cap = format_ident!("__pseudo_cap{slot}");
            let asm_lit =
                syn::LitStr::new(items[*slot].p.asm.trim(), proc_macro2::Span::call_site());
            let expand_lines = quote! {
                for __r in __l {
                    if !__pseudo_expand(&__r, depth + 1, out)? { out.push(__r); }
                }
                return Ok(true);
            };
            if multi {
                bodies.push(quote! {
                    __cands.push(#asm_lit);
                    if let Some(__l) = #cap(rest)? { #expand_lines }
                });
            } else {
                bodies.push(quote! {
                    let __l = #cap(rest)?;
                    #expand_lines
                });
            }
        }
        let tail = if multi {
            quote! {
                return Err(format!(
                    "伪指令写法 '{}' 不匹配任何已声明写法（可选：{}）",
                    head, __cands.join(" / "),
                ));
            }
        } else {
            quote! {}
        };
        arms.push(quote! {
            if #head_match {
                #cands_decl
                #(#bodies)*
                #tail
            }
        });
    }
    let strip_ci = if ci {
        quote! {
            /// 大小写不敏感的前缀剥离（`[meta].mnemonic_case = "insensitive"`）。
            fn __strip_prefix_ci<'a>(s: &'a str, p: &str) -> Option<&'a str> {
                let head = s.get(..p.len())?;
                if head.eq_ignore_ascii_case(p) { s.get(p.len()..) } else { None }
            }
        }
    } else {
        quote! {}
    };
    quote! {
        /// 在 `s` 里找**第一次出现**的字面段 `lit`，切成 (前段, 后段)。
        fn __cut<'a>(s: &'a str, lit: &str) -> Option<(&'a str, &'a str)> {
            let i = s.find(lit)?;
            Some((&s[..i], &s[i + lit.len()..]))
        }

        /// 按**第一段空白**切（模板里纯空白分隔符的形态）。
        fn __cut_ws(s: &str) -> Option<(&str, &str)> {
            let i = s.find(char::is_whitespace)?;
            Some((&s[..i], s[i..].trim_start()))
        }

        #strip_ci

        /// 顶层逗号切分（尊重 `()`/`[]`：`li x1, (a + b)` 算一段）。
        /// 只用于"最后一个实参里有没有多逗号"这一个校验。
        fn __split_args(s: &str) -> Vec<String> {
            let mut out: Vec<String> = Vec::new();
            let mut depth = 0i32;
            let mut cur = String::new();
            for ch in s.chars() {
                match ch {
                    '(' | '[' => { depth += 1; cur.push(ch); }
                    ')' | ']' => { depth -= 1; cur.push(ch); }
                    ',' if depth == 0 => { out.push(cur.trim().to_string()); cur.clear(); }
                    _ => cur.push(ch),
                }
            }
            if !cur.trim().is_empty() {
                out.push(cur.trim().to_string());
            }
            out
        }

        #(#cap_fns)*

        /// 伪指令展开：`Ok(true)` = 该行是伪指令（展开结果已 push 进 `out`）。
        ///
        /// 分派按**模板首段的首词**（同一首词下可有多条写法，逐个试）。
        fn __pseudo_expand(line: &str, depth: usize, out: &mut Vec<String>)
            -> Result<bool, String>
        {
            if depth > 16 {
                return Err("伪指令展开超过 16 层（emit 里嵌套了自身?）".into());
            }
            let (head, rest) = match line.trim().split_once(char::is_whitespace) {
                Some((h, r)) => (h, r.trim()),
                None => (line.trim(), ""),
            };
            #(#arms)*
            Ok(false)
        }
    }
}

/// 一条伪指令的捕获函数：按 `asm` 模板切实参、代入 `emit` 返回展开行。
///
/// `hard = true`（该分派键下只有这一条写法）时，模板不匹配也**报错并回显写法**；
/// `hard = false` 时返回 `Ok(None)`，让同键的兄弟写法继续试。
fn gen_pseudo_capture(
    slot: usize,
    p: &crate::dsl::model::PseudoDef,
    segs: &[crate::dsl::codegen::asm::NamedSeg],
    params: &[String],
    hard: bool,
    ci: bool,
) -> TokenStream {
    let fname = format_ident!("__pseudo_cap{slot}");
    let n = params.len();
    let params_lit = syn::LitStr::new(&params.join(", "), proc_macro2::Span::call_site());
    // 失败：硬报 = Err(带原因的写法提示)；soft = 整条不像这条写法。
    let fail = |why: TokenStream| -> TokenStream {
        if hard {
            let head = format!("伪指令写法 '{}'：", p.asm.trim());
            let head_lit = syn::LitStr::new(&head, proc_macro2::Span::call_site());
            quote! { return Err(format!("{}{}", #head_lit, #why)); }
        } else {
            quote! { return Ok(None); }
        }
    };
    let mut stmts: Vec<TokenStream> = Vec::new();
    // 首段（分派键所在字面）的剩余部分必须原样跟上（`lock add {m}, {r}` 的 ` add`）。
    if let Some(crate::dsl::codegen::asm::NamedSeg::Lit(first)) = segs.first() {
        let tail = first
            .trim_start()
            .split_once(char::is_whitespace)
            .map(|(_, t)| t.trim())
            .unwrap_or("");
        if !tail.is_empty() {
            let tail_lit = syn::LitStr::new(tail, proc_macro2::Span::call_site());
            let strip: TokenStream = if ci {
                quote! { __strip_prefix_ci(__rest, #tail_lit) }
            } else {
                quote! { __rest.strip_prefix(#tail_lit) }
            };
            let f = fail(quote! { format!("缺 '{}'", #tail_lit) });
            stmts.push(quote! {
                __rest = match #strip {
                    Some(r) => r.trim_start(),
                    None => { #f }
                };
            });
        }
    }
    // 占位符：每个的"分隔符" = 紧随其后的字面段（没有 = 吃掉剩下的全部）。
    let mut ops: Vec<(String, usize, Option<&str>)> = Vec::new();
    let mut cur: Option<(String, usize)> = None;
    for seg in segs.iter().skip(1) {
        match seg {
            crate::dsl::codegen::asm::NamedSeg::Op(nm) => {
                let idx = params.iter().position(|x| x == nm).unwrap_or(0);
                cur = Some((nm.clone(), idx));
            }
            crate::dsl::codegen::asm::NamedSeg::Lit(l) => {
                if let Some((nm, idx)) = cur.take() {
                    ops.push((nm, idx, Some(l.as_str())));
                }
            }
        }
    }
    if let Some((nm, idx)) = cur.take() {
        ops.push((nm, idx, None));
    }
    let mut bound: Vec<bool> = vec![false; n];
    let mut need_ws = false;
    for (k, (nm, idx, sep)) in ops.iter().enumerate() {
        let id = format_ident!("__a{idx}");
        let is_last = k + 1 == ops.len();
        let cap: TokenStream = match sep {
            Some(s) if !s.trim().is_empty() => {
                let lit = syn::LitStr::new(s.trim(), proc_macro2::Span::call_site());
                let f = fail(quote! { format!("缺 '{}'", #lit) });
                quote! {
                    match __cut(__rest, #lit) {
                        Some((a, b)) => { __rest = b; a.trim().to_string() }
                        None => { #f }
                    }
                }
            }
            Some(_) => {
                need_ws = true;
                let f = fail(quote! { "这里需要空白分隔".to_string() });
                quote! {
                    match __cut_ws(__rest) {
                        Some((a, b)) => { __rest = b; a.trim().to_string() }
                        None => { #f }
                    }
                }
            }
            None if is_last => {
                let f = fail(quote! {
                    format!("需要 {} 个参数（{}），实际多了逗号", #n, #params_lit)
                });
                quote! {
                    {
                        let __v = __rest.trim().to_string();
                        __rest = "";
                        if __split_args(&__v).len() > 1 { #f }
                        __v
                    }
                }
            }
            None => continue,
        };
        if bound[*idx] {
            // 同一个名字在模板里出现多次：两处实参必须写成一样。
            let dup_lit = syn::LitStr::new(nm, proc_macro2::Span::call_site());
            let f = fail(quote! {
                format!("'{}' 前后两次写得不一样", #dup_lit)
            });
            stmts.push(quote! {
                {
                    let __d = #cap;
                    if __d != #id { #f }
                }
            });
        } else {
            bound[*idx] = true;
            stmts.push(quote! { let #id = #cap; });
        }
    }
    let _ = need_ws;
    // 尾部：模板的最后一个字面之后不许再有东西。
    let f = fail(quote! { format!("尾部多出 '{}'", __rest.trim()) });
    stmts.push(quote! {
        if !__rest.trim().is_empty() { #f }
    });
    // emit 行：按名字替换（与位置无关）。
    let emits: Vec<TokenStream> = p
        .emit
        .iter()
        .map(|line| {
            let lit = syn::LitStr::new(line.trim(), proc_macro2::Span::call_site());
            let reps: Vec<TokenStream> = params
                .iter()
                .enumerate()
                .map(|(i, a)| {
                    let ph = syn::LitStr::new(&format!("{{{a}}}"), proc_macro2::Span::call_site());
                    let id = format_ident!("__a{i}");
                    quote! { __l = __l.replace(#ph, #id.as_str()); }
                })
                .collect();
            quote! {
                {
                    let mut __l = String::from(#lit);
                    #(#reps)*
                    __out.push(__l);
                }
            }
        })
        .collect();
    let (ret_ty, ret_val) = if hard {
        (quote! { Result<Vec<String>, String> }, quote! { Ok(__out) })
    } else {
        (
            quote! { Result<Option<Vec<String>>, String> },
            quote! { Ok(Some(__out)) },
        )
    };
    quote! {
        /// 伪指令捕获：按 `asm` 模板切实参 → 代入 `emit` 得展开行。
        #[allow(clippy::all)]
        fn #fname(rest: &str) -> #ret_ty {
            let mut __rest = rest;
            #(#stmts)*
            let mut __out: Vec<String> = Vec::new();
            #(#emits)*
            #ret_val
        }
    }
}

pub(crate) fn gen_assembler(model: &IsaModel) -> TokenStream {
    // 注释标记是**字符串**（`#` / `//` / `;`）：整串匹配，不再"取首字符"——A64 的 `/`
    // 因此不会把 `#(32 / 2)` 从中间切开。
    let comment = model.meta.comment_char.clone();
    let comment_lit = syn::LitStr::new(&comment, proc_macro2::Span::call_site());
    let label_suf = model.meta.label_suffix.clone();
    let label_suf_lit = syn::LitStr::new(&label_suf, proc_macro2::Span::call_site());
    let label_suf_len = label_suf.len();
    let dir_pre = model.meta.directive_prefix.clone();
    let dir_pre_lit = syn::LitStr::new(&dir_pre, proc_macro2::Span::call_site());
    let align_pad = model.emit.as_ref().and_then(|e| e.align_pad).unwrap_or(0);
    // `[asm.pseudo.<名>]` 展开（v18 S3e）：按名生成匹配臂 + 逐行文本替换。没有伪指令的 ISA
    // 不生成任何东西（生成的代码逐字不变）。
    let pseudo_helpers = gen_pseudo_helpers(model);
    // 调用点也只在有伪指令时生成（否则会引用不存在的助手函数）。
    let pseudo_call: TokenStream = if model.pseudo.is_empty() {
        quote! {}
    } else {
        quote! {
            {
                let mut __plines: Vec<String> = Vec::new();
                if __pseudo_expand(rest, 0, &mut __plines)
                    .map_err(|e| line_err(AsmError::Other(e)))?
                {
                    for __pl in &__plines {
                        // 展开行的失败要**点名是哪一行展开出来的**：实参本身有问题时
                        // （`li x10, 0x1234 junk`）错误来自展开后的表达式，光看 "no matching
                        // instruction" 无从下手。
                        let (inst, syms) = __assemble(__pl).map_err(|e| {
                            line_err(AsmError::Other(format!(
                                "伪指令展开行 '{__pl}' 汇编失败：{e}"
                            )))
                        })?;
                        __offset += encode(&inst)
                            .map_err(|e| line_err(AsmError::Other(e)))?
                            .len() as u64;
                        for (oi, mi, s) in syms {
                            pending.push((insts.len(), oi, mi, s, __line_no + 1));
                        }
                        insts.push(inst);
                    }
                    continue;
                }
            }
        }
    };
    // 外部标签使用独立的 Block 回填入口，与文本局部标签和数值位移分开。
    quote! {
        pub struct Assembler;

        impl crate::machine::assembler::TargetAssembler for Assembler {
            type Inst = Inst;

            /// 无外部标签的常规解析（trait 契约：行为与旧实现逐字节一致）。
            fn parse_insts(
                &self,
                source: &str,
            ) -> Result<Vec<Self::Inst>, crate::machine::assembler::AsmError> {
                __parse_insts_ex(source, &[])
            }

            /// 带**外部标签**的解析（v27 M6-94）：只在文本标签表查不到时回退到 `external`。
            fn parse_insts_with_labels(
                &self,
                source: &str,
                external: &[(&str, crate::prelude::Block)],
            ) -> Result<Vec<Self::Inst>, crate::machine::assembler::AsmError> {
                __parse_insts_ex(source, external)
            }
        }

        /// 两遍布局：行解析（标签定义 / 指令 / 符号引用）→ 符号回填。
        ///
        /// `__external` = （名字, Block）表；仅标签操作数可以引用，不能作为数值表达式。
        ///
        /// label 槽语义与 encode 契约一致：分支 label 操作数 = Block 索引
        /// （`use_label_at` 在链接期把 Block 解析为实际偏移）；未定义标签 →
        /// `AsmError::UndefinedLabel`。符号引用在前向/后向标签均可解析。
        fn __parse_insts_ex(
                source: &str,
                __external: &[(&str, crate::prelude::Block)],
            ) -> Result<Vec<Inst>, crate::machine::assembler::AsmError> {
                use crate::machine::assembler::AsmError;
                // GNU as／LLVM MC在宏和指令解析前将块注释视为空白。
                // 所有生成汇编器共用运行面算法，保留目标行注释字符的独立语义。
                let source = crate::machine::assembler::mask_block_comments(source)?;
                // ── 预处理：.macro/.endm 展开（文本级）──
                let expanded = __expand_macros(&source).map_err(AsmError::Other)?;
                // ── 第一遍：行解析（含伪指令展开与字节偏移跟踪）──
                let mut insts: Vec<Inst> = Vec::new();
                let mut labels: std::collections::BTreeMap<String, u32> =
                    std::collections::BTreeMap::new();
                let mut external = std::collections::BTreeMap::new();
                for &(name, block) in __external {
                    if name.is_empty() || external.insert(name, block).is_some() {
                        return Err(AsmError::Other(format!("invalid or duplicate external label: {name:?}")));
                    }
                }
                // **数字局部标签**（`1:`）：同一个编号可以**反复定义**，所以按"编号 → 定义位置列表"
                // 收集；引用 `1b` 取最近的上一个、`1f` 取下一个（GNU as / LLVM MC 同款语义）。
                let mut locals: std::collections::BTreeMap<u32, Vec<u32>> =
                    std::collections::BTreeMap::new();
                // 符号常量表（.equ/.set 在首行解析期填充；立即数与位移求值读取）
                __EQU.with(|m| m.borrow_mut().clear());
                // (指令序号, 操作数序号, 符号名, 行号)
                // (指令下标, 操作数下标, 修饰下标, 符号名, 行号)——修饰下标 = 该值上面的
                // `[asm.immfn.<名>]`（`%hi(foo)` 要在回填值上再过一遍修饰）。
                let mut pending: Vec<(usize, usize, Option<usize>, String, usize)> = Vec::new();
                let mut __offset: u64 = 0;
                for (__line_no, line) in expanded.lines().enumerate() {
                    let line = strip_comment(line, #comment_lit);
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    // 行号辅助：错误消息带行号（汇编器结构化错误）
                    let line_err = |e: AsmError| -> AsmError {
                        match e {
                            AsmError::ParseError(m) => {
                                AsmError::ParseError(format!("line {}: {m}", __line_no + 1))
                            }
                            AsmError::UndefinedLabel(m) => {
                                AsmError::UndefinedLabel(format!("line {}: {m}", __line_no + 1))
                            }
                            AsmError::Ambiguous(m) => {
                                AsmError::Ambiguous(format!("line {}: {m}", __line_no + 1))
                            }
                            AsmError::TypeMismatch {
                                mnemonic,
                                index,
                                expected,
                                got,
                            } => AsmError::TypeMismatch {
                                mnemonic: format!("line {}: {mnemonic}", __line_no + 1),
                                index,
                                expected,
                                got,
                            },
                            AsmError::Other(m) => {
                                AsmError::Other(format!("line {}: {m}", __line_no + 1))
                            }
                        }
                    };
                    // 标签定义：`name + label_suffix`
                    //
                    // **只有"纯标识符"才当标签**：修饰文本里就有冒号
                    // （`add x8, x8, :lo12:sizes`、`ldr x0, [x0, #:got_lo12:var]`），
                    // 若"见到冒号就切"，整行会被切成"标签 `add x8, x8,` + 指令 `lo12:sizes`"
                    // 并报 NoMatch —— 实测这就是 A64 重定位族 382 行一直落红的原因。
                    // 判据与语料抽取侧同口径：名字非空、且不含空白/逗号/括号/`#`。
                    let rest = if let Some(pos) = line.find(#label_suf_lit) {
                        let name = line[..pos].trim();
                        let is_label = !name.is_empty()
                            && !name
                                .chars()
                                .any(|c| c.is_whitespace() || matches!(c, ',' | '[' | ']' | '#' | '('));
                        if is_label {
                            if external.contains_key(name) {
                                return Err(line_err(AsmError::Other(format!("local label shadows CFG exit: {name}"))));
                            }
                            // 纯数字的名字 = **数字局部标签**（可重复定义 ⇒ 进 `locals` 列表）；
                            // 其余名字进 `labels`（名字 → 位置，后定义覆盖前定义，与既有行为一致）。
                            match name.parse::<u32>() {
                                Ok(n) => locals.entry(n).or_default().push(insts.len() as u32),
                                Err(_) => {
                                    labels.insert(name.to_string(), insts.len() as u32);
                                }
                            }
                            line[pos + #label_suf_len..].trim()
                        } else {
                            line
                        }
                    } else {
                        line
                    };
                    if rest.is_empty() {
                        continue;
                    }
                    // 伪指令：.byte / .word / .align / .global / .extern / .equ / .set / ...
                    if let Some(dir) = rest.strip_prefix(#dir_pre_lit) {
                        let (name, args) = match dir.split_once(char::is_whitespace) {
                            Some((n, a)) => (n, a.trim()),
                            None => (dir, ""),
                        };
                        let dir_err = |msg: String| line_err(AsmError::Other(msg));
                        match name {
                            // `.equ` / `.set` 是同一个东西的两种拼法（GAS 两个名字等价，
                            // LLVM 同样收 `.set`）：符号常量，供立即数与位移求值引用。
                            "equ" | "set" => {
                                let (sym, expr) = args.split_once(',').ok_or_else(|| {
                                    dir_err(format!("`.{name}` needs `name, expr`"))
                                })?;
                                let sym = sym.trim();
                                let expr = expr.trim();
                                if sym.is_empty() || expr.is_empty() {
                                    return Err(dir_err(format!("`.{name}` needs `name, expr`")));
                                }
                                let toks = __lex(expr).map_err(AsmError::Other)?;
                                let mut it = __Iter { toks: &toks, pos: 0 };
                                let v = __expr(&mut it, false).ok_or_else(|| {
                                    dir_err(format!(".{name} {sym}: 表达式求值失败 '{expr}'"))
                                })?;
                                if !it.eof() {
                                    return Err(dir_err(format!(
                                        ".{name} {sym}: 表达式尾部多余 token '{expr}'"
                                    )));
                                }
                                __EQU.with(|m| m.borrow_mut().insert(sym.to_string(), v));
                            }
                            "byte" => {
                                let mut bytes = Vec::new();
                                for tok in args.split(',') {
                                    let t = tok.trim();
                                    if t.is_empty() {
                                        return Err(dir_err("`.byte` needs at least one value".into()));
                                    }
                                    bytes.push(__eval_byte(t).ok_or_else(|| {
                                        dir_err(format!("`.byte` 表达式求值失败 '{t}'"))
                                    })?);
                                }
                                __offset += bytes.len() as u64;
                                insts.push(Inst::Raw(bytes));
                            }
                            "word" | "hword" | "dword" => {
                                // 数据伪指令：按 endian 写多字节（word=4/hword=2/dword=8）
                                let width: usize = match name {
                                    "word" => 4,
                                    "hword" => 2,
                                    _ => 8,
                                };
                                let mut bytes = Vec::new();
                                for tok in args.split(',') {
                                    let t = tok.trim();
                                    if t.is_empty() {
                                        return Err(dir_err(format!(
                                            "`.{name}` needs at least one value"
                                        )));
                                    }
                                    let v = __eval_word(t).ok_or_else(|| {
                                        dir_err(format!("`.{name}` 表达式求值失败 '{t}'"))
                                    })?;
                                    // 小端：低字节在前（[meta].endian 当前全小端）
                                    bytes.extend_from_slice(&v.to_le_bytes()[..width]);
                                }
                                __offset += bytes.len() as u64;
                                insts.push(Inst::Raw(bytes));
                            }
                            "ascii" | "asciz" => {
                                let s = parse_string_lit(args).ok_or_else(|| {
                                    dir_err(format!("`.{name}` 需要字符串字面量"))
                                })?;
                                let mut bytes = s.into_bytes();
                                if name == "asciz" {
                                    bytes.push(0);
                                }
                                __offset += bytes.len() as u64;
                                insts.push(Inst::Raw(bytes));
                            }
                            "zero" => {
                                let n: usize = args
                                    .trim()
                                    .parse()
                                    .map_err(|_| dir_err(format!("`.zero` bad size '{args}'")))?;
                                __offset += n as u64;
                                if n > 0 {
                                    insts.push(Inst::Raw(vec![0u8; n]));
                                }
                            }
                            "align" => {
                                let n: usize = args
                                    .trim()
                                    .parse()
                                    .map_err(|_| dir_err(format!("`.align` bad size '{args}'")))?;
                                if n == 0 {
                                    return Err(dir_err("`.align` size must be > 0".into()));
                                }
                                let pad = (n - (__offset as usize % n)) % n;
                                __offset += pad as u64;
                                if pad > 0 {
                                    insts.push(Inst::Raw(vec![#align_pad as u8; pad]));
                                }
                            }
                            "global" | "extern" => {
                                // 符号登记（当前无消费方，接受并忽略）
                                if args.trim().is_empty() {
                                    return Err(dir_err(format!("`.{name}` needs a symbol name")));
                                }
                            }
                            other => {
                                return Err(dir_err(format!("unknown directive '.{other}'")));
                            }
                        }
                        continue;
                    }
                    // 伪指令展开（v18 S3e）：行首词命中 `[asm.pseudo.<名>]` 名 → 按 params
                    // 位置切分实参、代入 emit 模板，展开出的每一行再走同一套展开
                    //（emit 行可以是别的伪指令；深度上限 16 防环）。
                    #pseudo_call
                    let (inst, syms) = __assemble(rest).map_err(|e| line_err(AsmError::Other(e)))?;
                    __offset += encode(&inst).map_err(|e| line_err(AsmError::Other(e)))?.len() as u64;
                    for (oi, mi, s) in syms {
                        pending.push((insts.len(), oi, mi, s, __line_no + 1));
                    }
                    insts.push(inst);
                }
                // ── 第二遍：符号回填 ──
                for (i, oi, mi, sym, line_no) in &pending {
                    if let Some(&target) = external.get(sym.as_str()) {
                        // 分支单位可能为 1/2/4/... 字节，但 Block 是无单位的实体 ID。
                        if mi.is_some() || !__set_block_operand(&mut insts[*i], *oi, target) {
                            return Err(AsmError::Other(format!("line {line_no}: external CFG exit '{sym}' requires an unmodified label operand")));
                        }
                        continue;
                    }
                    // 空名 = **自引用**（`__label` 里的 `.`）：值为本条指令自身的下标。
                    let block = if sym.is_empty() {
                        *i as u32
                    } else if let Some((num, dir)) = __local_sym(sym) {
                        // 数字局部标签：`1b` = 最近的上一个 `1:`、`1f` = 下一个 `1:`。
                        let at = *i as u32;
                        locals
                            .get(&num)
                            .and_then(|list| {
                                if dir == 'b' {
                                    // `<=`：标签可以**与分支同址**（`1: b 1b` —— 标签紧贴它标注的指令，
                                    // 此时两者的块下标相同），这是 GNU as 的行为。
                                    list.iter().rev().find(|&&x| x <= at)
                                } else {
                                    list.iter().find(|&&x| x > at)
                                }
                            })
                            .copied()
                            .ok_or_else(|| {
                                AsmError::UndefinedLabel(format!("line {line_no}: {sym}"))
                            })?
                    } else {
                        labels.get(sym).copied().ok_or_else(|| {
                            AsmError::UndefinedLabel(format!("line {line_no}: {sym}"))
                        })?
                    };
                    // 修饰作用于**块下标**（`%hi(foo)` = `hi(foo 的块下标)`）——与源文本同义。
                    let val = match mi {
                        Some(m) => __apply_imm_fn(*m, block as i64),
                        None => block as i64,
                    };
                    if !__set_symbol_operand(&mut insts[*i], *oi, val) {
                        return Err(AsmError::Other(format!(
                            "line {line_no}: cannot resolve label '{sym}' at operand {oi}"
                        )));
                    }
                }
                Ok(insts)
            }

        /// 数字局部标签引用（`1b`/`1f`）→ `(编号, 方向)`；其它名字 → `None`。
        ///
        /// GNU as / LLVM MC 同款语义：`1b` 取**最近的上一个** `1:`、`1f` 取**下一个** `1:`。
        /// 判据只认"全数字 + 单个 `b`/`f`"，所以普通标签名（`.L1`、`foo1` 等）不受影响。
        fn __local_sym(s: &str) -> Option<(u32, char)> {
            let dir = s.chars().last()?;
            if dir != 'b' && dir != 'f' {
                return None;
            }
            let num = &s[..s.len() - 1];
            if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            num.parse::<u32>().ok().map(|n| (n, dir))
        }

        /// 行内注释剥离（`[meta].comment_char`，**整串**匹配：`#` / `//` / `;`）。
        fn strip_comment<'a>(line: &'a str, c: &str) -> &'a str {
            match line.find(c) {
                Some(i) => &line[..i],
                None => line,
            }
        }

        #pseudo_helpers

        /// `.byte` 值求值：表达式（数字/符号常量/算术）→ u8。
        /// 越界（<0 或 >255）返回 None（调用方报错，不静默截断）。
        fn __eval_byte(t: &str) -> Option<u8> {
            let toks = __lex(t).ok()?;
            let mut it = __Iter { toks: &toks, pos: 0 };
            let v = __expr(&mut it, false)?;
            if !it.eof() {
                return None;
            }
            if !(0..=255).contains(&v) {
                return None;
            }
            Some(v as u8)
        }

        /// `.word/.hword/.dword` 值求值：表达式 → i64（截断由调用方按宽度）。
        fn __eval_word(t: &str) -> Option<i64> {
            let toks = __lex(t).ok()?;
            let mut it = __Iter { toks: &toks, pos: 0 };
            let v = __expr(&mut it, false)?;
            if !it.eof() {
                return None;
            }
            Some(v)
        }

        /// 字符串字面量解析：`"..."`（支持 \\n \\t \\\" \\\\ 转义）。
        fn parse_string_lit(t: &str) -> Option<String> {
            let t = t.trim();
            let body = t.strip_prefix('"').and_then(|x| x.strip_suffix('"'))?;
            let mut out = String::new();
            let mut cs = body.chars();
            while let Some(c) = cs.next() {
                if c == '\\' {
                    match cs.next()? {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '0' => out.push('\0'),
                        other => {
                            out.push('\\');
                            out.push(other);
                        }
                    }
                } else {
                    out.push(c);
                }
            }
            Some(out)
        }

        /// `.macro name args...` / `.endm` 展开：收集宏定义，调用点按参数
        /// 文本替换展开。嵌套调用支持（展开深度上限 16 防递归死循环）。
        /// 宏体中的参数以 `\arg` 或 `%arg` 引用（简化：`\arg`）。
        fn __expand_macros(source: &str) -> Result<String, String> {
            #[derive(Clone)]
            struct Macro {
                params: Vec<String>,
                body: Vec<String>,
            }
            let mut macros: std::collections::HashMap<String, Macro> =
                std::collections::HashMap::new();
            let mut out_lines: Vec<String> = Vec::new();
            let mut lines = source.lines().peekable();
            let mut depth = 0usize;
            while let Some(line) = lines.next() {
                let trimmed = line.trim();
                if let Some(dir) = trimmed.strip_prefix(#dir_pre_lit) {
                    let (name, args) = match dir.split_once(char::is_whitespace) {
                        Some((n, a)) => (n.trim(), a.trim()),
                        None => (dir.trim(), ""),
                    };
                    if name == "macro" {
                        let (mname, params) = match args.split_once(char::is_whitespace) {
                            Some((m, p)) => (m, p),
                            None => (args, ""),
                        };
                        let params: Vec<String> = if params.is_empty() {
                            Vec::new()
                        } else {
                            params.split(',').map(|s| s.trim().to_string()).collect()
                        };
                        if macros.contains_key(mname) {
                            return Err(format!("macro '{mname}' 重复定义"));
                        }
                        let mut body: Vec<String> = Vec::new();
                        let mut found_end = false;
                        for bline in lines.by_ref() {
                            let bt = bline.trim();
                            if bt.strip_prefix(#dir_pre_lit)
                                .is_some_and(|d| d.trim() == "endm")
                            {
                                found_end = true;
                                break;
                            }
                            body.push(bline.to_string());
                        }
                        if !found_end {
                            return Err(format!("macro '{mname}' 缺少 .endm"));
                        }
                        macros.insert(
                            mname.to_string(),
                            Macro { params, body },
                        );
                        continue;
                    }
                    if name == "endm" {
                        return Err("orphan .endm（无 .macro）".into());
                    }
                }
                // 宏调用：`mname arg1, arg2`（首词是宏名）
                if let Some((head, rest)) = trimmed.split_once(char::is_whitespace) {
                    if let Some(m) = macros.get(head.trim()) {
                        let arg_strs: Vec<String> = if rest.trim().is_empty() {
                            Vec::new()
                        } else {
                            rest.split(',').map(|s| s.trim().to_string()).collect()
                        };
                        if arg_strs.len() != m.params.len() {
                            return Err(format!(
                                "宏 '{head}' 参数数不匹配：期望 {}、实际 {}",
                                m.params.len(),
                                arg_strs.len()
                            ));
                        }
                        // 参数替换（多轮直到无变化；`\arg`/`%arg` 引用）
                        let mut body = m.body.clone();
                        let mut rounds = 0;
                        loop {
                            rounds += 1;
                            if rounds > 16 {
                                return Err(format!("宏 '{head}' 展开超过 16 轮（递归?）"));
                            }
                            let mut changed = false;
                            let mut nb: Vec<String> = Vec::new();
                            for bl in &body {
                                let mut nl = bl.clone();
                                for (i, p) in m.params.iter().enumerate() {
                                    let rep = arg_strs.get(i).cloned().unwrap_or_default();
                                    for pat in [format!("\\{p}"), format!("%{p}")] {
                                        if nl.contains(&pat) {
                                            nl = nl.replace(&pat, &rep);
                                            changed = true;
                                        }
                                    }
                                }
                                nb.push(nl);
                            }
                            body = nb;
                            if !changed {
                                break;
                            }
                        }
                        // 嵌套宏：展开后的行若仍是宏调用，递归展开（模拟宏内宏）。
                        // 嵌套宏体应**就地**插入当前位置（保持源顺序）——用 Vec
                        // 索引扫描而非队列（队列会把嵌套体放到队尾，颠倒顺序）。
                        let mut pending_lines: Vec<String> = body;
                        let mut expanded_out: Vec<String> = Vec::new();
                        let mut guard = 0;
                        while !pending_lines.is_empty() {
                            let pl = pending_lines.remove(0);
                            guard += 1;
                            if guard > 64 {
                                return Err(format!("宏 '{head}' 嵌套展开超过 64 行（递归?）"));
                            }
                            let pt = pl.trim();
                            if let Some((ph, pr)) = pt.split_once(char::is_whitespace) {
                                if let Some(pm) = macros.get(ph.trim()) {
                                    let pargs: Vec<String> = if pr.trim().is_empty() {
                                        Vec::new()
                                    } else {
                                        pr.split(',').map(|s| s.trim().to_string()).collect()
                                    };
                                    if pargs.len() != pm.params.len() {
                                        return Err(format!(
                                            "宏 '{ph}' 参数数不匹配：期望 {}、实际 {}",
                                            pm.params.len(),
                                            pargs.len()
                                        ));
                                    }
                                    let mut pbody = pm.body.clone();
                                    let mut prounds = 0;
                                    loop {
                                        prounds += 1;
                                        if prounds > 16 {
                                            return Err(format!("宏 '{ph}' 展开超过 16 轮"));
                                        }
                                        let mut pchanged = false;
                                        let mut pnb: Vec<String> = Vec::new();
                                        for bl in &pbody {
                                            let mut nl = bl.clone();
                                            for (i, p) in pm.params.iter().enumerate() {
                                                let rep =
                                                    pargs.get(i).cloned().unwrap_or_default();
                                                for pat in [format!("\\{p}"), format!("%{p}")] {
                                                    if nl.contains(&pat) {
                                                        nl = nl.replace(&pat, &rep);
                                                        pchanged = true;
                                                    }
                                                }
                                            }
                                            pnb.push(nl);
                                        }
                                        pbody = pnb;
                                        if !pchanged {
                                            break;
                                        }
                                    }
                                    // 就地插入：嵌套体插到当前扫描位置
                                    for bl in pbody.into_iter().rev() {
                                        pending_lines.insert(0, bl);
                                    }
                                    continue;
                                }
                            }
                            expanded_out.push(pl);
                        }
                        out_lines.extend(expanded_out);
                        continue;
                    }
                }
                out_lines.push(line.to_string());
            }
            Ok(out_lines.join("\n"))
        }
    }
}

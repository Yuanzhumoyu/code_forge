//! 标签发射序列由目标声明；寄存器分配保持原指令可见，最终布局才绑定局部边界。
//! 不插入宿主架构判断、不按固定字节数跳过长分支，也不隐藏新的虚拟寄存器。
use super::InstInfo;
use crate::dsl::{model::*, register_alloc};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeMap;

struct Sequence {
    children: Vec<TokenStream>,
    labels: BTreeMap<String, usize>,
    clobbers: Vec<(RegClass, u32)>,
}

fn local_ident(labels: &BTreeMap<String, usize>, name: &str) -> syn::Ident {
    // TOML 标签名字是用户数据；按目录序号生成标识符，避免非法字符和归一化碰撞。
    let index = labels
        .keys()
        .position(|key| key == name)
        .expect("declared local label");
    format_ident!("__sequence_label_{index}")
}

pub(crate) fn validate(model: &IsaModel) -> Result<(), String> {
    // 模型校验允许只描述字段的片段；没有此声明时，不提前要求完整编码形态。
    if !model
        .instructions
        .iter()
        .any(|inst| inst.label_sequence.is_some())
    {
        return Ok(());
    }
    let infos = super::collect_inst_infos(model)?;
    for source in &infos {
        parse(source, &infos, model)?;
    }
    Ok(())
}

fn parse(
    source: &InstInfo,
    infos: &[InstInfo],
    model: &IsaModel,
) -> Result<Option<Sequence>, String> {
    let Some(declaration) = &source.inst.label_sequence else {
        return Ok(None);
    };
    let bad = |why: &str| format!("[inst.{}].label_sequence: {why}", source.inst.name);
    // InstInfo 的第一个名字是编码位域；占位符使用作者在 asm 中声明的名字。
    let operand_names: Vec<_> = source
        .inst
        .ops
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|entry| entry.split(':').next().unwrap().trim())
        .collect();
    if declaration.insts.is_empty()
        || !source.inst.effect.contains(&Effect::Branch)
        || source
            .inst
            .effect
            .iter()
            .any(|effect| *effect != Effect::Branch)
        || source
            .operands
            .iter()
            .filter(|(_, _, slot, _)| slot.kind == OperandKind::Label)
            .count()
            != 1
    {
        return Err(bad("仅接受带唯一标签的条件分支与非空序列"));
    }
    for (name, &boundary) in &declaration.labels {
        if name.is_empty()
            || name.trim() != name
            || boundary > declaration.insts.len()
            || operand_names.contains(&name.as_str())
        {
            return Err(bad("局部标签必须是独立名字，且指向实际子指令边界"));
        }
    }
    let mut children = Vec::new();
    let mut clobbers = Vec::new();
    let mut local_uses = std::collections::BTreeSet::new();
    let mut target_uses = 0usize;
    let fixed = model.machine.as_ref().map(|machine| &machine.fixed);
    let is_fixed = |class, index| {
        fixed.is_some_and(|names| {
            names
                .iter()
                .any(|name| register_alloc::named(model, name).ok() == Some((class, index)))
        })
    };
    for text in &declaration.insts {
        let (name, args) = text
            .trim()
            .split_once(char::is_whitespace)
            .unwrap_or((text.trim(), ""));
        let mut candidates = infos.iter().filter(|info| info.inst.name == name);
        let child = candidates
            .next()
            .ok_or_else(|| bad("子指令未声明或名字有歧义"))?;
        if candidates.next().is_some() {
            return Err(bad("子指令名字有歧义"));
        }
        if child
            .inst
            .requires
            .iter()
            .any(|feature| !source.inst.requires.contains(feature))
        {
            return Err(bad("子指令不能增加原分支未声明的CPU扩展"));
        }
        if child.inst.effect.iter().any(|effect| {
            !matches!(
                effect,
                Effect::Pure | Effect::Branch | Effect::Jump | Effect::Call
            )
        }) {
            return Err(bad("序列不能添加内存、系统或返回副作用"));
        }
        let args: Vec<_> = if args.is_empty() {
            vec![]
        } else {
            args.split(',').map(str::trim).collect()
        };
        if args.len() != child.operands.len() {
            return Err(bad("子指令必须显式绑定全部操作数"));
        }
        let mut fields = Vec::new();
        let mut writes_link = false;
        for (arg, (_, fid, slot, role)) in args.into_iter().zip(&child.operands) {
            let placeholder = arg.strip_prefix('{').and_then(|arg| arg.strip_suffix('}'));
            let value = if let Some(name) = placeholder {
                if let Some((_, source_fid, source_slot, source_role)) = operand_names
                    .iter()
                    .position(|operand| *operand == name)
                    .and_then(|index| source.operands.get(index))
                {
                    if source_slot.kind != slot.kind
                        || *role != OperandRole::In
                        || *source_role != OperandRole::In
                    {
                        return Err(bad("转发操作数必须保留类型与只读方向"));
                    }
                    if slot.kind == OperandKind::Reg && source_slot.classes() != slot.classes() {
                        return Err(bad("转发寄存器必须保留目标视图类别"));
                    }
                    if slot.kind == OperandKind::Cond && source_slot.cond_bank != slot.cond_bank {
                        return Err(bad("转发条件槽必须保留条件银行"));
                    }
                    if slot.kind == OperandKind::Imm
                        && (source_slot.unit() != slot.unit()
                            || source_slot.imm_range() != slot.imm_range())
                    {
                        return Err(bad("转发立即数必须保留数值范围与单位"));
                    }
                    if slot.kind == OperandKind::Reg && slot.registers.is_some() {
                        // 编码目录可以不同，但必须接受原槽的全部物理身份。
                        let classes = source_slot
                            .classes()
                            .ok_or_else(|| bad("转发槽须声明寄存器类别"))?;
                        for register in register_alloc::topology(model)? {
                            if classes.contains(&register.class)
                                && super::register_encoding::accepts(
                                    model,
                                    source_slot,
                                    register.class,
                                    register.slot,
                                )?
                                && !super::register_encoding::accepts(
                                    model,
                                    slot,
                                    register.class,
                                    register.slot,
                                )?
                            {
                                return Err(bad("子指令编码目录缩小了原寄存器槽"));
                            }
                        }
                    }
                    if slot.kind == OperandKind::Label {
                        target_uses += 1;
                    }
                    quote! { *#source_fid }
                } else if declaration.labels.contains_key(name) {
                    if slot.kind != OperandKind::Label {
                        return Err(bad("局部标签只能绑定标签槽"));
                    }
                    local_uses.insert(name.to_owned());
                    let local = local_ident(&declaration.labels, name);
                    quote! { i64::from(#local.id()) }
                } else {
                    return Err(bad("占位符必须来自原操作数或局部标签声明"));
                }
            } else if slot.kind == OperandKind::Reg {
                let (class, index) =
                    register_alloc::named(model, arg).map_err(|_| bad("物理寄存器未声明"))?;
                if !super::register_encoding::accepts(model, slot, class, index)? {
                    return Err(bad("物理寄存器不满足子指令编码视图"));
                }
                if *role != OperandRole::Out && !is_fixed(class, index) {
                    return Err(bad(
                        "新增物理读取必须来自目标固定寄存器，不能借用仍然活跃的分配值",
                    ));
                }
                if *role != OperandRole::In {
                    if !clobbers.contains(&(class, index)) {
                        clobbers.push((class, index));
                    }
                    writes_link |= model
                        .machine
                        .as_ref()
                        .and_then(|machine| machine.link.as_deref())
                        .is_some_and(|link| {
                            register_alloc::named(model, link).ok() == Some((class, index))
                        });
                }
                quote! { Reg::from_index(#index, #class) }
            } else if matches!(slot.kind, OperandKind::Imm | OperandKind::Label) {
                let value = super::integration::parse_i64_lit(arg)
                    .map_err(|_| bad("立即数必须是显式整数"))?;
                if slot.kind == OperandKind::Label
                    || slot
                        .imm_range()
                        .is_some_and(|(lo, hi)| !(lo..=hi).contains(&value))
                    || value % slot.unit() != 0
                {
                    return Err(bad("标签必须使用符号；立即数必须满足字段范围与单位"));
                }
                quote! { #value }
            } else {
                return Err(bad("该子指令槽尚无显式绑定契约"));
            };
            fields.push(quote! { #fid: #value });
        }
        if child.inst.effect.contains(&Effect::Call)
            && (writes_link || !child.inst.effect.contains(&Effect::Jump))
        {
            return Err(bad("不能在条件分支内隐藏函数调用及其ABI破坏集"));
        }
        for name in child.inst.implicit_regs.as_deref().unwrap_or(&[]) {
            let reg = register_alloc::named(model, name)?;
            if !clobbers.contains(&reg) {
                clobbers.push(reg);
            }
        }
        let variant = &child.vn;
        children.push(quote! { Inst::#variant { #(#fields),* } });
    }
    if target_uses != 1 || local_uses.len() != declaration.labels.len() {
        return Err(bad("原跳转目标必须使用一次，局部标签不得闲置"));
    }
    Ok(Some(Sequence {
        children,
        labels: declaration.labels.clone(),
        clobbers,
    }))
}

pub(super) fn clobbers(
    source: &InstInfo,
    infos: &[InstInfo],
    model: &IsaModel,
) -> Result<Vec<(RegClass, u32)>, String> {
    Ok(parse(source, infos, model)?
        .map(|sequence| sequence.clobbers)
        .unwrap_or_default())
}

pub(super) fn emission(
    source: &InstInfo,
    infos: &[InstInfo],
    model: &IsaModel,
) -> Result<Option<TokenStream>, String> {
    let Some(sequence) = parse(source, infos, model)? else {
        return Ok(None);
    };
    let locals = sequence.labels.keys().map(|name| {
        let local = local_ident(&sequence.labels, name);
        quote! { let #local = sink.new_label(); }
    });
    let fields = source.operands.iter().map(|(_, field, _, _)| field);
    let variant = &source.vn;
    let mut steps = Vec::new();
    for boundary in 0..=sequence.children.len() {
        for (name, &target) in &sequence.labels {
            if target == boundary {
                let local = local_ident(&sequence.labels, name);
                steps.push(quote! { sink.bind_label(#local); });
            }
        }
        if let Some(child) = sequence.children.get(boundary) {
            // 子指令直接按声明编码；相反条件本身也可有序列，禁止递归展开。
            steps.push(quote! { Self::emit(&#child, sink, false)?; });
        }
    }
    Ok(Some(quote! {
        if __expand_labels {
            return sink.label_sequence(|sink, __long| {
                if !__long { return Self::emit(inst, sink, false); }
                let Inst::#variant { #(#fields),* } = inst else { unreachable!() };
                #(#locals)*
                #(#steps)*
                Ok(())
            });
        }
    }))
}

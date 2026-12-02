//! 操作数编码不是物理身份。编解码与文本匹配共享同一张可逆表，
//! 不按寄存器名字、编号或 ISA 名称推断特殊语义。
use super::{InstInfo, get_bf};
use crate::dsl::{model::*, register_alloc};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeSet;

pub(crate) fn encoder(slot: &OperandSlot) -> syn::Ident {
    // 槽名允许非 Rust 标识符字符；逐字节编码保证无碰撞。
    let suffix: String = slot.name.bytes().map(|b| format!("{b:02x}")).collect();
    format_ident!("__reg_encode_{suffix}")
}

fn decoder(slot: &OperandSlot) -> syn::Ident {
    format_ident!("{}_decode", encoder(slot))
}

pub(crate) fn entries(
    m: &IsaModel,
    slot: &OperandSlot,
) -> Result<Vec<(RegClass, u32, u32)>, String> {
    let Some(table) = &slot.registers else {
        return Ok(Vec::new());
    };
    let error = |reason: &str| format!("[operand.{}].registers: {reason}", slot.name);
    if !(slot.kind == OperandKind::Reg || (m.is_prefix_scan() && slot.kind == OperandKind::Mem))
        || slot.encode.is_some()
    {
        return Err(error(
            "requires a reg operand without a multi-field value encoding",
        ));
    }
    if table.is_empty() {
        return Err(error("must not be empty"));
    }
    let mut identities = BTreeSet::new();
    let mut codes = BTreeSet::new();
    let mut result = Vec::new();
    for (name, &code) in table {
        let (class, index) = register_alloc::named(m, name).map_err(|e| error(&e))?;
        if slot
            .classes()
            .is_some_and(|classes| !classes.contains(&class))
        {
            return Err(error(&format!("{name} is outside the declared classes")));
        }
        if !identities.insert((class, index)) {
            return Err(error(&format!(
                "{name} repeats a register identity through an alias"
            )));
        }
        // 前缀已决定宽度／地址类，同一编码可在不同类中复用；定宽路径仍以
        // 编码唯一反查，不能把宽度信息凭空带进没有前缀的格式。
        let discriminator = m.is_prefix_scan().then_some(class);
        if !codes.insert((discriminator, code)) {
            return Err(error(&format!(
                "duplicate encoding {code}; decoding must be unique"
            )));
        }
        result.push((class, index, code));
    }
    result.sort_by_key(|&(_, _, code)| code);
    Ok(result)
}

/// 声明期的准入查询与编码表共用身份解析；帧基址、专用暂存寄存器也必须
/// 遵守操作数集合，不能凭寄存器类别相同就认为指令一定可用。
pub(crate) fn accepts(
    model: &IsaModel,
    slot: &OperandSlot,
    class: RegClass,
    index: u32,
) -> Result<bool, String> {
    if slot.kind != OperandKind::Reg
        || slot
            .classes()
            .is_some_and(|classes| !classes.contains(&class))
    {
        return Ok(false);
    }
    Ok(slot.registers.is_none()
        || entries(model, slot)?
            .iter()
            .any(|&(c, i, _)| (c, i) == (class, index)))
}

/// 运行时已持有编码视图时的同一准入判断。无表的槽仍须检查类别，
/// 有表的槽直接消费公共编码函数，禁止建立另一张特殊寄存器名单。
pub(crate) fn accepts_expr(slot: &OperandSlot, reg: TokenStream) -> TokenStream {
    if slot.registers.is_some() {
        let encoder = encoder(slot);
        quote! { #encoder(#reg).is_some() }
    } else if let Some(classes) = slot.classes() {
        quote! { [#(#classes),*].contains(&<Reg as forge_ir::PhysReg>::class(#reg)) }
    } else {
        quote! { true }
    }
}

pub(crate) fn generate(m: &IsaModel, infos: &[InstInfo]) -> Result<TokenStream, String> {
    let mut helpers = Vec::new();
    for slot in &m.operand_slots {
        if slot.registers.is_none() {
            continue;
        }
        let entries = entries(m, slot)?;
        // 校验每一个使用点的位域。稀疏或散布字段不能只检查最高位，
        // 否则中间空洞会在 __place 中被静默丢弃。
        for info in infos.iter().filter(|_| !m.is_prefix_scan()) {
            for (field, _, used, _) in &info.operands {
                if used.name != slot.name {
                    continue;
                }
                let bf = get_bf(m, field)?;
                let low_mask = |width: u32| {
                    u32::MAX
                        .checked_shr(32u32.saturating_sub(width))
                        .unwrap_or(0)
                };
                let mask = if let Some(pieces) = &bf.pieces {
                    pieces.iter().fold(0u32, |mask, p| {
                        mask | low_mask(p.width).checked_shl(p.shift).unwrap_or(0)
                    })
                } else {
                    low_mask(bf.width.unwrap_or(0))
                };
                for &(_, _, code) in &entries {
                    if code & !mask != 0 {
                        return Err(format!(
                            "[inst.{}]: [operand.{}].registers encoding {code} does not fit field {field}",
                            info.inst.name, slot.name
                        ));
                    }
                }
            }
        }
        let enc = encoder(slot);
        let dec = decoder(slot);
        let enc_arms = entries.iter().map(|&(class, index, code)| {
            quote! {
                (#class, #index) => Some(#code),
            }
        });
        let dec_arms = entries.iter().map(|&(class, index, code)| {
            let pattern = if m.is_prefix_scan() { quote! { (#class, #code) } } else { quote! { #code } };
            quote! { #pattern => <Reg as TryFrom<RegRef>>::try_from(RegRef::new(#class, #index)).ok(), }
        });
        let (dec_args, dec_key) = if m.is_prefix_scan() {
            (
                quote! { class: RegClass, code: u32 },
                quote! { (class, code) },
            )
        } else {
            (quote! { code: u32 }, quote! { code })
        };
        helpers.push(quote! {
            fn #enc(reg: Reg) -> Option<u32> {
                match (<Reg as forge_ir::PhysReg>::class(reg), <Reg as forge_ir::PhysReg>::to_index(reg)) {
                    #(#enc_arms)* _ => None
                }
            }
            fn #dec(#dec_args) -> Option<Reg> {
                match #dec_key { #(#dec_arms)* _ => None }
            }
        });
    }
    Ok(quote! { #(#helpers)* })
}

/// 前缀格式的类别由操作数宽度或地址宽度决定；物理身份只从该类的编码表反查。
pub(crate) fn decode_class(
    slot: &OperandSlot,
    raw: TokenStream,
    class: TokenStream,
) -> TokenStream {
    if slot.registers.is_some() {
        let dec = decoder(slot);
        quote! { #dec(#class, #raw) }
    } else {
        quote! { <Reg as TryFrom<RegRef>>::try_from(RegRef::new(#class, #raw)).ok() }
    }
}

/// Option 留给候选守卫判断；保留编码洞不会触发 from_index 的兜底或 panic。
pub(crate) fn decode(slot: &OperandSlot, raw: TokenStream) -> TokenStream {
    if slot.registers.is_some() {
        let dec = decoder(slot);
        quote! { u32::try_from(#raw).ok().and_then(#dec) }
    } else {
        let class = super::reg_class_expr(slot);
        quote! { u32::try_from(#raw).ok().and_then(|code|
            <Reg as TryFrom<RegRef>>::try_from(RegRef::new(#class, code)).ok()
        ) }
    }
}

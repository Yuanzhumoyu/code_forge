//! 定宽重定位直接使用谱面位段和常量位匹配，不经 decode 的别名优先级。
use super::{InstInfo, get_bf, single, single_field};
use crate::dsl::model::*;
use proc_macro2::TokenStream;
use quote::quote;

/// 全局地址与序言符号物化共用字段描述。重定位覆盖哪几个字节由编码声明决定，
/// 不能从指针宽度或具体指令名猜测；命名位段还须保留语义名供对象层和 JIT 使用。
pub(super) struct SymbolField {
    pub field: syn::Ident,
    pub name: String,
    pub width: u32,
    pub fixed: bool,
    pub marker: bool,
    pub absolute: bool,
    pub kind: TokenStream,
    pub addend: i64,
}

pub(super) fn symbol_field(
    info: &InstInfo,
    model: &IsaModel,
) -> Result<Option<SymbolField>, String> {
    let Some(name) = info.inst.reloc.as_deref() else {
        return Ok(None);
    };
    let def = model
        .reloc
        .iter()
        .find(|r| r.name == name)
        .ok_or_else(|| format!("[inst.{}]: unknown relocation {name}", info.inst.name))?;
    // 无 operand 的声明属于分支标签，由标签路径处理。
    let Some(slot_name) = def.operand.as_deref() else {
        return Ok(None);
    };
    let (_, field, slot, _) = info
        .operands
        .iter()
        .find(|(_, _, s, _)| s.name == slot_name)
        .ok_or_else(|| {
            format!(
                "[inst.{}]: relocation {name} operand {slot_name} is missing",
                info.inst.name
            )
        })?;
    let marker = slot.is_marker();
    let fixed = !model.is_prefix_scan();
    let width = if fixed {
        model.inst_width_bytes(&info.inst)?
    } else {
        let bits = slot
            .width
            .or(info.form.imm)
            .or_else(|| def.width.and_then(|n| n.checked_mul(8)))
            .ok_or_else(|| format!("[asm.reloc.{name}]: missing operand or relocation width"))?;
        bits.div_ceil(8)
    };
    if width == 0 || def.width.is_some_and(|n| n != width) {
        return Err(format!(
            "[asm.reloc.{name}]: relocation width disagrees with encoding field"
        ));
    }
    if def.fixup.is_some_and(|f| (f == RelocFixup::Inst) != fixed) {
        return Err(format!(
            "[asm.reloc.{name}]: fixup location disagrees with encoding field"
        ));
    }
    let absolute = def.semantics == RelocSemantics::Absolute;
    let relative = def.semantics.address_is_relative(def.pc_relative)?;
    let adjustment = if fixed || !relative {
        0
    } else {
        i8::try_from(-i64::from(width)).map_err(|_| "PC adjustment exceeds relocation format")?
    };
    let kind = kind(def.semantics, width, relative, adjustment, def.page_bits);
    Ok(Some(SymbolField {
        field: field.clone(),
        name: name.into(),
        width,
        fixed,
        marker,
        absolute,
        kind,
        addend: def.addend.unwrap_or(0),
    }))
}

/// 指令立即数和标签共用语义到记录的映射，不能把 GOT 默认为直接 PC 相对。
pub(super) fn kind(
    semantics: RelocSemantics,
    width: u32,
    relative: bool,
    adjustment: i8,
    page_bits: u8,
) -> TokenStream {
    let width = proc_macro2::Literal::u32_unsuffixed(width);
    let adjustment = proc_macro2::Literal::i8_unsuffixed(adjustment);
    match semantics {
        RelocSemantics::Absolute => quote! { crate::RelocKind::absolute(#width) },
        RelocSemantics::PcRelative if page_bits == 0 => {
            quote! { crate::RelocKind::relative(#width, #adjustment) }
        }
        RelocSemantics::PcRelative | RelocSemantics::Got => {
            let target = if semantics == RelocSemantics::Got {
                quote! { crate::RelocationTarget::Got }
            } else {
                quote! { crate::RelocationTarget::Direct }
            };
            let base = if relative {
                quote! { crate::AddressBase::Relative { adjustment: #adjustment, page_bits: #page_bits } }
            } else {
                quote! { crate::AddressBase::Absolute }
            };
            quote! { crate::RelocKind::address(#width, #target, #base) }
        }
        tls => {
            let tag = tls.tls_kind().expect("TLS 语义投影完整").wire_tag();
            quote! { crate::RelocKind::Tls { width: #width,
            kind: forge_ir::TlsRelocationKind::from_wire_tag(#tag).expect("已验证的 TLS 语义"),
            relative: #relative,
            adjustment: #adjustment } }
        }
    }
}

/// 与汇编修饰共享表达式数据，链接计算使用 checked i128，不把地址截成 i64。
pub(super) fn expression(expr: &syn::Expr) -> Result<TokenStream, String> {
    Ok(match expr {
        syn::Expr::Path(path) if path.path.is_ident("value") => quote! { value },
        syn::Expr::Lit(lit) => {
            let syn::Lit::Int(n) = &lit.lit else {
                return Err("relocation expression requires integer literals".into());
            };
            let n: i128 = n.base10_parse().map_err(|e| format!("{e}"))?;
            quote! { #n }
        }
        syn::Expr::Paren(p) => expression(&p.expr)?,
        syn::Expr::Unary(u) => {
            let x = expression(&u.expr)?;
            match u.op {
                syn::UnOp::Neg(_) => {
                    quote! { (#x).checked_neg().ok_or_else(|| crate::IrError::Emit("relocation expression overflow".into()))? }
                }
                syn::UnOp::Not(_) => quote! { !(#x) },
                _ => return Err("unsupported relocation unary operator".into()),
            }
        }
        syn::Expr::Binary(b) => {
            let x = expression(&b.left)?;
            let y = expression(&b.right)?;
            let operation = match &b.op {
                syn::BinOp::Add(_) => quote! { (#x).checked_add(#y) },
                syn::BinOp::Sub(_) => quote! { (#x).checked_sub(#y) },
                syn::BinOp::Mul(_) => quote! { (#x).checked_mul(#y) },
                syn::BinOp::Div(_) => quote! { (#x).checked_div(#y) },
                syn::BinOp::Rem(_) => quote! { (#x).checked_rem(#y) },
                syn::BinOp::Shr(_) => {
                    quote! { { let lhs = #x; let rhs = #y; u32::try_from(rhs).ok().and_then(|n| lhs.checked_shr(n)) } }
                }
                syn::BinOp::Shl(_) => {
                    quote! { { let lhs = #x; let rhs = #y; u32::try_from(rhs).ok().filter(|&n| n < 127).and_then(|n| lhs.checked_mul(1i128 << n)) } }
                }
                syn::BinOp::BitAnd(_) => return Ok(quote! { (#x) & (#y) }),
                syn::BinOp::BitOr(_) => return Ok(quote! { (#x) | (#y) }),
                syn::BinOp::BitXor(_) => return Ok(quote! { (#x) ^ (#y) }),
                _ => return Err("unsupported relocation binary operator".into()),
            };
            quote! { (#operation).ok_or_else(|| crate::IrError::Emit("relocation expression overflow".into()))? }
        }
        _ => return Err("unsupported relocation expression".into()),
    })
}

fn pieces(
    model: &IsaModel,
    name: &str,
    slot: &OperandSlot,
) -> Result<Vec<(u32, u32, u32)>, String> {
    let fields: Vec<_> = if let Some(fields) = &slot.fields {
        if slot.encode != Some(SlotEncode::Slice) {
            return Err("relocation requires linear bit slices".into());
        }
        fields.iter().map(String::as_str).collect()
    } else {
        vec![name]
    };
    let mut out = Vec::new();
    let mut source = 0;
    for name in fields {
        let bf = get_bf(model, name)?;
        if let Some(parts) = &bf.pieces {
            for p in parts {
                out.push((p.offset, p.width, p.shift + source));
            }
            source += parts.iter().map(|p| p.shift + p.width).max().unwrap_or(0);
        } else {
            let (offset, width) = single(bf);
            out.push((offset, width, source));
            source += width;
        }
    }
    Ok(out)
}

pub(super) fn generate(
    infos: &[InstInfo],
    model: &IsaModel,
) -> Result<(TokenStream, TokenStream), String> {
    if model.is_prefix_scan() {
        return Ok((quote! {}, quote! {}));
    }
    let little = model.meta.endian == Endian::Little;
    let endian = if little {
        quote! { crate::ir::Endianness::Little }
    } else {
        quote! { crate::ir::Endianness::Big }
    };
    let mut arms = Vec::new();
    for info in infos {
        for (name, _, slot, _) in &info.operands {
            let defs: Vec<_> = model
                .reloc
                .iter()
                .filter(|def| {
                    def.operand.as_deref() == Some(slot.name.as_str())
                        || (def.operand.is_none()
                            && slot.kind == OperandKind::Label
                            && info.inst.reloc.as_deref() == Some(def.name.as_str()))
                })
                .map(Some)
                .chain((slot.kind == OperandKind::Label).then_some(None))
                .collect();
            for def in defs {
                let width = model.inst_width_bytes(&info.inst)? as usize;
                let is_absolute = def.is_some_and(|d| d.semantics == RelocSemantics::Absolute);
                let needs_got = def.is_some_and(|d| d.semantics == RelocSemantics::Got);
                let page_bits = def.map_or(0, |d| d.page_bits);
                let tls = def.and_then(|d| d.semantics.tls_kind());
                let relative =
                    def.map_or(Ok(true), |d| d.semantics.address_is_relative(d.pc_relative))?;
                let tls_kind = if let Some(tls) = tls {
                    let tag = tls.wire_tag();
                    quote! { forge_ir::TlsRelocationKind::from_wire_tag(#tag) }
                } else {
                    quote! { None }
                };
                let semantic = def.map_or("", |d| d.name.as_str());
                let opcode = info.inst.opcode.ok_or("missing relocation opcode")?;
                let (offset, bits) = single(single_field(
                    model,
                    info.form
                        .opcode_field
                        .as_deref()
                        .ok_or("missing opcode field")?,
                    "relocation opcode",
                )?);
                let mut conditions =
                    vec![quote! { __bits(&word, #offset as usize, #bits) == #opcode }];
                if let Some(fields) = &info.inst.fields {
                    for (name, value) in fields {
                        let (offset, bits) = single(single_field(model, name, "relocation match")?);
                        conditions
                            .push(quote! { __bits(&word, #offset as usize, #bits) == #value });
                    }
                }
                let parts: Vec<_> = if slot.is_marker() { Vec::new() } else { pieces(model, name, slot)? }.into_iter().map(|(offset,bits,source)| quote! {
                    crate::relocation::BitPiece { bit_offset: #offset, bits: #bits, source_bit: #source }
                }).collect();
                let value = if let Some(via) = def.and_then(|d| d.via.as_deref()) {
                    let expr = model
                        .conventions
                        .imm_fn
                        .as_ref()
                        .and_then(|defs| defs.iter().find(|d| d.name == via))
                        .ok_or_else(|| format!("unknown relocation transform {via}"))?;
                    let expr = syn::parse_str::<syn::Expr>(&expr.expr.replace("{0}", "value"))
                        .map_err(|e| e.to_string())?;
                    expression(&expr)?
                } else {
                    quote! { value }
                };
                let signed = slot.signed.unwrap_or(false);
                let unit = slot.unit() as u64;
                let write = if slot.is_marker() {
                    // 松弛标记只验证所属指令和语义，数值解析不会改写任何指令位。
                    quote! { Ok(()) }
                } else {
                    quote! { crate::relocation::write_bits(field, #value, #signed, #unit, #endian, &[#(#parts),*]) }
                };
                arms.push(quote! {
                    if semantic == #semantic && field.len() == #width && #(#conditions)&&* {
                        if kind.is_absolute() != #is_absolute
                            || kind.needs_got() != #needs_got || kind.tls_kind() != #tls_kind
                            || kind.is_relative() != #relative || kind.page_bits() != #page_bits {
                            return Err(crate::IrError::Emit("relocation semantics mismatch".into()));
                        }
                        return #write;
                    }
                });
            }
        }
    }
    if arms.is_empty() {
        return Ok((quote! {}, quote! {}));
    }
    Ok((
        quote! {
            /// 只改声明的位段；命名语义不会被零立即数或解码别名吞掉。
            pub struct RelocPatcherImpl;
            impl crate::machine::reloc_patcher::RelocPatcher for RelocPatcherImpl {
                fn encode(&self, field: &mut [u8], kind: crate::RelocKind, semantic: &str, value: i128, endian: crate::ir::Endianness) -> Result<(), crate::IrError> {
                    // 记录来自发射器；端序不一致说明字段描述不能按本谱解释。
                    if endian != #endian {
                        return Err(crate::IrError::Emit("relocation encoding endianness mismatch".into()));
                    }
                    let mut word = field.to_vec();
                    if !#little { word.reverse(); }
                    #(#arms)*
                    Err(crate::IrError::Emit(format!("unknown relocation encoding: {semantic} {kind:?}")))
                }
            }
        },
        quote! {
            fn reloc_patcher(&self) -> Option<std::sync::Arc<dyn crate::machine::reloc_patcher::RelocPatcher>> {
                Some(std::sync::Arc::new(RelocPatcherImpl))
            }
        },
    ))
}

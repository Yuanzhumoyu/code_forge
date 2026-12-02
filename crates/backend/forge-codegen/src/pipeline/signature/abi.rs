//! JIT 的计划投影与语言类型布局。这里不选择寄存器或调用约定。
use super::{JitSigShape, JitType};
#[cfg(any(feature = "jit", test))]
use forge_abi::TyView;
use forge_abi::{AbiPlan, Carrier, Placement, RegisterPart, RetLoc};
#[cfg(any(feature = "jit", test))]
use forge_ir::{DataLayout, TypeId, TypeStore};

/// 把计划中的对象片段显示成载体类型，向量位模式统一以字节表示。
fn append_parts(out: &mut Vec<JitType>, source: &JitType, parts: &[RegisterPart]) -> Option<()> {
    if parts.is_empty() || matches!(source, JitType::Vector { .. }) {
        out.push(source.clone().to_abi());
    } else {
        for part in parts {
            let bits = part.carrier.bits();
            out.push(match part.carrier {
                Carrier::Integer { .. } => JitType::Int { bits },
                Carrier::Float { format } => JitType::Float { format },
                Carrier::Vector { .. } if bits.is_multiple_of(8) => JitType::Vector {
                    elem: Box::new(JitType::Int { bits: 8 }),
                    lanes: bits / 8,
                },
                _ => return None,
            });
        }
    }
    Some(())
}

/// 外部类型面保留栈参数；它只用于显示和类型检查，物理匹配必须另外比较整份计划。
pub(crate) fn shape(source: &JitSigShape, plan: &AbiPlan) -> Option<JitSigShape> {
    let mut params = Vec::new();
    if matches!(plan.ret, RetLoc::Indirect { .. }) {
        params.push(JitType::Ptr { addr_space: 0 });
    }
    for arg in &plan.args {
        let ty = source.params.get(arg.index?)?;
        match arg.place {
            Placement::Ignore => {}
            Placement::Indirect { .. } => params.push(JitType::Ptr { addr_space: 0 }),
            // 分槽参数必须显示完整对象；仅显示寄存器前缀会丢掉栈尾的类型信息。
            Placement::RegStack { .. } => params.push(ty.clone().to_abi()),
            _ => append_parts(&mut params, ty, &arg.parts)?,
        }
    }
    let mut returns = Vec::new();
    if !matches!(plan.ret, RetLoc::Indirect { .. } | RetLoc::Void) {
        for (i, ty) in source.returns.iter().enumerate() {
            append_parts(&mut returns, ty, plan.ret_parts.get(i)?)?;
        }
    }
    if params
        .iter()
        .chain(&returns)
        .any(|t| matches!(t, JitType::UnsupportedAbi(_)))
    {
        return None;
    }
    Some(JitSigShape {
        params,
        returns,
        variadic: source.variadic,
    })
}

/// 恢复可表达的语言布局后复用唯一的 IR → TyView 投影。没有字段的不透明结构体
/// 只保留声明大小/对齐；需要字段的 ABI 分类器会拒绝，不能自行假设它是整数聚合。
#[cfg(any(feature = "jit", test))]
pub(crate) fn view(ty: &JitType, layout: &DataLayout) -> Result<TyView, String> {
    layout.validate().map_err(|error| error.to_string())?;
    if let JitType::Struct {
        size,
        align,
        fields,
        ..
    } = ty
        && fields.is_empty()
        && *size != 0
    {
        if *align == 0 || !align.is_power_of_two() {
            return Err("JIT 结构体对齐必须是非零 2 的幂".into());
        }
        return Ok(TyView::aggregate(*size, *align, vec![]));
    }
    let mut store = TypeStore::new();
    store.data_layout = layout.clone();
    let id = intern(ty, &mut store, 0)?;
    // 请求来自绑定调用者，尚未经过编译入口校验。先验证完整对象布局，
    // 才能进入假定类型已有效的公共 ABI 投影；溢出必须返回诊断而非 panic。
    store.layout(id).map_err(|error| error.to_string())?;
    Ok(TyView::from_ir_type(&store, id))
}

#[cfg(any(feature = "jit", test))]
fn intern(ty: &JitType, store: &mut TypeStore, depth: usize) -> Result<TypeId, String> {
    if depth > 64 {
        return Err("JIT 类型嵌套过深".into());
    }
    Ok(match ty {
        JitType::Bool => TypeId::BOOL,
        JitType::Int { bits } if *bits != 0 => store.int_ty(*bits),
        JitType::Float { format } if format.checked_total_bits().is_some() => {
            store.float_ty_fmt(*format)
        }
        JitType::Ptr { addr_space } => store.pointer_ty(*addr_space),
        JitType::Function { .. } => TypeId::PTR,
        JitType::Enum { repr, variants } if variants.iter().all(|v| v.fields.is_empty()) => {
            intern(repr, store, depth + 1)?
        }
        JitType::Struct {
            size,
            align,
            packed,
            fields,
        } => {
            let ids = fields
                .iter()
                .map(|f| intern(f, store, depth + 1))
                .collect::<Result<Vec<_>, _>>()?;
            let id = store.struct_anon(ids, *packed);
            let layout = store.layout(id).map_err(|error| error.to_string())?;
            if layout.size != *size || layout.align != *align {
                return Err(
                    "JIT 结构体声明与目标字段布局不一致；显式偏移/过对齐布局尚未建模".into(),
                );
            }
            id
        }
        JitType::Array { elem, len } => {
            let elem = intern(elem, store, depth + 1)?;
            // 大小与步长统一交给 IR 布局查询，避免在绑定层维护第二套公式。
            store.array_ty(elem, *len)
        }
        JitType::Vector { elem, lanes } if *lanes != 0 => {
            if !matches!(elem.as_ref(), JitType::Int { .. } | JitType::Float { .. }) {
                return Err("JIT 向量元素必须是整数或浮点标量".into());
            }
            let elem = intern(elem, store, depth + 1)?;
            store.vector_ty(elem, *lanes)
        }
        _ => return Err(format!("JIT 无法规划此类型：{ty:?}")),
    })
}

#[cfg(test)]
mod format_tests {
    use super::*;
    use forge_ir::{Endianness, ir::types::FloatFmt};

    #[test]
    fn jit_views_preserve_exact_formats_through_compound_types() {
        for bytes in [1u32, 2, 3, 4, 8] {
            for endian in [Endianness::Little, Endianness::Big] {
                let mut layout = DataLayout {
                    endianness: endian,
                    ..Default::default()
                };
                layout
                    .pointer_layout
                    .insert(0, (bytes, bytes.next_power_of_two()));
                for format in [
                    FloatFmt::F16,
                    FloatFmt::BF16,
                    FloatFmt::new(7, 16),
                    FloatFmt::F128,
                    FloatFmt::new(15, 240),
                ] {
                    let mut store = TypeStore::with_data_layout(layout.clone());
                    let scalar = store.float_ty_fmt(format);
                    let vector = store.vector_ty(scalar, 2);
                    let object = store.struct_anon(vec![scalar, vector], false);
                    for id in [scalar, vector, object] {
                        let shape = JitType::from_ir(&store, id);
                        assert_eq!(
                            view(&shape, &layout).unwrap(),
                            TyView::from_ir_type(&store, id)
                        );
                    }
                    assert_eq!(JitType::from_ir(&store, scalar), JitType::Float { format });
                }
            }
        }
        for format in [
            FloatFmt::new(0, 7),
            FloatFmt::new(3, 0),
            FloatFmt::new(255, u16::MAX),
        ] {
            assert!(view(&JitType::Float { format }, &DataLayout::default()).is_err());
        }
    }
}

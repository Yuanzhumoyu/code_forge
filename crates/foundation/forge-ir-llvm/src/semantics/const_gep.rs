//! 常量 GEP 与指令 GEP 使用相同目标布局：第一索引跨完整对象，后续才下钻。
//! 算术按指针表示宽度回绕；索引先按自身位宽取有符号值，再扩展或截断。
use super::*;

/// 表达式语法允许省略嵌套结果的重复类型，按转换节点恢复，不能默认成 ptr64。
pub(super) fn result_type<'a>(declared: &'a ParsedType, value: &'a ConstExpr) -> &'a ParsedType {
    if !matches!(declared, ParsedType::Void) {
        return declared;
    }
    match value {
        ConstExpr::PtrToInt { to_ty, .. }
        | ConstExpr::IntToPtr { to_ty, .. }
        | ConstExpr::Bitcast { to_ty, .. }
        | ConstExpr::AddrSpaceCast { to_ty, .. } => to_ty,
        ConstExpr::Cast { to, .. } => to,
        ConstExpr::GetElementPtr { op_ty, ptr, .. } => result_type(op_ty, ptr),
        _ => declared,
    }
}

pub(super) fn evaluate(
    ctx: &TypeContext,
    indexed: &ParsedType,
    pointer: &ParsedType,
    base: i128,
    indices: &[(ParsedType, ConstExpr)],
) -> Result<i128, IrError> {
    let mut ty = to_type_result(indexed, ctx)?;
    let ptr_ty = to_type_result(pointer, ctx)?;
    // 表达式求值可能驻留类型，在取得最终快照之前完成。
    let indices = indices
        .iter()
        .map(|(ty, value)| {
            // 嵌套表达式的打印形式不重复写外层类型，其结果类型来自转换节点。
            let ty = result_type(ty, value);
            let ParsedType::Int(bits) = ty else {
                return Err(IrError::Semantic(format!(
                    "GEP index requires an integer: {ty:?}"
                )));
            };
            Ok((*bits, const_expr_value(ctx, value)?))
        })
        .collect::<Result<Vec<_>, IrError>>()?;
    let types = ctx.borrow();
    let TypeEntry::Pointer { addr_space } = types.get(ptr_ty) else {
        return Err(IrError::Semantic(
            "constant GEP requires a scalar pointer".into(),
        ));
    };
    let pointer_bits = types.data_layout.pointer_size(*addr_space) * 8;
    if pointer_bits > 128 {
        return Err(IrError::Semantic(
            "constant GEP pointer width exceeds 128".into(),
        ));
    }
    let mask = |value: i128| {
        if pointer_bits == 128 {
            value
        } else {
            value & ((1i128 << pointer_bits) - 1)
        }
    };
    let mut address = mask(base);
    for (position, (bits, value)) in indices.into_iter().enumerate() {
        if bits == 0 {
            return Err(IrError::Semantic("GEP index has zero width".into()));
        }
        let index = if bits < 128 {
            (value << (128 - bits)) >> (128 - bits)
        } else {
            value
        };
        let layout = types.layout(ty)?;
        if !layout.fixed {
            return Err(IrError::Semantic("GEP needs fixed-size layout".into()));
        }
        let delta = if position == 0 {
            index.wrapping_mul(i128::from(layout.allocation_size))
        } else {
            match types.get(ty) {
                TypeEntry::Struct { fields, .. } => {
                    let field = usize::try_from(index)
                        .ok()
                        .filter(|i| *i < fields.len())
                        .ok_or_else(|| IrError::Semantic("GEP struct field out of range".into()))?;
                    ty = fields[field].ty;
                    i128::from(layout.field_offsets[field])
                }
                TypeEntry::Array { elem, .. } => {
                    ty = *elem;
                    index.wrapping_mul(i128::from(types.allocation_size(ty)))
                }
                TypeEntry::Vector { elem, .. } => {
                    ty = *elem;
                    index.wrapping_mul(i128::from(types.size_bytes(ty)))
                }
                _ => return Err(IrError::Semantic("GEP cannot index into scalar".into())),
            }
        };
        address = mask(address.wrapping_add(delta));
    }
    Ok(address)
}

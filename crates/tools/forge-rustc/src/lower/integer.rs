//! MIR 整数只投影语义，不选择机器寄存器宽度；宽值拆分由 IR 合法化统一处理。
use super::*;

#[cfg(test)]
mod tests;

pub(super) fn cast(
    b: &mut FunctionBuilder,
    value: Value,
    target: TypeId,
    signed: bool,
) -> Result<Value, ForgeError> {
    let source = b
        .value_type(value)
        .ok_or_else(|| ForgeError::Message("integer conversion source has no type".into()))?;
    if !b.type_ctx().is_int(source) || !b.type_ctx().is_int(target) {
        return Err(ForgeError::Message(format!(
            "integer conversion requires integer types: {source:?} -> {target:?}"
        )));
    }
    let src_bits = b.type_ctx().scalar_bits(source).expect("integer width");
    let dst_bits = b.type_ctx().scalar_bits(target).expect("integer width");
    Ok(if src_bits > dst_bits {
        b.ireduce(value, target)
    } else if src_bits < dst_bits {
        if signed {
            b.sextend(value, target)
        } else {
            b.uextend(value, target)
        }
    } else {
        value
    })
}

/// Rust 的普通移位先掩码计数（即使关闭溢出检查）；unchecked 的合法输入已在范围内。
/// IR 允许独立计数类型，不必按左值位宽截断或按左值符号性扩展右值。
pub(super) fn shift_count(
    b: &mut FunctionBuilder,
    value: Value,
    count: Value,
    unchecked: bool,
) -> Value {
    if unchecked {
        return count;
    }
    let value_ty = b.value_type(value).expect("shift value has a type");
    let count_ty = b.value_type(count).expect("shift count has a type");
    let bits = b.type_ctx().scalar_bits(value_ty).expect("integer width");
    let mask = b.const_int(bits - 1, count_ty);
    b.band(count, mask)
}

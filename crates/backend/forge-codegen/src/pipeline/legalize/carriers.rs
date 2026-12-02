//! ABI 对象片段的 IR 物化；宽度、类别、偏移均来自原始调用计划。
use crate::IrError;
use forge_abi::{Carrier, RegisterPart};
use forge_ir::*;

pub(super) fn ty(func: &Function, carrier: Carrier) -> Result<TypeId, IrError> {
    match carrier {
        Carrier::Integer { bits: 8 } => Ok(TypeId::I8),
        Carrier::Integer { bits: 16 } => Ok(TypeId::I16),
        Carrier::Integer { bits: 32 } => Ok(TypeId::I32),
        Carrier::Integer { bits: 64 } => Ok(TypeId::I64),
        Carrier::Integer { bits: 128 } => Ok(TypeId::I128),
        Carrier::Integer { bits } if bits > 0 => Ok(func.types.int_ty(bits)),
        Carrier::Float { format } if format.checked_total_bits().is_some() => {
            Ok(func.types.float_ty_fmt(format))
        }
        Carrier::Vector { bits } if bits > 0 && bits.is_multiple_of(8) => {
            Ok(func.types.vector_ty(TypeId::I8, bits / 8))
        }
        _ => Err(super::object_memory::missing_representation(
            "ABI 载体类型尚无 IR 物化实现",
        )),
    }
}

pub(super) fn load(
    func: &mut Function,
    block: Block,
    addr: Value,
    parts: &[RegisterPart],
) -> Result<Vec<Value>, IrError> {
    parts
        .iter()
        .map(|part| {
            let ty = ty(func, part.carrier)?;
            let at = super::object_memory::offset(func, block, addr, part.offset as usize);
            Ok(match part.carrier {
                Carrier::Integer { .. } => {
                    super::object_memory::load_word(func, block, at, part.size as usize, ty)
                }
                Carrier::Float { .. } | Carrier::Vector { .. } => {
                    super::object_memory::load_scalar(func, block, at, ty)
                }
            })
        })
        .collect()
}

pub(super) fn store(
    func: &mut Function,
    block: Block,
    addr: Value,
    parts: &[RegisterPart],
    values: &[Value],
) -> Result<(), IrError> {
    if parts.len() != values.len() {
        return Err(IrError::Internal("ABI 片段与值数量不一致".into()));
    }
    for (part, value) in parts.iter().zip(values) {
        let at = super::object_memory::offset(func, block, addr, part.offset as usize);
        match part.carrier {
            Carrier::Integer { .. } => {
                super::object_memory::store_word(func, block, at, *value, part.size as usize, None)
            }
            Carrier::Float { .. } | Carrier::Vector { .. } => {
                super::object_memory::store_scalar(func, block, at, *value)
            }
        }
    }
    Ok(())
}

//! AMD64 psABI 的对象分类。输入是权威字段偏移，输出是对象片段；
//! 寄存器名称、数量、指针大小不参与八字节分组，也不影响其它分类策略。
use crate::{AbiError, Carrier, RegisterPart, TyKind, TyView};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    None,
    Integer,
    Sse,
    SseUp,
}

/// None 表示 MEMORY，空片段表示零尺寸对象。未描述的字段不能猜成整数。
pub fn classify(conv: &str, ty: &TyView) -> Result<Option<Vec<RegisterPart>>, AbiError> {
    let bad = |why: &str| AbiError::Unsupported {
        conv: conv.into(),
        what: format!("eightbyte 分类：{why}"),
    };
    if !ty.is_aggregate() {
        return Err(bad("该策略要求聚合对象"));
    }
    // 此策略覆盖基础 SSE ABI；更宽的向量需要显式目标特性及扩展寄存器规则。
    if ty.size > 16 {
        return Ok(None);
    }
    if ty.size == 0 {
        return Ok(Some(vec![]));
    }
    let fields = ty
        .scalar_fields()
        .ok_or_else(|| bad("缺少完整、非重叠的字段布局"))?;
    // 中间聚合本身可能有更高对齐；只检查叶字段会漏掉 packed 中的对齐包装。
    fn aligned(ty: &TyView, base: u32) -> Option<bool> {
        if ty.align == 0 || !ty.align.is_power_of_two() {
            return None;
        }
        if !base.is_multiple_of(ty.align) {
            return Some(false);
        }
        if let TyKind::Aggregate { fields } = &ty.kind {
            for field in fields {
                if field.ty.size != 0 && !aligned(&field.ty, base + field.offset)? {
                    return Some(false);
                }
            }
        }
        Some(true)
    }
    if !aligned(ty, 0).ok_or_else(|| bad("字段对齐无效"))? {
        return Ok(None);
    }
    let mut classes = [Class::None; 2];
    let mut ends = [0; 2];
    for field in fields {
        let kind = match field.ty.kind {
            TyKind::Int | TyKind::Ptr => Class::Integer,
            TyKind::Float { format }
                if matches!(
                    format,
                    forge_ir::ir::types::FloatFmt::F32 | forge_ir::ir::types::FloatFmt::F64
                ) && field.ty.size * 8 == u32::from(format.total_bits()) =>
            {
                Class::Sse
            }
            TyKind::Vector { .. } if matches!(field.ty.size, 8 | 16) => Class::Sse,
            _ => return Err(bad("字段类型尚无 psABI 分类（含 x87/扩展浮点）")),
        };
        let end = field.offset + field.ty.size; // scalar_fields 已检查溢出与对象边界。
        let first = field.offset / 8;
        for index in first..end.div_ceil(8) {
            let incoming = if field.ty.is_vector() && index > first {
                Class::SseUp
            } else {
                kind
            };
            let slot = index as usize;
            classes[slot] = match (classes[slot], incoming) {
                (Class::None, new) => new,
                (old, new) if old == new => old,
                (Class::Integer, _) | (_, Class::Integer) => Class::Integer,
                _ => Class::Sse,
            };
            ends[slot] = ends[slot].max(end.min((index + 1) * 8));
        }
    }
    // SSEUP 继承前一个 SSE 寄存器；孤立的 SSEUP 必须提升为 SSE。
    if classes[1] == Class::SseUp && classes[0] != Class::Sse {
        classes[1] = Class::Sse;
    }
    let mut parts = Vec::new();
    for index in 0..ty.size.div_ceil(8) as usize {
        let offset = index as u32 * 8;
        let (size, carrier) = match classes[index] {
            Class::None | Class::SseUp => continue,
            Class::Integer => ((ty.size - offset).min(8), Carrier::Integer { bits: 64 }),
            Class::Sse if index == 0 && classes[1] == Class::SseUp => {
                (16, Carrier::Vector { bits: 128 })
            }
            Class::Sse => {
                // f32 尾段只访问四字节；两个 f32 的位模式借 f64 搬运，绝不做浮点转换。
                let size = if ends[index] - offset <= 4 { 4 } else { 8 };
                (
                    size,
                    Carrier::Float {
                        format: if size == 4 {
                            forge_ir::ir::types::FloatFmt::F32
                        } else {
                            forge_ir::ir::types::FloatFmt::F64
                        },
                    },
                )
            }
        };
        parts.push(RegisterPart {
            offset,
            size,
            carrier,
        });
    }
    Ok(Some(parts))
}

//! 精确结构与已经确定的布局一起传输；不把布局恢复委托给接收方 TypeStore。
use super::*;
use crate::plugin_abi::codec::{Reader, Writer};

// 与编译期读取上限保持一致，畸形帧不能构造深递归类型。
const MAX_DEPTH: usize = 256;

impl TypeContract {
    pub(crate) fn encode(&self, w: &mut Writer, depth: usize) -> Result<(), String> {
        if depth >= MAX_DEPTH {
            return Err("type contract nesting exceeds 256".into());
        }
        let Self { kind, layout } = self;
        match kind {
            Kind::Void => w.u32(0),
            Kind::Int(bits) => {
                w.u32(1);
                w.u32(*bits);
            }
            Kind::Float(format) => {
                w.u32(2);
                encode_float(w, *format)?;
            }
            Kind::Pointer(space) => {
                w.u32(3);
                w.u32(*space);
            }
            Kind::Vector(elem, len) | Kind::ScalableVector(elem, len) => {
                w.u32(if matches!(kind, Kind::Vector(..)) {
                    4
                } else {
                    5
                });
                elem.encode(w, depth + 1)?;
                w.u32(*len);
            }
            Kind::Array(elem, len) => {
                w.u32(6);
                elem.encode(w, depth + 1)?;
                w.u64(*len);
            }
            Kind::Struct(fields, packed) => {
                w.u32(7);
                encode_list(w, fields, depth + 1)?;
                w.u32(u32::from(*packed));
            }
            Kind::Function(params, returns, variadic) => {
                w.u32(8);
                encode_list(w, params, depth + 1)?;
                encode_list(w, returns, depth + 1)?;
                w.u32(u32::from(*variadic));
            }
        }
        w.u32(u32::from(layout.is_some()));
        if let Some(TypeLayout {
            size,
            align,
            allocation_size,
            fixed,
            field_offsets,
        }) = layout
        {
            w.u32(*size);
            w.u32(*align);
            w.u32(*allocation_size);
            w.u32(u32::from(*fixed));
            w.count(field_offsets.len())?;
            for offset in field_offsets {
                w.u32(*offset);
            }
        }
        Ok(())
    }

    pub(crate) fn decode(r: &mut Reader<'_>, depth: usize) -> Result<Self, String> {
        if depth >= MAX_DEPTH {
            return Err("type contract nesting exceeds 256".into());
        }
        r.allocate::<TypeContract>(1)?;
        let kind = match r.u32()? {
            0 => Kind::Void,
            1 => {
                let bits = r.u32()?;
                if bits == 0 {
                    return Err("zero-width contract integer".into());
                }
                Kind::Int(bits)
            }
            2 => Kind::Float(decode_float(r)?),
            3 => Kind::Pointer(r.u32()?),
            4 => Kind::Vector(Box::new(Self::decode(r, depth + 1)?), r.u32()?),
            5 => Kind::ScalableVector(Box::new(Self::decode(r, depth + 1)?), r.u32()?),
            6 => Kind::Array(Box::new(Self::decode(r, depth + 1)?), r.u64()?),
            7 => Kind::Struct(decode_list(r, depth + 1)?, r.boolean()?),
            8 => Kind::Function(
                decode_list(r, depth + 1)?,
                decode_list(r, depth + 1)?,
                r.boolean()?,
            ),
            _ => return Err("unknown type contract tag".into()),
        };
        let layout = if r.boolean()? {
            let size = r.u32()?;
            let align = r.u32()?;
            let allocation_size = r.u32()?;
            let fixed = r.boolean()?;
            let count = r.count(4)?;
            r.allocate::<u32>(count)?;
            let field_offsets = (0..count).map(|_| r.u32()).collect::<Result<Vec<_>, _>>()?;
            if !align.is_power_of_two()
                || allocation_size < size
                || !allocation_size.is_multiple_of(align)
                || field_offsets.iter().any(|offset| *offset > size)
            {
                return Err("invalid type contract layout".into());
            }
            Some(TypeLayout {
                size,
                align,
                allocation_size,
                fixed,
                field_offsets,
            })
        } else {
            None
        };
        if matches!(kind, Kind::Void) != layout.is_none() {
            return Err("type contract layout presence mismatch".into());
        }
        if let Some(layout) = &layout {
            let fields = match &kind {
                Kind::Struct(fields, _) => fields.len(),
                _ => 0,
            };
            if fields != layout.field_offsets.len() {
                return Err("type contract field offsets mismatch".into());
            }
        }
        Ok(Self { kind, layout })
    }
}
fn encode_list(w: &mut Writer, types: &[TypeContract], depth: usize) -> Result<(), String> {
    w.count(types.len())?;
    for ty in types {
        ty.encode(w, depth)?;
    }
    Ok(())
}
fn decode_list(r: &mut Reader<'_>, depth: usize) -> Result<Vec<TypeContract>, String> {
    let count = r.count(8)?;
    r.allocate::<TypeContract>(count)?;
    (0..count).map(|_| TypeContract::decode(r, depth)).collect()
}
pub(crate) fn encode_float(w: &mut Writer, format: FloatFmt) -> Result<(), String> {
    if format.checked_total_bits().is_none() {
        return Err("invalid float format".into());
    }
    w.u32(u32::from(format.exp_bits));
    w.u32(u32::from(format.mant_bits));
    Ok(())
}
pub(crate) fn decode_float(r: &mut Reader<'_>) -> Result<FloatFmt, String> {
    let format = FloatFmt {
        exp_bits: u8::try_from(r.u32()?).map_err(|_| "float exponent overflow")?,
        mant_bits: u16::try_from(r.u32()?).map_err(|_| "float mantissa overflow")?,
    };
    if format.checked_total_bits().is_none() {
        return Err("invalid float format".into());
    }
    Ok(format)
}

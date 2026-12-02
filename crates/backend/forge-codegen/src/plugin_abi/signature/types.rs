//! 语言绑定投影的有界传输；精确 ABI 属性另由 FunctionContract 保存。
use super::*;
use crate::pipeline::signature::JitEnumVariant;
use crate::pipeline::type_contract::{decode_float, encode_float};

// 与 IR 投影的深度边界独立：允许端点自有的 Enum/Union，但不能接受任意深帧。
const MAX_DEPTH: usize = 256;

pub(super) fn encode_shape(w: &mut Writer, shape: &JitSigShape) -> Result<(), String> {
    let JitSigShape {
        params,
        returns,
        variadic,
    } = shape;
    encode_list(w, params, 0)?;
    encode_list(w, returns, 0)?;
    w.u32(u32::from(*variadic));
    Ok(())
}
pub(super) fn decode_shape(r: &mut Reader<'_>) -> Result<JitSigShape, String> {
    Ok(JitSigShape {
        params: decode_list(r, 0)?,
        returns: decode_list(r, 0)?,
        variadic: r.boolean()?,
    })
}
fn encode_list(w: &mut Writer, types: &[JitType], depth: usize) -> Result<(), String> {
    w.count(types.len())?;
    for ty in types {
        encode(w, ty, depth)?;
    }
    Ok(())
}
fn decode_list(r: &mut Reader<'_>, depth: usize) -> Result<Vec<JitType>, String> {
    let count = r.count(4)?;
    r.allocate::<JitType>(count)?;
    (0..count).map(|_| decode(r, depth)).collect()
}
fn encode(w: &mut Writer, ty: &JitType, depth: usize) -> Result<(), String> {
    if depth >= MAX_DEPTH {
        return Err("signature type nesting exceeds 256".into());
    }
    match ty {
        JitType::Void => w.u32(0),
        JitType::Bool => w.u32(1),
        JitType::Int { bits } => {
            w.u32(2);
            w.u32(*bits);
        }
        JitType::Float { format } => {
            w.u32(3);
            encode_float(w, *format)?;
        }
        JitType::Ptr { addr_space } => {
            w.u32(4);
            w.u32(*addr_space);
        }
        JitType::Function {
            params,
            rets,
            variadic,
        } => {
            w.u32(5);
            encode_list(w, params, depth + 1)?;
            encode_list(w, rets, depth + 1)?;
            w.u32(u32::from(*variadic));
        }
        JitType::Struct {
            size,
            align,
            packed,
            fields,
        } => {
            w.u32(6);
            w.u32(*size);
            w.u32(*align);
            w.u32(u32::from(*packed));
            encode_list(w, fields, depth + 1)?;
        }
        JitType::Enum { repr, variants } => {
            w.u32(7);
            encode(w, repr, depth + 1)?;
            w.count(variants.len())?;
            for JitEnumVariant {
                name,
                discriminant,
                fields,
            } in variants
            {
                w.text(name)?;
                w.blob(&discriminant.to_le_bytes())?;
                encode_list(w, fields, depth + 1)?;
            }
        }
        JitType::Union {
            size,
            align,
            fields,
        } => {
            w.u32(8);
            w.u32(*size);
            w.u32(*align);
            encode_list(w, fields, depth + 1)?;
        }
        JitType::Array { elem, len } => {
            w.u32(9);
            encode(w, elem, depth + 1)?;
            w.u64(*len);
        }
        JitType::Vector { elem, lanes } => {
            w.u32(10);
            encode(w, elem, depth + 1)?;
            w.u32(*lanes);
        }
        JitType::UnsupportedAbi(reason) => {
            w.u32(11);
            w.text(reason)?;
        }
    }
    Ok(())
}
fn decode(r: &mut Reader<'_>, depth: usize) -> Result<JitType, String> {
    if depth >= MAX_DEPTH {
        return Err("signature type nesting exceeds 256".into());
    }
    r.allocate::<JitType>(1)?;
    Ok(match r.u32()? {
        0 => JitType::Void,
        1 => JitType::Bool,
        2 => JitType::Int { bits: r.u32()? },
        3 => JitType::Float {
            format: decode_float(r)?,
        },
        4 => JitType::Ptr {
            addr_space: r.u32()?,
        },
        5 => JitType::Function {
            params: decode_list(r, depth + 1)?,
            rets: decode_list(r, depth + 1)?,
            variadic: r.boolean()?,
        },
        6 => JitType::Struct {
            size: r.u32()?,
            align: r.u32()?,
            packed: r.boolean()?,
            fields: decode_list(r, depth + 1)?,
        },
        7 => {
            let repr = Box::new(decode(r, depth + 1)?);
            let count = r.count(12)?;
            r.allocate::<JitEnumVariant>(count)?;
            let mut variants = Vec::with_capacity(count);
            for _ in 0..count {
                let name = r.text()?;
                let discriminant = i128::from_le_bytes(
                    r.blob()?
                        .try_into()
                        .map_err(|_| "invalid enum discriminant width")?,
                );
                let fields = decode_list(r, depth + 1)?;
                variants.push(JitEnumVariant {
                    name,
                    discriminant,
                    fields,
                });
            }
            JitType::Enum { repr, variants }
        }
        8 => JitType::Union {
            size: r.u32()?,
            align: r.u32()?,
            fields: decode_list(r, depth + 1)?,
        },
        9 => JitType::Array {
            elem: Box::new(decode(r, depth + 1)?),
            len: r.u64()?,
        },
        10 => JitType::Vector {
            elem: Box::new(decode(r, depth + 1)?),
            lanes: r.u32()?,
        },
        11 => JitType::UnsupportedAbi(r.text()?.into()),
        _ => return Err("unknown signature type tag".into()),
    })
}

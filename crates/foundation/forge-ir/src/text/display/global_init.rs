//! 目标字节到文本；按统一布局跳过 padding，标量按目标端序解释。
use super::*;
use crate::util::big::Big;

/// 全局初始化字节 → 文本初值；解析器 crate 的常量表达式路径复用。
pub fn format(store: &TypeStore, ty: TypeId, init: &[u8]) -> String {
    match render(store, ty, init) {
        Ok(text) => text,
        // Display 也用于诊断损坏 IR；错误不得变成越界读取或貌似合法的常量。
        Err(detail) => format!("<invalid-initializer:{detail}>"),
    }
}

fn render(store: &TypeStore, ty: TypeId, init: &[u8]) -> Result<String, String> {
    let layout = store.layout(ty).map_err(|error| error.to_string())?;
    if !layout.fixed || init.len() != layout.size as usize {
        return Err(format!(
            "expected {} fixed bytes, got {}",
            layout.size,
            init.len()
        ));
    }
    let entry = store.get(ty);
    if init.iter().all(|&byte| byte == 0)
        && !matches!(entry, TypeEntry::Int { .. } | TypeEntry::Float { .. })
    {
        return Ok("zeroinitializer".into());
    }
    let scalar = || {
        let value = match store.data_layout.endianness {
            Endianness::Little => dashu::Natural::from_le_bytes(init),
            Endianness::Big => dashu::Natural::from_be_bytes(init),
        };
        Big::Unsigned(value)
    };
    let child = |ty, offset: u32| {
        let size = store.layout(ty).map_err(|error| error.to_string())?.size as usize;
        let start = offset as usize;
        let end = start.checked_add(size).ok_or("field range overflow")?;
        let bytes = init.get(start..end).ok_or("field outside initializer")?;
        render(store, ty, bytes)
    };
    Ok(match entry {
        TypeEntry::Int { bits } => {
            if matches!(bits, 8 | 16 | 32 | 64) {
                scalar().truncate_to_bits_signed(*bits).to_string()
            } else {
                scalar().truncate_to_bits(*bits).to_string()
            }
        }
        TypeEntry::Float { fmt } => {
            let Big::Unsigned(value) = scalar() else {
                unreachable!()
            };
            match *fmt {
                FloatFmt::F32 => {
                    let bits = u32::try_from(&value).map_err(|_| "f32 bits overflow")?;
                    let f = f32::from_bits(bits);
                    if !f.is_finite() || (f.fract() == 0.0 && f.abs() >= 1e15) {
                        format!("0x{bits:08x}")
                    } else if f.fract() == 0.0 {
                        format!("{f:.1}")
                    } else {
                        f.to_string()
                    }
                }
                FloatFmt::F64 => {
                    let bits = u64::try_from(&value).map_err(|_| "f64 bits overflow")?;
                    let f = f64::from_bits(bits);
                    if !f.is_finite() || (f.fract() == 0.0 && f.abs() >= 1e15) {
                        format!("0x{bits:016x}")
                    } else if f.fract() == 0.0 {
                        format!("{f:.1}")
                    } else {
                        f.to_string()
                    }
                }
                FloatFmt::F16 => format!("0xH{value:04x}"),
                FloatFmt::BF16 => format!("0xR{value:04x}"),
                _ => format!("0x{value:x}"),
            }
        }
        TypeEntry::Pointer { .. } => {
            let bits = store.scalar_bits(ty).ok_or("pointer width missing")?;
            format!(
                "inttoptr (i{bits} {} to {})",
                scalar(),
                fmt_llvm_type(store, ty)
            )
        }
        TypeEntry::Array { elem, len } => {
            let stride = store.allocation_size(*elem);
            if matches!(store.get(*elem), TypeEntry::Int { bits: 8 }) {
                let mut out = String::from("c\"");
                for i in 0..*len {
                    let byte = init[(i * u64::from(stride)) as usize];
                    match byte {
                        b'\\' => out.push_str("\\\\"),
                        b'"' => out.push_str("\\\""),
                        0x20..=0x7e => out.push(byte as char),
                        _ => out.push_str(&format!("\\{byte:02X}")),
                    }
                }
                out.push('"');
                out
            } else {
                let elements = (0..*len)
                    .map(|i| {
                        Ok(format!(
                            "{} {}",
                            fmt_llvm_type(store, *elem),
                            child(*elem, (i * u64::from(stride)) as u32)?
                        ))
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                format!("[{}]", elements.join(", "))
            }
        }
        TypeEntry::Struct {
            fields, is_packed, ..
        } => {
            let fields = fields
                .iter()
                .zip(layout.field_offsets)
                .map(|(field, offset)| {
                    Ok(format!(
                        "{} {}",
                        fmt_llvm_type(store, field.ty),
                        child(field.ty, offset)?
                    ))
                })
                .collect::<Result<Vec<_>, String>>()?;
            if *is_packed {
                format!("<{{{}}}>", fields.join(", "))
            } else {
                format!("{{{}}}", fields.join(", "))
            }
        }
        TypeEntry::Vector { elem, len } => {
            let stride = store.size_bytes(*elem);
            let lanes = (0..*len)
                .map(|i| {
                    Ok(format!(
                        "{} {}",
                        fmt_llvm_type(store, *elem),
                        child(*elem, i * stride)?
                    ))
                })
                .collect::<Result<Vec<_>, String>>()?;
            format!("<{}>", lanes.join(", "))
        }
        _ => return Err("unsupported initializer type".into()),
    })
}

//! 重定位的地址计算与字段写入。地址用 u64 承载，差值用 i128，避免宿主位宽、
//! 有符号强转和目标端序混在一起；后端只编码已求出的值，不再计算 S + A - P。
use crate::{IrError, Relocation, machine::reloc_patcher::RelocPatcher};
use forge_ir::Endianness;

/// 完整记录的唯一地址计算入口。所有普通错误在写入原代码前返回。
pub fn apply(
    code: &mut [u8],
    relocation: &Relocation,
    target: u64,
    base: u64,
    patcher: Option<&dyn RelocPatcher>,
) -> Result<(), IrError> {
    relocation.kind.require_address_resolution()?;
    let width = usize::try_from(relocation.kind.width_bytes())
        .map_err(|_| error("relocation width exceeds host capacity"))?;
    let end = relocation
        .offset
        .checked_add(width)
        .filter(|&end| width != 0 && end <= code.len())
        .ok_or_else(|| error("relocation exceeds function code"))?;
    let site = base
        .checked_add(
            u64::try_from(relocation.offset)
                .map_err(|_| error("relocation offset exceeds address capacity"))?,
        )
        .ok_or_else(|| error("relocation address overflow"))?;
    let value = relocation.kind.resolve(target, relocation.addend, site)?;
    // 地址必须先在公共地址载体内成立；via 的掩码不能把上溢或负地址洗成合法片段。
    if !relocation.kind.is_relative() && u64::try_from(value).is_err() {
        return Err(error("absolute relocation address overflow"));
    }
    // 后端只能修改本字段；失败时原代码不变，即便后端先写后报错也不发布部分结果。
    let mut field = code[relocation.offset..end].to_vec();
    match patcher {
        Some(patcher) => patcher.encode(
            &mut field,
            relocation.kind,
            &relocation.reloc,
            value,
            relocation.endian,
        )?,
        None => write_integer(
            &mut field,
            value,
            relocation.kind.is_relative(),
            relocation.endian,
        )?,
    }
    code[relocation.offset..end].copy_from_slice(&field);
    Ok(())
}

fn error(message: &str) -> IrError {
    IrError::Emit(message.into())
}

/// 连续整数支持任意非零字节数；超过 i128 的部分按值的符号扩展。
pub fn write_integer(
    field: &mut [u8],
    value: i128,
    signed: bool,
    endian: Endianness,
) -> Result<(), IrError> {
    let fits = !field.is_empty()
        && if signed {
            field.len() >= 16 || {
                let limit = 1i128 << (field.len() * 8 - 1);
                (-limit..limit).contains(&value)
            }
        } else {
            value >= 0 && (field.len() >= 16 || value < (1i128 << (field.len() * 8)))
        };
    if !fits {
        return Err(error("relocation value does not fit field"));
    }
    let raw = value.to_le_bytes();
    field.fill(if signed && value < 0 { 0xff } else { 0 });
    let n = field.len().min(raw.len());
    field[..n].copy_from_slice(&raw[..n]);
    if endian == Endianness::Big {
        field.reverse();
    }
    Ok(())
}

/// 值的 source_bit 起连续 bits 位写到指令的 bit_offset；均为逻辑最低位序。
#[derive(Clone, Copy)]
pub struct BitPiece {
    pub bit_offset: u32,
    pub bits: u32,
    pub source_bit: u32,
}

/// 指令位段也按数学值校验，包括未存储的低位（例如分支的隐式零位）。
/// 只修改声明的位，寄存器、opcode 和其他字段保持原样；字长不受宿主整数限制。
pub fn write_bits(
    field: &mut [u8],
    value: i128,
    signed: bool,
    unit: u64,
    endian: Endianness,
    pieces: &[BitPiece],
) -> Result<(), IrError> {
    if unit == 0 || value % i128::from(unit) != 0 {
        return Err(error("unaligned relocation value"));
    }
    let value = value / i128::from(unit);
    let mut coverage = 0u128;
    let mut bits = 0;
    for (index, piece) in pieces.iter().enumerate() {
        let end = piece
            .bit_offset
            .checked_add(piece.bits)
            .ok_or_else(|| error("invalid relocation bits"))?;
        let source_end = piece
            .source_bit
            .checked_add(piece.bits)
            .filter(|&n| n <= 128)
            .ok_or_else(|| error("relocation value exceeds i128 bit capacity"))?;
        if piece.bits == 0 || u64::from(end) > field.len() as u64 * 8 {
            return Err(error("relocation bits exceed field"));
        }
        if pieces[..index].iter().any(|previous| {
            piece.bit_offset < previous.bit_offset + previous.bits && previous.bit_offset < end
        }) {
            return Err(error("overlapping relocation destination bits"));
        }
        for bit in piece.source_bit..source_end {
            coverage |= 1u128 << bit;
        }
        bits = bits.max(source_end);
    }
    let fits = bits != 0
        && if signed {
            bits == 128 || {
                let limit = 1i128 << (bits - 1);
                (-limit..limit).contains(&value)
            }
        } else {
            value >= 0 && (bits >= 127 || value < (1i128 << bits))
        };
    if !fits {
        return Err(error("relocation value does not fit instruction field"));
    }
    let mask = if bits == 128 {
        u128::MAX
    } else {
        (1u128 << bits) - 1
    };
    if value as u128 & mask & !coverage != 0 {
        return Err(error("relocation discards nonzero bits"));
    }
    for piece in pieces {
        for bit in 0..piece.bits {
            let dest = (piece.bit_offset + bit) as usize;
            let byte = if endian == Endianness::Little {
                dest / 8
            } else {
                field.len() - 1 - dest / 8
            };
            let mask = 1u8 << (dest % 8);
            field[byte] = (field[byte] & !mask)
                | (((value as u128 >> (piece.source_bit + bit)) as u8 & 1) * mask);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RelocKind, SymbolRef};

    #[test]
    fn wide_address_math_never_wraps_at_host_or_i64_boundary() {
        let rel = RelocKind::relative(4, -4);
        assert_eq!(
            rel.resolve(u64::MAX, i64::MAX, 0).unwrap(),
            i128::from(u64::MAX) + i128::from(i64::MAX) - 4
        );
        assert_eq!(
            rel.resolve(0, i64::MIN, u64::MAX).unwrap(),
            i128::from(i64::MIN) - i128::from(u64::MAX) - 4
        );
        for width in [1, 2, 3, 4, 8, 16, 32] {
            for endian in [Endianness::Little, Endianness::Big] {
                let mut bytes = vec![0; width];
                write_integer(&mut bytes, -2, true, endian).unwrap();
                let mut expected = vec![255; width];
                expected[0] = 254;
                if endian == Endianness::Big {
                    expected.reverse();
                }
                assert_eq!(bytes, expected);
            }
        }
    }

    #[test]
    fn bitfields_cross_bytes_and_preserve_unrelated_bits_on_both_endians() {
        let pieces = [
            BitPiece {
                bit_offset: 7,
                bits: 5,
                source_bit: 1,
            },
            BitPiece {
                bit_offset: 91,
                bits: 3,
                source_bit: 6,
            },
        ];
        for endian in [Endianness::Little, Endianness::Big] {
            let mut field = [0xa5; 13];
            write_bits(&mut field, -2, true, 1, endian, &pieces).unwrap();
            let mut expected = [0xa5; 13];
            // -2 的低 9 位为 111111110，bit0 不存储且必须为零；其余全为 1。
            for bit in (7..12).chain(91..94) {
                let index = if endian == Endianness::Little {
                    bit / 8
                } else {
                    12 - bit / 8
                };
                expected[index] |= 1 << (bit % 8);
            }
            assert_eq!(field, expected);
            for bad in [-1, 256, -258] {
                let before = field;
                assert!(write_bits(&mut field, bad, true, 1, endian, &pieces).is_err());
                assert_eq!(field, before);
            }
        }
    }

    struct Failing;
    impl RelocPatcher for Failing {
        fn encode(
            &self,
            field: &mut [u8],
            _: RelocKind,
            _: &str,
            _: i128,
            _: Endianness,
        ) -> Result<(), IrError> {
            field.fill(0);
            Err(error("backend failure"))
        }
    }
    #[test]
    fn backend_failure_and_overflow_preserve_the_whole_buffer() {
        let mut code = [0xa5; 8];
        let mut reloc = Relocation {
            endian: Endianness::Little,
            offset: 1,
            kind: RelocKind::ABS4,
            reloc: "test".into(),
            symbol: SymbolRef::named("target"),
            addend: 3,
        };
        assert!(apply(&mut code, &reloc, 1, 0, Some(&Failing)).is_err());
        assert_eq!(code, [0xa5; 8]);
        for offset in [usize::MAX, 8] {
            reloc.offset = offset;
            assert!(apply(&mut code, &reloc, 1, 0, None).is_err());
            assert_eq!(code, [0xa5; 8]);
        }
        reloc.offset = 1;
        assert!(apply(&mut code, &reloc, 1, u64::MAX, None).is_err());
        assert_eq!(code, [0xa5; 8]);
    }
}

//! CIE/FDE 按自身长度切分；将隐藏的记录间距离转为显式重定位再进入统一 atom 管线。
use super::{Encoding, Frame, Input, Kind, Reader, Target, error, reloc};
use forge_ir::IrError;
use object::Endianness;
use std::collections::BTreeMap;

struct Cie {
    pointer: Encoding,
    lsda: Option<Encoding>,
    personality: Option<(usize, Encoding)>,
    augmented: bool,
}

fn cie(reader: &mut Reader<'_>) -> Result<Cie, IrError> {
    let version = reader.byte()?;
    if !matches!(version, 1 | 3 | 4) {
        return Err(error("unsupported unwind CIE version"));
    }
    let augmentation = reader.string()?;
    if version == 4 && (usize::from(reader.byte()?) != reader.address_size || reader.byte()? != 0) {
        return Err(error("unwind CIE address model differs from object target"));
    }
    if reader.leb()? == 0 {
        return Err(error("unwind CIE code alignment is zero"));
    }
    reader.skip_signed_leb()?;
    if version == 1 {
        reader.byte()?;
    } else {
        reader.leb()?;
    }
    let mut cie = Cie {
        pointer: Encoding::new(0, reader.address_size)?,
        lsda: None,
        personality: None,
        augmented: augmentation.first() == Some(&b'z'),
    };
    if augmentation.is_empty() {
        return Ok(cie);
    }
    if !cie.augmented {
        return Err(error("unsupported unwind CIE augmentation without z"));
    }
    let end = reader.augmentation_end()?;
    let old_end = reader.end;
    reader.end = end;
    for &character in &augmentation[1..] {
        match character {
            b'R' => cie.pointer = reader.encoding()?,
            b'L' => {
                let encoding = reader.byte()?;
                if encoding != 0xff {
                    cie.lsda = Some(Encoding::new(encoding, reader.address_size)?);
                }
            }
            b'P' => {
                let encoding = reader.encoding()?;
                cie.personality = Some((reader.offset, encoding));
                encoding.value(reader)?;
            }
            b'S' => {}
            _ => return Err(error("unknown unwind CIE augmentation")),
        }
    }
    if reader.offset != end {
        return Err(error("unwind CIE augmentation length mismatch"));
    }
    reader.end = old_end;
    Ok(cie)
}

pub(super) fn prepare(
    file: &mut Input,
    section: usize,
    address_size: usize,
    endian: Endianness,
) -> Result<Vec<Frame>, IrError> {
    let original = file.clone();
    let data = &original.sections[section].data;
    let mut reader = Reader {
        data,
        offset: 0,
        end: data.len(),
        endian,
        address_size,
    };
    let mut cies = BTreeMap::new();
    let mut frames = Vec::new();
    while reader.offset < data.len() {
        let start = reader.offset;
        let length = reader.integer(4)?;
        if length == 0 {
            if data[reader.offset..].iter().any(|&b| b != 0) {
                return Err(error("nonzero unwind data after terminator"));
            }
            frames.push(Frame {
                start: start as u64,
                end: data.len() as u64,
                kind: Kind::Terminator,
                lsda: None,
            });
            break;
        }
        let (length, id_size) = if length == u64::from(u32::MAX) {
            (reader.integer(8)?, 8)
        } else {
            (length, 4)
        };
        let end = reader
            .offset
            .checked_add(usize::try_from(length).map_err(error)?)
            .filter(|&end| end <= data.len())
            .ok_or_else(|| error("truncated Mach-O EH frame record"))?;
        reader.end = end;
        let id_offset = reader.offset;
        let id = reader.integer(id_size)?;
        let mut lsda = None;
        let kind = if id == 0 {
            let cie = cie(&mut reader)?;
            if let Some((offset, encoding)) = cie.personality
                && !reloc::has_pointer(&original, section, offset)
            {
                // 显式 GOT/personality 重定位继续由架构模型处理；隐式指针也必须
                // 恢复目标身份，否则删除前面的代码或记录后仍指向原来的PC相对地址。
                let target = reloc::target(&original, section, offset, encoding, endian)?.0;
                reloc::pointer(
                    file,
                    section,
                    (start as u64, offset),
                    target,
                    encoding,
                    false,
                    endian,
                )?;
            }
            cies.insert(start as u64, cie);
            Kind::Cie
        } else {
            let target = reloc::cie_target(&original, section, id_offset, id_size, endian)?;
            if target.section != section {
                return Err(error("unwind CIE pointer crosses section"));
            }
            let cie_offset = target.offset;
            let cie = cies
                .get(&cie_offset)
                .ok_or_else(|| error("unwind FDE points to missing CIE boundary"))?;
            // 隐式 CIE 距离按字段地址定义，记录压缩后必须跟随各自的原始 CIE。
            reloc::pointer(
                file,
                section,
                (start as u64, id_offset),
                Target {
                    section,
                    offset: cie_offset,
                },
                Encoding {
                    width: id_size,
                    signed: false,
                    pcrel: true,
                },
                true,
                endian,
            )?;
            let pointer_offset = reader.offset;
            cie.pointer.value(&mut reader)?;
            let owner = reloc::target(&original, section, pointer_offset, cie.pointer, endian)?.0;
            let length = reader.integer(cie.pointer.width)?;
            let target_section = &original.sections[owner.section];
            if !super::in_text(target_section)
                || owner
                    .offset
                    .checked_add(length)
                    .is_none_or(|end| end > target_section.header.size)
            {
                return Err(error("unwind FDE function range outside __TEXT"));
            }
            reloc::pointer(
                file,
                section,
                (start as u64, pointer_offset),
                owner,
                cie.pointer,
                false,
                endian,
            )?;
            if cie.augmented {
                let augmentation_end = reader.augmentation_end()?;
                if let Some(encoding) = cie.lsda {
                    let offset = reader.offset;
                    let value = encoding.value(&mut reader)?;
                    let explicit = reloc::has_pointer(&original, section, offset);
                    if value != 0 || explicit {
                        lsda = Some(super::Pointer { offset, encoding });
                        // 外部异常表可以由另一输入或后续链接提供；显式重定位保留身份。
                        // 只有已汇编进字段的隐式地址需要在本输入恢复并显式化。
                        if !explicit {
                            let target =
                                reloc::target(&original, section, offset, encoding, endian)?.0;
                            reloc::pointer(
                                file,
                                section,
                                (start as u64, offset),
                                target,
                                encoding,
                                false,
                                endian,
                            )?;
                        } else {
                            reloc::reanchor(
                                file,
                                &original,
                                section,
                                start as u64,
                                offset,
                                encoding,
                                endian,
                            )?;
                        }
                    }
                }
                if reader.offset != augmentation_end {
                    return Err(error("unwind FDE augmentation length mismatch"));
                }
            }
            Kind::Fde {
                owner,
                length,
                cie: cie_offset,
            }
        };
        frames.push(Frame {
            start: start as u64,
            end: end as u64,
            kind,
            lsda,
        });
        super::cfi::prepare(file, &original, section, start as u64, &mut reader)?;
        reader.offset = end;
        reader.end = data.len();
    }
    // 保留每组相邻关系；scattered PAIR 的 r_address 不是字段地址，不能独立排序。
    Ok(frames)
}

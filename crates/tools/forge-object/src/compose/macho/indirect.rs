//! 每个原生指针／stub 槽拥有一条间接引用；目录身份与内容使用同一选择和布局。
//! 参考 LLVM MachObjectWriter 与 Apple ld64 的 fixed-size section、reserved1／2 规则。

use forge_ir::IrError;
use object::{Endianness, macho};

use super::{Input, Section, atoms, error, records, relocation};

#[derive(Clone)]
pub(super) struct Slots {
    pub width: u32,
    pub entries: Vec<macho::IndirectSymbol>,
}

pub(super) fn width(section: &Section, address_size: u64) -> Result<Option<u32>, IrError> {
    let typ = section.header.flags.typ();
    let width = if typ == macho::S_SYMBOL_STUBS {
        section.header.reserved2
    } else if matches!(
        typ,
        macho::S_NON_LAZY_SYMBOL_POINTERS
            | macho::S_LAZY_SYMBOL_POINTERS
            | macho::S_LAZY_DYLIB_SYMBOL_POINTERS
            | macho::S_THREAD_LOCAL_VARIABLE_POINTERS
    ) {
        u32::try_from(address_size).map_err(error)?
    } else {
        return Ok(None);
    };
    if width == 0 || !section.header.size.is_multiple_of(u64::from(width)) {
        return Err(error("incomplete Mach-O indirect slot or zero stub width"));
    }
    Ok(Some(width))
}

pub(super) fn read<E: object::endian::Endian>(
    endian: E,
    address_size: u64,
    table: Option<&object::write::macho::DysymtabCommand>,
    bytes: &[u8],
    sections: &mut [Section],
    symbol_count: usize,
) -> Result<(), IrError> {
    let mut raw = Vec::new();
    if let Some(table) = table {
        let offset = u64::from(table.indirectsymoff);
        let size = u64::from(table.nindirectsyms) * 4;
        let end = offset + size;
        let bytes = bytes
            .get(usize::try_from(offset).map_err(error)?..usize::try_from(end).map_err(error)?)
            .ok_or_else(|| error("Mach-O indirect table lies outside input"))?;
        for bytes in bytes.as_chunks::<4>().0 {
            let value = object::endian::U32::<E>::from_bytes(*bytes).get(endian);
            let flags = macho::INDIRECT_SYMBOL_LOCAL.0 | macho::INDIRECT_SYMBOL_ABS.0;
            if value & flags != 0 {
                if !matches!(value, 0x8000_0000 | 0xc000_0000) {
                    return Err(error("invalid Mach-O indirect LOCAL/ABS sentinel"));
                }
            } else if value as u64 >= symbol_count as u64 {
                return Err(error("Mach-O indirect symbol index outside nlist"));
            }
            raw.push(macho::IndirectSymbol(value));
        }
    }
    let mut used = vec![false; raw.len()];
    for section in sections {
        let Some(width) = width(section, address_size)? else {
            continue;
        };
        if table.is_none() {
            return Err(error("Mach-O indirect slot section requires LC_DYSYMTAB"));
        }
        let start = section.header.reserved1 as usize;
        let count = usize::try_from(section.header.size / u64::from(width)).map_err(error)?;
        let end = start
            .checked_add(count)
            .ok_or_else(|| error("Mach-O indirect slot count overflow"))?;
        let entries = raw
            .get(start..end)
            .ok_or_else(|| error("Mach-O indirect section range exceeds table"))?;
        if section.header.flags.typ() != macho::S_NON_LAZY_SYMBOL_POINTERS
            && entries.iter().any(|entry| entry.index().is_none())
        {
            return Err(error(
                "Mach-O LOCAL/ABS sentinel requires non-lazy pointer section",
            ));
        }
        // 输入可以让多个段共享同一目录范围；输出按各段的槽身份分别交付。
        used[start..end].fill(true);
        section.indirect = Some(Slots {
            width,
            entries: entries.to_vec(),
        });
    }
    // 没有对应内容槽的条目没有可交付的原始身份，不能悄悄复制或丢弃。
    if used.iter().any(|&seen| !seen) {
        return Err(error("orphan Mach-O indirect table entry"));
    }
    Ok(())
}

pub(super) fn normalize(endian: Endianness, file: &mut Input) -> Result<(), IrError> {
    let addresses: Vec<_> = file
        .sections
        .iter()
        .map(|s| (s.header.addr, s.header.size))
        .collect();
    for section in &mut file.sections {
        let Some(slots) = &section.indirect else {
            continue;
        };
        for (index, entry) in slots.entries.iter().enumerate() {
            if *entry != macho::INDIRECT_SYMBOL_LOCAL {
                continue;
            }
            let offset = u32::try_from(index as u64 * u64::from(slots.width)).map_err(error)?;
            // 显式重定位已经拥有字段时仍由原模型处理；不生成重叠的第二个地址载体。
            let mut explicit = section
                .relocations
                .iter()
                .copied()
                .filter(|&record| {
                    let start = u64::from(records::offset(record));
                    start < u64::from(offset) + u64::from(slots.width)
                        && u64::from(offset) < start + records::width(record) as u64
                })
                .peekable();
            let relocated = explicit.peek().is_some();
            if explicit.any(|record| {
                records::offset(record) != offset || records::width(record) != slots.width as usize
            }) {
                return Err(error(
                    "Mach-O local indirect pointer requires a complete relocation field",
                ));
            }
            if relocated {
                continue;
            }
            let value =
                relocation::embedded(&section.data, endian, offset, slots.width as usize, false)?;
            let mut targets = addresses.iter().enumerate().filter(|(_, (address, size))| {
                i128::from(*address) <= value && value < i128::from(*address) + i128::from(*size)
            });
            let (target, _) = targets
                .next()
                .ok_or_else(|| error("Mach-O local indirect pointer has no target section"))?;
            if targets.next().is_some() {
                return Err(error("ambiguous Mach-O local indirect pointer target"));
            }
            // 无显式重定位的 LOCAL 内容本身是地址，转为原生 unsigned 段引用后
            // 与其他隐式地址共用重基址和 LSDA 生存图，不按宿主宽度改写字节。
            section
                .relocations
                .push(super::Record::Plain(macho::RelocationInfo {
                    r_address: offset,
                    r_symbolnum: u32::try_from(target + 1).map_err(error)?,
                    r_pcrel: false,
                    r_length: slots.width.trailing_zeros() as u8,
                    r_extern: false,
                    r_type: macho::RelocationType(0),
                }));
        }
    }
    Ok(())
}

pub(super) fn compact(inputs: &mut [Input], atoms: &atoms::Plan) -> Result<(), IrError> {
    for (input, file) in inputs.iter_mut().enumerate() {
        for (index, section) in file.sections.iter_mut().enumerate() {
            let Some(slots) = &mut section.indirect else {
                continue;
            };
            let mut entries = Vec::new();
            for (slot, entry) in slots.entries.iter().enumerate() {
                let offset = u32::try_from(slot as u64 * u64::from(slots.width)).map_err(error)?;
                if let Some(new) = atoms.source(input, index, offset, slots.width as usize)? {
                    // 固定槽不可插入只有字节、没有间接条目的对齐孔洞。
                    if u64::from(new) != entries.len() as u64 * u64::from(slots.width) {
                        return Err(error(
                            "Mach-O indirect slot alignment creates a directory hole",
                        ));
                    }
                    entries.push(*entry);
                }
            }
            if entries.len() as u64 * u64::from(slots.width) != section.header.size {
                return Err(error(
                    "Mach-O indirect slots differ from compacted section size",
                ));
            }
            slots.entries = entries;
        }
    }
    Ok(())
}

pub(super) fn plan(
    inputs: &mut [Input],
    maps: &[Vec<Option<u32>>],
) -> Result<Vec<macho::IndirectSymbol>, IrError> {
    let mut entries = Vec::new();
    for (input, file) in inputs.iter_mut().enumerate() {
        for section in &mut file.sections {
            let Some(slots) = &section.indirect else {
                continue;
            };
            section.header.reserved1 = u32::try_from(entries.len()).map_err(error)?;
            for entry in &slots.entries {
                entries.push(if let Some(index) = entry.index() {
                    macho::IndirectSymbol(
                        maps[input]
                            .get(index as usize)
                            .copied()
                            .flatten()
                            .ok_or_else(|| {
                                error("Mach-O indirect entry references a discarded local symbol")
                            })?,
                    )
                } else {
                    *entry
                });
            }
        }
    }
    Ok(entries)
}

pub(super) fn write(endian: Endianness, entries: &[macho::IndirectSymbol], bytes: &mut Vec<u8>) {
    for entry in entries {
        bytes.extend_from_slice(object::pod::bytes_of(&object::endian::U32::new(
            endian, *entry,
        )));
    }
}

//! 将已汇编的展开地址恢复为目标身份，再生成随记录移动的差值重定位。
use super::{Encoding, Input, Record, Target, error, reader::put, symbol};
use forge_ir::IrError;
use object::{Endianness, macho};

pub(super) fn has_pointer(file: &Input, section: usize, offset: usize) -> bool {
    file.sections[section]
        .relocations
        .iter()
        .any(|record| match record {
            Record::Plain(raw) => raw.r_address as usize == offset,
            Record::Scattered(raw) => raw.r_type.0 != 1 && raw.r_address as usize == offset,
        })
}

pub(super) fn target(
    file: &Input,
    section: usize,
    offset: usize,
    encoding: Encoding,
    endian: Endianness,
) -> Result<(Target, usize), IrError> {
    resolve(file, section, offset, encoding, endian, false)
}

pub(super) fn cie_target(
    file: &Input,
    section: usize,
    offset: usize,
    width: usize,
    endian: Endianness,
) -> Result<Target, IrError> {
    resolve(
        file,
        section,
        offset,
        Encoding {
            width,
            signed: false,
            pcrel: true,
        },
        endian,
        true,
    )
    .map(|result| result.0)
}

fn resolve(
    file: &Input,
    section: usize,
    offset: usize,
    encoding: Encoding,
    endian: Endianness,
    inverse: bool,
) -> Result<(Target, usize), IrError> {
    super::references::References::new(std::slice::from_ref(file))
        .pointer(0, section, offset, encoding, endian, inverse)?
        .map(|(location, count)| (location.target, count))
        .ok_or_else(|| error("unwind address requires a defined symbol"))
}

/// 显式PC相对字段也必须锚定当前记录。外部目标可尚未定义，但原始源基准必须已知。
/// 保留目标符号和加数，把段首SUBTRACTOR变成记录首SUBTRACTOR，避免压缩后PC修正失效。
pub(super) fn reanchor(
    file: &mut Input,
    original: &Input,
    section: usize,
    start: u64,
    offset: usize,
    encoding: Encoding,
    endian: Endianness,
) -> Result<(), IrError> {
    if !encoding.pcrel {
        return Ok(());
    }
    if !matches!(
        file.header.cputype,
        macho::CPU_TYPE_X86_64 | macho::CPU_TYPE_ARM64 | macho::CPU_TYPE_ARM64_32
    ) {
        let target = target(original, section, offset, encoding, endian)?.0;
        return pointer(
            file,
            section,
            (start, offset),
            target,
            encoding,
            false,
            endian,
        );
    }
    let records = &original.sections[section].relocations;
    let index = records
        .iter()
        .position(|&record| super::super::records::offset(record) as usize == offset)
        .ok_or_else(|| error("missing unwind pointer relocation"))?;
    let count = super::super::records::group_len(original.header.cputype, records[index]);
    if let [Record::Plain(raw)] = &records[index..index + count]
        && raw.r_pcrel
        && ((file.header.cputype == macho::CPU_TYPE_X86_64
            && matches!(
                raw.r_type,
                macho::X86_64_RELOC_SIGNED | macho::X86_64_RELOC_GOT | macho::X86_64_RELOC_GOT_LOAD
            ))
            || (matches!(
                file.header.cputype,
                macho::CPU_TYPE_ARM64 | macho::CPU_TYPE_ARM64_32
            ) && raw.r_type == macho::ARM64_RELOC_POINTER_TO_GOT))
    {
        // 真正的PC/GOT重定位已经随字段位置计算基准，不能改成普通符号差值。
        // C++类型表常使用这种间接槽地址，槽本身仍由独立链接器分配。
        return Ok(());
    }
    let (sub_address, mut add) = match &records[index..index + count] {
        [Record::Plain(add)] if add.r_type.0 == 0 && !add.r_pcrel => (0, *add),
        [Record::Plain(sub), Record::Plain(add)]
            if add.r_type.0 == 0 && !sub.r_pcrel && !add.r_pcrel =>
        {
            let address = if sub.r_extern {
                let symbol = &original.symbols[sub.r_symbolnum as usize];
                if !matches!(symbol.raw.n_type.typ(), macho::N_SECT | macho::N_ABS) {
                    return Err(error("unwind source anchor requires a defined symbol"));
                }
                i128::from(symbol.raw.n_value)
            } else if sub.r_symbolnum == 0 {
                0
            } else {
                i128::from(original.sections[sub.r_symbolnum as usize - 1].header.addr)
            };
            (address, *add)
        }
        _ => return Err(error("unsupported unwind PC-relative pointer relocation")),
    };
    if 1usize << add.r_length != encoding.width {
        return Err(error("unwind relocation width mismatch"));
    }
    let mut reader = super::Reader {
        data: &original.sections[section].data,
        offset,
        end: original.sections[section].data.len(),
        endian,
        address_size: encoding.width,
    };
    let value = encoding.value(&mut reader)?
        + i128::from(original.sections[section].header.addr)
        + i128::from(start)
        - sub_address;
    let source_symbol = symbol(file, section, start)?;
    let sub = macho::RelocationInfo {
        r_address: offset as u32,
        r_symbolnum: source_symbol,
        r_pcrel: false,
        r_length: add.r_length,
        r_extern: true,
        r_type: if file.header.cputype == macho::CPU_TYPE_X86_64 {
            macho::X86_64_RELOC_SUBTRACTOR
        } else {
            macho::ARM64_RELOC_SUBTRACTOR
        },
    };
    add.r_address = offset as u32;
    let records = &mut file.sections[section].relocations;
    let index = records
        .iter()
        .position(|&record| super::super::records::offset(record) as usize == offset)
        .unwrap();
    records.splice(
        index..index + count,
        [Record::Plain(sub), Record::Plain(add)],
    );
    put(
        &mut file.sections[section].data,
        offset,
        encoding.width,
        value,
        endian,
    );
    Ok(())
}

pub(super) fn pointer(
    file: &mut Input,
    section: usize,
    field: (u64, usize),
    target: Target,
    encoding: Encoding,
    inverse: bool,
    endian: Endianness,
) -> Result<(), IrError> {
    let (start, offset) = field;
    let width = encoding.width;
    if !matches!(width, 2 | 4 | 8) {
        return Err(error("unsupported fixed unwind relocation width"));
    }
    let source_address = file.sections[section].header.addr + start;
    let target_address = file.sections[target.section].header.addr + target.offset;
    let inner = offset as i128 - i128::from(start);
    let target_symbol = symbol(file, target.section, target.offset)?;
    let source_symbol = if encoding.pcrel {
        symbol(file, section, start)?
    } else {
        0
    };
    let offset = u32::try_from(offset).map_err(error)?;
    let records = &mut file.sections[section].relocations;
    let mut remove_pair = false;
    records.retain(|record| {
        if remove_pair {
            remove_pair = false;
            return false;
        }
        match record {
            Record::Plain(record) => record.r_address != offset,
            Record::Scattered(record) => {
                let keep = record.r_address != offset;
                remove_pair = !keep && record.r_type.0 != 0;
                keep
            }
        }
    });
    let length = width.trailing_zeros() as u8;
    let records = &mut file.sections[section].relocations;
    let value;
    if matches!(
        file.header.cputype,
        macho::CPU_TYPE_X86_64 | macho::CPU_TYPE_ARM64 | macho::CPU_TYPE_ARM64_32
    ) {
        let make = |symbol, typ| {
            Record::Plain(macho::RelocationInfo {
                r_address: offset,
                r_symbolnum: symbol,
                r_pcrel: false,
                r_length: length,
                r_extern: true,
                r_type: typ,
            })
        };
        if encoding.pcrel {
            let typ = if file.header.cputype == macho::CPU_TYPE_X86_64 {
                macho::X86_64_RELOC_SUBTRACTOR
            } else {
                macho::ARM64_RELOC_SUBTRACTOR
            };
            let (sub, add) = if inverse {
                (target_symbol, source_symbol)
            } else {
                (source_symbol, target_symbol)
            };
            records.extend([make(sub, typ), make(add, macho::RelocationType(0))]);
            value = if inverse { inner } else { -inner };
        } else {
            records.push(make(target_symbol, macho::RelocationType(0)));
            value = 0;
        }
    } else {
        let typ = match file.header.cputype {
            macho::CPU_TYPE_X86 => macho::GENERIC_RELOC_SECTDIFF,
            macho::CPU_TYPE_ARM => macho::ARM_RELOC_SECTDIFF,
            macho::CPU_TYPE_POWERPC | macho::CPU_TYPE_POWERPC64 => macho::PPC_RELOC_SECTDIFF,
            _ => return Err(error("unsupported unwind address relocation CPU")),
        };
        let target = u32::try_from(target_address).map_err(error)?;
        let source = u32::try_from(source_address).map_err(error)?;
        let make = |address, value, typ| {
            Record::Scattered(macho::ScatteredRelocationInfo {
                r_address: address,
                r_value: value,
                r_pcrel: false,
                r_length: length,
                r_type: typ,
            })
        };
        if encoding.pcrel {
            let (add, sub) = if inverse {
                (source, target)
            } else {
                (target, source)
            };
            records.extend([
                make(offset, add, typ),
                make(0, sub, macho::RelocationType(1)),
            ]);
            value = i128::from(add) - i128::from(sub) + if inverse { inner } else { -inner };
        } else {
            records.push(make(offset, target, macho::RelocationType(0)));
            value = i128::from(target);
        }
    }
    put(
        &mut file.sections[section].data,
        offset as usize,
        width,
        value,
        endian,
    );
    Ok(())
}

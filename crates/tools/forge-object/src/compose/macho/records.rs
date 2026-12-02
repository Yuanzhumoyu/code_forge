//! 原始重定位按逻辑字段分组；先完整验证，再允许展开目录改写载体或删除输家。
//! scattered PAIR 的地址不是字段偏移，同一组必须相邻并整体保留。
use super::{Input, Record, error, relocation};
use forge_ir::IrError;
use object::macho;
use std::collections::BTreeMap;

pub(super) fn offset(record: Record) -> u32 {
    match record {
        Record::Plain(raw) => raw.r_address,
        Record::Scattered(raw) => raw.r_address,
    }
}

pub(super) fn width(record: Record) -> usize {
    1usize
        << match record {
            Record::Plain(raw) => raw.r_length,
            Record::Scattered(raw) => raw.r_length,
        }
}

pub(super) fn group_len(cpu: macho::CpuType, record: Record) -> usize {
    let paired = match record {
        Record::Plain(raw) => {
            (cpu == macho::CPU_TYPE_X86_64 && raw.r_type == macho::X86_64_RELOC_SUBTRACTOR)
                || (matches!(cpu, macho::CPU_TYPE_ARM64 | macho::CPU_TYPE_ARM64_32)
                    && matches!(
                        raw.r_type,
                        macho::ARM64_RELOC_SUBTRACTOR | macho::ARM64_RELOC_ADDEND
                    ))
        }
        Record::Scattered(raw) => match cpu {
            macho::CPU_TYPE_X86 => matches!(
                raw.r_type,
                macho::GENERIC_RELOC_SECTDIFF | macho::GENERIC_RELOC_LOCAL_SECTDIFF
            ),
            macho::CPU_TYPE_ARM => matches!(
                raw.r_type,
                macho::ARM_RELOC_SECTDIFF | macho::ARM_RELOC_LOCAL_SECTDIFF
            ),
            _ => matches!(
                raw.r_type,
                macho::PPC_RELOC_SECTDIFF | macho::PPC_RELOC_LOCAL_SECTDIFF
            ),
        },
    };
    if paired { 2 } else { 1 }
}

/// 校验使用未改写的输入。后续 normalization 不能把坏配对或重叠字段变成合法输入。
pub(super) fn validate(file: &Input) -> Result<(), IrError> {
    let cpu = file.header.cputype;
    for section in &file.sections {
        let mut index = 0;
        let mut fields = BTreeMap::new();
        while index < section.relocations.len() {
            let record = section.relocations[index];
            let count = group_len(cpu, record);
            let group = section
                .relocations
                .get(index..index + count)
                .ok_or_else(|| {
                    error(if matches!(record, Record::Scattered(_)) {
                        "missing Mach-O scattered PAIR"
                    } else {
                        "missing Mach-O paired relocation"
                    })
                })?;
            let start = offset(record) as usize;
            let end = start
                .checked_add(width(record))
                .filter(|end| *end <= section.data.len())
                .ok_or_else(|| error("out-of-bounds Mach-O relocation field"))?;
            if fields
                .range(..end)
                .next_back()
                .is_some_and(|(_, &previous)| previous > start)
            {
                return Err(error("overlapping Mach-O relocation field"));
            }
            fields.insert(start, end);
            match group {
                [Record::Plain(raw)] => relocation::validate(cpu, raw)?,
                [Record::Plain(raw), Record::Plain(next)] => {
                    if raw.r_address != next.r_address
                        || raw.r_length != next.r_length
                        || raw.r_pcrel
                    {
                        return Err(error("inconsistent Mach-O paired relocation offset/width"));
                    }
                    if matches!(cpu, macho::CPU_TYPE_ARM64 | macho::CPU_TYPE_ARM64_32)
                        && raw.r_type == macho::ARM64_RELOC_ADDEND
                    {
                        if raw.r_extern
                            || raw.r_length != 2
                            || !matches!(
                                next.r_type,
                                macho::ARM64_RELOC_BRANCH26
                                    | macho::ARM64_RELOC_PAGE21
                                    | macho::ARM64_RELOC_PAGEOFF12
                            )
                        {
                            return Err(error("invalid Mach-O ARM64 ADDEND pair"));
                        }
                        relocation::validate(cpu, next)?;
                    } else if next.r_type.0 != 0 || next.r_pcrel || !matches!(raw.r_length, 2 | 3) {
                        return Err(error(
                            "Mach-O SUBTRACTOR must be followed by matching UNSIGNED",
                        ));
                    }
                }
                [Record::Scattered(raw), Record::Scattered(pair)] => {
                    if pair.r_type.0 != 1
                        || raw.r_length != pair.r_length
                        || raw.r_pcrel
                        || pair.r_pcrel
                    {
                        return Err(error("invalid Mach-O scattered section-difference pair"));
                    }
                }
                [Record::Scattered(raw)] if raw.r_type.0 == 0 => {}
                _ => return Err(error("unsupported Mach-O relocation group")),
            }
            for (part, record) in group.iter().enumerate() {
                match record {
                    Record::Plain(raw) => {
                        if part == 0
                            && matches!(cpu, macho::CPU_TYPE_ARM64 | macho::CPU_TYPE_ARM64_32)
                            && raw.r_type == macho::ARM64_RELOC_ADDEND
                        {
                            continue;
                        }
                        if raw.r_extern {
                            if raw.r_symbolnum as usize >= file.symbols.len() {
                                return Err(error("invalid Mach-O relocation symbol"));
                            }
                        } else if raw.r_symbolnum as usize > file.sections.len() {
                            return Err(error("invalid Mach-O relocation section"));
                        }
                    }
                    Record::Scattered(raw) => {
                        if !matches!(
                            cpu,
                            macho::CPU_TYPE_X86
                                | macho::CPU_TYPE_ARM
                                | macho::CPU_TYPE_POWERPC
                                | macho::CPU_TYPE_POWERPC64
                        ) {
                            return Err(error("unsupported scattered relocation CPU"));
                        }
                        let count = file
                            .sections
                            .iter()
                            .filter(|s| {
                                u64::from(raw.r_value) >= s.header.addr
                                    && u64::from(raw.r_value) - s.header.addr < s.header.size
                            })
                            .count();
                        if count != 1 {
                            return Err(error(
                                "ambiguous or absent Mach-O scattered target section",
                            ));
                        }
                    }
                }
            }
            index += count;
        }
    }
    Ok(())
}

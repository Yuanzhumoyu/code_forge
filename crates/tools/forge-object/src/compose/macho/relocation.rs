//! 隐式字段按输入/输出地址差重基址；配对记录在同一事务中验证和转换。
//! 外部符号的字段通常只含 addend，局部字段已含段地址，不能统一照抄。

use forge_ir::IrError;
use object::{Endianness, macho};
use std::collections::BTreeMap;

use super::{Input, Record, atoms, error, output::Location};

pub(super) fn rebase(
    endian: Endianness,
    original: &Input,
    output: &mut Input,
    input: usize,
    atoms: &atoms::Plan,
    all_locations: &[Vec<Location>],
    symbols: &[Option<u32>],
) -> Result<(), IrError> {
    let mut file = original.clone();
    let locations = &all_locations[input];
    let cpu = file.header.cputype;
    let addresses: Vec<_> = file
        .sections
        .iter()
        .map(|s| (s.header.addr, s.header.size))
        .collect();
    let references = References {
        input,
        atoms,
        locations: all_locations,
        addresses: &addresses,
        symbols,
    };
    for (section_index, section) in file.sections.iter_mut().enumerate() {
        let mut index = 0;
        let mut fields = BTreeMap::new();
        let mut records = Vec::new();
        while index < section.relocations.len() {
            match section.relocations[index] {
                Record::Plain(mut raw) => {
                    let offset = raw.r_address;
                    let width = 1usize << raw.r_length;
                    let new_offset = atoms.source(input, section_index, offset, width)?;
                    let source_delta = new_offset.map_or(0, |offset_new| {
                        i128::from(locations[section_index].addr) + i128::from(offset_new)
                            - i128::from(section.header.addr)
                            - i128::from(offset)
                    });
                    let subtractor = (cpu == macho::CPU_TYPE_X86_64
                        && raw.r_type == macho::X86_64_RELOC_SUBTRACTOR)
                        || (matches!(cpu, macho::CPU_TYPE_ARM64 | macho::CPU_TYPE_ARM64_32)
                            && raw.r_type == macho::ARM64_RELOC_SUBTRACTOR);
                    let addend = matches!(cpu, macho::CPU_TYPE_ARM64 | macho::CPU_TYPE_ARM64_32)
                        && raw.r_type == macho::ARM64_RELOC_ADDEND;
                    if subtractor || addend {
                        let Some(Record::Plain(mut next)) =
                            section.relocations.get(index + 1).copied()
                        else {
                            return Err(error("missing Mach-O paired relocation"));
                        };
                        if next.r_address != offset || next.r_length != raw.r_length || raw.r_pcrel
                        {
                            return Err(error(
                                "inconsistent Mach-O paired relocation offset/width",
                            ));
                        }
                        if subtractor {
                            if next.r_type != macho::RelocationType(0)
                                || next.r_pcrel
                                || !matches!(raw.r_length, 2 | 3)
                            {
                                return Err(error(
                                    "Mach-O SUBTRACTOR must be followed by matching UNSIGNED",
                                ));
                            }
                            // 减数按符号引用时不进入隐式字段；局部被减数的字段是
                            // 原始目标地址与加数，必须定位具体 atom 后再重基址。
                            let referent = if raw.r_extern && !next.r_extern {
                                Some(embedded(&section.data, endian, offset, width, false)?)
                            } else {
                                None
                            };
                            let a = references.remap(&mut next, referent, new_offset.is_some())?;
                            let b = references.remap(&mut raw, None, new_offset.is_some())?;
                            field(
                                &mut section.data,
                                &mut fields,
                                endian,
                                offset,
                                width,
                                a - b,
                                false,
                            )?;
                        } else {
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
                            // ADDEND 的 24 位载体是有符号数，不是符号索引，原样保留。
                            validate(cpu, &next)?;
                            references.remap(&mut next, None, new_offset.is_some())?;
                            field(
                                &mut section.data,
                                &mut fields,
                                endian,
                                offset,
                                width,
                                0,
                                false,
                            )?;
                        }
                        if let Some(new_offset) = new_offset {
                            raw.r_address = new_offset;
                            next.r_address = new_offset;
                            records.extend([Record::Plain(raw), Record::Plain(next)]);
                        }
                        index += 2;
                        continue;
                    }
                    validate(cpu, &raw)?;
                    let referent = local_referent(section, &raw, cpu, endian)?;
                    let target_delta =
                        references.remap(&mut raw, referent, new_offset.is_some())?;
                    let old_pc = matches!(
                        cpu,
                        macho::CPU_TYPE_X86
                            | macho::CPU_TYPE_ARM
                            | macho::CPU_TYPE_POWERPC
                            | macho::CPU_TYPE_POWERPC64
                    );
                    let delta = if raw.r_pcrel && (!raw.r_extern || old_pc) {
                        target_delta - source_delta
                    } else {
                        target_delta
                    };
                    field(
                        &mut section.data,
                        &mut fields,
                        endian,
                        offset,
                        width,
                        delta,
                        raw.r_pcrel,
                    )?;
                    if let Some(new_offset) = new_offset {
                        raw.r_address = new_offset;
                        records.push(Record::Plain(raw));
                    }
                }
                Record::Scattered(mut raw) => {
                    if !matches!(
                        cpu,
                        macho::CPU_TYPE_X86
                            | macho::CPU_TYPE_ARM
                            | macho::CPU_TYPE_POWERPC
                            | macho::CPU_TYPE_POWERPC64
                    ) {
                        return Err(error("unsupported scattered relocation CPU"));
                    }
                    let width = 1usize << raw.r_length;
                    let new_offset = atoms.source(input, section_index, raw.r_address, width)?;
                    let source_delta = new_offset.map_or(0, |offset_new| {
                        i128::from(locations[section_index].addr) + i128::from(offset_new)
                            - i128::from(section.header.addr)
                            - i128::from(raw.r_address)
                    });
                    let a = references.scattered(&mut raw.r_value, new_offset.is_some())?;
                    let difference = match cpu {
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
                    };
                    let delta = if difference {
                        let Some(Record::Scattered(mut next)) =
                            section.relocations.get(index + 1).copied()
                        else {
                            return Err(error("missing Mach-O scattered PAIR"));
                        };
                        if next.r_type != macho::RelocationType(1)
                            || next.r_length != raw.r_length
                            || raw.r_pcrel
                            || next.r_pcrel
                        {
                            return Err(error("invalid Mach-O scattered section-difference pair"));
                        }
                        let b = references.scattered(&mut next.r_value, new_offset.is_some())?;
                        if let Some(new_offset) = new_offset {
                            let mut result = raw;
                            result.r_address = new_offset;
                            records.extend([Record::Scattered(result), Record::Scattered(next)]);
                        }
                        index += 1;
                        a - b
                    } else if raw.r_type == macho::RelocationType(0) {
                        a - if raw.r_pcrel { source_delta } else { 0 }
                    } else {
                        return Err(error("unsupported Mach-O scattered relocation kind"));
                    };
                    field(
                        &mut section.data,
                        &mut fields,
                        endian,
                        raw.r_address,
                        width,
                        delta,
                        raw.r_pcrel,
                    )?;
                    if !difference && let Some(new_offset) = new_offset {
                        raw.r_address = new_offset;
                        records.push(Record::Scattered(raw));
                    }
                }
            }
            index += 1;
        }
        output.sections[section_index].data = atoms.copy(input, section_index, &section.data)?;
        output.sections[section_index].relocations = records;
    }
    Ok(())
}

pub(super) fn validate(cpu: macho::CpuType, raw: &macho::RelocationInfo) -> Result<(), IrError> {
    let valid = match cpu {
        macho::CPU_TYPE_X86_64 => match raw.r_type {
            macho::X86_64_RELOC_UNSIGNED => !raw.r_pcrel && matches!(raw.r_length, 2 | 3),
            macho::X86_64_RELOC_SIGNED
            | macho::X86_64_RELOC_SIGNED_1
            | macho::X86_64_RELOC_SIGNED_2
            | macho::X86_64_RELOC_SIGNED_4 => raw.r_pcrel && raw.r_length == 2,
            macho::X86_64_RELOC_BRANCH
            | macho::X86_64_RELOC_GOT
            | macho::X86_64_RELOC_GOT_LOAD
            | macho::X86_64_RELOC_TLV => raw.r_extern && raw.r_pcrel && raw.r_length == 2,
            _ => false,
        },
        macho::CPU_TYPE_ARM64 | macho::CPU_TYPE_ARM64_32 => match raw.r_type {
            macho::ARM64_RELOC_UNSIGNED => !raw.r_pcrel && matches!(raw.r_length, 2 | 3),
            macho::ARM64_RELOC_BRANCH26
            | macho::ARM64_RELOC_PAGE21
            | macho::ARM64_RELOC_GOT_LOAD_PAGE21
            | macho::ARM64_RELOC_TLVP_LOAD_PAGE21
            | macho::ARM64_RELOC_POINTER_TO_GOT => raw.r_extern && raw.r_pcrel && raw.r_length == 2,
            macho::ARM64_RELOC_PAGEOFF12
            | macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12
            | macho::ARM64_RELOC_TLVP_LOAD_PAGEOFF12 => {
                raw.r_extern && !raw.r_pcrel && raw.r_length == 2
            }
            _ => false,
        },
        macho::CPU_TYPE_X86
        | macho::CPU_TYPE_ARM
        | macho::CPU_TYPE_POWERPC
        | macho::CPU_TYPE_POWERPC64 => raw.r_type == macho::RelocationType(0),
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(error(
            "unsupported or malformed Mach-O relocation kind/width/reference",
        ))
    }
}

struct References<'a> {
    input: usize,
    atoms: &'a atoms::Plan,
    locations: &'a [Vec<Location>],
    addresses: &'a [(u64, u64)],
    symbols: &'a [Option<u32>],
}

impl References<'_> {
    fn remap(
        &self,
        raw: &mut macho::RelocationInfo,
        referent: Option<i128>,
        live: bool,
    ) -> Result<i128, IrError> {
        if raw.r_extern {
            if !live {
                return self
                    .symbols
                    .get(raw.r_symbolnum as usize)
                    .map(|_| 0)
                    .ok_or_else(|| error("invalid Mach-O relocation symbol"));
            }
            raw.r_symbolnum = self
                .symbols
                .get(raw.r_symbolnum as usize)
                .copied()
                .flatten()
                .ok_or_else(|| error("missing or discarded Mach-O relocation symbol"))?;
            if raw.r_symbolnum > 0x00ff_ffff {
                return Err(error("Mach-O relocation symbol exceeds 24 bits"));
            }
            Ok(0)
        } else if raw.r_symbolnum == macho::R_ABS {
            Ok(0)
        } else {
            let index = raw.r_symbolnum as usize - 1;
            let address = self
                .addresses
                .get(index)
                .ok_or_else(|| error("invalid Mach-O relocation section"))?;
            if !live {
                return Ok(0);
            }
            let old = referent.unwrap_or(i128::from(address.0));
            let offset = u64::try_from(old - i128::from(address.0))
                .map_err(|_| error("Mach-O local reference precedes its target section"))?;
            let Some((owner, section, offset_new)) =
                self.atoms.translate(self.input, index, offset)?
            else {
                return Err(error("Mach-O local reference to discarded interior atom"));
            };
            let location = self.locations[owner][section];
            raw.r_symbolnum = u32::from(location.ordinal);
            Ok(i128::from(location.addr) + i128::from(offset_new) - old)
        }
    }

    fn scattered(&self, value: &mut u32, live: bool) -> Result<i128, IrError> {
        // r_value 是基符号地址，不能用字段中“地址加常量”的结果猜段归属。
        // 端点/重叠地址无法唯一定义身份时拒绝，避免选择另一输入或相邻段。
        let matches: Vec<_> = self
            .addresses
            .iter()
            .enumerate()
            .filter(|(_, (start, size))| {
                u64::from(*value) >= *start && u64::from(*value) - *start < *size
            })
            .map(|(i, _)| i)
            .collect();
        let [index] = matches.as_slice() else {
            return Err(error("ambiguous or absent Mach-O scattered target section"));
        };
        if !live {
            return Ok(0);
        }
        let Some((owner, section, offset)) = self.atoms.translate(
            self.input,
            *index,
            u64::from(*value) - self.addresses[*index].0,
        )?
        else {
            return Err(error(
                "Mach-O scattered reference to discarded interior atom",
            ));
        };
        let delta = i128::from(self.locations[owner][section].addr) + i128::from(offset)
            - i128::from(*value);
        *value = u32::try_from(i128::from(*value) + delta).map_err(error)?;
        Ok(delta)
    }
}

/// 局部字段已含原始段地址；地址解析和附属生存图必须消费同一份PC修正规则。
pub(super) fn local_referent(
    section: &super::Section,
    raw: &macho::RelocationInfo,
    cpu: macho::CpuType,
    endian: Endianness,
) -> Result<Option<i128>, IrError> {
    if raw.r_extern || raw.r_symbolnum == macho::R_ABS {
        return Ok(None);
    }
    let width = 1usize << raw.r_length;
    let mut address = embedded(&section.data, endian, raw.r_address, width, raw.r_pcrel)?;
    if raw.r_pcrel {
        address += i128::from(section.header.addr) + i128::from(raw.r_address) + width as i128;
        if cpu == macho::CPU_TYPE_X86_64 {
            address += match raw.r_type {
                macho::X86_64_RELOC_SIGNED_1 => 1,
                macho::X86_64_RELOC_SIGNED_2 => 2,
                macho::X86_64_RELOC_SIGNED_4 => 4,
                _ => 0,
            };
        }
    }
    Ok(Some(address))
}

pub(super) fn embedded(
    data: &[u8],
    endian: Endianness,
    offset: u32,
    width: usize,
    signed: bool,
) -> Result<i128, IrError> {
    let field = data
        .get(offset as usize..offset as usize + width)
        .ok_or_else(|| error("out-of-bounds Mach-O relocation field"))?;
    let mut value = 0u64;
    for (index, &byte) in field.iter().enumerate() {
        value |= u64::from(byte)
            << ((if endian == Endianness::Little {
                index
            } else {
                width - 1 - index
            }) * 8);
    }
    Ok(if signed {
        (i128::from(value) << (128 - width * 8)) >> (128 - width * 8)
    } else {
        i128::from(value)
    })
}

fn field(
    data: &mut [u8],
    fields: &mut BTreeMap<usize, usize>,
    endian: Endianness,
    offset: u32,
    width: usize,
    delta: i128,
    signed: bool,
) -> Result<(), IrError> {
    let start = offset as usize;
    let end = start
        .checked_add(width)
        .ok_or_else(|| error("Mach-O relocation offset overflow"))?;
    if end > data.len()
        || fields
            .range(..end)
            .next_back()
            .is_some_and(|(_, &b)| b > start)
    {
        return Err(error(
            "out-of-bounds or overlapping Mach-O relocation field",
        ));
    }
    fields.insert(start, end);
    if delta == 0 {
        return Ok(());
    }
    let field = &mut data[start..end];
    let mut value = 0u64;
    for (index, &byte) in field.iter().enumerate() {
        let shift = if endian == Endianness::Little {
            index
        } else {
            width - 1 - index
        };
        value |= u64::from(byte) << (shift * 8);
    }
    let bits = width * 8;
    let adjusted = if signed {
        ((i128::from(value) << (128 - bits)) >> (128 - bits)) + delta
    } else {
        i128::from(value) + delta
    };
    if signed && (adjusted < -(1i128 << (bits - 1)) || adjusted >= 1i128 << (bits - 1)) {
        return Err(error("Mach-O local PC-relative field overflows"));
    }
    // 地址字段按自身位宽保存补码；负 addend 不能因绝对重定位而被误判为负地址。
    let bytes = if endian == Endianness::Little {
        adjusted.to_le_bytes()
    } else {
        adjusted.to_be_bytes()
    };
    field.copy_from_slice(if endian == Endianness::Little {
        &bytes[..width]
    } else {
        &bytes[16 - width..]
    });
    Ok(())
}

//! 地址布局与文件布局分别计算；上游 Encoder 只负责已验证字段的格式编码。

use forge_ir::IrError;
use object::Endianness;
use object::macho;
use object::write::macho::{BuildVersionCommand, DysymtabCommand, Encoder, SymtabCommand};

use super::{Input, Record, Symbol, error, indirect, metadata, symbols::Groups};

#[derive(Clone, Copy)]
pub(super) struct Location {
    pub ordinal: u8,
    pub addr: u64,
    pub offset: u32,
    pub reloff: u32,
}

pub(super) struct Layout {
    pub sections: Vec<Vec<Location>>,
    data_start: u64,
    data_end: u64,
    linkedit_end: u64,
    data_in_code: Option<(u32, u32)>,
    indirect_symbols: Option<(u32, u32)>,
    address_end: u64,
    commands: u32,
    command_size: u32,
}

fn align(value: u64, alignment: u64) -> Result<u64, IrError> {
    value
        .checked_add(alignment - 1)
        .map(|v| v & !(alignment - 1))
        .ok_or_else(|| error("Mach-O layout alignment overflow"))
}

fn zero(section: &super::Section) -> bool {
    matches!(
        section.header.flags.typ(),
        macho::S_ZEROFILL | macho::S_GB_ZEROFILL | macho::S_THREAD_LOCAL_ZEROFILL
    )
}

impl Layout {
    pub fn new(
        encoder: Encoder<Endianness>,
        config: &crate::TargetConfig,
        inputs: &[Input],
    ) -> Result<Self, IrError> {
        let count: usize = inputs.iter().map(|file| file.sections.len()).sum();
        let count = u8::try_from(count)
            .map_err(|_| error("Mach-O supports at most 255 section ordinals"))?;
        let build = config.macho_attributes().and_then(|a| a.build_version);
        let mut command_size = encoder.segment_command_size(u32::from(count))
            + encoder.symtab_command_size()
            + encoder.dysymtab_command_size()
            + build.map_or(0, |_| encoder.build_version_command_size(0));
        let mut commands = 3 + u32::from(build.is_some());
        let mut regions = 0u64;
        for file in inputs {
            commands = commands
                .checked_add(u32::try_from(file.metadata.options.len()).map_err(error)?)
                .ok_or_else(|| error("Mach-O load command count overflow"))?;
            for options in &file.metadata.options {
                command_size = command_size
                    .checked_add(u64::from(metadata::options_size(
                        options,
                        encoder.address_size(),
                    )?))
                    .ok_or_else(|| error("Mach-O load command layout overflow"))?;
            }
            regions = regions
                .checked_add(file.metadata.regions.len() as u64)
                .ok_or_else(|| error("Mach-O data-in-code entry count overflow"))?;
        }
        if regions != 0 {
            command_size = command_size
                .checked_add(encoder.linkedit_data_command_size())
                .ok_or_else(|| error("Mach-O load command layout overflow"))?;
            commands = commands
                .checked_add(1)
                .ok_or_else(|| error("Mach-O load command count overflow"))?;
        }
        // 内容区基址满足全部段对齐，文件与虚拟布局使用同一相对步长；
        // 否则压缩atom后的文件孔洞可能大于虚拟跨度，被独立读取器拒绝。
        let alignment = inputs
            .iter()
            .flat_map(|f| &f.sections)
            .map(|s| 1u64 << s.header.align)
            .max()
            .unwrap_or(1);
        let data_start = align(encoder.mach_header_size() + command_size, alignment)?;
        let mut ordinal = 0u8;
        let mut sections: Vec<Vec<_>> = inputs
            .iter()
            .map(|file| {
                file.sections
                    .iter()
                    .map(|_| {
                        ordinal += 1;
                        Location {
                            ordinal,
                            addr: 0,
                            offset: 0,
                            reloff: 0,
                        }
                    })
                    .collect()
            })
            .collect();
        let mut address = 0;
        let mut offset = data_start;
        // BSS 没有文件内容，置于虚拟布局尾部而保留原目录次序和段序号。
        for is_zero in [false, true] {
            for (input, file) in inputs.iter().enumerate() {
                for (index, section) in file
                    .sections
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| zero(s) == is_zero)
                {
                    let alignment = 1u64 << section.header.align;
                    address = align(address, alignment)?;
                    let location = &mut sections[input][index];
                    location.addr = address;
                    address = address
                        .checked_add(section.header.size)
                        .ok_or_else(|| error("Mach-O address layout overflow"))?;
                    if !is_zero {
                        offset = align(offset, alignment)?;
                        location.offset = u32::try_from(offset).map_err(error)?;
                        offset = offset
                            .checked_add(section.header.size)
                            .ok_or_else(|| error("Mach-O file layout overflow"))?;
                    }
                }
            }
        }
        let data_end = offset;
        for (input, file) in inputs.iter().enumerate() {
            for (index, section) in file.sections.iter().enumerate() {
                if !section.relocations.is_empty() {
                    offset = align(offset, encoder.address_size())?;
                    sections[input][index].reloff = u32::try_from(offset).map_err(error)?;
                    offset = offset
                        .checked_add(section.relocations.len() as u64 * encoder.relocation_size())
                        .ok_or_else(|| error("Mach-O relocation layout overflow"))?;
                }
            }
        }
        let data_in_code = if regions == 0 {
            None
        } else {
            offset = align(offset, 4)?;
            let start = u32::try_from(offset).map_err(error)?;
            let size = regions
                .checked_mul(8)
                .ok_or_else(|| error("Mach-O data-in-code table size overflow"))?;
            offset = offset
                .checked_add(size)
                .ok_or_else(|| error("Mach-O data-in-code layout overflow"))?;
            Some((start, u32::try_from(size).map_err(error)?))
        };
        let count = inputs
            .iter()
            .flat_map(|f| &f.sections)
            .filter_map(|s| s.indirect.as_ref())
            .map(|s| s.entries.len() as u64)
            .sum::<u64>();
        let indirect_symbols = if count == 0 {
            None
        } else {
            offset = align(offset, 4)?;
            let start = u32::try_from(offset).map_err(error)?;
            offset = offset
                .checked_add(
                    count
                        .checked_mul(4)
                        .ok_or_else(|| error("Mach-O indirect table size overflow"))?,
                )
                .ok_or_else(|| error("Mach-O indirect table layout overflow"))?;
            Some((start, u32::try_from(count).map_err(error)?))
        };
        if (!encoder.is_64() && address > u64::from(u32::MAX)) || offset > u64::from(u32::MAX) {
            return Err(error(
                "Mach-O layout exceeds its address/file offset carrier",
            ));
        }
        Ok(Self {
            sections,
            data_start,
            data_end,
            linkedit_end: offset,
            data_in_code,
            indirect_symbols,
            address_end: address,
            commands,
            command_size: u32::try_from(command_size).map_err(error)?,
        })
    }
}

pub(super) fn write(
    encoder: Encoder<Endianness>,
    config: &crate::TargetConfig,
    inputs: &[Input],
    layout: Layout,
    mut symbols: Vec<Symbol>,
    groups: Groups,
    indirect: &[macho::IndirectSymbol],
) -> Result<Vec<u8>, IrError> {
    let mut strings = vec![0];
    for symbol in &mut symbols {
        symbol.raw.n_strx = u32::try_from(strings.len()).map_err(error)?;
        strings.extend_from_slice(&symbol.name);
        strings.push(0);
        if let Some(alias) = &symbol.alias {
            // 未解析别名载荷重新指向输出字符串池，绝不保留输入文件的n_value偏移。
            symbol.raw.n_value = u64::try_from(strings.len()).map_err(error)?;
            strings.extend_from_slice(&alias.target);
            strings.push(0);
        }
    }
    let symoff = align(layout.linkedit_end, encoder.address_size())?;
    let stroff = symoff
        .checked_add(symbols.len() as u64 * encoder.nlist_size())
        .ok_or_else(|| error("Mach-O symbol layout overflow"))?;
    let size = stroff
        .checked_add(strings.len() as u64)
        .ok_or_else(|| error("Mach-O string layout overflow"))?;
    if size > u64::from(u32::MAX)
        || (!encoder.is_64() && symbols.iter().any(|s| s.raw.n_value > u64::from(u32::MAX)))
    {
        return Err(error("Mach-O output exceeds format field width"));
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve(usize::try_from(size).map_err(error)?)
        .map_err(error)?;
    let mut header = inputs[0].header.clone();
    header.ncmds = layout.commands;
    header.sizeofcmds = layout.command_size;
    encoder.mach_header(&mut bytes, &header);
    let mut segment = inputs[0].segment.clone();
    segment.vmaddr = 0;
    segment.vmsize = layout.address_end;
    segment.fileoff = layout.data_start;
    segment.filesize = layout.data_end - layout.data_start;
    segment.nsects = layout.sections.iter().map(|s| s.len() as u32).sum();
    encoder.segment_command(&mut bytes, &segment);
    for (input, file) in inputs.iter().enumerate() {
        for (index, section) in file.sections.iter().enumerate() {
            let mut header = section.header.clone();
            let location = layout.sections[input][index];
            header.addr = location.addr;
            header.offset = location.offset;
            header.reloff = location.reloff;
            header.nreloc = u32::try_from(section.relocations.len()).map_err(error)?;
            encoder.section_header(&mut bytes, &header);
        }
    }
    encoder.symtab_command(
        &mut bytes,
        &SymtabCommand {
            symoff: symoff as u32,
            nsyms: u32::try_from(symbols.len()).map_err(error)?,
            stroff: stroff as u32,
            strsize: strings.len() as u32,
        },
    );
    encoder.dysymtab_command(
        &mut bytes,
        &DysymtabCommand {
            nlocalsym: groups.locals,
            iextdefsym: groups.locals,
            nextdefsym: groups.defined,
            iundefsym: groups.locals + groups.defined,
            nundefsym: groups.undefined,
            indirectsymoff: layout.indirect_symbols.map_or(0, |(offset, _)| offset),
            nindirectsyms: layout.indirect_symbols.map_or(0, |(_, count)| count),
            ..Default::default()
        },
    );
    if let Some(build) = config.macho_attributes().and_then(|a| a.build_version) {
        encoder.build_version_command(
            &mut bytes,
            &BuildVersionCommand {
                platform: build.platform,
                minos: build.minos,
                sdk: build.sdk,
                ntools: 0,
            },
        );
    }
    metadata::write_options(encoder, inputs, &mut bytes)?;
    if let Some((offset, size)) = layout.data_in_code {
        encoder.linkedit_data_command(&mut bytes, macho::LC_DATA_IN_CODE, offset, size);
    }
    if bytes.len() as u64 > layout.data_start {
        return Err(error("Mach-O command layout mismatch"));
    }
    bytes.resize(layout.data_start as usize, 0);
    for (input, file) in inputs.iter().enumerate() {
        for (index, section) in file.sections.iter().enumerate().filter(|(_, s)| !zero(s)) {
            bytes.resize(layout.sections[input][index].offset as usize, 0);
            bytes.extend_from_slice(&section.data);
        }
    }
    for (input, file) in inputs.iter().enumerate() {
        for (index, section) in file
            .sections
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.relocations.is_empty())
        {
            bytes.resize(layout.sections[input][index].reloff as usize, 0);
            for record in &section.relocations {
                let raw = match *record {
                    Record::Plain(raw) => {
                        // Mach-O C 位域顺序随端序变化：24 位索引在小端低位、
                        // 大端高位；此处统一编码原始记录，避免上游大端右移丢号。
                        let word = if encoder.endian() == Endianness::Big {
                            (raw.r_symbolnum << 8)
                                | u32::from(raw.r_pcrel) << 7
                                | u32::from(raw.r_length) << 5
                                | u32::from(raw.r_extern) << 4
                                | u32::from(raw.r_type.0)
                        } else {
                            raw.r_symbolnum
                                | u32::from(raw.r_pcrel) << 24
                                | u32::from(raw.r_length) << 25
                                | u32::from(raw.r_extern) << 27
                                | u32::from(raw.r_type.0) << 28
                        };
                        object::macho::Relocation {
                            r_word0: object::endian::U32::new(encoder.endian(), raw.r_address),
                            r_word1: object::endian::U32::new(encoder.endian(), word),
                        }
                    }
                    Record::Scattered(raw) => raw.relocation(encoder.endian()),
                };
                bytes.extend_from_slice(object::pod::bytes_of(&raw));
            }
        }
    }
    if let Some((offset, size)) = layout.data_in_code {
        bytes.resize(offset as usize, 0);
        metadata::write_regions(encoder, inputs, &layout, &mut bytes)?;
        if bytes.len() as u64 != u64::from(offset) + u64::from(size) {
            return Err(error("Mach-O data-in-code final layout mismatch"));
        }
    }
    if let Some((offset, count)) = layout.indirect_symbols {
        if indirect.len() as u64 != u64::from(count) {
            return Err(error("Mach-O indirect output count mismatch"));
        }
        bytes.resize(offset as usize, 0);
        indirect::write(encoder.endian(), indirect, &mut bytes);
    }
    bytes.resize(symoff as usize, 0);
    for symbol in &symbols {
        encoder.nlist(&mut bytes, &symbol.raw);
    }
    bytes.extend_from_slice(&strings);
    if bytes.len() as u64 != size {
        return Err(error("Mach-O final layout mismatch"));
    }
    Ok(bytes)
}

//! 读取完整格式目录。任何无法交付的元数据都在复制或布局之前明确拒绝。

use forge_ir::IrError;
use object::macho;
use object::read::macho::{MachHeader, MachOFile, Segment as _};
use object::write::macho::{Nlist, SectionHeader, SegmentCommand};
use object::{Object, ObjectSection};

use super::{Input, Record, Section, Symbol, aliases, error, indirect, metadata, stabs};

pub(super) fn read(config: &crate::TargetConfig, bytes: &[u8]) -> Result<Input, IrError> {
    // 完整 subtype 能力位及平台版本也必须相同，通用架构投影不足以证明兼容。
    let target = crate::TargetConfig::from_object(bytes)?;
    if target.macho_attributes() != config.macho_attributes() {
        return Err(error(
            "Mach-O CPU subtype/build version differs from requested target",
        ));
    }
    match object::File::parse(bytes).map_err(error)? {
        object::File::MachO32(file) => parse(&file, false, bytes),
        object::File::MachO64(file) => {
            if file.macho_header().reserved.get(file.endian()) != 0 {
                return Err(error("unsupported Mach-O reserved header field"));
            }
            parse(&file, true, bytes)
        }
        _ => Err(error("non-Mach-O input in Mach-O composition")),
    }
}

fn parse<M: MachHeader>(
    file: &MachOFile<'_, M>,
    is_64: bool,
    bytes: &[u8],
) -> Result<Input, IrError> {
    let endian = file.endian();
    let mut commands = file.macho_load_commands().map_err(error)?;
    let mut segment = None;
    let mut symtab = false;
    let mut dysymtab = None;
    let mut command_count = 0;
    let mut command_size = 0u32;
    let mut metadata = metadata::Directory::default();
    let mut data_in_code = None;
    while let Some(command) = commands.next().map_err(error)? {
        command_count += 1;
        command_size = command_size
            .checked_add(command.cmdsize())
            .ok_or_else(|| error("Mach-O load command size overflow"))?;
        let encoder = object::write::macho::Encoder::new(endian, is_64);
        match command.cmd() {
            macho::LC_SEGMENT if !is_64 => {
                let (raw, _) = command.segment_32().map_err(error)?.unwrap();
                if u64::from(command.cmdsize()) != encoder.segment_command_size(raw.nsects(endian))
                {
                    return Err(error("Mach-O segment command size mismatch"));
                }
                if segment
                    .replace(SegmentCommand::from_raw(endian, raw))
                    .is_some()
                {
                    return Err(error("multiple Mach-O object segments"));
                }
            }
            macho::LC_SEGMENT_64 if is_64 => {
                let (raw, _) = command.segment_64().map_err(error)?.unwrap();
                if u64::from(command.cmdsize()) != encoder.segment_command_size(raw.nsects(endian))
                {
                    return Err(error("Mach-O segment command size mismatch"));
                }
                if segment
                    .replace(SegmentCommand::from_raw(endian, raw))
                    .is_some()
                {
                    return Err(error("multiple Mach-O object segments"));
                }
            }
            macho::LC_SYMTAB if !symtab => {
                if u64::from(command.cmdsize()) != encoder.symtab_command_size() {
                    return Err(error("Mach-O symbol command size mismatch"));
                }
                symtab = true;
            }
            macho::LC_DYSYMTAB if dysymtab.is_none() => {
                if u64::from(command.cmdsize()) != encoder.dysymtab_command_size() {
                    return Err(error("Mach-O dynamic symbol command size mismatch"));
                }
                let raw = command.dysymtab().map_err(error)?.unwrap();
                let raw = object::write::macho::DysymtabCommand::from_raw(endian, raw);
                // 模块表和段外重定位各有额外身份语义，不能保留旧偏移或写成空表。
                // 间接表稍后按每个指针／stub槽解析，不按nlist普通引用照抄。
                if [
                    raw.tocoff,
                    raw.ntoc,
                    raw.modtaboff,
                    raw.nmodtab,
                    raw.extrefsymoff,
                    raw.nextrefsyms,
                    raw.extreloff,
                    raw.nextrel,
                    raw.locreloff,
                    raw.nlocrel,
                ]
                .iter()
                .any(|&v| v != 0)
                {
                    return Err(error("unsupported Mach-O module/external relocation table"));
                }
                dysymtab = Some(raw);
            }
            macho::LC_BUILD_VERSION => {
                if u64::from(command.cmdsize()) != encoder.build_version_command_size(0) {
                    return Err(error("Mach-O build version command size mismatch"));
                }
            }
            macho::LC_LINKER_OPTION => {
                metadata.options.push(metadata::read_options(
                    endian,
                    encoder.address_size(),
                    command.raw_data(),
                )?);
            }
            macho::LC_DATA_IN_CODE => {
                if data_in_code.is_some() {
                    return Err(error("multiple Mach-O data-in-code commands"));
                }
                data_in_code = Some(metadata::read_regions(endian, command.raw_data(), bytes)?);
            }
            _ => {
                return Err(error(format!(
                    "unsupported Mach-O load command {:?}",
                    command.cmd()
                )));
            }
        }
    }
    if command_count != file.macho_header().ncmds(endian)
        || command_size != file.macho_header().sizeofcmds(endian)
    {
        return Err(error("Mach-O load command directory size mismatch"));
    }
    let segment = segment.ok_or_else(|| error("missing Mach-O object segment"))?;
    if segment.segname != [0; 16] || segment.flags != macho::SegmentFlags(0) {
        return Err(error("unsupported named or flagged Mach-O object segment"));
    }
    let mut sections = Vec::new();
    for section in file.sections() {
        let header = SectionHeader::from_raw(endian, section.macho_section());
        let indirect = matches!(
            header.flags.typ(),
            macho::S_SYMBOL_STUBS
                | macho::S_NON_LAZY_SYMBOL_POINTERS
                | macho::S_LAZY_SYMBOL_POINTERS
                | macho::S_LAZY_DYLIB_SYMBOL_POINTERS
                | macho::S_THREAD_LOCAL_VARIABLE_POINTERS
        );
        if header.align > 31
            || header.reserved3 != 0
            || (!indirect && header.reserved1 != 0)
            || (header.flags.typ() != macho::S_SYMBOL_STUBS && header.reserved2 != 0)
        {
            return Err(error(
                "unsupported Mach-O section alignment/reserved fields",
            ));
        }
        let typ = header.flags.typ();
        if matches!(typ, macho::S_DTRACE_DOF | macho::S_INIT_FUNC_OFFSETS) {
            return Err(error("unsupported Mach-O special section directory"));
        }
        header
            .addr
            .checked_add(header.size)
            .ok_or_else(|| error("Mach-O section address overflow"))?;
        let data = section.data().map_err(error)?.to_vec();
        let zero = matches!(
            typ,
            macho::S_ZEROFILL | macho::S_GB_ZEROFILL | macho::S_THREAD_LOCAL_ZEROFILL
        );
        if (!zero && data.len() as u64 != header.size) || (zero && !data.is_empty()) {
            return Err(error("Mach-O section data size mismatch"));
        }
        let relocations = section
            .macho_relocations()
            .map_err(error)?
            .iter()
            .map(|raw| {
                if raw.r_scattered(endian, file.macho_header().cputype(endian)) {
                    Record::Scattered(raw.scattered_info(endian))
                } else {
                    Record::Plain(raw.info(endian))
                }
            })
            .collect();
        sections.push(Section {
            header,
            data,
            relocations,
            indirect: None,
        });
    }
    if sections.len() != segment.nsects as usize {
        return Err(error("Mach-O segment section count mismatch"));
    }
    metadata.regions = metadata::regions(endian, &sections, &data_in_code.unwrap_or_default())?;
    let table = file.macho_symbol_table();
    let entries: Vec<_> = table
        .iter()
        .map(|raw| Nlist::from_raw(endian, raw))
        .collect();
    let mut symbols = Vec::new();
    let mut debug = Vec::new();
    let mut indices = Vec::new();
    for raw in &entries {
        let raw = raw.clone();
        let name = table
            .strings()
            .get(raw.n_strx)
            .map_err(|_| error("invalid Mach-O symbol name offset"))?
            .to_vec();
        if raw.n_type.is_stab() {
            // 保留调试目录次序。原始 nlist 索引只在入口解码，后续链接不再看到 STAB。
            debug.push(Symbol {
                name,
                raw,
                alias: None,
            });
            indices.push(None);
            continue;
        }
        if !matches!(
            raw.n_type.typ(),
            macho::N_SECT | macho::N_ABS | macho::N_UNDF | macho::N_INDR
        ) {
            return Err(error("unsupported Mach-O symbol record"));
        }
        if raw.n_type.typ() == macho::N_SECT {
            let section = raw
                .n_sect
                .checked_sub(1)
                .and_then(|i| sections.get(usize::from(i)))
                .ok_or_else(|| error("invalid Mach-O symbol section"))?;
            if raw.n_value < section.header.addr
                || raw.n_value > section.header.addr + section.header.size
            {
                return Err(error("Mach-O symbol lies outside its section"));
            }
        } else if raw.n_sect != 0 {
            return Err(error("Mach-O non-section symbol has a section ordinal"));
        }
        if raw.n_type.typ() == macho::N_UNDF && !raw.n_type.is_ext() && raw.n_value != 0 {
            return Err(error("Mach-O common symbol must be external"));
        }
        let alias = if raw.n_type.typ() == macho::N_INDR {
            let target = table
                .strings()
                .get(
                    u32::try_from(raw.n_value)
                        .map_err(|_| error("invalid Mach-O alias string offset"))?,
                )
                .map_err(|_| error("invalid Mach-O alias string offset"))?
                .to_vec();
            if target.is_empty() || name.is_empty() {
                return Err(error("empty Mach-O alias target or name"));
            }
            Some(aliases::Alias {
                target,
                resolved: None,
                depth: 0,
                private: raw.n_type.is_pext(),
            })
        } else {
            None
        };
        indices.push(Some(u32::try_from(symbols.len()).map_err(error)?));
        symbols.push(Symbol { name, raw, alias });
    }
    indirect::read(
        endian,
        // 槽宽属于目标地址模型；Mach-O头和命令的容器宽度只用于格式编码。
        u64::from(
            file.architecture()
                .address_size()
                .ok_or_else(|| error("Mach-O indirect section has no target address model"))?
                .bytes(),
        ),
        dysymtab.as_ref(),
        bytes,
        &mut sections,
        entries.len(),
    )?;
    if let Some(table) = dysymtab {
        let total = table
            .nlocalsym
            .checked_add(table.nextdefsym)
            .and_then(|v| v.checked_add(table.nundefsym));
        if table.ilocalsym != 0
            || table.iextdefsym != table.nlocalsym
            || Some(table.iundefsym) != table.nlocalsym.checked_add(table.nextdefsym)
            || total.map(u64::from) != Some(entries.len() as u64)
        {
            return Err(error("invalid Mach-O dynamic symbol directory ranges"));
        }
        for (index, raw) in entries.iter().enumerate() {
            let local = !raw.n_type.is_ext();
            // LLVM将N_INDR列入未定义区间：其目标未在当前文件定义，载荷仍是名字。
            let undefined = matches!(raw.n_type.typ(), macho::N_UNDF | macho::N_INDR);
            if (index < table.nlocalsym as usize) != local
                || (!local && (index >= table.iundefsym as usize) != undefined)
            {
                return Err(error("Mach-O dynamic symbol directory kind mismatch"));
            }
        }
    }
    let stabs = stabs::read(&sections, &symbols, debug)?;
    let index = |raw: u32| -> Result<u32, IrError> {
        indices
            .get(raw as usize)
            .copied()
            .flatten()
            .ok_or_else(|| error("Mach-O reference targets STAB or an absent link symbol"))
    };
    let cpu = file.macho_header().cputype(endian);
    for section in &mut sections {
        for record in &mut section.relocations {
            if let Record::Plain(raw) = record {
                // ARM64 ADDEND 的 symbolnum 是有符号立即数，即使畸形 extern 位也不能当索引。
                let addend = matches!(cpu, macho::CPU_TYPE_ARM64 | macho::CPU_TYPE_ARM64_32)
                    && raw.r_type == macho::ARM64_RELOC_ADDEND;
                if raw.r_extern && !addend {
                    raw.r_symbolnum = index(raw.r_symbolnum)?;
                }
            }
        }
        if let Some(slots) = &mut section.indirect {
            for entry in &mut slots.entries {
                if let Some(raw) = entry.index() {
                    *entry = macho::IndirectSymbol(index(raw)?);
                }
            }
        }
    }
    Ok(Input {
        header: object::write::macho::MachHeader::from_raw(endian, file.macho_header()),
        segment,
        sections,
        symbols,
        stabs,
        metadata,
        is_64,
    })
}

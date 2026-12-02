//! 文件级链接选项与代码内数据范围分别拥有身份，不保留输入目录的旧偏移。
//! LLVM 的 MH_OBJECT 数据范围使用段地址；最终映像中的文件偏移由后续链接器生成。

use forge_ir::IrError;
use object::Endianness;
use object::macho;
use object::write::macho::Encoder;

use super::{Input, Section, atoms, error, output::Layout};

#[derive(Clone, Default)]
pub(super) struct Directory {
    // 每条命令的字符串分组和输入顺序都有意义，不按弱定义或重复字符串去重。
    pub options: Vec<Vec<Vec<u8>>>,
    pub regions: Vec<Region>,
}

#[derive(Clone, Copy)]
pub(super) struct Region {
    pub section: usize,
    pub offset: u32,
    pub length: u16,
    pub kind: macho::DiceKind,
}

pub(super) fn options_size(options: &[Vec<u8>], address_size: u64) -> Result<u32, IrError> {
    let mut size = std::mem::size_of::<macho::LinkerOptionCommand<Endianness>>() as u64;
    for option in options {
        size = size
            .checked_add(option.len() as u64)
            .and_then(|v| v.checked_add(1))
            .ok_or_else(|| error("Mach-O linker option size overflow"))?;
    }
    size = size
        .checked_add(address_size - 1)
        .map(|v| v & !(address_size - 1))
        .ok_or_else(|| error("Mach-O linker option alignment overflow"))?;
    u32::try_from(size).map_err(error)
}

pub(super) fn read_options<E: object::endian::Endian>(
    endian: E,
    address_size: u64,
    bytes: &[u8],
) -> Result<Vec<Vec<u8>>, IrError> {
    let (command, mut strings) = object::pod::from_bytes::<macho::LinkerOptionCommand<E>>(bytes)
        .map_err(|_| error("truncated Mach-O linker option command"))?;
    let count = command.count.get(endian);
    if u64::from(count) > strings.len() as u64 {
        return Err(error("Mach-O linker option string count exceeds command"));
    }
    let mut options = Vec::new();
    for _ in 0..count {
        let end = strings
            .iter()
            .position(|&byte| byte == 0)
            .ok_or_else(|| error("Mach-O linker option is not NUL terminated"))?;
        let option = &strings[..end];
        std::str::from_utf8(option).map_err(|_| error("Mach-O linker option is not UTF-8"))?;
        options.push(option.to_vec());
        strings = &strings[end + 1..];
    }
    if strings.iter().any(|&byte| byte != 0)
        || bytes.len() as u64 != u64::from(options_size(&options, address_size)?)
    {
        return Err(error("Mach-O linker option padding/size mismatch"));
    }
    Ok(options)
}

pub(super) fn read_regions<E: object::endian::Endian>(
    endian: E,
    command: &[u8],
    bytes: &[u8],
) -> Result<Vec<macho::DataInCodeEntry<E>>, IrError> {
    let (command, rest) = object::pod::from_bytes::<macho::LinkeditDataCommand<E>>(command)
        .map_err(|_| error("truncated Mach-O data-in-code command"))?;
    if !rest.is_empty() {
        return Err(error("Mach-O data-in-code command size mismatch"));
    }
    let offset = u64::from(command.dataoff.get(endian));
    let size = u64::from(command.datasize.get(endian));
    let end = offset
        .checked_add(size)
        .ok_or_else(|| error("Mach-O data-in-code table offset overflow"))?;
    let table = bytes
        .get(usize::try_from(offset).map_err(error)?..usize::try_from(end).map_err(error)?)
        .ok_or_else(|| error("Mach-O data-in-code table lies outside input"))?;
    if !table
        .len()
        .is_multiple_of(std::mem::size_of::<macho::DataInCodeEntry<Endianness>>())
    {
        return Err(error("incomplete Mach-O data-in-code entry"));
    }
    object::pod::slice_from_bytes(table, table.len() / 8)
        .map(|(entries, _)| entries.to_vec())
        .map_err(|_| error("invalid Mach-O data-in-code table"))
}

pub(super) fn regions<E: object::endian::Endian>(
    endian: E,
    sections: &[Section],
    entries: &[macho::DataInCodeEntry<E>],
) -> Result<Vec<Region>, IrError> {
    let mut regions = Vec::new();
    for entry in entries {
        let start = u64::from(entry.offset.get(endian));
        let length = entry.length.get(endian);
        let end = start + u64::from(length);
        let mut candidates = sections.iter().enumerate().filter(|(_, section)| {
            let header = &section.header;
            code_section(section)
                && !section.data.is_empty()
                && header.addr <= start
                && start < header.addr + header.size
                && end <= header.addr + header.size
        });
        let (section, data) = candidates
            .next()
            .ok_or_else(|| error("Mach-O data-in-code range lies outside a code section"))?;
        if candidates.next().is_some() {
            return Err(error("ambiguous Mach-O data-in-code range"));
        }
        regions.push(Region {
            section,
            offset: u32::try_from(start - data.header.addr).map_err(error)?,
            length,
            // 范围种类属于消费者；本层只保持载体，不把未知值猜成另一种跳转表。
            kind: entry.kind.get(endian),
        });
    }
    Ok(regions)
}

fn code_section(section: &Section) -> bool {
    let header = &section.header;
    if !matches!(header.flags.typ(), macho::S_REGULAR | macho::S_COALESCED) {
        return false;
    }
    // LLD Sections.cpp 同时约束段类型、用户属性和原生初始化段名字；
    // SOME_INSTRUCTIONS 或给 literal 加指令位都不能把数据段变成代码 atom。
    if header.flags.0 & macho::SECTION_ATTRIBUTES_USR == macho::S_ATTR_PURE_INSTRUCTIONS.0 {
        return true;
    }
    header.segname.starts_with(b"__TEXT\0")
        && (header.sectname.starts_with(b"__StaticInit\0")
            || header.sectname.starts_with(b"__textcoal_nt\0"))
}

pub(super) fn compact(inputs: &mut [Input], atoms: &atoms::Plan) -> Result<(), IrError> {
    for (input, file) in inputs.iter_mut().enumerate() {
        let mut regions = Vec::new();
        for region in &file.metadata.regions {
            // 即使所属弱函数已经淘汰，也先校验整个范围不能跨 atom。
            // 输家的范围直接移除，不转移给名字相同、内容不同的胜者。
            if let Some(offset) = atoms
                .source(
                    input,
                    region.section,
                    region.offset,
                    usize::from(region.length),
                )
                .map_err(|e| error(format!("Mach-O data-in-code range: {e}")))?
            {
                regions.push(Region { offset, ..*region });
            }
        }
        file.metadata.regions = regions;
    }
    Ok(())
}

pub(super) fn write_options(
    encoder: Encoder<Endianness>,
    inputs: &[Input],
    bytes: &mut Vec<u8>,
) -> Result<(), IrError> {
    for file in inputs {
        for options in &file.metadata.options {
            let size = options_size(options, encoder.address_size())?;
            let command = macho::LinkerOptionCommand {
                cmd: object::endian::U32::new(encoder.endian(), macho::LC_LINKER_OPTION),
                cmdsize: object::endian::U32::new(encoder.endian(), size),
                count: object::endian::U32::new(
                    encoder.endian(),
                    u32::try_from(options.len()).map_err(error)?,
                ),
            };
            let end = bytes.len() + size as usize;
            bytes.extend_from_slice(object::pod::bytes_of(&command));
            for option in options {
                bytes.extend_from_slice(option);
                bytes.push(0);
            }
            bytes.resize(end, 0);
        }
    }
    Ok(())
}

pub(super) fn write_regions(
    encoder: Encoder<Endianness>,
    inputs: &[Input],
    layout: &Layout,
    bytes: &mut Vec<u8>,
) -> Result<(), IrError> {
    let mut entries = Vec::new();
    for (input, file) in inputs.iter().enumerate() {
        for region in &file.metadata.regions {
            let start = layout.sections[input][region.section]
                .addr
                .checked_add(u64::from(region.offset))
                .ok_or_else(|| error("Mach-O data-in-code address overflow"))?;
            entries.push((u32::try_from(start).map_err(error)?, *region));
        }
    }
    // ld64／LLD 最终表也是按地址排序；输入表无需预先有序。
    entries.sort_by_key(|(start, _)| *start);
    for (start, region) in entries {
        let entry = macho::DataInCodeEntry {
            offset: object::endian::U32::new(encoder.endian(), start),
            length: object::endian::U16::new(encoder.endian(), region.length),
            kind: object::endian::U16::new(encoder.endian(), region.kind),
        };
        bytes.extend_from_slice(object::pod::bytes_of(&entry));
    }
    Ok(())
}

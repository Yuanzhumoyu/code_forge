//! ELF 原始输出模型：源对象与组成对象共用段、符号、组及重定位身份。
//! 这里只规划目标容器和索引，架构重定位翻译继续由上游 object 编码器负责。

use forge_ir::IrError;
use object::write::{Object as ObjectWriter, SectionId, SymbolId, SymbolSection};
use object::{Endian, Object, SymbolFlags, elf, write::elf as raw};

mod attributes;
mod identity;
pub(crate) use attributes::Attributes;
pub(crate) use identity::{Identities, SectionIdentity, Table};

/// 符号和字符串表由出口重建；组段和重定位段仍拥有可引用的段身份。
pub(crate) fn managed<'data>(section: &impl object::ObjectSection<'data>) -> bool {
    matches!(section.flags(), object::SectionFlags::Elf { sh_type, .. }
        if matches!(sh_type, elf::SHT_NULL | elf::SHT_SYMTAB | elf::SHT_STRTAB | elf::SHT_SYMTAB_SHNDX))
}

/// 处理器私有类型号可能重用；识别公开容器时同时消费ELF声明的机器身份。
pub(crate) fn attribute_section(typ: elf::SectionType, machine: elf::Machine) -> bool {
    typ == elf::SHT_GNU_ATTRIBUTES
        || (typ == elf::SHT_ARM_ATTRIBUTES && matches!(machine, elf::EM_ARM | elf::EM_RISCV))
}

fn error(message: impl std::fmt::Display) -> IrError {
    IrError::Emit(format!("ELF object: {message}"))
}
use std::collections::{HashMap, HashSet};

pub(crate) struct FileInfo {
    pub header: raw::FileHeader,
    pub endian: object::Endianness,
    pub is_64: bool,
}

impl FileInfo {
    pub fn read(input: &object::File<'_>) -> Result<Self, IrError> {
        let header = match input {
            object::File::Elf32(f) => raw::FileHeader::from_raw(f.endian(), f.elf_header()),
            object::File::Elf64(f) => raw::FileHeader::from_raw(f.endian(), f.elf_header()),
            _ => return Err(error("ELF serializer requires ELF input")),
        };
        Ok(Self {
            header,
            endian: input.endianness(),
            is_64: input.is_64(),
        })
    }
}

pub(crate) struct Section {
    pub id: SectionId,
    pub name: Vec<u8>,
    pub header: raw::SectionHeader,
    pub link: Option<SectionIdentity>,
    pub info: Option<SectionIdentity>,
    pub data: Data,
}

impl Section {
    /// 属性集合和段头链接共用表身份；可选表的任何存活引用都要求输出实体。
    fn references(&self, table: Table) -> bool {
        let identity = SectionIdentity::Table(table);
        self.link == Some(identity)
            || self.info == Some(identity)
            || matches!(&self.data, Data::Attributes(data) if data.references(table))
    }
}

pub(crate) enum Data {
    Bytes,
    Attributes(Attributes),
    Relocations {
        is_rela: bool,
        entries: Vec<(raw::Rel, Option<SymbolId>)>,
    },
    Group {
        flags: elf::GroupFlags,
        signature: SymbolId,
        members: Vec<SectionId>,
    },
}

#[derive(Default)]
pub(crate) struct Output {
    pub sections: Vec<Section>,
    symbols: Vec<SymbolId>,
    seen: HashSet<SymbolId>,
}

impl Output {
    pub fn symbol(&mut self, id: SymbolId) {
        if self.seen.insert(id) {
            self.symbols.push(id);
        }
    }

    pub fn write(&self, out: &ObjectWriter<'_>, input: &FileInfo) -> Result<Vec<u8>, IrError> {
        let header = &input.header;
        let encoder = raw::Encoder::new(input.endian, input.is_64, header.e_machine);
        let mut bytes = Vec::new();
        let mut writer = raw::Writer::new(input.endian, input.is_64, &mut bytes);
        writer.reserve_file_header();
        let mut indices = HashMap::new();
        let mut names = Vec::new();
        // 先登记全部段及符号身份；属性的ULEB长度取决于最终编号，不能提前预留旧长度。
        for section in &self.sections {
            indices.insert(section.id.into(), writer.reserve_section_index());
            names.push(writer.add_section_name(&section.name));
        }
        let mut ordered = self.symbols.clone();
        ordered.sort_by_key(|&id| !out.symbol(id).is_local());
        let mut symbol_indices = HashMap::new();
        let mut symbol_names = Vec::new();
        writer.reserve_null_symbol_index();
        let locals = 1 + ordered
            .iter()
            .take_while(|&&id| out.symbol(id).is_local())
            .count();
        for &id in &ordered {
            let symbol = out.symbol(id);
            let section = symbol.section.id().map(|s| indices[&s.into()]);
            symbol_indices.insert(id, writer.reserve_symbol_index(section));
            symbol_names.push((!symbol.name.is_empty()).then(|| writer.add_string(&symbol.name)));
        }
        // 表身份必须在属性编码前确定；扩展表有显式引用时即使编号很小也实际生成。
        let symtab = writer.reserve_symtab_section_index();
        indices.insert(SectionIdentity::Table(Table::Symbols), symtab);
        if self
            .sections
            .iter()
            .any(|section| section.references(Table::ExtendedSymbolSections))
        {
            writer.require_symtab_shndx();
        }
        if writer.symtab_shndx_needed() {
            let index = writer.reserve_symtab_shndx_section_index();
            indices.insert(SectionIdentity::Table(Table::ExtendedSymbolSections), index);
        }
        let strtab = writer.reserve_strtab_section_index();
        indices.insert(SectionIdentity::Table(Table::SymbolNames), strtab);
        let shstrtab = writer.reserve_shstrtab_section_index();
        indices.insert(SectionIdentity::Table(Table::SectionNames), shstrtab);
        let attributes = self
            .sections
            .iter()
            .map(|section| match &section.data {
                Data::Attributes(data) => data.encode(input.endian, &indices, &symbol_indices),
                _ => Ok(Vec::new()),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut offsets = Vec::new();
        for (section, attributes) in self.sections.iter().zip(&attributes) {
            let (size, align) = match &section.data {
                Data::Bytes => (
                    if out.section(section.id).is_bss() {
                        0
                    } else {
                        out.section(section.id).data().len() as u64
                    },
                    section.header.sh_addralign.max(1),
                ),
                Data::Attributes(_) => {
                    (attributes.len() as u64, section.header.sh_addralign.max(1))
                }
                Data::Relocations { entries, is_rela } => (
                    entries.len() as u64 * encoder.rel_size(*is_rela),
                    section.header.sh_addralign.max(encoder.address_size()),
                ),
                Data::Group { members, .. } => (
                    (members.len() as u64 + 1) * 4,
                    section.header.sh_addralign.max(4),
                ),
            };
            if !align.is_power_of_two() {
                return Err(error("invalid ELF section alignment"));
            }
            // raw writer 的 reserve 使用非受检加法；先核验目标容器范围。
            let next = writer
                .reserved_len()
                .checked_add(align - 1)
                .and_then(|n| (n & !(align - 1)).checked_add(size))
                .ok_or_else(|| error("ELF file layout overflow"))?;
            if !input.is_64 && next > u64::from(u32::MAX) {
                return Err(error("ELF32 file layout overflow"));
            }
            offsets.push(writer.reserve(size, align));
        }
        writer.reserve_symtab();
        writer.reserve_symtab_shndx();
        writer.reserve_strtab().map_err(error)?;
        writer.reserve_shstrtab().map_err(error)?;
        writer.reserve_section_headers();
        if !input.is_64 && writer.reserved_len() > u64::from(u32::MAX) {
            return Err(error("ELF32 file layout overflow"));
        }
        writer.write_file_header(header).map_err(error)?;
        for (section, attributes) in self.sections.iter().zip(&attributes) {
            writer.write_align(section.header.sh_addralign.max(match section.data {
                Data::Group { .. } => 4,
                Data::Relocations { .. } => encoder.address_size(),
                _ => 1,
            }));
            match &section.data {
                Data::Bytes => {
                    if !out.section(section.id).is_bss() {
                        writer.write(out.section(section.id).data());
                    }
                }
                Data::Attributes(_) => writer.write(attributes),
                Data::Group { flags, members, .. } => {
                    writer.write(&input.endian.write_u32(flags.0));
                    for id in members {
                        writer.write_comdat_entry(indices[&(*id).into()]);
                    }
                }
                Data::Relocations { is_rela, entries } => {
                    for (entry, symbol) in entries {
                        let mut entry = entry.clone();
                        entry.r_sym = symbol.map_or(0, |s| symbol_indices[&s].0);
                        writer.write_relocation(*is_rela, &entry);
                    }
                }
            }
            // 每段按预留次序一次写出；空 BSS 不占文件字节但仍保留 sh_size。
        }
        writer.write_null_symbol();
        for (&id, name) in ordered.iter().zip(&symbol_names) {
            let symbol = out.symbol(id);
            let SymbolFlags::Elf { st_info, st_other } = out.symbol_flags(symbol) else {
                return Err(error("ELF symbol has no ELF attributes"));
            };
            let st_shndx = match symbol.section {
                // STT_FILE 在统一读取接口中没有普通段归属；ELF 原生身份仍为 ABS。
                SymbolSection::None if symbol.kind == object::SymbolKind::File => elf::SHN_ABS,
                SymbolSection::Absolute => elf::SHN_ABS,
                SymbolSection::Common => elf::SHN_COMMON,
                SymbolSection::Undefined | SymbolSection::Section(_) => elf::SHN_UNDEF,
                _ => return Err(error("unsupported ELF symbol section")),
            };
            writer.write_symbol(&raw::Sym {
                section: symbol.section.id().map(|s| indices[&s.into()].0),
                st_name: writer.string_offset(*name),
                st_info,
                st_other,
                st_shndx,
                st_value: symbol.value,
                st_size: symbol.size,
            });
        }
        writer.write_symtab_shndx();
        writer.write_strtab();
        writer.write_shstrtab();
        writer.write_null_section_header();
        for (((section, &offset), &name), attributes) in self
            .sections
            .iter()
            .zip(&offsets)
            .zip(&names)
            .zip(&attributes)
        {
            let mut header = section.header.clone();
            header.sh_name = writer.section_name_offset(Some(name));
            header.sh_offset = offset;
            header.sh_link = section.link.map_or(0, |s| indices[&s].0);
            header.sh_info = section.info.map_or(0, |s| indices[&s].0);
            match &section.data {
                Data::Bytes => {}
                Data::Attributes(_) => header.sh_size = attributes.len() as u64,
                Data::Group {
                    signature, members, ..
                } => {
                    header.sh_link = symtab.0;
                    header.sh_info = symbol_indices[signature].0;
                    header.sh_size = (members.len() as u64 + 1) * 4;
                }
                Data::Relocations { is_rela, entries } => {
                    header.sh_link = symtab.0;
                    header.sh_size = entries.len() as u64 * encoder.rel_size(*is_rela);
                    header.sh_entsize = encoder.rel_size(*is_rela);
                }
            }
            writer.write_section_header(&header);
        }
        writer.write_symtab_section_header(u32::try_from(locals).map_err(error)?);
        if writer.symtab_shndx_needed() {
            writer.write_symtab_shndx_section_header();
        }
        writer.write_strtab_section_header();
        writer.write_shstrtab_section_header();
        Ok(bytes)
    }
}

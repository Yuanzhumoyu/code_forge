//! ELF 段目录与索引事务：普通段、组段、REL/RELA 段同等保留身份。
//! 使用 object 的原始编码器一次发射，不复制架构重定位表，也不修改成品字节。
//! flags=0 表示保留全部组，GRP_COMDAT 才提供按签名去重的权限。

use std::collections::{HashMap, HashSet};

use forge_ir::IrError;
use object::read::elf::{FileHeader, SectionHeader};
use object::write::{SectionId, SymbolId};
use object::{Object, ObjectSection, SectionIndex, SymbolIndex};
use object::{elf, write::elf as raw};

use super::{error, selection::Group};
pub(super) use crate::elf::managed;
use crate::elf::{Data, Output, Section};

pub(super) fn groups<Elf: FileHeader>(
    file: &object::read::elf::ElfFile<'_, Elf>,
) -> Result<Vec<Group>, IrError> {
    let endian = file.endian();
    let mut result = Vec::new();
    let mut members = HashSet::new();
    for (index, header) in file.elf_section_table().enumerate() {
        let Some((flags, sections)) = header.group(endian, file.data()).map_err(error)? else {
            continue;
        };
        if flags != elf::GroupFlags(0) && flags != elf::GRP_COMDAT {
            return Err(error("unsupported ELF group flags"));
        }
        if header.link(endian) != file.elf_symbol_table().section()
            || header.sh_entsize(endian).into() != 4
            || header.sh_size(endian).into() % 4 != 0
            || sections.is_empty()
        {
            return Err(error("invalid ELF group header"));
        }
        let symbol = SymbolIndex(header.sh_info(endian) as usize);
        file.symbol_by_index(symbol).map_err(error)?;
        let sections = sections
            .iter()
            .map(|s| SectionIndex(s.get(endian) as usize))
            .collect::<Vec<_>>();
        for &member in &sections {
            let section = file.elf_section_table().section(member).map_err(error)?;
            // ELF 组必须先于成员段，组不能嵌套，成员不能在两个组中同时拥有生存期。
            if member.0 <= index.0
                || managed(&file.section_by_index(member).map_err(error)?)
                || section.sh_type(endian) == elf::SHT_GROUP
                || !members.insert(member)
            {
                return Err(error("invalid or repeated ELF group member"));
            }
        }
        result.push(Group {
            section: Some(index),
            symbol,
            sections,
            // None 是保留全部组的语义，不使用 ANY 冒充 nodeduplicate。
            kind: flags
                .contains(elf::GRP_COMDAT)
                .then_some(object::ComdatKind::Any),
            associations: Vec::new(),
            keep: true,
        });
    }
    for (index, header) in file.elf_section_table().enumerate() {
        if header.sh_flags(endian).contains(elf::SHF_GROUP) && !members.contains(&index) {
            return Err(error("ELF grouped section has no valid group"));
        }
    }
    let mut owners: HashMap<_, _> = result
        .iter()
        .enumerate()
        .flat_map(|(owner, group)| group.sections.iter().map(move |&s| (s, owner)))
        .collect();
    // 重定位记录依附被重定位段的生存期。统一从 sh_info 建立这条所有权边，
    // 即使输入 writer 没在组表列出 REL/RELA，也不能留下引用输家段的孤儿表。
    for (index, header) in file.elf_section_table().enumerate() {
        if !matches!(header.sh_type(endian), elf::SHT_REL | elf::SHT_RELA) {
            continue;
        }
        if let Some(&owner) = owners.get(&header.info_link(endian)) {
            if let Some(old) = owners.insert(index, owner) {
                if old != owner {
                    return Err(error(
                        "ELF relocation and target have different group owners",
                    ));
                }
            } else {
                members.insert(index);
                result[owner].sections.push(index);
            }
        }
    }
    Ok(result)
}

impl Output {
    pub(super) fn input<'group, Elf: FileHeader>(
        &mut self,
        file: &object::read::elf::ElfFile<'_, Elf>,
        sections: &HashMap<SectionIndex, SectionId>,
        symbols: &HashMap<SymbolIndex, SymbolId>,
        definitions: &HashSet<SymbolIndex>,
        groups: impl Iterator<Item = &'group Group>,
    ) -> Result<(), IrError> {
        let endian = file.endian();
        let symtab = file.elf_symbol_table().section();
        let groups: HashMap<_, _> = groups.filter_map(|g| g.section.map(|s| (s, g))).collect();
        let first = self.sections.len();
        let identities = crate::elf::Identities::read(file, sections)?;
        let map = |index| {
            sections
                .get(&SectionIndex(index as usize))
                .copied()
                .ok_or_else(|| error("ELF header references omitted section"))
        };
        for (index, source) in file.elf_section_table().enumerate() {
            let Some(&id) = sections.get(&index) else {
                continue;
            };
            let mut header = raw::SectionHeader::from_raw(endian, source);
            let mut link = None;
            let mut info = None;
            let data = match header.sh_type {
                elf::SHT_GROUP => {
                    let (flags, _) = source
                        .group(endian, file.data())
                        .map_err(error)?
                        .ok_or_else(|| error("missing ELF group data"))?;
                    let signature = *symbols
                        .get(&SymbolIndex(header.sh_info as usize))
                        .ok_or_else(|| error("missing ELF group signature"))?;
                    let members = &groups
                        .get(&index)
                        .ok_or_else(|| error("missing ELF group plan"))?
                        .sections;
                    Data::Group {
                        flags,
                        signature,
                        members: members
                            .iter()
                            .map(|s| map(s.0 as u32))
                            .collect::<Result<_, _>>()?,
                    }
                }
                elf::SHT_REL | elf::SHT_RELA => {
                    if source.link(endian) != symtab {
                        return Err(error("ELF relocations use a different symbol table"));
                    }
                    info = Some(identities.single(header.sh_info)?);
                    let is_rela = header.sh_type == elf::SHT_RELA;
                    let encoder = raw::Encoder::new(
                        file.endianness(),
                        file.is_64(),
                        file.elf_header().e_machine(endian),
                    );
                    let entry_size = encoder.rel_size(is_rela);
                    if header.sh_entsize != entry_size || !header.sh_size.is_multiple_of(entry_size)
                    {
                        return Err(error("invalid ELF relocation entry size"));
                    }
                    let entries: Vec<_> = if is_rela {
                        source
                            .rela(endian, file.data())
                            .map_err(error)?
                            .unwrap()
                            .0
                            .iter()
                            .map(|r| {
                                raw::Rel::from_rela(
                                    endian,
                                    r,
                                    file.elf_header().is_mips64el(endian),
                                )
                            })
                            .collect()
                    } else {
                        source
                            .rel(endian, file.data())
                            .map_err(error)?
                            .unwrap()
                            .0
                            .iter()
                            .map(|r| raw::Rel::from_rel(endian, r))
                            .collect()
                    };
                    // 原生 r_type 和显式 addend 原样保留；REL 的隐式值已由原段拥有。
                    // 索引0是 ELF 保留空符号，允许 R_*_NONE 等记录引用它。
                    let entries = entries
                        .into_iter()
                        .map(|r| {
                            let symbol = if r.r_sym == 0 {
                                None
                            } else {
                                Some(
                                    *symbols
                                        .get(&SymbolIndex(r.r_sym as usize))
                                        .ok_or_else(|| error("missing ELF relocation symbol"))?,
                                )
                            };
                            Ok((r, symbol))
                        })
                        .collect::<Result<_, IrError>>()?;
                    Data::Relocations { is_rela, entries }
                }
                typ if crate::elf::attribute_section(typ, file.elf_header().e_machine(endian)) => {
                    // 属性先解析为稳定身份；变长索引及容器长度由最终输出统一产生。
                    if header.sh_link != 0 || header.sh_info != 0 {
                        return Err(error("unsupported ELF attributes header indices"));
                    }
                    Data::Attributes(crate::elf::Attributes::read(
                        file,
                        source.data(endian, file.data()).map_err(error)?,
                        sections,
                        symbols,
                        definitions,
                    )?)
                }
                elf::SHT_PROGBITS
                | elf::SHT_NOBITS
                | elf::SHT_NOTE
                | elf::SHT_INIT_ARRAY
                | elf::SHT_FINI_ARRAY
                | elf::SHT_PREINIT_ARRAY => {
                    // 普通段的链接字段只有显式索引标志才可重映射；其他特殊表
                    // 需要独立语义模型，不能把未知数值当普通段索引猜测。
                    if header.sh_link != 0 {
                        if !header.sh_flags.contains(elf::SHF_LINK_ORDER) {
                            return Err(error("unsupported ELF section link semantics"));
                        }
                        link = Some(identities.single(header.sh_link)?);
                    }
                    if header.sh_flags.contains(elf::SHF_INFO_LINK) {
                        if header.sh_info != 0 {
                            info = Some(identities.single(header.sh_info)?);
                        }
                    } else if header.sh_info != 0 {
                        return Err(error("unsupported ELF section info semantics"));
                    }
                    Data::Bytes
                }
                _ => return Err(error("unsupported ELF section type")),
            };
            // 不沿用输入文件偏移；先保存语义头字段，输出布局阶段只填写新偏移。
            header.sh_offset = 0;
            self.sections.push(Section {
                id,
                name: file
                    .section_by_index(index)
                    .map_err(error)?
                    .name_bytes()
                    .map_err(error)?
                    .to_vec(),
                header,
                link,
                info,
                data,
            });
        }
        // 组目录及成员位一起发射；成员位由统一的生存期目录决定。
        let members: HashSet<_> = self.sections[first..]
            .iter()
            .flat_map(|s| match &s.data {
                Data::Group { members, .. } => members.as_slice(),
                _ => &[],
            })
            .copied()
            .collect();
        for section in &mut self.sections[first..] {
            if members.contains(&section.id) {
                section.header.sh_flags |= elf::SHF_GROUP;
            }
        }
        Ok(())
    }
}

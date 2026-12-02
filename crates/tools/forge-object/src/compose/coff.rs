//! COFF 合成出口：用 object 的原始 writer 一次性写入真实弱别名辅助记录。
//! 通用 Object writer 会自行生成新默认符号，无法表达已有回退边；因此不使用
//! 序列化后的字节修补。段字节和最终符号仍由合成事务唯一持有，此处只维护索引。

use std::collections::{HashMap, HashSet};

use forge_ir::IrError;
use object::write::{Object as Writer, SectionId, SymbolId, SymbolSection};
use object::{
    ComdatKind, Object, ObjectSymbol, RelocationFlags, SymbolFlags, SymbolIndex, SymbolKind,
};
use object::{endian::LittleEndian as LE, pe, write::coff as raw};

use super::error;

#[derive(Default)]
pub(super) struct Output {
    sections: Vec<(SectionId, u64, Vec<u8>)>,
    symbols: Vec<SymbolId>,
    seen: HashSet<SymbolId>,
    aliases: HashMap<SymbolId, (SymbolId, pe::WeakExternSearch)>,
    groups: Vec<(ComdatKind, SymbolId, Vec<SectionId>)>,
    associations: HashMap<SectionId, SectionId>,
    relocations: HashMap<SectionId, Vec<(u64, SymbolId, pe::RelocationType)>>,
}

impl Output {
    pub fn section(&mut self, id: SectionId, size: u64, name: Vec<u8>) {
        self.sections.push((id, size, name));
    }

    pub fn symbol(&mut self, id: SymbolId) {
        if self.seen.insert(id) {
            self.symbols.push(id);
        }
    }

    pub fn group(
        &mut self,
        kind: ComdatKind,
        symbol: SymbolId,
        sections: Vec<SectionId>,
        associations: Vec<(SectionId, SectionId)>,
    ) {
        self.groups.push((kind, symbol, sections));
        self.associations.extend(associations);
    }

    pub fn relocation(
        &mut self,
        section: SectionId,
        offset: u64,
        symbol: SymbolId,
        flags: RelocationFlags,
    ) -> Result<(), IrError> {
        if let RelocationFlags::Coff { typ } = flags {
            self.relocations
                .entry(section)
                .or_default()
                .push((offset, symbol, typ));
        } else if matches!(flags, RelocationFlags::Generic { .. }) {
            return Err(error("input relocation has no native format flags"));
        }
        Ok(())
    }

    pub fn aliases(
        &mut self,
        files: &[object::File<'_>],
        maps: &[HashMap<SymbolIndex, SymbolId>],
        out: &Writer<'_>,
    ) -> Result<(), IrError> {
        for (file, map) in files.iter().zip(maps) {
            for symbol in file.symbols().filter(|s| s.is_weak()) {
                let (fallback, search) = match file {
                    object::File::Coff(f) => read_alias(f, symbol.index())?,
                    object::File::CoffBig(f) => read_alias(f, symbol.index())?,
                    _ => return Err(error("weak alias in non-COFF input")),
                };
                let source = *map
                    .get(&symbol.index())
                    .ok_or_else(|| error("missing weak source"))?;
                let target = *map
                    .get(&fallback)
                    .ok_or_else(|| error("missing weak fallback"))?;
                if symbol_value(file, symbol.index())? != 0 || symbol.section_index().is_some() {
                    return Err(error(
                        "COFF weak external must be an undefined zero-value symbol",
                    ));
                }
                // 即使源已被强定义覆盖，也先验证原辅助索引，避免接受损坏输入。
                if !out.symbol(source).is_undefined() {
                    continue;
                }
                if let Some(old) = self.aliases.insert(source, (target, search))
                    && old != (target, search)
                {
                    return Err(error("conflicting COFF weak aliases"));
                }
            }
        }
        // 系统链接器不应接收到回退环。沿最终身份检查，强定义会终结别名链；
        // 不根据输入索引或名字猜测，因而跨输入链及自引用也会被发现。
        let mut done = HashSet::new();
        for &source in self.aliases.keys() {
            let mut path = HashSet::new();
            let mut current = source;
            while !done.contains(&current) {
                if !path.insert(current) {
                    return Err(error("cyclic COFF weak aliases"));
                }
                let Some(&(target, _)) = self.aliases.get(&current) else {
                    break;
                };
                current = target;
            }
            done.extend(path);
        }
        Ok(())
    }

    pub fn write(&self, out: &Writer<'_>, input: &object::File<'_>) -> Result<Vec<u8>, IrError> {
        let (machine, characteristics) = match input {
            object::File::Coff(f) => (
                f.coff_header().machine.get(LE),
                f.coff_header().characteristics.get(LE),
            ),
            object::File::CoffBig(f) => (f.coff_header().machine.get(LE), pe::FileFlags(0)),
            _ => return Err(error("COFF serializer requires COFF input")),
        };
        let mut bytes = Vec::new();
        let mut writer = raw::Writer::new(&mut bytes);
        let mut sections = HashMap::new();
        let mut names = Vec::new();
        let mut sizes = HashMap::new();
        for (index, (id, size, name)) in self.sections.iter().enumerate() {
            let number = i32::try_from(index + 1).map_err(error)?;
            sections.insert(*id, pe::SymbolSection(number));
            sizes.insert(*id, u32::try_from(*size).map_err(error)?);
            // 所有名字必须在字符串表预留之前加入，借用由事务持有的段名。
            names.push(writer.add_name(name));
        }
        // 普通 COFF 的正段索引只有 15 位；超过时需 BigObj 输出模型，不能截断。
        let count = u16::try_from(self.sections.len()).map_err(error)?;
        if count > 0x7fff {
            return Err(error("COFF composition requires BigObj output"));
        }
        let mut selections = HashMap::new();
        let section_symbols: HashSet<_> = self
            .symbols
            .iter()
            .filter_map(|&id| {
                let symbol = out.symbol(id);
                (symbol.kind == SymbolKind::Section)
                    .then(|| symbol.section.id())
                    .flatten()
            })
            .collect();
        for (kind, symbol, members) in &self.groups {
            let SymbolSection::Section(primary) = out.symbol(*symbol).section else {
                return Err(error("COMDAT leader has no section"));
            };
            let selection = match kind {
                ComdatKind::Any => pe::IMAGE_COMDAT_SELECT_ANY,
                ComdatKind::NoDuplicates => pe::IMAGE_COMDAT_SELECT_NODUPLICATES,
                ComdatKind::SameSize => pe::IMAGE_COMDAT_SELECT_SAME_SIZE,
                ComdatKind::ExactMatch => pe::IMAGE_COMDAT_SELECT_EXACT_MATCH,
                ComdatKind::Largest => pe::IMAGE_COMDAT_SELECT_LARGEST,
                _ => return Err(error("unsupported COMDAT selection")),
            };
            for &id in members {
                if !section_symbols.contains(&id) {
                    return Err(error("missing symbol for COMDAT section"));
                }
                selections.insert(
                    id,
                    if id == primary {
                        (selection, 0)
                    } else {
                        (
                            pe::IMAGE_COMDAT_SELECT_ASSOCIATIVE,
                            sections[self
                                .associations
                                .get(&id)
                                .ok_or_else(|| error("missing COFF associative parent"))?]
                            .0 as u32,
                        )
                    },
                );
            }
        }
        let mut symbols = HashMap::new();
        let mut symbol_names = Vec::new();
        let mut aux_counts = Vec::new();
        // COFF 的组读取按“段辅助符号 → leader → 其他定义”发现根。
        // leader 可能先由早期输入的声明占位，不能照原 SymbolId 顺序写出。
        let leaders: HashSet<_> = self.groups.iter().map(|(_, id, _)| *id).collect();
        let mut ordered = self.symbols.clone();
        ordered.sort_by_key(|&id| {
            if out.symbol(id).kind == SymbolKind::Section {
                0
            } else if leaders.contains(&id) {
                1
            } else {
                2
            }
        });
        for &id in &ordered {
            let symbol = out.symbol(id);
            symbols.insert(id, writer.reserve_symbol_index());
            let aux = if self.aliases.contains_key(&id) {
                writer.reserve_aux_weak_external()
            } else if symbol.kind == SymbolKind::File {
                writer.reserve_aux_file_name(&symbol.name)
            } else if symbol.kind == SymbolKind::Section && symbol.section.id().is_some() {
                writer.reserve_aux_section()
            } else {
                0
            };
            aux_counts.push(aux);
            symbol_names.push(writer.add_name(if symbol.kind == SymbolKind::File {
                b".file"
            } else {
                &symbol.name
            }));
        }
        writer.reserve_file_header();
        writer.reserve_section_headers(count);
        let mut ranges = Vec::new();
        for (id, _, _) in &self.sections {
            let section = out.section(*id);
            let data_size = if section.is_bss() {
                0
            } else {
                section.data().len()
            };
            ranges.push((
                writer.reserve_section(data_size),
                writer.reserve_relocations(self.relocations.get(id).map_or(0, Vec::len)),
            ));
        }
        writer.reserve_symtab_strtab().map_err(error)?;
        if writer.reserved_len() > u64::from(u32::MAX) {
            return Err(error("COFF object exceeds 32-bit file offsets"));
        }
        writer
            .write_file_header(raw::FileHeader {
                machine,
                time_date_stamp: 0,
                characteristics,
            })
            .map_err(error)?;
        for (index, &(id, _, _)) in self.sections.iter().enumerate() {
            let object::SectionFlags::Coff {
                mut characteristics,
            } = out.section(id).flags
            else {
                return Err(error("invalid COFF section flags"));
            };
            if selections.contains_key(&id) {
                characteristics |= pe::IMAGE_SCN_LNK_COMDAT;
            }
            let reloc_count = self.relocations.get(&id).map_or(0, Vec::len);
            if reloc_count > 0xffff {
                characteristics |= pe::IMAGE_SCN_LNK_NRELOC_OVFL;
            }
            writer.write_section_header(raw::SectionHeader {
                name: names[index],
                size_of_raw_data: sizes[&id],
                pointer_to_raw_data: ranges[index].0,
                pointer_to_relocations: ranges[index].1,
                number_of_relocations: u32::try_from(reloc_count).map_err(error)?,
                characteristics,
                ..Default::default()
            });
        }
        for &(id, _, _) in &self.sections {
            let section = out.section(id);
            writer.write_section(if section.is_bss() {
                &[]
            } else {
                section.data()
            });
            if let Some(relocs) = self.relocations.get(&id).filter(|r| !r.is_empty()) {
                writer.write_relocations_count(relocs.len());
                for &(offset, symbol, typ) in relocs {
                    writer.write_relocation(raw::Relocation {
                        virtual_address: u32::try_from(offset).map_err(error)?,
                        symbol: symbols[&symbol],
                        typ,
                    });
                }
            }
        }
        for (index, &id) in ordered.iter().enumerate() {
            let symbol = out.symbol(id);
            let SymbolFlags::Coff {
                typ,
                mut storage_class,
            } = out.symbol_flags(symbol)
            else {
                return Err(error("invalid COFF symbol flags"));
            };
            let alias = self.aliases.get(&id);
            if alias.is_some() {
                storage_class = pe::IMAGE_SYM_CLASS_WEAK_EXTERNAL;
            }
            let section_number = match symbol.section {
                _ if alias.is_some() => pe::IMAGE_SYM_UNDEFINED,
                SymbolSection::Undefined | SymbolSection::Common => pe::IMAGE_SYM_UNDEFINED,
                SymbolSection::Absolute => pe::IMAGE_SYM_ABSOLUTE,
                SymbolSection::None => pe::IMAGE_SYM_DEBUG,
                SymbolSection::Section(s) => sections[&s],
                _ => return Err(error("unsupported COFF symbol section")),
            };
            writer.write_symbol(raw::Symbol {
                name: symbol_names[index],
                value: u32::try_from(if alias.is_some() {
                    0
                } else if symbol.is_common() {
                    symbol.size
                } else {
                    symbol.value
                })
                .map_err(error)?,
                section_number,
                typ,
                storage_class,
                number_of_aux_symbols: aux_counts[index],
            });
            if let Some(&(fallback, search)) = alias {
                writer.write_aux_weak_external(raw::AuxSymbolWeak {
                    weak_default_sym_index: symbols[&fallback],
                    weak_search_type: search,
                });
            } else if symbol.kind == SymbolKind::File {
                writer.write_aux_file_name(&symbol.name, aux_counts[index]);
            } else if symbol.kind == SymbolKind::Section
                && let Some(s) = symbol.section.id()
            {
                let (selection, number) = selections.get(&s).copied().unwrap_or_default();
                let section = out.section(s);
                writer.write_aux_section(raw::AuxSymbolSection {
                    length: sizes[&s],
                    number_of_relocations: u32::try_from(
                        self.relocations.get(&s).map_or(0, Vec::len),
                    )
                    .map_err(error)?,
                    check_sum: if section.is_bss() {
                        0
                    } else {
                        checksum(section.data())
                    },
                    number,
                    selection,
                    ..Default::default()
                });
            }
        }
        writer.write_strtab();
        if writer.reserved_len() != writer.len() {
            return Err(error("COFF output size differs from reservation"));
        }
        Ok(bytes)
    }
}

pub(super) fn symbol_value(file: &object::File<'_>, index: SymbolIndex) -> Result<u64, IrError> {
    use object::read::coff::Symbol;
    let value = match file {
        object::File::Coff(f) => f.coff_symbol_table().symbol(index).map_err(error)?.value(),
        object::File::CoffBig(f) => f.coff_symbol_table().symbol(index).map_err(error)?.value(),
        _ => return Err(error("COFF value in non-COFF input")),
    };
    Ok(u64::from(value))
}

fn read_alias<'data, C: object::read::coff::CoffHeader>(
    file: &object::read::coff::CoffFile<'data, &'data [u8], C>,
    index: SymbolIndex,
) -> Result<(SymbolIndex, pe::WeakExternSearch), IrError> {
    use object::read::coff::Symbol;
    let table = file.coff_symbol_table();
    if table.symbol(index).map_err(error)?.number_of_aux_symbols() != 1 {
        return Err(error("invalid COFF weak auxiliary count"));
    }
    let aux = table.aux_weak_external(index).map_err(error)?;
    let search = aux.weak_search_type.get(LE);
    if !matches!(
        search,
        pe::IMAGE_WEAK_EXTERN_SEARCH_NOLIBRARY
            | pe::IMAGE_WEAK_EXTERN_SEARCH_LIBRARY
            | pe::IMAGE_WEAK_EXTERN_SEARCH_ALIAS
    ) {
        return Err(error("unsupported COFF weak search strategy"));
    }
    Ok((
        SymbolIndex(aux.weak_default_sym_index.get(LE) as usize),
        search,
    ))
}

/// 段辅助记录使用 JamCRC；按字节定义，与目标指针宽度/端序及宿主架构无关。
fn checksum(data: &[u8]) -> u32 {
    let mut hasher = crc32fast::Hasher::new_with_initial(u32::MAX);
    hasher.update(data);
    !hasher.finalize()
}

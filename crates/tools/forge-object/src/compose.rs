//! 组成对象的可重定位合成：保留各段边界，统一符号身份，最后才序列化。
//! 不合并同名段；各格式自行重映射段/符号索引及依赖输入地址的隐式 addend。
//! 输入始终只读，任何验证失败都不返回半成品，也不修改调用者的对象或文件。

use std::collections::HashMap;

use forge_ir::IrError;
use object::write::{Relocation, SectionId, Symbol, SymbolId, SymbolSection};
use object::{BinaryFormat, ObjectKind, SectionIndex, SectionKind, SymbolFlags, SymbolIndex};
use object::{Object, ObjectSection, ObjectSymbol};

mod coff;
mod elf;
mod macho;
mod selection;

fn error(message: impl std::fmt::Display) -> IrError {
    IrError::Emit(format!("object composition: {message}"))
}

/// 将同一目标的组成对象交付为一个可重定位对象。
///
/// 输入次序决定段与符号次序；局部符号按输入隔离，外部引用与唯一定义共享 SymbolId。
/// 先选择 COMDAT 组，再统一存活符号：强定义覆盖 ELF 弱定义，重复强定义报错。
/// COFF 弱外部别名保留回退身份与查找策略，由最终系统链接器解析。
/// Mach-O 使用原始目录保留符号和成对重定位，按输出段地址重算局部引用。
pub fn compose_objects(config: &crate::TargetConfig, inputs: &[&[u8]]) -> Result<Vec<u8>, IrError> {
    let format = config.format();
    if !matches!(
        format,
        BinaryFormat::Coff | BinaryFormat::Elf | BinaryFormat::MachO
    ) {
        return Err(error(format!("unsupported format {format:?}")));
    }
    if inputs.is_empty() {
        return Err(error("no input objects"));
    }
    let files: Vec<_> = inputs
        .iter()
        .map(|data| object::File::parse(*data).map_err(error))
        .collect::<Result<_, _>>()?;
    for file in &files {
        if file.kind() != ObjectKind::Relocatable
            || file.format() != format
            || file.architecture() != config.architecture()
            || file.endianness() != config.endianness()
        {
            return Err(error("input object does not match the requested target"));
        }
        if file.flags() != config.flags() || file.sub_architecture() != config.sub_architecture() {
            return Err(error(
                "input object flags/sub-architecture differ from requested target",
            ));
        }
    }
    if format == BinaryFormat::MachO {
        return macho::compose(config, inputs);
    }
    let selection = selection::Groups::plan(&files)?;
    let mut out = config.object();
    // 输入已经使用对象格式名字修饰（例如 i386 COFF 的下划线）；再次经
    // writer 的默认 mangling 会改变公共身份，必须以原始字节名重新写入。
    out.mangling = object::write::Mangling::None;
    let mut coff = coff::Output::default();
    let mut elf = crate::elf::Output::default();
    let mut section_maps = Vec::new();
    for (input, file) in files.iter().enumerate() {
        let elf_machine = (format == BinaryFormat::Elf)
            .then(|| crate::elf::FileInfo::read(file).map(|info| info.header.e_machine))
            .transpose()?;
        let mut sections = HashMap::new();
        for section in file.sections() {
            // ELF 组/重定位段也可被符号和段头引用，保留它们的索引身份。
            // 原始出口重新编码其记录；这里只创建空的布局占位。
            if (format == BinaryFormat::Elf && elf::managed(&section))
                || (format == BinaryFormat::Coff && section.kind() == SectionKind::Metadata)
                || selection.discarded(input, section.index())
            {
                continue;
            }
            let id = out.add_section(
                section
                    .segment_name_bytes()
                    .map_err(error)?
                    .unwrap_or_default()
                    .to_vec(),
                section.name_bytes().map_err(error)?.to_vec(),
                section.kind(),
            );
            out.section_mut(id).flags = section.flags();
            let align = section.align().max(1);
            if !align.is_power_of_two() {
                return Err(error("section alignment is not a power of two"));
            }
            // 重编码的容器内容由ELF模型唯一拥有；上游目录只提供稳定身份和布局占位。
            let attributes = matches!(section.flags(), object::SectionFlags::Elf { sh_type, .. }
                if elf_machine.is_some_and(|machine| crate::elf::attribute_section(sh_type, machine)));
            if format == BinaryFormat::Elf
                && (section.kind() == SectionKind::Metadata || attributes)
            {
                out.append_section_data(id, &[], align);
            } else if section.kind().is_bss() {
                out.append_section_bss(id, section.size(), align);
            } else {
                let data = section.data().map_err(error)?;
                if data.len() as u64 != section.size() {
                    return Err(error("section size does not match its stored data"));
                }
                out.append_section_data(id, data, align);
            }
            sections.insert(section.index(), id);
            if format == BinaryFormat::Coff {
                coff.section(
                    id,
                    section.size(),
                    section.name_bytes().map_err(error)?.to_vec(),
                );
            }
        }
        section_maps.push(sections);
    }
    let mut globals: HashMap<Vec<u8>, SymbolId> = HashMap::new();
    // 记录最终定义的来源；common可由多个输入共同贡献，强定义替代后清空暂定来源。
    // 属性作用于这些定义，不具有重定位引用的全局重绑定语义。
    let mut definition_owners = HashMap::new();
    let mut symbol_maps = Vec::new();
    for (input, (file, sections)) in files.iter().zip(&section_maps).enumerate() {
        let mut symbols = HashMap::new();
        for symbol in file.symbols() {
            let name = symbol.name_bytes().map_err(error)?.to_vec();
            let shared = !symbol.is_local()
                && !name.is_empty()
                && !matches!(
                    symbol.kind(),
                    object::SymbolKind::File | object::SymbolKind::Section
                );
            let discarded = symbol
                .section_index()
                .is_some_and(|s| selection.discarded(input, s));
            // 丢弃组中的公共定义只贡献声明，由存活定义统一解析。局部符号的名字
            // 不具有跨输入身份，不能猜测其在胜者中的同名/同偏移位置；存活段若
            // 引用它，下面的重定位登记会明确失败，而不会指向错误代码或关联数据。
            if discarded && !shared {
                continue;
            }
            let section = match symbol.section() {
                // object 的统一 COFF 读取视图把 WEAK_EXTERNAL 的零段号报告为
                // Unknown；辅助记录才表达其弱声明身份，不能当作未知定义处理。
                _ if format == BinaryFormat::Coff && symbol.is_weak() => SymbolSection::Undefined,
                object::SymbolSection::Section(_) if discarded => SymbolSection::Undefined,
                object::SymbolSection::Undefined => SymbolSection::Undefined,
                object::SymbolSection::Absolute => SymbolSection::Absolute,
                object::SymbolSection::Common => SymbolSection::Common,
                object::SymbolSection::None => {
                    // ELF 的索引 0 是保留空符号；File 符号则保留源文件标识。
                    if name.is_empty() {
                        continue;
                    }
                    SymbolSection::None
                }
                object::SymbolSection::Section(index) => SymbolSection::Section(
                    *sections
                        .get(&index)
                        .ok_or_else(|| error("symbol references omitted section"))?,
                ),
                _ => return Err(error("unknown symbol section")),
            };
            let value = if let Some(index) = symbol.section_index() {
                let section = file.section_by_index(index).map_err(error)?;
                let value = symbol
                    .address()
                    .checked_sub(section.address())
                    .ok_or_else(|| error("symbol precedes its section"))?;
                if value
                    .checked_add(symbol.size())
                    .is_none_or(|end| end > section.size())
                {
                    return Err(error("symbol exceeds its section"));
                }
                value
            } else if format == BinaryFormat::Elf && symbol.is_common() {
                // read.address 对 common 返回 0，原 st_value 才是目标对齐。
                // 必须读取格式记录，不能以通用地址接口丢掉暂定定义的布局约束。
                match file {
                    object::File::Elf32(f) => elf_common_alignment(f, symbol.index())?,
                    object::File::Elf64(f) => elf_common_alignment(f, symbol.index())?,
                    _ => return Err(error("ELF common in non-ELF input")),
                }
            } else if format == BinaryFormat::Coff {
                // COFF absolute 的 read.address 也可能返回0；Value 属于符号
                // 原始记录，不能把非段定义与“不具备可执行地址”混为一谈。
                coff::symbol_value(file, symbol.index())?
            } else {
                symbol.address()
            };
            let new = Symbol {
                name: name.clone(),
                value: if discarded { 0 } else { value },
                size: if discarded { 0 } else { symbol.size() },
                kind: symbol.kind(),
                scope: symbol.scope(),
                weak: symbol.is_weak(),
                section,
                flags: map_flags(symbol.flags())?,
            };
            let id = if let Some(&id) = globals.get(&name).filter(|_| shared) {
                let old = out.symbol(id);
                let replace = selection::replace_symbol(old, &new)?;
                let elf = if format == BinaryFormat::Elf {
                    Some(merge_elf_attributes(old, &new)?)
                } else {
                    None
                };
                // 定义替代声明；ELF 的强未定义声明也必须覆盖旧 weak 声明，
                // 否则未解析符号会从链接错误变成零地址，且结果取决于输入次序。
                if replace {
                    *out.symbol_mut(id) = new;
                    definition_owners.insert(id, vec![(input, symbol.index())]);
                } else if old.is_common() && new.is_common() {
                    definition_owners
                        .get_mut(&id)
                        .unwrap()
                        .push((input, symbol.index()));
                    // ELF common 的 value 是目标对齐，COFF common 的 size 是字节数；
                    // 分别取最大值，不能把多个暂定定义误判成重复强定义。
                    let merged = out.symbol_mut(id);
                    merged.value = merged.value.max(new.value);
                    merged.size = merged.size.max(new.size);
                    if !new.weak {
                        merged.weak = false;
                        if let SymbolFlags::Elf { st_info, .. } = &mut merged.flags {
                            *st_info = object::elf::SymbolInfo::new(
                                object::elf::STB_GLOBAL,
                                st_info.st_type(),
                            );
                        }
                    }
                }
                if let Some((kind, visibility)) = elf {
                    let merged = out.symbol_mut(id);
                    let SymbolFlags::Elf { st_info, st_other } = &mut merged.flags else {
                        return Err(error("ELF symbol has no ELF attributes"));
                    };
                    *st_info = object::elf::SymbolInfo::new(st_info.st_bind(), kind);
                    *st_other = st_other.with_visibility(visibility);
                    merged.kind = match kind {
                        object::elf::STT_FUNC => object::SymbolKind::Text,
                        object::elf::STT_OBJECT => object::SymbolKind::Data,
                        _ => merged.kind,
                    };
                    if !merged.is_undefined() {
                        merged.scope = if matches!(
                            visibility,
                            object::elf::STV_HIDDEN | object::elf::STV_INTERNAL
                        ) {
                            object::SymbolScope::Linkage
                        } else {
                            object::SymbolScope::Dynamic
                        };
                    }
                }
                id
            } else {
                let id = out.add_symbol(new);
                definition_owners.insert(id, vec![(input, symbol.index())]);
                if shared {
                    globals.insert(name, id);
                }
                id
            };
            if format == BinaryFormat::Coff {
                coff.symbol(id);
            } else {
                elf.symbol(id);
            }
            symbols.insert(symbol.index(), id);
        }
        symbol_maps.push(symbols);
    }
    if format == BinaryFormat::Coff {
        // 辅助记录使用输入符号索引，所有公共身份统一后才转换回退边。
        // 不在这里求出回退地址：后续系统链接器仍可用强定义覆盖弱导入。
        coff.aliases(&files, &symbol_maps, &out)?;
    }
    // 定义完成之后才登记重定位；之前的 UNDEF 已就地升级，引用无需二次修补。
    for (input, ((file, sections), symbols)) in files
        .iter()
        .zip(&section_maps)
        .zip(&symbol_maps)
        .enumerate()
    {
        for group in selection
            .kept(input)
            .filter(|_| format == BinaryFormat::Coff)
        {
            let symbol = *symbols
                .get(&group.symbol)
                .ok_or_else(|| error("missing COMDAT symbol"))?;
            let group_sections: Vec<SectionId> = group
                .sections
                .iter()
                .filter(|&&s| {
                    file.section_by_index(s)
                        .is_ok_and(|s| s.kind() != SectionKind::Metadata)
                })
                .map(|s| {
                    sections
                        .get(s)
                        .copied()
                        .ok_or_else(|| error("missing COMDAT section"))
                })
                .collect::<Result<_, _>>()?;
            let associations = group
                .associations
                .iter()
                .map(|&(child, parent)| {
                    Ok((
                        *sections
                            .get(&child)
                            .ok_or_else(|| error("missing associative child"))?,
                        *sections
                            .get(&parent)
                            .ok_or_else(|| error("missing associative parent"))?,
                    ))
                })
                .collect::<Result<Vec<_>, IrError>>()?;
            coff.group(group.kind.unwrap(), symbol, group_sections, associations);
        }
        for section in file.sections() {
            let Some(&id) = sections.get(&section.index()) else {
                continue;
            };
            for (offset, reloc) in section.relocations() {
                let width = u64::from(reloc.size()).div_ceil(8);
                if offset >= section.size()
                    || offset
                        .checked_add(width)
                        .is_none_or(|end| end > section.size())
                    || reloc.subtractor().is_some()
                {
                    return Err(error("invalid relocation offset or unsupported subtractor"));
                }
                let symbol = match reloc.target() {
                    // ELF 的索引0是保留空符号，统一读取接口将其报告为 Absolute。
                    // 原始出口直接保留0；不能伪造一个声明，也不能查普通身份目录。
                    object::RelocationTarget::Absolute if format == BinaryFormat::Elf => continue,
                    object::RelocationTarget::Symbol(s) => *symbols
                        .get(&s)
                        .ok_or_else(|| error("missing relocation symbol"))?,
                    object::RelocationTarget::Section(s) => out.section_symbol(
                        *sections
                            .get(&s)
                            .ok_or_else(|| error("missing relocation section"))?,
                    ),
                    _ => return Err(error("unsupported relocation target")),
                };
                if format == BinaryFormat::Coff {
                    coff.symbol(symbol);
                    coff.relocation(id, offset, symbol, reloc.flags())?;
                } else {
                    // 原始 REL/RELA 段统一解析并重映射，通用重定位视图仅用于
                    // 边界和存活引用验证，避免再次调整或隐式写入原 addend。
                    elf.symbol(symbol);
                    continue;
                }
                // COFF/ELF REL 的隐式 addend 已在原段字节中。read.addend 仅含格式偏置
                // （如 COFF REL32 的 -4），writer 抵消偏置后应保留原字节；不能另读另加一次。
                out.add_relocation(
                    id,
                    Relocation {
                        offset,
                        symbol,
                        addend: reloc.addend(),
                        flags: reloc.flags(),
                    },
                )
                .map_err(error)?;
            }
        }
    }
    if format == BinaryFormat::Coff {
        coff.write(&out, &files[0])
    } else {
        for (input, ((file, sections), symbols)) in files
            .iter()
            .zip(&section_maps)
            .zip(&symbol_maps)
            .enumerate()
        {
            let definitions = definition_owners
                .values()
                .flatten()
                .filter_map(|&(owner, symbol)| (owner == input).then_some(symbol))
                .collect();
            match file {
                object::File::Elf32(f) => {
                    elf.input(f, sections, symbols, &definitions, selection.kept(input))?
                }
                object::File::Elf64(f) => {
                    elf.input(f, sections, symbols, &definitions, selection.kept(input))?
                }
                _ => return Err(error("non-ELF input in ELF output")),
            }
        }
        elf.write(&out, &crate::elf::FileInfo::read(&files[0])?)
    }
}

fn elf_common_alignment<Elf: object::read::elf::FileHeader>(
    file: &object::read::elf::ElfFile<'_, Elf>,
    index: SymbolIndex,
) -> Result<u64, IrError> {
    use object::read::elf::Sym;
    let align = file
        .elf_symbol_table()
        .symbol(index)
        .map_err(error)?
        .st_value(file.endian())
        .into();
    if align != 0 && !align.is_power_of_two() {
        return Err(error("ELF common alignment is not a power of two"));
    }
    Ok(align)
}

/// ELF 可见性约束来自所有声明与定义，不能因“定义覆盖声明”丢失 hidden。
/// 限制强度为 default < protected < hidden < internal，与编码数值次序不同。
/// 种类 NOTYPE 可补全；两个明确而冲突的种类不能默默选第一个。
fn merge_elf_attributes(
    old: &Symbol,
    new: &Symbol,
) -> Result<(object::elf::SymbolType, object::elf::SymbolVisibility), IrError> {
    use object::elf;
    let (
        SymbolFlags::Elf {
            st_info: a,
            st_other: av,
        },
        SymbolFlags::Elf {
            st_info: b,
            st_other: bv,
        },
    ) = (old.flags, new.flags)
    else {
        return Err(error("ELF symbol has no ELF attributes"));
    };
    let a = a.st_type();
    let b = b.st_type();
    // STT_COMMON 和 STT_OBJECT 都描述数据；前者在 common → 实定义时
    // 可升级为 OBJECT，不能与函数/TLS 等明确而冲突的种类混为一谈。
    let common_object = matches!(
        (a, b),
        (elf::STT_COMMON, elf::STT_OBJECT) | (elf::STT_OBJECT, elf::STT_COMMON)
    );
    if a != elf::STT_NOTYPE && b != elf::STT_NOTYPE && a != b && !common_object {
        return Err(error(format!(
            "conflicting ELF symbol types: {}",
            String::from_utf8_lossy(&old.name)
        )));
    }
    let kind = if common_object {
        elf::STT_OBJECT
    } else if a == elf::STT_NOTYPE {
        b
    } else {
        a
    };
    let rank = |v| match v {
        elf::STV_INTERNAL => 3,
        elf::STV_HIDDEN => 2,
        elf::STV_PROTECTED => 1,
        _ => 0,
    };
    let visibility = if rank(av.visibility()) >= rank(bv.visibility()) {
        av.visibility()
    } else {
        bv.visibility()
    };
    Ok((kind, visibility))
}

fn map_flags(
    flags: SymbolFlags<SectionIndex, SymbolIndex>,
) -> Result<SymbolFlags<SectionId, SymbolId>, IrError> {
    Ok(match flags {
        SymbolFlags::None => SymbolFlags::None,
        SymbolFlags::Elf { st_info, st_other } => SymbolFlags::Elf { st_info, st_other },
        SymbolFlags::Coff { typ, storage_class } => SymbolFlags::Coff { typ, storage_class },
        // object writer 的辅助段记录由 section_symbol/Comdat 重建；CoffSection 是
        // read 视图，不能原样给 write（write 只接受 Coff 主记录）。关联段在组表中重映射。
        SymbolFlags::CoffSection {
            typ, storage_class, ..
        } => SymbolFlags::Coff { typ, storage_class },
        _ => return Err(error("unsupported symbol flags")),
    })
}

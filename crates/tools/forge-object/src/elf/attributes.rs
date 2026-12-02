//! 属性作用域拥有段／定义身份，最终编号及可变长编码只在布局完成后产生。
//! 容器语法由上游 object 解析和发射；厂商参数字节属于厂商，不按宿主或ISA猜测。

use std::collections::{HashMap, HashSet};

use forge_ir::IrError;
use object::read::elf::{AttributesSection, FileHeader};
use object::write::{SectionId, SymbolId, elf as raw};
use object::{Object, ObjectSymbol, SectionIndex, SymbolIndex, elf};

use super::{Identities, SectionIdentity, Table, error};

pub(crate) struct Attributes {
    vendors: Vec<Vendor>,
}

enum Vendor {
    Scoped { name: Vec<u8>, records: Vec<Record> },
    // Arm公开规范不规定私有厂商数据的内部语法；只保留已校验的完整外层子段。
    Private(Vec<u8>),
}

struct Record {
    scope: Scope,
    data: Vec<u8>,
}

enum Scope {
    File,
    Sections(Vec<SectionIdentity>),
    Symbols(Vec<SymbolId>),
}

impl Attributes {
    pub fn read<Elf: FileHeader>(
        file: &object::read::elf::ElfFile<'_, Elf>,
        bytes: &[u8],
        sections: &HashMap<SectionIndex, SectionId>,
        symbols: &HashMap<SymbolIndex, SymbolId>,
        definitions: &HashSet<SymbolIndex>,
    ) -> Result<Self, IrError> {
        let parsed = AttributesSection::<Elf>::new(file.endian(), bytes).map_err(error)?;
        let identities = Identities::read(file, sections)?;
        let mut vendors = Vec::new();
        let mut offset = usize::from(!bytes.is_empty());
        for vendor in parsed.subsections().map_err(error)? {
            let vendor = vendor.map_err(error)?;
            let end = offset
                .checked_add(vendor.length() as usize)
                .ok_or_else(|| error("attributes subsection length overflow"))?;
            // 这些是已公开的属性语法身份，不是后端架构名单；私有厂商不自动套用公开语法。
            if !matches!(vendor.vendor(), b"aeabi" | b"gnu" | b"riscv") {
                vendors.push(Vendor::Private(bytes[offset..end].to_vec()));
                offset = end;
                continue;
            }
            let mut records = Vec::new();
            for record in vendor.subsubsections() {
                let record = record.map_err(error)?;
                let scope = match record.tag() {
                    elf::Tag_File => Scope::File,
                    elf::Tag_Section => {
                        let mut ids = Vec::new();
                        for index in record.indices() {
                            let index = SectionIndex(index.map_err(error)? as usize);
                            let section = file.section_by_index(index).map_err(error)?;
                            if let Some(mapped) = identities.get(index) {
                                // 输入共享表承担两个名字职责；集合属性覆盖两个输出角色。
                                ids.extend_from_slice(mapped);
                            } else if super::managed(&section) {
                                return Err(error("attributes reference unowned ELF metadata"));
                            }
                            // 缺失的普通段只能是已淘汰组的成员；它的属性不能移交同名胜者。
                        }
                        if ids.is_empty() {
                            continue;
                        }
                        Scope::Sections(ids)
                    }
                    elf::Tag_Symbol => {
                        let mut ids = Vec::new();
                        for index in record.indices() {
                            let index = SymbolIndex(index.map_err(error)? as usize);
                            let symbol = file.symbol_by_index(index).map_err(error)?;
                            if index.0 == 0 || symbol.is_undefined() {
                                return Err(error("attributes require a defined ELF symbol"));
                            }
                            if definitions.contains(&index) {
                                ids.push(*symbols.get(&index).ok_or_else(|| {
                                    error("attributes reference omitted ELF symbol")
                                })?);
                            }
                            // 属性属于被选中的定义，不能像重定位引用那样绑定到替代定义。
                        }
                        if ids.is_empty() {
                            continue;
                        }
                        Scope::Symbols(ids)
                    }
                    _ => return Err(error("unsupported ELF attribute scope")),
                };
                records.push(Record {
                    scope,
                    data: record.attributes_data().to_vec(),
                });
            }
            if !records.is_empty() {
                vendors.push(Vendor::Scoped {
                    name: vendor.vendor().to_vec(),
                    records,
                });
            }
            offset = end;
        }
        Ok(Self { vendors })
    }

    pub fn encode(
        &self,
        endian: object::Endianness,
        sections: &HashMap<SectionIdentity, raw::SectionIndex>,
        symbols: &HashMap<SymbolId, raw::SymbolIndex>,
    ) -> Result<Vec<u8>, IrError> {
        let mut bytes = vec![b'A'];
        for vendor in &self.vendors {
            match vendor {
                Vendor::Private(data) => {
                    check_length(bytes.len() as u64 + data.len() as u64)?;
                    bytes.extend_from_slice(data);
                }
                Vendor::Scoped { name, records } => {
                    let mut writer = raw::AttributesWriter::new(endian);
                    let mut length = 4 + name.len() as u64 + 1;
                    check_length(bytes.len() as u64 + length)?;
                    writer.start_subsection(name);
                    for record in records {
                        let (tag, indices) = match &record.scope {
                            Scope::File => (elf::Tag_File, None),
                            Scope::Sections(ids) => (
                                elf::Tag_Section,
                                Some(ids.iter().map(|id| sections[id].0).collect::<Vec<_>>()),
                            ),
                            Scope::Symbols(ids) => (
                                elf::Tag_Symbol,
                                Some(ids.iter().map(|id| symbols[id].0).collect::<Vec<_>>()),
                            ),
                        };
                        // 上游长度载体为u32；先按最终ULEB长度核对，再调用其编码器。
                        let index_bytes = indices.as_ref().map_or(0, |indices| {
                            1 + indices
                                .iter()
                                .map(|index| u64::from(index.ilog2() / 7 + 1))
                                .sum::<u64>()
                        });
                        length = length
                            .checked_add(5 + index_bytes + record.data.len() as u64)
                            .ok_or_else(|| error("ELF attributes length overflow"))?;
                        check_length(bytes.len() as u64 + length)?;
                        writer.start_subsubsection(tag);
                        if let Some(indices) = indices {
                            for index in indices {
                                writer.write_subsubsection_index(index);
                            }
                            writer.write_subsubsection_index(0);
                        }
                        writer.write_subsubsection_attributes(&record.data);
                        writer.end_subsubsection();
                    }
                    writer.end_subsection();
                    bytes.extend_from_slice(&writer.data()[1..]);
                }
            }
        }
        Ok(bytes)
    }

    /// 私有厂商字节不解释索引；只有公开段作用域能够要求重建可选表。
    pub fn references(&self, table: Table) -> bool {
        self.vendors.iter().any(|vendor| match vendor {
            Vendor::Private(_) => false,
            Vendor::Scoped { records, .. } => records.iter().any(|record| {
                matches!(&record.scope, Scope::Sections(ids) if ids.contains(&SectionIdentity::Table(table)))
            }),
        })
    }
}

fn check_length(length: u64) -> Result<(), IrError> {
    if length >= u64::from(u32::MAX) {
        return Err(error("ELF attributes exceed their format length carrier"));
    }
    Ok(())
}

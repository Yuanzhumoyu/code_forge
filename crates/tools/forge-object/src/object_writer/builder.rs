//! 对象内容与身份目录唯一登记：上游 Object 拥有段字节和符号属性，目录只拥有索引。
//! ELF 的组/重定位段交给共用原始模型；其他格式继续使用上游原生发射路径。
//! 不暴露 DerefMut，避免新段或新符号绕过目录登记而在最终输出时静默遗漏。

use std::collections::{HashMap, HashSet};
use std::ops::Deref;

use forge_ir::IrError;
use object::write::{
    Comdat, Object, Relocation, Section, SectionId, StandardSection, Symbol, SymbolId,
};
use object::{
    BinaryFormat, Object as _, ObjectSection, RelocationFlags, SectionFlags, elf, write::elf as raw,
};

pub(super) struct Builder<'a> {
    inner: Object<'a>,
    sections: Vec<SectionId>,
    kinds: HashMap<SectionId, object::SectionKind>,
    symbols: Vec<SymbolId>,
    seen: HashSet<SymbolId>,
    groups: Vec<(SectionId, Comdat)>,
    relocations: HashMap<SectionId, Vec<(raw::Rel, Option<SymbolId>)>>,
    relocation_sections: HashMap<SectionId, SectionId>,
    codec: Option<Codec>,
}

/// 对每种格式契约只询问一次上游；缓存不包含源字节、符号值或宿主地址。
/// 原生ELF的addend只有REL字段内／RELA记录内两种存储位置，由编码器实际输出决定。
struct Codec {
    target: crate::TargetConfig,
    file: crate::elf::FileInfo,
    translated: HashMap<RelocationFlags, (elf::RelocationType, bool)>,
    is_rela: bool,
}

fn error(message: impl std::fmt::Display) -> IrError {
    IrError::Emit(format!("source object builder: {message}"))
}

impl Codec {
    fn new(target: &crate::TargetConfig) -> Result<Self, IrError> {
        // 只编码目标身份的空对象，不生成后再修补实际产物，也不复制EM_*/ISA映射表。
        let identity = target.to_object()?;
        let file = crate::elf::FileInfo::read(
            &object::File::parse(identity.as_slice()).map_err(|e| IrError::Emit(e.to_string()))?,
        )?;
        let mut codec = Self {
            target: target.clone(),
            file,
            translated: HashMap::new(),
            is_rela: false,
        };
        codec.is_rela = codec
            .translate(RelocationFlags::Elf {
                r_type: elf::RelocationType(0),
            })
            .map_err(|e| IrError::Emit(e.to_string()))?
            .1;
        Ok(codec)
    }

    fn translate(
        &mut self,
        flags: RelocationFlags,
    ) -> Result<(elf::RelocationType, bool), IrError> {
        if let Some(&entry) = self.translated.get(&flags) {
            return Ok(entry);
        }
        let mut probe = self.target.object();
        let section = probe.add_section(
            vec![],
            b".relocation.contract".to_vec(),
            object::SectionKind::Data,
        );
        // 零addend不会写字段；容器仅用于取得上游的格式翻译结果，不依赖字段宽度。
        probe.append_section_data(section, &[], 1);
        let symbol = probe.add_symbol(Symbol {
            name: b"contract".to_vec(),
            value: 0,
            size: 0,
            kind: object::SymbolKind::Unknown,
            scope: object::SymbolScope::Dynamic,
            weak: false,
            section: object::write::SymbolSection::Undefined,
            flags: object::SymbolFlags::None,
        });
        probe
            .add_relocation(
                section,
                Relocation {
                    offset: 0,
                    symbol,
                    addend: 0,
                    flags,
                },
            )
            .map_err(error)?;
        let bytes = probe.write().map_err(error)?;
        let file = object::File::parse(bytes.as_slice()).map_err(error)?;
        let data = file
            .section_by_name(".relocation.contract")
            .ok_or_else(|| error("missing relocation contract section"))?;
        let (_, relocation) = data
            .relocations()
            .next()
            .ok_or_else(|| error("missing relocation contract"))?;
        let RelocationFlags::Elf { r_type } = relocation.flags() else {
            return Err(error("non-ELF relocation contract"));
        };
        let is_rela = file.sections().any(|s| {
            matches!(
                s.flags(),
                SectionFlags::Elf {
                    sh_type: elf::SHT_RELA,
                    ..
                }
            )
        });
        let entry = (r_type, is_rela);
        self.translated.insert(flags, entry);
        Ok(entry)
    }
}

impl<'a> Builder<'a> {
    pub fn new(target: &crate::TargetConfig) -> Result<Self, IrError> {
        Ok(Self {
            inner: target.object(),
            sections: vec![],
            kinds: HashMap::new(),
            symbols: vec![],
            seen: HashSet::new(),
            groups: vec![],
            relocations: HashMap::new(),
            relocation_sections: HashMap::new(),
            codec: (target.format() == BinaryFormat::Elf)
                .then(|| Codec::new(target))
                .transpose()?,
        })
    }

    fn symbol_id(&mut self, id: SymbolId) -> SymbolId {
        if self.seen.insert(id) {
            self.symbols.push(id);
        }
        id
    }

    pub fn add_symbol(&mut self, symbol: Symbol) -> SymbolId {
        let id = self.inner.add_symbol(symbol);
        self.symbol_id(id)
    }

    pub fn section_symbol(&mut self, section: SectionId) -> SymbolId {
        let id = self.inner.section_symbol(section);
        self.symbol_id(id)
    }

    pub fn add_section(
        &mut self,
        segment: Vec<u8>,
        name: Vec<u8>,
        kind: object::SectionKind,
    ) -> SectionId {
        let id = self.inner.add_section(segment, name, kind);
        self.sections.push(id);
        self.kinds.insert(id, kind);
        id
    }

    pub fn section_id(&mut self, section: StandardSection) -> SectionId {
        let id = self.inner.section_id(section);
        if !self.kinds.contains_key(&id) {
            self.sections.push(id);
            self.kinds.insert(id, section.kind());
        }
        id
    }

    pub fn section_mut(&mut self, section: SectionId) -> &mut Section<'a> {
        self.inner.section_mut(section)
    }
    pub fn symbol_mut(&mut self, symbol: SymbolId) -> &mut Symbol {
        self.inner.symbol_mut(symbol)
    }
    pub fn append_section_data(&mut self, section: SectionId, data: &[u8], align: u64) -> u64 {
        self.inner.append_section_data(section, data, align)
    }
    pub fn add_symbol_data(
        &mut self,
        symbol: SymbolId,
        section: SectionId,
        data: &[u8],
        align: u64,
    ) -> u64 {
        self.inner.add_symbol_data(symbol, section, data, align)
    }
    pub fn add_symbol_bss(
        &mut self,
        symbol: SymbolId,
        section: SectionId,
        size: u64,
        align: u64,
    ) -> u64 {
        self.inner.add_symbol_bss(symbol, section, size, align)
    }

    pub fn add_comdat(&mut self, group: Comdat) {
        if self.codec.is_some() {
            let id = self.add_section(vec![], b".group".to_vec(), object::SectionKind::Metadata);
            self.groups.push((id, group));
        } else {
            self.inner.add_comdat(group);
        }
    }

    pub fn add_relocation(
        &mut self,
        section: SectionId,
        relocation: Relocation,
    ) -> Result<(), IrError> {
        self.add_relocation_with_subtractor(section, relocation, None)
    }

    pub fn add_relocation_with_subtractor(
        &mut self,
        section: SectionId,
        relocation: Relocation,
        subtractor: Option<SymbolId>,
    ) -> Result<(), IrError> {
        let normalized = if let Some(codec) = &mut self.codec {
            if subtractor.is_some() {
                return Err(error("ELF does not support subtractor records"));
            }
            let (r_type, is_rela) = codec.translate(relocation.flags)?;
            Some((
                raw::Rel {
                    r_offset: relocation.offset,
                    r_sym: 0,
                    r_type,
                    r_addend: if is_rela { relocation.addend } else { 0 },
                },
                Some(relocation.symbol),
            ))
        } else {
            None
        };
        // 上游负责完整能力验证和REL隐式字段写入。只有它成功后才登记原始输出记录，
        // 因而字节与目录不能在失败时分裂为两个版本。
        self.inner
            .add_relocation_with_subtractor(section, relocation, subtractor)
            .map_err(error)?;
        if let Some(record) = normalized {
            if !self.relocation_sections.contains_key(&section) {
                let codec = self.codec.as_ref().unwrap();
                let name = format!(
                    "{}{}",
                    if codec.is_rela { ".rela" } else { ".rel" },
                    self.inner.section(section).name().unwrap_or_default()
                );
                let id = self.add_section(vec![], name.into_bytes(), object::SectionKind::Metadata);
                self.relocation_sections.insert(section, id);
            }
            self.relocations.entry(section).or_default().push(record);
        }
        Ok(())
    }

    pub fn write_stream(
        &self,
        mut writer: impl std::io::Write,
        storage: &[(SectionId, crate::storage::Layout)],
    ) -> Result<(), IrError> {
        let Some(codec) = &self.codec else {
            return self
                .inner
                .write_stream(writer)
                .map_err(|e| IrError::Emit(e.to_string()));
        };
        let mut output = crate::elf::Output::default();
        let storage: HashMap<_, _> = storage.iter().copied().collect();
        for &id in &self.symbols {
            output.symbol(id);
        }
        let groups: HashMap<_, _> = self.groups.iter().map(|(id, g)| (*id, g)).collect();
        // 组头必须位于所有成员之前；输出顺序只改变文件索引，不改变稳定SectionId。
        let ordered: Vec<_> = self
            .groups
            .iter()
            .map(|(id, _)| *id)
            .chain(
                self.sections
                    .iter()
                    .copied()
                    .filter(|id| !groups.contains_key(id)),
            )
            .collect();
        let mut owners = HashMap::new();
        for (id, group) in &self.groups {
            for &member in &group.sections {
                if owners.insert(member, *id).is_some() {
                    return Err(IrError::Emit(
                        "section belongs to multiple source groups".into(),
                    ));
                }
                if let Some(&relocation) = self.relocation_sections.get(&member) {
                    owners.insert(relocation, *id);
                }
            }
        }
        let relocation_sources: HashMap<_, _> = self
            .relocation_sections
            .iter()
            .map(|(&target, &id)| (id, target))
            .collect();
        let encoder = raw::Encoder::new(
            codec.file.endian,
            codec.file.is_64,
            codec.file.header.e_machine,
        );
        for id in ordered {
            let section = self.inner.section(id);
            let (mut header, data, info) = if let Some(group) = groups.get(&id) {
                let flags = match group.kind {
                    object::ComdatKind::Any => elf::GRP_COMDAT,
                    object::ComdatKind::NoDuplicates => elf::GroupFlags(0),
                    _ => return Err(IrError::Emit("unsupported source ELF group rule".into())),
                };
                let members = group
                    .sections
                    .iter()
                    .copied()
                    .flat_map(|s| {
                        std::iter::once(s).chain(self.relocation_sections.get(&s).copied())
                    })
                    .collect();
                (
                    encoder.comdat_section_header(),
                    crate::elf::Data::Group {
                        flags,
                        signature: group.symbol,
                        members,
                    },
                    None,
                )
            } else if let Some(&target) = relocation_sources.get(&id) {
                (
                    encoder.relocation_section_header(codec.is_rela),
                    crate::elf::Data::Relocations {
                        is_rela: codec.is_rela,
                        entries: self.relocations[&target].clone(),
                    },
                    Some(target.into()),
                )
            } else {
                let SectionFlags::Elf { sh_type, sh_flags } = self.inner.section_flags(section)
                else {
                    return Err(IrError::Emit("source section has no ELF flags".into()));
                };
                // 大小和对齐使用既有的受检存储跨度，不从符号最大末端或宿主指针宽度猜测。
                // 空标准段允许没有负载；普通段还核对字节长度，发现遗漏登记立即报错。
                let layout = storage.get(&id).copied().unwrap_or_default();
                if !section.is_bss() && section.data().len() as u64 != layout.size {
                    return Err(IrError::Emit(
                        "source ELF section storage directory mismatch".into(),
                    ));
                }
                (
                    raw::SectionHeader {
                        sh_type,
                        sh_flags,
                        sh_size: layout.size,
                        sh_addralign: layout.alignment,
                        sh_entsize: u64::from(matches!(
                            self.kinds[&id],
                            object::SectionKind::ReadOnlyString | object::SectionKind::OtherString
                        )),
                        ..Default::default()
                    },
                    crate::elf::Data::Bytes,
                    None,
                )
            };
            if owners.contains_key(&id) {
                header.sh_flags |= elf::SHF_GROUP;
            }
            output.sections.push(crate::elf::Section {
                id,
                name: section.name().unwrap_or_default().as_bytes().to_vec(),
                header,
                link: None,
                info,
                data,
            });
        }
        let bytes = output.write(&self.inner, &codec.file)?;
        writer
            .write_all(&bytes)
            .map_err(|e| IrError::Emit(e.to_string()))
    }
}

impl<'a> Deref for Builder<'a> {
    type Target = Object<'a>;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

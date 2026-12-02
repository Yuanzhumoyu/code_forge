//! 展开信息由函数拥有，不因记录引用胜者而把输家的展开描述重新移植给胜者。
//! 参考 LLVM21.1.0 LLD 的 registerCompactUnwind、registerEhFrames 与 EhRelocator。
use super::{Input, Record, Symbol, atoms, error};
use forge_ir::IrError;
use object::write::macho::Nlist;
use object::{Endianness, macho};
use std::collections::BTreeMap;

mod cfi;
mod eh;
mod lsda;
mod reader;
mod references;
mod reloc;
use reader::{Encoding, Reader};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Target {
    pub section: usize,
    pub offset: u64,
}

pub(super) enum Kind {
    Compact {
        owner: Target,
        length: u64,
    },
    Cie,
    Fde {
        owner: Target,
        length: u64,
        cie: u64,
    },
    Terminator,
}

pub(super) struct Frame {
    pub start: u64,
    pub end: u64,
    pub kind: Kind,
    lsda: Option<Pointer>,
}

#[derive(Clone, Copy)]
struct Pointer {
    offset: usize,
    encoding: Encoding,
}

pub(super) struct Directory {
    sections: Vec<Vec<Option<Vec<Frame>>>>,
    functions: Vec<Vec<BTreeMap<u64, u64>>>,
}

pub(super) fn named(section: &super::Section, segment: &[u8], name: &[u8]) -> bool {
    let trim = |bytes: &[u8; 16]| bytes.iter().position(|&b| b == 0).unwrap_or(16);
    &section.header.segname[..trim(&section.header.segname)] == segment
        && &section.header.sectname[..trim(&section.header.sectname)] == name
}

fn in_text(section: &super::Section) -> bool {
    let end = section
        .header
        .segname
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(16);
    &section.header.segname[..end] == b"__TEXT"
}

impl Directory {
    pub fn prepare(config: &crate::TargetConfig, inputs: &mut [Input]) -> Result<Self, IrError> {
        let address_size = usize::from(config.architecture().address_size().unwrap().bytes());
        let mut sections = Vec::new();
        let mut functions = Vec::new();
        for file in inputs {
            let mut directory = Vec::new();
            for section in 0..file.sections.len() {
                let records = if named(&file.sections[section], b"__LD", b"__compact_unwind") {
                    Some(compact(file, section, address_size, config.endianness())?)
                } else if named(&file.sections[section], b"__TEXT", b"__eh_frame") {
                    Some(eh::prepare(
                        file,
                        section,
                        address_size,
                        config.endianness(),
                    )?)
                } else {
                    None
                };
                directory.push(records);
            }
            let mut ranges = vec![BTreeMap::new(); file.sections.len()];
            for frame in directory.iter().flatten().flatten() {
                let (owner, length) = match frame.kind {
                    Kind::Compact { owner, length } | Kind::Fde { owner, length, .. } => {
                        (owner, length)
                    }
                    _ => continue,
                };
                let end = owner
                    .offset
                    .checked_add(length)
                    .ok_or_else(|| error("unwind function range overflow"))?;
                ranges[owner.section]
                    .entry(owner.offset)
                    .and_modify(|old: &mut u64| *old = (*old).max(end))
                    .or_insert(end);
            }
            // 先合并范围再按树查找内部标签，避免每个符号重新扫描所有展开记录。
            for range in &mut ranges {
                let mut union: Vec<(u64, u64)> = Vec::new();
                for (&start, &end) in range.iter() {
                    if let Some(last) = union.last_mut().filter(|last| last.1 > start) {
                        last.1 = last.1.max(end);
                    } else {
                        union.push((start, end));
                    }
                }
                *range = union.into_iter().collect();
            }
            functions.push(ranges);
            sections.push(directory);
        }
        Ok(Self {
            sections,
            functions,
        })
    }

    pub fn frames(&self, input: usize, section: usize) -> Option<&[Frame]> {
        self.sections[input][section].as_deref()
    }

    /// FDE/compact 描述的函数范围是完整选择单元，内部局部标签不应拆开函数。
    pub fn function_interior(&self, input: usize, section: usize, offset: u64) -> bool {
        self.functions[input][section]
            .range(..offset)
            .next_back()
            .is_some_and(|(_, &end)| offset < end)
    }

    pub fn select(
        &self,
        config: &crate::TargetConfig,
        inputs: &mut [Input],
        plan: &mut atoms::Plan,
    ) -> Result<(), IrError> {
        for (input, sections) in self.sections.iter().enumerate() {
            for (section, frames) in sections.iter().enumerate() {
                let Some(frames) = frames else { continue };
                let mut used_cies = BTreeMap::new();
                for frame in frames {
                    let owner = match frame.kind {
                        Kind::Compact { owner, .. } | Kind::Fde { owner, .. } => owner,
                        _ => continue,
                    };
                    let live = plan.original_live(input, owner.section, owner.offset)?;
                    if let Kind::Fde { cie, .. } = frame.kind {
                        used_cies
                            .entry(cie)
                            .and_modify(|used| *used |= live)
                            .or_insert(live);
                    }
                    if !live {
                        plan.discard(input, section, frame.start)?;
                    }
                }
                for frame in frames {
                    if matches!(frame.kind, Kind::Cie)
                        && used_cies.get(&frame.start) == Some(&false)
                    {
                        plan.discard(input, section, frame.start)?;
                    }
                }
            }
        }
        lsda::prepare(config, inputs, self, plan)
    }
}

fn compact(
    file: &mut Input,
    section: usize,
    address_size: usize,
    endian: Endianness,
) -> Result<Vec<Frame>, IrError> {
    let original = file.clone();
    let data = &original.sections[section].data;
    let size = 3 * address_size + 8;
    if !data.len().is_multiple_of(size) {
        return Err(error("truncated Mach-O compact unwind record"));
    }
    let encoding = Encoding {
        width: address_size,
        signed: false,
        pcrel: false,
    };
    let mut records = Vec::new();
    for start in (0..data.len()).step_by(size) {
        let owner = reloc::target(&original, section, start, encoding, endian)?.0;
        if !in_text(&original.sections[owner.section]) {
            return Err(error("compact unwind function must belong to __TEXT"));
        }
        let mut reader = Reader {
            data,
            offset: start + address_size,
            end: start + size,
            endian,
            address_size,
        };
        let length = reader.integer(4)?;
        if owner
            .offset
            .checked_add(length)
            .is_none_or(|end| end > original.sections[owner.section].header.size)
        {
            return Err(error("compact unwind function range outside __TEXT"));
        }
        // ld -r 可以将局部地址解析进字段；所有地址载体都需要进入统一布局目录。
        reloc::pointer(
            file,
            section,
            (start as u64, start),
            owner,
            encoding,
            false,
            endian,
        )?;
        let mut lsda = None;
        for offset in [start + address_size + 8, start + 2 * address_size + 8] {
            let mut reader = Reader {
                data,
                offset,
                end: start + size,
                endian,
                address_size,
            };
            let present =
                encoding.value(&mut reader)? != 0 || reloc::has_pointer(&original, section, offset);
            if present && offset == start + 2 * address_size + 8 {
                lsda = Some(Pointer { offset, encoding });
            }
            if !reloc::has_pointer(&original, section, offset) {
                let mut reader = Reader {
                    data,
                    offset,
                    end: start + size,
                    endian,
                    address_size,
                };
                if encoding.value(&mut reader)? != 0 {
                    let target = reloc::target(&original, section, offset, encoding, endian)?.0;
                    reloc::pointer(
                        file,
                        section,
                        (start as u64, offset),
                        target,
                        encoding,
                        false,
                        endian,
                    )?;
                }
            }
        }
        records.push(Frame {
            start: start as u64,
            end: (start + size) as u64,
            kind: Kind::Compact { owner, length },
            lsda,
        });
    }
    Ok(records)
}

fn symbol(file: &mut Input, section: usize, offset: u64) -> Result<u32, IrError> {
    let ordinal = u8::try_from(section + 1).map_err(error)?;
    let address = file.sections[section]
        .header
        .addr
        .checked_add(offset)
        .ok_or_else(|| error("unwind symbol address overflow"))?;
    if let Some((index, _)) = file
        .symbols
        .iter()
        .enumerate()
        .filter(|(_, symbol)| {
            symbol.raw.n_type.typ() == macho::N_SECT
                && symbol.raw.n_sect == ordinal
                && symbol.raw.n_value == address
        })
        .min_by_key(|(_, symbol)| {
            (
                !symbol.raw.n_type.is_ext(),
                symbol.raw.n_desc.contains(macho::N_ALT_ENTRY),
            )
        })
    {
        return u32::try_from(index).map_err(error);
    }
    let index = u32::try_from(file.symbols.len()).map_err(error)?;
    file.symbols.push(Symbol {
        alias: None,
        name: format!(".forge_unwind_{section}_{offset}").into_bytes(),
        raw: Nlist {
            n_strx: 0,
            n_type: macho::N_SECT.into(),
            n_sect: ordinal,
            // 地址锚点没有新的代码选择身份，不能把函数内部拆成新的 subsection。
            n_desc: if named(&file.sections[section], b"__TEXT", b"__eh_frame") {
                macho::SymbolDesc(0)
            } else {
                macho::N_ALT_ENTRY
            },
            n_value: address,
        },
    });
    Ok(index)
}

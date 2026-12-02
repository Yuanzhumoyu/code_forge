//! 在复制段之前确定组归属；符号选择与段选择分开，避免后到的大组留下旧关联段。
//!
//! 规则参考 LLVM 21.1.0 的 lld/ELF/InputFiles.cpp、Symbols.cpp 和
//! lld/COFF/InputFiles.cpp。只处理可重定位输入，不承担归档提取或动态链接查找。

use std::collections::{HashMap, HashSet};

use forge_ir::IrError;
use object::write::Symbol;
use object::{BinaryFormat, ComdatKind, Object, ObjectComdat, ObjectSection, ObjectSymbol};
use object::{SectionIndex, SymbolFlags, SymbolIndex};

use super::error;

pub(super) struct Group {
    pub section: Option<SectionIndex>,
    pub symbol: SymbolIndex,
    pub sections: Vec<SectionIndex>,
    /// None 对应 ELF flags=0；这类组保留全部实例，不参与签名去重。
    pub kind: Option<ComdatKind>,
    pub associations: Vec<(SectionIndex, SectionIndex)>,
    pub(super) keep: bool,
}

pub(super) struct Groups {
    inputs: Vec<Vec<Group>>,
    discarded: Vec<HashSet<SectionIndex>>,
}

impl Groups {
    pub fn plan(files: &[object::File<'_>]) -> Result<Self, IrError> {
        let mut inputs: Vec<Vec<Group>> = Vec::with_capacity(files.len());
        let mut winners: HashMap<Vec<u8>, (usize, usize)> = HashMap::new();
        for (input, file) in files.iter().enumerate() {
            inputs.push(Vec::new());
            let mut members = HashSet::new();
            let associations: Vec<_> = file
                .symbols()
                .filter_map(|s| {
                    if let SymbolFlags::CoffSection {
                        associative_section: Some(parent),
                        ..
                    } = s.flags()
                    {
                        s.section_index().map(|child| (child, parent))
                    } else {
                        None
                    }
                })
                .collect();
            let groups: Vec<_> = match file {
                object::File::Elf32(f) => super::elf::groups(f)?,
                object::File::Elf64(f) => super::elf::groups(f)?,
                _ => file
                    .comdats()
                    .map(|g| Group {
                        section: None,
                        symbol: g.symbol(),
                        sections: g.sections().collect(),
                        kind: Some(g.kind()),
                        associations: vec![],
                        keep: true,
                    })
                    .collect(),
            };
            for group in groups {
                let kind = group.kind;
                // NEWEST 需要完整的时间戳语义；LLD 和 link.exe 也不接受这种选择。
                // 未知规则不能被降格为 ANY；ELF 非去重组由 None 明确表达。
                if matches!(kind, Some(ComdatKind::Unknown | ComdatKind::Newest)) {
                    return Err(error("unsupported COMDAT selection kind"));
                }
                let mut sections = group.sections;
                if sections.is_empty() {
                    return Err(error("empty COMDAT group"));
                }
                let symbol = file.symbol_by_index(group.symbol).map_err(error)?;
                if file.format() == BinaryFormat::Coff {
                    // COFF 读取迭代器按辅助符号出现顺序返回成员；首个成员未必是
                    // leader 的主段。大小选择只比较主段，关联段不能决定胜者。
                    let primary = symbol
                        .section_index()
                        .ok_or_else(|| error("COMDAT leader has no section"))?;
                    let position = sections
                        .iter()
                        .position(|&s| s == primary)
                        .ok_or_else(|| error("COMDAT leader is outside its group"))?;
                    sections.swap(0, position);
                    // 关联关系可以嵌套。先求传递闭包，再执行整组生存期选择，
                    // 并在出口保留原父段，而不是只看到直接附属段后留下孤儿段。
                    loop {
                        let mut added = false;
                        for &(child, parent) in &associations {
                            if sections.contains(&parent) && !sections.contains(&child) {
                                sections.push(child);
                                added = true;
                            }
                        }
                        if !added {
                            break;
                        }
                    }
                }
                for &s in &sections {
                    file.section_by_index(s).map_err(error)?;
                    if !members.insert(s) {
                        return Err(error("section belongs to multiple COMDAT groups"));
                    }
                }
                let name = symbol.name_bytes().map_err(error)?.to_vec();
                if name.is_empty() {
                    return Err(error("empty COMDAT signature"));
                }
                let index = inputs[input].len();
                let group_associations = associations
                    .iter()
                    .copied()
                    .filter(|(child, _)| sections.contains(child))
                    .collect();
                inputs[input].push(Group {
                    section: group.section,
                    symbol: group.symbol,
                    sections,
                    kind,
                    associations: group_associations,
                    keep: true,
                });
                // ELF 以组签名去重（签名符号可以是 local）；COFF 的 local leader
                // 只属于当前输入，不能用相同拼写合并不同输入中的私有定义。
                if kind.is_none() || (file.format() == BinaryFormat::Coff && symbol.is_local()) {
                    continue;
                }
                let Some(&(old_input, old_index)) = winners.get(&name) else {
                    winners.insert(name, (input, index));
                    continue;
                };
                let old = &inputs[old_input][old_index];
                let new = &inputs[input][index];
                let merged_kind = match (old.kind.unwrap(), kind.unwrap()) {
                    (ComdatKind::Any, ComdatKind::Largest)
                    | (ComdatKind::Largest, ComdatKind::Any) => ComdatKind::Largest,
                    (a, b) if a == b => a,
                    _ => return Err(error("conflicting COMDAT selection kinds")),
                };
                let old_section = files[old_input]
                    .section_by_index(old.sections[0])
                    .map_err(error)?;
                let new_section = file.section_by_index(new.sections[0]).map_err(error)?;
                let replace = match merged_kind {
                    ComdatKind::Any => false,
                    ComdatKind::NoDuplicates => return Err(error("duplicate COMDAT definition")),
                    ComdatKind::SameSize => {
                        if old_section.size() != new_section.size() {
                            return Err(error("COMDAT size mismatch"));
                        }
                        false
                    }
                    ComdatKind::ExactMatch => {
                        // 与 COFF 系统链接器相同，只比较主段的原始内容和长度；
                        // 关联段及重定位始终整组取自同一胜者，不能混合两个输入。
                        if old_section.size() != new_section.size()
                            || old_section.data().map_err(error)?
                                != new_section.data().map_err(error)?
                        {
                            return Err(error("COMDAT contents mismatch"));
                        }
                        false
                    }
                    ComdatKind::Largest => new_section.size() > old_section.size(),
                    _ => return Err(error("unsupported COMDAT selection kind")),
                };
                if replace {
                    inputs[old_input][old_index].keep = false;
                    inputs[input][index].kind = Some(merged_kind);
                    winners.insert(name, (input, index));
                } else {
                    inputs[input][index].keep = false;
                    inputs[old_input][old_index].kind = Some(merged_kind);
                }
            }
            if file.format() == BinaryFormat::Coff {
                // read 的组迭代器会跳过损坏辅助记录；原段 COMDAT 位仍可见。
                // 任何没有合法根的段（含关联环）都必须拒绝，不能复制成普通段。
                for section in file.sections() {
                    if let object::SectionFlags::Coff { characteristics } = section.flags()
                        && characteristics.intersects(object::pe::IMAGE_SCN_LNK_COMDAT)
                        && !members.contains(&section.index())
                    {
                        return Err(error("COFF COMDAT section has no valid group root"));
                    }
                }
            }
        }
        let discarded = inputs
            .iter()
            .map(|groups| {
                groups
                    .iter()
                    .filter(|g| !g.keep)
                    .flat_map(|g| g.sections.iter().copied().chain(g.section))
                    .collect()
            })
            .collect();
        Ok(Self { inputs, discarded })
    }

    pub fn discarded(&self, input: usize, section: SectionIndex) -> bool {
        self.discarded[input].contains(&section)
    }

    pub fn kept(&self, input: usize) -> impl Iterator<Item = &Group> {
        self.inputs[input].iter().filter(|g| g.keep)
    }
}

/// 返回是否用新候选替换原符号。声明只影响未解析绑定，不能把一个已定义 weak
/// 错改成强定义；common 胜过弱定义，但真实强定义胜过 common（ELF/COFF共用）。
pub(super) fn replace_symbol(old: &Symbol, new: &Symbol) -> Result<bool, IrError> {
    if new.is_undefined() {
        return Ok(old.is_undefined() && old.weak && !new.weak);
    }
    if old.is_undefined() {
        return Ok(true);
    }
    if old.is_common() {
        return Ok(!new.is_common() && !new.weak);
    }
    if new.is_common() {
        return Ok(old.weak);
    }
    if old.weak || new.weak {
        return Ok(old.weak && !new.weak);
    }
    Err(error(format!(
        "duplicate definition: {}",
        String::from_utf8_lossy(&old.name)
    )))
}

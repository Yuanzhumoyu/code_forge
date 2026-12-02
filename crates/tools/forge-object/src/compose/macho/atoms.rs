//! subsection 是 Mach-O 的选择单元；先决定替代关系，才压缩内容和重算任何地址。
//! 规则依据 LLVM21.1.0 LLD MachO InputFiles::parseSymbols 和 SymbolTable::addDefined。

use super::{Input, aliases, error, literals, unwind};
use forge_ir::IrError;
use object::macho;
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(super) struct Id {
    pub input: usize,
    pub section: usize,
    pub atom: usize,
}

struct Atom {
    start: u64,
    end: u64,
    offset: u64,
    replacement: Option<Replacement>,
    alignment: u32,
    literal: bool,
    discarded: bool,
}

#[derive(Clone, Copy)]
enum Replacement {
    Weak(Id),
    Content(Id),
}

impl Replacement {
    fn target(self) -> Id {
        match self {
            Self::Weak(id) | Self::Content(id) => id,
        }
    }
}

pub(super) struct Plan {
    sections: Vec<Vec<Vec<Atom>>>,
}

impl Plan {
    pub fn new(
        config: &crate::TargetConfig,
        inputs: &mut [Input],
        unwind: &unwind::Directory,
    ) -> Result<Self, IrError> {
        let mut sections = Vec::new();
        for (input, file) in inputs.iter().enumerate() {
            let mut by_section = Vec::new();
            for (index, section) in file.sections.iter().enumerate() {
                if let Some(slots) = &section.indirect {
                    by_section.push(
                        (0..slots.entries.len())
                            .map(|i| {
                                let start = i as u64 * u64::from(slots.width);
                                Atom {
                                    start,
                                    end: start + u64::from(slots.width),
                                    offset: 0,
                                    replacement: None,
                                    alignment: 0,
                                    literal: false,
                                    discarded: false,
                                }
                            })
                            .chain((slots.entries.is_empty()).then_some(Atom {
                                start: 0,
                                end: 0,
                                offset: 0,
                                replacement: None,
                                alignment: 0,
                                literal: false,
                                discarded: false,
                            }))
                            .collect(),
                    );
                    continue;
                }
                if let Some(records) = literals::records(section)? {
                    by_section.push(
                        records
                            .into_iter()
                            .map(|record| Atom {
                                start: record.start,
                                end: record.end,
                                offset: 0,
                                replacement: None,
                                alignment: record.alignment,
                                literal: true,
                                discarded: false,
                            })
                            .collect(),
                    );
                    continue;
                }
                if let Some(frames) = unwind
                    .frames(input, index)
                    .filter(|frames| !frames.is_empty())
                {
                    by_section.push(
                        frames
                            .iter()
                            .map(|frame| Atom {
                                start: frame.start,
                                end: frame.end,
                                offset: 0,
                                replacement: None,
                                alignment: if unwind::named(section, b"__TEXT", b"__eh_frame") {
                                    0
                                } else {
                                    section.header.align.min(frame.start.trailing_zeros())
                                },
                                literal: false,
                                discarded: false,
                            })
                            .collect(),
                    );
                    continue;
                }
                let mut starts = BTreeSet::from([0]);
                let split = file
                    .header
                    .flags
                    .contains(macho::MH_SUBSECTIONS_VIA_SYMBOLS)
                    && matches!(
                        section.header.flags.typ(),
                        macho::S_REGULAR
                            | macho::S_COALESCED
                            | macho::S_ZEROFILL
                            | macho::S_GB_ZEROFILL
                            | macho::S_THREAD_LOCAL_REGULAR
                            | macho::S_THREAD_LOCAL_ZEROFILL
                    );
                if split {
                    for symbol in file.symbols.iter().filter(|s| {
                        s.raw.n_type.typ() == macho::N_SECT
                            && usize::from(s.raw.n_sect) == index + 1
                            && !s.raw.n_desc.contains(macho::N_ALT_ENTRY)
                    }) {
                        let offset = symbol.raw.n_value - section.header.addr;
                        if !unwind.function_interior(input, index, offset) {
                            starts.insert(offset);
                        }
                    }
                }
                let starts: Vec<_> = starts.into_iter().collect();
                by_section.push(
                    starts
                        .iter()
                        .enumerate()
                        .map(|(i, &start)| Atom {
                            start,
                            end: starts.get(i + 1).copied().unwrap_or(section.header.size),
                            offset: 0,
                            replacement: None,
                            alignment: section.header.align.min(start.trailing_zeros()),
                            literal: false,
                            discarded: false,
                        })
                        .collect(),
                );
            }
            sections.push(by_section);
        }
        let mut plan = Self { sections };
        let mut winners = HashMap::<Vec<u8>, (usize, usize)>::new();
        // 实定义（包括weak）优于common，强定义优于weak，同级weak保留首个。
        // 强定义重复仍是错误；common布局在符号阶段合并。
        // 原生链接先选择普通定义，再添加别名；别名本身不切分目标段或创造新atom。
        let declarations: Vec<_> = [false, true]
            .into_iter()
            .flat_map(|is_alias| {
                inputs.iter().enumerate().flat_map(move |(input, file)| {
                    file.symbols
                        .iter()
                        .enumerate()
                        .filter(move |(_, s)| {
                            s.raw.n_type.is_ext()
                                && !s.name.is_empty()
                                && s.alias.is_some() == is_alias
                        })
                        .map(move |(index, _)| (input, index))
                })
            })
            .collect();
        for (input, index) in declarations {
            let symbol = aliases::definition(inputs, (input, index));
            if let Some(&(old_input, old_index)) = winners.get(symbol.name) {
                let old = aliases::definition(inputs, (old_input, old_index));
                let defined = symbol.raw.n_type.typ() != macho::N_UNDF;
                let old_defined = old.raw.n_type.typ() != macho::N_UNDF;
                if defined && old_defined {
                    let weak = symbol.raw.n_desc.contains(macho::N_WEAK_DEF);
                    let old_weak = old.raw.n_desc.contains(macho::N_WEAK_DEF);
                    if !weak && !old_weak {
                        return Err(error(format!(
                            "duplicate Mach-O definition: {}",
                            String::from_utf8_lossy(symbol.name)
                        )));
                    }
                    let (loser, winner) = if old_weak && !weak {
                        (old.referent, symbol.referent)
                    } else {
                        (symbol.referent, old.referent)
                    };
                    // LLD 只按弱符号丢弃 concat 内容。Literal 的局部记录独立
                    // 存活，外部名字的胜者由符号阶段选择，不能连带删掉不同常量。
                    let losing_symbol = &inputs[loser.0].symbols[loser.1];
                    if losing_symbol.raw.n_type.typ() == macho::N_SECT
                        && literals::is_literal(
                            &inputs[loser.0].sections[usize::from(losing_symbol.raw.n_sect - 1)],
                        )
                    {
                        if old_weak && !weak {
                            winners.insert(symbol.name.to_vec(), (input, index));
                        }
                        continue;
                    }
                    let losing = plan.symbol_atom(inputs, loser.0, loser.1)?;
                    let winning = plan.symbol_atom(inputs, winner.0, winner.1)?;
                    // 同地址别名可能已经沿另一名字指向同一胜者；比较最终身份，
                    // 避免把已合并的两个原始身份反向连接成环。强定义来源仍需更新。
                    if plan.canonical(losing)? == plan.canonical(winning)? {
                        if old_weak && !weak {
                            winners.insert(symbol.name.to_vec(), (input, index));
                        }
                        continue;
                    }
                    let losing_symbol = &inputs[loser.0].symbols[loser.1];
                    let winning_symbol = &inputs[winner.0].symbols[winner.1];
                    if losing_symbol.raw.n_value
                        - inputs[loser.0].sections[losing.section].header.addr
                        != plan.atom(losing).start
                        || winning_symbol.raw.n_value
                            - inputs[winner.0].sections[winning.section].header.addr
                            != plan.atom(winning).start
                    {
                        return Err(error("Mach-O weak definition requires an atom boundary"));
                    }
                    // 没有SUBSECTIONS标志时只允许完整段是该弱定义；多入口不能
                    // 从不存在的边界切开，否则已汇编的无重定位内部引用会失效。
                    for id in [losing, winning] {
                        let section = &inputs[id.input].sections[id.section];
                        if section.indirect.is_none()
                            && !matches!(
                                section.header.flags.typ(),
                                macho::S_REGULAR
                                    | macho::S_COALESCED
                                    | macho::S_ZEROFILL
                                    | macho::S_GB_ZEROFILL
                                    | macho::S_THREAD_LOCAL_REGULAR
                                    | macho::S_THREAD_LOCAL_ZEROFILL
                            )
                        {
                            return Err(error("Mach-O weak atom requires a concatenated section"));
                        }
                        if section.indirect.is_none()
                            && !inputs[id.input]
                                .header
                                .flags
                                .contains(macho::MH_SUBSECTIONS_VIA_SYMBOLS)
                            && inputs[id.input].symbols.iter().any(|s| {
                                s.raw.n_type.typ() == macho::N_SECT
                                    && usize::from(s.raw.n_sect) == id.section + 1
                                    && s.raw.n_value != section.header.addr
                                    && !s.raw.n_desc.contains(macho::N_ALT_ENTRY)
                            })
                        {
                            return Err(error(
                                "Mach-O weak atom selection requires subsections via symbols",
                            ));
                        }
                    }
                    if let Some(existing) = plan.atom(losing).replacement {
                        if plan.canonical(existing.target())? != plan.canonical(winning)? {
                            return Err(error(
                                "conflicting Mach-O aliases select different atom winners",
                            ));
                        }
                    } else {
                        plan.sections[losing.input][losing.section][losing.atom].replacement =
                            Some(Replacement::Weak(winning));
                    }
                    if old_weak && !weak {
                        winners.insert(symbol.name.to_vec(), (input, index));
                    }
                } else if defined && !old_defined {
                    winners.insert(symbol.name.to_vec(), (input, index));
                }
            } else {
                winners.insert(symbol.name.to_vec(), (input, index));
            }
        }
        unwind.select(config, inputs, &mut plan)?;
        plan.select_literals(inputs)?;
        for input in 0..inputs.len() {
            for section in 0..inputs[input].sections.len() {
                let mut offset = 0u64;
                for index in 0..plan.sections[input][section].len() {
                    let id = Id {
                        input,
                        section,
                        atom: index,
                    };
                    if !plan.live(id)? {
                        continue;
                    }
                    let atom = &mut plan.sections[input][section][index];
                    let mask = (1u64 << atom.alignment) - 1;
                    offset = offset
                        .checked_add(mask)
                        .map(|v| v & !mask)
                        .ok_or_else(|| error("Mach-O atom alignment overflow"))?;
                    atom.offset = offset;
                    offset = offset
                        .checked_add(atom.end - atom.start)
                        .ok_or_else(|| error("Mach-O compact atom size overflow"))?;
                }
            }
        }
        Ok(plan)
    }

    fn atom(&self, id: Id) -> &Atom {
        &self.sections[id.input][id.section][id.atom]
    }

    fn select_literals(&mut self, inputs: &[Input]) -> Result<(), IrError> {
        let mut winners = HashMap::new();
        for (input, file) in inputs.iter().enumerate() {
            for (section, data) in file.sections.iter().enumerate() {
                if !literals::is_literal(data) {
                    continue;
                }
                for atom in 0..self.sections[input][section].len() {
                    let id = Id {
                        input,
                        section,
                        atom,
                    };
                    if !self.live(id)? {
                        continue;
                    }
                    let record = self.atom(id);
                    // 段属性及记录宽度仍是格式契约；内容按原始位模式比较，
                    // 不将 NaN、负零或大端字节转换成宿主浮点数。
                    let key = (
                        data.header.segname,
                        data.header.sectname,
                        data.header.flags.0,
                        &data.data[record.start as usize..record.end as usize],
                    );
                    if let Some(&winner) = winners.get(&key) {
                        let alignment = record.alignment.max(self.atom(winner).alignment);
                        self.sections[winner.input][winner.section][winner.atom].alignment =
                            alignment;
                        self.sections[input][section][atom].replacement =
                            Some(Replacement::Content(winner));
                    } else {
                        winners.insert(key, id);
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn canonical(&self, mut id: Id) -> Result<Id, IrError> {
        let mut seen = BTreeSet::new();
        while let Some(next) = self.atom(id).replacement {
            if !seen.insert((id.input, id.section, id.atom)) {
                return Err(error("cyclic Mach-O atom replacement"));
            }
            id = next.target();
        }
        Ok(id)
    }

    pub(super) fn live(&self, id: Id) -> Result<bool, IrError> {
        Ok(!self.atom(id).discarded && self.canonical(id)? == id)
    }

    pub fn original_live(
        &self,
        input: usize,
        section: usize,
        offset: u64,
    ) -> Result<bool, IrError> {
        self.live(self.locate(input, section, offset)?)
    }

    pub fn discard(&mut self, input: usize, section: usize, offset: u64) -> Result<(), IrError> {
        let id = self.locate(input, section, offset)?;
        self.sections[id.input][id.section][id.atom].discarded = true;
        Ok(())
    }

    fn symbol_atom(&self, inputs: &[Input], input: usize, index: usize) -> Result<Id, IrError> {
        let raw = &inputs[input].symbols[index].raw;
        if raw.n_type.typ() != macho::N_SECT {
            return Err(error("Mach-O absolute weak definition has no atom"));
        }
        let section = usize::from(raw.n_sect - 1);
        self.locate(
            input,
            section,
            raw.n_value - inputs[input].sections[section].header.addr,
        )
    }

    pub(super) fn locate(&self, input: usize, section: usize, offset: u64) -> Result<Id, IrError> {
        let atoms = self
            .sections
            .get(input)
            .and_then(|s| s.get(section))
            .ok_or_else(|| error("invalid Mach-O atom section"))?;
        let atom = atoms
            .partition_point(|a| a.start <= offset)
            .checked_sub(1)
            .ok_or_else(|| error("missing Mach-O target atom"))?;
        if offset > atoms[atom].end {
            return Err(error("Mach-O reference outside target section"));
        }
        if atoms[atom].literal && offset == atoms[atom].end {
            return Err(error("Mach-O literal reference is outside its record"));
        }
        Ok(Id {
            input,
            section,
            atom,
        })
    }

    /// 附属表只在既有选择单元内解析，不能凭隐式地址发明 subsection 边界。
    pub(super) fn bounds(&self, id: Id) -> (u64, u64) {
        let atom = self.atom(id);
        (atom.start, atom.end)
    }

    pub fn translate(
        &self,
        input: usize,
        section: usize,
        offset: u64,
    ) -> Result<Option<(usize, usize, u64)>, IrError> {
        let id = self.locate(input, section, offset)?;
        let winner = self.canonical(id)?;
        if self.atom(id).discarded || self.atom(winner).discarded {
            return Ok(None);
        }
        // 内容相等的 literal 可映射任意内部偏移；弱 concat 只移植起点别名，
        // 其内部局部符号没有跨对象身份，不能猜偏移。
        if matches!(self.atom(id).replacement, Some(Replacement::Weak(_)))
            && offset != self.atom(id).start
        {
            return Ok(None);
        }
        Ok(Some((
            winner.input,
            winner.section,
            self.atom(winner).offset + offset - self.atom(id).start,
        )))
    }

    pub fn source(
        &self,
        input: usize,
        section: usize,
        offset: u32,
        width: usize,
    ) -> Result<Option<u32>, IrError> {
        let id = self.locate(input, section, u64::from(offset))?;
        if u64::from(offset)
            .checked_add(width as u64)
            .is_none_or(|end| end > self.atom(id).end)
        {
            return Err(error(
                "out-of-bounds Mach-O relocation field crosses an atom boundary",
            ));
        }
        if !self.live(id)? {
            return Ok(None);
        }
        Ok(Some(
            u32::try_from(self.atom(id).offset + u64::from(offset) - self.atom(id).start)
                .map_err(error)?,
        ))
    }

    pub fn compact(&self, inputs: &[Input]) -> Result<Vec<Input>, IrError> {
        let mut output = inputs.to_vec();
        for (input, file) in output.iter_mut().enumerate() {
            for (section, data) in file.sections.iter_mut().enumerate() {
                data.data = self.copy(input, section, &data.data)?;
                let mut size = 0;
                for (atom_index, atom) in self.sections[input][section].iter().enumerate() {
                    let id = Id {
                        input,
                        section,
                        atom: atom_index,
                    };
                    if self.live(id)? {
                        size = size.max(atom.offset + atom.end - atom.start);
                        data.header.align = data.header.align.max(atom.alignment);
                    }
                }
                data.header.size = size;
                // 实际存活记录由重定位模型写入，布局需先知道存活的配对记录数。
                let mut records = Vec::new();
                let mut index = 0;
                while index < data.relocations.len() {
                    let record = data.relocations[index];
                    let offset = super::records::offset(record);
                    let count = super::records::group_len(file.header.cputype, record);
                    let id = self.locate(input, section, u64::from(offset))?;
                    if self.live(id)? {
                        records.extend_from_slice(&data.relocations[index..index + count]);
                    }
                    index += count;
                }
                data.relocations = records;
            }
        }
        Ok(output)
    }

    pub fn copy(&self, input: usize, section: usize, source: &[u8]) -> Result<Vec<u8>, IrError> {
        if source.is_empty() {
            return Ok(vec![]);
        }
        let mut bytes = Vec::new();
        for (index, atom) in self.sections[input][section].iter().enumerate() {
            let id = Id {
                input,
                section,
                atom: index,
            };
            if !self.live(id)? {
                continue;
            }
            bytes.resize(usize::try_from(atom.offset).map_err(error)?, 0);
            bytes.extend_from_slice(
                &source[usize::try_from(atom.start).map_err(error)?
                    ..usize::try_from(atom.end).map_err(error)?],
            );
        }
        Ok(bytes)
    }
}

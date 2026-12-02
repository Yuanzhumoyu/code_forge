//! 每个编译单元写入器共同拥有 DIE 身份、缩写表和重定位。
//! 显示名仅为属性；所有引用都必须属于当前写入器的编号集合。

use super::types::{ByteOrder, ExpressionEncoding};
use code_forge::forge_object::DebugRelocation;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(super) struct DieId {
    owner: Arc<()>,
    index: usize,
}

#[derive(Clone, Debug)]
pub(super) enum Attribute {
    Text(String),
    Unsigned(u64),
    Signed(i64),
    Reference(DieId),
    Expression(super::values::Expression),
    Block(Vec<u8>),
    Flag(bool),
    Address { symbol: String, addend: i64 },
    SectionOffset { section: String, addend: i64 },
}

impl Attribute {
    pub fn expression(bytes: Vec<u8>) -> Self {
        Self::Expression(super::values::Expression::bytes(bytes))
    }

    fn form(&self) -> u64 {
        match self {
            Self::Text(_) => 0x08,
            Self::Unsigned(_) => 0x0f,
            Self::Signed(_) => 0x0d,
            Self::Reference(_) => 0x13,
            Self::Expression(_) => 0x18,
            Self::Block(_) => 0x09,
            Self::Flag(_) => 0x0c,
            Self::Address { .. } => 0x01,
            Self::SectionOffset { .. } => 0x17,
        }
    }
}

#[derive(Clone, Debug)]
struct Die {
    tag: u64,
    attributes: Vec<(u64, Attribute)>,
    children: Vec<DieId>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Abbreviation {
    tag: u64,
    children: bool,
    attributes: Vec<(u64, u64)>,
}

pub(super) struct UnitWriter {
    owner: Arc<()>,
    encoding: ExpressionEncoding,
    dies: Vec<Option<Die>>,
}

pub(super) struct EncodedUnit {
    pub info: Vec<u8>,
    pub abbrev: Vec<u8>,
    pub relocations: Vec<DebugRelocation>,
    #[cfg(test)]
    offsets: Vec<u32>,
    #[cfg(test)]
    owner: Arc<()>,
}

#[cfg(test)]
impl EncodedUnit {
    pub fn offset(&self, id: &DieId) -> Result<u32, String> {
        if !Arc::ptr_eq(&self.owner, &id.owner) {
            return Err("DIE reference belongs to another CU".into());
        }
        self.offsets
            .get(id.index)
            .copied()
            .ok_or_else(|| "DIE reference is outside its CU".into())
    }
}

impl UnitWriter {
    pub fn new(encoding: ExpressionEncoding) -> Result<Self, String> {
        if !(1..=8).contains(&encoding.address_bytes) {
            return Err("DWARF address width exceeds the current value carrier".into());
        }
        Ok(Self {
            owner: Arc::new(()),
            encoding,
            dies: Vec::new(),
        })
    }

    pub fn reserve(&mut self) -> DieId {
        let id = DieId {
            owner: Arc::clone(&self.owner),
            index: self.dies.len(),
        };
        self.dies.push(None);
        id
    }

    fn index(&self, id: &DieId) -> Result<usize, String> {
        if !Arc::ptr_eq(&self.owner, &id.owner) {
            return Err("DIE reference belongs to another CU".into());
        }
        if id.index >= self.dies.len() {
            return Err("DIE reference is outside its CU".into());
        }
        Ok(id.index)
    }

    pub fn define(
        &mut self,
        id: &DieId,
        tag: u64,
        attributes: Vec<(u64, Attribute)>,
        children: Vec<DieId>,
    ) -> Result<(), String> {
        let index = self.index(id)?;
        if tag == 0 || self.dies[index].is_some() {
            return Err("invalid or duplicate DIE definition".into());
        }
        let mut names = HashSet::new();
        for (name, attribute) in &attributes {
            if *name == 0 || !names.insert(*name) {
                return Err("invalid or duplicate DIE attribute".into());
            }
            match attribute {
                Attribute::Expression(expression) => expression.validate()?,
                Attribute::Reference(target) => {
                    self.index(target)?;
                }
                Attribute::Text(value) if value.as_bytes().contains(&0) => {
                    return Err("DIE text contains a terminator".into());
                }
                Attribute::Address { symbol, .. }
                    if symbol.is_empty() || symbol.as_bytes().contains(&0) =>
                {
                    return Err("DIE address has an invalid symbol".into());
                }
                Attribute::SectionOffset { section, .. }
                    if section.is_empty() || section.as_bytes().contains(&0) =>
                {
                    return Err("DIE section offset has an invalid target".into());
                }
                _ => {}
            }
        }
        for child in &children {
            self.index(child)?;
        }
        self.dies[index] = Some(Die {
            tag,
            attributes,
            children,
        });
        Ok(())
    }

    /// 发布字节前验证完整树及全部引用。
    /// 使用迭代遍历处理深层词法和类型树，避免 Rust 调用栈递归。
    pub fn finish(self, root: &DieId) -> Result<EncodedUnit, String> {
        let root_index = self.index(root)?;
        let root_die = self.dies[root_index].as_ref().ok_or("undefined CU DIE")?;
        if root_die.tag != 0x11 {
            return Err("DWARF unit root is not a compile unit".into());
        }
        if self.dies.iter().any(Option::is_none) {
            return Err("DWARF unit contains an unfinished DIE".into());
        }
        let mut seen = vec![false; self.dies.len()];
        let mut order = Vec::new();
        let mut work = vec![(root_index, false)];
        while let Some((index, exit)) = work.pop() {
            if exit {
                order.push(None);
                continue;
            }
            if seen[index] {
                return Err("DIE has multiple parents or a containment cycle".into());
            }
            seen[index] = true;
            order.push(Some(index));
            let die = self.dies[index].as_ref().expect("definitions checked");
            if !die.children.is_empty() {
                work.push((index, true));
                work.extend(die.children.iter().rev().map(|child| (child.index, false)));
            }
        }
        if seen.iter().any(|seen| !seen) {
            return Err("DIE is not attached to its compilation unit".into());
        }
        let u32_bytes = |value: u32| match self.encoding.byte_order {
            ByteOrder::Little => value.to_le_bytes(),
            ByteOrder::Big => value.to_be_bytes(),
        };
        let version = match self.encoding.byte_order {
            ByteOrder::Little => 5u16.to_le_bytes(),
            ByteOrder::Big => 5u16.to_be_bytes(),
        };
        let mut info = vec![0; 4];
        info.extend(version);
        info.extend([1, self.encoding.address_bytes]);
        let mut relocations = vec![DebugRelocation::section_offset(
            info.len(),
            4,
            ".debug_abbrev",
            0,
        )];
        info.extend([0; 4]);
        let mut abbrev = Vec::new();
        let mut shapes = BTreeMap::<Abbreviation, u64>::new();
        let mut next_code = 1u64;
        let mut offsets = vec![0; self.dies.len()];
        let mut references = Vec::new();
        for item in order {
            let Some(index) = item else {
                info.push(0);
                continue;
            };
            offsets[index] = dwarf32_offset(info.len())?;
            let die = self.dies[index].as_ref().expect("definitions checked");
            let shape = Abbreviation {
                tag: die.tag,
                children: !die.children.is_empty(),
                attributes: die
                    .attributes
                    .iter()
                    .map(|(name, value)| (*name, value.form()))
                    .collect(),
            };
            let code = if let Some(&code) = shapes.get(&shape) {
                code
            } else {
                let code = next_code;
                next_code = code
                    .checked_add(1)
                    .ok_or("DWARF abbreviation capacity exceeded")?;
                uleb(&mut abbrev, code);
                uleb(&mut abbrev, shape.tag);
                abbrev.push(u8::from(shape.children));
                for (name, form) in &shape.attributes {
                    uleb(&mut abbrev, *name);
                    uleb(&mut abbrev, *form);
                }
                abbrev.extend([0, 0]);
                shapes.insert(shape, code);
                code
            };
            uleb(&mut info, code);
            for (_, attribute) in &die.attributes {
                match attribute {
                    Attribute::Text(value) => {
                        info.extend(value.as_bytes());
                        info.push(0);
                    }
                    Attribute::Unsigned(value) => uleb(&mut info, *value),
                    Attribute::Signed(value) => sleb(&mut info, *value),
                    Attribute::Reference(id) => {
                        references.push((info.len(), id.index));
                        info.extend([0; 4]);
                    }
                    Attribute::Expression(expression) => {
                        uleb(
                            &mut info,
                            u64::try_from(expression.bytes.len())
                                .map_err(|_| "DIE expression size overflows")?,
                        );
                        let start = info.len();
                        info.extend(&expression.bytes);
                        for relocation in &expression.relocations {
                            let mut relocation = relocation.clone();
                            relocation.offset = relocation
                                .offset
                                .checked_add(start)
                                .ok_or("DIE value relocation offset overflows")?;
                            relocations.push(relocation);
                        }
                    }
                    Attribute::Block(value) => {
                        uleb(
                            &mut info,
                            u64::try_from(value.len()).map_err(|_| "DIE block size overflows")?,
                        );
                        info.extend(value);
                    }
                    Attribute::Flag(value) => info.push(u8::from(*value)),
                    Attribute::Address { symbol, addend } => {
                        relocations.push(DebugRelocation::address(
                            info.len(),
                            self.encoding.address_bytes,
                            symbol,
                            *addend,
                        ));
                        info.resize(info.len() + usize::from(self.encoding.address_bytes), 0);
                    }
                    Attribute::SectionOffset { section, addend } => {
                        relocations.push(DebugRelocation::section_offset(
                            info.len(),
                            4,
                            section,
                            *addend,
                        ));
                        info.extend([0; 4]);
                    }
                }
            }
            dwarf32_offset(info.len())?;
        }
        for (offset, index) in references {
            info[offset..offset + 4].copy_from_slice(&u32_bytes(offsets[index]));
        }
        let length = dwarf32_offset(info.len() - 4)?;
        info[..4].copy_from_slice(&u32_bytes(length));
        abbrev.push(0);
        Ok(EncodedUnit {
            info,
            abbrev,
            relocations,
            #[cfg(test)]
            offsets,
            #[cfg(test)]
            owner: self.owner,
        })
    }
}

fn dwarf32_offset(length: usize) -> Result<u32, String> {
    // DWARF32 单元长度的 0xfffffff0..=0xffffffff 区间属于保留编码。
    u32::try_from(length)
        .ok()
        .filter(|length| *length < 0xfffffff0)
        .ok_or_else(|| "DWARF32 compilation unit capacity exceeded".into())
}

fn uleb(bytes: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 127) as u8;
        value >>= 7;
        bytes.push(byte | if value == 0 { 0 } else { 128 });
        if value == 0 {
            return;
        }
    }
}

fn sleb(bytes: &mut Vec<u8>, mut value: i64) {
    loop {
        let byte = (value & 127) as u8;
        value >>= 7;
        let end = (value == 0 && byte & 64 == 0) || (value == -1 && byte & 64 != 0);
        bytes.push(byte | if end { 0 } else { 128 });
        if end {
            return;
        }
    }
}

#[cfg(test)]
#[path = "die/tests.rs"]
mod tests;

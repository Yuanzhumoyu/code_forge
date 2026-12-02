//! 段身份先区分保留的源段和重建表的格式角色，最终编号由统一输出布局产生。
//! 输入表可能同时服务符号名字和段名字；属性作用域展开到两个角色，不按名称猜测。

use std::collections::HashMap;

use forge_ir::IrError;
use object::read::elf::FileHeader;
use object::write::SectionId;
use object::{SectionIndex, elf};

use super::error;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
/// 重建表的格式职责；输入编号和段名都不能充当跨对象的稳定身份。
pub(crate) enum Table {
    Symbols,
    SymbolNames,
    SectionNames,
    ExtendedSymbolSections,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SectionIdentity {
    Source(SectionId),
    Table(Table),
}

impl From<SectionId> for SectionIdentity {
    fn from(id: SectionId) -> Self {
        Self::Source(id)
    }
}

pub(crate) struct Identities {
    sections: HashMap<SectionIndex, Vec<SectionIdentity>>,
}

impl Identities {
    pub fn read<Elf: FileHeader>(
        file: &object::read::elf::ElfFile<'_, Elf>,
        sections: &HashMap<SectionIndex, SectionId>,
    ) -> Result<Self, IrError> {
        let mut result = Self {
            sections: sections
                .iter()
                .map(|(&index, &id)| (index, vec![id.into()]))
                .collect(),
        };
        let symbols = file.elf_symbol_table();
        // 只认实际符号目录使用的表；额外同类型段没有自动获得重建角色的权限。
        for (index, table) in [
            (symbols.section(), Table::Symbols),
            (symbols.string_section(), Table::SymbolNames),
            (symbols.shndx_section(), Table::ExtendedSymbolSections),
        ] {
            if index.0 != 0 {
                result.add(index, table);
            }
        }
        if file.elf_header().e_shstrndx(file.endian()) != elf::SHN_UNDEF {
            // shstrndx 负责解析扩展编号，不能直接把头中的16位字段当最终索引。
            let index = file
                .elf_header()
                .shstrndx(file.endian(), file.data())
                .map_err(error)?;
            result.add(SectionIndex(index as usize), Table::SectionNames);
        }
        Ok(result)
    }

    fn add(&mut self, index: SectionIndex, table: Table) {
        self.sections
            .entry(index)
            .or_default()
            .push(SectionIdentity::Table(table));
    }

    pub fn get(&self, index: SectionIndex) -> Option<&[SectionIdentity]> {
        self.sections.get(&index).map(Vec::as_slice)
    }

    /// 单一链接字段没有集合语义；共享输入表的两个角色不能随意选一个。
    pub fn single(&self, index: u32) -> Result<SectionIdentity, IrError> {
        match self.get(SectionIndex(index as usize)) {
            Some([id]) => Ok(*id),
            Some(_) => Err(error("ambiguous ELF header table identity")),
            None => Err(error("ELF header references omitted section")),
        }
    }
}

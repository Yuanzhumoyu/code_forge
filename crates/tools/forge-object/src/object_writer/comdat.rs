//! 源组目录与对象段归属的统一布局：函数、普通数据、只读指针和零定义共用组生存期。
//! 规则参考 LLVM 21.1.0 LangRef Comdats 和 TargetLoweringObjectFileImpl；
//! COFF 必须有同名定义者作为 key；非去重组允许本地 key。
//! ELF 可使用只具名字身份的组签名，ANY与flags=0均由共用原始模型发射。

use std::collections::{HashMap, HashSet};

use forge_ir::ir::symbol::{ComdatKind, Linkage};
use object::write::StandardSection;

use super::*;

#[derive(Default)]
pub(super) struct Plan {
    pub sections: HashMap<ImmStr, SectionId>,
    groups: Vec<Group>,
    owners: HashMap<ImmStr, usize>,
}

struct Group {
    name: ImmStr,
    kind: object::ComdatKind,
    members: Vec<ImmStr>,
    metadata: Vec<SectionId>,
}

fn error(message: impl std::fmt::Display) -> IrError {
    IrError::Emit(format!("object COMDAT: {message}"))
}

impl ObjectWriter<'_> {
    pub(crate) fn prepare_comdats(
        &mut self,
        input: &crate::ObjectInput<'_>,
    ) -> Result<(), IrError> {
        let mut groups: Vec<_> = input
            .comdats
            .iter()
            .map(|group| {
                let name = group.name.strip_prefix('$').unwrap_or(&group.name);
                Group {
                    name: name.into(),
                    kind: match group.kind {
                        ComdatKind::Any => object::ComdatKind::Any,
                        ComdatKind::ExactMatch => object::ComdatKind::ExactMatch,
                        ComdatKind::Largest => object::ComdatKind::Largest,
                        ComdatKind::NoDeduplicate => object::ComdatKind::NoDuplicates,
                        ComdatKind::SameSize => object::ComdatKind::SameSize,
                    },
                    members: vec![],
                    metadata: vec![],
                }
            })
            .collect();
        let mut group_names = HashSet::new();
        for group in &groups {
            if group.name.is_empty() || !group_names.insert(group.name.clone()) {
                return Err(error("empty or duplicate group identity"));
            }
        }
        let functions = input.functions.iter().map(|f| {
            (
                f.name,
                f.symbol,
                f.body.map(|_| StandardSection::Text),
                SymbolKind::Text,
            )
        });
        let data = input.data.iter().map(|data| {
            let zero = data.relocations.is_empty()
                && match data.initializer {
                    crate::ObjectInitializer::Zero => true,
                    crate::ObjectInitializer::Bytes(bytes) => bytes.iter().all(|&b| b == 0),
                    crate::ObjectInitializer::Declaration => false,
                };
            let section = if matches!(data.initializer, crate::ObjectInitializer::Declaration) {
                None
            } else if data.symbol.tls_model.is_some() {
                Some(if zero {
                    StandardSection::UninitializedTls
                } else {
                    StandardSection::Tls
                })
            } else if data.access == forge_codegen::DataAccess::ReadWrite && zero {
                Some(StandardSection::UninitializedData)
            } else if data.access == forge_codegen::DataAccess::ReadOnly {
                Some(if data.relocations.is_empty() {
                    StandardSection::ReadOnlyData
                } else {
                    StandardSection::ReadOnlyDataWithRel
                })
            } else {
                Some(StandardSection::Data)
            };
            (
                data.name,
                data.symbol,
                section,
                crate::symbol::data_kind(data.symbol),
            )
        });
        let mut members = Vec::new();
        // 大量 linkonce/ODR 实例各有独立 key；一次建立定义目录，避免逐组
        // 扫描全部函数及数据，使 key 属性查询保持与模块大小线性相关。
        let mut symbols = HashMap::new();
        for (name, info, section, kind) in functions.chain(data) {
            symbols.insert(name, info);
            let attrs = crate::symbol::attributes(self.format, info, kind, section.is_none())?;
            let group = if let Some(id) = info.comdat {
                let index = usize::try_from(id.0).map_err(error)?;
                // 自动生成的 ODR 组不属于源目录，不能使原本越界的 ComdatId 有效。
                if index >= input.comdats.len() {
                    return Err(error("dangling source group identity"));
                }
                Some(index)
            } else if self.format == BinaryFormat::Coff
                && section.is_some()
                && attrs.weak
                && info.linkage != Linkage::WeakAny
            {
                // COFF 的 linkonce/ODR 定义以整个段为单位合并，自动组也使用
                // 同一布局模型；WeakAny 没有源组时继续使用原生弱回退定义。
                if !group_names.insert(name.into()) {
                    return Err(error("implicit group conflicts with source group"));
                }
                let index = groups.len();
                groups.push(Group {
                    name: name.into(),
                    kind: object::ComdatKind::Any,
                    members: vec![],
                    metadata: vec![],
                });
                Some(index)
            } else {
                None
            };
            if let Some(index) = group {
                let section =
                    section.ok_or_else(|| error("declaration cannot be a group member"))?;
                groups[index].members.push(name.into());
                members.push((index, name, section));
            }
        }
        for group in groups.iter().filter(|g| !g.members.is_empty()) {
            if self.format == BinaryFormat::Coff {
                let key = group
                    .members
                    .iter()
                    .find(|name| *name == &group.name)
                    .ok_or_else(|| {
                        error(format!(
                            "COFF group {} has no same-name key definition",
                            group.name
                        ))
                    })?;
                let info = symbols
                    .get(key.as_str())
                    .ok_or_else(|| error("missing key symbol attributes"))?;
                if group.kind != object::ComdatKind::NoDuplicates
                    && matches!(info.linkage, Linkage::Internal | Linkage::Private)
                {
                    return Err(error("COFF key must have non-local linkage"));
                }
            } else if self.format != BinaryFormat::Elf
                || !matches!(
                    group.kind,
                    object::ComdatKind::Any | object::ComdatKind::NoDuplicates
                )
            {
                // ELF原生组只支持ANY与不去重；其他选择规则没有等价表示。
                // flags=0由共用原始模型发射，不能写成ANY代替。
                return Err(error(format!(
                    "{:?} cannot encode this source group selection",
                    self.format
                )));
            }
        }
        // MSVC 不接受关联段指向后方的主段。以整个源组规划顺序，先建 key 所在段，
        // 再建其关联成员；不能依赖函数先于数据的输入顺序或只调整符号表顺序。
        if self.format == BinaryFormat::Coff {
            members.sort_by_key(|(index, name, _)| (*index, *name != groups[*index].name.as_str()));
        }
        // 全部规则验证之后才创建段，所有 COFF 段辅助记录均先于定义/前向声明。
        for (_, name, standard) in members {
            let template = self.obj.section_id(standard);
            let template_section = self.obj.section(template);
            let section_name = format!(
                "{}${name}",
                template_section
                    .name()
                    .ok_or_else(|| error("invalid standard section name"))?
            );
            let segment = template_section
                .segment()
                .unwrap_or_default()
                .as_bytes()
                .to_vec();
            let mut flags = self.obj.section_flags(template_section);
            if let object::SectionFlags::Elf { sh_flags, .. } = &mut flags {
                // object 的组表 API 不替成员写 SHF_GROUP；组目录与每个成员段的
                // 归属位必须一起发射，否则独立链接器无法保留可靠的组生存期。
                *sh_flags |= object::elf::SHF_GROUP;
            }
            let id = self
                .obj
                .add_section(segment, section_name.into_bytes(), standard.kind());
            self.obj.section_mut(id).flags = flags;
            self.obj.section_symbol(id);
            self.comdats.sections.insert(name.into(), id);
        }
        self.comdats.groups = groups
            .into_iter()
            .filter(|g| !g.members.is_empty())
            .collect();
        self.comdats.owners = self
            .comdats
            .groups
            .iter()
            .enumerate()
            .flat_map(|(index, group)| group.members.iter().cloned().map(move |name| (name, index)))
            .collect();
        Ok(())
    }

    pub(crate) fn debug_group(&self, name: &str) -> Option<usize> {
        self.comdats.owners.get(name).copied()
    }

    pub(super) fn validate_debug_group(&self, owner: usize) -> Result<(), IrError> {
        if owner >= self.comdats.groups.len() {
            return Err(error("missing debug contribution owner"));
        }
        Ok(())
    }

    pub(super) fn attach_debug_sections(&mut self, owner: usize, sections: Vec<SectionId>) {
        for &section in &sections {
            let mut flags = self.obj.section_flags(self.obj.section(section));
            if let object::SectionFlags::Elf { sh_flags, .. } = &mut flags {
                *sh_flags |= object::elf::SHF_GROUP;
            }
            self.obj.section_mut(section).flags = flags;
        }
        self.comdats.groups[owner].metadata.extend(sections);
    }

    pub(crate) fn finish_comdats(&mut self) -> Result<(), IrError> {
        for group in std::mem::take(&mut self.comdats.groups) {
            let mut sections = Vec::new();
            for member in &group.members {
                let id = self
                    .defined_symbols
                    .get(member)
                    .ok_or_else(|| error("group member has no completed definition"))?;
                let section = self
                    .obj
                    .symbol(*id)
                    .section
                    .id()
                    .ok_or_else(|| error("group member has no section"))?;
                sections.push(section);
            }
            sections.extend(group.metadata);
            let symbol = if group.members.contains(&group.name) {
                self.defined_symbols[&group.name]
            } else if self.format == BinaryFormat::Elf {
                // ELF 的组 key 可以不对应全局定义；签名只提供去重身份，
                // 不暴露宿主地址、不伪造代码或数据，也不抢占同名公共定义。
                self.obj.add_symbol(Symbol {
                    name: group.name.as_bytes().to_vec(),
                    value: 0,
                    size: 0,
                    kind: SymbolKind::Unknown,
                    scope: SymbolScope::Compilation,
                    weak: false,
                    section: SymbolSection::Undefined,
                    flags: SymbolFlags::Elf {
                        // object 的默认未定义符号绑定为 GLOBAL；组签名必须显式
                        // 保留 LOCAL/NOTYPE，避免参与普通外部名字解析。
                        st_info: object::elf::STB_LOCAL | object::elf::STT_NOTYPE,
                        st_other: object::elf::STV_DEFAULT.into(),
                    },
                })
            } else {
                return Err(error("COFF group has no key definition"));
            };
            self.obj.add_comdat(object::write::Comdat {
                kind: group.kind,
                symbol,
                sections,
            });
        }
        Ok(())
    }

    pub(super) fn add_group_data(
        &mut self,
        global: &crate::ObjectData<'_>,
        initial: &[u8],
        section: SectionId,
    ) -> Result<(), IrError> {
        self.check_definition(global.name, global.alignment)?;
        let kind = crate::symbol::data_kind(global.symbol);
        if global.relocations.is_empty()
            && initial.iter().all(|&b| b == 0)
            && (kind == SymbolKind::Tls || global.access == forge_codegen::DataAccess::ReadWrite)
        {
            let layout = self.plan_storage(section, global.allocation_size, global.alignment)?;
            crate::storage::validate_uninitialized(
                &self.target,
                layout,
                if kind == SymbolKind::Tls {
                    StandardSection::UninitializedTls
                } else {
                    StandardSection::UninitializedData
                },
            )?;
            let symbol = self.define_symbol(global.name, section, kind, global.allocation_size);
            self.obj
                .add_symbol_bss(symbol, section, global.allocation_size, global.alignment);
            self.record_storage(section, layout);
        } else {
            let len = usize::try_from(global.allocation_size).map_err(error)?;
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(len).map_err(error)?;
            bytes.extend_from_slice(initial);
            bytes.resize(len, 0);
            let prepared = crate::data_emission::prepare(
                &self.target,
                global.name,
                &bytes,
                global.relocations,
            )?;
            self.add_prepared_data(section, global.name, prepared, global.alignment, kind)?;
        }
        self.apply_symbol(global.name, global.symbol, false)
    }
}

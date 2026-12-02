//! 生成器使用的物理资源投影。声明的 file 是不透明名字；不同编码号可以映射同一资源。
use crate::dsl::model::{IsaModel, RegClass};
use std::collections::BTreeMap;

pub(crate) struct Storage {
    pub class: RegClass,
    pub slot: u32,
    pub resource: u32,
    pub start: u32,
    pub end: u32,
    pub write: [u32; 2],
}

impl Storage {
    pub fn conflicts(&self, other: &Self) -> bool {
        self.resource == other.resource
            && ((self.write[0] < other.end && other.start < self.write[1])
                || (other.write[0] < self.end && self.start < other.write[1]))
    }
}

pub(crate) fn topology(model: &IsaModel) -> Result<Vec<Storage>, String> {
    let mut resources = BTreeMap::new();
    let mut result = Vec::new();
    for (class, source) in super::sources(model)? {
        let group = &model.reg[&source];
        let declaration = group.storage.as_ref();
        let file = declaration
            .map(|s| s.file.clone())
            .unwrap_or_else(|| source.to_string());
        if file.trim().is_empty() {
            return Err("storage.file must not be empty".into());
        }
        let start = declaration.map_or(0, |s| s.offset);
        let end = start
            .checked_add(u32::from(class.bits()))
            .ok_or("physical value range overflow")?;
        let write = declaration.and_then(|s| s.write).unwrap_or([start, end]);
        if start >= end || write[0] > start || write[1] < end {
            return Err(format!(
                "[reg.{source}].storage.write does not contain {class} value range"
            ));
        }
        for i in 0..model.names_of(source)?.len() as u32 {
            let slot = group
                .base_index
                .unwrap_or(0)
                .checked_add(i)
                .ok_or("physical encoding index overflow")?;
            let index = declaration
                .map_or(0, |s| s.index)
                .checked_add(i)
                .ok_or("physical storage index overflow")?;
            let next = resources.len() as u32;
            let resource = *resources.entry((file.clone(), index)).or_insert(next);
            result.push(Storage {
                class,
                slot,
                resource,
                start,
                end,
                write,
            });
        }
    }
    Ok(result)
}

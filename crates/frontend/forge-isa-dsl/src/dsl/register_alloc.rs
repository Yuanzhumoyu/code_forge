//! 编译器与 CLI 共用可分配视图投影；宽视图不能在 ABI 检查时被丢弃。
use super::model::{IsaModel, RegClass};
use std::collections::BTreeMap;

mod inventory;
pub(crate) use inventory::{Inventory, inventory};
mod topology;
pub(crate) use topology::{Storage, topology};

/// 名字只用于解析到声明视图，后续保存／冲突检查统一读取物理区间。
pub(crate) fn named_storage<'a>(
    model: &IsaModel,
    topology: &'a [Storage],
    name: &str,
) -> Result<&'a Storage, String> {
    let (class, slot) = named(model, name)?;
    topology
        .iter()
        .find(|s| s.class == class && s.slot == slot)
        .ok_or_else(|| format!("undeclared physical storage for {name}"))
}

/// 显式物理名按全部声明组解析；隐式写入不能局限于主整数文件。
pub(crate) fn named(model: &IsaModel, name: &str) -> Result<(RegClass, u32), String> {
    let mut found = None;
    for (&class, group) in &model.reg {
        let index = model.name_to_idx(class)?.get(name).copied().or_else(|| {
            group
                .aliases
                .as_ref()?
                .get(name)?
                .checked_add(group.base_index.unwrap_or(0))
        });
        if let Some(index) = index {
            if found.is_some() {
                return Err(format!("ambiguous physical register {name}"));
            }
            found = Some((class, index));
        }
    }
    found.ok_or_else(|| format!("unknown physical register {name}"))
}

/// 编码组自身和无独立名字的值视图共用来源表。重复声明直接拒绝，
/// 防止某个 PReg 在名字目录和分配器里指向不同资源。
pub(crate) fn sources(model: &IsaModel) -> Result<BTreeMap<RegClass, RegClass>, String> {
    let mut result = BTreeMap::new();
    for (&source, group) in &model.reg {
        for class in std::iter::once(source).chain(group.views.iter().copied()) {
            if class.bits() == 0 {
                return Err(format!("[reg.{source}].views contains a zero-width class"));
            }
            if let Some(previous) = result.insert(class, source) {
                return Err(format!(
                    "physical view {class} declared by both {previous} and {source}"
                ));
            }
        }
    }
    Ok(result)
}

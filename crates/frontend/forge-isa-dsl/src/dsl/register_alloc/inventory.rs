//! ABI 可见的是具名视图；表下标、编码号与位宽必须分别保留。
//! 此投影同时供生成器与 CLI 使用，消费端不再自行压成两个寄存器区。
use super::{named, sources};
use crate::dsl::model::{IsaModel, RegClass};

pub(crate) struct View {
    pub name: String,
    pub aliases: Vec<String>,
    pub class: RegClass,
    pub slot: u32,
    pub pinned: bool,
    pub allocatable: bool,
}

pub(crate) struct Allocation {
    pub class: RegClass,
    pub count: u32,
    pub slots: Vec<u32>,
}

pub(crate) struct Inventory {
    pub views: Vec<View>,
    pub allocations: Vec<Allocation>,
    pub scratch: Vec<(RegClass, u32)>,
    pub link: Option<(RegClass, u32)>,
}

pub(crate) fn inventory(model: &IsaModel) -> Result<Inventory, String> {
    let topology = super::topology(model)?;
    let storage: std::collections::BTreeMap<_, _> =
        topology.iter().map(|s| ((s.class, s.slot), s)).collect();
    let scratch = model
        .machine_scratch()
        .iter()
        .map(|name| named(model, name))
        .collect::<Result<Vec<_>, _>>()?;
    let frame_bases = model
        .machine_frame()
        .into_iter()
        .flat_map(|f| std::iter::once(&f.sp).chain(f.fp.iter()));
    let mut pinned = Vec::new();
    for name in model.machine_reserved().iter().chain(frame_bases) {
        let reg = named(model, name)?;
        // 溢出会直接写暂存视图。即使普通分配器跳过二者，也不能让暂存覆盖平台
        // 寄存器或帧基址；名字、编码号都不能判定窄视图写入影响哪些位。
        if let Some(index) = scratch
            .iter()
            .position(|s| storage[s].conflicts(storage[&reg]))
        {
            return Err(format!(
                "[machine].scratch: {} 与固定用途寄存器 {name} 的物理存储冲突",
                model.machine_scratch()[index]
            ));
        }
        pinned.push(reg);
    }
    // ABI 禁用集合只包含固定用途；scratch 是可承载调用输入的临时资源。
    // 分配器则同时避开二者，不能将这一更强限制反投影为 ABI 池的缺口。
    let reserved: Vec<_> = pinned.iter().chain(&scratch).copied().collect();
    let mut allocations = Vec::new();
    for (class, source) in sources(model)? {
        let group = &model.reg[&source];
        let count = model.names_of(source)?.len() as u32;
        let limit = group.alloc_count.map_or(count, u32::from);
        if limit > count {
            return Err(format!(
                "[reg.{source}].alloc_count = {limit} 超过组大小 {count}"
            ));
        }
        let base = group.base_index.unwrap_or(0);
        let end = base.checked_add(limit).ok_or("寄存器分配范围溢出")?;
        let slots = (base..end)
            .filter(|slot| {
                !reserved
                    .iter()
                    .any(|r| storage[r].conflicts(storage[&(class, *slot)]))
            })
            .collect();
        allocations.push(Allocation {
            class,
            count,
            slots,
        });
    }
    let mut views = Vec::new();
    for (&class, group) in &model.reg {
        let names = crate::dsl::shared::group_names(group)?;
        for (index, name) in names.into_iter().enumerate() {
            let slot = group.base_index.unwrap_or(0) + index as u32;
            let aliases = group
                .aliases
                .iter()
                .flat_map(|a| a.iter())
                .filter(|(_, n)| **n == index as u32)
                .map(|(n, _)| n.clone())
                .collect();
            let allocatable = allocations
                .iter()
                .any(|a| a.class == class && a.slots.contains(&slot));
            views.push(View {
                name,
                aliases,
                class,
                slot,
                pinned: pinned
                    .iter()
                    .any(|r| storage[r].conflicts(storage[&(class, slot)])),
                allocatable,
            });
        }
    }
    let link = model
        .machine_link_reg()
        .map(|name| named(model, name))
        .transpose()?;
    Ok(Inventory {
        views,
        allocations,
        scratch,
        link,
    })
}

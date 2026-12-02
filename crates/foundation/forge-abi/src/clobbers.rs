//! 调用破坏集：可写视图减去保存义务，保留窄保存之外的高位。
use crate::plan::{Clobber, RegRef};
use forge_ir::{PReg, RegRegion, RegTopology};

pub(crate) fn call_clobbers(
    topology: &RegTopology,
    views: Vec<PReg>,
    saved: &[RegRef],
) -> Result<Vec<Clobber>, String> {
    let require = |p| {
        topology
            .get(p)
            .ok_or_else(|| format!("undeclared ABI physical view {p:?}"))
    };
    let mut remaining = Vec::new();
    for view in views {
        remaining.push(require(view)?.write);
    }
    remaining.sort_by_key(|r| (r.resource, r.start, r.end));
    let mut merged: Vec<RegRegion> = Vec::new();
    for region in remaining {
        if let Some(last) = merged.last_mut()
            && last.resource == region.resource
            && region.start <= last.end
        {
            last.end = last.end.max(region.end);
        } else {
            merged.push(region);
        }
    }
    for reg in saved {
        merged = subtract(merged, require(reg.preg())?.value);
    }
    // 剩余物理位区间投影回已声明视图。优先使用宽视图，允许偏移和异号别名，
    // 同一物理区间只发射一次；写入影响超出所有已声明视图时明确拒绝。
    let mut candidates = topology.views();
    candidates.sort_by_key(|(p, s)| {
        (
            std::cmp::Reverse(s.value.end - s.value.start),
            p.class,
            p.num,
        )
    });
    let mut result = Vec::new();
    for (reg, storage) in candidates {
        for region in &merged {
            if region.intersects(storage.value) {
                result.push(Clobber {
                    reg,
                    start: (region.start.max(storage.value.start) - storage.value.start) as u16,
                    end: (region.end.min(storage.value.end) - storage.value.start) as u16,
                });
            }
        }
        merged = subtract(merged, storage.value);
    }
    if !merged.is_empty() {
        return Err(format!(
            "ABI write regions have no declared value view: {merged:?}"
        ));
    }
    result.sort_by_key(|c| (c.reg.class, c.reg.num, c.start, c.end));
    Ok(result)
}

fn subtract(regions: Vec<RegRegion>, saved: RegRegion) -> Vec<RegRegion> {
    let mut result = Vec::new();
    for region in regions {
        if !region.intersects(saved) {
            result.push(region);
            continue;
        }
        if region.start < saved.start {
            result.push(RegRegion::new(region.resource, region.start, saved.start));
        }
        if saved.end < region.end {
            result.push(RegRegion::new(region.resource, saved.end, region.end));
        }
    }
    result
}

/// 钩子可修改计划，但不能送出空区间、越界区间或同时宣称相同位既保存又破坏。
pub(crate) fn validate(
    plan: &crate::AbiPlan,
    topology: &RegTopology,
) -> Result<(), crate::AbiError> {
    if plan
        .callee_saved
        .regs
        .iter()
        .any(|r| topology.get(r.preg()).is_none())
    {
        return Err(crate::AbiError::Unsupported {
            conv: plan.conv.clone(),
            what: "保存义务引用了未声明的物理视图".into(),
        });
    }
    for clobber in &plan.clobbers {
        if topology.get(clobber.reg).is_none()
            || clobber.start >= clobber.end
            || clobber.end > clobber.reg.class.bits()
            || plan
                .callee_saved
                .regs
                .iter()
                .any(|r| topology.affects(clobber.physical(), r.preg()))
        {
            return Err(crate::AbiError::Unsupported {
                conv: plan.conv.clone(),
                what: "调用破坏范围无效或与保存义务重叠".into(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_ir::{RegClass, RegStorage};

    #[test]
    fn offset_saves_split_writes_and_do_not_protect_an_independent_file() {
        for bits in [8, 16, 32] {
            let whole = PReg::new(401, RegClass::GPR(bits * 4));
            let middle = PReg::new(97, RegClass::GPR(bits));
            let independent = PReg::new(401, RegClass::FPR(bits * 4));
            let topology = RegTopology::new(
                [
                    (whole, RegRegion::new(900, 0, u32::from(bits) * 4)),
                    (
                        middle,
                        RegRegion::new(900, u32::from(bits), u32::from(bits) * 2),
                    ),
                    (independent, RegRegion::new(901, 0, u32::from(bits) * 4)),
                ]
                .map(|(p, r)| (p, RegStorage::new(r, r))),
            )
            .unwrap();
            let saved = RegRef {
                index: 3,
                slot: middle.num,
                class: middle.class,
                name: "middle".into(),
            };
            let clobbers = call_clobbers(&topology, vec![whole, independent], &[saved]).unwrap();
            let ranges: Vec<_> = clobbers
                .iter()
                .filter(|c| c.reg == whole)
                .map(|c| (c.start, c.end))
                .collect();
            assert_eq!(ranges, [(0, bits), (bits * 2, bits * 4)]);
            assert!(
                clobbers
                    .iter()
                    .any(|c| c.reg == independent && c.end == bits * 4)
            );
            assert!(
                clobbers
                    .iter()
                    .all(|c| !topology.affects(c.physical(), middle))
            );
        }
    }
}

//! 分配结果自检（独立文件：`state.rs` 撞规模棘轮，且这条不变量值得单独一处说清）。
//!
//! **不变量**：同一物理寄存器上不得出现重叠的活跃区间。
//!
//! 一旦被破坏，机器码里就会出现"两个同时活着的值共用一个寄存器"——表现是**静默错值**
//! 或 AV（v27 M6 实测：LICM 外提 `StackAddr` 后，循环头块发出
//! `MovRMem { dst: RAX, … }` 紧接 `StoreMemR { src: RAX, src2: RAX }`，
//! store 的地址寄存器被分成了上一条 load 的目标）。分配器出错必须**响亮**，
//! 不能交给运行期去踩内存。
//!
//! 归属：这是**分配器**的自检（它自己的不变量），所以住在 `regalloc_bt/` 而不是别处。

use std::collections::HashMap;

use forge_ir::{IrError, PReg, RegStorage, RegTopology, XReg};

use super::dense::DenseMap;
use super::liverange;
use crate::pipeline::alloc_result::SpillSlot;

#[derive(Clone, Copy)]
struct AssignedSegment {
    reg: PReg,
    storage: RegStorage,
    start: u64,
    end: u64,
    vreg: u32,
}

/// 校验 `assignments` 里每个物理寄存器上的活跃段两两不重叠。
///
/// - 半开区间 `[start, end)`：端点相接不算重叠（一个值死在某点、另一个生在同一个点
///   是允许的——这正是线性扫描的复用机会）；
/// - 有 spill 槽的 vreg 跳过（它没有物理寄存器）；
/// - 物理冲突读取后端拓扑：别名可以异号，同号也可以属于独立文件。
pub(super) fn verify_no_overlap(
    assignments: &DenseMap<PReg>,
    spill_slots: &DenseMap<SpillSlot>,
    intervals: &DenseMap<liverange::LiveInterval>,
    diagnostics: &crate::pipeline::trace::FunctionDiagnostics,
    topology: &RegTopology,
) -> Result<(), IrError> {
    // 拓扑在分组时读取一次；资源内的写入和值范围保留完整事实，不按寄存器号或类猜别名。
    let mut by_reg: HashMap<u32, Vec<AssignedSegment>> = HashMap::new();
    for (vreg, preg) in assignments.iter() {
        if spill_slots.contains_key(vreg) {
            continue;
        }
        let Some(iv) = intervals.get(vreg) else {
            continue;
        };
        let storage = topology.require(*preg);
        for seg in &iv.segments {
            // 空的半开区间没有活值，不能与包含该程序点的其它区间形成冲突。
            if seg.start == seg.end {
                continue;
            }
            by_reg
                .entry(storage.value.resource)
                .or_default()
                .push(AssignedSegment {
                    reg: *preg,
                    storage,
                    start: seg.start.raw(),
                    end: seg.end.raw(),
                    vreg: vreg.index(),
                });
        }
    }

    if diagnostics.enabled(crate::Trace::RegAllocCheck) {
        let total: usize = by_reg.values().map(|v| v.len()).sum();
        eprintln!(
            "[regalloc-selfcheck] 已分配 vreg={} 寄存器组={} 活跃段={}",
            assignments.len(),
            by_reg.len(),
            total
        );
    }

    for (resource, mut segs) in by_reg {
        segs.sort_by_key(|segment| (segment.start, segment.end, segment.vreg));
        let mut active: Vec<&AssignedSegment> = Vec::new();
        for current in &segs {
            // 扫描线只保留仍活跃的区间，端点相接立即释放。连续复用同一寄存器时，
            // 排序之外只做线性工作；比较量由同时活跃的子视图数决定，不再随历史段数平方增长。
            active.retain(|previous| previous.end > current.start);
            for previous in &active {
                // 与 RegTopology::conflicts 相同：清高位写入仍会破坏另一视图的有效值。
                if previous.storage.write.intersects(current.storage.value)
                    || current.storage.write.intersects(previous.storage.value)
                {
                    let AssignedSegment {
                        reg: c1,
                        start: s1,
                        end: e1,
                        vreg: v1,
                        ..
                    } = **previous;
                    let AssignedSegment {
                        reg: c2,
                        start: s2,
                        end: e2,
                        vreg: v2,
                        ..
                    } = *current;
                    return Err(IrError::Internal(format!(
                        "寄存器分配自检失败：物理资源 {resource} 的 {c1:?} 上 v{v1} [{s1},{e1}) 与 \
                         {c2:?} 上 v{v2} [{s2},{e2}) 的活跃区间重叠——两个同时活着的值被分到同一寄存器，\
                         机器码会静默错值（见 regalloc_bt/verify.rs 的说明）"
                    )));
                }
            }
            active.push(current);
        }
    }
    Ok(())
}

/// **诊断探针**（`FORGE_VERIFY_SPILL_LIVE=1`）：报告"**活值被驱逐**"。
/// 活值被驱逐时，寄存器里的值与槽里的值可能**分叉**（槽是权威副本：def 走 scratch
/// 直接写槽，寄存器里往往是陈旧值）。这条只在**跨调用/跨块**的压力形状下出现，
/// 是"循环携带值 × 调用"那类红点的取证入口——**不要**据此改回"驱逐时落槽"：
/// 2026-10-19 实测该改法会让 `jit_stack_params_with_call` 等多台原本绿的用例立刻红
/// （陈旧值覆盖了槽里的正确值）。要放到 `spill_vreg` 的调用点，保持 `state.rs` 的规模。
pub(super) fn report_live_eviction(
    vreg: XReg,
    point: super::liverange::ProgPoint,
    preg: Option<PReg>,
    has_slot: bool,
) {
    eprintln!(
        "[spill-live] v{} 在 {point:?} 被驱逐但仍有后续使用（preg={preg:?}，已落槽={has_slot}）\
         ——寄存器里的当前值与槽里的权威副本可能分叉",
        vreg.index()
    );
}

/// `FORGE_TRACE_ALLOC`：值从空闲池拿到寄存器。
pub(super) fn trace_assign_free(
    vreg: XReg,
    preg: PReg,
    point: super::liverange::ProgPoint,
    diagnostics: &crate::pipeline::trace::FunctionDiagnostics,
) {
    if diagnostics.enabled(crate::Trace::Allocate) {
        eprintln!("[alloc] v{} -> {preg} at {point:?} (free)", vreg.index());
    }
}

/// `FORGE_TRACE_ALLOC`：无空闲寄存器，进入驱逐路径。
pub(super) fn trace_evict(
    vreg: XReg,
    point: super::liverange::ProgPoint,
    diagnostics: &crate::pipeline::trace::FunctionDiagnostics,
) {
    if diagnostics.enabled(crate::Trace::Allocate) {
        eprintln!("[alloc] v{} evict at {point:?}", vreg.index());
    }
}

/// `FORGE_TRACE_ALLOC/SPILL`：溢出值 reload 拿到寄存器。
pub(super) fn trace_reload(vreg: XReg, preg: PReg, point: super::liverange::ProgPoint) {
    eprintln!("[reload] v{} at {point:?} -> {preg}", vreg.index());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::liverange::{LiveInterval, LiveSegment, ProgPoint};
    use forge_ir::{RegClass, XReg};

    fn iv(vreg: XReg, lo: u32, hi: u32) -> LiveInterval {
        let mut iv = LiveInterval::new(vreg, vreg.class());
        // `ProgPoint` 的构造器是私有的：用 `new(block, inst)`（内部 ×2）造有序点。
        iv.segments.push(LiveSegment::new(
            ProgPoint::new(0, lo),
            ProgPoint::new(0, hi),
        ));
        iv
    }

    /// **跨宽度类同号必须比较**：GPR(4)/GPR(8) 的同一个编号是同一个物理寄存器。
    /// 旧实现按 `(num, class)` 分组 ⇒ 这两者永远不在同一组、永不比较（最直接的漏检点）。
    #[test]
    fn cross_width_classes_on_the_same_number_are_compared() {
        let a = XReg::new(1, RegClass::GPR(4));
        let b = XReg::new(2, RegClass::GPR(8));
        let mut assignments = HashMap::new();
        assignments.insert(a, PReg::new(5, RegClass::GPR(4)));
        assignments.insert(b, PReg::new(5, RegClass::GPR(8)));
        let mut intervals = HashMap::new();
        intervals.insert(a, iv(a, 0, 10));
        intervals.insert(b, iv(b, 5, 15));

        let err = verify_no_overlap(
            &DenseMap::from_pairs(assignments),
            &DenseMap::<SpillSlot>::new(),
            &DenseMap::from_pairs(intervals),
            &Default::default(),
            &crate::pipeline::alloc_config::test_topology(),
        )
        .expect_err("跨宽度类同号 + 区间重叠必须报错");
        let msg = format!("{err}");
        assert!(msg.contains("重叠"), "{msg}");
    }

    /// 不同寄存器文件（GPR vs FPR）同号是**两个**物理寄存器——不能误报。
    #[test]
    fn different_register_files_on_the_same_number_do_not_conflict() {
        let a = XReg::new(1, RegClass::GPR(8));
        let b = XReg::new(2, RegClass::FPR(8));
        let mut assignments = HashMap::new();
        assignments.insert(a, PReg::new(5, RegClass::GPR(8)));
        assignments.insert(b, PReg::new(5, RegClass::FPR(8)));
        let mut intervals = HashMap::new();
        intervals.insert(a, iv(a, 0, 10));
        intervals.insert(b, iv(b, 5, 15));

        verify_no_overlap(
            &DenseMap::from_pairs(assignments),
            &DenseMap::<SpillSlot>::new(),
            &DenseMap::from_pairs(intervals),
            &Default::default(),
            &crate::pipeline::alloc_config::test_topology(),
        )
        .expect("GPR 与 FPR 同号不该报冲突");
    }

    #[test]
    fn lifetime_holes_touching_endpoints_and_empty_segments_do_not_conflict() {
        let class = RegClass::GPR(16);
        let preg = PReg::new(91, class);
        let storage = forge_ir::RegRegion::new(u32::MAX, 0, 16);
        let topology =
            RegTopology::new([(preg, forge_ir::RegStorage::new(storage, storage))]).unwrap();
        let a = XReg::new(1, class);
        let b = XReg::new(2, class);
        let empty = XReg::new(3, class);
        let mut first = iv(a, 0, 2);
        first
            .segments
            .push(LiveSegment::new(ProgPoint::new(0, 4), ProgPoint::new(0, 6)));
        let assignments = HashMap::from([(a, preg), (b, preg), (empty, preg)]);
        let intervals = HashMap::from([(a, first), (b, iv(b, 2, 4)), (empty, iv(empty, 1, 1))]);
        verify_no_overlap(
            &DenseMap::from_pairs(assignments),
            &DenseMap::<SpillSlot>::new(),
            &DenseMap::from_pairs(intervals),
            &Default::default(),
            &topology,
        )
        .unwrap();
    }

    #[test]
    fn physical_subviews_follow_declared_storage_and_widening_writes() {
        use forge_ir::{RegRegion, RegStorage};
        let class = RegClass::GPR(8);
        let low = PReg::new(81, class);
        let high = PReg::new(37, class);
        let alias = PReg::new(99, class);
        let region = |start, end| RegRegion::new(17, start, end);
        let views = [
            (low, RegStorage::new(region(0, 8), region(0, 8))),
            (high, RegStorage::new(region(8, 16), region(8, 16))),
            (alias, RegStorage::new(region(0, 8), region(0, 8))),
        ];
        let a = XReg::new(1, class);
        let b = XReg::new(2, class);
        let intervals = HashMap::from([(a, iv(a, 0, 10)), (b, iv(b, 2, 8))]);
        let assignments = HashMap::from([(a, low), (b, high)]);
        let topology = RegTopology::new(views).unwrap();
        verify_no_overlap(
            &DenseMap::from_pairs(assignments.clone()),
            &DenseMap::<SpillSlot>::new(),
            &DenseMap::from_pairs(intervals.clone()),
            &Default::default(),
            &topology,
        )
        .unwrap();
        let aliases = HashMap::from([(a, low), (b, alias)]);
        assert!(
            verify_no_overlap(
                &DenseMap::from_pairs(aliases),
                &DenseMap::<SpillSlot>::new(),
                &DenseMap::from_pairs(intervals.clone()),
                &Default::default(),
                &topology
            )
            .is_err()
        );
        let mut widening = views;
        widening[0].1.write = region(0, 16);
        let topology = RegTopology::new(widening).unwrap();
        assert!(
            verify_no_overlap(
                &DenseMap::from_pairs(assignments),
                &DenseMap::<SpillSlot>::new(),
                &DenseMap::from_pairs(intervals),
                &Default::default(),
                &topology
            )
            .is_err()
        );
    }

    #[test]
    fn sweep_matches_independent_pairwise_oracle_for_fragmented_aliases() {
        use forge_ir::{RegRegion, RegStorage};
        // 独立两两参照覆盖碎片、空段、同起点、编码异号别名、同号独立资源与写入扩展。
        // 确定数据生成不依赖目标宿主、随机种子或生产扫描线的排序和活动集合。
        let class = RegClass::GPR(8);
        let regs = [
            PReg::new(0, class),
            PReg::new(5, class),
            PReg::new(17, class),
            PReg::new(0, RegClass::FPR(8)),
        ];
        let region = |resource, start, end| RegRegion::new(resource, start, end);
        let topology = RegTopology::new([
            (
                regs[0],
                RegStorage::new(region(71, 0, 8), region(71, 0, 16)),
            ),
            (
                regs[1],
                RegStorage::new(region(71, 8, 16), region(71, 8, 16)),
            ),
            (regs[2], RegStorage::new(region(71, 0, 8), region(71, 0, 8))),
            (regs[3], RegStorage::new(region(99, 0, 8), region(99, 0, 8))),
        ])
        .unwrap();
        for scenario in 0..128_u32 {
            let mut assignments = HashMap::new();
            let mut intervals = HashMap::new();
            let mut segments = Vec::new();
            for index in 0..12_u32 {
                let preg = regs[((scenario + index * 3) % 4) as usize];
                let vreg = XReg::new(index, preg.class);
                let mut interval = iv(vreg, 0, 0);
                interval.segments.clear();
                for fragment in 0..3_u32 {
                    let start = (scenario * 13 + index * 7 + fragment * 11) % 37;
                    let end = start + (scenario + index + fragment) % 5;
                    interval.segments.push(LiveSegment::new(
                        ProgPoint::new(0, start),
                        ProgPoint::new(0, end),
                    ));
                    if start < end {
                        segments.push((preg, start, end));
                    }
                }
                assignments.insert(vreg, preg);
                intervals.insert(vreg, interval);
            }
            let mut expected_conflict = false;
            for (index, &(a, start, end)) in segments.iter().enumerate() {
                for &(b, other_start, other_end) in &segments[index + 1..] {
                    expected_conflict |=
                        start < other_end && other_start < end && topology.conflicts(a, b);
                }
            }
            let actual = verify_no_overlap(
                &DenseMap::from_pairs(assignments),
                &DenseMap::<SpillSlot>::new(),
                &DenseMap::from_pairs(intervals),
                &Default::default(),
                &topology,
            );
            assert_eq!(actual.is_err(), expected_conflict, "scenario {scenario}");
        }
    }
}

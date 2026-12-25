//! Ion/regalloc2 风格预分析（Phase 1）：
//! 1. **全局 Clobber 预知**：在分配前计算每个活跃区间会跨越的全部物理破坏（call / 固定 clobber），
//!    分配时优先选不与未来 clobber 冲突的候选寄存器，根除「先误分进 caller-saved/RCX/RDX、
//!    再在调用/移位点被迫全区间溢出」的级联 spill。
//! 2. **Move / ReuseInput Bundle 合并提示**：识别相邻且区间不重叠的搬运/两地址操作数对，
//!    引导分配器赋予同一物理寄存器，配合 emission 的自搬移零字节消除直接删去冗余 `mov`。
//! 3. **循环深度与重物化权重**：基于 CFG 回边估算循环深度并结合使用密度、纯常量重物化折扣，
//!    为高压驱逐提供 Ion 风格的优先级评分。

use super::dense::DenseMap;
use crate::machine::inst::{MachineInst, OperandConstraint, OperandRole};
use crate::machine::lowering::OperandBind;
use crate::pipeline::liverange::{LiveInterval, ProgPoint};
use forge_ir::{PReg, RegClobber, RegTopology, XReg};
use smallvec::SmallVec;

/// Ion 预分析只读上下文（按稠密 `XReg` 下标 O(1) 查询）。
pub(super) struct IonContext {
    /// 每个 `XReg` 在其活跃期间（不含纯 use 端点）会遭遇的物理破坏集合。
    clobbers: DenseMap<SmallVec<[RegClobber; 4]>>,
    /// 优先合并的伙伴 `XReg`（来自无冲突 `is_move()` 或 `ReuseInput`）。
    coalesce_partner: DenseMap<XReg>,
    /// 每个 `XReg` 的溢出代价权重（越高越应留在寄存器中）。
    spill_weight: DenseMap<u64>,
}

impl IonContext {
    /// 针对当前 VCode、指令绑定表、破坏集与活跃区间构建 Ion 预分析数据。
    pub(super) fn build<I: MachineInst>(
        vcode: &crate::VCode<I>,
        inst_ops: &[SmallVec<[OperandBind; 2]>],
        clobber_map: &[Vec<RegClobber>],
        intervals: &DenseMap<LiveInterval>,
    ) -> Self {
        let clobbers = compute_interval_clobbers(vcode, inst_ops, clobber_map, intervals);
        let coalesce_partner = compute_coalesce_hints(vcode, inst_ops, intervals);
        // 小函数（活跃区间数 <= 8）物理寄存器充裕，不会触发驱逐，跳过循环深度与权重计算以消除固定开销。
        if intervals.len() <= 8 {
            return Self {
                clobbers,
                coalesce_partner,
                spill_weight: DenseMap::new(),
            };
        }
        let loop_depths = estimate_block_loop_depths(vcode);
        let spill_weight = compute_spill_weights(vcode, inst_ops, intervals, &loop_depths);
        Self {
            clobbers,
            coalesce_partner,
            spill_weight,
        }
    }

    /// O0 极速预分析：仅计算 clobber 避让与无冲突搬移合并提示，跳过循环深度与溢出权重计算。
    ///
    /// 无 clobber 的函数走零分配快检；含调用/移位的函数可借此避开 caller-saved 级联溢出。
    pub(super) fn build_fast<I: MachineInst>(
        vcode: &crate::VCode<I>,
        inst_ops: &[SmallVec<[OperandBind; 2]>],
        clobber_map: &[Vec<RegClobber>],
        intervals: &DenseMap<LiveInterval>,
    ) -> Self {
        let clobbers = compute_interval_clobbers(vcode, inst_ops, clobber_map, intervals);
        let coalesce_partner = compute_coalesce_hints(vcode, inst_ops, intervals);
        Self {
            clobbers,
            coalesce_partner,
            spill_weight: DenseMap::new(),
        }
    }

    /// 查询 `vreg` 的整个生命周期是否会被物理视图 `preg` 上的任意未来 clobber 破坏。
    pub(super) fn conflicts_with_future_clobber(
        &self,
        vreg: XReg,
        preg: PReg,
        topology: &RegTopology,
    ) -> bool {
        let Some(list) = self.clobbers.get(&vreg) else {
            return false;
        };
        list.iter().any(|c| topology.affects(*c, preg))
    }

    /// 查询 `vreg` 的优先合并伙伴。
    pub(super) fn coalesce_partner(&self, vreg: XReg) -> Option<XReg> {
        self.coalesce_partner.get(&vreg).copied()
    }

    /// 查询 `vreg` 的溢出代价权重（缺失时返回默认中等权重）。
    pub(super) fn spill_weight(&self, vreg: XReg) -> u64 {
        self.spill_weight.get(&vreg).copied().unwrap_or(100)
    }
}

/// 通过基本块后继回边（`succ <= block`）轻量估算每个基本块的循环嵌套深度。
fn estimate_block_loop_depths<I: MachineInst>(vcode: &crate::VCode<I>) -> Vec<u32> {
    let num_blocks = vcode.num_blocks();
    let mut depths = vec![0u32; num_blocks];
    if num_blocks <= 1 {
        return depths;
    }
    let mut ir_to_idx: forge_ir::entity::map::SecondaryMap<forge_ir::Block, usize> =
        forge_ir::entity::map::SecondaryMap::new();
    for (bi, block) in vcode.blocks().enumerate() {
        ir_to_idx.insert(block.ir_block, bi);
    }
    for (bi, block) in vcode.blocks().enumerate() {
        for inst in &block.instructions {
            for target_ir in inst.branch_targets() {
                if let Some(&target) = ir_to_idx.get(target_ir)
                    && target <= bi
                {
                    for depth in &mut depths[target..=bi] {
                        *depth = depth.saturating_add(1);
                    }
                }
            }
        }
    }
    depths
}

/// 收集每个活跃区间跨越的所有指令级/规则级 `RegClobber`。
///
/// 仅当区间在指令的写入点 `def_point` 仍活跃（且不是本指令的 def），
/// 才视为会被该指令的 clobber 破坏。纯 use 端点在指令读阶段消费，不受写阶段 clobber 影响。
fn compute_interval_clobbers<I: MachineInst>(
    vcode: &crate::VCode<I>,
    inst_ops: &[SmallVec<[OperandBind; 2]>],
    clobber_map: &[Vec<RegClobber>],
    intervals: &DenseMap<LiveInterval>,
) -> DenseMap<SmallVec<[RegClobber; 4]>> {
    // 零分配快检：纯叶函数（无规则级/指令级 clobber）直接短路返回。
    let has_any_clobber = clobber_map.iter().any(|c| !c.is_empty())
        || vcode.blocks().any(|b| {
            b.instructions
                .iter()
                .any(|inst| !inst.clobbers().is_empty())
        });
    if !has_any_clobber {
        return DenseMap::new();
    }
    let mut clobber_sites: Vec<(ProgPoint, SmallVec<[RegClobber; 4]>, SmallVec<[XReg; 4]>)> =
        Vec::new();
    let mut gi = 0usize;
    for (bi, block) in vcode.blocks().enumerate() {
        let block_u32 = bi as u32;
        for (ii, inst) in block.instructions.iter().enumerate() {
            let mut site_clobbers: SmallVec<[RegClobber; 4]> = SmallVec::new();
            if let Some(cs) = clobber_map.get(gi) {
                site_clobbers.extend_from_slice(cs);
            }
            site_clobbers.extend_from_slice(inst.clobbers());
            if !site_clobbers.is_empty() {
                let def_pt = ProgPoint::inst_end(block_u32, ii as u32);
                let mut touched: SmallVec<[XReg; 4]> = SmallVec::new();
                if let Some(binds) = inst_ops.get(gi) {
                    for b in binds {
                        if !touched.contains(&b.vreg) {
                            touched.push(b.vreg);
                        }
                    }
                }
                clobber_sites.push((def_pt, site_clobbers, touched));
            }
            gi += 1;
        }
    }

    let mut result: DenseMap<SmallVec<[RegClobber; 4]>> = DenseMap::new();
    if clobber_sites.is_empty() {
        return result;
    }

    // 对每个区间，利用有序 `clobber_sites` 二分定位区间起止范围内的破坏点。
    for (&vreg, iv) in intervals.iter() {
        if iv.segments.is_empty() {
            continue;
        }
        let mut acc: SmallVec<[RegClobber; 4]> = SmallVec::new();
        for seg in &iv.segments {
            let lo = clobber_sites.partition_point(|(pt, _, _)| *pt < seg.start);
            let hi = clobber_sites.partition_point(|(pt, _, _)| *pt < seg.end);
            for (_, site_clobbers, touched) in &clobber_sites[lo..hi] {
                if touched.contains(&vreg) {
                    continue;
                }
                for &c in site_clobbers {
                    if !acc.contains(&c) {
                        acc.push(c);
                    }
                }
            }
        }
        if !acc.is_empty() {
            result.insert(vreg, acc);
        }
    }
    result
}

/// 判断两个活跃区间是否在程序点上严格互斥（允许恰好首尾相接，即 `a.end <= b.start`）。
fn intervals_disjoint(a: &LiveInterval, b: &LiveInterval) -> bool {
    let (mut i, mut j) = (0usize, 0usize);
    while i < a.segments.len() && j < b.segments.len() {
        let sa = a.segments[i];
        let sb = b.segments[j];
        if sa.overlaps(&sb) {
            return false;
        }
        if sa.end <= sb.start {
            i += 1;
        } else {
            j += 1;
        }
    }
    true
}

/// 收集 `is_move()` 与 `OperandConstraint::ReuseInput` 的无冲突合并提示。
fn compute_coalesce_hints<I: MachineInst>(
    vcode: &crate::VCode<I>,
    inst_ops: &[SmallVec<[OperandBind; 2]>],
    intervals: &DenseMap<LiveInterval>,
) -> DenseMap<XReg> {
    let mut hints: DenseMap<XReg> = DenseMap::new();
    let mut gi = 0usize;
    for block in vcode.blocks() {
        for inst in &block.instructions {
            let binds = inst_ops.get(gi).map(|s| s.as_slice()).unwrap_or(&[]);
            gi += 1;
            if binds.is_empty() {
                continue;
            }
            // 1) 纯 reg→reg 搬运：若 def 与 src 区间不重叠，配对合并。
            if inst.is_move().is_some()
                && let (Some(def_b), Some(use_b)) = (
                    binds.iter().find(|b| b.role == OperandRole::Def),
                    binds.iter().find(|b| b.role == OperandRole::Use),
                )
                && def_b.vreg != use_b.vreg
                && def_b.vreg.class() == use_b.vreg.class()
                && let (Some(iv_d), Some(iv_u)) =
                    (intervals.get(&def_b.vreg), intervals.get(&use_b.vreg))
                && intervals_disjoint(iv_d, iv_u)
            {
                if !hints.contains_key(&def_b.vreg) {
                    hints.insert(def_b.vreg, use_b.vreg);
                }
                if !hints.contains_key(&use_b.vreg) {
                    hints.insert(use_b.vreg, def_b.vreg);
                }
            }

            // 2) 两地址 ReuseInput 约束：优先引导 dst 与对应输入共享寄存器。
            let def_constraints = inst.def_constraints();
            if !def_constraints.is_empty() {
                let defs: SmallVec<[XReg; 4]> = binds
                    .iter()
                    .filter(|b| b.role == OperandRole::Def)
                    .map(|b| b.vreg)
                    .collect();
                let uses: SmallVec<[XReg; 4]> = binds
                    .iter()
                    .filter(|b| b.role == OperandRole::Use)
                    .map(|b| b.vreg)
                    .collect();
                for (di, &def_vreg) in defs.iter().enumerate() {
                    if let Some(&OperandConstraint::ReuseInput(input_idx)) = def_constraints.get(di)
                        && let Some(&src_vreg) = uses.get(input_idx)
                        && def_vreg != src_vreg
                        && def_vreg.class() == src_vreg.class()
                        && let (Some(iv_d), Some(iv_u)) =
                            (intervals.get(&def_vreg), intervals.get(&src_vreg))
                        && intervals_disjoint(iv_d, iv_u)
                    {
                        if !hints.contains_key(&def_vreg) {
                            hints.insert(def_vreg, src_vreg);
                        }
                        if !hints.contains_key(&src_vreg) {
                            hints.insert(src_vreg, def_vreg);
                        }
                    }
                }
            }
        }
    }
    hints
}

/// 计算每个 `XReg` 的 Ion 溢出代价权重：循环深度权重 × 使用密度 × 重物化折扣。
fn compute_spill_weights<I: MachineInst>(
    vcode: &crate::VCode<I>,
    inst_ops: &[SmallVec<[OperandBind; 2]>],
    intervals: &DenseMap<LiveInterval>,
    loop_depths: &[u32],
) -> DenseMap<u64> {
    // 识别纯常量/廉价可重物化定义（无副作用且无寄存器输入的单 def）。
    let mut remat_friendly: DenseMap<bool> = DenseMap::new();
    let mut gi = 0usize;
    for block in vcode.blocks() {
        for inst in &block.instructions {
            let binds = inst_ops.get(gi).map(|s| s.as_slice()).unwrap_or(&[]);
            gi += 1;
            if !inst.has_side_effects() {
                let has_use = binds.iter().any(|b| b.role == OperandRole::Use);
                if !has_use {
                    for b in binds.iter().filter(|b| b.role == OperandRole::Def) {
                        remat_friendly.insert(b.vreg, true);
                    }
                }
            }
        }
    }

    let mut weights: DenseMap<u64> = DenseMap::new();
    for (&vreg, iv) in intervals.iter() {
        let mut raw_score: u64 = 0;
        for pt in iv.uses.iter().chain(iv.defs.iter()) {
            let block_idx = (pt.raw() / ProgPoint::BLOCK_STRIDE) as usize;
            let depth = loop_depths.get(block_idx).copied().unwrap_or(0).min(4);
            raw_score = raw_score.saturating_add(10u64.pow(depth));
        }
        // 估算区间跨度（按指令数），短高频区间权重更高，长低频区间更适合溢出。
        let span_insts: u64 = iv
            .segments
            .iter()
            .map(|s| {
                let s_blk = s.start.raw() / ProgPoint::BLOCK_STRIDE;
                let e_blk = s.end.raw() / ProgPoint::BLOCK_STRIDE;
                if s_blk == e_blk {
                    ((s.end.raw() - s.start.raw()) / 2).max(1)
                } else {
                    (e_blk - s_blk).saturating_mul(16).max(1)
                }
            })
            .sum::<u64>()
            .max(1);
        let mut weight = raw_score.saturating_mul(100) / span_insts;
        if iv.defs.len() == 1 && remat_friendly.get(&vreg).copied().unwrap_or(false) {
            weight = (weight / 2).max(1);
        }
        weights.insert(vreg, weight.max(1));
    }
    weights
}

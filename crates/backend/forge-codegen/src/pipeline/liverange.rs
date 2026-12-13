//! LiveInterval — 活跃区间系统。
//!
//! 替代旧的 `HashMap<VReg, (usize, usize)>` 单区间表示，
//! 支持 lifetime holes 与 use positions。

use super::liverange_support::{BitSet, DenseXRegs};
use forge_ir::entity::map::SecondaryMap;
use forge_ir::*;
use std::collections::HashMap;

/// 程序点 — VCode 中的精确位置。
///
/// 编码: 高 32 bit = block_index, 低 32 bit = instruction_index * 2.
/// 每个指令占两个程序点: 偶数 = use/输入, 奇数 = def/输出.
///
/// **为什么是 u64**（v27 M6-77）：原实现用 u32（高 16 位块号 + 低 16 位指令号×2），
/// 于是**单块超过 32768 条指令**时位置会越界撞进下一块的区间 ⇒ 活区间排序错乱
/// ⇒ 两个真正重叠的值被判成不重叠、被分到同一物理寄存器 ⇒ 运行期错值/AV。
/// 实测：`-C opt-level=2` 下同一函数里 ~80 条 `u128` 乘法链（≈ 5000+ 条指令）就会触发，
/// 分配器自检报"活跃区间重叠"（`WA-50`）。块步长取 2^32 后，单块可容纳 2^31 条指令。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProgPoint(u64);

impl ProgPoint {
    /// 每个块的程序点跨度（单块最多 2^31 条指令）。
    pub const BLOCK_STRIDE: u64 = 1u64 << 32;

    /// 从 (block_index, instruction_index_in_block) 构造程序点。
    /// instruction_index 自动翻倍以预留 use/def 空间。
    pub fn new(block: u32, inst: u32) -> Self {
        ProgPoint(u64::from(block) * Self::BLOCK_STRIDE + u64::from(inst) * 2)
    }

    /// 程序点之前的位置。
    pub fn before(self) -> ProgPoint {
        ProgPoint(self.0.saturating_sub(1))
    }

    /// 程序点之后的位置。
    pub fn after(self) -> ProgPoint {
        ProgPoint(self.0.saturating_add(1))
    }

    /// 一条指令的起始程序点（use 位置）。
    pub fn inst_start(block: u32, inst: u32) -> ProgPoint {
        ProgPoint::new(block, inst)
    }

    /// 一条指令的结束程序点（def 位置）。
    pub fn inst_end(block: u32, inst: u32) -> ProgPoint {
        ProgPoint::new(block, inst).after()
    }

    /// 最大值（用于 "永远不被使用的下一个使用点"）。
    pub const MAX: ProgPoint = ProgPoint(u64::MAX);

    /// 获取原始值。
    pub fn raw(self) -> u64 {
        self.0
    }
}

/// 单个活跃段 [start, end) — start inclusive, end exclusive.
#[derive(Clone, Copy, Debug)]
pub struct LiveSegment {
    pub start: ProgPoint,
    pub end: ProgPoint,
}

impl LiveSegment {
    pub fn new(start: ProgPoint, end: ProgPoint) -> Self {
        debug_assert!(start <= end, "LiveSegment: start after end");
        Self { start, end }
    }

    /// 此段是否包含给定程序点。
    pub fn contains(&self, point: ProgPoint) -> bool {
        self.start <= point && point < self.end
    }

    /// 两段是否重叠。
    pub fn overlaps(&self, other: &LiveSegment) -> bool {
        self.start < other.end && other.start < self.end
    }
}

/// 含 lifetime holes 的活跃区间。
///
/// 每个 XReg 对应一个 LiveInterval。
/// segments 有序、不相交，表示 VReg 的各个活跃阶段。
#[derive(Clone, Debug)]
pub struct LiveInterval {
    pub vreg: XReg,
    pub reg_class: RegClass,
    /// 有序、不相交的活跃段
    pub segments: Vec<LiveSegment>,
    /// 使用点列表（按程序点排序），用于 spill 启发式
    pub uses: Vec<ProgPoint>,
    /// 定义点列表
    pub defs: Vec<ProgPoint>,
}

impl LiveInterval {
    /// 创建一个新的活跃区间。
    pub fn new(vreg: XReg, reg_class: RegClass) -> Self {
        Self {
            vreg,
            reg_class,
            segments: Vec::new(),
            uses: Vec::new(),
            defs: Vec::new(),
        }
    }

    /// 添加一个定义点。
    pub fn add_def(&mut self, point: ProgPoint) {
        self.defs.push(point);
    }

    /// 添加一个使用点。
    pub fn add_use(&mut self, point: ProgPoint) {
        self.uses.push(point);
    }

    /// 扩展当前段或开始新段以覆盖 point。
    ///
    /// **顺序无关**（2026-11-01 修）：旧实现在 `last.end > point` 时**无条件**早退，
    /// 于是"point 落在最后一段**之前**"（典型：stage-1.5 对形参 `cover(func_start)`，
    /// 之后的段都在函数体里）根本不覆盖——那句话成了空操作，形参的区间起点永远不是
    /// 函数入口。现在只有"确实已被某段覆盖"才早退，其余交给 [`Self::cover_range`]
    /// （它负责插入 + 合并 + 保序）。
    ///
    /// 快路径（升序追加，占全部调用）保持原样，包括把 `last.end == point.before()`
    /// 这种 1 点微间隙桥接掉——`inst_end(2i+1)` 与下一条 `inst_start(2i+2)` 差 1，
    /// 不桥接就会让"def → 紧随其后的 use"退化成两段。
    pub fn cover(&mut self, point: ProgPoint) {
        let point_after = point.after();
        // 先把最后一段的边界取出来（值拷贝），免得同时借用 `self`。
        if let Some((last_start, last_end)) = self.segments.last().map(|s| (s.start, s.end)) {
            if last_end > point {
                // 已被覆盖（start <= point < end）才什么都不用做。
                if last_start <= point {
                    return;
                }
                // point 在最后一段**之前**：插入 + 合并（冷路径，只在 stage-1.5 之类
                // 把区间起点提前的场景出现）。`cover_range` 负责保序与合并。
                self.cover_range(point, point);
                return;
            }
            if last_end == point || last_end == point.before() {
                // 相邻或刚好在段末 — 合并扩展，消除 ProgPoint 的 1-point 微间隙
                if let Some(last) = self.segments.last_mut() {
                    last.end = point_after;
                }
                return;
            }
        }
        // 开始新段
        self.segments.push(LiveSegment::new(point, point_after));
    }

    /// 区间是否包含给定程序点。
    pub fn contains(&self, point: ProgPoint) -> bool {
        self.segments.iter().any(|seg| seg.contains(point))
    }

    /// **把 `[start, end]` 整段都标成活跃**（同一块内的"定义 → 使用"跨度）。
    ///
    /// 为什么需要：`cover(point)` 只覆盖单点（`[p, p+1)`），且只在"相邻"时合并。
    /// 于是一个值"在 #0 定义、在 #2 使用"会得到 `[1,2)` 与 `[4,5)` 两段、中间
    /// `[2,4)` 是**空洞**——分配器据此认为它在 #1 已死，可以把那个物理寄存器
    /// 分给别人 ⇒ **两个同时活着的值共用一个寄存器**（v27 M6 实测：`lea` 出的地址
    /// 被后来的值踩掉，机器码出现 `StoreMemR { src: RAX, src2: RAX }`，静默错值/AV）。
    ///
    /// 约束：`start`/`end` 必须来自**同一个块**（调用方保证）。跨块的"活进活出"
    /// 由 `live_in`/`live_out` 那一步按整块扩展，不靠这里。
    ///
    /// **实现必须合并跨度**（2026-11-01 修）：旧实现先 `cover(start)`，再从后往前找
    /// 第一段"起点 ≤ end"的段并只改它的 `end`。而调用方通常**先** `cover(use_point)`，
    /// 于是最后一段恰好 `start == use > start`，只被"延长"到原处（等于没动），
    /// `[start, use)` 这段**根本没进模型**——正是本函数文档说要消灭的空洞。后果是
    /// `verify_no_overlap` 看不见 def→use 之间的重叠（守卫说"不重叠"、实际重叠）。
    pub fn cover_range(&mut self, start: ProgPoint, end: ProgPoint) {
        if end < start {
            return;
        }
        let mut merged = LiveSegment::new(start, end.after());
        let mut out: Vec<LiveSegment> = Vec::with_capacity(self.segments.len() + 1);
        let mut placed = false;
        for seg in self.segments.drain(..) {
            // 半开区间：**相交或首尾相接**都并进来（同一段跨度内部不留缝）。
            if seg.start <= merged.end && merged.start <= seg.end {
                if seg.start < merged.start {
                    merged.start = seg.start;
                }
                if seg.end > merged.end {
                    merged.end = seg.end;
                }
                continue;
            }
            if !placed && seg.start > merged.end {
                out.push(merged);
                placed = true;
            }
            out.push(seg);
        }
        if !placed {
            out.push(merged);
        }
        debug_assert!(
            out.windows(2).all(|w| w[0].end <= w[1].start),
            "LiveInterval::segments 必须保持升序且互不重叠：{out:?}"
        );
        self.segments = out;
    }

    /// 在 point 之后的第一个使用点（用于 spill 启发式）。
    ///
    /// `uses` 按程序点升序（阶段 1 按块/指令遍历序 `add_use`，每个 use 点
    /// 唯一）→ 二分查找 O(log n)，替代线性 find（regalloc 的 evict 对每个
    /// active 候选调用，spill 密集函数的 hot path）。
    pub fn next_use_after(&self, point: ProgPoint) -> Option<ProgPoint> {
        let idx = self.uses.partition_point(|&u| u <= point);
        self.uses.get(idx).copied()
    }

    /// 最后的活跃程序点。
    pub fn end_point(&self) -> ProgPoint {
        self.segments.last().map(|s| s.end).unwrap_or(ProgPoint(0))
    }

    /// 起始活跃程序点。
    pub fn start_point(&self) -> ProgPoint {
        self.segments
            .first()
            .map(|s| s.start)
            .unwrap_or(ProgPoint(0))
    }
}

// ============================================================
// Liveness 分析
// ============================================================

/// 为 VCode 中所有 XReg 计算 LiveInterval。
///
/// 使用迭代数据流分析（非 SSA 依赖）计算带 holes 的活跃区间。
/// 计算活区间（**不含**循环权重）。
///
/// v23 M5：原先这里还算"循环深度加权"（循环内 ×10）存进 `LiveInterval::weight`，
/// 但**全仓没有任何决策读它**（只在 `FORGE_TRACE_LIVE` 里打印）——每指令一次浮点加、
/// 外加一趟全指令的循环检测，是纯热路径浪费（regalloc 占 codegen 58–76%）。
/// 按方案"`weight` 要么参与驱逐、要么删"的口径**删掉**：真正的 spill-cost 驱逐要等
/// `SpillEdit`（分配器能给出"把活跃值 store 回槽"的显式编辑）之后才谈得上——
/// 现在驱逐只挑**死值**，见 `regalloc_bt.rs` 的 `evict_and_assign`。
pub fn compute_live_intervals<I: crate::MachineInst>(
    vcode: &crate::VCode<I>,
    inst_ops: &[smallvec::SmallVec<[crate::machine::lowering::OperandBind; 2]>],
    param_xregs: &[XReg],
    // 函数名只服务诊断标题；过滤由显式 diagnostics 决定，不参与活区间计算。
    func_name: &str,
    diagnostics: &crate::pipeline::trace::FunctionDiagnostics,
) -> HashMap<XReg, LiveInterval> {
    let trace = diagnostics.enabled(crate::Trace::Live);
    // 收集所有块（迭代器不暴露 len）
    let blocks: Vec<_> = vcode.blocks().collect();
    let num_blocks = blocks.len();

    // 构建 IR Block → VCode block index 的映射
    let mut ir_block_to_vblock: SecondaryMap<Block, usize> = SecondaryMap::new();
    for (idx, block) in blocks.iter().enumerate() {
        if trace {
            eprintln!("[live] vblock{idx} -> ir {:?}", block.ir_block);
        }
        ir_block_to_vblock.insert(block.ir_block, idx);
    }

    // ── 稠密索引：函数里出现的每个 XReg 一个下标 ──
    // 位集合与区间数组都以它下标；分配器出口仍以 `XReg` 身份回写。
    let mut dense = DenseXRegs::new();
    for slot in inst_ops {
        for bind in slot.iter() {
            dense.ensure(bind.vreg);
        }
    }
    let n_values = dense.len();

    // ── 阶段 1: 每块的 use/def 位集 + 区间内的点/跨度 ──
    // `block_uses[B]` 只收 **upward-exposed use**（本块内先被读、之前没被本块写过）：
    // 数据流公式是 `live_in[B] = uses[B] ∪ (live_out[B] − defs[B])`——把"块内先定义
    // 后使用"的值也算 live_in，会让下游/循环块里每个定义过的值都变成"从块首就是
    // 活的"，一路放大到所有前驱（2026-11-01 实测：一个 16 条指令的 entry 块里，head
    // 的 `icmp` 结果被算成 `[0,20)` 活的，与真正在该段活着的值重叠；压力也凭空翻倍）。
    let mut block_uses: Vec<BitSet> = vec![BitSet::with_bits(n_values); num_blocks];
    let mut block_defs: Vec<BitSet> = vec![BitSet::with_bits(n_values); num_blocks];
    let mut uses: Vec<Vec<ProgPoint>> = vec![Vec::new(); n_values];
    let mut defs: Vec<Vec<ProgPoint>> = vec![Vec::new(); n_values];
    // 块内覆盖段（点 + def→use 跨度），按块序/指令序追加 ⇒ 全局升序。
    let mut intra: Vec<Vec<LiveSegment>> = vec![Vec::new(); n_values];

    // 每块复用的小工位（放在循环外，避免逐块分配）。
    let mut first_def: Vec<Option<ProgPoint>> = vec![None; n_values];
    let mut last_use: Vec<Option<ProgPoint>> = vec![None; n_values];
    let mut marked: Vec<bool> = vec![false; n_values];
    let mut touched: Vec<usize> = Vec::new();
    // 每块内各值最后一次出现（use 或 def）的程序点：只进入本块、不流出块的
    // live-in 值可在最后一次使用后结束区间，不必占寄存器到块尾。
    let mut last_event: Vec<Option<ProgPoint>> = vec![None; n_values];
    let mut block_last: Vec<Vec<(usize, ProgPoint)>> = vec![Vec::new(); num_blocks];

    let mut global_inst = 0usize;
    for (block_idx, block) in blocks.iter().enumerate() {
        let block_u32 = block_idx as u32;
        for (inst_idx, _inst) in block.instructions.iter().enumerate() {
            let inst_u32 = inst_idx as u32;
            let use_point = ProgPoint::inst_start(block_u32, inst_u32);
            let def_point = ProgPoint::inst_end(block_u32, inst_u32);
            if let Some(slot) = inst_ops.get(global_inst) {
                // **先 use 后 def**（同一条 in-place 指令 `LSRI {out},{out},1` 是先读
                // 旧值再写新值）。use 的 XReg 在 inst_start 活跃，def 的在 inst_end 活跃。
                for bind in slot
                    .iter()
                    .filter(|b| b.role != crate::machine::inst::OperandRole::Def)
                {
                    let d = dense.get(bind.vreg).expect("稠密索引已预登记");
                    // 本块此前没写过它 ⇒ 这条读是"从块外带进来的"。
                    if !block_defs[block_idx].test(d) {
                        block_uses[block_idx].set(d);
                    }
                    uses[d].push(use_point);
                    last_use[d] = Some(use_point);
                    last_event[d] = Some(use_point);
                    if !marked[d] {
                        marked[d] = true;
                        touched.push(d);
                    }
                    cover_point(&mut intra[d], use_point);
                }
                for bind in slot
                    .iter()
                    .filter(|b| b.role == crate::machine::inst::OperandRole::Def)
                {
                    let d = dense.get(bind.vreg).expect("稠密索引已预登记");
                    block_defs[block_idx].set(d);
                    defs[d].push(def_point);
                    last_event[d] = Some(def_point);
                    if first_def[d].is_none() {
                        first_def[d] = Some(def_point);
                    }
                    if !marked[d] {
                        marked[d] = true;
                        touched.push(d);
                    }
                    cover_point(&mut intra[d], def_point);
                }
            }
            global_inst += 1;
        }
        // 本块内"定义 → 使用"的整段填上（否则中间留洞，分配器会认为值提前死亡）。
        for &d in &touched {
            if let (Some(fd), Some(mu)) = (first_def[d], last_use[d])
                && mu > fd
            {
                merge_range(&mut intra[d], fd, mu);
            }
        }
        for &d in &touched {
            if let Some(last) = last_event[d].take() {
                block_last[block_idx].push((d, last));
            }
            first_def[d] = None;
            last_use[d] = None;
            marked[d] = false;
        }
        touched.clear();
    }

    // ── 阶段 1.5: 参数 XReg 从函数入口就活跃 ──
    // 参数的值通过 ABI 传入、在函数入口处就已存在。不扩展起点，BT 分配器可能在参数
    // 首次被使用前就把它的寄存器分给别的值。
    let func_start = ProgPoint::new(0, 0);
    let mut param_bits = BitSet::with_bits(n_values);
    for &param_xreg in param_xregs {
        if let Some(d) = dense.get(param_xreg) {
            param_bits.set(d);
        }
    }

    // ── 阶段 2: 跨块数据流（前驱 worklist）──    // 构建 per-block 后继列表（branch targets + fallthrough）
    let mut block_succs: Vec<Vec<usize>> = vec![Vec::new(); num_blocks];
    for (block_idx, block) in blocks.iter().enumerate() {
        // 收集显式 branch targets
        for inst in &block.instructions {
            if inst.is_branch() {
                for target_ir in inst.branch_targets().iter() {
                    let mapped = ir_block_to_vblock.get(*target_ir);
                    if trace {
                        eprintln!(
                            "[live] branch b{block_idx} {inst:?} target_ir={target_ir:?} -> vblock={mapped:?}"
                        );
                    }
                    if let Some(&target_idx) = mapped {
                        block_succs[block_idx].push(target_idx);
                    }
                }
            }
        }

        // **顺序落下的边只在"可能落下"时加**：末指令是无条件跳转时，下一条机器指令
        // 根本不会被执行，多出来这条边只会让 `live_out` 变大 ⇒ 区间跨到本不该覆盖的
        // 块 ⇒ 压力凭空升高。反过来漏加会**少一条控制流边**、把活值判死 ⇒ 静默错值，
        // 所以 `is_unconditional_branch` 的缺省必须是"可能落下"（加边）。
        let falls_through = match block.instructions.last() {
            // 没有指令的块：按"可能落下"处理（保守）。
            None => true,
            Some(last) => !last.is_unconditional_branch(),
        };
        if falls_through && !block.is_return_block && block_idx + 1 < num_blocks {
            block_succs[block_idx].push(block_idx + 1);
        }
        block_succs[block_idx].sort_unstable();
        block_succs[block_idx].dedup();
    }
    let mut block_preds: Vec<Vec<usize>> = vec![Vec::new(); num_blocks];
    for (block_idx, succs) in block_succs.iter().enumerate() {
        for &succ in succs {
            block_preds[succ].push(block_idx);
        }
    }
    // 诊断：`FORGE_TRACE_LIVE=1` 打印 CFG 后继表——活区间断裂最常见的根因是
    // 某条分支没报告 target ⇒ `live_out` 偏小 ⇒ 两个同时活着的值被分到同一寄存器。
    if trace {
        for (i, succs) in block_succs.iter().enumerate() {
            eprintln!(
                "[live] succ[b{i}] = {succs:?}（末指令 {:?}）",
                blocks[i].instructions.last()
            );
        }
    }

    // 迭代数据流: live_out[B] = ∪ live_in[succ], live_in[B] = uses[B] ∪ (live_out[B] - defs[B])
    // 前驱 worklist：只有某块的 live_in 真的变化时，才把它重新入队。
    let mut live_in: Vec<BitSet> = vec![BitSet::with_bits(n_values); num_blocks];
    let mut live_out: Vec<BitSet> = vec![BitSet::with_bits(n_values); num_blocks];
    let mut scratch = BitSet::with_bits(n_values);
    let mut visited = vec![false; num_blocks];
    let mut queued = vec![true; num_blocks];
    let mut worklist: Vec<usize> = (0..num_blocks).rev().collect();
    while let Some(block_idx) = worklist.pop() {
        queued[block_idx] = false;
        scratch.reset();
        for &succ in &block_succs[block_idx] {
            scratch.union(&live_in[succ]);
        }
        let out_changed = scratch != live_out[block_idx];
        if out_changed {
            live_out[block_idx].clone_from(&scratch);
        }
        if out_changed || !visited[block_idx] {
            visited[block_idx] = true;
            scratch.reset();
            scratch.union(&live_out[block_idx]);
            scratch.and_not(&block_defs[block_idx]);
            scratch.union(&block_uses[block_idx]);
            if scratch != live_in[block_idx] {
                live_in[block_idx].clone_from(&scratch);
                for &pred in &block_preds[block_idx] {
                    if !queued[pred] {
                        queued[pred] = true;
                        worklist.push(pred);
                    }
                }
            }
        }
    }

    // ── 阶段 3: 物化区间 ──
    // live_in 流出块→整块；仅本块使用→到本块最后一次出现；live_out 且块首
    // 不活→从最后一个定义到块尾（避免块尾定义的值提前占满整块寄存器）。
    let mut whole: Vec<Vec<LiveSegment>> = vec![Vec::new(); n_values];
    let mut block_event: Vec<Option<ProgPoint>> = vec![None; n_values];
    for (block_idx, block) in blocks.iter().enumerate() {
        let block_u32 = block_idx as u32;
        let last_inst = block.instructions.len().saturating_sub(1) as u32;
        let block_start = ProgPoint::new(block_u32, 0);
        let block_end = ProgPoint::inst_end(block_u32, last_inst);
        let whole_segment = LiveSegment::new(block_start, block_end.after());
        for &(d, last) in &block_last[block_idx] {
            block_event[d] = Some(last);
        }
        // live_in：流出本块的值覆盖整块；仅在本块内使用完的值覆盖到本块最后
        // 一次出现（块尾之外的寄存器腾给后续值，也避免返回破坏集误溢出已亡形参）。
        for d in live_in[block_idx].iter_set() {
            if live_out[block_idx].test(d) {
                whole[d].push(whole_segment);
            } else if let Some(last) = block_event[d] {
                whole[d].push(LiveSegment::new(block_start, last.after()));
            } else {
                whole[d].push(whole_segment);
            }
        }
        // live_out 且块首不活（本块最后定义后才流出）：从最后一个定义覆盖到块尾。
        let mut out_only = live_out[block_idx].clone();
        out_only.and_not(&live_in[block_idx]);
        for d in out_only.iter_set() {
            let value_defs = &defs[d];
            let first = value_defs.partition_point(|&p| p < block_start);
            let last = value_defs.partition_point(|&p| p <= block_end);
            if last > first {
                let start = value_defs[last - 1];
                whole[d].push(LiveSegment::new(start, block_end.after()));
            } else {
                whole[d].push(whole_segment);
            }
        }
        for &(d, _) in &block_last[block_idx] {
            block_event[d] = None;
        }
    }

    let mut intervals: HashMap<XReg, LiveInterval> = HashMap::with_capacity(n_values);
    for d in 0..n_values {
        let vreg = dense.xreg(d);
        let mut segments: Vec<LiveSegment> = Vec::new();
        // 阶段 1.5 的 `cover(func_start)`。
        if param_bits.test(d) {
            push_segment(&mut segments, func_start, func_start.after());
        }
        // 两路升序流合并：块内段（点/跨度）+ 整块段。
        let block_local = &intra[d];
        let block_wide = &whole[d];
        let (mut i, mut j) = (0usize, 0usize);
        while i < block_local.len() || j < block_wide.len() {
            let take_local = j >= block_wide.len()
                || (i < block_local.len() && block_local[i].start <= block_wide[j].start);
            let segment = if take_local {
                i += 1;
                block_local[i - 1]
            } else {
                j += 1;
                block_wide[j - 1]
            };
            push_segment(&mut segments, segment.start, segment.end);
        }
        let mut interval = LiveInterval::new(vreg, vreg.class());
        interval.uses = std::mem::take(&mut uses[d]);
        interval.defs = std::mem::take(&mut defs[d]);
        interval.segments = segments;
        intervals.insert(vreg, interval);
    }

    // 诊断：`FORGE_TRACE_LIVE=1` 打印每块 uses/defs/in/out 与最终区间。
    if trace {
        let indices = |bits: &BitSet| -> Vec<u32> {
            bits.iter_set().map(|d| dense.xreg(d).index()).collect()
        };
        eprintln!("[live] === fn: {func_name}");
        for b in 0..num_blocks {
            eprintln!(
                "[live] b{b}: uses={:?} defs={:?} in={:?} out={:?}",
                indices(&block_uses[b]),
                indices(&block_defs[b]),
                indices(&live_in[b]),
                indices(&live_out[b]),
            );
        }
        let mut v: Vec<_> = intervals.iter().collect();
        v.sort_by_key(|(x, _)| x.index());
        for (x, i) in &v {
            eprintln!("[live] {x:?} defs={:?} uses={:?}", i.defs, i.uses);
        }
    }

    intervals
}

/// 把单个程序点并入升序段表，语义与 [`LiveInterval::cover`] 一致
/// （相邻段、以及 1-point 的 `ProgPoint` 微间隙都桥接掉）。
fn cover_point(segments: &mut Vec<LiveSegment>, point: ProgPoint) {
    if let Some(&last) = segments.last() {
        if last.end > point {
            if last.start <= point {
                return;
            }
            // point 在最后一段之前（冷路径）：交给完整合并。
            merge_range(segments, point, point);
            return;
        }
        if last.end == point || last.end == point.before() {
            if let Some(last) = segments.last_mut() {
                last.end = point.after();
            }
            return;
        }
    }
    segments.push(LiveSegment::new(point, point.after()));
}

/// 把闭区间 `[start, end]` 并入升序段表（合并重叠或首尾相接的段）。
fn merge_range(segments: &mut Vec<LiveSegment>, start: ProgPoint, end: ProgPoint) {
    if end < start {
        return;
    }
    let mut lo = start;
    let mut hi = end.after();
    let mut first = segments.partition_point(|segment| segment.end < lo);
    let mut last = first;
    while last < segments.len() && segments[last].start <= hi {
        lo = lo.min(segments[last].start);
        hi = hi.max(segments[last].end);
        last += 1;
    }
    // 左侧相接：新范围可能让第一段起点前移，从而与更早的段首尾相接。
    while first > 0 && segments[first - 1].end >= lo {
        first -= 1;
        lo = lo.min(segments[first].start);
        hi = hi.max(segments[first].end);
    }
    segments.splice(first..last, std::iter::once(LiveSegment::new(lo, hi)));
}

/// 把一段并入升序段表（两路流合并时使用；首尾相接也算连续）。
fn push_segment(segments: &mut Vec<LiveSegment>, start: ProgPoint, end: ProgPoint) {
    if let Some(last) = segments.last_mut()
        && start <= last.end
    {
        if end > last.end {
            last.end = end;
        }
        return;
    }
    segments.push(LiveSegment::new(start, end));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造第 n 号 GPR 临时寄存器（测试辅助）。
    fn xgpr(n: u32) -> XReg {
        XReg::new(n, RegClass::GPR(64))
    }

    #[test]
    fn test_prog_point_ordering() {
        let p0 = ProgPoint::new(0, 0);
        let p1 = ProgPoint::inst_end(0, 0);
        assert!(p0 < p1);

        let p2 = ProgPoint::new(0, 1);
        assert!(p1 < p2);
    }

    #[test]
    fn test_live_segment_contains() {
        let seg = LiveSegment::new(ProgPoint(10), ProgPoint(20));
        assert!(seg.contains(ProgPoint(10)));
        assert!(seg.contains(ProgPoint(15)));
        assert!(!seg.contains(ProgPoint(20))); // end exclusive
        assert!(!seg.contains(ProgPoint(9)));
    }

    #[test]
    fn test_live_segment_overlaps() {
        let a = LiveSegment::new(ProgPoint(0), ProgPoint(10));
        let b = LiveSegment::new(ProgPoint(5), ProgPoint(15));
        let c = LiveSegment::new(ProgPoint(10), ProgPoint(20));
        assert!(a.overlaps(&b));
        assert!(!a.overlaps(&c)); // a.end == c.start, not overlap
    }

    #[test]
    fn test_live_interval_cover() {
        let mut interval = LiveInterval::new(xgpr(0), RegClass::GPR(64));
        interval.cover(ProgPoint(5));
        interval.cover(ProgPoint(6)); // extends

        assert_eq!(interval.segments.len(), 1);
        assert!(interval.contains(ProgPoint(5)));
        assert!(interval.contains(ProgPoint(6)));

        // hole
        interval.cover(ProgPoint(10));
        assert_eq!(interval.segments.len(), 2);
        assert!(!interval.contains(ProgPoint(8))); // in the hole
        assert!(interval.contains(ProgPoint(10)));
    }
}

/// 新增守卫（`cover` 顺序无关、无条件跳转不产生 fallthrough 边）拆到独立文件：
/// `liverange.rs` 撞 700 行规模棘轮（见 `tests/file_size_ratchet.rs`）。
#[cfg(test)]
#[path = "liverange_tests.rs"]
mod tests_extra;

/// S2.1：参考 liveness + 随机 CFG 等价 / 分配器确定性（spill 路径）。
#[cfg(test)]
#[path = "liverange_equiv_tests.rs"]
mod tests_equiv;

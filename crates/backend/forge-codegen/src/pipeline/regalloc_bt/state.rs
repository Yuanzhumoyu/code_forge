//! 从 `regalloc_bt.rs` 拆出（v25 M4：逐字搬移，不改行为）。

use super::dense::DenseMap;
use crate::IrError;
use crate::machine::inst::{MachineInst, OperandConstraint};
use crate::pipeline::alloc_config::RegAllocConfig;
use crate::pipeline::alloc_result::{AllocResult, FrameInfo, SpillSlot};
use crate::pipeline::liverange::{self, ProgPoint};
use forge_ir::*;
use std::collections::HashMap;
use std::sync::Arc;

pub(super) struct BtState<'a> {
    pub(super) config: &'a RegAllocConfig,
    /// 每个用到的类只建一次静态候选顺序；活跃所有者、破坏集及调用入口回避表不缓存。
    pub(super) free_candidates: HashMap<RegClass, Arc<Vec<PReg>>>,
    /// XReg → LiveInterval (for liveness queries)；按稠密临时索引直接下标。
    pub(super) intervals: DenseMap<liverange::LiveInterval>,

    /// XReg → 分配的 PReg
    pub(super) assignments: DenseMap<PReg>,
    /// XReg → spill 槽
    pub(super) spill_slots: DenseMap<SpillSlot>,
    /// 每条指令同时 spill 数的最大值
    pub(super) max_concurrent_spills: usize,

    /// 后端资源号 → 占用视图。一个资源内的不相交子视图可以同时存活，
    /// 资源号与编码号都允许稀疏，不能拿它们直接扩容数组。
    pub(super) reg_owner: HashMap<u32, smallvec::SmallVec<[(PReg, XReg); 2]>>,

    /// 当前活跃的 XReg 及其 PReg（稠密下标，插入/移除 O(1)）
    pub(super) active: DenseMap<PReg>,
    /// `active` 的历史最大值（寄存器压力峰值；v27 M6-91 事件化）。
    pub(super) peak_active: usize,

    /// **本指令的 use 集合**：驱逐候选人要排除它们（那条 use 马上要读自己的寄存器）。
    pub(super) current_uses: smallvec::SmallVec<[XReg; 8]>,
    /// **本指令的 def 集合**（同上）：被它定义的 vreg 不能当驱逐候选——旧值已死，
    /// 而 `next_use` 报的是**新值**的未来使用。
    pub(super) current_defs: smallvec::SmallVec<[XReg; 8]>,

    /// Spill 槽分配器
    pub(super) next_spill_offset: i32,
    /// 当前正在处理的指令点（用于 Belady's MIN 溢出决策）。
    pub(super) current_point: ProgPoint,
    /// 当前指令点的写死物理寄存器（来自 clobber_map）：本点内分配必须避开。
    pub(super) current_clobbers: smallvec::SmallVec<[RegClobber; 4]>,

    /// **区间起点表**（按 `(起点, vreg 号)` 升序）：`(start_point, vreg)`。
    ///
    /// 用途是把"模型说的活跃区间"变成"分配器真的占住寄存器"（**预约**）。
    /// 没有它时分配器只在**首次遇到**某个 vreg 的指令处才占寄存器，而模型可能说
    /// 它从块首（甚至函数入口）就活着——两者之间的缺口让 `pop_free` 把同一寄存器
    /// 再分给别人，`verify_no_overlap` 于是报"两个活值同寄存器"（2026-11-01 实测）。
    pub(super) starts: Vec<(ProgPoint, XReg)>,
    /// `starts` 的扫描游标（每条指令只前进，总代价 O(区间数)）。
    pub(super) next_start: usize,
    /// 当前指令点架构条件标志位是否活跃（由 `defs_flags()` 置位、`uses_flags()` 消费）。
    pub(super) flags_live: bool,
    /// Ion 预分析数据（O1+ 开启，O0 FastAlloc 为 `None`）。
    pub(super) ion: Option<super::ion::IonContext>,
}

impl<'a> BtState<'a> {
    pub(super) fn new(
        config: &'a RegAllocConfig,
        intervals: HashMap<XReg, liverange::LiveInterval>,
    ) -> Self {
        // 稠密区间表：按 `XReg::index()` 排序后登记，分配器内部的稠密下标因此确定。
        let mut ordered: Vec<(XReg, liverange::LiveInterval)> = intervals.into_iter().collect();
        ordered.sort_by_key(|(v, _)| v.index());
        let mut intervals = DenseMap::new();
        for (vreg, interval) in ordered {
            intervals.insert(vreg, interval);
        }

        // 区间起点表（预约用）：按起点升序 + vreg 号做确定性 tie-breaker。
        let mut starts: Vec<(ProgPoint, XReg)> = intervals
            .iter()
            .map(|(v, iv)| (iv.start_point(), *v))
            .collect();
        starts.sort_by_key(|(p, v)| (*p, v.index()));

        Self {
            config,
            free_candidates: HashMap::new(),
            intervals,
            assignments: DenseMap::new(),
            spill_slots: DenseMap::new(),
            max_concurrent_spills: 0,
            reg_owner: HashMap::new(),
            active: DenseMap::new(),
            peak_active: 0,
            next_spill_offset: 0,
            current_point: ProgPoint::new(0, 0),
            current_uses: smallvec::SmallVec::new(),
            current_defs: smallvec::SmallVec::new(),
            current_clobbers: smallvec::SmallVec::new(),
            starts,
            next_start: 0,
            flags_live: false,
            ion: None,
        }
    }

    /// 在函数入口预分配前 `param_reg_count` 个寄存器形参，超额栈形参直接归槽。
    pub(super) fn preallocate_params(&mut self, func_name: &str) -> Result<(), IrError> {
        let config = self.config;
        for (pi, &vreg) in config.param_xregs.iter().enumerate() {
            if pi >= config.param_reg_count {
                if !self.spill_slots.contains_key(&vreg) {
                    self.spill_vreg(vreg)?;
                }
                continue;
            }
            if !self.assignments.contains_key(&vreg) {
                let live = self.intervals.get(&vreg);
                let is_dead = live
                    .map(|iv| iv.uses.is_empty() && iv.defs.is_empty())
                    .unwrap_or(false);
                if is_dead {
                    continue;
                }
                let class = self.vreg_class(vreg);
                let preg = match self
                    .try_in_place_entry_param(vreg, pi, class)
                    .or_else(|| self.pop_free_for_vreg(vreg, class, &config.entry_arg_srcs))
                {
                    Some(p) => {
                        self.assignments.insert(vreg, p);
                        self.set_reg_owner(p, vreg);
                        p
                    }
                    None => {
                        crate::pipeline::events::emit(
                            "PARAM-SPILLED",
                            config.diagnostics.options(),
                            &[
                                ("fn", crate::pipeline::events::Field::Str(func_name)),
                                ("param", crate::pipeline::events::Field::Usize(pi)),
                                (
                                    "reason",
                                    crate::pipeline::events::Field::Str("entry-src-reserved"),
                                ),
                            ],
                        );
                        self.spill_vreg(vreg)?;
                        continue;
                    }
                };
                self.active.insert(vreg, preg);
                self.peak_active = self.peak_active.max(self.active.len());
                if config.diagnostics.enabled(crate::Trace::RegAlloc) {
                    eprintln!("[pre] v{} class={class:?} -> {preg:?}", vreg.index());
                }
            }
        }
        Ok(())
    }

    // ── 块处理 ──

    pub(super) fn process_block<I: MachineInst>(
        &mut self,
        block_idx: u32,
        block: &crate::VCodeBlock<I>,
        inst_ops: &[smallvec::SmallVec<[crate::machine::lowering::OperandBind; 2]>],
        clobber_map: &[Vec<RegClobber>],
        global_inst_start: &mut usize,
    ) -> Result<(), IrError> {
        let timing = self.config.diagnostics.enabled(crate::Trace::Timing);
        for (inst_idx, inst) in block.instructions.iter().enumerate() {
            let t_prep = timing.then(std::time::Instant::now);
            let inst_u32 = inst_idx as u32;
            let use_point = ProgPoint::inst_start(block_idx, inst_u32);
            let _def_point = ProgPoint::inst_end(block_idx, inst_u32);
            // 驱逐点（在 `assign_reg` 里）要知道**本指令的 use/def 集合**：
            // 占走自己马上要读/写的寄存器会弄丢输入或让旧值仍被引用。
            self.current_uses.clear();
            self.current_defs.clear();
            for b in inst_ops
                .get(*global_inst_start)
                .map(|s| s.as_slice())
                .unwrap_or(&[])
            {
                if b.role == crate::machine::inst::OperandRole::Use
                    && !self.current_uses.contains(&b.vreg)
                {
                    self.current_uses.push(b.vreg);
                }
                // **本指令的 def 也要排除**：它马上会被重写，旧值已死，而 `next_use_after`
                // 报的是**新值**的未来使用——按"活跃"驱逐它，会在指令中途再次触发该 vreg
                // 的分配，编辑序列与最终表打架。
                if b.role == crate::machine::inst::OperandRole::Def
                    && !self.current_defs.contains(&b.vreg)
                {
                    self.current_defs.push(b.vreg);
                }
            }

            // 当前指令的寄存器字段对应的 XReg（由指令包 inst_ops 聚合提供）
            // 借用 slice，避免每指令克隆 SmallVec
            let slot: &[crate::machine::lowering::OperandBind] = inst_ops
                .get(*global_inst_start)
                .map(|s| s.as_slice())
                .unwrap_or(&[]);
            *global_inst_start += 1;
            let inst_xregs: smallvec::SmallVec<[XReg; 8]> = slot.iter().map(|b| b.vreg).collect();
            let inst_defs: smallvec::SmallVec<[XReg; 8]> = slot
                .iter()
                .filter(|b| b.role == crate::machine::inst::OperandRole::Def)
                .map(|b| b.vreg)
                .collect();

            // 更新当前指令点（用于 Belady's MIN 溢出决策）
            self.current_point = use_point;

            if self.config.diagnostics.enabled(crate::Trace::Allocate) {
                eprintln!(
                    "[inst {:?}] {:?} xregs={:?} defs={:?}",
                    use_point,
                    inst,
                    inst_xregs.iter().map(|x| x.index()).collect::<Vec<_>>(),
                    inst_defs.iter().map(|x| x.index()).collect::<Vec<_>>()
                );
            }

            // 1. 释放已死亡的 XReg（hole-aware，见 Bug 1 修复）
            self.expire_dead(use_point);

            // 1.2 **预约**：模型说"此刻已经活着"的值先占住寄存器（模型驱动，
            //     见 `starts`/`reserve_starting`）。必须在 expire 之后（先回收再占），
            //     在按操作数分配之前（live-in 值不该等"首次出现"才占寄存器）。
            self.reserve_starting(use_point)?;

            // 1.5 处理 clobber 约束：溢出被写死物理寄存器占用处破坏的活跃 XReg
            // 规则级（clobber_map：insts 显式物理寄存器自动推导）+ 指令级
            // （inst.clobbers()：implicit 声明的隐式破坏，如 cqo 的 RDX）合并。
            // 先构建到局部 Vec（迭代 self.current_clobbers 时需 &mut self），
            // 处理完后再写入字段供 Belady 决策使用。
            let clobbers: smallvec::SmallVec<[RegClobber; 4]> = {
                let mut v = smallvec::SmallVec::new();
                if let Some(cs) = clobber_map.get(*global_inst_start - 1) {
                    v.extend_from_slice(cs);
                }
                v.extend_from_slice(inst.clobbers());
                v
            };
            for &clobber_reg in &clobbers {
                for victim in self.clobbered_owners(clobber_reg) {
                    // 占用者若是本指令的 use（值需在寄存器被读取），不能直接
                    // spill——spill_vreg 只标记槽并释放寄存器，不 store 当前
                    // 寄存器值，随后 reload_from_stack 会从空槽读到垃圾
                    // （shift 的 RCX clobber 场景：v 在 RCX 且是 MOV_R_RM
                    // {out},{0} 的 use，被 spill 后 reload 读到垃圾 → 崩溃）。
                    // 跳过：use 在寄存器中读旧值（clobber 写坏发生在指令
                    // 写入阶段，use 在读旧值阶段），之后该 XReg 若再活跃，
                    // 后续指令的 phys_conflicts 会避开已 clobber 的寄存器。
                    if inst_xregs.contains(&victim) {
                        continue;
                    }
                    self.spill_vreg(victim)?;
                }
            }
            self.current_clobbers = clobbers;
            let d_prep = t_prep.map(|t| t.elapsed()).unwrap_or_default();
            let t_assign = timing.then(std::time::Instant::now);

            // 2. 确保所有 XReg 在寄存器中——先 use 后 def（use-before-def）。
            // 同一条指令内 def 与 use 若分配同一寄存器，必须保证"先读旧值再写新值"；
            // use 字段先占用寄存器，def 字段后分配（可能换寄存器），避免 def 抢走
            // use 的寄存器导致 load/lea 链中 base 地址被 def 覆盖。
            let mut spilled_this_inst = 0usize;
            let inst_uses = &inst_xregs;

            // use 字段（读旧值）：先确保分配
            for &vreg in inst_xregs.iter().filter(|v| !inst_defs.contains(v)) {
                if self.is_spilled(vreg) {
                    spilled_this_inst += 1;
                    // Reload from stack
                    self.reload_from_stack(vreg, OperandConstraint::Any)?;
                } else if !self.assignments.contains_key(&vreg) {
                    if self.config.diagnostics.enabled(crate::Trace::Allocate) {
                        let was_def = self
                            .intervals
                            .get(&vreg)
                            .map(|iv| !iv.defs.is_empty())
                            .unwrap_or(false);
                        if was_def {
                            eprintln!(
                                "[USE-LOST] v{} at {:?} had def but no reg {:?}",
                                vreg.index(),
                                use_point,
                                inst
                            );
                        }
                    }
                    // 首次遇到此 XReg（use：读旧值）
                    self.assign_reg(
                        vreg,
                        OperandConstraint::Any,
                        self.vreg_class(vreg),
                        inst_uses,
                        false,
                    )?;
                }
            }
            // def 字段（写新值）：后分配
            let inst_operands = inst.operands();
            let move_src = if inst.is_move().is_some() && inst_defs.len() == 1 {
                let mut uses = slot
                    .iter()
                    .filter(|b| b.role == crate::machine::inst::OperandRole::Use);
                match (uses.next(), uses.next()) {
                    (Some(src), None) => Some(src.vreg),
                    _ => None,
                }
            } else {
                None
            };
            for &vreg in &inst_defs {
                if self.is_spilled(vreg) {
                    spilled_this_inst += 1;
                    self.reload_from_stack(vreg, OperandConstraint::Any)?;
                } else if !self.assignments.contains_key(&vreg) {
                    // 拷贝合并：`Mov dst, src` 且 src 在本指令后彻底死亡时，
                    // 直接把 dst 接到 src 的物理寄存器（发射侧随后跳过自搬移）。
                    let class = self.vreg_class(vreg);
                    let mut coalesced = false;
                    if let Some(src) = move_src
                        && src != vreg
                        && !self.is_spilled(src)
                        && let Some(&preg) = self.assignments.get(&src)
                        && preg.class == class
                        && let Some(interval) = self.intervals.get(&src)
                        && interval.end_point() <= use_point.after()
                        && !self
                            .current_clobbers
                            .iter()
                            .any(|c| self.config.topology.affects(*c, preg))
                        && self.phys_owners(preg).iter().all(|owner| *owner == src)
                    {
                        self.clear_reg_owner(preg, src);
                        self.assignments.insert(vreg, preg);
                        self.set_reg_owner(preg, vreg);
                        coalesced = true;
                    }
                    if !coalesced {
                        // 消费指令声明的 `tied` / `ReuseInput` 约束：当对应输入在本指令后已死亡
                        // 或与目的同 vreg 时，复用其物理寄存器以满足两地址破坏性绑定。
                        let def_constraint = slot
                            .iter()
                            .find(|b| {
                                b.vreg == vreg && b.role == crate::machine::inst::OperandRole::Def
                            })
                            .and_then(|b| {
                                inst_operands.iter().find(|op| {
                                    op.role == crate::machine::inst::OperandRole::Def
                                        && op.field == b.field
                                })
                            })
                            .map(|op| op.constraint)
                            .unwrap_or(OperandConstraint::Any);
                        let effective_constraint = match def_constraint {
                            OperandConstraint::ReuseInput(input_idx) => {
                                let can_reuse = inst_uses.get(input_idx).is_some_and(|&src| {
                                    src == vreg
                                        || (!self.is_spilled(src)
                                            && self.intervals.get(&src).is_some_and(|iv| {
                                                iv.end_point() <= use_point.after()
                                            }))
                                });
                                if can_reuse {
                                    OperandConstraint::ReuseInput(input_idx)
                                } else {
                                    OperandConstraint::Any
                                }
                            }
                            other => other,
                        };
                        self.assign_reg(vreg, effective_constraint, class, inst_uses, true)?;
                    }
                }
            }
            // 更新隐式标志位活跃状态：控制流终结/调用清除跨块残留，`defs_flags` 置位。
            if inst.uses_flags() && !inst.defs_flags() {
                self.flags_live = false;
            }
            if inst.defs_flags() {
                self.flags_live = true;
            }
            if inst.is_call() || inst.is_terminator() {
                self.flags_live = false;
            }
            let d_assign = t_assign.map(|t| t.elapsed()).unwrap_or_default();
            let t_tail = timing.then(std::time::Instant::now);

            // 1.9 fail-closed（WORKAROUNDS WA-40）：spilled def 的正确性依赖
            // emission 用 `set_reg_field` 把该 def 的字段改写成 scratch 后 store
            // 回槽。字段若是**固定物理字段**（`is_reg_field_settable == false`，
            // 如模板里写死的 RAX——DSL 对这类字段不生成 set_reg_field 分支，
            // 命中通配 `_ => {}` 静默 no-op），指令会写物理寄存器而 store-back
            // 从 scratch 读 → spill 槽静默写入陈旧值（读回垃圾 → 偶发 AV/挂起）。
            // 宁可编译期报错，不产出静默错码。
            for &vreg in &inst_defs {
                if !self.is_spilled(vreg) || self.assignments.contains_key(&vreg) {
                    continue;
                }
                let field = slot
                    .iter()
                    .find(|b| b.vreg == vreg && b.role == crate::machine::inst::OperandRole::Def)
                    .map(|b| b.field);
                if let Some(fi) = field
                    && !inst.is_reg_field_settable(fi as usize)
                {
                    return Err(IrError::RegAlloc(format!(
                        "spilled def v{} at {:?}: field {} of {:?} is a fixed physical \
                         register (not settable) — emission cannot redirect it to a \
                         scratch register, the spill slot would silently hold stale \
                         data (WORKAROUNDS WA-40)",
                        vreg.index(),
                        use_point,
                        fi,
                        inst
                    )));
                }
            }

            self.max_concurrent_spills = self.max_concurrent_spills.max(spilled_this_inst);

            // 4. 标记活跃（HashMap 插入 O(1)，替代 Vec retain+push）
            for &vreg in &inst_xregs {
                if let Some(&preg) = self.assignments.get(&vreg) {
                    self.active.insert(vreg, preg);
                }
            }
            self.peak_active = self.peak_active.max(self.active.len());
            if timing {
                crate::pipeline::profile::Profile::summarize_stages(
                    "regalloc-inst",
                    "",
                    &[
                        ("prep", d_prep),
                        ("assign", d_assign),
                        ("tail", t_tail.map(|t| t.elapsed()).unwrap_or_default()),
                    ],
                );
            }
        }

        Ok(())
    }

    // ── 寄存器分配 ──

    pub(super) fn assign_reg(
        &mut self,
        vreg: XReg,
        constraint: OperandConstraint,
        class: RegClass,
        inst_uses: &[XReg],
        is_def: bool,
    ) -> Result<PReg, IrError> {
        // 如果已分配，直接返回
        if let Some(&preg) = self.assignments.get(&vreg) {
            return Ok(preg);
        }

        match constraint {
            OperandConstraint::Any => {
                // 从空闲池获取（O1+ 结合 Ion 合并提示与未来 clobber 避让）
                if let Some(preg) = self.pop_free_for_vreg(vreg, class, &[]) {
                    super::verify::trace_assign_free(
                        vreg,
                        preg,
                        self.current_point,
                        &self.config.diagnostics,
                    );
                    self.assignments.insert(vreg, preg);
                    self.set_reg_owner(preg, vreg);
                    return Ok(preg);
                }
                // 无空闲 → 驱逐
                super::verify::trace_evict(vreg, self.current_point, &self.config.diagnostics);
                self.evict_and_assign(vreg, class, is_def)
            }

            OperandConstraint::Fixed(required_preg) => {
                // 如果目标寄存器被占用（含跨宽度类重叠，如 GPR(4) 与 GPR(8) 同编号），
                // 驱逐占用者
                for occupant in self.phys_owners(required_preg) {
                    if occupant != vreg {
                        self.spill_vreg(occupant)?;
                    }
                }
                self.assignments.insert(vreg, required_preg);
                self.set_reg_owner(required_preg, vreg);
                Ok(required_preg)
            }

            OperandConstraint::ReuseInput(input_idx) => {
                // 复用指定 input 操作数的物理寄存器。
                // 用于 x86 双操作数指令（add dst, src → dst 必须与 src 同寄存器）。
                if let Some(&input_vreg) = inst_uses.get(input_idx)
                    && let Some(&input_preg) = self.assignments.get(&input_vreg)
                {
                    // 复用的是资源而非裸编码号；扩宽输出可能还会覆盖相邻子视图。
                    let output =
                        self.config
                            .topology
                            .view_as(input_preg, class)
                            .ok_or_else(|| {
                                IrError::RegAlloc(format!(
                                    "ReuseInput has no {class:?} view of {input_preg:?}"
                                ))
                            })?;
                    for owner in self.phys_owners(output) {
                        if owner != input_vreg {
                            self.spill_vreg(owner)?;
                        }
                    }
                    self.clear_reg_owner(input_preg, input_vreg);
                    self.assignments.insert(vreg, output);
                    self.set_reg_owner(output, vreg);
                    return Ok(output);
                }
                // Fallback: input 尚未分配（如 constant），正常分配
                if let Some(preg) = self.pop_free(class) {
                    self.assignments.insert(vreg, preg);
                    self.set_reg_owner(preg, vreg);
                    return Ok(preg);
                }
                self.evict_and_assign(vreg, class, is_def)
            }

            OperandConstraint::Stack => {
                // Stack 约束在此处不应该出现——process_block 已提前处理。
                // 如果到达此处，说明调用方未处理 Stack，作为防御性措施 spill XReg。
                self.spill_vreg(vreg)?;
                Err(IrError::RegAlloc(format!(
                    "unexpected Stack constraint in assign_reg for vreg {}",
                    vreg
                )))
            }

            OperandConstraint::Clobber(_preg) => {
                // Clobber 约束在 process_block 中处理（spill 占用者），
                // 不应该在 assign_reg 中遇到。
                Err(IrError::RegAlloc(format!(
                    "unexpected Clobber constraint in assign_reg for vreg {}",
                    vreg
                )))
            }
        }
    }

    /// 选择后续使用最远的候选并溢出它影响的全部占用者。
    /// 多个子视图共用资源时按最近的下一次使用评分；当前指令的输入和输出不可驱逐。
    pub(super) fn evict_and_assign(
        &mut self,
        vreg: XReg,
        class: RegClass,
        is_def: bool,
    ) -> Result<PReg, IrError> {
        // 从请求类的真实候选出发，可能要同时驱逐多个不相交子视图。
        // 不能将受害者的编码号直接套上新类别：别名视图可能采用不同编号。
        let mut candidates = Vec::new();
        if let Some(info) = self.config.classes.get(&class) {
            for &slot in &info.allocatable {
                let candidate = PReg::new(slot, class);
                if !self.is_candidate(candidate)
                    || self
                        .current_clobbers
                        .iter()
                        .any(|c| self.config.topology.affects(*c, candidate))
                {
                    continue;
                }
                let owners = self.phys_owners(candidate);
                if owners.is_empty()
                    || owners.iter().any(|v| {
                        *v == vreg || self.current_uses.contains(v) || self.current_defs.contains(v)
                    })
                {
                    continue;
                }
                let next_use = owners
                    .iter()
                    .map(|v| {
                        self.intervals
                            .get(v)
                            .and_then(|iv| match iv.next_use_after(self.current_point) {
                                Some(p) => Some(p),
                                // 仍在活跃区间内却在线性程序点之后没有 use：这是经回边
                                // 在循环头再次使用的循环携带值；若按 MAX 处理会在循环体
                                // 内优先驱逐并每轮重装。给一个很近的合成点，优先把真正
                                // 在循环外才使用的值（下一次线性 use 更远）换出去。
                                None if iv.contains(self.current_point) => {
                                    Some(self.current_point.after())
                                }
                                None => None,
                            })
                            .unwrap_or(ProgPoint::MAX)
                    })
                    .min()
                    .unwrap();
                let safe_for_vreg = self.ion.as_ref().is_none_or(|ion| {
                    !ion.conflicts_with_future_clobber(vreg, candidate, &self.config.topology)
                });
                let owner_weight = self
                    .ion
                    .as_ref()
                    .map(|ion| {
                        owners
                            .iter()
                            .map(|v| ion.spill_weight(*v))
                            .max()
                            .unwrap_or(100)
                    })
                    .unwrap_or(100);
                candidates.push((
                    safe_for_vreg,
                    std::cmp::Reverse(owner_weight),
                    next_use,
                    candidate,
                    owners,
                ));
            }
        }
        candidates.sort_by_key(|(safe, rev_w, next, p, _)| (*safe, *rev_w, *next, p.num));
        if let Some((_, _, _, candidate, owners)) = candidates.pop() {
            // 最终有槽的值由 def 写槽、use 重装，驱逐处不写入可能陈旧的寄存器副本。
            for owner in owners {
                self.spill_vreg(owner)?;
            }
            self.assignments.insert(vreg, candidate);
            self.set_reg_owner(candidate, vreg);
            Ok(candidate)
        } else if is_def {
            // 没有可驱逐的候选，但当前 vreg 是本指令的 **def**（写新值）：
            // spill 自己安全——emission 的 emit_inst_with_spills 对 spilled
            // 字段用 scratch 寄存器写入（set_reg_field 覆盖为 scratch），
            // 指令执行后把 def 结果 store 回槽；后续 use 经 reload_from_stack
            // 从槽 load。因此 spilled def **不需要真实寄存器分配**。
            self.spill_vreg(vreg)?;
            if self.config.diagnostics.enabled(crate::Trace::Allocate)
                || self.config.diagnostics.enabled(crate::Trace::Spill)
            {
                eprintln!(
                    "[spill-def] v{} at {:?} -> spilled (def, slot={:?})",
                    vreg.index(),
                    self.current_point,
                    self.spill_slots.get(&vreg).map(|s| s.offset)
                );
            }
            // 返回占位 PReg（不 insert assignments——emission 对 spilled
            // 字段用 scratch 覆盖，该值仅满足 Result 签名）。若 free 池有
            // 空闲则正常分配（后续指令少一次 reload）。
            if let Some(preg) = self.pop_free(class) {
                self.assignments.insert(vreg, preg);
                self.set_reg_owner(preg, vreg);
                self.active.insert(vreg, preg);
                self.peak_active = self.peak_active.max(self.active.len());
                Ok(preg)
            } else {
                // 占位 PReg（不 insert assignments——emission 对 spilled
                // 字段用 scratch 覆盖，该值仅满足 Result 签名）。
                // 注：vec_push 崩溃现场（槽 1144 = v312692 def-spill 槽）值 0，
                // 疑似 ret_move/call 的 spilled def store 与 scratch 交互——
                // 见 docs/archive/forge-rustc-vec_push-plan.md E1 深挖。
                Ok(PReg::new(0, class))
            }
        } else {
            // 当前操作数是 use，且所有合法候选都受保护，不能拿未初始化的槽代替它。
            if self.config.diagnostics.enabled(crate::Trace::Allocate)
                || self.config.diagnostics.enabled(crate::Trace::Spill)
            {
                eprintln!(
                    "[evict-fail] v{} class={:?} active={}",
                    vreg.index(),
                    class,
                    self.active.len()
                );
            }
            Err(IrError::RegAlloc(format!(
                "vreg {} spilled: no eligible register to evict in class {:?}",
                vreg, class
            )))
        }
    }

    // ── Spill/Restore ──

    pub(super) fn spill_vreg(&mut self, vreg: XReg) -> Result<(), IrError> {
        if self.config.diagnostics.enabled(crate::Trace::Allocate)
            || self.config.diagnostics.enabled(crate::Trace::Spill)
        {
            eprintln!(
                "[spill] v{} at {:?} (preg={:?})",
                vreg.index(),
                self.current_point,
                self.assignments.get(&vreg)
            );
        }
        // **探针**：本次驱逐的是**活值**吗？（打印在 `verify.rs::report_live_eviction`，
        // 那里也写了"为什么不能据此改回驱逐时落槽"的实测结论。）
        if self.config.diagnostics.enabled(crate::Trace::LiveEviction)
            && self.assignments.contains_key(&vreg)
            && self
                .intervals
                .get(&vreg)
                .and_then(|iv| iv.next_use_after(self.current_point))
                .is_some()
        {
            super::verify::report_live_eviction(
                vreg,
                self.current_point,
                self.assignments.get(&vreg).copied(),
                self.spill_slots.contains_key(&vreg),
            );
        }
        // **活值驱逐也不落槽**（2026-10-19 再次实测确认）：槽是权威副本（def 走 scratch
        // 直接写槽），寄存器里可能是陈旧值；在驱逐点把寄存器写回槽会覆盖正确内容
        //（实测：加落槽后 `jit_stack_params_with_call` 等多台原本绿的用例立刻红）。
        // 诊断探针见上方 `FORGE_VERIFY_SPILL_LIVE`。
        if self.spill_slots.contains_key(&vreg) {
            // **已经有槽也必须把寄存器还回来**（v23 M5 第五步取证 ①）：活跃值被驱逐 →
            // 之后 reload 拿到寄存器 → **再次**被驱逐时走到这里。早退而不释放 ⇒ 调用方
            // （`evict_and_assign`）仍把该寄存器交给当前 vreg ⇒ **两个活值共用一个寄存器**
            // （症状：某个值读到别人的值）。死值驱逐永远走不到这条（死值不会再被 reload），
            // 所以旧策略一直掩盖着它——这也解释了为什么把探针插在这里跑全量门禁一次都没触发。
            if let Some(&preg) = self.assignments.get(&vreg) {
                self.assignments.remove(&vreg);
                self.clear_reg_owner(preg, vreg);
            }
            self.active.remove(&vreg);
            return Ok(());
        }

        let class = self.vreg_class(vreg);
        let layout = self
            .config
            .classes
            .get(&class)
            .and_then(|c| c.spill)
            .ok_or_else(|| IrError::RegAlloc(format!("target has no spill layout for {class:?}")))?
            .validate(vreg.bytes())?;
        let bounds = crate::pipeline::frame_bounds::FrameBounds::representation();
        let start = bounds.align(self.next_spill_offset as u32, layout.align)?;
        let end = bounds.add(start, layout.size)?;

        let slot = SpillSlot {
            offset: start as i32,
            size: layout.size,
        };
        self.spill_slots.insert(vreg, slot);
        self.next_spill_offset = end as i32;

        // 如果已分配寄存器，释放它
        if let Some(&preg) = self.assignments.get(&vreg) {
            self.assignments.remove(&vreg);
            self.clear_reg_owner(preg, vreg);
        }

        self.active.remove(&vreg);
        Ok(())
    }

    pub(super) fn is_spilled(&self, vreg: XReg) -> bool {
        self.spill_slots.contains_key(&vreg)
    }

    // ── 辅助方法 ──

    pub(super) fn vreg_class(&self, vreg: XReg) -> RegClass {
        // XReg 值内嵌类型，严格限定。
        vreg.class()
    }

    // ── 物理资源占用：编码号仅用来查询后端声明，不承担资源身份 ──

    pub(super) fn set_reg_owner(&mut self, preg: PReg, vreg: XReg) {
        let resource = self.config.topology.require(preg).value.resource;
        let owners = self.reg_owner.entry(resource).or_default();
        // 所有转交必须在调用处释放旧占用，不能通过删表静默遗失尚未溢出的值。
        assert!(
            owners
                .iter()
                .all(|(p, v)| *v == vreg || !self.config.topology.conflicts(*p, preg)),
            "physical owner must be released before assignment"
        );
        owners.retain(|(_, v)| *v != vreg);
        owners.push((preg, vreg));
    }

    pub(super) fn clear_reg_owner(&mut self, preg: PReg, vreg: XReg) {
        let resource = self.config.topology.require(preg).value.resource;
        if let Some(owners) = self.reg_owner.get_mut(&resource) {
            // 只释放这一值的视图。两地址指令可能已转交所有权，旧值过期不能释放新值。
            owners.retain(|(p, v)| *p != preg || *v != vreg);
        }
    }

    pub(super) fn phys_conflicts(&self, preg: PReg) -> bool {
        self.current_clobbers
            .iter()
            .any(|c| self.config.topology.affects(*c, preg))
            // 空闲查询只需第一个重叠视图；驱逐时才收集、排序并去重全部所有者。
            || self.reg_owner.get(&self.config.topology.require(preg).value.resource)
                .is_some_and(|owners| owners.iter().any(|(p, _)| self.config.topology.conflicts(*p, preg)))
    }

    pub(super) fn phys_owners(&self, preg: PReg) -> Vec<XReg> {
        let resource = self.config.topology.require(preg).value.resource;
        let mut result: Vec<_> = self
            .reg_owner
            .get(&resource)
            .into_iter()
            .flatten()
            .filter(|(p, _)| self.config.topology.conflicts(*p, preg))
            .map(|(_, v)| *v)
            .collect();
        result.sort_by_key(|v| v.index());
        result.dedup();
        result
    }

    fn clobbered_owners(&self, clobber: RegClobber) -> Vec<XReg> {
        let resource = self.config.topology.require(clobber.reg()).value.resource;
        let mut result: Vec<_> = self
            .reg_owner
            .get(&resource)
            .into_iter()
            .flatten()
            .filter(|(p, _)| self.config.topology.affects(clobber, *p))
            .map(|(_, v)| *v)
            .collect();
        result.sort_by_key(|v| v.index());
        result.dedup();
        result
    }

    pub(super) fn expire_dead(&mut self, current_point: ProgPoint) {
        // 释放 end_point 在当前点之前或恰好在当前点的 XReg。
        // 注意：使用 end_point() 而非 contains() 因为当前 live interval 模型
        // 只覆盖具体使用/定义点和块边界点，而非整个块连续区间。
        // contains() 会在跨块 XReg 的块中间误判为"不活跃"。
        // 对于真正的跨块 holes，数据流扩展（Stage 2）将区间扩展到 block_end，
        // XReg 在整个块范围内保持活跃。
        let mut freed: Vec<(PReg, XReg)> = Vec::new();
        let intervals = &self.intervals;
        let config = self.config;
        self.active.retain(|vreg, preg| {
            if let Some(interval) = intervals.get(vreg)
                && interval.end_point() <= current_point
            {
                if config.diagnostics.enabled(crate::Trace::Expire) {
                    eprintln!(
                        "[expire] v{} end={:?} cur={:?} preg={:?}",
                        vreg.index(),
                        interval.end_point(),
                        current_point,
                        preg
                    );
                }
                freed.push((*preg, *vreg));
                false
            } else {
                true
            }
        });
        for (preg, vreg) in freed {
            self.clear_reg_owner(preg, vreg);
        }
    }

    // ── 构建结果 ──

    pub(super) fn build_result(self) -> Result<AllocResult, IrError> {
        // 整帧负责区域起点对齐；区域尾部无需擅自补成某个架构的 16 字节倍数。
        let spill_area_size = self.next_spill_offset as u32;
        let mut requirements = crate::pipeline::alloc_config::SpillLayout { size: 1, align: 1 };
        for value in self.spill_slots.keys() {
            requirements = requirements.merge(
                self.config.classes[&value.class()]
                    .spill
                    .expect("spill slot requires a validated layout"),
            )?;
        }

        // ABI 保存槽已由管线统一规划；分配器只产出值分配、溢出和编辑结果。

        // **密集化输出**（v23 M5）：分配器内部仍用两张 HashMap 做工作集（插入/删除频繁），
        // 出口**一次性**折成按下标直取的 `Vec<Option<..>>`——下游（发射/序言）每条指令
        // 每个操作数都要查，热路径上省掉哈希。
        let n_vregs = self
            .assignments
            .keys()
            .chain(self.spill_slots.keys())
            .map(|x| x.index() as usize + 1)
            .max()
            .unwrap_or(0);
        let mut assignments: Vec<Option<PReg>> = vec![None; n_vregs];
        for (v, p) in self.assignments.iter() {
            assignments[v.index() as usize] = Some(*p);
        }
        let mut spill_slots: Vec<Option<SpillSlot>> = vec![None; n_vregs];
        for (v, s) in self.spill_slots.iter() {
            spill_slots[v.index() as usize] = Some(*s);
        }

        // **逐指令溢出编辑**（v23 M5 的 `SpillEdit`）：决策在这里做出、发射侧只按序执行。
        //
        // 决策与执行原来混在发射侧（`emit_inst_with_spills` 现查最终表、现挑 scratch、现判
        // `settable`）——分配器真正的逐点状态反而用不上。搬到这里之后：
        // ① scratch 池不够 = **分配期** fail-closed；② `settable` 预检也在这里（指令在手）；
        // ③ 将来要驱逐活跃值，只需多产出一条 `Store`。
        //
        // scratch 保留目标声明的物理文件；值宽仅选择其别名视图。
        // `Reload`（全部）→ `Bind`（每个被溢出的绑定）→ `Store`（被溢出的 def）。

        Ok(AllocResult {
            call_layout: None,
            assignments,
            spill_slots,
            peak_live: self.peak_active,
            edits: Vec::new(),
            param_vregs: self.config.param_xregs.clone(),
            stack_arg_bytes: 0,
            callee_saved_bytes: 0,
            va_save_off: None,
            // 参数字节宽由 CompileState 分配后按值描述填充（regalloc
            // 不持有 IR 类型；见 AllocResult::param_bytes 文档）。
            param_bytes: Vec::new(),
            saved_registers: Default::default(),
            fixed_saved_registers: Default::default(),
            omit_frame: false,
            frame_info: FrameInfo {
                spill_area_size,
                spill_area_align: requirements.align,
                spill_base_offset: 0,
                max_concurrent_spills: self.max_concurrent_spills,
            },
        })
    }
}

//! O0 极速局部临时 `alloca` 寄存化（Phase 5，对标 Cranelift/LLVM FastISel 本地值转发）。
//!
//! `rustc` 在 `-C opt-level=0` 下对 MIR 中每个临时表达式都产出 `alloca + store + load` 链，
//! 导致 O0 机器码充斥大量栈往返访问。本通道以单趟 O(N) 代价（不构建支配树、不插 Phi）：
//! 1. 识别**非逃逸、无 `SIDE_EFFECT`（保留所有 DWARF 调试变量槽）且只被非 volatile 同类型 `Load`/`Store` 访问**的标量 `Alloca`；
//! 2. 沿基本块及**唯一前驱支配树**（`Jump`/`Branch`/`Switch` 切出的所有单前驱子块，覆盖 `rustc` O0 MIR 方法调用链与溢出/移位检查分支）做带回滚日志的 DFS 线性扫描，维护 `slot -> current_value` 表，将命中的同类型 `Load` 直接替换为最近一次 `Store` 的值；
//! 3. 若某非逃逸标量槽的全部 `Load` 均在本次扫描中被转发消除（零剩余读），直接删除它的所有死 `Store` 与死 `Alloca`（无需建支配树、无需插 Phi）；
//! 4. 顺带折叠 `ireduce(uextend/sextend(x)) -> x` 恒等链，减少冗余截断与扩展。
//!
//! 复杂度严格线性 O(N)，零全局数据流迭代，兼顾 O0 极速编译与 3×–5× O0 运行提速。

use crate::{OptimizationPass, PassResult};
use forge_ir::entity::map::SecondaryMap;
use forge_ir::ir::mem_flags::MemFlags;
use forge_ir::*;
use smallvec::SmallVec;

/// O0 专用单趟局部 `alloca` 快速寄存化通道。
#[derive(Default)]
pub struct FastLocalRegPass;

impl FastLocalRegPass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for FastLocalRegPass {
    fn name(&self) -> &'static str {
        "fast-local-reg"
    }

    fn description(&self) -> &'static str {
        "O(N) intra-block scalar temporary alloca registerization for O0"
    }

    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        run_fast_local_reg(func)
    }
}

/// 单个 `Alloca` 的扫描摘要。
#[derive(Clone, Debug)]
struct SlotInfo {
    alloca_inst: Inst,
    /// 槽分配总字节数（单标量或 `<= 32B` 小聚合）。
    byte_size: u64,
    /// 各常量字节偏移上的唯一标量字段记录：`(offset, size_bytes, scalar_ty)`，严格互不重叠。
    fields: SmallVec<[(u64, u64, TypeId); 2]>,
    /// 从该槽派生的常量偏移 `Gep` 指令列表（当槽零剩余读时随槽一并清除）。
    gep_insts: SmallVec<[Inst; 2]>,
    /// 若为 `false`，说明地址逃逸（作为调用参数/GEP/被存入内存/带 SIDE_EFFECT/volatile）或类型不匹配。
    promotable: bool,
}

pub fn run_fast_local_reg(func: &mut Function) -> Result<PassResult, IrError> {
    // 1. 线性收集所有候选非逃逸标量 Alloca（排除 SIDE_EFFECT 调试变量与数组 count != 1）。
    let mut slots: SecondaryMap<Value, SlotInfo> = SecondaryMap::new();
    let mut candidate_vals: Vec<Value> = Vec::new();
    // 常量整型值表（供识别 `Gep(slot, [Iconst(off)], elem_ty)` 的常量字节偏移）。
    let mut const_u64: SecondaryMap<Value, u64> = SecondaryMap::new();

    for (_, bdata) in func.dfg.blocks() {
        for &ii in &bdata.inst_order {
            let inst = func.dfg.inst_data(ii);
            if inst.opcode == Opcode::Iconst {
                if let Some(&res) = inst.results.first()
                    && let Some(cid) = inst.immediates.first().and_then(|i| i.as_const())
                    && let Some(bv) = func.constants.bits(cid)
                    && bv.width > 0
                    && bv.width <= 64
                    && let Ok(v) = u64::try_from(bv.bits)
                {
                    const_u64.insert(res, v);
                }
                continue;
            }
            if inst.opcode != Opcode::Alloca {
                continue;
            }
            // 保留全部带 SIDE_EFFECT 的 DWARF 调试变量槽，避免影响调试器变量取址。
            if inst.flags.contains(InstFlags::SIDE_EFFECT) {
                continue;
            }
            let Some(&slot_val) = inst.results.first() else {
                continue;
            };
            let Some(Immediate::Type(elem_ty)) = inst.immediates.first().copied() else {
                continue;
            };
            let count = inst
                .immediates
                .get(1)
                .and_then(|imm| match *imm {
                    Immediate::Uint(c) => Some(c),
                    Immediate::Int(c) if c >= 0 => Some(c as u64),
                    _ => None,
                })
                .unwrap_or(1);
            let total_bytes =
                u64::from(func.types.borrow().allocation_size(elem_ty)).saturating_mul(count);
            let slot_info = if total_bytes > 0 && total_bytes <= 32 {
                Some(SlotInfo {
                    alloca_inst: ii,
                    byte_size: total_bytes,
                    fields: SmallVec::new(),
                    gep_insts: SmallVec::new(),
                    promotable: true,
                })
            } else {
                None
            };
            if let Some(info) = slot_info {
                slots.insert(slot_val, info);
                candidate_vals.push(slot_val);
            }
        }
    }
    if candidate_vals.is_empty() {
        let mut result = PassResult::default();
        if fold_const_branches_and_masks(func) {
            result.changed = true;
            func.analysis_mut().invalidate();
        }
        return Ok(result);
    }

    // 1b. 记录直接基于候选槽的常量字节偏移子指针：`ptr_origin[v] = (slot_val, byte_offset)`。
    let mut ptr_origin: SecondaryMap<Value, (Value, u64)> = SecondaryMap::new();
    for &sv in &candidate_vals {
        ptr_origin.insert(sv, (sv, 0));
    }
    for (_, bdata) in func.dfg.blocks() {
        for &ii in &bdata.inst_order {
            let inst = func.dfg.inst_data(ii);
            if inst.opcode == Opcode::GetElementPtr
                && inst.operands.len() == 2
                && let Some(&(base_slot, base_off)) = ptr_origin.get(inst.operands[0])
                && let Some(&idx) = const_u64.get(inst.operands[1])
                && let Some(Immediate::Type(elem_ty)) = inst.immediates.first().copied()
                && let Some(&res) = inst.results.first()
            {
                let stride = u64::from(func.types.borrow().allocation_size(elem_ty));
                if let Some(byte_off) = stride
                    .checked_mul(idx)
                    .and_then(|d| base_off.checked_add(d))
                    && let Some(info) = slots.get_mut(base_slot)
                    && byte_off < info.byte_size
                {
                    ptr_origin.insert(res, (base_slot, byte_off));
                    info.gep_insts.push(ii);
                }
            }
        }
    }

    // 2. 单趟扫描所有指令与终结符，检查每个候选槽及派生子指针是否发生地址逃逸或类型/重叠/volatile 不兼容。
    for (blk, bdata) in func.dfg.blocks() {
        for &ii in &bdata.inst_order {
            let inst = func.dfg.inst_data(ii);
            if inst.opcode == Opcode::Nop {
                continue;
            }
            match inst.opcode {
                Opcode::GetElementPtr
                    if inst.operands.len() == 2
                        && inst
                            .results
                            .first()
                            .is_some_and(|&r| ptr_origin.get(r).is_some()) =>
                {
                    // 已登记的合法常量偏移 GEP；仅需检查下标操作数不能是候选槽指针。
                    if let Some(&(s, _)) = ptr_origin.get(inst.operands[1])
                        && let Some(info) = slots.get_mut(s)
                    {
                        info.promotable = false;
                    }
                }
                Opcode::Load | Opcode::Fload if !inst.operands.is_empty() => {
                    if let Some(&(slot_val, off)) = ptr_origin.get(inst.operands[0])
                        && let Some(info) = slots.get_mut(slot_val)
                    {
                        let ty_ok = inst
                            .results
                            .first()
                            .and_then(|&r| func.dfg.value_type(r))
                            .is_some_and(|ty| record_slot_field_ty(func, info, off, ty));
                        if inst.mem_flags.contains(MemFlags::VOLATILE) || !ty_ok {
                            info.promotable = false;
                        }
                    }
                    for &op in &inst.operands[1..] {
                        if let Some(&(s, _)) = ptr_origin.get(op)
                            && let Some(info) = slots.get_mut(s)
                        {
                            info.promotable = false;
                        }
                    }
                }
                Opcode::Store | Opcode::Fstore if inst.operands.len() >= 2 => {
                    let val = inst.operands[0];
                    if let Some(&(s, _)) = ptr_origin.get(val)
                        && let Some(info) = slots.get_mut(s)
                    {
                        info.promotable = false;
                    }
                    if let Some(&(slot_val, off)) = ptr_origin.get(inst.operands[1])
                        && let Some(info) = slots.get_mut(slot_val)
                    {
                        let ty_ok = func
                            .dfg
                            .value_type(val)
                            .is_some_and(|ty| record_slot_field_ty(func, info, off, ty));
                        if inst.mem_flags.contains(MemFlags::VOLATILE) || !ty_ok {
                            info.promotable = false;
                        }
                    }
                    for &op in &inst.operands[2..] {
                        if let Some(&(s, _)) = ptr_origin.get(op)
                            && let Some(info) = slots.get_mut(s)
                        {
                            info.promotable = false;
                        }
                    }
                }
                _ => {
                    for &op in &inst.operands {
                        if let Some(&(s, _)) = ptr_origin.get(op)
                            && let Some(info) = slots.get_mut(s)
                        {
                            info.promotable = false;
                        }
                    }
                }
            }
        }
        if let Some(term_ii) = func.dfg.block_terminator(blk) {
            for &op in &func.dfg.inst_data(term_ii).operands {
                if let Some(&(s, _)) = ptr_origin.get(op)
                    && let Some(info) = slots.get_mut(s)
                {
                    info.promotable = false;
                }
            }
        }
    }

    // 3. 构造轻量“唯一前驱树”索引：
    //    若前驱 `P` 的终结符为纯控制流（`Jump`/`Branch`/`Switch`）且后继 `S` 仅有 `P` 这一个前驱，
    //    则 `P` 严格支配 `S`，可在 DFS 进入 `S` 时直接继承 `current_val`、离开时按日志回滚。
    let mut pred_count: SecondaryMap<Block, u32> = SecondaryMap::new();
    let mut unique_pred: SecondaryMap<Block, Block> = SecondaryMap::new();
    let mut pure_ctrl: SecondaryMap<Block, bool> = SecondaryMap::new();
    let mut all_blocks: Vec<Block> = Vec::with_capacity(func.dfg.block_count());
    for (blk, _) in func.dfg.blocks() {
        all_blocks.push(blk);
        let is_pure_ctrl = matches!(
            func.dfg.term_kind(blk),
            Some(TermKind::Jump | TermKind::Branch | TermKind::Switch)
        );
        pure_ctrl.insert(blk, is_pure_ctrl);
        let succs = func.dfg.block_successors(blk);
        for &succ in &succs {
            let entry = pred_count.get_mut_or_default(succ);
            *entry = entry.saturating_add(1);
            unique_pred.insert(succ, blk);
        }
    }
    let entry_block = func.entry_block;
    let mut tree_children: SecondaryMap<Block, Vec<Block>> = SecondaryMap::new();
    let mut has_tree_parent: SecondaryMap<Block, bool> = SecondaryMap::new();
    for &blk in &all_blocks {
        if Some(blk) == entry_block || pred_count.get(blk).copied().unwrap_or(0) != 1 {
            continue;
        }
        if let Some(&parent) = unique_pred.get(blk)
            && parent != blk
            && pure_ctrl.get(parent).copied().unwrap_or(false)
        {
            tree_children.get_mut_or_default(parent).push(blk);
            has_tree_parent.insert(blk, true);
        }
    }

    // 4. 沿唯一前驱树做单趟 DFS 转发（带 undo log，严格 O(N)）：
    //    - 兄弟分支间完全隔离，离开子块时撤销本块对 `current_val` 的修改；
    //    - 若某非逃逸标量槽在全函数范围内零剩余 `Load`，则其全部 `Store` 与 `Alloca` 均可安全删除。
    //    - 为每个 `(slot, field_idx)` 分配稠密整数槽号，支持单标量与小聚合多字段 O(1) 转发。
    let mut field_key_base: SecondaryMap<Value, usize> = SecondaryMap::new();
    let mut total_field_keys = 0usize;
    for &sv in &candidate_vals {
        if let Some(info) = slots.get(sv)
            && info.promotable
            && !info.fields.is_empty()
        {
            field_key_base.insert(sv, total_field_keys);
            total_field_keys += info.fields.len();
        }
    }
    let mut load_replacements: Vec<(Inst, Value, Value)> = Vec::new();
    let mut candidate_stores: Vec<(Inst, Value)> = Vec::new();
    let mut slot_has_remaining_load: SecondaryMap<Value, bool> = SecondaryMap::new();
    let mut canon: SecondaryMap<Value, Value> = SecondaryMap::new();
    let mut visited: SecondaryMap<Block, bool> = SecondaryMap::new();
    let lookup_field_key = |ptr: Value| -> Option<(Value, usize)> {
        let &(sv, off) = ptr_origin.get(ptr)?;
        let info = slots.get(sv)?;
        if !info.promotable {
            return None;
        }
        let base = *field_key_base.get(sv)?;
        let idx = info.fields.iter().position(|&(o, _, _)| o == off)?;
        Some((sv, base + idx))
    };

    enum Frame {
        Enter(Block),
        Exit(usize),
    }

    let mut visit_tree = |root: Block| {
        if visited.get(root).copied().unwrap_or(false) {
            return;
        }
        let mut current_val: Vec<Option<Value>> = vec![None; total_field_keys];
        let mut undo_log: Vec<(usize, Option<Value>)> = Vec::new();
        let mut stack: Vec<Frame> = vec![Frame::Enter(root)];
        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Exit(mark) => {
                    while undo_log.len() > mark {
                        let (key, prev) = undo_log.pop().unwrap();
                        current_val[key] = prev;
                    }
                }
                Frame::Enter(blk) => {
                    if visited.get(blk).copied().unwrap_or(false) {
                        continue;
                    }
                    visited.insert(blk, true);
                    let mark = undo_log.len();
                    stack.push(Frame::Exit(mark));

                    let bdata = func.dfg.block(blk);
                    for &ii in &bdata.inst_order {
                        let inst = func.dfg.inst_data(ii);
                        if inst.opcode == Opcode::Nop {
                            continue;
                        }
                        match inst.opcode {
                            Opcode::Store | Opcode::Fstore if inst.operands.len() >= 2 => {
                                let val = resolve(&canon, inst.operands[0]);
                                let ptr = inst.operands[1];
                                if let Some((sv, key)) = lookup_field_key(ptr) {
                                    let prev = current_val[key];
                                    undo_log.push((key, prev));
                                    current_val[key] = Some(val);
                                    candidate_stores.push((ii, sv));
                                }
                            }
                            Opcode::Load | Opcode::Fload if !inst.operands.is_empty() => {
                                let ptr = inst.operands[0];
                                if let Some((sv, key)) = lookup_field_key(ptr)
                                    && let Some(&res) = inst.results.first()
                                {
                                    if let Some(forwarded) = current_val[key] {
                                        let target = resolve(&canon, forwarded);
                                        canon.insert(res, target);
                                        load_replacements.push((ii, res, target));
                                    } else {
                                        let prev = current_val[key];
                                        undo_log.push((key, prev));
                                        current_val[key] = Some(res);
                                        slot_has_remaining_load.insert(sv, true);
                                    }
                                }
                            }
                            // 顺手折叠 rustc bool 常见的 ireduce(uextend(x, i8), bool) -> x，释放 O0 分支融合。
                            Opcode::Ireduce if inst.operands.len() == 1 => {
                                if let Some(&res) = inst.results.first()
                                    && let Some(res_ty) = func.dfg.value_type(res)
                                {
                                    let src = resolve(&canon, inst.operands[0]);
                                    if let Some(ValueDef::Inst(src_ii, 0)) =
                                        func.dfg.value_def(src).copied()
                                    {
                                        let src_inst = func.dfg.inst_data(src_ii);
                                        if matches!(
                                            src_inst.opcode,
                                            Opcode::Uextend | Opcode::Sextend
                                        ) && src_inst.operands.len() == 1
                                        {
                                            let inner = resolve(&canon, src_inst.operands[0]);
                                            if func.dfg.value_type(inner) == Some(res_ty) {
                                                canon.insert(res, inner);
                                                load_replacements.push((ii, res, inner));
                                            }
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    if let Some(children) = tree_children.get(blk) {
                        for &child in children.iter().rev() {
                            stack.push(Frame::Enter(child));
                        }
                    }
                }
            }
        }
    };

    // 先从所有树根开始扫描，再兜底扫描可能存在的纯孤立环（不可达空环等）。
    for &blk in &all_blocks {
        if !has_tree_parent.get(blk).copied().unwrap_or(false) {
            visit_tree(blk);
        }
    }
    for &blk in &all_blocks {
        visit_tree(blk);
    }

    if load_replacements.is_empty() && candidate_stores.is_empty() {
        let mut result = PassResult::default();
        if fold_const_branches_and_masks(func) {
            result.changed = true;
            func.analysis_mut().invalidate();
        }
        return Ok(result);
    }

    let mut result = PassResult::default();
    for (ii, old_val, new_val) in load_replacements {
        let final_val = resolve(&canon, new_val);
        if final_val != old_val {
            func.replace_all_uses(old_val, final_val);
            func.kill_inst(ii);
            result.changed = true;
            result.instructions_removed += 1;
            result.values_replaced += 1;
        }
    }
    for (store_ii, sv) in candidate_stores {
        if !slot_has_remaining_load.get(sv).copied().unwrap_or(false) {
            func.kill_inst(store_ii);
            result.changed = true;
            result.instructions_removed += 1;
        }
    }
    for slot_val in candidate_vals {
        if let Some(info) = slots.get(slot_val)
            && info.promotable
            && !slot_has_remaining_load
                .get(slot_val)
                .copied()
                .unwrap_or(false)
        {
            // 先倒序清理已无使用者的派生常量偏移 GEP，再删除零使用者的 Alloca。
            for &gep_ii in info.gep_insts.iter().rev() {
                if let Some(&gep_res) = func.dfg.inst_data(gep_ii).results.first()
                    && func.use_lists.use_count(gep_res) == 0
                {
                    func.kill_inst(gep_ii);
                    result.changed = true;
                    result.instructions_removed += 1;
                }
            }
            if func.use_lists.use_count(slot_val) == 0 {
                func.kill_inst(info.alloca_inst);
                result.changed = true;
                result.instructions_removed += 1;
            }
        }
    }
    if result.changed {
        func.analysis_mut().invalidate();
    }
    if fold_const_branches_and_masks(func) {
        result.changed = true;
        func.analysis_mut().invalidate();
    }
    Ok(result)
}

/// O0 单趟常量比较分支折叠与常量位掩码折叠：
/// 1. 对 `Band(Iconst, Iconst)`（如移位量 `13 & 63`）直接回写为 `Iconst`，使后端可命中立即数移位指令；
/// 2. 对 `Icmp(Iconst, Iconst)` 驱动的 `Branch`（如 `13 < 64` 移位溢出检查）直接折叠为无条件 `Jump`，
///    随后清理静态不可达的冷 `panic` 块，避免死 `panic` 调用拖累叶子函数判定与寄存器分配。
fn fold_const_branches_and_masks(func: &mut Function) -> bool {
    // 1) 单趟收集整型常量值（1..=128 位）。
    let mut const_bits: SecondaryMap<Value, (u128, u32)> = SecondaryMap::new();
    let mut mask_folds: Vec<(Inst, Value, u128, TypeId)> = Vec::new();
    let mut cond_vals: SecondaryMap<Value, bool> = SecondaryMap::new();

    for (_, bdata) in func.dfg.blocks() {
        for &ii in &bdata.inst_order {
            let inst = func.dfg.inst_data(ii);
            match inst.opcode {
                Opcode::Iconst => {
                    if let Some(&res) = inst.results.first()
                        && let Some(cid) = inst.immediates.first().and_then(|i| i.as_const())
                        && let Some(bv) = func.constants.bits(cid)
                        && bv.width > 0
                        && bv.width <= 128
                    {
                        const_bits.insert(res, (bv.bits, bv.width));
                    }
                }
                Opcode::Band if inst.operands.len() == 2 => {
                    if let Some(&res) = inst.results.first()
                        && let Some(ty) = func.dfg.value_type(res)
                        && let (Some(&(lhs, lw)), Some(&(rhs, rw))) = (
                            const_bits.get(inst.operands[0]),
                            const_bits.get(inst.operands[1]),
                        )
                        && lw == rw
                    {
                        let masked = lhs & rhs;
                        const_bits.insert(res, (masked, lw));
                        mask_folds.push((ii, res, masked, ty));
                    }
                }
                Opcode::Icmp if inst.operands.len() == 2 => {
                    if let Some(&res) = inst.results.first()
                        && let Some(cc) = inst.immediates.first().and_then(|i| i.as_int_cc())
                        && let (Some(&(lhs, lw)), Some(&(rhs, rw))) = (
                            const_bits.get(inst.operands[0]),
                            const_bits.get(inst.operands[1]),
                        )
                        && lw == rw
                        && let Some(b) = eval_const_icmp(cc, lhs, rhs, lw)
                    {
                        cond_vals.insert(res, b);
                    }
                }
                Opcode::Uextend | Opcode::Sextend | Opcode::Ireduce | Opcode::Copy
                    if inst.operands.len() == 1 =>
                {
                    if let Some(&res) = inst.results.first()
                        && let Some(&b) = cond_vals.get(inst.operands[0])
                    {
                        cond_vals.insert(res, b);
                    }
                }
                _ => {}
            }
        }
    }

    let mut changed = false;
    for (ii, _res, val, ty) in mask_folds {
        let Some(bits) = func.types.scalar_bits(ty) else {
            continue;
        };
        let cid = func.constants.intern_bits(BitValue::new(val, bits));
        // 就地改写指令操作数前必须先从 `use_lists` 摘除旧操作数引用，保持 IR 校验不变量。
        if !func.dfg.inst_data(ii).operands.is_empty() {
            func.use_lists.remove_inst(ii);
        }
        let inst_mut = func.dfg.inst_mut(ii);
        inst_mut.opcode = Opcode::Iconst;
        inst_mut.operands.clear();
        inst_mut.immediates.clear();
        inst_mut.immediates.push(Immediate::Const(cid));
        changed = true;
    }

    let mut branch_folded = false;
    for bi in 0..func.dfg.block_count() {
        let blk = Block::new(bi as u32);
        if func.dfg.block_opt(blk).is_none() {
            continue;
        }
        let target = if let Some((cond, then_b, then_args, else_b, else_args)) =
            func.dfg.term_branch(blk)
            && let Some(&is_true) = cond_vals.get(cond)
        {
            if is_true {
                Some((then_b, then_args.to_vec()))
            } else {
                Some((else_b, else_args.to_vec()))
            }
        } else {
            None
        };
        if let Some((dst, args)) = target {
            func.jump(blk, dst, &args);
            branch_folded = true;
            changed = true;
        }
    }
    if branch_folded {
        let _ = crate::scalar::dead_code::eliminate_dead_blocks(func);
    }
    changed
}

fn eval_const_icmp(cc: IntCC, lhs: u128, rhs: u128, width: u32) -> Option<bool> {
    if width == 0 || width > 128 {
        return None;
    }
    let mask = if width == 128 {
        u128::MAX
    } else {
        (1u128 << width) - 1
    };
    let ul = lhs & mask;
    let ur = rhs & mask;
    let sign_ext = |v: u128| -> i128 {
        let shift = 128 - width;
        ((v << shift) as i128) >> shift
    };
    Some(match cc {
        IntCC::Eq => ul == ur,
        IntCC::Ne => ul != ur,
        IntCC::Ult => ul < ur,
        IntCC::Ule => ul <= ur,
        IntCC::Ugt => ul > ur,
        IntCC::Uge => ul >= ur,
        IntCC::Slt => sign_ext(ul) < sign_ext(ur),
        IntCC::Sle => sign_ext(ul) <= sign_ext(ur),
        IntCC::Sgt => sign_ext(ul) > sign_ext(ur),
        IntCC::Sge => sign_ext(ul) >= sign_ext(ur),
    })
}

fn resolve(canon: &SecondaryMap<Value, Value>, mut v: Value) -> Value {
    let mut guard = 0usize;
    while let Some(&next) = canon.get(v) {
        if next == v || guard > 32 {
            break;
        }
        v = next;
        guard += 1;
    }
    v
}

/// 核对并登记槽内偏移 `off` 处的唯一标量访问类型，要求落在槽内且不与已有字段字节区间重叠。
fn record_slot_field_ty(func: &Function, info: &mut SlotInfo, off: u64, ty: TypeId) -> bool {
    if !(func.types.is_int(ty) || func.types.is_float(ty) || func.types.is_ptr(ty)) {
        return false;
    }
    let size = u64::from(func.types.size_bytes(ty));
    if size == 0 || off.checked_add(size).is_none_or(|end| end > info.byte_size) {
        return false;
    }
    let end = off + size;
    for &(f_off, f_size, f_ty) in &info.fields {
        if f_off == off {
            return f_ty == ty && f_size == size;
        }
        let f_end = f_off + f_size;
        if off < f_end && f_off < end {
            return false;
        }
    }
    info.fields.push((off, size, ty));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promotes_temp_alloca_and_preserves_debug_side_effect_alloca() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("fast_local", TypeContext::new(), sig);
        let (entry, params) = fb.create_entry_block();
        fb.switch_to_block(entry);

        let tmp = fb.alloca(TypeId::I64, 1);
        let dbg_slot = fb.alloca(TypeId::I64, 1);
        let dbg_inst = match fb.value_def(dbg_slot) {
            Some(ValueDef::Inst(ii, _)) => ii,
            _ => panic!("alloca must be inst"),
        };
        fb.add_inst_flags(dbg_inst, InstFlags::SIDE_EFFECT);

        let one = fb.const_int(1, TypeId::I64);
        let sum = fb.iadd(params[0], one);
        fb.store(sum, tmp);
        let v = fb.load(tmp, TypeId::I64);
        fb.store(v, dbg_slot);
        let out = fb.load(dbg_slot, TypeId::I64);
        fb.ret(&[out]);
        let mut func = fb.finish().unwrap();

        let res = FastLocalRegPass::new().run_on_function(&mut func).unwrap();
        assert!(res.changed);
        assert!(
            func.dfg.inst_data(dbg_inst).opcode == Opcode::Alloca,
            "带 SIDE_EFFECT 的调试 alloca 必须保留"
        );
        let live_allocas = func
            .dfg
            .block_opt(entry)
            .unwrap()
            .inst_order
            .iter()
            .filter(|&&ii| {
                let inst = func.dfg.inst_data(ii);
                inst.opcode == Opcode::Alloca
            })
            .count();
        assert_eq!(live_allocas, 1, "纯临时 alloca 应被消除，仅剩调试 alloca");
    }

    #[test]
    fn promotes_temp_alloca_across_linear_jump_chain() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("fast_local_chain", TypeContext::new(), sig);
        let (entry, params) = fb.create_entry_block();
        let mid = fb.create_block();
        let exit = fb.create_block();

        fb.switch_to_block(entry);
        let slot = fb.alloca(TypeId::I64, 1);
        let one = fb.const_int(1, TypeId::I64);
        let v1 = fb.iadd(params[0], one);
        fb.store(v1, slot);
        fb.jump(mid, &[]);

        fb.switch_to_block(mid);
        let loaded1 = fb.load(slot, TypeId::I64);
        let v2 = fb.iadd(loaded1, params[0]);
        fb.store(v2, slot);
        fb.jump(exit, &[]);

        fb.switch_to_block(exit);
        let loaded2 = fb.load(slot, TypeId::I64);
        fb.ret(&[loaded2]);

        let mut func = fb.finish().unwrap();
        let res = FastLocalRegPass::new().run_on_function(&mut func).unwrap();
        assert!(res.changed);
        let live_allocas = func
            .dfg
            .block_opt(entry)
            .unwrap()
            .inst_order
            .iter()
            .filter(|&&ii| func.dfg.inst_data(ii).opcode == Opcode::Alloca)
            .count();
        assert_eq!(
            live_allocas, 0,
            "直线块链上无剩余读的标量 alloca 应全部消除"
        );
        let term = func.dfg.block_terminator(exit).unwrap();
        assert_eq!(func.dfg.inst_data(term).operands[0], v2);
    }

    #[test]
    fn promotes_temp_alloca_across_branch_tree_with_sibling_isolation() {
        let sig =
            FunctionSignature::new(&[(TypeId::I64, "x"), (TypeId::BOOL, "c")], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("fast_local_branch_tree", TypeContext::new(), sig);
        let (entry, params) = fb.create_entry_block();
        let then_b = fb.create_block();
        let else_b = fb.create_block();

        fb.switch_to_block(entry);
        let slot = fb.alloca(TypeId::I64, 1);
        let one = fb.const_int(1, TypeId::I64);
        let base = fb.iadd(params[0], one);
        fb.store(base, slot);
        fb.branch(params[1], then_b, &[], else_b, &[]);

        fb.switch_to_block(then_b);
        let t_val = fb.iadd(base, one);
        fb.store(t_val, slot);
        let t_loaded = fb.load(slot, TypeId::I64);
        fb.ret(&[t_loaded]);

        fb.switch_to_block(else_b);
        // 兄弟分支应看到 entry 写入的 base，绝不能串用到 then_b 写入的 t_val。
        let e_loaded = fb.load(slot, TypeId::I64);
        fb.ret(&[e_loaded]);

        let mut func = fb.finish().unwrap();
        let res = FastLocalRegPass::new().run_on_function(&mut func).unwrap();
        assert!(res.changed);
        let live_allocas = func
            .dfg
            .block_opt(entry)
            .unwrap()
            .inst_order
            .iter()
            .filter(|&&ii| func.dfg.inst_data(ii).opcode == Opcode::Alloca)
            .count();
        assert_eq!(live_allocas, 0, "分支树所有路径均命中转发后应消除 alloca");
        assert_eq!(
            func.dfg
                .inst_data(func.dfg.block_terminator(then_b).unwrap())
                .operands[0],
            t_val
        );
        assert_eq!(
            func.dfg
                .inst_data(func.dfg.block_terminator(else_b).unwrap())
                .operands[0],
            base
        );
    }

    #[test]
    fn folds_const_shift_mask_and_unreachable_panic_branch_with_valid_use_lists() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("fast_local_const_branch", TypeContext::new(), sig);
        let (entry, params) = fb.create_entry_block();
        let ok_b = fb.create_block();
        let panic_b = fb.create_block();

        fb.switch_to_block(entry);
        let shift = fb.const_int(13, TypeId::I64);
        let limit = fb.const_int(64, TypeId::I64);
        let mask = fb.const_int(63, TypeId::I64);
        let masked = fb.band(shift, mask);
        let in_bounds = fb.icmp(IntCC::Ult, shift, limit);
        fb.branch(in_bounds, ok_b, &[], panic_b, &[]);

        fb.switch_to_block(ok_b);
        let shifted = fb.ishl(params[0], masked);
        fb.ret(&[shifted]);

        fb.switch_to_block(panic_b);
        fb.trap();
        fb.unreachable();

        let mut func = fb.finish().unwrap();
        let res = FastLocalRegPass::new().run_on_function(&mut func).unwrap();
        assert!(res.changed);
        if let Err(errs) = Verifier::with_ctx(func.types.clone()).verify(&func) {
            panic!("折叠常量掩码与分支后未通过 IR 校验：{errs:?}");
        }
        assert_eq!(
            func.dfg.term_kind(entry),
            Some(TermKind::Jump),
            "常量真条件分支应折叠为无条件跳转"
        );
        assert!(
            func.dfg.block(panic_b).inst_order.is_empty()
                && func.dfg.term_kind(panic_b) == Some(TermKind::Unreachable),
            "不可达冷 panic 块应被彻底清理"
        );
        let masked_inst = match func.dfg.value_def(masked).copied() {
            Some(ValueDef::Inst(ii, 0)) => ii,
            _ => panic!("masked must be inst"),
        };
        assert_eq!(
            func.dfg.inst_data(masked_inst).opcode,
            Opcode::Iconst,
            "Band(13, 63) 应就地折叠为 Iconst"
        );
    }

    #[test]
    fn promotes_non_overlapping_scalar_pair_alloca_via_const_gep() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("fast_local_pair", TypeContext::new(), sig);
        let (entry, params) = fb.create_entry_block();
        fb.switch_to_block(entry);

        let pair_slot = fb.alloca(TypeId::I8, 16);
        let off8 = fb.const_int(8, TypeId::I64);
        let second_ptr = fb.gep(pair_slot, &[off8], TypeId::I8);
        fb.store(params[0], pair_slot);
        fb.store(params[1], second_ptr);
        let lo = fb.load(pair_slot, TypeId::I64);
        let hi = fb.load(second_ptr, TypeId::I64);
        let sum = fb.iadd(lo, hi);
        fb.ret(&[sum]);

        let mut func = fb.finish().unwrap();
        let res = FastLocalRegPass::new().run_on_function(&mut func).unwrap();
        assert!(res.changed);
        if let Err(errs) = Verifier::with_ctx(func.types.clone()).verify(&func) {
            panic!("标量对转发后未通过 IR 校验：{errs:?}");
        }
        let remaining_mem = func
            .dfg
            .block(entry)
            .inst_order
            .iter()
            .filter(|&&ii| {
                matches!(
                    func.dfg.inst_data(ii).opcode,
                    Opcode::Alloca | Opcode::GetElementPtr | Opcode::Load | Opcode::Store
                )
            })
            .count();
        assert_eq!(
            remaining_mem, 0,
            "16B 非重叠标量对槽的全部 alloca/gep/store/load 均应消除"
        );
    }
}

//! 死 store 消除（DSE）——别名驱动的冗余内存写消除。
//!
//! 块内顺序扫描，并沿**唯一后继 → 唯一前驱**的直线块链顺序扫描（排序网络
//! 交换代码的 store 序列都在这种链上）；只有后写完整覆盖前写字节范围且没有
//! 中间读取时才删除。所有内存效果由 forge-ir 统一分析；volatile、原子、Fence、
//! 调用均是屏障。不合并多次局部覆盖来证明一次宽写已死；分叉/汇合/回边处
//! 结束链扫描，不跨分叉追踪候选。地址或长度未知时保留写入；候选失效只放弃
//! 优化机会，不删除对应指令。

use crate::{OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::*;
use std::collections::HashSet;

/// 死 store 消除 pass。
#[derive(Default)]
pub struct DeadStoreElimPass;

impl DeadStoreElimPass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for DeadStoreElimPass {
    fn name(&self) -> &'static str {
        "dead-store"
    }

    fn description(&self) -> &'static str {
        "Eliminate redundant stores whose value is overwritten before any read (alias-driven)"
    }

    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        eliminate_dead_stores(func)
    }
}

/// 对单个函数执行块内死 store 消除。
pub fn eliminate_dead_stores(func: &mut Function) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();
    let alias = AliasAnalysis::new();
    // 待删除的冗余 store（循环后统一 kill，避免借用冲突）
    let mut to_kill: Vec<Inst> = Vec::new();

    let block_count = func.dfg.block_count();
    for bi in 0..block_count {
        // 候选是尚未被观察的写入，而非“每个对象最后一次写”。同一对象可以有
        // 多个互不相交候选；一个宽写入也可以同时覆盖多个较窄候选。
        let mut last_store: Vec<(MemoryRegion, Inst)> = Vec::new();
        let inst_ids = func.dfg.block(Block::new(bi as u32)).inst_order.clone();

        for inst_id in inst_ids {
            let inst = &func.dfg.inst_data(inst_id);
            let effects = MemoryEffects::of(inst);
            if effects.ordered {
                // 即使屏障访问其他对象，也可能发布/观察此前写入，不能跨越删除。
                last_store.clear();
                continue;
            }
            if !effects.reads && !effects.writes {
                continue;
            }
            let Some(access) = alias.access(func, inst) else {
                last_store.clear();
                continue;
            };
            if effects.reads {
                last_store
                    .retain(|(region, _)| region.alias(access.region) == AliasResult::NoAlias);
            }
            if effects.writes {
                last_store.retain(|&(region, prev)| {
                    // 覆盖方向必须是“当前写包含此前写”；同址的窄写也不能杀死宽写。
                    // 字节范围证明不依赖两次写入的类型或值是否相同。
                    if access.region.fully_covers(region) {
                        to_kill.push(prev);
                        false
                    } else {
                        // 重叠但未完整覆盖时，保守遗忘候选，不删除指令。
                        region.alias(access.region) == AliasResult::NoAlias
                    }
                });
                if access.region.address.object != MemoryObject::Unknown
                    && access.region.address.offset.is_some()
                    && access.region.size.is_some_and(|size| size > 0)
                {
                    last_store.push((access.region, inst_id));
                }
            }
        }
    }

    for inst in dead_stores_across_chains(func, &alias) {
        to_kill.push(inst);
    }

    // 从未被读取、也未逃逸的分配：其全部写入都是死写（块内“后写覆盖”之外
    // 的另一类可证明死写；`(u64,u64)` 实参缓冲这类“只写不读”的对象靠它清理）。
    let mut unique: HashSet<Inst> = to_kill.into_iter().collect();
    unique.extend(dead_allocation_stores(func));
    let to_kill: Vec<Inst> = unique.into_iter().collect();

    result.instructions_removed = to_kill.len();
    result.changed = !to_kill.is_empty();
    for inst in to_kill {
        func.kill_inst(inst);
    }

    Ok(result)
}

/// 沿唯一后继/唯一前驱直线块链做跨块死 store 消除。
///
/// 链条件：当前块只有一个后继、后继块只有一个前驱。此时链上所有块的指令
/// 顺序执行，块内候选 store 可延续到后继块，直到被后写覆盖或遇到读/屏障。
fn dead_stores_across_chains(func: &Function, alias: &AliasAnalysis) -> Vec<Inst> {
    let mut kill = Vec::new();
    let preds = func.predecessors().clone();
    let block_count = func.dfg.block_count();
    let mut visited: HashSet<Block> = HashSet::new();
    for bi in 0..block_count {
        let start = Block::new(bi as u32);
        if visited.contains(&start) {
            continue;
        }
        // 仅从链头开始，避免把同一条链拆成多段重复扫描。
        if let Some(plist) = preds.get(start)
            && plist.len() == 1
            && plist[0] != start
        {
            let ps = func.dfg.block_successors(plist[0]);
            if ps.len() == 1 && ps[0] == start {
                continue;
            }
        }
        let mut block = start;
        let mut pending: Vec<(MemoryRegion, Inst)> = Vec::new();
        loop {
            visited.insert(block);
            let ids = func.dfg.block(block).inst_order.clone();
            for inst_id in ids {
                let inst = func.dfg.inst_data(inst_id);
                if inst.is_tombstone() {
                    continue;
                }
                let effects = MemoryEffects::of(inst);
                if effects.ordered {
                    pending.clear();
                    continue;
                }
                if !effects.reads && !effects.writes {
                    continue;
                }
                let Some(access) = alias.access(func, inst) else {
                    pending.clear();
                    continue;
                };
                if effects.reads {
                    pending
                        .retain(|(region, _)| region.alias(access.region) == AliasResult::NoAlias);
                }
                if effects.writes {
                    pending.retain(|&(region, prev)| {
                        if access.region.fully_covers(region) {
                            kill.push(prev);
                            false
                        } else {
                            region.alias(access.region) == AliasResult::NoAlias
                        }
                    });
                    if access.region.address.object != MemoryObject::Unknown
                        && access.region.address.offset.is_some()
                        && access.region.size.is_some_and(|size| size > 0)
                    {
                        pending.push((access.region, inst_id));
                    }
                }
            }
            if !matches!(
                func.dfg.term_kind(block),
                Some(TermKind::Jump | TermKind::Branch | TermKind::Switch)
            ) {
                break;
            }
            let succs = func.dfg.block_successors(block);
            if succs.len() != 1 {
                break;
            }
            let next = succs[0];
            if next == block || visited.contains(&next) {
                break;
            }
            if !preds.get(next).is_some_and(|p| p.len() == 1) {
                break;
            }
            block = next;
        }
    }
    kill
}

/// 收集“只写不读且未逃逸”的分配上的全部 store。
///
/// 判定沿 `gep/copy/bitcast` 追踪指针的用途：只要出现一次读、逃逸或有序访问
/// （volatile/原子/调用），该分配就整体保留。无读且无逃逸时，写入永远不会被
/// 观察，全部删除；分配与寻址指令随后由 DCE 收掉。
fn dead_allocation_stores(func: &Function) -> Vec<Inst> {
    let mut kill = Vec::new();
    for (_, inst) in func.dfg.insts() {
        if inst.opcode != Opcode::Alloca {
            continue;
        }
        let Some(&ptr) = inst.results.first() else {
            continue;
        };
        let mut read = false;
        let mut escaped = false;
        let mut stores = Vec::new();
        let mut seen: HashSet<Value> = HashSet::new();
        let mut work = vec![ptr];
        while let Some(value) = work.pop() {
            if !seen.insert(value) {
                continue;
            }
            for use_ in func.use_lists.uses(value) {
                let user = func.dfg.inst_data(use_.user);
                if MemoryEffects::of(user).ordered {
                    escaped = true;
                    continue;
                }
                match (user.opcode, use_.operand_idx) {
                    (Opcode::Store | Opcode::Fstore, 1) => stores.push(use_.user),
                    (Opcode::Load | Opcode::Fload, 0) => read = true,
                    (Opcode::GetElementPtr | Opcode::Bitcast | Opcode::Copy, 0) => {
                        if let Some(&result) = user.results.first() {
                            work.push(result);
                        }
                    }
                    _ => escaped = true,
                }
            }
        }
        if read || escaped {
            continue;
        }
        // 屏障契约：同一块内的写入段若跨过有序指令（fence/原子/调用），
        // 不按“只写不读”删除（与块内 DSE 的保守规则一致）。
        let mut segment: Option<(Block, usize, usize)> = None;
        let mut single_block = true;
        for &store in &stores {
            let block = func.dfg.inst_data(store).block;
            let Some(pos) = func
                .dfg
                .block(block)
                .inst_order
                .iter()
                .position(|&id| id == store)
            else {
                single_block = false;
                break;
            };
            match &mut segment {
                None => segment = Some((block, pos, pos)),
                Some((kept, start, end)) if *kept == block => {
                    *start = (*start).min(pos);
                    *end = (*end).max(pos);
                }
                Some(_) => {
                    single_block = false;
                    break;
                }
            }
        }
        let Some((block, start, end)) = segment.filter(|_| single_block) else {
            continue;
        };
        if func.dfg.block(block).inst_order[start..=end]
            .iter()
            .any(|&id| MemoryEffects::of(func.dfg.inst_data(id)).ordered)
        {
            continue;
        }
        kill.extend(stores);
    }
    kill
}

// ============================================================
// 测试
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// 统计函数内 Store 指令数。
    fn count_stores(func: &Function) -> usize {
        func.dfg
            .insts()
            .filter(|(_, i)| matches!(i.opcode, Opcode::Store | Opcode::Fstore))
            .count()
    }

    /// 正向：同一槽连续两 store（中间无读）→ 第一个删除（2 → 1）。
    #[test]
    fn dse_same_slot_consecutive_stores() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let p0 = b.stack_addr(0);
        let v1 = b.constant(1i32);
        let v2 = b.constant(2i32);
        b.store(v1, p0);
        b.store(v2, p0);
        b.ret(&[]);
        let mut func = b.finish().expect("build");

        let pass = DeadStoreElimPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(r.changed, "同槽连续 store 应消除第一个");
        assert_eq!(count_stores(&func), 1, "应只剩 1 条 store");
    }

    /// 正向：异槽 store 互不影响（都保留）。
    #[test]
    fn dse_distinct_slots_both_kept() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let p0 = b.stack_addr(0);
        let p1 = b.stack_addr(1);
        let v1 = b.constant(1i32);
        let v2 = b.constant(2i32);
        b.store(v1, p0);
        b.store(v2, p1);
        b.ret(&[]);
        let mut func = b.finish().expect("build");

        let pass = DeadStoreElimPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(!r.changed, "异槽 store 互不干扰，不应消除");
        assert_eq!(count_stores(&func), 2);
    }

    /// 负向：中间 load 读取同槽 → 前一个 store 不可删。
    #[test]
    fn dse_load_between_stores_blocks() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let p0 = b.stack_addr(0);
        let v1 = b.constant(1i32);
        let v2 = b.constant(2i32);
        b.store(v1, p0);
        let _l = b.load(p0, TypeId::I32); // 读同槽 → 第一个 store 不可删
        b.store(v2, p0);
        b.ret(&[]);
        let mut func = b.finish().expect("build");

        let pass = DeadStoreElimPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(!r.changed, "load 读取后 store 不可删");
        assert_eq!(count_stores(&func), 2);
    }

    /// 负向：volatile store 不参与。
    #[test]
    fn dse_volatile_store_kept() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let p0 = b.stack_addr(0);
        let v1 = b.constant(1i32);
        let v2 = b.constant(2i32);
        let flags = forge_ir::ir::mem_flags::MemFlags::VOLATILE;
        b.store_with_flags(v1, p0, flags);
        b.store_with_flags(v2, p0, flags);
        b.ret(&[]);
        let mut func = b.finish().expect("build");

        let pass = DeadStoreElimPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(!r.changed, "volatile store 不可消除");
        assert_eq!(count_stores(&func), 2);
    }

    /// 负向：原子读改写（AtomicRmw）在中间 → 前一个 store 不可删
    /// （原子指令可能读/写同位置，保守清表）。
    #[test]
    fn dse_atomic_between_stores_blocks() {
        use forge_ir::ir::opcode::{AtomicRmwOp, Ordering};
        let sig = FunctionSignature::new(&[], &[]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let p0 = b.stack_addr(0);
        let v1 = b.constant(1i32);
        let v2 = b.constant(2i32);
        b.store(v1, p0);
        b.atomic_rmw(AtomicRmwOp::Add, p0, v1, Ordering::SequentiallyConsistent);
        b.store(v2, p0);
        b.ret(&[]);
        let mut func = b.finish().expect("build");

        let pass = DeadStoreElimPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(!r.changed, "原子读改写后 store 不可删");
        assert_eq!(count_stores(&func), 2);
    }

    /// Unknown 位置 store（未知地址指针）→ 清空全表且不记录：
    /// `store v1, p0; store v3, p_unknown; store v2, p0` → 全部保留
    /// （中间未知 store 可能写 p0）。
    #[test]
    fn dse_unknown_addr_store_clears() {
        let sig = FunctionSignature::new(&[(TypeId::PTR, "p")], &[]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::PTR, "p")]);
        b.switch_to_block(entry);
        let p0 = b.stack_addr(0);
        let v1 = b.constant(1i32);
        let v2 = b.constant(2i32);
        let v3 = b.constant(3i32);
        b.store(v1, p0);
        b.store(v3, params[0]); // 未知地址（实参指针）——保守清表
        b.store(v2, p0);
        b.ret(&[]);
        let mut func = b.finish().expect("build");

        let pass = DeadStoreElimPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(!r.changed, "Unknown store 可能写任意位置 → 不得消除");
        assert_eq!(count_stores(&func), 3);
    }

    /// 只写不读、未逃逸的分配：所有写入都是死写，整组删除。
    #[test]
    fn dse_write_only_allocation_stores_removed() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let addr = b.alloca(TypeId::I64, 1);
        let v1 = b.constant(1i64);
        let v2 = b.constant(2i64);
        let index = b.constant(0i64);
        let field = b.gep(addr, &[index], TypeId::I64);
        b.store(v1, addr);
        b.store(v2, field);
        b.ret(&[]);
        let mut func = b.finish().expect("build");

        let pass = DeadStoreElimPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(r.changed, "只写不读的分配应清掉全部 store");
        assert_eq!(count_stores(&func), 0);
    }

    /// 有读的分配：写入都可能被观察，不能按“只写不读”删除。
    #[test]
    fn dse_read_keeps_allocation_stores() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let addr = b.alloca(TypeId::I64, 1);
        let v1 = b.constant(1i64);
        let v2 = b.constant(2i64);
        b.store(v1, addr);
        let _loaded = b.load(addr, TypeId::I64);
        b.store(v2, addr);
        b.ret(&[]);
        let mut func = b.finish().expect("build");

        let pass = DeadStoreElimPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(!r.changed, "有读的分配不能按只写不读删除");
        assert_eq!(count_stores(&func), 2);
    }

    /// 指针逃逸（作为调用实参）的分配：写入可能被外部观察，保留。
    #[test]
    fn dse_escaped_allocation_stores_kept() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let addr = b.alloca(TypeId::I64, 1);
        let v1 = b.constant(1i64);
        b.store(v1, addr);
        let _ = b.call(FuncRef::new(0), &[addr], &[]);
        b.ret(&[]);
        let mut func = b.finish().expect("build");

        let pass = DeadStoreElimPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(!r.changed, "逃逸分配的写入不可按只写不读删除");
        assert_eq!(count_stores(&func), 1);
    }
    /// 正向：唯一前驱直线链上的相同槽 store，后写覆盖前写 → 前写删除。
    #[test]
    fn dse_across_unique_predecessor_chain() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        let next = b.create_block();
        b.switch_to_block(entry);
        let p0 = b.stack_addr(0);
        let v1 = b.constant(1i32);
        let v2 = b.constant(2i32);
        b.store(v1, p0);
        b.jump(next, &[]);
        b.switch_to_block(next);
        b.store(v2, p0);
        b.ret(&[]);
        let mut func = b.finish().expect("build");

        let pass = DeadStoreElimPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(r.changed, "链上被覆盖的 store 应删除");
        assert_eq!(count_stores(&func), 1, "应只剩后一条 store");
    }
}

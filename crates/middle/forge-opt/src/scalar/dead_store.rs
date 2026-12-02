//! 死 store 消除（DSE）——别名驱动的冗余内存写消除。
//!
//! 块内顺序扫描，只有后写完整覆盖前写字节范围且没有中间读取时才删除。
//! 所有内存效果由 forge-ir 统一分析；volatile、原子、Fence、调用均是屏障。
//! 不合并多次局部覆盖来证明一次宽写已死，也不跨基本块追踪候选。
//! 地址或长度未知时保留实际写入；候选失效只放弃优化机会，不删除对应指令。

use crate::{OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::*;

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

    result.instructions_removed = to_kill.len();
    result.changed = !to_kill.is_empty();
    for inst in to_kill {
        func.kill_inst(inst);
    }

    Ok(result)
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
}

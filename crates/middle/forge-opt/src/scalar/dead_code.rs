//! 死代码消除 pass。
//!
//! 两阶段：
//! 1. 死指令消除 — 移除无使用者且无副作用的指令
//! 2. 死块消除 — 从入口块做 DFS，将不可达块清空

use crate::{OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::entity::map::SecondaryMap;
use forge_ir::*;
use std::collections::HashSet;

/// 死代码消除 pass。
#[derive(Default)]
pub struct DeadCodeElimPass;

impl DeadCodeElimPass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for DeadCodeElimPass {
    fn name(&self) -> &'static str {
        "dead-code-elim"
    }

    fn description(&self) -> &'static str {
        "Dead code elimination: removes unused instructions and unreachable blocks"
    }

    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        eliminate_dead_code(func)
    }
}

/// 对单个函数执行死代码消除。
pub fn eliminate_dead_code(func: &mut Function) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();

    // 阶段 1: 死指令消除
    let inst_count = eliminate_dead_instructions(func);
    result.instructions_removed += inst_count;

    // 阶段 2: 死块消除
    let block_count = eliminate_dead_blocks(func);
    result.blocks_removed += block_count;

    result.changed = inst_count > 0 || block_count > 0;
    if result.changed {
        // 死块已删除：失效分析缓存（前驱/后继/支配树），
        // 避免后续 pass 复用 stale 的 CFG 分析。
        func.analysis_mut().invalidate();
    }
    Ok(result)
}

/// 阶段 1: 消除无使用者的纯指令。
///
/// 算法：
/// 1. 构建 use-count 映射
/// 2. 标记无使用者的纯指令为 Nop
/// 3. 由于 SSA 连锁效应，迭代直到不动点
fn eliminate_dead_instructions(func: &mut Function) -> usize {
    let mut total_removed = 0;

    loop {
        let mut removed_this_round = 0;

        // 构建 use-count（官方 use-lists + 终结符参数补充）
        let use_counts = build_use_counts(func);

        // Collect inst IDs since we can't borrow func.dfg mutably while iterating
        let mut inst_ids: Vec<Inst> = Vec::new();
        for block in func.dfg.block_data_iter() {
            for &inst_id in &block.inst_order {
                inst_ids.push(inst_id);
            }
        }

        // 无使用者的纯指令 → 延迟到循环后统一原子删除（kill_inst 同步 use-lists）
        let mut to_kill: Vec<Inst> = Vec::new();
        for inst_id in &inst_ids {
            let inst = &func.dfg.inst_data(*inst_id);
            // 跳过已经是 Nop 的指令
            if matches!(inst.opcode, Opcode::Nop) {
                continue;
            }

            // 有副作用的指令不可消除
            if has_side_effects(&inst.opcode) || inst.flags.contains(InstFlags::SIDE_EFFECT) {
                continue;
            }

            // P0-3/P0-5：volatile load 不可消除（可观察语义——读可能改变
            // 外部状态，如 MMIO）。
            if matches!(inst.opcode, Opcode::Load | Opcode::Fload)
                && inst
                    .mem_flags
                    .contains(forge_ir::ir::mem_flags::MemFlags::VOLATILE)
            {
                continue;
            }

            // 检查是否有使用者：**多结果指令要全部结果都无人使用**才可删。
            // 只看第一个结果会删掉“溢出标志仍被使用”的算术（如
            // `uadd_overflow` 的 `(值, 标志)`）——2026-12-14 在 memchr 的
            // `find_prefilter` 上实测成 `UndefinedValue`。
            if inst.results.is_empty() {
                continue;
            }
            if inst
                .results
                .iter()
                .all(|&result| use_counts.get(result).copied().unwrap_or(0) == 0)
            {
                to_kill.push(*inst_id);
                removed_this_round += 1;
            }
        }
        for inst in to_kill {
            func.kill_inst(inst);
        }

        total_removed += removed_this_round;
        if removed_this_round == 0 {
            break;
        }
    }

    total_removed
}

/// 构建 Value → use-count 映射。
///
/// **扫描式**（不复用 `UseLists`）：按块遍历每条活跃指令的操作数计数，再补终结符
/// （终结符也是指令，但这里按 `term_used_values` 再补一遍以防表示差异）。
///
/// 为什么不信 use-lists：任何一处"直接改 operands 却没刷新 use-list"的 pass 都会让计数
/// **偏低**，于是 DCE 把**仍被使用的定义**当死代码删掉——IR 里留下引用已删指令的操作数，
/// 后端读到垃圾。v27 M6 实测：`while { acc += sq(i + seed()) }` 在优化档出现
/// `store i64 %v1, ptr %v0`（`%v1` 已被删）⇒ 错值 / AV 崩溃。
/// 计数的正确性远比常数因子重要，这里选扫描。
fn build_use_counts(func: &Function) -> SecondaryMap<Value, usize> {
    let mut counts: SecondaryMap<Value, usize> = SecondaryMap::new();

    for bi in 0..func.dfg.block_count() {
        let block = Block::new(bi as u32);
        for &inst_id in &func.dfg.block(block).inst_order {
            let inst = &func.dfg.inst_data(inst_id);
            if matches!(inst.opcode, Opcode::Nop) {
                continue;
            }
            for &op in &inst.operands {
                *counts.get_mut_or_default(op) += 1;
            }
        }
    }

    // 终结符使用的值也计入（终结符是指令：`term_used_values` 即其操作数）
    for (block, _) in func.dfg.blocks() {
        for v in func.dfg.term_used_values(block) {
            *counts.get_mut_or_default(v) += 1;
        }
    }

    counts
}

/// 判断指令是否有副作用（不可消除）。
///
/// P0-5 修复：覆盖全部 may-write/may-fault 指令——Store/Call/CallIndirect 以及
/// 原子读改写类（opcode 表 has_side_effect）。普通 Load/Fload 在 LLVM/Rust
/// 语义下可删除（非法指针解引用是 UB，非可观察副作用）；volatile load 的保留
/// 由调用方按 MemFlags 单独守卫。
fn has_side_effects(opcode: &Opcode) -> bool {
    opcode.has_side_effect()
}

/// 阶段 2: 消除不可达基本块。
///
/// 从入口块做 DFS 标记所有可达块。
/// 不可达块的指令被清空，terminator 设为 Unreachable。
pub(crate) fn eliminate_dead_blocks(func: &mut Function) -> usize {
    if func.dfg.block_count() == 0 {
        return 0;
    }

    // DFS 标记可达块 (use entry_block if set, otherwise Block(0))
    let entry = func.entry();
    let mut reachable = HashSet::new();
    let mut stack = vec![entry];

    while let Some(block_id) = stack.pop() {
        if !reachable.insert(block_id) {
            continue;
        }

        // CFG 是后继的唯一来源；逐个枚举终结符会漏掉汇编等新增出口。
        stack.extend(func.dfg.block_successors(block_id));
    }

    let mut removed = 0;

    // 清空不可达块
    for i in 0..func.dfg.block_count() {
        let block_id = Block::new(i as u32);
        let stale = !reachable.contains(&block_id)
            && (!func.dfg.block(Block::new(i as u32)).inst_order.is_empty()
                || func.dfg.term_kind(block_id) != Some(TermKind::Unreachable));
        if stale {
            removed += 1;
            // 只清 inst_order 会留下仍在 DFG/use-list 内的活指令和悬空定义。
            let insts = func.dfg.block(block_id).inst_order.clone();
            for inst in insts {
                func.kill_inst(inst);
            }
            func.unreachable(block_id);
            // 不可达块已无任何入边：块参数永远拿不到实参，保留会让验证器误判
            // 为多入口参数块（MultipleEntryBlocks），也可能残留值定义。
            while !func.dfg.block(block_id).param_values.is_empty() {
                func.remove_block_param(block_id, 0);
            }
        }
    }

    removed
}

// ============================================================
// 测试
// ============================================================

// ============================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OptimizationPass;

    #[test]
    fn eliminate_unused_pure_instruction() {
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let _c = b.constant(42i32); // unused -> dead
        let ret_val = b.constant(0i32); // used by return -> live
        b.ret(&[ret_val]);

        let mut func = b.finish().expect("build");
        let pass = DeadCodeElimPass::new();
        let r = pass.run_on_function(&mut func).unwrap();

        assert!(r.changed);
        assert!(r.instructions_removed >= 1);
        // c 应被原子删除（kill_inst 从 inst_order 移除墓碑）：值类型 VOID
        let ValueDef::Inst(c_inst, _) = func.dfg.value_def(_c).unwrap() else {
            panic!("c 应是指令定义")
        };
        assert!(
            func.dfg.inst_data(*c_inst).is_tombstone(),
            "c 指令应已墓碑化为 Nop"
        );
        assert_eq!(func.dfg.value_type(_c), Some(TypeId::VOID), "c 值应为 VOID");
        // ret_val 仍活跃
        assert_eq!(func.dfg.value_type(ret_val), Some(TypeId::I32));
    }

    #[test]
    fn preserve_side_effect_instructions() {
        let sig = FunctionSignature::new(&[(TypeId::PTR, "p")], &[]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::PTR, "p")]);
        b.switch_to_block(entry);
        let p = params[0];
        let val = b.constant(99i32);
        b.store(val, p); // Store has side effects, cannot eliminate
        b.ret(&[]);

        let mut func = b.finish().expect("build");
        let pass = DeadCodeElimPass::new();
        let _r = pass.run_on_function(&mut func).unwrap();

        // Store should be preserved (has side effects)
        let store_id = func.dfg.block(Block::new(0)).inst_order[1];
        let store_inst = &func.dfg.inst_data(store_id);
        assert!(matches!(store_inst.opcode, Opcode::Store));
    }

    #[test]
    fn eliminate_unreachable_block() {
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        let dead_block = b.create_block();
        let merge = b.create_block();

        b.switch_to_block(entry);
        let one = b.constant(1i32);
        b.jump(merge, &[one]);

        // dead_block is unreachable (entry jumps directly to merge)
        b.switch_to_block(dead_block);
        let two = b.constant(2i32);
        b.jump(merge, &[two]);

        b.switch_to_block(merge);
        b.ret(&[]);

        let mut func = b.finish().expect("build");
        let pass = DeadCodeElimPass::new();
        let r = pass.run_on_function(&mut func).unwrap();

        assert!(r.blocks_removed >= 1);
        let dead = &func.dfg.block(Block::new(1));
        assert!(
            dead.inst_order.is_empty() || func.dfg.term_is_unreachable(Block::new(1)),
            "被清理的块应是 unreachable"
        );
    }

    #[test]
    fn unused_non_volatile_load_is_dead_but_volatile_load_is_kept() {
        use forge_ir::ir::mem_flags::MemFlags;
        let sig = FunctionSignature::new(&[(TypeId::PTR, "p")], &[]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::PTR, "p")]);
        b.switch_to_block(entry);
        let p = params[0];
        let _plain = b.load(p, TypeId::I64);
        let _volatile = b.load_with_flags(p, TypeId::I64, MemFlags::VOLATILE);
        b.ret(&[]);
        let mut func = b.finish().expect("build");
        let pass = DeadCodeElimPass::new();
        pass.run_on_function(&mut func).unwrap();
        let loads: Vec<_> = func
            .dfg
            .insts()
            .filter(|(_, i)| matches!(i.opcode, Opcode::Load))
            .collect();
        assert_eq!(loads.len(), 1, "普通未用 load 可删，volatile load 必须保留");
        assert!(loads[0].1.mem_flags.contains(MemFlags::VOLATILE));
    }

    /// P0-5 负向：原子指令（AtomicRmw）结果未用也**不可**删除——
    /// 旧 has_side_effects 仅 Store/Call/CallIndirect，原子副作用丢失。
    #[test]
    fn p0_atomic_not_dead() {
        let sig = FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::PTR, "p")]);
        b.switch_to_block(entry);
        let p = params[0];
        let one = b.constant(1i32);
        // AtomicRmw 结果未用（旧值丢弃）——但原子写副作用必须保留
        let _rmw = b.atomic_rmw(
            forge_ir::AtomicRmwOp::Add,
            p,
            one,
            forge_ir::Ordering::SequentiallyConsistent,
        );
        b.ret(&[]);

        let mut func = b.finish().expect("build");
        let pass = DeadCodeElimPass::new();
        let r = pass.run_on_function(&mut func).unwrap();

        // 原子指令必须保留（有副作用）——DCE 不应移除任何东西
        assert_eq!(
            r.instructions_removed, 0,
            "原子指令结果未用也不可删除（P0-5 回归：原子副作用丢失）"
        );
        let atomic_present = func
            .dfg
            .insts()
            .any(|(_, i)| matches!(i.opcode, Opcode::AtomicRmw));
        assert!(atomic_present, "原子指令应保留");
    }
}

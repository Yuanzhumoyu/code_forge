//! 跳转线程 (Jump Threading) pass。
//!
//! 检测并优化冗余跳转链和空块：
//!
//! 1. **跳转链折叠**: `A: jmp B` → `B: jmp C` 变为 `A: jmp C`
//! 2. **空块消除**: 无指令、无参数、只有无条件跳转的块，
//!    将其所有前驱直接重定向到跳转目标。
//!
//! # 算法
//!
//! 逐块消除，每次使用当前 CFG 的前驱快照，将入边及其参数一起转接。
//! 清除一个空块会改变下一个空块的前驱，因此不能复用整轮开始时的快照。
//! 自环保留：它表示无限循环，不能替换成 unreachable，也不能反复折叠自己。

use crate::{OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::*;

/// 跳转线程 pass。
#[derive(Default)]
pub struct JumpThreadPass;

impl JumpThreadPass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for JumpThreadPass {
    fn name(&self) -> &'static str {
        "jump-thread"
    }

    fn description(&self) -> &'static str {
        "Folds chains of unconditional jumps and eliminates empty blocks"
    }

    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        thread_jumps(func)
    }
}

/// 对函数执行跳转线程优化。
pub fn thread_jumps(func: &mut Function) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();
    let block_count = func.dfg.block_count();
    if block_count == 0 {
        return Ok(result);
    }
    let entry = func.entry();
    for bi in 0..block_count {
        let block_id = Block::new(bi as u32);
        let block = func.dfg.block(block_id);
        if block_id == entry || !block.inst_order.is_empty() || !block.params.is_empty() {
            continue;
        }
        let Some((target, args)) = func.dfg.term_jump(block_id) else {
            continue;
        };
        if target == block_id {
            continue;
        }
        let args = args.to_vec();
        // Function 的写入口会使 CFG 缓存失效；此处必须重新取得快照。
        // A→B→C→D 中删除 B 后，C 的前驱已是 A，旧快照会漏改 A 并把 C 清死。
        let preds = func
            .predecessors()
            .get(block_id)
            .cloned()
            .unwrap_or_default();
        for pred in preds {
            let both_sides = matches!(
                func.dfg.term_branch(pred),
                Some((_, t, _, e, _)) if t == block_id && e == block_id
            );
            if both_sides {
                func.jump(pred, target, &args);
            } else {
                // 先按旧目标更新参数，再改目标：同一前驱可能另有一条直达 target 的
                // 边，先 retarget 会把两条边混为一组，覆盖那条边原有的块实参。
                func.replace_terminator_args(pred, block_id, &args);
                func.retarget_terminator(pred, block_id, target);
            }
        }
        func.unreachable(block_id);
        result.blocks_removed += 1;
    }
    result.changed = result.blocks_removed > 0;
    Ok(result)
}

// ============================================================
// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;
    use FunctionBuilder;

    #[test]
    fn long_chain_uses_current_predecessors() {
        let mut b = FunctionBuilder::new(
            "long_chain",
            TypeContext::new(),
            FunctionSignature::new(&[], &[]),
        );
        let blocks: Vec<_> = (0..8).map(|_| b.create_block()).collect();
        for edge in blocks.windows(2) {
            b.switch_to_block(edge[0]);
            b.jump(edge[1], &[]);
        }
        b.switch_to_block(blocks[7]);
        b.ret(&[]);
        let mut func = b.finish().unwrap();
        // 预热分析缓存，再验证整条执行路径，而不是只检查被删块的墓碑。
        let _ = func.predecessors();
        let result = thread_jumps(&mut func).unwrap();
        assert_eq!(result.blocks_removed, 6);
        let (target, _) = func.dfg.term_jump(blocks[0]).unwrap();
        assert_eq!(target, blocks[7]);
        assert!(func.dfg.term_return_values(target).is_some());
        assert!(!thread_jumps(&mut func).unwrap().changed);
    }

    #[test]
    fn converging_edges_keep_distinct_arguments() {
        let mut b = FunctionBuilder::new(
            "edge_args",
            TypeContext::new(),
            FunctionSignature::new(&[(TypeId::BOOL, "cond")], &[TypeId::I64]),
        );
        let (entry, params) = b.create_entry_block();
        let bridge = b.create_block();
        let (exit, values) = b.create_block_with_tys(&[TypeId::I64]);
        b.ret(&[values[0]]);
        b.switch_to_block(entry);
        let direct = b.constant(11i64);
        let indirect = b.constant(22i64);
        b.branch(params[0], exit, &[direct], bridge, &[]);
        b.switch_to_block(bridge);
        b.jump(exit, &[indirect]);
        let mut func = b.finish().unwrap();
        thread_jumps(&mut func).unwrap();
        let (_, t, ta, e, ea) = func.dfg.term_branch(entry).unwrap();
        assert_eq!((t, e), (exit, exit));
        assert_eq!(ta, &[direct]);
        assert_eq!(ea, &[indirect]);
        assert!(func.dfg.term_is_unreachable(bridge));
    }

    #[test]
    fn empty_cycles_remain_nonterminating() {
        for size in [1, 2, 4] {
            let mut b = FunctionBuilder::new(
                "cycle",
                TypeContext::new(),
                FunctionSignature::new(&[], &[]),
            );
            let entry = b.create_block();
            let cycle: Vec<_> = (0..size).map(|_| b.create_block()).collect();
            b.switch_to_block(entry);
            b.jump(cycle[0], &[]);
            for i in 0..size {
                b.switch_to_block(cycle[i]);
                b.jump(cycle[(i + 1) % size], &[]);
            }
            let mut func = b.finish().unwrap();
            thread_jumps(&mut func).unwrap();
            let (loop_block, _) = func.dfg.term_jump(entry).unwrap();
            assert_eq!(func.dfg.term_jump(loop_block).unwrap().0, loop_block);
            assert!(!thread_jumps(&mut func).unwrap().changed);
        }
    }

    #[test]
    fn jump_thread_chain() {
        // B0: jmp B1 → B1: jmp B2 (empty) → B2: return
        // After: B0: jmp B2, B1: unreachable
        let sig = FunctionSignature::new(&[], &[]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let b0 = b.create_block();
        let b1 = b.create_block();
        let b2 = b.create_block();

        b.switch_to_block(b0);
        b.jump(b1, &[]);

        b.switch_to_block(b1);
        b.jump(b2, &[]);

        b.switch_to_block(b2);
        b.ret(&[]);

        let mut func = b.finish().expect("build");
        let pass = JumpThreadPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(r.changed);
        // B0 should now jump directly to B2
        assert!(
            func.dfg
                .term_jump(Block::new(0))
                .is_some_and(|(target, _)| target == b2)
        );
        // B1 should be unreachable
        assert!(func.dfg.term_is_unreachable(Block::new(1)));
    }

    #[test]
    fn empty_block_elimination() {
        // B0: cond → br B1, B2 → B1/B2 empty jump to B3 → B3: ret
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let b0 = b.create_block();
        let b1 = b.create_block();
        let b2 = b.create_block();
        let b3 = b.create_block();

        b.switch_to_block(b0);
        let v1 = b.constant(1i32);
        let v0 = b.constant(0i32);
        let cond = b.icmp(IntCC::Ne, v1, v0);
        b.branch(cond, b1, &[], b2, &[]);

        b.switch_to_block(b1);
        b.jump(b3, &[]);

        b.switch_to_block(b2);
        b.jump(b3, &[]);

        b.switch_to_block(b3);
        b.ret(&[]);

        let mut func = b.finish().expect("build");
        let pass = JumpThreadPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(r.changed);
        // B1 and B2 should be unreachable
        assert!(func.dfg.term_is_unreachable(Block::new(1)));
        assert!(func.dfg.term_is_unreachable(Block::new(2)));
    }

    #[test]
    fn no_change_for_non_empty_block() {
        // B0: iconst; jmp B1 (with args)
        // B1: ret
        // Should NOT change because B1 has args
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let b0 = b.create_block();
        let b1 = b.create_block();

        b.switch_to_block(b0);
        let v = b.constant(42i32);
        b.jump(b1, &[v]);

        b.switch_to_block(b1);
        b.ret(&[]);

        let mut func = b.finish().expect("build");
        let pass = JumpThreadPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(!r.changed);
    }
}

//! 块参数合并 (Block Parameter Coalescing) pass。
//!
//! v2 IR 用 Block Parameters 替代传统的 Phi 指令。Block param coalescing
//! 检测从所有前驱块接收相同值的 block param，并将其替换为该值 —
//! 消除冗余参数，简化控制流。
//!
//! # 算法
//!
//! 1. 对于每个带参数的块:
//! 2. 对于每个 block param，收集所有前驱 Jump/Branch 中对应位置的参数值
//! 3. 若所有传入值相同（单一 SSA value 或常量），则该 block param 是冗余的
//! 4. 用该值替换 param 的所有使用，从 block 移除该参数，从所有前驱 terminator 移除对应参数
//!
//! # 与 phi_elim 的区别
//!
//! v1 的 `phi_elim` 将 Phi 指令转换为 Copy。v2 中没有 Phi，这个 pass
//! 处理 Block Parameters 的自然冗余。

use crate::{OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::*;

#[derive(Default)]
pub struct BlockParamCoalescePass;

impl BlockParamCoalescePass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for BlockParamCoalescePass {
    fn name(&self) -> &'static str {
        "block-param-coalesce"
    }
    fn description(&self) -> &'static str {
        "Eliminates redundant block parameters that receive the same value from all predecessors"
    }
    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        coalesce_block_params(func)
    }
}

/// 对函数中的所有块执行块参数合并。
pub fn coalesce_block_params(func: &mut Function) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();
    let preds = func.predecessors().clone();
    let domtree = func.dominator_tree();

    let block_count = func.dfg.block_count();
    for bi in 0..block_count {
        let block = Block::new(bi as u32);
        if block == func.entry() {
            continue;
        }
        let param_count = func.dfg.block(Block::new(bi as u32)).params.len();
        if param_count == 0 {
            continue;
        }

        let pred_list = match preds.get(block) {
            Some(p) if !p.is_empty() => p,
            _ => continue, // entry block — params are function args, don't coalesce
        };

        // For each param: (a) all predecessors pass the same value, or
        // (b) trivial phi——所有入边都是该参数自身或同一个支配本块的值 V
        // （循环不变量在 mem2reg 建出的回边上常见），可替换为 V。
        let mut params_to_coalesce: Vec<(usize, Value)> = Vec::new();

        for param_idx in 0..param_count {
            let param_val = func.dfg.block(block).param_values[param_idx];
            let mut common_value: Option<Value> = None;
            let mut all_same = true;
            let mut phi_common: Option<Value> = None;
            let mut all_trivial = true;

            for &pred_block in pred_list {
                // 一个前驱可有多条到本块的边，只有每条边都传相同值才能合并。
                let arg = func.dfg.common_edge_arg(pred_block, block, param_idx);
                let Some(arg) = arg else {
                    all_same = false;
                    all_trivial = false;
                    break;
                };
                match common_value {
                    None => common_value = Some(arg),
                    Some(cv) if cv == arg => {}
                    Some(_) => all_same = false,
                }
                if arg != param_val {
                    match phi_common {
                        None => phi_common = Some(arg),
                        Some(pv) if pv == arg => {}
                        Some(_) => all_trivial = false,
                    }
                }
            }

            let candidate = if all_same
                && let Some(v) = common_value
                && v != param_val
            {
                Some(v)
            } else if all_trivial
                && let Some(v) = phi_common
                && v != param_val
                && func.dfg.value_type(v) == func.dfg.value_type(param_val)
                && match func.dfg.value_def(v) {
                    Some(ValueDef::Inst(id, _)) => func
                        .dfg
                        .inst_data_opt(*id)
                        .is_some_and(|i| i.block != block && domtree.dominates(i.block, block)),
                    Some(ValueDef::Param(b, _)) => *b == block || domtree.dominates(*b, block),
                    Some(ValueDef::AggConst(_) | ValueDef::UndefNamed(_)) => true,
                    None => false,
                }
            {
                Some(v)
            } else {
                None
            };
            if let Some(v) = candidate {
                params_to_coalesce.push((param_idx, v));
            }
        }

        if params_to_coalesce.is_empty() {
            continue;
        }

        // 解析替换链（V 也可能是本块另一个被合并的参数），跳成环则放弃该条。
        let block_params = func.dfg.block(block).param_values.clone();
        let mut resolved: Vec<(usize, Value)> = Vec::new();
        for &(idx, start) in &params_to_coalesce {
            let mut target = start;
            let mut visited: Vec<Value> = vec![block_params[idx]];
            let mut cyclic = false;
            while let Some(&(_, next)) = params_to_coalesce
                .iter()
                .find(|(pidx, _)| block_params[*pidx] == target && *pidx != idx)
                .filter(|_| block_params.contains(&target))
            {
                if visited.contains(&next) || next == target {
                    cyclic = true;
                    break;
                }
                visited.push(target);
                target = next;
            }
            if !cyclic && target != block_params[idx] {
                resolved.push((idx, target));
            }
        }

        if resolved.is_empty() {
            continue;
        }

        result.changed = true;

        // Process in reverse order so indices stay valid
        for &(param_idx, replacement) in resolved.iter().rev() {
            let param_val = func.dfg.block(Block::new(bi as u32)).param_values[param_idx];

            // RAUW（DFG + use-lists 双更新）
            func.replace_all_uses(param_val, replacement);

            // 原子删除参数（含所有前驱终结符对应 args 清理）
            func.remove_block_param(block, param_idx);

            result.values_replaced += 1;
        }
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_target_edges_require_identical_values_and_keep_other_parameters() {
        for switch in [false, true] {
            for identical in [false, true] {
                let mut b = FunctionBuilder::new(
                    "coalesce_edges",
                    TypeContext::new(),
                    FunctionSignature::new(
                        &[
                            (TypeId::I32, "left"),
                            (TypeId::I32, "right"),
                            (TypeId::BOOL, "cond"),
                        ],
                        &[TypeId::I32],
                    ),
                );
                let (entry, p) = b.create_entry_block();
                let (merge, m) = b.create_block_with_tys(&[TypeId::I32, TypeId::I32]);
                b.switch_to_block(entry);
                let second = if identical { p[0] } else { p[1] };
                b.branch(p[2], merge, &[p[0], p[0]], merge, &[second, p[1]]);
                b.switch_to_block(merge);
                let sum = b.iadd(m[0], m[1]);
                b.ret(&[sum]);
                let mut f = b.finish().unwrap();
                if switch {
                    f.switch(
                        entry,
                        p[0],
                        merge,
                        [p[0], p[0]],
                        &[(1, merge, &[second, p[1]])],
                    );
                }
                let result = coalesce_block_params(&mut f).unwrap();
                assert_eq!(result.values_replaced, usize::from(identical));
                assert_eq!(
                    f.dfg.block_param_values(merge).len(),
                    if identical { 1 } else { 2 }
                );
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                let edges = f.dfg.edge_args_to(entry, merge);
                assert_eq!(edges.len(), 2);
                if identical {
                    assert_eq!(edges, vec![&[p[0]][..], &[p[1]][..]]);
                }
            }
        }
    }

    #[test]
    fn coalesce_no_crash_no_params() {
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let v = b.constant(42i32);
        b.ret(&[v]);
        let mut func = b.finish().expect("build");

        let pass = BlockParamCoalescePass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(!r.changed);
    }

    #[test]
    fn coalesce_entry_block_params_untouched() {
        // Entry block params are function args, should not be coalesced
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("id", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "x")]);
        b.switch_to_block(entry);
        b.ret(&[params[0]]);
        let mut func = b.finish().expect("build");

        let pass = BlockParamCoalescePass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(!r.changed); // Entry block params should not be coalesced
    }

    #[test]
    fn coalesce_redundant_block_param() {
        // Create a diamond CFG where merge block's param always gets the same value
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("redundant", TypeContext::new(), sig);
        let entry = b.create_block();
        let then_block = b.create_block();
        let else_block = b.create_block();
        let merge_block = b.create_block_with_tys(&[TypeId::I32]);

        b.switch_to_block(entry);
        let c42 = b.constant(42i32);
        let c0 = b.constant(0i32);
        let cond = b.icmp(IntCC::Ne, c42, c0);
        b.branch(cond, then_block, &[], else_block, &[]);

        b.switch_to_block(then_block);
        b.jump(merge_block.0, &[c42]);

        b.switch_to_block(else_block);
        b.jump(merge_block.0, &[c42]); // Both branches pass c42!

        b.switch_to_block(merge_block.0);
        let _merge_val = merge_block.1[0];
        b.ret(&[c42]);

        let mut func = b.finish().expect("build");
        let param_count_before = func.dfg.block(Block::new(3)).params.len();
        assert_eq!(param_count_before, 1);

        let pass = BlockParamCoalescePass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(r.changed, "Should coalesce redundant block param");
        assert_eq!(
            func.dfg.block(Block::new(3)).params.len(),
            0,
            "Param should be removed"
        );
    }

    #[test]
    fn coalesce_no_change_for_different_values() {
        // Diamond where branches pass DIFFERENT values — should NOT coalesce
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("different", TypeContext::new(), sig);
        let entry = b.create_block();
        let then_block = b.create_block();
        let else_block = b.create_block();
        let merge_block = b.create_block_with_tys(&[TypeId::I32]);

        b.switch_to_block(entry);
        let c42 = b.constant(42i32);
        let c99 = b.constant(99i32);
        let cond = b.icmp(IntCC::Ne, c42, c99);
        b.branch(cond, then_block, &[], else_block, &[]);

        b.switch_to_block(then_block);
        b.jump(merge_block.0, &[c42]);

        b.switch_to_block(else_block);
        b.jump(merge_block.0, &[c99]); // DIFFERENT value!

        b.switch_to_block(merge_block.0);
        let merge_val = merge_block.1[0];
        b.ret(&[merge_val]);

        let mut func = b.finish().expect("build");
        let param_count_before = func.dfg.block(Block::new(3)).params.len();
        assert_eq!(param_count_before, 1);

        let pass = BlockParamCoalescePass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(!r.changed, "Should NOT coalesce when values differ");
        assert_eq!(
            func.dfg.block(Block::new(3)).params.len(),
            1,
            "Param should remain"
        );
    }

    #[test]
    fn loop_invariant_self_phi_coalesces_to_entry_value() {
        let sig = FunctionSignature::new(&[(TypeId::I32, "n")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("loop_phi", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "n")]);
        let (header, header_params) = b.create_block_with_tys(&[TypeId::I32, TypeId::I32]);
        let header_param = header_params[0];
        let exit = b.create_block();
        b.switch_to_block(entry);
        b.jump(header, &[params[0], params[0]]);
        b.switch_to_block(header);
        let zero = b.constant(0i32);
        let cond = b.icmp(IntCC::Slt, zero, header_param);
        b.branch(cond, header, &[header_param, header_param], exit, &[]);
        b.switch_to_block(exit);
        b.ret(&[params[0]]);
        let mut func = b.finish().unwrap();
        let r = coalesce_block_params(&mut func).unwrap();
        assert!(r.changed);
        assert_eq!(func.dfg.block_param_values(header).len(), 1);
        Verifier::with_ctx(func.types.clone())
            .verify(&func)
            .unwrap();
    }
}

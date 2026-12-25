//! 静态分支概率预测 + Ext-TSP 启发式基本块布局（Phase 4，对标 LLVM/BOLT Ext-TSP）。
//!
//! 1. **静态分支权重（Ball-Larus / Wu-Larus 启发式）**：
//!    - 循环回边（目标支配源块）权重 90；
//!    - 指向 `Trap` / `Unreachable` 冷块的边权重 1；
//!    - 留在循环体内的边权重 85，离开循环的边权重 15；
//!    - 无条件跳转权重 100，常规条件分支两路均分 50/50；
//!    - 乘以循环嵌套缩放 `10^min(depth, 4)` 突出内层热路径。
//! 2. **Ext-TSP 贪心链合并（Chain Merging）**：
//!    按边权降序将链尾 `u` 与另一条链的链头 `v` 合并（保持入口块恒在 index 0），
//!    最大化热路径直落（fallthrough）与 I-Cache 局部性，冷 `Trap`/`Unreachable` 块自然沉底。
//!
//! 只改 `layout.block_order`（SSA/CFG 不变），不改变分支语义。

use crate::{OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::entity::map::SecondaryMap;
use forge_ir::*;

#[derive(Default)]
pub struct LoopExitLayoutPass;

impl LoopExitLayoutPass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for LoopExitLayoutPass {
    fn name(&self) -> &'static str {
        "loop-exit-layout"
    }

    fn description(&self) -> &'static str {
        "Branch-probability driven Ext-TSP greedy chain-merging block layout"
    }

    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        loop_exit_layout(func)
    }
}

/// 判断一个基本块是否为冷终止块（以 `Unreachable` 终结或块内包含 `Trap`）。
fn is_cold_block(func: &Function, b: Block) -> bool {
    if matches!(func.dfg.term_kind(b), Some(TermKind::Unreachable)) {
        return true;
    }
    func.dfg.block_opt(b).is_some_and(|bd| {
        bd.inst_order
            .iter()
            .any(|&ii| func.dfg.inst_data(ii).opcode == Opcode::Trap)
    })
}

/// 计算函数内全部 CFG 边的静态执行权重 `(from, to, weight)`。
pub fn estimate_edge_weights(func: &Function) -> Vec<(Block, Block, u64)> {
    let dom = func.dominator_tree();
    let loops = func.loop_forest();
    let mut edges = Vec::new();

    for &u in &func.layout.block_order {
        let succs = func.dfg.block_successors(u);
        if succs.is_empty() {
            continue;
        }
        let depth = loops.get_loop_depth(u).min(4);
        let scale = 10u64.pow(depth);

        if succs.len() == 1 {
            let v = succs[0];
            let prob = if is_cold_block(func, v) { 1 } else { 100 };
            edges.push((u, v, scale.saturating_mul(prob)));
            continue;
        }

        let mut raw_weights: Vec<(Block, u64)> = Vec::with_capacity(succs.len());
        for v in succs {
            let w = if is_cold_block(func, v) {
                1
            } else if dom.dominates(v, u) {
                90
            } else if loops.get_loop_depth(v) >= loops.get_loop_depth(u)
                && loops.get_loop_depth(u) > 0
            {
                85
            } else if loops.get_loop_depth(u) > 0
                && loops.get_loop_depth(v) < loops.get_loop_depth(u)
            {
                15
            } else {
                50
            };
            raw_weights.push((v, w));
        }
        for (v, prob) in raw_weights {
            edges.push((u, v, scale.saturating_mul(prob)));
        }
    }
    edges
}

pub fn loop_exit_layout(func: &mut Function) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();
    let n = func.layout.block_order.len();
    if n <= 2 {
        return Ok(result);
    }
    let Some(entry) = func.entry_block else {
        return Ok(result);
    };

    let orig_order = func.layout.block_order.clone();
    let mut edges = estimate_edge_weights(func);
    let mut orig_pos: SecondaryMap<Block, usize> = SecondaryMap::new();
    for (idx, &b) in orig_order.iter().enumerate() {
        orig_pos.insert(b, idx);
    }
    edges.sort_by(|&(u1, v1, w1), &(u2, v2, w2)| {
        w2.cmp(&w1)
            .then_with(|| orig_pos.get(u1).cmp(&orig_pos.get(u2)))
            .then_with(|| orig_pos.get(v1).cmp(&orig_pos.get(v2)))
    });

    let mut chains: Vec<Vec<Block>> = orig_order.iter().map(|&b| vec![b]).collect();
    let mut block_chain: SecondaryMap<Block, usize> = SecondaryMap::new();
    for (cid, &b) in orig_order.iter().enumerate() {
        block_chain.insert(b, cid);
    }

    for (u, v, _w) in edges {
        if u == v || v == entry {
            continue;
        }
        let (Some(&cu), Some(&cv)) = (block_chain.get(u), block_chain.get(v)) else {
            continue;
        };
        if cu == cv {
            continue;
        }
        if chains[cu].last() == Some(&u) && chains[cv].first() == Some(&v) {
            let moved = std::mem::take(&mut chains[cv]);
            for &b in &moved {
                block_chain.insert(b, cu);
            }
            chains[cu].extend(moved);
        }
    }

    let entry_cid = block_chain.get(entry).copied().unwrap_or(0);
    let mut new_order = Vec::with_capacity(n);
    new_order.extend_from_slice(&chains[entry_cid]);
    let mut cold_chains = Vec::new();
    for (cid, ch) in chains.iter().enumerate() {
        if cid == entry_cid || ch.is_empty() {
            continue;
        }
        if ch.iter().all(|&b| is_cold_block(func, b)) {
            cold_chains.push(cid);
        } else {
            new_order.extend_from_slice(ch);
        }
    }
    for cid in cold_chains {
        new_order.extend_from_slice(&chains[cid]);
    }

    if new_order.len() == n && new_order != orig_order {
        func.layout.block_order = new_order;
        result.changed = true;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ext_tsp_sinks_cold_trap_block_and_keeps_hot_fallthrough() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut fb = FunctionBuilder::new("ext_tsp_cold", TypeContext::new(), sig);
        let (entry, params) = fb.create_entry_block();
        let cold = fb.create_block();
        let hot = fb.create_block();

        fb.switch_to_block(entry);
        let zero = fb.const_int(0, TypeId::I64);
        let cond = fb.icmp(IntCC::Eq, params[0], zero);
        fb.branch(cond, cold, &[], hot, &[]);

        fb.switch_to_block(cold);
        fb.trap();
        fb.unreachable();

        fb.switch_to_block(hot);
        let one = fb.const_int(1, TypeId::I64);
        let res = fb.iadd(params[0], one);
        fb.ret(&[res]);

        let mut func = fb.finish().unwrap();
        let pass_res = LoopExitLayoutPass::new()
            .run_on_function(&mut func)
            .unwrap();
        assert!(pass_res.changed);
        assert_eq!(func.layout.block_order[0], entry);
        assert_eq!(func.layout.block_order[1], hot, "热分支应紧随入口块直落");
        assert_eq!(func.layout.block_order[2], cold, "冷 Trap 块应沉底");
    }
}

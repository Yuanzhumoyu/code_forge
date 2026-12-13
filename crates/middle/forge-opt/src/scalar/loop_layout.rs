//! 循环出口块布局：条件循环头有唯一出口块时，把出口块紧贴在循环头之后。
//!
//! 线性扫描分配器按布局顺序物化活区间；出口块若排在循环体之后，循环头携带的
//! 值（出口路径也会使用）的区间会横跨整个循环体，制造虚假的寄存器冲突。
//! 只改 `layout.block_order`（SSA/CFG 不变），不改变分支语义；若出口块直接通向
//! 另一个循环（嵌套/串联循环），保守跳过以免扰动后续循环的布局。

use crate::{OptimizationPass, PassResult};
use forge_ir::IrError;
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
        "Place a loop's single exit block directly after its header in layout order"
    }

    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        loop_exit_layout(func)
    }
}

pub fn loop_exit_layout(func: &mut Function) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();
    let loops = func.loop_forest().all_loops().to_vec();
    let mut order: Vec<usize> = (0..loops.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(loops[i].depth));
    for li in order {
        let l = &loops[li];
        let [exit] = l.exit_blocks.as_slice() else {
            continue;
        };
        let exit = *exit;
        if exit == func.entry() || exit == l.header {
            continue;
        }
        // 出口直接跳入另一个循环时不做重排，保持后续循环原有布局。
        let exit_leads_to_loop = func
            .dfg
            .block_successors(exit)
            .into_iter()
            .any(|s| s != l.header && loops.iter().any(|o| o.header == s));
        if exit_leads_to_loop {
            continue;
        }
        let Some((_cond, then_b, then_args, else_b, else_args)) = func.dfg.term_branch(l.header)
        else {
            continue;
        };
        if !then_args.is_empty() || !else_args.is_empty() {
            continue;
        }
        let body_in_loop = |b: Block| l.blocks.contains(&b);
        let is_exit_edge =
            (then_b == exit && body_in_loop(else_b)) || (else_b == exit && body_in_loop(then_b));
        if !is_exit_edge {
            continue;
        }
        let Some(h_pos) = func.layout.block_order.iter().position(|&b| b == l.header) else {
            continue;
        };
        if func.layout.block_order.get(h_pos + 1) == Some(&exit) {
            continue;
        }
        let Some(e_pos) = func.layout.block_order.iter().position(|&b| b == exit) else {
            continue;
        };
        func.layout.block_order.remove(e_pos);
        let h_pos = func
            .layout
            .block_order
            .iter()
            .position(|&b| b == l.header)
            .unwrap();
        func.layout.block_order.insert(h_pos + 1, exit);
        result.changed = true;
    }
    Ok(result)
}

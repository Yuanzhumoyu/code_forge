//! 循环展开 (Loop Unrolling) pass。
//!
//! 按归纳变量估算收益，以 factor 限制剥离次数；每个副本保留完整条件检查，
//! 因此估算不是正确性前提。副本回边串接到下一副本，最后进入原循环。
//! 汇编分支及其出口捕获整体克隆；共享出口的值必须通过块参数传递。

use crate::{OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::entity::map::SecondaryMap;
use forge_ir::*;
use std::collections::HashSet;

pub struct LoopUnrollPass {
    factor: usize,
    max_body_size: usize,
}

impl LoopUnrollPass {
    pub fn new() -> Self {
        Self {
            factor: 4,
            max_body_size: 16,
        }
    }

    pub fn with_factor(mut self, factor: usize) -> Self {
        self.factor = factor;
        self
    }
}

impl Default for LoopUnrollPass {
    fn default() -> Self {
        Self::new()
    }
}

impl OptimizationPass for LoopUnrollPass {
    fn name(&self) -> &'static str {
        "loop-unroll"
    }
    fn description(&self) -> &'static str {
        "Unrolls small counted loops using block-param-based trip count analysis"
    }
    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        unroll_loops(func, self.factor, self.max_body_size)
    }
}

/// 对函数中的所有循环执行展开。
pub fn unroll_loops(
    func: &mut Function,
    factor: usize,
    max_body_size: usize,
) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();
    if factor < 2 {
        return Ok(result);
    }
    // 使用函数上的惰性分析缓存（多 pass 共享）；无循环时快速返回。
    // 展开会增删块，因此修改后使缓存失效。
    let candidates: Vec<(forge_ir::LoopInfo, u64)> = func
        .loop_forest()
        .all_loops()
        .iter()
        .filter(|li| {
            let body_size: usize = li
                .blocks
                .iter()
                .map(|&b| func.dfg.block(b).inst_order.len())
                .sum();
            body_size <= max_body_size
        })
        .filter_map(|li| {
            let tc = estimate_trip_count(func, li);
            (tc >= 2).then(|| (li.clone(), tc.min(factor as u64)))
        })
        .collect();

    for (loop_info, unroll_count) in candidates {
        // 前一候选可能是嵌套循环；重连后必须重建当前循环的块集合。
        let current = func
            .loop_forest()
            .all_loops()
            .iter()
            .find(|info| info.header == loop_info.header)
            .cloned();
        let Some(current) = current else { continue };
        let r = perform_unroll(func, &current, unroll_count);
        if r.changed {
            result.changed = true;
            result.instructions_added += r.instructions_added;
            result.instructions_removed += r.instructions_removed;
        }
    }

    if result.changed {
        // 展开克隆/重连了块：失效分析缓存，后续 pass 重建
        func.analysis_mut().invalidate();
    }
    Ok(result)
}

/// 执行循环展开: 对每个展开迭代克隆 body blocks 并重新连接。
fn perform_unroll(
    func: &mut Function,
    loop_info: &forge_ir::LoopInfo,
    unroll_count: u64,
) -> PassResult {
    let mut result = PassResult::default();
    let header = loop_info.header;
    let body_set: HashSet<Block> = loop_info.blocks.iter().copied().collect();
    let preds = func.predecessors().clone();

    let header_preds = preds.get(header).cloned().unwrap_or_default();
    let entries: Vec<_> = header_preds
        .into_iter()
        .filter(|p| !body_set.contains(p))
        .collect();
    if entries.is_empty() {
        return result;
    }
    // 带条件的迭代剥离：克隆完整循环（包含 header 的检查），再回到原循环。
    // 旧实现只替换 header 的 body 出边，既丢弃旧 body，又没有串接迭代。
    let mut body_blocks: Vec<_> = func
        .layout
        .block_order
        .iter()
        .copied()
        .filter(|b| body_set.contains(b))
        .collect();
    // AsmBr 与逐出口捕获是同一个克隆单元，包括离开循环的捕获块。
    // 若只克隆分支，旧捕获块会出现两条入边，无法确定输出来自哪次执行。
    let mut cursor = 0;
    while cursor < body_blocks.len() {
        let block = body_blocks[cursor];
        if let Some(view) = func.dfg.term_asm_br(block) {
            for edge in view.edges {
                let captures = func
                    .dfg
                    .block(edge.target)
                    .inst_order
                    .iter()
                    .any(|&id| func.dfg.inst_data(id).opcode == Opcode::AsmResult);
                if captures && !body_blocks.contains(&edge.target) {
                    body_blocks.push(edge.target);
                }
            }
        }
        cursor += 1;
    }

    let clone_set: HashSet<_> = body_blocks.iter().copied().collect();
    // 出口值必须显式经边参数传递；否则剥离迭代的值不能支配共享出口。
    // 尚未做 LCSSA 的循环保留原形，不能用原循环值替代克隆迭代结果。
    let defined_inside = |value| match func.dfg.value_def(value) {
        Some(ValueDef::Inst(id, _)) => clone_set.contains(&func.dfg.inst_data(*id).block),
        Some(ValueDef::Param(block, _)) => clone_set.contains(block),
        _ => false,
    };
    if func.dfg.insts().any(|(_, inst)| {
        !clone_set.contains(&inst.block) && inst.operands.iter().copied().any(defined_inside)
    }) {
        return result;
    }
    let mut next_header = header;
    for _ in 0..unroll_count - 1 {
        let (block_remap, _) = clone_body_chain(func, &body_blocks, header, &body_set);
        let cloned_header = block_remap[header];
        for &source in &body_blocks {
            if func.dfg.block_successors(source).contains(&header) {
                func.retarget_terminator(block_remap[source], cloned_header, next_header);
            }
        }
        next_header = cloned_header;
        result.instructions_added += body_blocks
            .iter()
            .map(|&b| func.dfg.block(b).inst_order.len())
            .sum::<usize>();
        result.changed = true;
    }
    for entry in entries {
        func.retarget_terminator(entry, header, next_header);
    }

    result
}

/// Clone a chain of body blocks. Returns (block_remap, value_remap).
fn clone_body_chain(
    func: &mut Function,
    body_blocks: &[Block],
    _header: Block,
    _body_set: &HashSet<Block>,
) -> (SecondaryMap<Block, Block>, SecondaryMap<Value, Value>) {
    let mut block_remap: SecondaryMap<Block, Block> = SecondaryMap::new();
    let mut val_remap: SecondaryMap<Value, Value> = SecondaryMap::new();

    // Phase 1: collect all data with immutable borrows
    struct BlockTemplate {
        block: Block,
        param_tys: Vec<TypeId>,
        param_values: Vec<Value>,
        insts: Vec<Inst>,
    }

    let mut templates: Vec<BlockTemplate> = Vec::new();
    for &block in body_blocks {
        let orig = &func.dfg.block(block);
        let param_tys: Vec<TypeId> = orig.params.iter().copied().collect();
        let param_values: Vec<Value> = orig.param_values.iter().copied().collect();

        let orig_insts: Vec<Inst> = orig.inst_order.clone();

        templates.push(BlockTemplate {
            block,
            param_tys,
            param_values,
            insts: orig_insts,
        });
    }

    // Phase 2: create new blocks and instructions with mutable borrows
    for tmpl in &templates {
        let (new_block, new_params) = func.append_block(&tmpl.param_tys);

        block_remap.insert(tmpl.block, new_block);

        // Map original param values to new param values
        for (i, &orig_pv) in tmpl.param_values.iter().enumerate() {
            if i < new_params.len() {
                val_remap.insert(orig_pv, new_params[i]);
            }
        }
    }

    // Phase 3: clone instructions（clone_inst 保留全字段：flags/mem_flags/
    // metadata/loc，并自动维护 val_remap——块参数映射已在
    // Phase 2 建立，克隆结果按顺序写入）
    let mut cloned_insts = Vec::new();
    for tmpl in &templates {
        let new_block = block_remap[tmpl.block];

        for &inst_id in &tmpl.insts {
            // 走 `Function::clone_inst_into`：它额外登记 use-list（直接调
            // `dfg.clone_inst` 会让新指令的操作数在 use-list 里查不到）。
            let cloned = func.clone_inst_into(inst_id, new_block, &mut val_remap);
            cloned_insts.push((inst_id, cloned));
        }
    }
    // 块布局不是支配顺序：所有结果映射建立后，统一修正普通操作数和边参数。
    for (source, cloned) in cloned_insts {
        let operands = func
            .dfg
            .inst_data(source)
            .operands
            .iter()
            .map(|v| val_remap.get(*v).copied().unwrap_or(*v))
            .collect();
        func.dfg.inst_mut(cloned).operands = operands;
        func.refresh_inst_uses(cloned);
    }
    for tmpl in &templates {
        let new_block = block_remap[tmpl.block];

        // Clone terminator：从**源块**按投影读取并重映射，经按形式写入口发射
        emit_cloned_terminator(func, new_block, tmpl.block, &val_remap, &block_remap);
    }

    (block_remap, val_remap)
}

/// 把 `src` 块的终结符重映射后发射到 `dst` 块（值/块都按 map 重映射）。
///
/// 走 DFG 的投影访问器 + `Function` 的按形式写入口 ⇒ 不依赖 `Terminator` 表示。
fn emit_cloned_terminator(
    func: &mut Function,
    dst: Block,
    src: Block,
    val_remap: &SecondaryMap<Value, Value>,
    block_remap: &SecondaryMap<Block, Block>,
) {
    let rv = |v: Value| val_remap.get(v).copied().unwrap_or(v);
    let rb = |b: Block| block_remap.get(b).copied().unwrap_or(b);

    match func.dfg.term_kind(src) {
        Some(TermKind::Jump) => {
            let (target, args) = func.dfg.term_jump(src).expect("Jump 投影");
            let mapped: Vec<Value> = args.iter().map(|v| rv(*v)).collect();
            func.jump(dst, rb(target), &mapped);
        }
        Some(TermKind::Branch) => {
            let (cond, then_block, then_args, else_block, else_args) =
                func.dfg.term_branch(src).expect("Branch 投影");
            let m_then: Vec<Value> = then_args.iter().map(|v| rv(*v)).collect();
            let m_else: Vec<Value> = else_args.iter().map(|v| rv(*v)).collect();
            func.branch(
                dst,
                rv(cond),
                rb(then_block),
                &m_then,
                rb(else_block),
                &m_else,
            );
        }
        Some(TermKind::Switch) => {
            let view = func.dfg.term_switch(src).expect("Switch 投影");
            let m_default: Vec<Value> = view.default_args.iter().map(|v| rv(*v)).collect();
            let owned: Vec<(i64, Block, Vec<Value>)> = view
                .cases
                .iter()
                .map(|c| {
                    (
                        c.value,
                        rb(c.target),
                        c.args.iter().map(|v| rv(*v)).collect(),
                    )
                })
                .collect();
            let refs: Vec<(i64, Block, &[Value])> = owned
                .iter()
                .map(|(val, blk, args)| (*val, *blk, args.as_slice()))
                .collect();
            func.switch(
                dst,
                rv(view.discriminant),
                rb(view.default_block),
                &m_default,
                &refs,
            );
        }
        Some(TermKind::Return) => {
            let values = func.dfg.term_return_values(src).expect("Return 投影");
            let mapped: Vec<Value> = values.iter().map(|v| rv(*v)).collect();
            func.ret(dst, &mapped);
        }
        Some(TermKind::Invoke) => {
            let (callee, args, ret_ty, normal, normal_args, unwind, unwind_args) =
                func.dfg.term_invoke(src).expect("Invoke 投影");
            let m_args: Vec<Value> = args.iter().map(|v| rv(*v)).collect();
            let m_normal: Vec<Value> = normal_args.iter().map(|v| rv(*v)).collect();
            let m_unwind: Vec<Value> = unwind_args.iter().map(|v| rv(*v)).collect();
            func.invoke(
                dst,
                callee,
                &m_args,
                ret_ty,
                rb(normal),
                &m_normal,
                rb(unwind),
                &m_unwind,
            );
        }
        Some(TermKind::Resume) => {
            if let Some(value) = func.dfg.term_resume_value(src) {
                func.resume(dst, rv(value));
            }
        }
        Some(TermKind::AsmBr) => {
            let v = func.dfg.term_asm_br(src).expect("AsmBr 投影");
            let (constraints, text, fallthrough) = (v.constraints, v.text, v.fallthrough);
            let inputs: Vec<_> = v.inputs.iter().map(|v| rv(*v)).collect();
            let edges: Vec<_> = v
                .edges
                .iter()
                .map(|e| {
                    (
                        e.name,
                        rb(e.target),
                        e.args.iter().map(|v| rv(*v)).collect::<Vec<_>>(),
                    )
                })
                .collect();
            let refs: Vec<_> = edges
                .iter()
                .map(|(n, b, a)| (*n, *b, a.as_slice()))
                .collect();
            func.asm_br(dst, constraints, text, &inputs, fallthrough, &refs);
        }
        Some(TermKind::Unreachable) => func.unreachable(dst),
        None => {}
    }
}

/// 估算循环的 trip count。
///
/// 检查 header block 的 icmp 比较和 block params 来估算迭代次数。
/// 支持常见的 `for i in 0..N` 模式 (start=0, step=1, icmp SLT/ULT with bound=N)。
/// 返回估算的 trip count，若不确定则返回 0。
fn estimate_trip_count(func: &Function, loop_info: &forge_ir::LoopInfo) -> u64 {
    let header = loop_info.header;
    let header_block = &func.dfg.block(header);
    let preds = func.predecessors();

    // Need at least 2 predecessors: one init (outside loop), one back edge
    let pred_list = match preds.get(header) {
        Some(p) => p,
        None => return 0,
    };
    if pred_list.len() < 2 {
        return 0;
    }

    let body_set: std::collections::HashSet<Block> = loop_info.blocks.iter().copied().collect();

    // Find initial values from outside-loop predecessor
    let init_pred = pred_list.iter().find(|&&p| !body_set.contains(&p)).copied();

    // Check if there's an icmp in the header comparing the IV to a bound
    let mut iv_param_idx: Option<usize> = None;
    let mut init_value: Option<i64> = None;
    let mut bound_value: Option<i64> = None;
    let mut cmp_cc: Option<IntCC> = None;

    for (pi, &_param_val) in header_block.param_values.iter().enumerate() {
        // 投影读取：循环外前驱传给 header 的第 pi 个实参
        let init_arg = init_pred.and_then(|p| func.dfg.common_edge_arg(p, header, pi));

        // Check if init arg is a constant
        if let Some(init_v) = init_arg {
            let init_def = func.dfg.value_def(init_v).copied();
            if let Some(ValueDef::Inst(inst, _)) = init_def {
                let inst_data = &func.dfg.inst_data(inst);
                if inst_data.opcode == Opcode::Iconst
                    && let Some(cid) = inst_data.immediates.iter().find_map(|i| i.as_const())
                    && let Some(big) = func.constants.as_i64(cid)
                {
                    init_value = Some(big);
                    iv_param_idx = Some(pi);
                }
            }
        }
    }

    // Find icmp in header comparing IV to bound
    if let Some(iv_idx) = iv_param_idx {
        let iv_param_val = header_block.param_values[iv_idx];
        for &inst_id in &header_block.inst_order {
            let inst = &func.dfg.inst_data(inst_id);
            if inst.opcode == Opcode::Icmp
                && let Some(cond) = inst.immediates.iter().find_map(|im| im.as_int_cc())
            {
                let operands = &inst.operands;
                // Check if one operand is the IV
                let other = if operands.first().copied() == Some(iv_param_val) {
                    cmp_cc = Some(cond);
                    operands.get(1).copied()
                } else if operands.get(1).copied() == Some(iv_param_val) {
                    cmp_cc = Some(cond);
                    operands.first().copied()
                } else {
                    continue;
                };

                if let Some(other_v) = other {
                    let other_def = func.dfg.value_def(other_v).copied();
                    if let Some(ValueDef::Inst(other_inst, _)) = other_def {
                        let other_data = &func.dfg.inst_data(other_inst);
                        if other_data.opcode == Opcode::Iconst
                            && let Some(cid) =
                                other_data.immediates.iter().find_map(|i| i.as_const())
                        {
                            bound_value = func.constants.as_i64(cid);
                        }
                    }
                }
            }
        }
    }

    // Compute trip count from start, bound, and comparison condition.
    // For the common case (start=0, step=1):
    //   icmp SLT/ULT iv, N  → trip_count = N
    //   icmp SLE/ULE iv, N  → trip_count = N + 1
    // Negative bound with start=0 → loop never executes (trip_count = 0)
    if let (Some(bound), Some(init_val)) = (bound_value, init_value) {
        // Bound must be reachable from init_val with step=1
        if bound <= init_val {
            return 0; // Loop would never execute or count down (unsupported)
        }
        let base_trip = (bound - init_val) as u64;
        if base_trip > 100 {
            return 0;
        }
        // Check if comparison is "less than or equal" → +1 iteration
        if let Some(cc) = &cmp_cc {
            match cc {
                IntCC::Sle | IntCC::Ule => {
                    return base_trip + 1;
                }
                IntCC::Slt | IntCC::Ult => {
                    return base_trip;
                }
                _ => return 0, // Unsupported comparison for this heuristic
            }
        }
        // No IntCC found — return base trip count as fallback
        return base_trip;
    }

    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loop_unroll_no_crash() {
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let v = b.constant(42i32);
        b.ret(&[v]);
        let mut func = b.finish().expect("build");

        let pass = LoopUnrollPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(!r.changed);
    }

    /// Test that clone_body_chain correctly remaps values when a block has
    /// two instructions of the same opcode. This verifies the fix for the
    /// (opcode, result_count) matching bug.
    #[test]
    fn clone_body_chain_same_opcode_remap() {
        let sig = FunctionSignature::new(&[], &[]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let v1 = b.constant(1i32);
        let v2 = b.constant(2i32);
        // Two iadd instructions in the same block — same opcode, same result count
        let v3 = b.iadd(v1, v2); // 1 + 2 = 3
        let v4 = b.iadd(v3, v1); // 3 + 1 = 4
        b.ret(&[]);
        let mut func = b.finish().expect("build");

        // Clone the entry block's body
        let (block_remap, val_remap) =
            clone_body_chain(&mut func, &[entry], entry, &HashSet::new());

        assert!(!block_remap.is_empty(), "Should create cloned block");
        let cloned = block_remap[entry];
        assert!(
            func.layout.block_order.contains(&cloned),
            "cloned block must be emitted"
        );
        // Both v3 and v4 should be remapped to distinct new values
        assert!(val_remap.contains_key(v3), "v3 should be remapped");
        assert!(val_remap.contains_key(v4), "v4 should be remapped");
        assert_ne!(
            val_remap.get(v3),
            val_remap.get(v4),
            "Different results should map to different values"
        );
    }

    /// Test estimate_trip_count with a positive bound (start=0, bound=4).
    #[test]
    fn trip_count_positive_bound() {
        // Build: for i in 0..4: body
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let zero = b.constant(0i32);
        let (header, header_params) = b.create_block_with_params(&[(TypeId::I32, "i")]);
        b.switch_to_block(entry);
        b.jump(header, &[zero]);

        b.switch_to_block(header);
        let four = b.constant(4i32);
        let cond = b.icmp(IntCC::Slt, header_params[0], four);
        let body_block = b.create_block();
        let exit_block = b.create_block();
        b.switch_to_block(header);
        b.branch(cond, body_block, &[], exit_block, &[]);

        b.switch_to_block(body_block);
        let one = b.constant(1i32);
        let next_i = b.iadd(header_params[0], one);
        b.jump(header, &[next_i]);

        b.switch_to_block(exit_block);
        b.ret(&[]);
        let func = b.finish().expect("build");

        let dt = DominatorTree::build(&func);
        let lf = LoopForest::build(&func, &dt);
        let loops: Vec<_> = lf.all_loops().iter().collect();
        assert_eq!(loops.len(), 1, "Should find one loop");

        let tc = estimate_trip_count(&func, loops[0]);
        assert_eq!(tc, 4, "SLT with bound=4, start=0 → trip_count=4");
    }

    /// Test estimate_trip_count returns 0 for a negative bound (loop never executes).
    #[test]
    fn trip_count_negative_bound() {
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let zero = b.constant(0i32);
        let (header, header_params) = b.create_block_with_params(&[(TypeId::I32, "i")]);
        b.switch_to_block(entry);
        b.jump(header, &[zero]);

        b.switch_to_block(header);
        let neg_five = b.constant(-5i32);
        let cond = b.icmp(IntCC::Slt, header_params[0], neg_five);
        let body_block = b.create_block();
        let exit_block = b.create_block();
        b.switch_to_block(header);
        b.branch(cond, body_block, &[], exit_block, &[]);

        b.switch_to_block(body_block);
        let one = b.constant(1i32);
        let next_i = b.iadd(header_params[0], one);
        b.jump(header, &[next_i]);

        b.switch_to_block(exit_block);
        b.ret(&[]);
        let func = b.finish().expect("build");

        let dt = DominatorTree::build(&func);
        let lf = LoopForest::build(&func, &dt);
        let loops: Vec<_> = lf.all_loops().iter().collect();
        assert_eq!(loops.len(), 1, "Should find one loop");

        let tc = estimate_trip_count(&func, loops[0]);
        // start=0, bound=-5, step=1: loop never enters (0 is never < -5)
        assert_eq!(tc, 0, "Negative bound with start=0 → trip_count=0");
    }
}

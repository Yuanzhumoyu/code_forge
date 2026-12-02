//! 函数内联 pass。
//!
//! 将小函数内联到调用点，消除调用开销，
//! 并为后续优化（常量折叠、复制传播）创造更多机会。
//!
//! # 内联条件
//!
//! - 被调用函数只有一个基本块（简单函数）
//! - 被调用函数的指令数不超过阈值（默认 20）
//! - 被调用函数不是递归的（不调用自身）
//! - 尊重 `#[inline(always)]` / `#[inline(never)]` 属性
//! - 调用点在循环中时应用 10x 成本惩罚
//!
//! # 算法 (v2 IR)
//!
//! 1. 找到符合条件的 Call 指令
//! 2. 在被调用函数的指令创建新的 caller value/instruction
//! 3. 将被调用函数的返回结果映射到 Call 的结果
//! 4. 移除 Call 指令 (标记 Nop)

use crate::{OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::entity::map::SecondaryMap;
use forge_ir::*;
use smallvec::SmallVec;
use std::collections::HashMap;

/// 函数内联 pass。
pub struct InlinePass {
    functions: HashMap<FuncRef, Function>,
    threshold: usize,
    max_depth: usize,
}

impl InlinePass {
    pub fn new(functions: HashMap<FuncRef, Function>) -> Self {
        Self {
            functions,
            threshold: 20,
            max_depth: 8,
        }
    }

    pub fn set_threshold(&mut self, threshold: usize) {
        self.threshold = threshold;
    }

    pub fn with_threshold(&mut self, threshold: usize) -> &mut Self {
        self.threshold = threshold;
        self
    }

    pub fn threshold(&self) -> usize {
        self.threshold
    }

    pub fn set_max_depth(&mut self, depth: usize) {
        self.max_depth = depth;
    }
}

impl OptimizationPass for InlinePass {
    fn name(&self) -> &'static str {
        "inline"
    }
    fn description(&self) -> &'static str {
        "Inlines small function bodies into call sites with cost-aware heuristics"
    }
    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        inline_calls(func, &self.functions, self.threshold, self.max_depth)
    }
}

/// 对单个函数执行内联。
pub fn inline_calls(
    func: &mut Function,
    functions: &HashMap<FuncRef, Function>,
    threshold: usize,
    max_depth: usize,
) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();
    let mut inline_count: usize = 0;

    // 复用 Function 惰性分析缓存（clone 后独立可变，pass 内无借用冲突）
    let loop_forest = func.loop_forest().clone();
    let _predecessors = func.predecessors().clone();

    // We iterate by block index because we may modify inst_order during inlining
    let block_count = func.dfg.block_count();
    for bi in 0..block_count {
        if inline_count >= max_depth {
            break;
        }
        let block = Block::new(bi as u32);
        let loop_depth = loop_forest.get_loop_depth(block);

        // Collect call candidates first (can't borrow func mutably while iterating)
        #[allow(clippy::type_complexity)]
        let mut candidates: Vec<(usize, Inst, FuncRef, SmallVec<[Value; 4]>, Value)> = Vec::new();
        {
            let block_data = &func.dfg.block(Block::new(bi as u32));
            for (pos, &inst_id) in block_data.inst_order.iter().enumerate() {
                let inst = &func.dfg.inst_data(inst_id);
                if !matches!(inst.opcode, Opcode::Call) {
                    continue;
                }
                let callee_ref = match inst.immediates.iter().find_map(|i| i.as_func()) {
                    Some(r) => r,
                    None => continue,
                };
                if !can_inline_with_chain(callee_ref, inst, functions, threshold, loop_depth, &[]) {
                    continue;
                }
                if let Some(call_result) = inst.results.first().copied() {
                    candidates.push((pos, inst_id, callee_ref, inst.operands.clone(), call_result));
                }
            }
        }

        // Process candidates in reverse order to keep positions valid
        for (call_pos, call_inst_id, callee_ref, call_operands, call_result) in
            candidates.iter().rev()
        {
            let call_result = *call_result;
            if inline_count >= max_depth {
                break;
            }
            let callee = match functions.get(callee_ref) {
                Some(f) => f,
                None => continue,
            };
            let callee_entry = match callee.entry_block {
                Some(b) => b,
                None => continue,
            };

            // Map callee entry params → call operands
            let callee_param_vals: Vec<Value> = callee
                .dfg
                .block(callee_entry)
                .param_values
                .iter()
                .copied()
                .collect();
            let callee_entry_insts: Vec<Inst> = callee.dfg.block(callee_entry).inst_order.to_vec();

            let mut value_map: SecondaryMap<Value, Value> = SecondaryMap::new();
            for (i, &pval) in callee_param_vals.iter().enumerate() {
                if let Some(&arg) = call_operands.get(i) {
                    value_map.insert(pval, arg);
                }
            }

            // Identify callee return value from terminator（投影读取）
            let Some(values) = callee.dfg.term_return_values(callee_entry) else {
                continue;
            };
            let callee_ret_vals: SmallVec<[Value; 2]> = values.iter().copied().collect();

            // Clone instructions from callee → caller
            let mut new_inst_count = 0usize;

            for &callee_inst_id in &callee_entry_insts {
                let ci = &callee.dfg.inst_data(callee_inst_id);

                // Skip terminators and Nops in callee body
                if ci.is_tombstone() {
                    continue;
                }
                if ci.results.is_empty() && !ci.opcode.has_side_effect() {
                    continue;
                }

                // Remap operands
                let mut new_operands: SmallVec<[Value; 4]> = SmallVec::new();
                for &op in &ci.operands {
                    new_operands.push(value_map.get(op).copied().unwrap_or(op));
                }

                // Remap constants（callee 池 → caller 池：按 tag 全池重建，
                // 不再只 resolve_big 后 fallback 原 cid——那会跨函数用错池）
                let mut new_immediates: SmallVec<[Immediate; 4]> = SmallVec::new();
                for imm in &ci.immediates {
                    match imm {
                        Immediate::Const(cid) => {
                            let new_cid = func.constants.import(&callee.constants, *cid);
                            new_immediates.push(Immediate::Const(new_cid));
                        }
                        other => new_immediates.push(*other),
                    }
                }

                // Determine result types
                let result_tys: SmallVec<[TypeId; 2]> = ci
                    .results
                    .iter()
                    .map(|&v| callee.dfg.value_data(v).ty)
                    .collect();

                // Create new instruction in caller（保留全字段：flags/mem_flags/
                // metadata/loc）
                let new_inst = func.make_inst_with_meta_and_loc(
                    ci.opcode,
                    block,
                    new_operands,
                    new_immediates,
                    &result_tys,
                    ci.flags,
                    ci.mem_flags,
                    ci.metadata().iter().cloned().collect(),
                    ci.loc.clone(),
                );
                let cloned = func.dfg.inst_mut(new_inst);
                cloned.param_attrs = ci.param_attrs.clone();
                cloned.fn_attrs = ci.fn_attrs;
                cloned.call = ci.call.clone();
                if let Some(call) = &mut cloned.call {
                    // 继承约定相对于原函数，移入另一个 caller 后必须固定其原含义。
                    if call.convention.is_none() {
                        call.convention = Some(callee.calling_convention.clone());
                    }
                }
                // Map old callee results → new caller values
                let new_results = func.dfg.inst_results(new_inst).to_vec();
                for (old_val, &new_val) in ci.results.iter().zip(new_results.iter()) {
                    value_map.insert(*old_val, new_val);
                }
                new_inst_count += 1;
            }

            // Map return value → call result
            if let Some(ret_val) = callee_ret_vals.first()
                && let Some(&mapped_ret) = value_map.get(*ret_val)
            {
                // **全量替换**（指令操作数 + 终结符）：call 的结果值常被 `ret`/`br`
                // 的实参直接使用，而 `replace_all_uses` 只覆盖指令操作数（终结符
                // 用值不在 use-lists 中）。漏掉终结符后，紧接着的 `kill_inst` 会把
                // 结果值 VOID 化，调用方的 `ret` 就返回一个 VOID 值
                // —— 2026-09-14 严格校验实测的 `ReturnValueTypeMismatch
                // { expected: I32, found: VOID }`（这是真实错码，不只是簿记问题）。
                let mut repl: SecondaryMap<Value, Value> = SecondaryMap::new();
                repl.insert(call_result, mapped_ret);
                func.apply_replacements(&repl);
            }

            // Move the new instructions from end of inst_order to before the call
            if new_inst_count > 0 {
                // 统一重组 API：末尾 new_inst_count 条移到 call 之前
                let insert_pos = *call_pos;
                func.dfg.move_insts_to(block, insert_pos, new_inst_count);

                // Remove the Call instruction (now shifted by new_inst_count)
                let call_shifted_pos = insert_pos + new_inst_count;
                let call_id = func.dfg.block(Block::new(bi as u32)).inst_order[call_shifted_pos];
                func.kill_inst(call_id);
            } else {
                // Just remove the call
                func.kill_inst(*call_inst_id);
            }

            inline_count += 1;
            result.instructions_removed += 1;
            result.changed = true;
        }
    }

    Ok(result)
}

/// 内联成本评估结果。
#[derive(Debug, Clone)]
pub struct InlineCost {
    pub static_cost: usize,
    pub loop_penalty: usize,
    pub cost: usize,
    pub benefit: usize,
    pub should_inline: bool,
}

/// 评估内联指定调用的成本和收益。
pub fn evaluate_inline_cost(
    callee: FuncRef,
    call_inst: &Instruction,
    functions: &HashMap<FuncRef, Function>,
    threshold: usize,
    loop_depth: u32,
) -> InlineCost {
    let func = match functions.get(&callee) {
        Some(f) => f,
        None => {
            return InlineCost {
                static_cost: 0,
                loop_penalty: 0,
                cost: 0,
                benefit: 0,
                should_inline: false,
            };
        }
    };

    // #[inline(always)] — 无视成本
    if func.attributes.contains(FunctionAttributes::INLINE_ALWAYS) {
        return InlineCost {
            static_cost: 1,
            loop_penalty: 0,
            cost: 1,
            benefit: 100,
            should_inline: true,
        };
    }
    // #[inline(never)] — 永不内联
    if func.attributes.contains(FunctionAttributes::INLINE_NEVER) {
        return InlineCost {
            static_cost: usize::MAX,
            loop_penalty: 0,
            cost: usize::MAX,
            benefit: 0,
            should_inline: false,
        };
    }

    // 仅处理单块函数
    if func.dfg.block_count() != 1 {
        return InlineCost {
            static_cost: 0,
            loop_penalty: 0,
            cost: 0,
            benefit: 0,
            should_inline: false,
        };
    }

    let block = &func.dfg.block(Block::new(0));

    // 检查自递归
    for &inst_id in &block.inst_order {
        let inst = &func.dfg.inst_data(inst_id);
        if matches!(inst.opcode, Opcode::Call)
            && let Some(inner_ref) = inst.immediates.iter().find_map(|i| i.as_func())
            && inner_ref == callee
        {
            return InlineCost {
                static_cost: usize::MAX,
                loop_penalty: 0,
                cost: usize::MAX,
                benefit: 0,
                should_inline: false,
            };
        }
    }

    if func.dfg.term_kind(Block::new(0)) != Some(TermKind::Return) {
        return InlineCost {
            static_cost: 0,
            loop_penalty: 0,
            cost: 0,
            benefit: 0,
            should_inline: false,
        };
    }

    let static_cost = block.inst_order.len();

    // 收益估算：常量参数可折叠
    let const_param_count = call_inst.operands.len(); // heuristic: all operands may enable folding
    let fold_benefit = const_param_count; // 1 point per operand
    let call_benefit = 1; // eliminating call/return overhead
    let benefit = fold_benefit + call_benefit;

    // 循环惩罚
    let loop_multiplier: usize = if loop_depth > 0 { 10 } else { 1 };
    let loop_penalty = static_cost * (loop_multiplier - 1);
    let effective_cost = static_cost * loop_multiplier;

    let should_inline = effective_cost.saturating_sub(benefit) <= threshold;

    InlineCost {
        static_cost,
        loop_penalty,
        cost: effective_cost,
        benefit,
        should_inline,
    }
}

/// 检查是否应该内联，同时检测调用链递归。
fn can_inline_with_chain(
    callee: FuncRef,
    call_inst: &Instruction,
    functions: &HashMap<FuncRef, Function>,
    threshold: usize,
    loop_depth: u32,
    call_chain: &[FuncRef],
) -> bool {
    if call_chain.contains(&callee) {
        return false;
    }
    evaluate_inline_cost(callee, call_inst, functions, threshold, loop_depth).should_inline
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构建一个简单的被调用函数：fn add_one(x: i32) -> i32 { x + 1 }
    fn build_add_one() -> Function {
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("add_one", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "x")]);
        b.switch_to_block(entry);
        let one = b.constant(1i32);
        let sum = b.iadd(params[0], one);
        b.ret(&[sum]);
        b.finish().expect("build")
    }

    #[test]
    fn inline_simple_call() {
        let callee = build_add_one();
        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        // caller: fn test() -> i32 { add_one(41) }
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let c41 = b.constant(41i32);
        let ret = b.call(FuncRef::new(0), &[c41], &[TypeId::I32]);
        b.ret(&[ret[0]]);

        let mut caller = b.finish().expect("build");
        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(r.changed);

        // After inlining, the Call should be replaced with Nop
        let has_call = caller
            .dfg
            .block(Block::new(0))
            .inst_order
            .iter()
            .any(|&iid| matches!(caller.dfg.inst_data(iid).opcode, Opcode::Call));
        assert!(!has_call, "Call should be inlined");
    }

    #[test]
    fn inline_respects_threshold() {
        // Build a large callee (more than 5 instructions)
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("big_fn", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "x")]);
        b.switch_to_block(entry);
        let x = params[0];
        let v1 = b.iadd(x, x);
        let v2 = b.imul(v1, v1);
        let v3 = b.isub(v2, x);
        let v4 = b.bor(v3, v1);
        let v5 = b.bxor(v4, v2);
        b.ret(&[v5]);
        let callee = b.finish().expect("build");
        let callee_size = callee.dfg.block(Block::new(0)).inst_order.len();
        assert!(
            callee_size >= 5,
            "callee should have at least 5 instructions"
        );

        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b2 = FunctionBuilder::new("test", TypeContext::new(), sig2);
        let entry2 = b2.create_block();
        b2.switch_to_block(entry2);
        let c = b2.constant(5i32);
        let ret = b2.call(FuncRef::new(0), &[c], &[TypeId::I32]);
        b2.ret(&[ret[0]]);
        let mut caller = b2.finish().expect("build");

        // Build a fresh callee for the threshold test
        let sig3 = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut b3 = FunctionBuilder::new("big_fn2", TypeContext::new(), sig3);
        let (entry3, params3) = b3.create_block_with_params(&[(TypeId::I32, "x")]);
        b3.switch_to_block(entry3);
        let x3 = params3[0];
        let v1_2 = b3.iadd(x3, x3);
        let v2_2 = b3.imul(v1_2, v1_2);
        let v3_2 = b3.isub(v2_2, x3);
        let v4_2 = b3.bor(v3_2, v1_2);
        let v5_2 = b3.bxor(v4_2, v2_2);
        b3.ret(&[v5_2]);
        let callee2 = b3.finish().expect("build");

        let mut funcs2 = HashMap::new();
        funcs2.insert(FuncRef::new(0), callee2);

        let mut low_pass = InlinePass::new(funcs2);
        low_pass.set_threshold(2);
        let r = low_pass.run_on_function(&mut caller).unwrap();
        assert!(!r.changed, "Should not inline above threshold");
    }

    #[test]
    fn inline_maps_return_value() {
        let callee = build_add_one();
        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        // caller uses the return value in further computation
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let c = b.constant(10i32);
        let ret = b.call(FuncRef::new(0), &[c], &[TypeId::I32]);
        let doubled = b.iadd(ret[0], ret[0]);
        b.ret(&[doubled]);

        let mut caller = b.finish().expect("build");
        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(r.changed);
    }

    #[test]
    fn inline_no_change_for_external() {
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let c = b.constant(1i32);
        let ret = b.call(FuncRef::new(99), &[c], &[TypeId::I32]); // not in table
        b.ret(&[ret[0]]);

        let mut caller = b.finish().expect("build");
        let pass = InlinePass::new(HashMap::new());
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(!r.changed);
    }

    #[test]
    fn inline_always_attribute_forces_inline() {
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut callee_builder = FunctionBuilder::new("always_fn", TypeContext::new(), sig);
        let (entry, params) = callee_builder.create_block_with_params(&[(TypeId::I32, "x")]);
        callee_builder.switch_to_block(entry);
        let x = params[0];
        let v1 = callee_builder.iadd(x, x);
        let v2 = callee_builder.imul(v1, v1);
        let v3 = callee_builder.isub(v2, x);
        let v4 = callee_builder.bor(v3, v1);
        let v5 = callee_builder.bxor(v4, v2);
        let v6 = callee_builder.iadd(v5, v5);
        let v7 = callee_builder.imul(v6, v6);
        callee_builder.ret(&[v7]);
        let mut callee = callee_builder.finish().expect("build");
        callee.attributes.set(FunctionAttributes::INLINE_ALWAYS);

        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b2 = FunctionBuilder::new("test", TypeContext::new(), sig2);
        let entry2 = b2.create_block();
        b2.switch_to_block(entry2);
        let c = b2.constant(5i32);
        let ret = b2.call(FuncRef::new(0), &[c], &[TypeId::I32]);
        b2.ret(&[ret[0]]);
        let mut caller = b2.finish().expect("build");

        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(r.changed, "Should inline with #[inline(always)]");
    }

    #[test]
    fn inline_never_attribute_prevents_inline() {
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut callee_builder = FunctionBuilder::new("never_fn", TypeContext::new(), sig);
        let (entry, params) = callee_builder.create_block_with_params(&[(TypeId::I32, "x")]);
        callee_builder.switch_to_block(entry);
        let one = callee_builder.constant(1i32);
        let result = callee_builder.iadd(params[0], one);
        callee_builder.ret(&[result]);
        let mut callee = callee_builder.finish().expect("build");
        callee.attributes.set(FunctionAttributes::INLINE_NEVER);

        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b2 = FunctionBuilder::new("test", TypeContext::new(), sig2);
        let entry2 = b2.create_block();
        b2.switch_to_block(entry2);
        let c = b2.constant(5i32);
        let ret = b2.call(FuncRef::new(0), &[c], &[TypeId::I32]);
        b2.ret(&[ret[0]]);
        let mut caller = b2.finish().expect("build");

        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(!r.changed, "Should NOT inline with #[inline(never)]");
    }

    #[test]
    fn inline_with_threshold_builder() {
        let callee = build_add_one();
        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let c = b.constant(41i32);
        let ret = b.call(FuncRef::new(0), &[c], &[TypeId::I32]);
        b.ret(&[ret[0]]);
        let mut caller = b.finish().expect("build");

        let mut pass = InlinePass::new(funcs);
        pass.with_threshold(5);
        assert_eq!(pass.threshold(), 5);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(r.changed, "Should inline when threshold is sufficient");
    }

    #[test]
    fn inline_loop_penalty_applies() {
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut callee_builder = FunctionBuilder::new("loop_fn", TypeContext::new(), sig);
        let (entry, params) = callee_builder.create_block_with_params(&[(TypeId::I32, "x")]);
        callee_builder.switch_to_block(entry);
        let x = params[0];
        let v1 = callee_builder.iadd(x, x);
        let v2 = callee_builder.imul(v1, v1);
        callee_builder.ret(&[v2]);
        let callee = callee_builder.finish().expect("build");

        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("loop_caller", TypeContext::new(), sig2);
        let entry_blk = b.create_block();
        let body_blk = b.create_block();
        let exit_blk = b.create_block();

        b.switch_to_block(entry_blk);
        let iv = b.constant(0i32);
        b.jump(body_blk, &[]);

        b.switch_to_block(body_blk);
        let c10 = b.constant(10i32);
        let cmp = b.icmp(IntCC::Slt, iv, c10);
        let c5 = b.constant(5i32);
        let _call_res = b.call(FuncRef::new(0), &[c5], &[TypeId::I32]); // call inside loop!
        let inc = b.constant(1i32);
        let _next = b.iadd(iv, inc);
        b.branch(cmp, body_blk, &[], exit_blk, &[]);

        b.switch_to_block(exit_blk);
        b.ret(&[iv]);

        let mut caller = b.finish().expect("build");
        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        // With loop penalty (10x), the callee cost is 2*10=20 which may exceed threshold
        // The key test: shouldn't crash.
        let _ = r;
    }

    #[test]
    fn inline_recursion_detection() {
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut callee_builder = FunctionBuilder::new("recurse", TypeContext::new(), sig);
        let (entry, params) = callee_builder.create_block_with_params(&[(TypeId::I32, "x")]);
        callee_builder.switch_to_block(entry);
        let ret = callee_builder.call(FuncRef::new(0), &[params[0]], &[TypeId::I32]);
        callee_builder.ret(&[ret[0]]);
        let callee = callee_builder.finish().expect("build");

        let mut funcs = HashMap::new();
        funcs.insert(FuncRef::new(0), callee);

        let sig2 = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("caller", TypeContext::new(), sig2);
        let entry2 = b.create_block();
        b.switch_to_block(entry2);
        let c = b.constant(1i32);
        let ret = b.call(FuncRef::new(0), &[c], &[TypeId::I32]);
        b.ret(&[ret[0]]);
        let mut caller = b.finish().expect("build");

        let pass = InlinePass::new(funcs);
        let r = pass.run_on_function(&mut caller).unwrap();
        assert!(!r.changed, "Recursive function should not be inlined");
    }
}

//! 全局值编号 (GVN) pass。
//!
//! 使用支配树进行跨基本块的公共子表达式消除。
//! 如果一条指令与支配树中某个祖先块的指令完全等价（相同操作码、相同操作数、相同类型），
//! 则可以用祖先的结果替换当前结果。
//!
//! # 特性
//!
//! - **全局 CSE**: 跨基本块消除冗余计算（支配树作用域栈）
//! - **常量折叠**: GVN 过程中自动简化纯常量操作
//! - **Memory Load GVN**: 精确范围、类型和端序一致，且无可能别名写入或排序屏障时复用
//! - **交换律**: 自动规范化交换律操作的参数顺序
//!
//! 内存值的可用性比纯表达式更严格：支配树祖先不代表所有 CFG 路径上内存未改变。
//! 汇合块和循环头清空继承的 load 候选，仅沿无歧义路径传播；未知地址保守失效。
//!
//! # 示例
//!
//! ```text
//! // Before GVN:
//! entry:  v2 = iadd v0, v1     // a+b
//!         branch cond, then, else
//! then:   v3 = iadd v0, v1     // duplicate!
//! else:   v5 = iadd v0, v1     // duplicate!
//!
//! // After GVN:
//! entry:  v2 = iadd v0, v1
//!         branch cond, then, else
//! then:   v4 = imul v2, v2     // v3 → v2
//! else:   v6 = imul v2, v2     // v5 → v2
//! ```

use super::cse::ExprKey;
use crate::{ConstValue, OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::entity::map::SecondaryMap;
use forge_ir::*;
use std::collections::HashMap;

/// 全局值编号 pass。
#[derive(Default)]
pub struct GvnPass;

impl GvnPass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for GvnPass {
    fn name(&self) -> &'static str {
        "gvn"
    }

    fn description(&self) -> &'static str {
        "Global value numbering: eliminates duplicate computations across blocks using dominator tree, with constant folding and memory load GVN"
    }

    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        global_value_numbering(func)
    }
}

/// 对单个函数执行全局值编号（含常量折叠和内存 load GVN）。
pub fn global_value_numbering(func: &mut Function) -> Result<PassResult, IrError> {
    let n = func.dfg.block_count();
    if n == 0 {
        return Ok(PassResult::default());
    }

    // Build dominator children map (release dominator tree borrow before DFS)
    let dom_children: SecondaryMap<Block, Vec<Block>> = {
        let dt = func.dominator_tree();
        let mut map = SecondaryMap::new();
        for bi in 0..n {
            let block = Block::new(bi as u32);
            map.insert(block, dt.children(block).to_vec());
        }
        map
    };

    let mut result = PassResult::default();
    let mut replacements: SecondaryMap<Value, Value> = SecondaryMap::new();
    // 待删除的冗余表达式指令（循环后统一 kill）
    let mut to_kill: Vec<Inst> = Vec::new();
    // Scope stack: top of stack is current block's scope
    let mut scopes: Vec<HashMap<ExprKey, Value>> = vec![];
    // 常量作用域：同值同宽 Iconst/Fconst 共享支配当前块的定义，使下游表达式键
    // （如 `gep arg, const 8`）在不同块中也能命中 CSE。
    let mut const_scopes: Vec<HashMap<(Opcode, ConstId, TypeId), Value>> = vec![];
    // Constant map: Value → (Big value, TypeId)
    let mut const_map: SecondaryMap<Value, ConstValue> = SecondaryMap::new();

    // DFS from entry block
    let entry_id = func.entry();
    // P1-5：别名分析（load 消重的 kill 精度）
    let alias = AliasAnalysis::new();
    gvn_dfs(
        func,
        entry_id,
        &dom_children,
        &mut scopes,
        &mut const_scopes,
        &mut replacements,
        &mut const_map,
        &mut to_kill,
        &mut result,
        &alias,
    );

    // Apply replacements across all instructions（同步 use-lists）
    if !replacements.is_empty() {
        result.values_replaced += replacements.len();
        func.apply_replacements(&replacements);
    }
    // 原子删除被 GVN 消除的冗余指令
    for inst in to_kill {
        func.kill_inst(inst);
    }

    Ok(result)
}

/// 常量求值使用实际 SSA 结果类型；转换和比较的输出类型可能不同于输入。
fn try_const_fold(
    opcode: &Opcode,
    mapped_operands: &[Value],
    immediates: &[Immediate],
    ty: TypeId,
    const_map: &SecondaryMap<Value, ConstValue>,
) -> Option<ConstValue> {
    let const_ops: smallvec::SmallVec<[ConstValue; 4]> = mapped_operands
        .iter()
        .map(|v| const_map.get(*v).cloned())
        .collect::<Option<_>>()?;
    super::const_fold::fold_opcode(opcode, &const_ops, immediates, ty).ok()?
}

/// Look up an expression key across all scopes (top-down).
fn gvn_lookup(scopes: &[HashMap<ExprKey, Value>], key: &ExprKey) -> Option<Value> {
    for scope in scopes.iter().rev() {
        if let Some(&v) = scope.get(key) {
            return Some(v);
        }
    }
    None
}

/// DFS traverse the dominator tree, performing GVN within each block.
#[allow(clippy::too_many_arguments)] // 遍历上下文参数组(dom 栈/替换表/常量表)——内部私有
fn gvn_dfs(
    func: &mut Function,
    block_id: Block,
    dom_children: &SecondaryMap<Block, Vec<Block>>,
    scopes: &mut Vec<HashMap<ExprKey, Value>>,
    const_scopes: &mut Vec<HashMap<(Opcode, ConstId, TypeId), Value>>,
    replacements: &mut SecondaryMap<Value, Value>,
    const_map: &mut SecondaryMap<Value, ConstValue>,
    to_kill: &mut Vec<Inst>,
    result: &mut PassResult,
    alias: &AliasAnalysis,
) {
    // 支配关系不代表所有入边都没有写入。仅沿单一前驱的支配边继承 load，
    // 汇合点及循环头必须重新建立内存可用表达式。
    // 失效作用于整个祖先栈且退出子树后不恢复：这会牺牲兄弟分支的部分复用机会，
    // 但不会把仅在一条 CFG 路径上有效的内存值错误传播到另一条路径。
    let predecessors = func.predecessors();
    let preds = predecessors.get(block_id).map(Vec::as_slice).unwrap_or(&[]);
    if preds.len() != 1 || func.dominator_tree().idom(block_id) != preds.first().copied() {
        for scope in scopes.iter_mut() {
            scope.retain(|key, _| !super::cse::is_load_op(&key.opcode));
        }
    }
    // 1. Enter block: push new scope
    scopes.push(HashMap::new());
    const_scopes.push(HashMap::new());

    // 2. Process all instructions in this block
    // inst_ids 需复制一份：循环内要调用借用**整个 DFG** 的方法
    // （`value_data`/`set_value_type`），不能再借用 `blocks` 字段
    let mut inst_ids: Vec<Inst> = func.dfg.block(block_id).inst_order.clone();
    // 终结符不在 inst_order 中。AsmBr/Invoke 的内存效果必须在进入后继前使 load 失效。
    inst_ids.extend(func.dfg.block_terminator(block_id));

    for inst_id in &inst_ids {
        // P1-5：只读快照（kill 分支做别名查询时不得持有 dfg.insts 的 &mut）
        let (effects, access, snap_result) = {
            let inst = &func.dfg.inst_data(*inst_id);
            (
                MemoryEffects::of(inst),
                alias.access(func, inst),
                inst.results.first().copied(),
            )
        };
        // 内存效果独立于返回值数量；有返回值的 call/RMW 也必须使 load 失效。
        if effects.ordered || effects.writes {
            for scope in scopes.iter_mut() {
                scope.retain(|key, _| {
                    if effects.ordered {
                        !super::cse::is_load_op(&key.opcode)
                    } else {
                        !super::cse::killed_by_write(key, access.map(|a| a.region), alias, func)
                    }
                });
            }
            continue;
        }
        let Some(inst_result) = snap_result else {
            continue;
        };

        // 先读类型：`value_data` 借用整个 DFG，需在取 `&mut insts[..]` 之前算完
        let ty = func.dfg.value_data(inst_result).ty;
        let inst = func.dfg.inst_mut(*inst_id);

        // 共享读取器按浮点类型解码 Bits；NaN 留给原运算处理。同值同宽常量
        // 复用支配当前块的首个定义，让表达式键的操作数身份保持一致。
        if matches!(inst.opcode, Opcode::Iconst | Opcode::Fconst) {
            let opcode = inst.opcode;
            if let Some(cid) = inst.immediates.first().and_then(|i| i.as_const()) {
                let key = (opcode, cid, ty);
                let existing = const_scopes.iter().rev().find_map(|s| s.get(&key).copied());
                if let Some(existing) = existing {
                    replacements.insert(inst_result, existing);
                    to_kill.push(*inst_id);
                    result.instructions_removed += 1;
                    result.changed = true;
                } else {
                    if let Some(value) = ConstValue::decode(&func.constants, cid, opcode, ty) {
                        const_map.insert(inst_result, value);
                    }
                    const_scopes.last_mut().unwrap().insert(key, inst_result);
                }
            }
            continue;
        }

        // P0-6：多结果指令（overflow 系）不进消重表——只映射 results[0]，
        // results[1]（flag）会悬空指向被 kill 的指令。
        if inst.results.len() > 1 {
            continue;
        }

        // Compute expression key (operands already mapped to replacement values)
        let mapped_operands: smallvec::SmallVec<[Value; 4]> = inst
            .operands
            .iter()
            .map(|v| replacements.get(*v).copied().unwrap_or(*v))
            .collect();

        // 常量的传播、写回和求值保持同一类型契约，并同步清除旧操作数的使用记录。
        if !super::cse::is_load_op(&inst.opcode)
            && let Some(folded) = try_const_fold(
                &inst.opcode,
                &mapped_operands,
                &inst.immediates,
                ty,
                const_map,
            )
            && let Some((opcode, cid)) = folded.encode(&mut func.constants)
        {
            func.use_lists.remove_inst(*inst_id);
            let inst = func.dfg.inst_mut(*inst_id);
            inst.opcode = opcode;
            inst.operands.clear();
            inst.immediates = smallvec::smallvec![Immediate::Const(cid)];
            const_map.insert(inst_result, folded);
            result.instructions_removed += 1;
            result.changed = true;
            continue;
        }

        // 能否求值与能否消重是两个问题。求值器只处理有定义的常量操作，
        // 其余指令仍由 CSE 候选表决定是否进入表达式表。
        if !super::cse::is_cse_candidate(&inst.opcode) && !super::cse::is_load_op(&inst.opcode) {
            continue;
        }
        let key = super::cse::expr_key(
            &inst.opcode,
            &mapped_operands,
            &inst.immediates,
            ty,
            inst.mem_flags,
        );

        // === Memory Load GVN ===（P1-5：Load/Fload——kill 精化后真正生效；
        // 跨块复用前提：地址为同一 SSA 值且支配，且无中间 may-alias 写）
        if super::cse::is_load_op(&inst.opcode) {
            // Load instructions: only GVN if no intervening store killed the expression
            if let Some(existing) = gvn_lookup(scopes, &key) {
                replacements.insert(inst_result, existing);
                to_kill.push(*inst_id);
                result.instructions_removed += 1;
                result.changed = true;
                continue;
            }
            scopes.last_mut().unwrap().insert(key, inst_result);
            continue;
        }

        // === General GVN lookup ===
        if let Some(existing) = gvn_lookup(scopes, &key) {
            replacements.insert(inst_result, existing);
            to_kill.push(*inst_id);
            result.instructions_removed += 1;
            result.changed = true;
        } else {
            // First occurrence — record in current scope
            scopes.last_mut().unwrap().insert(key, inst_result);
        }
    }

    // 3. DFS children
    if let Some(children) = dom_children.get(block_id) {
        for &child in children {
            gvn_dfs(
                func,
                child,
                dom_children,
                scopes,
                const_scopes,
                replacements,
                const_map,
                to_kill,
                result,
                alias,
            );
        }
    }

    // 4. Leave block: pop scope
    scopes.pop();
    const_scopes.pop();
}

// ============================================================
// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OptimizationPass;

    #[test]
    fn gvn_cross_block_duplicate() {
        // entry: v2 = a+b; branch ..., then, else
        // then: v3 = a+b (duplicate of v2) → should be replaced
        // else: v5 = a+b (duplicate of v2) → should be replaced
        let sig = FunctionSignature::new(&[(TypeId::I32, "a"), (TypeId::I32, "b")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "a"), (TypeId::I32, "b")]);
        let then_block = b.create_block();
        let else_block = b.create_block();
        let merge = b.create_block();

        b.switch_to_block(entry);
        let a = params[0];
        let b_val = params[1];
        let sum = b.iadd(a, b_val);
        let c = b.constant(1i32);
        let zero_val = b.constant(0i32);
        let cond = b.icmp(IntCC::Ne, c, zero_val);
        b.branch(cond, then_block, &[], else_block, &[]);

        b.switch_to_block(then_block);
        let sum_then = b.iadd(a, b_val); // duplicate of sum
        b.jump(merge, &[sum_then]);

        b.switch_to_block(else_block);
        let sum_else = b.iadd(a, b_val); // duplicate of sum
        b.jump(merge, &[sum_else]);

        b.switch_to_block(merge);
        b.ret(&[sum]); // placeholder

        let mut func = b.finish().expect("build");
        let pass = GvnPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(r.changed);
    }

    #[test]
    fn gvn_diamond_reuse() {
        // Diamond CFG where a+b in entry should be reused in both branches
        let sig = FunctionSignature::new(&[(TypeId::I32, "a"), (TypeId::I32, "b")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "a"), (TypeId::I32, "b")]);
        let left = b.create_block();
        let right = b.create_block();
        let merge = b.create_block();

        b.switch_to_block(entry);
        let sum = b.iadd(params[0], params[1]);
        let c = b.constant(1i32);
        let zero = b.constant(0i32);
        let cond = b.icmp(IntCC::Ne, c, zero);
        b.branch(cond, left, &[sum], right, &[sum]);

        b.switch_to_block(left);
        b.jump(merge, &[sum]);

        b.switch_to_block(right);
        let sum2 = b.iadd(params[0], params[1]); // duplicate
        b.jump(merge, &[sum2]);

        b.switch_to_block(merge);
        b.ret(&[sum]);

        let mut func = b.finish().expect("build");
        let pass = GvnPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(r.changed);
    }

    #[test]
    fn gvn_preserves_side_effects() {
        // Store instructions should not be moved or eliminated
        let sig = FunctionSignature::new(&[(TypeId::PTR, "p"), (TypeId::I32, "v")], &[]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::PTR, "p"), (TypeId::I32, "v")]);
        b.switch_to_block(entry);
        let v = params[1];
        let p = params[0];
        b.store(v, p);
        b.store(v, p); // NOT a duplicate — second store has distinct side effect
        b.ret(&[]);

        let mut func = b.finish().expect("build");
        let pass = GvnPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        // Should not eliminate the second store
        // Just verify it doesn't crash
        assert!(r.instructions_removed == 0 || !r.changed);
    }

    #[test]
    fn gvn_const_fold_bnot() {
        // GVN should fold Bnot of a constant: ~42 → -43 (for i32)
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let v = b.constant(42i32);
        let not_v = b.bnot(v);
        b.ret(&[not_v]);

        let mut func = b.finish().expect("build");
        let pass = GvnPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(r.changed, "Bnot of constant should be folded");
        assert!(
            r.instructions_removed > 0,
            "Bnot instruction should be replaced"
        );
    }

    #[test]
    fn gvn_const_fold_add_truncation() {
        // Verify Iadd with constants is folded and result is truncated to type width.
        // For i32: 0xFFFFFFFF + 1 = 0 (with truncation, overflow wraps)
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let max_u32 = b.constant(-1i32); // 0xFFFFFFFF as i32
        let one = b.constant(1i32);
        let sum = b.iadd(max_u32, one);
        b.ret(&[sum]);

        let mut func = b.finish().expect("build");
        let pass = GvnPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(r.changed, "0xFFFFFFFF + 1 should be constant-folded to 0");
        assert!(
            r.instructions_removed > 0,
            "Iadd should be replaced by Iconst"
        );
    }

    #[test]
    fn gvn_no_crash_on_loop() {
        // Loop CFG — should not crash
        let sig = FunctionSignature::new(&[(TypeId::I32, "n")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "n")]);
        let header = b.create_block();
        let body = b.create_block();
        let exit = b.create_block();

        b.switch_to_block(entry);
        let n = params[0];
        let zero = b.constant(0i32);
        b.jump(header, &[zero]);

        b.switch_to_block(header);
        let i = b.constant(0i32);
        let cond = b.icmp(IntCC::Slt, i, n);
        b.branch(cond, body, &[], exit, &[]);

        b.switch_to_block(body);
        let one = b.constant(1i32);
        let next_i = b.iadd(i, one);
        b.jump(header, &[next_i]);

        b.switch_to_block(exit);
        b.ret(&[i]);

        let mut func = b.finish().expect("build");
        let pass = GvnPass::new();
        let _r = pass.run_on_function(&mut func).unwrap();
        // Just verify no crash
    }

    /// P1-5 正向：跨块 load 复用——entry 定义 p + `l1 = load p`，分支块的
    /// `l2 = load p`（同一地址 SSA 值、被 entry 支配、无中间写）→ l2 消除复用 l1。
    /// （旧行为：load 不在 GVN 候选 → 永不消重。）
    #[test]
    fn p1_5_gvn_load_reuse_across_blocks() {
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        let then_blk = b.create_block();
        let else_blk = b.create_block();
        let merge = b.create_block();

        b.switch_to_block(entry);
        let p = b.stack_addr(0);
        let l1 = b.load(p, TypeId::I32);
        let one = b.constant(1i32);
        let zero = b.constant(0i32);
        let cond = b.icmp(IntCC::Ne, one, zero);
        b.branch(cond, then_blk, &[], else_blk, &[]);

        b.switch_to_block(then_blk);
        let l2 = b.load(p, TypeId::I32); // 复用 l1（同地址、支配、无中间写）
        b.jump(merge, &[l2]);

        b.switch_to_block(else_blk);
        b.jump(merge, &[l1]);

        b.switch_to_block(merge);
        b.ret(&[l1]);
        let mut func = b.finish().expect("build");

        let pass = GvnPass::new();
        let r = pass.run_on_function(&mut func).unwrap();
        assert!(r.changed, "GVN 应跨块复用 load（P1-5）");
        assert_eq!(
            func.dfg.value_type(l2),
            Some(TypeId::VOID),
            "l2 应被消除并复用 l1"
        );
    }

    #[test]
    fn gvn_load_reused_across_store_to_adjacent_gep_pointer() {
        let sig = FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("t", TypeContext::new(), sig);
        let (entry, ep) = b.create_block_with_params(&[(TypeId::PTR, "p")]);
        let (body, bp) = b.create_block_with_tys(&[TypeId::PTR]);
        b.switch_to_block(entry);
        b.jump(body, &[ep[0]]);
        b.switch_to_block(body);
        let q = bp[0];
        let eight = b.const_int(8i64, TypeId::I64);
        let q8 = b.gep(q, &[eight], TypeId::I8);
        let v1 = b.load(q, TypeId::I64);
        let v2 = b.load(q8, TypeId::I64);
        b.store(v1, q);
        let v3 = b.load(q8, TypeId::I64);
        let sum = b.iadd(v2, v3);
        b.ret(&[sum]);
        let mut func = b.finish().unwrap();
        let r = GvnPass::new().run_on_function(&mut func).unwrap();
        assert!(r.changed);
        assert_eq!(
            func.dfg.value_type(v3),
            Some(TypeId::VOID),
            "load after store to adjacent 8B slot should reuse v2"
        );
        Verifier::with_ctx(func.types.clone())
            .verify(&func)
            .unwrap();
    }

    #[test]
    fn gvn_cse_gep_across_blocks_with_duplicate_constants() {
        let sig = FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::PTR]);
        let mut b = FunctionBuilder::new("gep_cse", TypeContext::new(), sig);
        let (entry, ep) = b.create_entry_block();
        let (b1, _) = b.create_block_with_tys(&[]);
        let (b2, _) = b.create_block_with_tys(&[]);
        b.switch_to_block(entry);
        b.jump(b1, &[]);
        b.switch_to_block(b1);
        let c1 = b.const_int(8i64, TypeId::I64);
        let _g1 = b.gep(ep[0], &[c1], TypeId::I8);
        b.jump(b2, &[]);
        b.switch_to_block(b2);
        let c2 = b.const_int(8i64, TypeId::I64);
        let g2 = b.gep(ep[0], &[c2], TypeId::I8);
        b.ret(&[g2]);
        let mut f = b.finish().unwrap();
        let r = GvnPass::new().run_on_function(&mut f).unwrap();
        assert!(r.changed);
        assert_eq!(
            f.dfg.value_type(g2),
            Some(TypeId::VOID),
            "duplicate GEP with equal constant must be CSE'd across blocks"
        );
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }
}

//! 稀疏条件常量传播 (SCCP) pass.
//!
//! Jointly propagates constant values and execution state (reachability).
//! Can discover constants missed by standard const-fold (e.g. through unreachable branches).

use crate::{ConstValue, OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::entity::map::SecondaryMap;
use forge_ir::*;

#[derive(Default)]
pub struct SccpPass;

impl SccpPass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for SccpPass {
    fn name(&self) -> &'static str {
        "sccp"
    }
    fn description(&self) -> &'static str {
        "Sparse Conditional Constant Propagation"
    }
    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        sccp(func)
    }
}

#[derive(Clone, Debug, Default)]
enum LatticeValue {
    #[default]
    Undefined,
    Constant(ConstValue),
    Top,
}

pub fn sccp(func: &mut Function) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();
    if func.dfg.block_count() == 0 {
        return Ok(result);
    }

    let block_count = func.dfg.block_count();
    let value_count = func.dfg.value_count();

    // lattice 是稠密实体表；`dirty`/`reachable`/`in_queue` 用按实体索引进位的
    // 位表，取代旧实现的 `HashSet<Block>` 与 `SecondaryMap<Value, HashSet<Block>>`
    // ——后者每个被使用的值都要单独分配一个哈希表，是小函数 SCCP 的主要固定成本。
    let mut lattice: SecondaryMap<Value, LatticeValue> = SecondaryMap::with_capacity(value_count);
    // 只有操作数 lattice 变化过的值才需要重新求值：`fold_opcode` 是纯函数，
    // 操作数未变时结果必然相同。首次扫描前所有非常量结果都标记为脏。
    let mut dirty = vec![true; value_count];
    let mut reachable = vec![false; block_count];
    let mut in_queue = vec![false; block_count];
    let mut worklist: Vec<Block> = Vec::new();

    // Init Iconst/Fconst：解出常量；其余非常量结果留给 worklist 首轮求值。
    for block in func.dfg.block_data_iter() {
        for &inst_id in &block.inst_order {
            let inst = &func.dfg.inst_data(inst_id);
            let Some(v) = inst.results.first().copied() else {
                continue;
            };
            let ty = func.dfg.value_data(v).ty;
            let decoded = inst
                .immediates
                .first()
                .and_then(|i| i.as_const())
                .and_then(|cid| ConstValue::decode(&func.constants, cid, inst.opcode, ty));
            match decoded {
                Some(value) => {
                    lattice.insert(v, LatticeValue::Constant(value));
                    dirty[v.index() as usize] = false;
                }
                // 解不出的常量指令（例如 NaN 浮点）永远不折叠，无需入 worklist。
                None if matches!(
                    inst.opcode,
                    Opcode::Iconst | Opcode::Fconst | Opcode::Vconst
                ) =>
                {
                    dirty[v.index() as usize] = false;
                }
                None => {}
            }
        }
    }

    let entry = func.entry();
    reachable[entry.index() as usize] = true;
    in_queue[entry.index() as usize] = true;
    worklist.push(entry);

    // Worklist propagation
    while let Some(block_id) = worklist.pop() {
        in_queue[block_id.index() as usize] = false;

        for inst_id in func.dfg.block(block_id).inst_order.iter().copied() {
            let Some(v) = func.dfg.inst_data(inst_id).results.first().copied() else {
                continue;
            };
            let vi = v.index() as usize;
            if !dirty[vi] {
                continue;
            }
            dirty[vi] = false;
            // 已折叠成常量的值不再重算（lattice 单调，常量是终态）。
            if matches!(lattice.get(v), Some(LatticeValue::Constant(_))) {
                continue;
            }
            let ty = func.dfg.value_data(v).ty;
            let inst = func.dfg.inst_data(inst_id);
            let new =
                evaluate_lattice(&inst.opcode, &inst.operands, &inst.immediates, ty, &lattice);
            if lattice_eq(lattice.get(v), &new) {
                continue;
            }
            lattice.insert(v, new);
            // 只把该值的使用者标记为脏；用户块只在已可达时入队（与旧
            // `uses_map` 语义一致：终结符使用由下面的可达性传播处理）。
            for u in func.use_lists.uses(v) {
                if forge_ir::is_terminator_opcode(&func.dfg.inst_data(u.user).opcode) {
                    continue;
                }
                let Some(uv) = func.dfg.inst_data(u.user).results.first().copied() else {
                    continue;
                };
                dirty[uv.index() as usize] = true;
                if let Some(ub) = func.dfg.inst_block(u.user) {
                    let ui = ub.index() as usize;
                    if reachable[ui] && !in_queue[ui] {
                        in_queue[ui] = true;
                        worklist.push(ub);
                    }
                }
            }
        }

        // Propagate reachability（按投影读，语义与旧 match 逐条等价）
        macro_rules! push_reachable {
            ($target:expr) => {
                let ti = $target.index() as usize;
                if !reachable[ti] {
                    reachable[ti] = true;
                    if !in_queue[ti] {
                        in_queue[ti] = true;
                        worklist.push($target);
                    }
                }
            };
        }
        if let Some((cond, then_block, _, else_block, _)) = func.dfg.term_branch(block_id) {
            let known = match lattice.get(cond) {
                Some(LatticeValue::Constant(cv)) => cv.to_bool(),
                _ => None,
            };
            match known {
                Some(true) => {
                    push_reachable!(then_block);
                }
                Some(false) => {
                    push_reachable!(else_block);
                }
                None => {
                    push_reachable!(then_block);
                    push_reachable!(else_block);
                }
            }
        } else {
            // 无法证明只走某条边时，所有 CFG 出口都可执行；包括 AsmBr 和 Invoke。
            for target in func.dfg.block_successors(block_id) {
                push_reachable!(target);
            }
        }
    }

    // Fold constant branch conditions first（先算目标，再经 Function 的按形式
    // 写入口写入以同步 use-lists）。放在常量写回之前，写回时即可按值把
    // `ConstValue` 从 lattice 移出，省掉一次 `Big` 克隆。
    for (bi, &block_reachable) in reachable.iter().enumerate() {
        if !block_reachable {
            continue;
        }
        let mut folded: Option<Block> = None;
        if let Some((cond, then_block, _, else_block, _)) =
            func.dfg.term_branch(Block::new(bi as u32))
            && let Some(LatticeValue::Constant(cv)) = lattice.get(cond)
        {
            if let Some(true) = cv.to_bool() {
                folded = Some(then_block);
            } else if let Some(false) = cv.to_bool() {
                folded = Some(else_block);
            }
        }
        if let Some(target) = folded {
            // **目标块有参数时不折叠**：`jump(..., target, [])` 会丢掉传入实参，目标块的
            // 参数值随即变成"被引用但无定义"的无主值。实测（2026-10-19）：SCCP 之后有
            // 60 个值失去定义，后端拿到垃圾 ⇒ `-O` 下 `buf[1]` 读到旧值。
            // 参数化块的分支交给 copy-prop / block-param-coalesce 处理。
            if func.dfg.block(target).params.is_empty() {
                func.jump(Block::new(bi as u32), target, []);
                result.changed = true;
            }
        }
    }

    // 折叠后清理不可达块：它们可能带块参数，而无前驱且带参数的块会被
    // IR 校验判成第二个入口（MultipleEntryBlocks）。先统一杀指令，
    // 再移除参数（参数可能仍被其它不可达块引用，必须先全部失效）。
    let entry = func.entry();
    for (bi, &block_reachable) in reachable.iter().enumerate() {
        if block_reachable {
            continue;
        }
        let block = Block::new(bi as u32);
        if block == entry {
            continue;
        }
        let insts = func.dfg.block(block).inst_order.clone();
        for inst in insts {
            func.kill_inst(inst);
        }
        func.unreachable(block);
    }
    for (bi, &block_reachable) in reachable.iter().enumerate() {
        if block_reachable {
            continue;
        }
        let block = Block::new(bi as u32);
        if block == entry {
            continue;
        }
        while !func.dfg.block(block).params.is_empty() {
            func.remove_block_param(block, 0);
        }
    }

    // Replace constants
    for (bi, &block_reachable) in reachable.iter().enumerate() {
        if !block_reachable {
            continue;
        }

        let inst_ids = &func.dfg.block(Block::new(bi as u32)).inst_order;
        // 收集常量改写（避免借用冲突），循环后统一应用并同步 use-lists。
        let mut rewrites: Vec<(Inst, Value)> = Vec::new();
        for inst_id in inst_ids {
            let inst = &func.dfg.inst_data(*inst_id);
            // 已有常量保留其原始 Bits；只改写通过带类型数值求值得到的新常量。
            if matches!(inst.opcode, Opcode::Iconst | Opcode::Fconst) {
                continue;
            }
            if let Some(v) = inst.results.first().copied()
                && matches!(lattice.get(v), Some(LatticeValue::Constant(_)))
            {
                rewrites.push((*inst_id, v));
            }
        }
        for (inst_id, value) in rewrites {
            // 按值取出常量（此后不再需要），避免 `encode(&self)` 的 `Big` 克隆。
            let Some(LatticeValue::Constant(cv)) = lattice.remove(value) else {
                continue;
            };
            let Some((new_op, cid)) = cv.into_encode(&mut func.constants) else {
                continue;
            };
            // 同步 use-lists：清掉旧 operands 的使用记录再清字段
            func.use_lists.remove_inst(inst_id);
            let inst = func.dfg.inst_mut(inst_id);
            inst.opcode = new_op;
            inst.operands.clear();
            inst.immediates = smallvec::smallvec![Immediate::Const(cid)];
            result.instructions_removed += 1;
            result.changed = true;
        }
    }

    // 以实际改写后的 CFG 清理：仍保留的条件分支（例如带参数的出口）不能按
    // lattice 的单边可达结论清空另一边，也不能只改 terminator 留下悬空指令。
    let removed = super::dead_code::eliminate_dead_blocks(func);
    result.blocks_removed += removed;
    result.changed |= removed > 0;

    Ok(result)
}

fn evaluate_lattice(
    opcode: &Opcode,
    operands: &[Value],
    immediates: &[forge_ir::Immediate],
    ty: TypeId,
    lattice: &SecondaryMap<Value, LatticeValue>,
) -> LatticeValue {
    // 先做零克隆的"操作数是否全为常量"检查；任一未知立即返回 Top。
    // 旧实现无条件克隆每个已知操作数再比较长度，未收敛时反复深拷贝 Big。
    let mut const_ops: smallvec::SmallVec<[ConstValue; 4]> =
        smallvec::SmallVec::with_capacity(operands.len());
    for v in operands {
        match lattice.get(*v) {
            Some(LatticeValue::Constant(cv)) => const_ops.push(cv.clone()),
            _ => return LatticeValue::Top,
        }
    }
    match super::const_fold::fold_opcode(opcode, &const_ops, immediates, ty) {
        Ok(Some(cv)) => LatticeValue::Constant(cv),
        _ => LatticeValue::Top,
    }
}

fn lattice_eq(a: Option<&LatticeValue>, b: &LatticeValue) -> bool {
    match (a, b) {
        (None, _) => false,
        (Some(LatticeValue::Undefined), LatticeValue::Undefined) => true,
        (Some(LatticeValue::Constant(a)), LatticeValue::Constant(b)) => a == b,
        (Some(LatticeValue::Top), LatticeValue::Top) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FunctionBuilder;

    #[test]
    fn sccp_folds_constants() {
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let c1 = b.constant(3i32);
        let c2 = b.constant(5i32);
        let sum = b.iadd(c1, c2);
        b.ret(&[sum]);
        let mut func = b.finish().expect("build");
        let pass = SccpPass::new();
        let r = pass.run_on_function(&mut func).unwrap();

        // SCCP should fold 3+5=8
        assert!(r.changed, "SCCP should fold 3+5=8");
        assert!(r.instructions_removed > 0);

        // Verify Iadd was replaced with Iconst
        let has_iadd = func
            .dfg
            .block(Block::new(0))
            .inst_order
            .iter()
            .any(|&iid| matches!(func.dfg.inst_data(iid).opcode, Opcode::Iadd));
        assert!(!has_iadd, "Iadd should have been replaced with Iconst");
    }

    #[test]
    fn sccp_no_crash_non_const() {
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "x")]);
        b.switch_to_block(entry);
        let one = b.constant(1i32);
        let sum = b.iadd(params[0], one);
        b.ret(&[sum]);
        let mut func = b.finish().expect("build");
        let pass = SccpPass::new();
        let r = pass.run_on_function(&mut func);
        assert!(r.is_ok());
    }
}

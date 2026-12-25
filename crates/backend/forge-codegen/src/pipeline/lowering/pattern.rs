//! 纯结构匹配：只读取 IR 并记录候选，是否提交由指令选择阶段决定。
use crate::machine::pattern::PatTerm;
use forge_ir::*;
use std::collections::HashSet;

/// 判断内部指令是否属于「纯无副作用、低成本可复制」的节点：
/// 此类节点即使有多个用户或定义在支配块中，也可安全作为只读子树折叠进寻址/复合指令，
/// 仅在同块单-use 时才标记为 consumed 以消除原指令。
fn is_cheap_duplicable_node(def: &Instruction) -> bool {
    if def.opcode.has_side_effect() {
        return false;
    }
    matches!(
        def.opcode,
        Opcode::Iconst | Opcode::Iadd | Opcode::Isub | Opcode::Ishl
    )
}

/// S6：递归结构匹配一个 [`PatTerm`] 子树。
///
/// `PatTerm::Var(n)` 绑定叶变量；`PatTerm::Op{op,args}` 要求 `value` 由同 opcode 指令定义：
/// - 常规节点要求**同块、单 use**，匹配成功后记入 `internals` 以消除原指令；
/// - 低成本纯计算节点（`Iconst`/`Iadd`/`Isub`/`Ishl`）放宽为允许跨块或多-use 只读匹配
///   （不加入 `internals`，保留原指令供其他用户使用），提升寻址模式与偏移折叠覆盖率。
///
/// 命中的内部节点指令句柄写入 `internals`（整棵匹配成功后由调用方并入
/// consumed 集合——失败时不提交任何状态）。
#[allow(clippy::too_many_arguments)]
pub(super) fn match_pat_term(
    dfg: &DataFlowGraph,
    constants: Option<&ConstantPool>,
    use_lists: &UseLists,
    block: Block,
    value: Value,
    term: &PatTerm,
    leaves: &mut [Option<Value>],
    internals: &mut Vec<Inst>,
) -> bool {
    match term {
        PatTerm::Var(n) => {
            leaves[*n as usize] = Some(value);
            true
        }
        PatTerm::Const(expected) => {
            let Some(ValueDef::Inst(def_ii, 0)) = dfg.value_def(value).copied() else {
                return false;
            };
            let def = dfg.inst_data(def_ii);
            if def.opcode != Opcode::Iconst {
                return false;
            }
            let Some(cid) = def.immediates.first().and_then(|im| im.as_const()) else {
                return false;
            };
            let Some(bv) = constants.and_then(|pool| pool.bits(cid)) else {
                return false;
            };
            let matches = if *expected >= 0 {
                bv.bits == (*expected as u128)
            } else {
                let w = bv.width.clamp(1, 64);
                let shift = 64 - w;
                let sext = ((bv.bits as u64 as i64) << shift) >> shift;
                sext == *expected
            };
            if !matches {
                return false;
            }
            if def.block == block && use_lists.use_count(value) == 1 {
                internals.push(def_ii);
            }
            true
        }
        PatTerm::CaptureConst(_) => false,
        PatTerm::Op { op, args } => {
            let Some(ValueDef::Inst(def_ii, _)) = dfg.value_def(value).copied() else {
                return false;
            };
            let def = &dfg.inst_data(def_ii);
            if def.opcode != *op {
                return false;
            }
            let can_consume = def.block == block && use_lists.use_count(value) == 1;
            if !can_consume && !is_cheap_duplicable_node(def) {
                return false;
            }
            if def.operands.len() != args.len() {
                return false;
            }
            for (&operand, subterm) in def.operands.iter().zip(args.iter()) {
                if !match_pat_term(
                    dfg, constants, use_lists, block, operand, subterm, leaves, internals,
                ) {
                    return false;
                }
            }
            if can_consume {
                internals.push(def_ii);
            }
            true
        }
    }
}

/// 条件分支的条件值若由本块单 use 的整数比较定义，返回该比较指令；
/// 支持 `[lower.BrCmp]` 的 ISA 跳过它的常规 lowering，由终结序列直接比较跳转。
pub(super) fn fused_branch_compare_inst(
    dfg: &DataFlowGraph,
    block: Block,
    use_lists: &UseLists,
) -> Option<Inst> {
    if dfg.term_kind(block) != Some(crate::ir::TermKind::Branch) {
        return None;
    }
    let (cond_val, _, _, _, _) = dfg.term_branch(block)?;
    if use_lists.use_count(cond_val) != 1 {
        return None;
    }
    let Some(ValueDef::Inst(ii, 0)) = dfg.value_def(cond_val).copied() else {
        return None;
    };
    let cmp = dfg.inst_data(ii);
    (cmp.opcode == Opcode::Icmp
        && cmp.block == block
        && cmp.operands.len() == 2
        && matches!(cmp.immediates.first(), Some(Immediate::IntCC(_))))
    .then_some(ii)
}

impl<I: crate::machine::inst::MachineInst + 'static> crate::pipeline::compiler::CompileState<I> {
    /// 标记被 `[lower.BrCmp]` 融合的分支比较指令（跳过其常规 lowering）。
    pub(super) fn mark_fused_branch_compare(
        &mut self,
        block: Block,
        dfg: &DataFlowGraph,
        use_lists: &UseLists,
        min_bits: u32,
        consumed: &mut HashSet<Inst>,
    ) {
        let Some(cmp_ii) = fused_branch_compare_inst(dfg, block, use_lists) else {
            return;
        };
        let mut wide = false;
        for (i, &operand) in dfg.inst_data(cmp_ii).operands.iter().enumerate() {
            let ty = dfg.value_type(operand).unwrap_or(TypeId::VOID);
            let reg = self.get_or_alloc_xreg(operand, self.value_reg_class(ty));
            self.ctx.set_value_desc(reg, ty);
            if i == 0 {
                wide = self
                    .ctx
                    .desc_of(&reg)
                    .is_some_and(|d| u32::from(d.bits) >= min_bits);
            }
        }
        if wide {
            consumed.insert(cmp_ii);
        }
    }
}

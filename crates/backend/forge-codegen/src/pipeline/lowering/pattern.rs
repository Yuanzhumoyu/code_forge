//! 纯结构匹配：只读取 IR 并记录候选，是否提交由指令选择阶段决定。
use crate::machine::pattern::PatTerm;
use forge_ir::*;
use std::collections::HashSet;

/// S6：递归结构匹配一个 [`PatTerm`] 子树。
///
/// `PatTerm::Var(n)` 绑定叶变量；`PatTerm::Op{op,args}` 要求 `value` 由
/// **同块、单 use** 的同 opcode 指令定义（内部节点），其操作数逐一下沉。
/// 命中的内部节点指令句柄写入 `internals`（整棵匹配成功后由调用方并入
/// consumed 集合——失败时不提交任何状态）。
pub(super) fn match_pat_term(
    dfg: &DataFlowGraph,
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
        PatTerm::Op { op, args } => {
            let Some(ValueDef::Inst(def_ii, _)) = dfg.value_def(value).copied() else {
                return false;
            };
            let def = &dfg.inst_data(def_ii);
            if def.block != block || def.opcode != *op {
                return false;
            }
            // 内部节点强制单 use（否则融合会破坏其它使用点）
            if use_lists.use_count(value) != 1 {
                return false;
            }
            if def.operands.len() != args.len() {
                return false;
            }
            for (&operand, subterm) in def.operands.iter().zip(args.iter()) {
                if !match_pat_term(dfg, use_lists, block, operand, subterm, leaves, internals) {
                    return false;
                }
            }
            internals.push(def_ii);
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
                wide = self.ctx.desc_of(&reg).is_some_and(|d| d.bits >= 16);
            }
        }
        if wide {
            consumed.insert(cmp_ii);
        }
    }
}

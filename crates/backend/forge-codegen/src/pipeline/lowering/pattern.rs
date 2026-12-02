//! 纯结构匹配：只读取 IR 并记录候选，是否提交由指令选择阶段决定。
use crate::machine::pattern::PatTerm;
use forge_ir::*;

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

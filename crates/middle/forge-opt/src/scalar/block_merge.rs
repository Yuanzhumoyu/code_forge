//! 线性块合并：`A` 以无条件 `jmp B` 结束、`B` 只有唯一前驱 `A` 时，
//! 把 `A` 与 `B` 合并为一个块。
//!
//! 合并后 `B` 的块参数由 `A` 的跳转实参直接替换（唯一前驱 ⇒ 无并行拷贝）、
//! `B` 的指令按序搬进 `A`、`B` 的终结符成为 `A` 的新终结符。效果是消掉
//! 一连串只含无条件跳转的桥接块（循环体与交换序列常见），同时消除它们
//! 带来的块参数与复制指令。

use crate::{OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::*;

#[derive(Default)]
pub struct BlockMergePass;

impl BlockMergePass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for BlockMergePass {
    fn name(&self) -> &'static str {
        "block-merge"
    }

    fn description(&self) -> &'static str {
        "Merge a jump-only block with its unique-predecessor target block"
    }

    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        merge_linear_blocks(func)
    }
}

enum TermSnapshot {
    Jump(Block, Vec<Value>),
    Branch(Value, Block, Vec<Value>, Block, Vec<Value>),
    Ret(Vec<Value>),
    Unreachable,
}

fn snapshot_terminator(func: &Function, block: Block) -> Option<TermSnapshot> {
    match func.dfg.term_kind(block)? {
        TermKind::Jump => {
            let (target, args) = func.dfg.term_jump(block)?;
            Some(TermSnapshot::Jump(target, args.to_vec()))
        }
        TermKind::Branch => {
            let (cond, then_block, then_args, else_block, else_args) =
                func.dfg.term_branch(block)?;
            Some(TermSnapshot::Branch(
                cond,
                then_block,
                then_args.to_vec(),
                else_block,
                else_args.to_vec(),
            ))
        }
        TermKind::Return => Some(TermSnapshot::Ret(
            func.dfg.term_return_values(block)?.to_vec(),
        )),
        TermKind::Unreachable => Some(TermSnapshot::Unreachable),
        _ => None,
    }
}

fn write_terminator(func: &mut Function, block: Block, snap: TermSnapshot) {
    match snap {
        TermSnapshot::Jump(target, args) => func.jump(block, target, &args),
        TermSnapshot::Branch(cond, then_block, then_args, else_block, else_args) => {
            func.branch(block, cond, then_block, &then_args, else_block, &else_args);
        }
        TermSnapshot::Ret(values) => func.ret(block, &values),
        TermSnapshot::Unreachable => func.unreachable(block),
    }
}

pub fn merge_linear_blocks(func: &mut Function) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();
    let entry = func.entry();
    let block_count = func.dfg.block_count();
    let mut changed = true;
    while changed {
        changed = false;
        let preds = func.predecessors().clone();
        for bi in 0..block_count {
            let a = Block::new(bi as u32);
            let Some((b, args)) = func.dfg.term_jump(a) else {
                continue;
            };
            let args = args.to_vec();
            if a == b || b == entry {
                continue;
            }
            let Some(pred_list) = preds.get(b) else {
                continue;
            };
            if pred_list.len() != 1 || pred_list[0] != a {
                continue;
            }
            let params = func.dfg.block_param_values(b).to_vec();
            if params.len() != args.len() {
                continue;
            }
            if params
                .iter()
                .zip(&args)
                .any(|(&p, &v)| func.dfg.value_type(p) != func.dfg.value_type(v))
            {
                continue;
            }
            // 快照 B 的终结符（在替换块参数/拆除 B 之前），以及调试位置。
            let Some(b_loc) = func
                .dfg
                .block_terminator(b)
                .map(|t| func.dfg.inst_data(t).loc.clone())
            else {
                continue;
            };
            // 唯一前驱：B 的参数就是 A 跳转的实参，可直接 RAUW。
            for (&param, &arg) in params.iter().zip(&args) {
                func.replace_all_uses(param, arg);
            }
            let Some(snap) = snapshot_terminator(func, b) else {
                continue;
            };
            // 搬运指令：保留指令/结果句柄，只改归属块。
            let moved = std::mem::take(&mut func.dfg.block_mut(b).inst_order);
            for &inst in &moved {
                func.dfg.inst_mut(inst).block = a;
            }
            func.dfg.block_mut(a).inst_order.extend(moved);
            // 拆除 B：终结符墓碑化、参数全部移除；B 成为空 unreachable 块。
            func.unreachable(b);
            while !func.dfg.block_param_values(b).is_empty() {
                func.remove_block_param(b, 0);
            }
            write_terminator(func, a, snap);
            if let Some(term) = func.dfg.block_terminator(a) {
                func.dfg.inst_mut(term).loc = b_loc;
            }
            result.changed = true;
            changed = true;
            break;
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_jump_chain_and_replaces_block_params() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "x")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("merge", TypeContext::new(), sig);
        let (entry, p) = b.create_entry_block();
        let (mid, mp) = b.create_block_with_tys(&[TypeId::I64]);
        let tail = b.create_block();
        b.switch_to_block(entry);
        b.jump(mid, &[p[0]]);
        b.switch_to_block(mid);
        let v = b.iadd(mp[0], p[0]);
        b.jump(tail, &[]);
        b.switch_to_block(tail);
        b.ret(&[v]);
        let mut f = b.finish().unwrap();
        let r = merge_linear_blocks(&mut f).unwrap();
        assert!(r.changed);
        let entry_insts = &f.dfg.block(entry).inst_order;
        assert_eq!(entry_insts.len(), 1, "mid 的 iadd 应搬进入口块");
        assert_eq!(f.dfg.term_kind(entry), Some(TermKind::Return));
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }

    #[test]
    fn does_not_merge_join_block_with_two_predecessors() {
        let sig = FunctionSignature::new(&[(TypeId::BOOL, "c")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("no_merge", TypeContext::new(), sig);
        let (entry, p) = b.create_entry_block();
        let left = b.create_block();
        let right = b.create_block();
        let (join, jp) = b.create_block_with_tys(&[TypeId::I64]);
        b.switch_to_block(entry);
        b.branch(p[0], left, &[], right, &[]);
        b.switch_to_block(left);
        let a = b.const_int(1i64, TypeId::I64);
        b.jump(join, &[a]);
        b.switch_to_block(right);
        let c = b.const_int(2i64, TypeId::I64);
        b.jump(join, &[c]);
        b.switch_to_block(join);
        b.ret(&[jp[0]]);
        let mut f = b.finish().unwrap();
        let r = merge_linear_blocks(&mut f).unwrap();
        assert!(!r.changed);
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }
}

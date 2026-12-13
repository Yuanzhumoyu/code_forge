//! 比较指令布局：让单 use 的 Icmp 与其消费者（Select／终结分支）处于同一块。
//!
//! 后端树型匹配与 `[lower.BrCmp]` 要求比较结果单 use 且与消费者同块：
//! - `SplitSharedComparePass`：同一 Icmp 被同块多个 Select 共用（如交换对
//!   `select c,a,b` + `select c,b,a`）时，在每个 Select 前复制一条单 use 比较，
//!   原比较随后由 DCE 清除；每个 Select 都能独立融合。
//! - `SinkComparePass`：分支条件由前驱块的 Icmp 定义（空跳转桥接块）时，把该
//!   纯比较下沉到分支块首；原块变空后由后续 JumpThread 消除。

use crate::{OptimizationPass, PassResult};
use forge_ir::IrError;
use forge_ir::*;

#[derive(Default)]
pub struct SplitSharedComparePass;

impl SplitSharedComparePass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for SplitSharedComparePass {
    fn name(&self) -> &'static str {
        "split-shared-compare"
    }
    fn description(&self) -> &'static str {
        "Clone a shared Icmp per Select consumer so each compare has a single use"
    }
    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        split_shared_compares(func)
    }
}

pub fn split_shared_compares(func: &mut Function) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();
    let block_count = func.dfg.block_count();
    for bi in 0..block_count {
        let block = Block::new(bi as u32);
        let ids = func.dfg.block(block).inst_order.clone();
        for ii in ids {
            if func.dfg.inst_data(ii).is_tombstone() {
                continue;
            }
            let inst = func.dfg.inst_data(ii);
            if inst.opcode != Opcode::Icmp {
                continue;
            }
            let Some(&cond) = inst.results.first() else {
                continue;
            };
            let uses: Vec<(Inst, u32)> = func
                .use_lists
                .uses(cond)
                .map(|u| (u.user, u.operand_idx))
                .collect();
            if uses.len() < 2 {
                continue;
            }
            let all_selects = uses.iter().all(|&(user, idx)| {
                idx == 0
                    && func
                        .dfg
                        .inst_data_opt(user)
                        .is_some_and(|u| u.opcode == Opcode::Select && u.block == block)
            });
            if !all_selects {
                continue;
            }
            let orig = func.dfg.inst_data(ii).clone();
            let Some(result_ty) = orig.results.first().and_then(|v| func.dfg.value_type(*v)) else {
                continue;
            };
            let meta: smallvec::SmallVec<[forge_ir::ir::metadata::AttachedMetadata; 2]> =
                orig.metadata().iter().cloned().collect();
            let mut added = false;
            for (user, _) in uses {
                let clone = func.make_inst_with_meta_and_loc(
                    orig.opcode,
                    block,
                    orig.operands.clone(),
                    orig.immediates.clone(),
                    &[result_ty],
                    orig.flags,
                    orig.mem_flags,
                    meta.clone(),
                    orig.loc.clone(),
                );
                let clone_val = func.dfg.inst_data(clone).results[0];
                let pos = func
                    .dfg
                    .block(block)
                    .inst_order
                    .iter()
                    .position(|&x| x == user)
                    .ok_or_else(|| {
                        IrError::Internal("select user missing from block order".into())
                    })?;
                // make_inst 把克隆追加到块尾；挪到 Select 之前保证支配该使用。
                func.dfg.move_insts_to(block, pos, 1);
                func.dfg.inst_mut(user).operands[0] = clone_val;
                func.refresh_inst_uses(user);
                result.instructions_added += 1;
                added = true;
            }
            if added {
                if func.use_lists.use_count(cond) == 0 {
                    func.kill_inst(ii);
                    result.instructions_removed += 1;
                }
                result.changed = true;
            }
        }
    }
    Ok(result)
}

#[derive(Default)]
pub struct SinkComparePass;

impl SinkComparePass {
    pub fn new() -> Self {
        Self
    }
}

impl OptimizationPass for SinkComparePass {
    fn name(&self) -> &'static str {
        "sink-compare"
    }
    fn description(&self) -> &'static str {
        "Sink a single-use Icmp into the branch block that consumes it"
    }
    fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        sink_branch_compares(func)
    }
}

pub fn sink_branch_compares(func: &mut Function) -> Result<PassResult, IrError> {
    let mut result = PassResult::default();
    let block_count = func.dfg.block_count();
    let mut moves: Vec<(Inst, Block)> = Vec::new();
    {
        let dom = func.dominator_tree();
        for bi in 0..block_count {
            let block = Block::new(bi as u32);
            let Some((cond, _, _, _, _)) = func.dfg.term_branch(block) else {
                continue;
            };
            if func.use_lists.use_count(cond) != 1 {
                continue;
            }
            let Some(ValueDef::Inst(def_ii, 0)) = func.dfg.value_def(cond).copied() else {
                continue;
            };
            let inst = func.dfg.inst_data(def_ii);
            if inst.block == block || inst.opcode != Opcode::Icmp {
                continue;
            }
            let def_block = inst.block;
            if !dom.dominates(def_block, block) {
                continue;
            }
            let operands_dominate = inst.operands.iter().all(|&v| match func.dfg.value_def(v) {
                Some(ValueDef::Inst(i, _)) => dom.dominates(func.dfg.inst_data(*i).block, block),
                Some(ValueDef::Param(b, _)) => dom.dominates(*b, block),
                _ => true,
            });
            if operands_dominate {
                moves.push((def_ii, block));
            }
        }
    }
    let mut changed = false;
    for (def_ii, block) in moves {
        let def_block = func.dfg.inst_data(def_ii).block;
        let pos = func
            .dfg
            .block(def_block)
            .inst_order
            .iter()
            .position(|&x| x == def_ii);
        let Some(pos) = pos else { continue };
        func.dfg.block_mut(def_block).inst_order.remove(pos);
        func.dfg.inst_mut(def_ii).block = block;
        func.dfg.block_mut(block).inst_order.insert(0, def_ii);
        changed = true;
    }
    if changed {
        func.invalidate_analysis();
        result.changed = true;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_compare_is_cloned_per_select() {
        let sig = FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("split", TypeContext::new(), sig);
        let (entry, p) = b.create_entry_block();
        b.switch_to_block(entry);
        let c = b.icmp(IntCC::Ult, p[0], p[1]);
        let s1 = b.select(c, p[0], p[1]);
        let s2 = b.select(c, p[1], p[0]);
        let sum = b.iadd(s1, s2);
        b.ret(&[sum]);
        let mut f = b.finish().unwrap();
        let r = split_shared_compares(&mut f).unwrap();
        assert!(r.changed);
        assert_eq!(
            f.dfg
                .block(entry)
                .inst_order
                .iter()
                .filter(|&&i| f.dfg.inst_data(i).opcode == Opcode::Icmp)
                .count(),
            2,
            "one single-use compare per select; dead original removed"
        );
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }

    #[test]
    fn compare_sinks_into_branch_block() {
        let sig = FunctionSignature::new(
            &[
                (TypeId::I64, "a"),
                (TypeId::I64, "b"),
                (TypeId::BOOL, "cond"),
            ],
            &[TypeId::I64],
        );
        let mut b = FunctionBuilder::new("sink", TypeContext::new(), sig);
        let (entry, ep) = b.create_entry_block();
        let (cmp_blk, _) = b.create_block_with_tys(&[]);
        let (br_blk, _) = b.create_block_with_tys(&[]);
        let (yes, _) = b.create_block_with_tys(&[]);
        let (no, _) = b.create_block_with_tys(&[]);
        b.switch_to_block(entry);
        b.jump(cmp_blk, &[]);
        b.switch_to_block(cmp_blk);
        let c = b.icmp(IntCC::Ult, ep[0], ep[1]);
        b.jump(br_blk, &[]);
        b.switch_to_block(br_blk);
        b.branch(c, yes, &[], no, &[]);
        b.switch_to_block(yes);
        b.ret(&[ep[0]]);
        b.switch_to_block(no);
        b.ret(&[ep[1]]);
        let mut f = b.finish().unwrap();
        let r = sink_branch_compares(&mut f).unwrap();
        assert!(r.changed);
        let (cond, _, _, _, _) = f.dfg.term_branch(br_blk).unwrap();
        let ValueDef::Inst(ii, 0) = f.dfg.value_def(cond).copied().unwrap() else {
            panic!("branch cond must be an instruction");
        };
        assert_eq!(f.dfg.inst_data(ii).block, br_blk);
        assert!(f.dfg.block(cmp_blk).inst_order.is_empty());
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }
}

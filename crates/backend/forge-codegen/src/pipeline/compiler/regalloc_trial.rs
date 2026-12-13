//! 溢出时的 scratch 释放试分配（从 `state.rs` 拆出，保持管线文件规模棘轮）。
//!
//! 常规分配已产生溢出时，尝试把至少保留一个之外的通用 GPR scratch 视图并入
//! 可分配池重新分配：只有编辑数严格更少才采用。目标无关：FPR scratch、入口
//! 实参源、callee-saved 冲突的 scratch 一律不动；释放的视图原不在 ABI 可分配
//! 池，约定破坏集不含它，因此试分配的每个调用点都显式补 `RegClobber::All`。

use crate::pipeline::alloc_config::RegAllocConfig;
use crate::pipeline::alloc_result::AllocResult;
use crate::pipeline::regalloc_bt::BacktrackingAllocator;
use crate::{MachineInst, VCode};
use forge_ir::*;

pub(super) fn release_gpr_scratch<I: MachineInst + 'static>(
    allocator: &BacktrackingAllocator,
    fn_name: &str,
    vcode: &VCode<I>,
    config: &RegAllocConfig,
    inst_ops: &[smallvec::SmallVec<[crate::machine::lowering::OperandBind; 2]>],
    inst_clobbers: &[Vec<RegClobber>],
    result: AllocResult,
) -> AllocResult {
    if !result.spill_slots.iter().any(|s| s.is_some()) {
        return result;
    }
    let topology = config.topology.as_ref();
    let mut groups: Vec<(RegClass, Vec<PReg>)> = Vec::new();
    for &p in config.scratch_regs.iter() {
        if let Some((_, list)) = groups.iter_mut().find(|(c, _)| *c == p.class) {
            list.push(p);
        } else {
            groups.push((p.class, vec![p]));
        }
    }
    let orig_edits: usize = result.edits.iter().map(Vec::len).sum();
    let mut best: Option<(usize, AllocResult)> = None;
    for (_, group) in groups {
        // 至少保留一个同类 scratch 供 spill 编辑；释放单个候选重新分配。
        if group.len() < 2 {
            continue;
        }
        for candidate in group {
            if config
                .entry_arg_srcs
                .iter()
                .any(|s| topology.conflicts(*s, candidate))
                || config
                    .callee_saved
                    .iter()
                    .any(|&(c, n)| topology.conflicts(PReg::new(n, c), candidate))
            {
                continue;
            }
            let kept: Vec<PReg> = config
                .scratch_regs
                .iter()
                .copied()
                .filter(|p| *p != candidate)
                .collect();
            let mut trial_cfg = config.clone();
            trial_cfg.scratch_regs = std::sync::Arc::new(kept);
            let mut classes = (*config.classes).clone();
            if let Some(cc) = classes.get_mut(&candidate.class)
                && !cc.allocatable.contains(&candidate.num)
            {
                cc.allocatable.push(candidate.num);
            }
            trial_cfg.classes = std::sync::Arc::new(classes);
            trial_cfg.ranked_candidates =
                std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
            let mut trial_clobbers = inst_clobbers.to_vec();
            let mut gi = 0usize;
            for block in vcode.blocks() {
                for inst in &block.instructions {
                    if inst.is_call()
                        && let Some(slot) = trial_clobbers.get_mut(gi)
                        && !slot.iter().any(|c| topology.conflicts(c.reg(), candidate))
                    {
                        slot.push(RegClobber::All(candidate));
                    }
                    gi += 1;
                }
            }
            if let Ok(trial) =
                allocator.allocate_named(fn_name, vcode, &trial_cfg, inst_ops, &trial_clobbers)
            {
                let trial_edits: usize = trial.edits.iter().map(Vec::len).sum();
                if trial_edits < orig_edits && best.as_ref().is_none_or(|(e, _)| trial_edits < *e) {
                    best = Some((trial_edits, trial));
                }
            }
        }
    }
    if let Some((_, trial)) = best {
        return trial;
    }
    result
}

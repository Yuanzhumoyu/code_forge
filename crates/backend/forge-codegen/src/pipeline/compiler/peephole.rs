//! 机器级 VCode 死定义与自拷贝消除（从 `compiler/state.rs` 外提）。
use super::state::CompileState;
use crate::MachineInst;
use crate::machine::inst::{EffectKind, OperandRole};
use forge_ir::XReg;
use std::collections::HashSet;

impl<I: MachineInst + 'static> CompileState<I> {
    /// O0 轻量单趟死常量物化消除：仅删除**零输入（无 `Use` 绑定）、纯定义且无人读**的
    /// 常量装载指令（指令选择期将 `Iconst` 折叠进立即数操作数后的死副产物，如 `movabs`）。
    /// 不迭代不动点，也不删除任何带输入操作数的用户计算链，严格保持 O0 调试语义与单趟 O(N) 吞吐。
    pub(super) fn eliminate_dead_const_defs(&mut self) -> usize {
        self.eliminate_dead_defs_impl(true)
    }

    /// 删除无人读的纯值定义及纯虚拟自拷贝，迭代至不动点并同步重建 `inst_ops`/`inst_clobbers`。
    pub(super) fn eliminate_dead_pure_defs(&mut self) -> usize {
        self.eliminate_dead_defs_impl(false)
    }

    fn eliminate_dead_defs_impl(&mut self, const_only: bool) -> usize {
        // 旁表必须与指令逐条对齐；不一致就不做（不拿不确定的索引关系冒险）。
        if self.inst_ops.len() != self.vcode.num_insts()
            || self.inst_clobbers.len() != self.vcode.num_insts()
        {
            return 0;
        }
        let mut removed_total = 0usize;
        loop {
            // ① 收集被读的 vreg（Use + 形状表标记为读的 InOut Def）。
            let mut used: HashSet<XReg> = HashSet::new();
            {
                let mut gi = 0usize;
                for block in self.vcode.blocks() {
                    for inst in &block.instructions {
                        if let Some(binds) = self.inst_ops.get(gi) {
                            let shape = inst.operands();
                            for b in binds {
                                let inbound = b.role == OperandRole::Def
                                    && shape
                                        .iter()
                                        .any(|o| o.field == b.field && o.role == OperandRole::Use);
                                if b.role == OperandRole::Use || inbound {
                                    used.insert(b.vreg);
                                }
                            }
                        }
                        gi += 1;
                    }
                }
            }

            // ② 按块反向追踪条件标志位活跃性（`flags_needed`），逐指令判定保留/删除。
            let mut keep: Vec<bool> = vec![true; self.inst_ops.len()];
            {
                let mut gi = 0usize;
                for block in self.vcode.blocks() {
                    let block_start = gi;
                    let len = block.instructions.len();
                    let mut flags_needed = false;
                    for idx in (0..len).rev() {
                        let inst = &block.instructions[idx];
                        let cur_gi = block_start + idx;
                        if self.is_dead_pure_def(inst, cur_gi, &used, flags_needed, const_only) {
                            keep[cur_gi] = false;
                        } else {
                            if inst.defs_flags() {
                                flags_needed = false;
                            }
                            if inst.uses_flags() {
                                flags_needed = true;
                            }
                        }
                    }
                    gi += len;
                }
            }
            let removed = keep.iter().filter(|k| !**k).count();
            if removed == 0 {
                return removed_total;
            }

            // ③ 同步重建 instructions / inst_locations / inst_ops / inst_clobbers。
            let mut old_ops = std::mem::take(&mut self.inst_ops);
            let mut old_clobbers = std::mem::take(&mut self.inst_clobbers);
            let mut new_ops = Vec::with_capacity(old_ops.len());
            let mut new_clobbers = Vec::with_capacity(old_clobbers.len());
            let mut gi = 0usize;
            for block in self.vcode.blocks_mut() {
                let insts = std::mem::take(&mut block.instructions);
                let locs = std::mem::take(&mut block.inst_locations);
                let mut new_insts = Vec::with_capacity(insts.len());
                let mut new_locs = Vec::with_capacity(locs.len());
                for (idx, inst) in insts.into_iter().enumerate() {
                    if keep[gi] {
                        new_insts.push(inst);
                        if let Some(loc) = locs.get(idx) {
                            new_locs.push(loc.clone());
                        }
                        new_ops.push(std::mem::take(&mut old_ops[gi]));
                        new_clobbers.push(std::mem::take(&mut old_clobbers[gi]));
                    }
                    gi += 1;
                }
                block.instructions = new_insts;
                block.inst_locations = new_locs;
            }
            self.inst_ops = new_ops;
            self.inst_clobbers = new_clobbers;
            removed_total += removed;
            if const_only {
                return removed_total;
            }
        }
    }

    /// 单条指令是否是"无人读的纯值定义"或无副作用自拷贝。
    fn is_dead_pure_def(
        &self,
        inst: &I,
        gi: usize,
        used: &HashSet<XReg>,
        flags_needed: bool,
        const_only: bool,
    ) -> bool {
        if inst.has_side_effects() || !inst.clobbers().is_empty() {
            return false;
        }
        if !inst.effects().iter().all(|e| matches!(e, EffectKind::Pure)) {
            return false;
        }
        let Some(binds) = self.inst_ops.get(gi) else {
            return false;
        };
        if !const_only
            && !(inst.defs_flags() && flags_needed)
            && inst.is_move().is_some()
            && binds
                .iter()
                .find(|b| b.role == OperandRole::Def)
                .zip(binds.iter().find(|b| b.role == OperandRole::Use))
                .is_some_and(|(d, u)| d.vreg == u.vreg)
        {
            return true;
        }
        if inst.defs_flags() && flags_needed {
            return false;
        }
        let shape = inst.operands();
        let mut defs = 0usize;
        for b in binds {
            if b.role != OperandRole::Def {
                if const_only {
                    return false;
                }
                continue;
            }
            defs += 1;
            let has_in_role = shape
                .iter()
                .any(|o| o.field == b.field && o.role == OperandRole::Use);
            if const_only && has_in_role {
                return false;
            }
            let settable = shape.iter().any(|o| o.field == b.field && o.settable);
            if !settable || used.contains(&b.vreg) {
                return false;
            }
        }
        defs > 0
    }
}

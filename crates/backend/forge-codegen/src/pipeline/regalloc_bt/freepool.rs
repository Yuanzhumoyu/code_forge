//! 从目标合法候选中选择当前无冲突的视图。暂时受其它别名占用的候选不能被永久丢弃。
use super::state::BtState;
use crate::pipeline::alloc_config::RegAllocConfig;
use forge_ir::*;
use std::cmp::Reverse;
use std::sync::Arc;

/// 空闲选择和驱逐共用目标的保留规则，不按类别、编码号或宿主指针宽度推断别名。
fn unreserved(config: &RegAllocConfig, preg: PReg) -> bool {
    !config
        .sp_reg
        .into_iter()
        .chain(config.fp_reg)
        .chain(config.scratch_regs.iter().copied())
        .any(|reserved| config.topology.conflicts(reserved, preg))
}

impl BtState<'_> {
    pub(super) fn is_candidate(&self, preg: PReg) -> bool {
        unreserved(self.config, preg)
    }

    pub(super) fn pop_free(&mut self, class: RegClass) -> Option<PReg> {
        self.pop_free_avoiding(class, &[])
    }

    pub(super) fn pop_free_avoiding(&mut self, class: RegClass, avoid: &[PReg]) -> Option<PReg> {
        let config = self.config;
        if let std::collections::hash_map::Entry::Vacant(slot) = self.free_candidates.entry(class) {
            // 配置在本次分配内不可变。原先每个虚拟寄存器都重算完整保留关系，
            // 现在只为实际出现的类排序一次。布尔偏好和编码号均取降序，与原 max 规则一致。
            //
            // 顺序只取决于机器类表、保留寄存器与**本约定的** callee-saved 集合；
            // 后两者相同即可跨函数复用，缓存由请求持有（跨派生请求共享）。
            let mut callee_saved = config.callee_saved.clone();
            callee_saved.sort_unstable();
            let key = (class, config.is_leaf, callee_saved);
            let ranked = {
                let mut cache = config
                    .ranked_candidates
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                match cache.get(&key) {
                    Some(ranked) => Arc::clone(ranked),
                    None => {
                        let mut ranked: Vec<_> = config
                            .classes
                            .get(&class)?
                            .allocatable
                            .iter()
                            .copied()
                            .map(|n| PReg::new(n, class))
                            .filter(|p| unreserved(config, *p))
                            .collect();
                        ranked.sort_by_cached_key(|p| {
                            let saved = config
                                .callee_saved
                                .iter()
                                .any(|&(c, n)| config.topology.preserves(PReg::new(n, c), *p));
                            // 叶子优先 caller-saved（`saved == false` 排在前），其它保持
                            // callee-saved 优先；组内仍是高编码号优先。
                            let keep_saved_late = if config.is_leaf {
                                u8::from(saved)
                            } else {
                                u8::from(!saved)
                            };
                            (keep_saved_late, Reverse(p.num))
                        });
                        let ranked = Arc::new(ranked);
                        cache.insert(key, Arc::clone(&ranked));
                        ranked
                    }
                }
            };
            slot.insert(ranked);
        }
        // 只缓存顺序，不弹出或禁用任何视图：占用、clobber 和入口约束每次按当前状态判断。
        self.free_candidates[&class].iter().copied().find(|p| {
            !avoid.iter().any(|a| config.topology.conflicts(*a, *p)) && !self.phys_conflicts(*p)
        })
    }
}

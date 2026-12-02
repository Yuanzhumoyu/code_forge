//! 探测前的短暂保存区。活值来自真实入口，搬运候选来自机器拓扑与 SP 访存能力；
//! 不按寄存器名字、类别或宿主指针宽度决定保存谁。
use super::{frame::SpillLayout, saved_registers::SavedRegisters, stack::StackBase};
use forge_ir::{IrError, PReg, RegTopology};

/// 探测调用前的栈契约。budget 已扣除调用指令自身的压栈量。
#[derive(Clone, Copy)]
pub struct ProbeStack {
    pub reg: PReg,
    pub entry: StackBase,
    pub call: StackBase,
    pub budget: u32,
}

pub struct ProbePreservation {
    pub saved: SavedRegisters,
    /// 调用前实际下降量，含尾部对齐填充；返回后必须全部释放。
    pub depth: u32,
}

impl ProbePreservation {
    /// 选择能覆盖完整入口值的物理视图。恢复写入若会影响另一个入口值，候选
    /// 也必须完整保存该值；例如写低位清零高位时，自动选择真实存在的宽视图。
    /// transfers 是可替代的精确宽度搬运契约，同一物理视图可以出现多次。
    /// encodable 可能在回溯中被多次调用，只能检查或暂存结果，不能向最终 sink
    /// 发布字节；返回成功的最后一次调用对应最终计划。这里只求可行解，不保证最小帧。
    pub fn plan(
        topology: &RegTopology,
        live: &[PReg],
        writes: &[PReg],
        stack: ProbeStack,
        transfers: impl IntoIterator<Item = (PReg, SpillLayout)>,
        mut encodable: impl FnMut(&Self) -> Result<(), IrError>,
    ) -> Result<Self, IrError> {
        let invalid = |text: &str| IrError::Semantic(format!("stack probe preservation: {text}"));
        for &reg in live.iter().chain(writes).chain(std::iter::once(&stack.reg)) {
            if topology.get(reg).is_none() {
                return Err(invalid("undeclared physical view"));
            }
        }
        let mut required: Vec<_> = live
            .iter()
            .copied()
            .filter(|&r| {
                writes.iter().any(|&w| {
                    topology
                        .require(w)
                        .write
                        .intersects(topology.require(r).value)
                })
            })
            .collect();
        required.sort_by_key(|r| (r.class, r.num));
        required.dedup();
        let mut candidates = Vec::new();
        for (reg, layout) in transfers {
            let storage = topology
                .get(reg)
                .ok_or_else(|| invalid("undeclared transfer view"))?;
            let layout = layout.validate(reg.class.bytes())?;
            if layout.size != u32::from(reg.class.bytes())
                || storage.write.intersects(topology.require(stack.reg).value)
                || !required
                    .iter()
                    .any(|&r| storage.value.contains(topology.require(r).value))
                || live.iter().any(|&r| {
                    let value = topology.require(r).value;
                    storage.write.intersects(value) && !storage.value.contains(value)
                })
            {
                continue;
            }
            candidates.push((reg, layout));
        }
        // 同一视图的多种模板是替代关系，不能合并其对齐要求。窄视图先尝试，
        // 失败后回溯宽视图、其它对齐与槽顺序，避免一次贪心选择排除可行后端。
        candidates.sort_by_key(|(r, l)| (l.size, l.align, r.class, r.num));
        candidates.dedup();
        if required
            .iter()
            .any(|&r| !candidates.iter().any(|(p, _)| topology.preserves(*p, r)))
        {
            return Err(invalid(
                "no complete SP transfer for clobbered entry values",
            ));
        }
        // 即使无需保存，也必须验证 helper 的入口余数能否由固定减栈实现。
        let mut search = Search {
            topology,
            candidates: &candidates,
            stack,
            encodable: &mut encodable,
            error: invalid("no complete SP transfer for clobbered entry values"),
        };
        match search.find(&required, &mut Vec::new()) {
            Some(plan) => Ok(plan),
            None => Err(search.error),
        }
    }
}

struct Search<'a, F> {
    topology: &'a RegTopology,
    candidates: &'a [(PReg, SpillLayout)],
    stack: ProbeStack,
    encodable: &'a mut F,
    error: IrError,
}

impl<F: FnMut(&ProbePreservation) -> Result<(), IrError>> Search<'_, F> {
    fn layout(&self, selected: &[(PReg, SpillLayout)]) -> Result<ProbePreservation, IrError> {
        let saved = SavedRegisters::layout(
            selected.iter().map(|(r, _)| *r),
            self.topology,
            0,
            self.stack.entry,
            |r| Ok(selected.iter().find(|(p, _)| *p == r).unwrap().1.align),
        )?;
        let depth = self
            .stack
            .entry
            .depth_for(u64::from(saved.depth()), self.stack.call)?;
        if depth > self.stack.budget {
            return Err(IrError::Semantic(
                "stack probe preservation: temporary stack exceeds unprobed budget".into(),
            ));
        }
        Ok(ProbePreservation { saved, depth })
    }

    fn find(
        &mut self,
        required: &[PReg],
        selected: &mut Vec<(PReg, SpillLayout)>,
    ) -> Option<ProbePreservation> {
        let plan = match self.layout(selected) {
            Ok(plan) => plan,
            Err(error) => {
                self.error = error;
                return None;
            }
        };
        if required.is_empty() {
            // 实际位移必须在最终减栈量确定后验证；零位移可编码并不代表槽可达。
            return match (self.encodable)(&plan) {
                Ok(()) => Some(plan),
                Err(error) => {
                    self.error = error;
                    None
                }
            };
        }
        let available = |reg| {
            selected
                .iter()
                .all(|(s, _)| !self.topology.conflicts(*s, reg))
        };
        if required.iter().any(|&r| {
            !self
                .candidates
                .iter()
                .any(|(p, _)| available(*p) && self.topology.preserves(*p, r))
        }) {
            return None;
        }
        for index in 0..self.candidates.len() {
            let (reg, layout) = self.candidates[index];
            if selected
                .iter()
                .any(|(s, _)| self.topology.conflicts(*s, reg))
                || !required.iter().any(|&r| self.topology.preserves(reg, r))
            {
                continue;
            }
            let remaining: Vec<_> = required
                .iter()
                .copied()
                .filter(|&r| !self.topology.preserves(reg, r))
                .collect();
            selected.push((reg, layout));
            let result = self.find(&remaining, selected);
            selected.pop();
            if result.is_some() {
                return result;
            }
        }
        None
    }
}

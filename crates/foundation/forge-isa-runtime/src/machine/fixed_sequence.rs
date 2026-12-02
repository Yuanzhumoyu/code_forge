//! 固定物理寄存器序列在分配后连续编码，链接松弛不能被 spill 或 reload 拆开。
//!
//! 此结构只承载已经确定物理落点的子指令；虚拟输入与输出应在序列外搬运。
//! 子指令私有且不可改写，边界操作数、效果和破坏集因此不会随调用方修改漂移。
//! 局部分支只使用受检的子指令边界，不能跳到片段外或借用函数块编号。
use super::inst::{EffectKind, InstOperand, MachineInst, OperandConstraint, OperandRole};
use forge_ir::{IrError, PReg, RegClobber};
use smallvec::SmallVec;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FixedSequence<I> {
    insts: Vec<I>,
    branches: Vec<[usize; 2]>,
    uses: Vec<PReg>,
    defs: Vec<PReg>,
    clobbers: Vec<RegClobber>,
    call_clobbers: Option<Vec<RegClobber>>,
}

impl<I> FixedSequence<I> {
    /// 纯汇编编码也可以遍历子指令，无需目标机器或寄存器分配接口。
    pub fn instructions(&self) -> &[I] {
        &self.insts
    }

    /// 每项为 [分支子指令索引, 目标边界索引]；末尾边界允许正常退出序列。
    pub fn branches(&self) -> &[[usize; 2]] {
        &self.branches
    }
}

impl<I: MachineInst> FixedSequence<I> {
    /// 辅助调用必须声明实际被调方的破坏集；空集合表示明确的完全保存契约。
    /// 不能用外层函数的 ABI 替代，也不能将调用的普通隐式写当作完整 ABI。
    pub fn new(
        insts: Vec<I>,
        call_clobbers: Option<Vec<RegClobber>>,
        branches: Vec<[usize; 2]>,
    ) -> Result<Self, IrError> {
        if insts.is_empty() {
            return Err(IrError::Semantic("固定编码序列不能为空".into()));
        }
        let calls = insts.iter().any(MachineInst::is_call);
        if calls != call_clobbers.is_some() {
            return Err(IrError::Semantic(
                "固定编码序列中的调用必须显式给出被调方破坏集；无调用序列不能声明它".into(),
            ));
        }
        let mut sources = Vec::new();
        for &[from, to] in &branches {
            if from >= insts.len()
                || to > insts.len()
                || sources.contains(&from)
                || !insts[from].is_branch()
                || insts[from].branch_targets().len() != 1
            {
                return Err(IrError::Semantic(
                    "固定编码序列的局部分支范围、目标或来源无效".into(),
                ));
            }
            sources.push(from);
        }
        let mut uses = Vec::new();
        let mut defs = Vec::new();
        let mut clobbers = Vec::new();
        for (index, inst) in insts.iter().enumerate() {
            if inst.is_branch() && !sources.contains(&index)
                || inst.is_ret()
                || inst.encoded_sequence().is_some()
            {
                return Err(IrError::Semantic(
                    "固定编码序列不能包含未声明的控制流终结或嵌套序列".into(),
                ));
            }
            // 只消除同一完整视图的内部依赖。不同类别或编号的别名保守保留为输入，
            // 实际写入影响仍由目标拓扑解释 RegClobber::All，不能假定窄写保留高位。
            let operands = inst.operands();
            for operand in operands.iter().filter(|o| o.role == OperandRole::Use) {
                let reg = physical(inst, operand)?;
                // 局部分支可能跳过定义；此时保守保留全部读取依赖，不能用线性
                // 扫描误判值已初始化。物理破坏集仍覆盖每条可能执行的定义。
                if (branches.is_empty() && !defs.contains(&reg) || !branches.is_empty())
                    && !uses.contains(&reg)
                {
                    uses.push(reg);
                }
            }
            for operand in operands.iter().filter(|o| o.role == OperandRole::Def) {
                let reg = physical(inst, operand)?;
                if !defs.contains(&reg) {
                    defs.push(reg);
                }
                let clobber = RegClobber::All(reg);
                if !clobbers.contains(&clobber) {
                    clobbers.push(clobber);
                }
            }
            for &clobber in inst.clobbers() {
                if !clobbers.contains(&clobber) {
                    clobbers.push(clobber);
                }
            }
        }
        if uses.len() + defs.len() > usize::from(u8::MAX) + 1 {
            return Err(IrError::Semantic(
                "固定编码序列的边界操作数超出字段编号空间".into(),
            ));
        }
        Ok(Self {
            insts,
            branches,
            uses,
            defs,
            clobbers,
            call_clobbers,
        })
    }

    /// 所有边界操作数都是固定身份，只有序列外的搬运参与虚拟值分配。
    pub fn operands(&self) -> SmallVec<[InstOperand; 4]> {
        self.uses
            .iter()
            .map(|r| (r, OperandRole::Use))
            .chain(self.defs.iter().map(|r| (r, OperandRole::Def)))
            .enumerate()
            .map(|(field, (&reg, role))| InstOperand {
                field: field as u8,
                slot: Some(reg.num),
                class: Some(reg.class),
                constraint: OperandConstraint::Fixed(reg),
                role,
                settable: false,
            })
            .collect()
    }

    pub fn effects(&self) -> SmallVec<[EffectKind; 2]> {
        let mut effects = SmallVec::new();
        for effect in self.insts.iter().flat_map(MachineInst::effects) {
            if !effects.contains(&effect) {
                effects.push(effect);
            }
        }
        effects
    }

    pub fn clobbers(&self) -> &[RegClobber] {
        &self.clobbers
    }
    pub fn call_clobbers(&self) -> Option<&[RegClobber]> {
        self.call_clobbers.as_deref()
    }
    pub fn is_call(&self) -> bool {
        self.call_clobbers.is_some()
    }
    pub fn has_side_effects(&self) -> bool {
        self.effects().iter().any(EffectKind::has_side_effects)
            || self.insts.iter().any(MachineInst::has_side_effects)
    }
}

fn physical<I: MachineInst>(inst: &I, operand: &InstOperand) -> Result<PReg, IrError> {
    inst.reg_field_physical(usize::from(operand.field))
        .ok_or_else(|| IrError::Semantic("固定编码序列的操作数缺少完整物理身份".into()))
}

#[cfg(test)]
mod tests;

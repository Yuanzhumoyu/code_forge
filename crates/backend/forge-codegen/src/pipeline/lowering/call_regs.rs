//! 调用展开中的固定参数和返回落点不能被溢出 reload 临时寄存器覆盖。
use crate::machine::inst::{MachineInst, OperandRole};
use crate::machine::lowering::InstPacket;
use crate::pipeline::compiler::CompileState;
use forge_ir::{IrError, PReg};
use std::collections::HashMap;

fn fixed_regs<I: MachineInst>(
    packet: &InstPacket<I>,
    index: usize,
    role: OperandRole,
) -> Result<Vec<PReg>, IrError> {
    let mi = &packet.insts[index];
    let mut regs = Vec::new();
    for operand in mi.operands() {
        if operand.role == role
            && operand.slot.is_some()
            && !packet.inst_ops[index]
                .iter()
                .any(|bind| bind.field == operand.field)
        {
            let reg = mi
                .reg_field_physical(usize::from(operand.field))
                .ok_or_else(|| {
                    IrError::Semantic(format!(
                        "调用展开第 {index} 条指令字段 {} 缺少完整物理寄存器身份",
                        operand.field
                    ))
                })?;
            if !regs.contains(&reg) {
                regs.push(reg);
            }
        }
    }
    Ok(regs)
}

fn protect<I: MachineInst>(
    packet: &InstPacket<I>,
    base: usize,
    protected: &mut HashMap<usize, Vec<PReg>>,
) -> Result<(), IrError> {
    if packet.insts.len() != packet.inst_ops.len() {
        return Err(IrError::Semantic(
            "调用展开指令与寄存器绑定表长度不一致".into(),
        ));
    }
    if !packet.insts.iter().any(|mi| mi.is_call()) {
        return Ok(());
    }
    let mut pending = Vec::new();
    // 固定 ABI 参数从搬入起直到 call 都存活；XReg 绑定由常规活跃区间处理。
    for (index, mi) in packet.insts.iter().enumerate() {
        protected
            .entry(base + index)
            .or_default()
            .extend_from_slice(&pending);
        if mi.is_call() {
            pending.clear();
            continue;
        }
        pending.extend(fixed_regs(packet, index, OperandRole::Def)?);
    }
    pending.clear();
    // 反向扫返回搬出，保护还没有被捕获的固定物理源；各调用独立划界。
    for index in (0..packet.insts.len()).rev() {
        if packet.insts[index].is_call() {
            pending.clear();
            continue;
        }
        protected
            .entry(base + index)
            .or_default()
            .extend_from_slice(&pending);
        pending.extend(fixed_regs(packet, index, OperandRole::Use)?);
    }
    Ok(())
}

impl<I: MachineInst + 'static> CompileState<I> {
    pub(super) fn protect_call_registers(&mut self, packet: &InstPacket<I>) -> Result<(), IrError> {
        protect(packet, self.inst_ops.len(), &mut self.protected_regs)
    }
}

#[cfg(test)]
mod tests;

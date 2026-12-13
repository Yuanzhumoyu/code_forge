//! 零成本值恒等：同寄存器位模式重解释（Bitcast / 同宽 Ptrtoint·Inttoptr）直接复用
//! 源虚拟寄存器，不发射机器搬移指令。

use super::*;

impl<I: crate::machine::inst::MachineInst + 'static> CompileState<I> {
    /// 若本指令只是同池同宽的位模式重解释，把结果值映射到源 XReg 并返回 `true`
    /// （调用方跳过指令选择）。后布局块中的定义可能已有前向使用：已有身份时发普通
    /// 搬移，不能重绑成源寄存器，使此前使用者变成永远没有定义的值。
    pub(super) fn try_zero_cost_alias(
        &mut self,
        inst: &Instruction,
        args: &smallvec::SmallVec<[XReg; 8]>,
        dfg: &DataFlowGraph,
    ) -> Result<bool, IrError> {
        let (Some(&src), Some(&dst), Some(&reg)) =
            (inst.operands.first(), inst.results.first(), args.first())
        else {
            return Ok(false);
        };
        let (Some(src_ty), Some(dst_ty), Some(store)) = (
            dfg.value_type(src),
            dfg.value_type(dst),
            self.ctx.type_store.as_ref(),
        ) else {
            return Ok(false);
        };
        let pool_bits = u64::from(self.ctx.value_gpr_class.bits());
        let compatible = match inst.opcode {
            Opcode::Bitcast => {
                store.size_bytes(src_ty) == store.size_bytes(dst_ty)
                    && u64::from(store.size_bytes(dst_ty)) * 8 <= pool_bits
                    && self.ctx.reg_class_for(&src_ty).is_int()
                    && self.ctx.reg_class_for(&dst_ty).is_int()
            }
            Opcode::Uextend => {
                // x86 的 Icmp/Fcmp 规则先清零整个 64 位目标寄存器再写 setcc
                // 低字节，结果天然是零扩展的 0/1；从它们直接 uextend 到更宽
                // 整数就是同一个寄存器值，无需 mov+and 规范化。
                let (Some(src_bits), Some(dst_bits)) =
                    (store.scalar_bits(src_ty), store.scalar_bits(dst_ty))
                else {
                    return Ok(false);
                };
                let produced_by_compare = matches!(
                    dfg.value_def(src),
                    Some(ValueDef::Inst(id, 0))
                        if matches!(dfg.inst_data(*id).opcode, Opcode::Icmp | Opcode::Fcmp)
                );
                produced_by_compare
                    && src_bits == 1
                    && dst_bits > 1
                    && u64::from(dst_bits) <= pool_bits
                    && self.ctx.reg_class_for(&dst_ty).is_int()
            }
            Opcode::Ptrtoint | Opcode::Inttoptr => {
                let (Some(src_bits), Some(dst_bits)) =
                    (store.scalar_bits(src_ty), store.scalar_bits(dst_ty))
                else {
                    return Ok(false);
                };
                src_bits == dst_bits
                    && src_bits > 0
                    && u64::from(src_bits) <= pool_bits
                    && self.ctx.reg_class_for(&src_ty).is_int()
                    && self.ctx.reg_class_for(&dst_ty).is_int()
            }
            _ => false,
        };
        if !compatible {
            return Ok(false);
        }
        if let Some(existing) = self.value_to_xreg.get(dst).copied() {
            if existing != reg {
                self.push_move(existing, reg, self.ctx.value_gpr_class)?;
            }
            self.ctx.set_value_desc(existing, dst_ty);
        } else {
            self.value_to_xreg.insert(dst, reg);
            self.ctx.set_value_desc(reg, dst_ty);
        }
        Ok(true)
    }
}

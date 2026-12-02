//! 浮点存储格式可宽于整数值寄存器；常量与位重解释共用私有对象交换完整位模式。
//! 对齐、字节数、端序及后续整数拆肢来自目标类型和机器容量，不按 ISA 名称选择。
use super::emit::Emit;
use super::{ChangeSet, IrSize};
use forge_ir::*;

pub(super) fn needed(f: &Function, carrier_bits: u32) -> bool {
    f.dfg
        .insts()
        .any(|(_, inst)| requires(f, inst, carrier_bits))
}

fn requires(f: &Function, inst: &Instruction, carrier_bits: u32) -> bool {
    if inst.is_tombstone() || !matches!(inst.opcode, Opcode::Fconst | Opcode::Bitcast) {
        return false;
    }
    let store = f.types.borrow();
    inst.operands
        .iter()
        .chain(inst.results.iter())
        .any(|value| {
            f.dfg.value_type(*value).is_some_and(|ty| {
                store.is_float(ty)
                    && store
                        .scalar_bits(ty)
                        .is_some_and(|bits| bits > carrier_bits)
            })
        })
}

pub(super) fn expand(f: &mut Function, carrier_bits: u32) -> Result<ChangeSet, IrError> {
    let before = IrSize::of(f);
    let jobs: Vec<_> = f
        .dfg
        .insts()
        .filter(|(_, inst)| requires(f, inst, carrier_bits))
        .map(|(id, _)| id)
        .collect();
    for at in jobs {
        let inst = f.dfg.inst_data(at).clone();
        let [output] = inst.results.as_slice() else {
            return Err(IrError::Semantic(
                "float bit materialization requires one result".into(),
            ));
        };
        let to = f
            .dfg
            .value_type(*output)
            .ok_or_else(|| IrError::Semantic("untyped float bit result".into()))?;
        let mut emit = Emit::before(f, at);
        let input = if inst.opcode == Opcode::Fconst {
            let constant = inst
                .immediates
                .first()
                .and_then(Immediate::as_const)
                .ok_or_else(|| {
                    IrError::Semantic("float constant lacks its exact bit pattern".into())
                })?;
            let bits = emit.f.constants.as_big(constant).ok_or_else(|| {
                IrError::Semantic("float constant lacks a bit representation".into())
            })?;
            let width = emit
                .f
                .types
                .scalar_bits(to)
                .ok_or_else(|| IrError::Semantic("float constant is not scalar".into()))?;
            let integer = emit.f.types.int_ty(width);
            emit.big(bits, integer)
        } else {
            let [input] = inst.operands.as_slice() else {
                return Err(IrError::Semantic(
                    "bit reinterpretation requires one operand".into(),
                ));
            };
            let from = emit
                .f
                .dfg
                .value_type(*input)
                .ok_or_else(|| IrError::Semantic("untyped bit input".into()))?;
            if emit.f.types.scalar_bits(from) != emit.f.types.scalar_bits(to) {
                return Err(IrError::Semantic(
                    "bit reinterpretation changed scalar width".into(),
                ));
            }
            *input
        };
        let value = emit.reinterpret(input, to);
        emit.f.replace_all_uses(*output, value);
        emit.f.tombstone_inst(at);
    }
    Ok(IrSize::of(f).delta_to(before, false))
}

#[cfg(test)]
mod tests;

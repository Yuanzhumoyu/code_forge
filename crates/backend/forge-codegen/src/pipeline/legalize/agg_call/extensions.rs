//! 寄存器整数扩展是调用计划的义务；先成为完整 SSA 值，再复用普通物理搬运。
use crate::IrError;
use forge_abi::{Extension, Placement};
use forge_ir::*;

pub(crate) fn expand(
    func: &mut Function,
    edges: &super::super::plan::AbiEdges,
) -> Result<(), IrError> {
    let calls: Vec<_> = func
        .dfg
        .blocks()
        .flat_map(|(_, block)| block.inst_order.iter().copied())
        .filter(|id| edges.call_plans.contains_key(*id))
        .collect();
    for id in calls {
        let block = func.dfg.inst_data(id).block;
        let tail = func.dfg.block(block).inst_order.len();
        let skip = usize::from(func.dfg.inst_data(id).opcode == Opcode::CallIndirect);
        let sret = super::sret_parameter_count(edges, id)?;
        for (index, arg) in edges.call_plans[id].args.iter().enumerate() {
            let Placement::Reg { reg, ext, .. } = &arg.place else {
                continue;
            };
            if *ext == Extension::None || !arg.parts.is_empty() {
                continue;
            }
            let index = skip + sret + index;
            let value = *func
                .dfg
                .inst_data(id)
                .operands
                .get(index)
                .ok_or_else(|| IrError::Internal("整数扩展计划缺少实参".into()))?;
            let ty = func
                .dfg
                .value_type(value)
                .ok_or_else(|| IrError::Internal("整数扩展实参缺少类型".into()))?;
            let store = func.types.borrow();
            if !store.is_int(ty) {
                continue;
            }
            let bits = store
                .scalar_bits(ty)
                .ok_or_else(|| IrError::Internal("整数扩展实参缺少位宽".into()))?;
            let target_bits = u32::from(reg.class.bits());
            if bits >= target_bits {
                continue;
            }
            drop(store);
            let target = func.types.int_ty(target_bits);
            let opcode = match ext {
                Extension::SignExt => Opcode::Sextend,
                Extension::ZeroExt => Opcode::Uextend,
                Extension::None => unreachable!(),
            };
            let inst = func.make_inst(
                opcode,
                block,
                smallvec::smallvec![value],
                smallvec::smallvec![],
                &[target],
                InstFlags::NONE,
            );
            func.dfg.inst_mut(id).operands[index] = func.dfg.inst_data(inst).results[0];
        }
        func.refresh_inst_uses(id);
        let order = &mut func.dfg.block_mut(block).inst_order;
        let generated = order.split_off(tail);
        let at = order
            .iter()
            .position(|inst| *inst == id)
            .expect("call in block");
        order.splice(at..at, generated);
    }
    Ok(())
}

#[cfg(test)]
mod tests;

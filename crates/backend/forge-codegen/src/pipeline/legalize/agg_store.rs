//! 聚合常量存储只处理对象表示；普通调用参数的分类由 ABI 计划决定。
use super::object_memory;
use crate::IrError;
use forge_ir::*;

pub(crate) fn expand_agg_stores(func: &mut Function) -> Result<(), IrError> {
    let jobs: Vec<_> = func
        .dfg
        .insts()
        .filter_map(|(id, inst)| {
            (inst.opcode == Opcode::Store)
                .then(|| inst.operands.first().copied())
                .flatten()
                .and_then(|v| match func.dfg.value_data(v).def {
                    ValueDef::AggConst(cid) => Some((id, cid)),
                    _ => None,
                })
        })
        .collect();
    for (id, cid) in jobs {
        let original = func.dfg.inst_data(id).clone();
        let block = original.block;
        let agg = func
            .constants
            .agg(cid)
            .ok_or_else(|| IrError::Internal("aggregate constant missing".into()))?;
        let bytes = crate::pipeline::agg_const::pack_agg_bytes(func, agg)?;
        let tail = func.dfg.block(block).inst_order.len();
        object_memory::write_bytes(func, block, original.operands[1], &bytes, Some(&original));
        let order = &mut func.dfg.block_mut(block).inst_order;
        let generated = order.split_off(tail);
        let pos = order.iter().position(|i| *i == id).expect("store in block");
        order.splice(pos..pos, generated);
        func.tombstone_inst(id);
    }
    Ok(())
}

//! 早期 `insertvalue` 改写：把聚合构造降成显式 `alloca + store + load`。
//!
//! 必须排在 ABI/物化 pass 之前：否则 `materialize` 会把 `insertvalue` 链里的
//! 中间聚合值当地址用，产生 `load {i64,i64} %v` 这类非法 IR。
use crate::IrError;
use forge_ir::*;

/// 原地展开函数里所有 `insertvalue`，成功返回改写数量。
pub(crate) fn expand_insertvalues(func: &mut Function) -> Result<usize, IrError> {
    // 每个批次都会进入本处理器；没有构造指令时不读取或保活类型快照。
    if !func
        .dfg
        .insts()
        .any(|(_, inst)| inst.opcode == Opcode::InsertValue)
    {
        return Ok(0);
    }
    let store = func.types.borrow();
    let mut count = 0usize;
    let blocks: Vec<Block> = func.dfg.blocks().map(|(b, _)| b).collect();
    for block in blocks {
        // 只处理**当前块**的 insertvalue；按定义顺序处理，后者的 base 已经被
        // 前者改写成了 load。
        let insts: Vec<Inst> = func.dfg.block(block).inst_order.to_vec();
        for ii in insts {
            let data = func.dfg.inst_data(ii);
            if data.opcode != Opcode::InsertValue || data.results.is_empty() {
                continue;
            }
            let (base, elem, idx, res, agg_ty) = (
                data.operands[0],
                data.operands[1],
                match data.immediates.first() {
                    Some(Immediate::Uint(i)) => *i as u32,
                    _ => continue,
                },
                data.results[0],
                func.dfg.value_type(data.results[0]).unwrap_or(TypeId::VOID),
            );
            let size = store.size_bytes(agg_ty) as usize;
            let Some(foff) = store.field_offset(agg_ty, idx) else {
                continue;
            };
            let Some(fty) = store.aggregate_elem_type(agg_ty, idx) else {
                continue;
            };
            if size == 0 {
                continue;
            }
            let tail = func.dfg.block(block).inst_order.len();
            let pos = func
                .dfg
                .block(block)
                .inst_order
                .iter()
                .position(|&x| x == ii)
                .unwrap_or(tail);
            let (_alloca, slot) = crate::pipeline::legalize::common::place_addr_of_slot(
                func,
                block,
                size,
                store.alignment(agg_ty),
            );
            // 构造对象只写其精确字节范围，保留基值快照及未修改字段。
            let unspecified = matches!(func.dfg.value_data(base).def, ValueDef::Inst(id, _)
                if matches!(func.dfg.inst_data(id).opcode, Opcode::Undef | Opcode::Poison));
            if !unspecified {
                func.make_inst(
                    Opcode::Store,
                    block,
                    smallvec::smallvec![base, slot],
                    smallvec::smallvec![],
                    &[],
                    InstFlags::SIDE_EFFECT,
                );
            } else {
                super::object_memory::write_bytes(func, block, slot, &vec![0; size], None);
            }
            let addr = super::object_memory::offset(func, block, slot, foff as usize);
            if store.is_aggregate(fty) {
                func.make_inst(
                    Opcode::Store,
                    block,
                    smallvec::smallvec![elem, addr],
                    smallvec::smallvec![],
                    &[],
                    InstFlags::SIDE_EFFECT,
                );
            } else {
                super::object_memory::store_scalar(func, block, addr, elem);
            }
            let ld = func.make_inst(
                Opcode::Load,
                block,
                smallvec::smallvec![slot],
                smallvec::smallvec![],
                &[agg_ty],
                InstFlags::NONE,
            );
            let loadv = func.dfg.inst_data(ld).results[0];
            // 把新生成的指令搬到 insertvalue 之前（定义支配所有使用者）。
            {
                let order = &mut func.dfg.block_mut(block).inst_order;
                let moved: Vec<Inst> = order.split_off(tail);
                let at = pos.min(order.len());
                order.splice(at..at, moved);
            }
            func.replace_all_uses(res, loadv);
            func.tombstone_inst(ii);
            count += 1;
        }
    }
    Ok(count)
}

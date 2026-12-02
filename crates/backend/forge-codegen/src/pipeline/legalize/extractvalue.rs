//! 早期 `extractvalue` 改写：聚合取字段降成 `alloca + store + load(字段)`。
//!
//! 与 `insertvalue` 同一位置（所有 ABI/物化 pass 之前）；这样小聚合字段提取
//! 不需要 DSL 的 `ExtractValue` lowering。
use crate::IrError;
use forge_ir::*;

pub(crate) fn expand_extractvalues(func: &mut Function) -> Result<usize, IrError> {
    // 调度器可多次进入；先按操作语义筛选，纯标量函数无需类型快照。
    if !func
        .dfg
        .insts()
        .any(|(_, inst)| inst.opcode == Opcode::ExtractValue)
    {
        return Ok(0);
    }
    let store = func.types.borrow();
    let mut count = 0usize;
    let blocks: Vec<Block> = func.dfg.blocks().map(|(b, _)| b).collect();
    for block in blocks {
        let insts: Vec<Inst> = func.dfg.block(block).inst_order.to_vec();
        for ii in insts {
            let data = func.dfg.inst_data(ii);
            if data.opcode != Opcode::ExtractValue || data.results.is_empty() {
                continue;
            }
            let Some(&agg) = data.operands.first() else {
                continue;
            };
            let Some(Immediate::Uint(idx)) = data.immediates.first() else {
                continue;
            };
            let res = data.results[0];
            let Some(agg_ty) = func.dfg.value_type(agg) else {
                continue;
            };
            let size = store.size_bytes(agg_ty) as usize;
            let Some(foff) = store.field_offset(agg_ty, *idx as u32) else {
                continue;
            };
            let Some(fty) = store.aggregate_elem_type(agg_ty, *idx as u32) else {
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
            // store 整个聚合到槽；后续 pass 会把聚合 store 展开/物化。
            func.make_inst(
                Opcode::Store,
                block,
                smallvec::smallvec![agg, slot],
                smallvec::smallvec![],
                &[],
                InstFlags::SIDE_EFFECT,
            );
            let addr = super::object_memory::offset(func, block, slot, foff as usize);
            let out = if store.is_aggregate(fty) {
                let ld = func.make_inst(
                    Opcode::Load,
                    block,
                    smallvec::smallvec![addr],
                    smallvec::smallvec![],
                    &[fty],
                    InstFlags::NONE,
                );
                func.dfg.inst_data(ld).results[0]
            } else {
                super::object_memory::load_scalar(func, block, addr, fty)
            };
            {
                let order = &mut func.dfg.block_mut(block).inst_order;
                let moved: Vec<Inst> = order.split_off(tail);
                let at = pos.min(order.len());
                order.splice(at..at, moved);
            }
            func.replace_all_uses(res, out);
            func.tombstone_inst(ii);
            count += 1;
        }
    }
    Ok(count)
}

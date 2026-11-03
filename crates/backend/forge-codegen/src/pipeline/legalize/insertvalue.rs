//! 早期 `insertvalue` 改写：把聚合构造降成显式 `alloca + store + load`。
//!
//! 必须排在 ABI/物化 pass 之前：否则 `materialize` 会把 `insertvalue` 链里的
//! 中间聚合值当地址用，产生 `load {i64,i64} %v` 这类非法 IR。
use crate::IrError;
use forge_ir::*;

/// 原地展开函数里所有 `insertvalue`，成功返回改写数量。
pub(crate) fn expand_insertvalues(func: &mut Function) -> Result<usize, IrError> {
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
            let (_alloca, slot) =
                crate::pipeline::legalize::common::place_addr_of_slot(func, block, size);
            // 先清零，保证 undef 基值的未插入字节是确定的。
            let mut off = 0usize;
            while off < size {
                let addr = add_const(func, block, slot, off as u32);
                let zero = const_i64(func, block, 0);
                func.make_inst(
                    Opcode::Store,
                    block,
                    smallvec::smallvec![zero, addr],
                    smallvec::smallvec![],
                    &[],
                    InstFlags::SIDE_EFFECT,
                );
                off += 8;
            }
            // 基值住在内存里（load/已被改写的 insertvalue）时先搬字节。
            if let ValueDef::Inst(base_ii, 0) = func.dfg.value_data(base).def
                && func.dfg.inst_data(base_ii).opcode == Opcode::Load
                && let Some(&src) = func.dfg.inst_data(base_ii).operands.first()
            {
                copy_bytes(func, block, src, slot, size);
            }
            let addr = add_const(func, block, slot, foff);
            let sv = if store.is_float(fty) {
                let bc = func.make_inst(
                    Opcode::Bitcast,
                    block,
                    smallvec::smallvec![elem],
                    smallvec::smallvec![],
                    &[TypeId::I64],
                    InstFlags::NONE,
                );
                func.dfg.inst_data(bc).results[0]
            } else {
                elem
            };
            func.make_inst(
                Opcode::Store,
                block,
                smallvec::smallvec![sv, addr],
                smallvec::smallvec![],
                &[],
                InstFlags::SIDE_EFFECT,
            );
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

fn copy_bytes(func: &mut Function, block: Block, src: Value, dst: Value, size: usize) {
    let mut off = 0usize;
    while off < size {
        let saddr = add_const(func, block, src, off as u32);
        let daddr = add_const(func, block, dst, off as u32);
        let ld = func.make_inst(
            Opcode::Load,
            block,
            smallvec::smallvec![saddr],
            smallvec::smallvec![],
            &[TypeId::I64],
            InstFlags::NONE,
        );
        let v = func.dfg.inst_data(ld).results[0];
        func.make_inst(
            Opcode::Store,
            block,
            smallvec::smallvec![v, daddr],
            smallvec::smallvec![],
            &[],
            InstFlags::SIDE_EFFECT,
        );
        off += 8;
    }
}

fn const_i64(func: &mut Function, block: Block, v: i64) -> Value {
    let cid = func.constants.intern_int(v as i128, 64);
    let ii = func.make_inst(
        Opcode::Iconst,
        block,
        smallvec::smallvec![],
        smallvec::smallvec![Immediate::Const(cid)],
        &[TypeId::I64],
        InstFlags::NONE,
    );
    func.dfg.inst_data(ii).results[0]
}

fn add_const(func: &mut Function, block: Block, addr: Value, k: u32) -> Value {
    if k == 0 {
        return addr;
    }
    let c = const_i64(func, block, k as i64);
    let ii = func.make_inst(
        Opcode::Iadd,
        block,
        smallvec::smallvec![addr, c],
        smallvec::smallvec![],
        &[TypeId::PTR],
        InstFlags::NONE,
    );
    func.dfg.inst_data(ii).results[0]
}

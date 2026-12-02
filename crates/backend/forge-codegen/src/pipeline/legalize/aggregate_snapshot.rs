//! 聚合 load 在定义点取得完整对象快照。后续字段提取、调用和返回只能读取快照，
//! 不能把 SSA 值重新解释为仍会改变的源地址。此步骤只对输入 IR 执行一次。
use super::object_memory;
#[cfg(test)]
mod tests;
use forge_ir::*;

pub(super) fn capture_loads(f: &mut Function) -> Result<(), IrError> {
    let loads: Vec<_> = f
        .dfg
        .insts()
        .filter_map(|(id, inst)| {
            if inst.opcode != Opcode::Load {
                return None;
            }
            let result = *inst.results.first()?;
            let ty = f.dfg.value_type(result)?;
            Some((id, ty))
        })
        .collect();
    if loads.is_empty() {
        return Ok(());
    }
    // 类型分类、对象大小和对齐在同一只读批次读取；生成槽和访存之前释放快照。
    // 标量 load 再多也只取一次锁，聚合物化新增类型时不会因本扫描触发整表复制。
    let jobs: Vec<_> = {
        let store = f.types.borrow();
        loads
            .into_iter()
            .filter(|(_, ty)| store.is_aggregate(*ty))
            .map(|(id, ty)| (id, ty, store.size_bytes(ty) as usize, store.alignment(ty)))
            .collect()
    };
    for (id, ty, size, align) in jobs {
        let original = f.dfg.inst_data(id).clone();
        let block = original.block;
        let tail = f.dfg.block(block).inst_order.len();
        let (_, slot) = super::common::place_addr_of_slot(f, block, size, align);
        object_memory::copy(
            f,
            block,
            original.operands[0],
            slot,
            size,
            Some(&original),
            None,
        );
        // 新地址没有原地址的对齐、别名或范围证明；创建独立 load，避免把附件
        // 留在就地改址后的指令上。规划相在此步骤之后运行，会看到新的值身份。
        let load = f.make_inst(
            Opcode::Load,
            block,
            smallvec::smallvec![slot],
            smallvec::smallvec![],
            &[ty],
            InstFlags::NONE,
        );
        f.dfg.inst_mut(load).loc = original.loc.clone();
        let snapshot = f.dfg.inst_data(load).results[0];
        let order = &mut f.dfg.block_mut(block).inst_order;
        let generated = order.split_off(tail);
        let pos = order.iter().position(|i| *i == id).expect("load in block");
        order.splice(pos..pos, generated);
        f.replace_all_uses(original.results[0], snapshot);
        f.tombstone_inst(id);
    }
    Ok(())
}

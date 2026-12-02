//! 对齐对象在独立原始槽内取址。预留 size + align - 1 后向高地址取整，
//! 使任意 FP 低位下对象都完整落在槽内；SP 及传出参数区的 ABI 坐标保持不变。
use crate::pipeline::frame_bounds::{FrameBounds, invalid};
use forge_ir::*;

#[cfg(test)]
mod tests;

/// 保留输入对象身份，最终帧位置必须从 raw 对应的真实分配结果取得。
pub(crate) struct ObjectSlot {
    pub object: Inst,
    pub raw: Inst,
    pub align: u32,
}

pub(super) fn expand(f: &mut Function) -> Result<Vec<ObjectSlot>, IrError> {
    let jobs: Vec<_> = f
        .dfg
        .insts()
        .filter(|(_, i)| i.opcode == Opcode::Alloca)
        .map(|(id, _)| id)
        .collect();
    // 没有栈对象时既不需要读取布局，也不应向共享类型库写入地址整数类型。
    if jobs.is_empty() {
        return Ok(Vec::new());
    }
    let pointer_bytes = f.types.borrow().data_layout.pointer_size(0);
    let bounds = FrameBounds::new(pointer_bytes)?;
    let int = f.types.int_ty(pointer_bytes * 8);
    let mut slots = Vec::with_capacity(jobs.len());
    for id in jobs {
        let original = f.dfg.inst_data(id).clone();
        let info = AllocaInfo::decode(&original.immediates).map_err(invalid)?;
        if info.address_space != 0 {
            return Err(invalid("alloca in nonzero address space is not supported"));
        }
        if !original.operands.is_empty()
            || original.results.len() != 1
            || f.dfg.value_type(original.results[0]) != Some(TypeId::PTR)
        {
            return Err(invalid("alloca requires no operands and one PTR result"));
        }
        let (size, align) = {
            let types = f.types.borrow();
            let size = u64::from(types.allocation_size(info.element))
                .checked_mul(info.count)
                .ok_or_else(|| invalid("alloca element count overflow"))?;
            (
                size,
                if info.align == 0 {
                    types.alignment(info.element)
                } else {
                    info.align
                },
            )
        };
        if !align.is_power_of_two() {
            return Err(invalid("invalid alloca alignment"));
        }
        let reserved = bounds.add(bounds.value(size.max(1))?, align - 1)?;
        if align == 1 {
            slots.push(ObjectSlot {
                object: id,
                raw: id,
                align,
            });
            continue;
        }
        let block = original.block;
        let tail = f.dfg.block(block).inst_order.len();
        let (raw_id, raw) = super::common::place_addr_of_slot(f, block, reserved as usize, 1);
        slots.push(ObjectSlot {
            object: id,
            raw: raw_id,
            align,
        });
        let addr = emit(f, block, Opcode::Ptrtoint, &[raw], int);
        let bias = constant(f, block, i64::from(align - 1), int, pointer_bytes * 8);
        let mask = constant(f, block, -i64::from(align), int, pointer_bytes * 8);
        let rounded = emit(f, block, Opcode::Iadd, &[addr, bias], int);
        let aligned = emit(f, block, Opcode::Band, &[rounded, mask], int);
        let ptr = emit(f, block, Opcode::Inttoptr, &[aligned], TypeId::PTR);
        let order = &mut f.dfg.block_mut(block).inst_order;
        let generated = order.split_off(tail);
        let pos = order
            .iter()
            .position(|i| *i == id)
            .expect("alloca in block");
        order.splice(pos..pos, generated);
        let inst = f.dfg.inst_mut(id);
        inst.opcode = Opcode::Copy;
        inst.operands = smallvec::smallvec![ptr];
        inst.immediates.clear();
        f.refresh_inst_uses(id);
    }
    Ok(slots)
}

fn emit(f: &mut Function, block: Block, op: Opcode, args: &[Value], ty: TypeId) -> Value {
    let id = f.make_inst(
        op,
        block,
        smallvec::SmallVec::from_slice(args),
        smallvec::smallvec![],
        &[ty],
        InstFlags::NONE,
    );
    f.dfg.inst_data(id).results[0]
}

fn constant(f: &mut Function, block: Block, n: i64, ty: TypeId, bits: u32) -> Value {
    let cid = f.constants.intern_int(i128::from(n), bits);
    let id = f.make_inst(
        Opcode::Iconst,
        block,
        smallvec::smallvec![],
        smallvec::smallvec![Immediate::Const(cid)],
        &[ty],
        InstFlags::NONE,
    );
    f.dfg.inst_data(id).results[0]
}

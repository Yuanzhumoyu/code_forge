//! 实参消费原始整签名计划：内存对象精确复制，寄存器对象按显式片段装载。
use crate::IrError;
use crate::pipeline::agg_expand::Places;
use forge_abi::Placement;
use forge_ir::*;

pub(crate) fn expand_agg_call_args(
    func: &mut Function,
    edges: &super::super::plan::AbiEdges,
    places: &mut Places,
) -> Result<(), IrError> {
    let types = func.types.clone();
    // 从右向左展开参数位置，保持计划里的原始参数下标；同值的两个参数位置不合并。
    for edge in edges.call_args.iter().rev() {
        let id = edge.inst;
        let inserted_sret = super::sret_parameter_count(edges, id)?;
        let skip = usize::from(func.dfg.inst_data(id).opcode == Opcode::CallIndirect);
        let index = edge.index + inserted_sret;
        let op_index = skip + index;
        let value = func.dfg.inst_data(id).operands[op_index];
        let value_ty = func
            .dfg
            .value_type(value)
            .ok_or_else(|| IrError::Internal("实参缺少类型".into()))?;
        let byval = func
            .dfg
            .inst_data(id)
            .param_attrs
            .get(index)
            .and_then(|a| a.byval);
        let ty = byval.unwrap_or(value_ty);
        let store = types.borrow();
        // 端序取自本次快照，逐调用点复用；下游不再各自取锁（本文件预算 1）。
        let big = store.data_layout.endianness == Endianness::Big;
        let block = func.dfg.inst_data(id).block;
        let tail = func.dfg.block(block).inst_order.len();
        let size = store.size_bytes(ty) as usize;
        let align = store.alignment(ty);
        let store_op = if store.is_float(ty) {
            Opcode::Fstore
        } else {
            Opcode::Store
        };
        // Ignore 没有对象字节可读；零尺寸 undef 也必须可以作为被忽略的实参。
        if matches!(edge.loc.place, Placement::Ignore) {
            let inst = func.dfg.inst_mut(id);
            inst.param_attrs
                .resize(inst.operands.len() - skip, Default::default());
            inst.param_attrs.remove(index);
            inst.operands.remove(op_index);
            func.refresh_inst_uses(id);
            continue;
        }
        let on_stack = matches!(
            edge.loc.place,
            Placement::Stack { .. } | Placement::StackByVal { .. }
        );
        if on_stack && byval.is_none() && !store.is_aggregate(ty) {
            // 标量/向量直接按值 Store：源类型决定寄存器类与写入宽度。
            // 不能用指针宽度、GPR 宽度或 ABI 栈槽步长代替对象宽度；例如
            // 32 位地址目标仍可传 f64，f32 也不能覆盖相邻的四字节参数。
            drop(store);
            let dst = outgoing_addr(func, edges, id, block, &edge.loc.place, size, big)?;
            func.make_inst(
                store_op,
                block,
                smallvec::smallvec![value, dst],
                smallvec::smallvec![],
                &[],
                InstFlags::SIDE_EFFECT,
            );
            let inst = func.dfg.inst_mut(id);
            inst.param_attrs
                .resize(inst.operands.len() - skip, Default::default());
            inst.param_attrs.remove(index);
            inst.operands.remove(op_index);
            func.refresh_inst_uses(id);
            move_before_call(func, block, tail, id);
            continue;
        }
        let source = if byval.is_some() {
            // byval(T) 的 IR 值是对象地址，不能把指针本身存成 T 的对象字节。
            if !store.is_ptr(value_ty) {
                return Err(IrError::Semantic("byval 实参必须是指针".into()));
            }
            Some(value)
        } else if store.is_aggregate(ty) {
            super::super::materialize::ensure_value_addr(func, &store, places, block, value)?
        } else {
            // 标量按值冻结在调用点；重新读取其原 Load 地址会读到后续写入的内容。
            let (_, slot) = super::super::common::place_addr_of_slot(func, block, size, align);
            func.make_inst(
                store_op,
                block,
                smallvec::smallvec![value, slot],
                smallvec::smallvec![],
                &[],
                InstFlags::SIDE_EFFECT,
            );
            Some(slot)
        };
        // 载体类型可能需要 intern；提前释放读快照，避免不必要的整表 COW。
        drop(store);
        let source = if let Some(source) = source {
            source
        } else {
            return Err(IrError::capability(
                "AGG_ARG_INSERTVALUE_CHAIN",
                "实参没有可用的对象表示",
            ));
        };
        let mut attrs = func.dfg.inst_data(id).param_attrs.clone();
        attrs.resize(
            func.dfg.inst_data(id).operands.len() - skip,
            Default::default(),
        );
        let original = attrs.remove(index);
        let replacements = match &edge.loc.place {
            Placement::RegStack { split, size, .. } => {
                // 栈尾只复制对象的后半段；寄存器载体仍消费原计划中的前缀片段。
                let tail =
                    super::super::object_memory::offset(func, block, source, *split as usize);
                let dst =
                    outgoing_addr(func, edges, id, block, &edge.loc.place, *size as usize, big)?;
                super::super::object_memory::copy(
                    func,
                    block,
                    tail,
                    dst,
                    *size as usize,
                    None,
                    None,
                );
                let values = super::super::carriers::load(func, block, source, &edge.loc.parts)?;
                for _ in &values {
                    attrs.insert(index, Default::default());
                }
                values
            }
            Placement::Indirect { pointer, .. } => {
                // 寄存器和栈传递的是地址。只给真正传出的对象副本提高对齐，源快照仍用自然对齐。
                let plan = edges
                    .call_plans
                    .get(id)
                    .ok_or_else(|| IrError::Internal("间接实参缺少完整调用计划".into()))?;
                let copy_align = forge_abi::plan::caller_copy_alignment(
                    plan.stack.caller_copy_min_align,
                    align,
                    original.align,
                );
                let (_, copy) =
                    super::super::common::place_addr_of_slot(func, block, size, copy_align);
                super::super::object_memory::copy(func, block, source, copy, size, None, None);
                if let forge_abi::PointerLoc::Stack { size, .. } = pointer {
                    // 复制的是对象，传递的是目标宽度指针；两者不共用尺寸或偏移。
                    let dst = outgoing_addr(
                        func,
                        edges,
                        id,
                        block,
                        &pointer.as_placement(),
                        *size as usize,
                        big,
                    )?;
                    func.make_inst(
                        Opcode::Store,
                        block,
                        smallvec::smallvec![copy, dst],
                        smallvec::smallvec![],
                        &[],
                        InstFlags::SIDE_EFFECT,
                    );
                    vec![]
                } else {
                    let mut attr = original;
                    attr.byval = None;
                    attrs.insert(index, attr);
                    vec![copy]
                }
            }
            Placement::StackByVal { .. } | Placement::Stack { .. } => {
                let dst = outgoing_addr(func, edges, id, block, &edge.loc.place, size, big)?;
                super::super::object_memory::copy(func, block, source, dst, size, None, None);
                // 对象已放在物理栈落点；投影同步移除逻辑实参，但保留整个传出区。
                vec![]
            }
            Placement::Reg { .. }
            | Placement::RegPair { .. }
            | Placement::RegGroup { .. }
            | Placement::Ignore => {
                if edge.loc.parts.is_empty() && size != 0 {
                    return Err(super::super::wide_shape_unsupported(
                        "调用 ABI 计划缺少对象片段",
                    ));
                }
                let values = super::super::carriers::load(func, block, source, &edge.loc.parts)?;
                for _ in &values {
                    attrs.insert(index, Default::default());
                }
                values
            }
        };
        let ops = &mut func.dfg.inst_mut(id).operands;
        ops.remove(op_index);
        for (offset, value) in replacements.into_iter().enumerate() {
            ops.insert(op_index + offset, value);
        }
        func.dfg.inst_mut(id).param_attrs = attrs;
        func.refresh_inst_uses(id);
        move_before_call(func, block, tail, id);
    }
    Ok(())
}

pub(super) fn outgoing_addr(
    func: &mut Function,
    edges: &super::super::plan::AbiEdges,
    id: Inst,
    block: Block,
    place: &Placement,
    size: usize,
    big: bool,
) -> Result<Value, IrError> {
    let plan = edges
        .call_plans
        .get(id)
        .ok_or_else(|| IrError::Internal("栈实参缺少完整调用计划".into()))?;
    // 计划用被调方帧坐标，OutgoingArgAddr 用调用点 SP；保留计划的对齐空隙。
    // 端序由调用方引用本次编译快照后传入，本函数不再单独取类型锁。
    let operand = plan
        .stack_operand(place, big)
        .ok_or_else(|| IrError::Internal("栈实参载荷不在完整预留区内".into()))?;
    if usize::try_from(operand.bytes).ok() != Some(size) {
        return Err(IrError::Internal("写入宽度不是计划的实际载体宽度".into()));
    }
    let offset = usize::try_from(operand.outgoing)
        .map_err(|_| IrError::Internal("栈偏移无法表示".into()))?;
    let addr = func.make_inst(
        Opcode::OutgoingArgAddr,
        block,
        smallvec::smallvec![],
        smallvec::smallvec![Immediate::Uint(u64::from(plan.stack.arg_area_bytes))],
        &[TypeId::PTR],
        InstFlags::NONE,
    );
    let base = func.dfg.inst_data(addr).results[0];
    Ok(super::super::object_memory::offset(
        func, block, base, offset,
    ))
}

pub(super) fn move_before_call(func: &mut Function, block: Block, tail: usize, id: Inst) {
    let order = &mut func.dfg.block_mut(block).inst_order;
    let generated = order.split_off(tail);
    let pos = order.iter().position(|inst| *inst == id).unwrap();
    order.splice(pos..pos, generated);
}

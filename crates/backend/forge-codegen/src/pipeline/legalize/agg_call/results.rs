//! 调用结果和函数返回在 ABI 片段与对象字节之间转换；不按固定两个 I64 重分类。
use crate::IrError;
use crate::pipeline::agg_expand::{Place, Places};
use forge_abi::RetLoc;
use forge_ir::*;

pub(crate) fn expand_large_agg_call_results(
    func: &mut Function,
    edges: &super::super::plan::AbiEdges,
    places: &mut Places,
) -> Result<(), IrError> {
    if edges.call_results.is_empty() {
        return Ok(());
    }
    let store = func.types.borrow();
    // 端序沿用同一份快照，传给栈落点计算；那里不再单独取类型锁。
    let big = store.data_layout.endianness == Endianness::Big;
    let jobs: Vec<_> = edges
        .call_results
        .iter()
        .map(|edge| {
            let ty = func.dfg.value_type(edge.val).unwrap();
            (
                edge,
                ty,
                store.size_bytes(ty) as usize,
                store.is_aggregate(ty),
                store.alignment(ty),
                if store.is_float(ty) {
                    Opcode::Fload
                } else {
                    Opcode::Load
                },
            )
        })
        .collect();
    drop(store);
    for (edge, ty, size, aggregate, object_align, load_op) in jobs {
        let id = edge.inst;
        let old = edge.val;
        let result_index = func
            .dfg
            .inst_data(id)
            .results
            .iter()
            .position(|v| *v == old)
            .ok_or_else(|| IrError::Internal("调用结果已被重复物化".into()))?;
        let block = func.dfg.inst_data(id).block;
        let indirect = matches!(edge.ret, RetLoc::Indirect { .. });
        // 整数、聚合和向量位模式统一消费原计划，不能从返回寄存器重新猜片段。
        let parts = &edge.parts;
        if !indirect && parts.is_empty() && size != 0 {
            return Err(super::super::wide_shape_unsupported(
                "调用返回计划缺少对象片段",
            ));
        }
        let align = if let RetLoc::Indirect {
            align: required, ..
        } = edge.ret
        {
            object_align.max(required)
        } else {
            object_align
        };
        let (_, buffer) = super::super::common::place_addr_of_slot(func, block, size, align);
        // alloca 放调用前，所有结果存储放调用后；位置每次按 Inst 查询，不复用过期索引。
        {
            let order = &mut func.dfg.block_mut(block).inst_order;
            let alloca = order.pop().unwrap();
            let pos = order.iter().position(|i| *i == id).unwrap();
            order.insert(pos, alloca);
        }
        let mut tail = func.dfg.block(block).inst_order.len();
        if indirect {
            let skip = usize::from(func.dfg.inst_data(id).opcode == Opcode::CallIndirect);
            let location = edges
                .call_plans
                .get(id)
                .and_then(|plan| plan.hidden.sret.as_ref())
                .ok_or_else(|| IrError::Internal("间接调用结果缺少原始地址计划".into()))?;
            match location {
                forge_abi::PointerLoc::Reg(_) => {
                    let inst = func.dfg.inst_mut(id);
                    inst.param_attrs
                        .resize(inst.operands.len() - skip, Default::default());
                    inst.operands.insert(skip, buffer);
                    inst.param_attrs.insert(
                        0,
                        ParamAttributes {
                            sret: Some(ty),
                            ..Default::default()
                        },
                    );
                }
                forge_abi::PointerLoc::Stack { size, .. } => {
                    // 写入原始计划指定的传出栈地址，不增加逻辑参数或猜寄存器。
                    let address = super::args::outgoing_addr(
                        func,
                        edges,
                        id,
                        block,
                        &location.as_placement(),
                        *size as usize,
                        big,
                    )?;
                    func.make_inst(
                        Opcode::Store,
                        block,
                        smallvec::smallvec![buffer, address],
                        smallvec::smallvec![],
                        &[],
                        InstFlags::SIDE_EFFECT,
                    );
                    super::args::move_before_call(func, block, tail, id);
                    tail = func.dfg.block(block).inst_order.len();
                }
            }
            func.dfg.inst_mut(id).results.clear();
            func.refresh_inst_uses(id);
        } else {
            let mut results = smallvec::SmallVec::new();
            for (index, part) in parts.iter().enumerate() {
                let ty = super::super::carriers::ty(func, part.carrier)?;
                let index = u8::try_from(index + result_index)
                    .map_err(|_| IrError::Internal("ABI 返回片段数量超出 IR 限制".into()))?;
                results.push(func.dfg.make_value(ty, ValueDef::Inst(id, index)));
            }
            if func.dfg.inst_data(id).results.len() > 1 {
                // 引擎要求多语言结果各占一个槽；单聚合多片段仅出现在单结果调用。
                if results.len() != 1 {
                    return Err(IrError::Internal("多值返回的聚合必须占单槽".into()));
                }
                func.dfg.inst_mut(id).results[result_index] = results[0];
            } else {
                func.dfg.inst_mut(id).results = results.clone();
            }
            super::super::carriers::store(func, block, buffer, parts, &results)?;
        }
        if aggregate {
            places.set(old, Place::Mem(buffer));
        } else {
            let load = func.make_inst(
                load_op,
                block,
                smallvec::smallvec![buffer],
                smallvec::smallvec![],
                &[ty],
                InstFlags::NONE,
            );
            func.replace_all_uses(old, func.dfg.inst_data(load).results[0]);
        }
        let order = &mut func.dfg.block_mut(block).inst_order;
        let generated = order.split_off(tail);
        let pos = order.iter().position(|i| *i == id).unwrap();
        order.splice(pos + 1..pos + 1, generated);
    }
    Ok(())
}

pub(crate) fn expand_large_agg_ret(
    func: &mut Function,
    edges: &super::super::plan::AbiEdges,
    places: &mut Places,
    sret_ptr: Option<Value>,
) -> Result<(), IrError> {
    let types = func.types.clone();
    let store = types.borrow();
    let blocks: Vec<_> = func.dfg.blocks().map(|(block, _)| block).collect();
    for block in blocks {
        let Some(original) = func
            .dfg
            .term_return_values(block)
            .map(|values| values.to_vec())
        else {
            continue;
        };
        let mut results = Vec::new();
        for (index, value) in original.into_iter().enumerate() {
            let ty = func.dfg.value_type(value).unwrap();
            let aggregate = store.is_aggregate(ty);
            let parts = edges.ret_parts.get(index).map(Vec::as_slice).unwrap_or(&[]);
            if !aggregate && (sret_ptr.is_some() || parts.is_empty()) {
                if let Some(output) = sret_ptr {
                    // 间接宽标量返回也必须写回原值，再交宽值 pass 拆分存储。
                    func.make_inst(
                        if store.is_float(ty) {
                            Opcode::Fstore
                        } else {
                            Opcode::Store
                        },
                        block,
                        smallvec::smallvec![value, output],
                        smallvec::smallvec![],
                        &[],
                        InstFlags::SIDE_EFFECT,
                    );
                } else {
                    results.push(value);
                }
                continue;
            }
            if store.size_bytes(ty) == 0 {
                continue;
            }
            let addr = if aggregate {
                super::super::materialize::ensure_value_addr(func, &store, places, block, value)?
                    .ok_or_else(|| {
                        super::super::object_memory::missing_representation("聚合返回缺少对象表示")
                    })?
            } else {
                // 数值先写成目标对象字节，再按 ABI 片段装载；计算肢宽与传输载体独立。
                // Store 会由后续 wide-split 拆分，短尾和大端均沿用普通访存语义。
                let (_, addr) = super::super::common::place_addr_of_slot(
                    func,
                    block,
                    store.size_bytes(ty) as usize,
                    store.alignment(ty),
                );
                func.make_inst(
                    if store.is_float(ty) {
                        Opcode::Fstore
                    } else {
                        Opcode::Store
                    },
                    block,
                    smallvec::smallvec![value, addr],
                    smallvec::smallvec![],
                    &[],
                    InstFlags::SIDE_EFFECT,
                );
                addr
            };
            if let Some(output) = sret_ptr {
                super::super::object_memory::copy(
                    func,
                    block,
                    addr,
                    output,
                    store.size_bytes(ty) as usize,
                    None,
                    None,
                );
            } else {
                if parts.is_empty() {
                    return Err(super::super::wide_shape_unsupported(
                        "函数返回计划缺少对象片段",
                    ));
                }
                results.extend(super::super::carriers::load(func, block, addr, parts)?);
            }
        }
        func.set_return_values(block, results);
    }
    if sret_ptr.is_none() && !edges.ret_parts.is_empty() {
        let old = store.get_signature(func.signature).clone();
        let mut returns = Vec::new();
        for (index, original) in old.returns.iter().enumerate() {
            if store.is_aggregate(*original) || !edges.ret_parts[index].is_empty() {
                for part in &edges.ret_parts[index] {
                    returns.push(super::super::carriers::ty(func, part.carrier)?);
                }
            } else {
                returns.push(*original);
            }
        }
        drop(store);
        func.signature = func
            .types
            .borrow_mut()
            .register_signature(FunctionSignature { returns, ..old });
    }
    Ok(())
}

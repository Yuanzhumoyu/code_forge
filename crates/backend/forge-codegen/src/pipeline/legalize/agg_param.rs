//! 入口按原始 ABI 计划物化：寄存器聚合恢复对象，栈参数按目标类型装载。
use crate::IrError;
use crate::pipeline::agg_expand::{Place, Places};
use forge_abi::Placement;
use forge_ir::*;

pub(crate) fn expand_large_agg_params(
    func: &mut Function,
    edges: &super::plan::AbiEdges,
    places: &mut Places,
) -> Result<Option<Value>, IrError> {
    if edges.params.is_empty() {
        return Ok(None);
    }
    let store = func.types.borrow();
    let old_sig = store.get_signature(func.signature).clone();
    // 端序沿用本次快照，供栈落点计算复用（那里不再单独取锁）。
    let big = store.data_layout.endianness == Endianness::Big;
    let shapes: Vec<_> = old_sig
        .params
        .iter()
        .enumerate()
        .map(|(index, (ty, _))| {
            let attr = func.param_attrs.get(index).cloned().unwrap_or_default();
            (
                store.is_aggregate(*ty),
                store.is_ptr(*ty),
                store.alignment(attr.byval.unwrap_or(*ty)).max(attr.align),
                if store.is_float(*ty) {
                    Opcode::Fload
                } else {
                    Opcode::Load
                },
            )
        })
        .collect();
    drop(store);
    let entry = func.entry();
    let old_values = func.dfg.block(entry).param_values.clone();
    let tail = func.dfg.block(entry).inst_order.len();
    let mut params = Vec::new();
    let mut values = Vec::new();
    let mut attrs = Vec::new();
    let mut sret_value = None;
    for (index, (original_ty, name)) in old_sig.params.iter().enumerate() {
        let old = old_values[index];
        let attr = func.param_attrs.get(index).cloned().unwrap_or_default();
        let (aggregate, pointer, align, load_op) = shapes[index];
        let byval = attr.byval.is_some();
        if byval && !pointer {
            return Err(IrError::Semantic("byval 形参必须是指针".into()));
        }
        let loc = edges.param_of(index);
        if loc.is_none() {
            let replacement = func
                .dfg
                .make_value(*original_ty, ValueDef::Param(entry, values.len() as u16));
            func.replace_all_uses(old, replacement);
            if attr.sret.is_some() {
                sret_value = Some(replacement);
            }
            params.push((*original_ty, name.clone()));
            values.push(replacement);
            attrs.push(attr);
            continue;
        }
        let loc = loc.unwrap();
        match &loc.place {
            Placement::RegStack { split, size, .. } => {
                let (_, addr) =
                    super::common::place_addr_of_slot(func, entry, loc.size as usize, align);
                let mut parts = Vec::new();
                for part in &loc.parts {
                    let ty = super::carriers::ty(func, part.carrier)?;
                    let value = func
                        .dfg
                        .make_value(ty, ValueDef::Param(entry, values.len() as u16));
                    params.push((ty, name.clone()));
                    values.push(value);
                    attrs.push(Default::default());
                    parts.push(value);
                }
                super::carriers::store(func, entry, addr, &loc.parts, &parts)?;
                let source = incoming_operand(func, entry, edges, &loc.place, big)?;
                let target = super::object_memory::offset(func, entry, addr, *split as usize);
                super::object_memory::copy(func, entry, source, target, *size as usize, None, None);
                if byval {
                    func.replace_all_uses(old, addr);
                } else if aggregate {
                    places.set(old, Place::Mem(addr));
                } else {
                    let value = load_value(func, entry, addr, *original_ty, load_op);
                    func.replace_all_uses(old, value);
                    if attr.sret.is_some() {
                        sret_value = Some(value);
                    }
                }
            }
            Placement::StackByVal { .. } | Placement::Stack { .. } => {
                let addr = incoming_operand(func, entry, edges, &loc.place, big)?;
                if byval {
                    // 显式 byval 指针指向传入对象；它不是一个需要从对象中装载的指针字段。
                    func.replace_all_uses(old, addr);
                } else if aggregate {
                    places.set(old, Place::Mem(addr));
                } else {
                    let value = load_value(func, entry, addr, *original_ty, load_op);
                    func.replace_all_uses(old, value);
                    if attr.sret.is_some() {
                        sret_value = Some(value);
                    }
                }
            }
            Placement::Indirect { pointer, .. } => {
                let ptr = if let forge_abi::PointerLoc::Stack { .. } = pointer {
                    // 指针占用目标地址宽度，与被指向对象和 ABI 槽步长无关。
                    let addr = incoming_operand(func, entry, edges, &loc.place, big)?;
                    load_value(func, entry, addr, TypeId::PTR, Opcode::Load)
                } else {
                    let ptr = func
                        .dfg
                        .make_value(TypeId::PTR, ValueDef::Param(entry, values.len() as u16));
                    params.push((TypeId::PTR, name.clone()));
                    values.push(ptr);
                    let mut attr = attr;
                    attr.byval = None;
                    attrs.push(attr);
                    ptr
                };
                if byval {
                    func.replace_all_uses(old, ptr);
                } else if aggregate {
                    // 保留旧聚合值的类型身份；不得把它全局替换成 ptr 后再靠影子类型重猜。
                    places.set(old, Place::Mem(ptr));
                } else {
                    let value = load_value(func, entry, ptr, *original_ty, load_op);
                    func.replace_all_uses(old, value);
                }
            }
            Placement::Ignore
            | Placement::Reg { .. }
            | Placement::RegPair { .. }
            | Placement::RegGroup { .. } => {
                let layout = loc.parts.clone();
                if layout.is_empty() && loc.size != 0 {
                    return Err(super::wide_shape_unsupported("入口 ABI 计划缺少对象片段"));
                }
                let mut parts = Vec::new();
                for part in &layout {
                    let ty = super::carriers::ty(func, part.carrier)?;
                    let value = func
                        .dfg
                        .make_value(ty, ValueDef::Param(entry, values.len() as u16));
                    params.push((ty, name.clone()));
                    values.push(value);
                    attrs.push(Default::default());
                    parts.push(value);
                }
                let (_, addr) =
                    super::common::place_addr_of_slot(func, entry, loc.size as usize, align);
                super::carriers::store(func, entry, addr, &layout, &parts)?;
                if byval {
                    func.replace_all_uses(old, addr);
                } else if aggregate {
                    places.set(old, Place::Mem(addr));
                } else {
                    // 从完整对象恢复数值，随后由 wide-split 按目标端序和原生宽度拆肢。
                    let value = load_value(func, entry, addr, *original_ty, load_op);
                    func.replace_all_uses(old, value);
                }
            }
        }
    }
    // 新增的对象存储必须支配所有使用，包括原入口的第一条指令。
    let order = &mut func.dfg.block_mut(entry).inst_order;
    let generated = order.split_off(tail);
    order.splice(0..0, generated);
    let block = func.dfg.block_mut(entry);
    block.params = params.iter().map(|p| p.0).collect();
    block.param_values = values.into_iter().collect();
    func.param_attrs = attrs;
    func.signature = func
        .types
        .borrow_mut()
        .register_signature(FunctionSignature {
            params,
            returns: old_sig.returns,
            calling_convention: old_sig.calling_convention,
            variadic: old_sig.variadic,
        });
    Ok(sret_value)
}

/// StackAddr 使用局部坐标；抵消最终平移后才是原始 ABI 的帧相对地址。
pub(super) fn incoming_operand(
    func: &mut Function,
    entry: Block,
    edges: &super::plan::AbiEdges,
    place: &Placement,
    big: bool,
) -> Result<Value, IrError> {
    // 端序由调用方引用本次编译快照后传入，本函数不再单独取类型锁。
    let operand = edges
        .entry_plan
        .as_ref()
        .and_then(|plan| plan.stack_operand(place, big))
        .ok_or_else(|| IrError::Internal("形参载荷不在完整预留区内".into()))?;
    Ok(incoming_addr(func, entry, operand.incoming, edges.shift))
}

/// 仅抵消已启用的帧顶保存区，不按指针宽度或参数数目猜保存区大小。
pub(super) fn incoming_addr(func: &mut Function, entry: Block, offset: i32, shift: i32) -> Value {
    let id = func.make_inst(
        Opcode::StackAddr,
        entry,
        smallvec::smallvec![],
        smallvec::smallvec![Immediate::Int(i64::from(offset) + i64::from(shift))],
        &[TypeId::PTR],
        InstFlags::NONE,
    );
    func.dfg.inst_data(id).results[0]
}

pub(super) fn load_value(
    func: &mut Function,
    entry: Block,
    addr: Value,
    ty: TypeId,
    op: Opcode,
) -> Value {
    // 浮点必须走 Fload；宽整数留给后续 wide-split 按目标字节序拆肢，
    // 不能把 f32/i16 的对象访问扩大成一个 GPR 或 FPR 保存槽。
    let id = func.make_inst(
        op,
        entry,
        smallvec::smallvec![addr],
        smallvec::smallvec![],
        &[ty],
        InstFlags::NONE,
    );
    func.dfg.inst_data(id).results[0]
}

/// 输入 load 已在定义点快照化；全部 ABI 边界物化后，退休不再有使用的对象描述。
/// undef/poison 的任意字节已在构造点选定，不能再为这个旧对象身份分配物理寄存器。
pub(crate) fn expand_large_aggs(func: &mut Function, places: &mut Places) -> Result<(), IrError> {
    // 即使没有描述指令，已有对象表示仍可能被 store 等使用，须完成物化。
    if !func
        .dfg
        .insts()
        .any(|(_, inst)| matches!(inst.opcode, Opcode::Load | Opcode::Undef | Opcode::Poison))
    {
        super::materialize::materialize_memory_uses(func, places)?;
        return Ok(());
    }
    let types = func.types.borrow();
    let descriptors: Vec<_> = func
        .dfg
        .insts()
        .filter_map(|(id, inst)| {
            let result = *inst.results.first()?;
            let ty = func.dfg.value_type(result)?;
            (matches!(inst.opcode, Opcode::Load | Opcode::Undef | Opcode::Poison)
                && types.is_aggregate(ty))
            .then(|| (id, result, inst.operands.first().copied()))
        })
        .collect();
    drop(types);
    for &(_, value, addr) in &descriptors {
        if let Some(addr) = addr
            && !places.contains(value)
        {
            places.set(value, Place::Mem(addr));
        }
    }
    super::materialize::materialize_memory_uses(func, places)?;
    for (id, value, _) in descriptors {
        // use-lists 同时包含普通指令和终结符，不能漏掉 return/分支上的聚合使用。
        if func.use_lists.has_uses(value) {
            return Err(super::object_memory::missing_representation(
                "聚合快照仍被未物化的使用点引用",
            ));
        }
        func.tombstone_inst(id);
    }
    Ok(())
}

//! 指针转换先统一到地址空间自己的位宽，再交整数拆肢；地址宽度不是算术肢宽。
use super::*;

/// 转换保留低位，扩宽补零。只有等宽且整数侧可原生承载的转换留给指令选择。
/// 指针宽于整数能力时，通过私有对象传递位模式；这里从不解引用被转换的地址。
pub(super) fn normalize(func: &mut Function, w: u32) -> ChangeSet {
    let jobs: Vec<_> = func
        .dfg
        .insts()
        .filter_map(|(id, inst)| {
            (!inst.is_tombstone() && matches!(inst.opcode, Opcode::Inttoptr | Opcode::Ptrtoint))
                .then_some(id)
        })
        .collect();
    let mut e = LimbEmitter::new(func);
    for id in jobs {
        let inst = e.func.dfg.inst_data(id).clone();
        let input = inst.operands[0];
        let result = inst.results[0];
        let input_ty = e.func.dfg.value_type(input).unwrap();
        let result_ty = e.func.dfg.value_type(result).unwrap();
        let to_pointer = inst.opcode == Opcode::Inttoptr;
        let pointer_ty = if to_pointer { result_ty } else { input_ty };
        let store = e.func.types.borrow();
        let pointer_bits = store.scalar_bits(pointer_ty).expect("pointer width");
        let input_bits = store.scalar_bits(input_ty).unwrap();
        let result_bits = store.scalar_bits(result_ty).unwrap();
        let align = store.alignment(pointer_ty);
        drop(store);
        if input_bits == result_bits && pointer_bits <= w {
            continue;
        }
        let integer_ty = e.limb_ty(pointer_bits);
        let align = align.max(e.func.types.borrow().alignment(integer_ty));
        // alloca 地址属于默认栈地址空间，槽内存放的指针仍保留原地址空间类型。
        // 两个有类型的视图共享槽，因此同时满足指针和整数的目标对齐。
        // 不能用整数能力或默认地址空间的宽度替代指针自己的布局。
        let slot = (pointer_bits > w).then(|| {
            e.emit_before(
                id,
                Opcode::Alloca,
                &[],
                &AllocaInfo {
                    element: pointer_ty,
                    count: 1,
                    align,
                    address_space: 0,
                }
                .immediates(),
                TypeId::PTR,
            )
        });
        let value = if to_pointer {
            let integer = resize(&mut e, id, input, input_bits, integer_ty, pointer_bits);
            if let Some(slot) = slot {
                e.emit_before_store(id, integer, slot);
                e.emit_before(id, Opcode::Load, &[slot], &[], pointer_ty)
            } else {
                e.emit_before(id, Opcode::Inttoptr, &[integer], &[], pointer_ty)
            }
        } else {
            let integer = if let Some(slot) = slot {
                e.emit_before_store(id, input, slot);
                e.emit_before(id, Opcode::Load, &[slot], &[], integer_ty)
            } else {
                e.emit_before(id, Opcode::Ptrtoint, &[input], &[], integer_ty)
            };
            resize(&mut e, id, integer, pointer_bits, result_ty, result_bits)
        };
        e.func.replace_all_uses(result, value);
        e.kill(id);
    }
    e.commit();
    ChangeSet {
        new_insts: e.created,
        new_values: e.created,
        new_consts: e.consts,
        sret: false,
    }
}

fn resize(
    e: &mut LimbEmitter<'_>,
    at: Inst,
    value: Value,
    from: u32,
    ty: TypeId,
    to: u32,
) -> Value {
    if from == to {
        return value;
    }
    e.emit_before(
        at,
        if from < to {
            Opcode::Uextend
        } else {
            Opcode::Ireduce
        },
        &[value],
        &[],
        ty,
    )
}

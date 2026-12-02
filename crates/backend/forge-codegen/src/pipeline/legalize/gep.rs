//! GEP 按目标指针宽度展开，索引先符号扩展或截断再参与运算。
//! 对象步长由类型布局决定，计算寄存器宽度由后续整数合法化决定。
use crate::IrError;
use forge_ir::*;

#[cfg(test)]
mod tests;

/// 常量和动态索引使用同一条转换路径，避免宿主 i64 常量折叠改变目标语义。
pub(crate) fn expand_geps(f: &mut Function) -> Result<(), IrError> {
    // 整数地址类型可能尚未 intern，整趟持有一次写守卫，避免循环内重复取锁。
    let context = f.types.clone();
    let mut types = context.borrow_mut();
    let jobs: Vec<_> = f
        .dfg
        .insts()
        .filter(|(_, i)| i.opcode == Opcode::GetElementPtr)
        .map(|(id, _)| id)
        .collect();
    for id in jobs {
        let original = f.dfg.inst_data(id).clone();
        let Some(&base) = original.operands.first() else {
            return Err(invalid("GEP requires a base pointer"));
        };
        let &[Immediate::Type(mut current)] = original.immediates.as_slice() else {
            return Err(invalid("GEP requires exactly one indexed type"));
        };
        let pointer = f
            .dfg
            .value_type(base)
            .ok_or_else(|| invalid("missing GEP base type"))?;
        let bits = {
            let TypeEntry::Pointer { addr_space } = types.get(pointer) else {
                return Err(invalid("GEP base must be a pointer"));
            };
            types
                .data_layout
                .pointer_size(*addr_space)
                .checked_mul(8)
                .filter(|bits| *bits > 0)
                .ok_or_else(|| invalid("invalid GEP pointer width"))?
        };
        if original.results.len() != 1 || f.dfg.value_type(original.results[0]) != Some(pointer) {
            return Err(invalid("GEP must preserve the pointer address space"));
        }
        let int = types.int_ty(bits);
        let block = original.block;
        let tail = f.dfg.block(block).inst_order.len();
        let mut address = emit(f, block, Opcode::Ptrtoint, &[base], int);
        for (index, &value) in original.operands.iter().skip(1).enumerate() {
            if index > 0 && matches!(types.get(current), TypeEntry::Struct { .. }) {
                let field = struct_index(f, value)?;
                let offset = types
                    .field_offset(current, field)
                    .ok_or_else(|| invalid("GEP struct index out of range"))?;
                current = types
                    .aggregate_elem_type(current, field)
                    .ok_or_else(|| invalid("GEP struct field missing"))?;
                let offset = constant(f, block, offset, int, bits);
                address = emit(f, block, Opcode::Iadd, &[address, offset], int);
                continue;
            }
            let stride = if index == 0 {
                types.allocation_size(current)
            } else {
                let elem = types
                    .element_type(current)
                    .ok_or_else(|| invalid("GEP index requires an array or vector"))?;
                let stride = if matches!(types.get(current), TypeEntry::Array { .. }) {
                    types.allocation_size(elem)
                } else {
                    // 亚字节 lane 无法用字节地址表达，不能偷换成一个字节。
                    if types.scalar_bits(elem).is_none_or(|w| !w.is_multiple_of(8)) {
                        return Err(IrError::capability(
                            "GEP_SUBBYTE_LANE",
                            "GEP vector lane is not byte addressable",
                        ));
                    }
                    types.size_bytes(elem)
                };
                current = elem;
                stride
            };
            let source = f
                .dfg
                .value_type(value)
                .ok_or_else(|| invalid("missing GEP index type"))?;
            let TypeEntry::Int { bits: source_bits } = types.get(source) else {
                return Err(invalid("GEP index must be an integer"));
            };
            let value = match source_bits.cmp(&bits) {
                std::cmp::Ordering::Less => emit(f, block, Opcode::Sextend, &[value], int),
                std::cmp::Ordering::Greater => emit(f, block, Opcode::Ireduce, &[value], int),
                std::cmp::Ordering::Equal => value,
            };
            let stride = constant(f, block, stride, int, bits);
            let offset = emit(f, block, Opcode::Imul, &[value, stride], int);
            address = emit(f, block, Opcode::Iadd, &[address, offset], int);
        }
        let result = emit(f, block, Opcode::Inttoptr, &[address], pointer);
        let order = &mut f.dfg.block_mut(block).inst_order;
        let generated = order.split_off(tail);
        let position = order.iter().position(|i| *i == id).expect("GEP in block");
        order.splice(position..position, generated);
        let inst = f.dfg.inst_mut(id);
        inst.opcode = Opcode::Copy;
        inst.operands = smallvec::smallvec![result];
        inst.immediates.clear();
        f.refresh_inst_uses(id);
    }
    Ok(())
}

fn invalid(message: &str) -> IrError {
    IrError::Internal(message.into())
}

fn struct_index(f: &Function, value: Value) -> Result<u32, IrError> {
    let ValueDef::Inst(id, _) = f.dfg.value_data(value).def else {
        return Err(invalid("GEP struct index must be constant"));
    };
    let inst = f.dfg.inst_data(id);
    if inst.opcode != Opcode::Iconst {
        return Err(invalid("GEP struct index must be constant"));
    }
    let n = match inst.immediates.as_slice() {
        [Immediate::Const(c)] => f.constants.as_i64(*c),
        [Immediate::Int(n)] => Some(*n),
        [Immediate::Uint(n)] => i64::try_from(*n).ok(),
        _ => None,
    };
    n.and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| invalid("invalid GEP struct index"))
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

fn constant(f: &mut Function, block: Block, n: u32, ty: TypeId, bits: u32) -> Value {
    let c = f.constants.intern_int(i128::from(n), bits);
    let id = f.make_inst(
        Opcode::Iconst,
        block,
        smallvec::smallvec![],
        smallvec::smallvec![Immediate::Const(c)],
        &[ty],
        InstFlags::NONE,
    );
    f.dfg.inst_data(id).results[0]
}

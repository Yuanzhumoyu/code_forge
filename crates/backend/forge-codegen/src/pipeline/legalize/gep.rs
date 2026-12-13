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
        // `None` = 地址仍等于 base，不需要 ptrtoint；只有出现非零偏移才落到整数
        // 地址空间。stride == 1 时省掉 `imul idx, 1`；常量索引直接折叠偏移。
        let mut address: Option<Value> = None;
        for (index, &value) in original.operands.iter().skip(1).enumerate() {
            if index > 0 && matches!(types.get(current), TypeEntry::Struct { .. }) {
                let field = struct_index(f, value)?;
                let offset = types
                    .field_offset(current, field)
                    .ok_or_else(|| invalid("GEP struct index out of range"))?;
                current = types
                    .aggregate_elem_type(current, field)
                    .ok_or_else(|| invalid("GEP struct field missing"))?;
                if offset != 0 {
                    let offset = constant(f, block, offset, int, bits);
                    add_offset(f, block, &mut address, base, int, offset);
                }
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
            let const_index = if *source_bits == bits {
                iconst_bits(f, value)
            } else {
                None
            };
            let offset = if stride == 1 {
                let value = match source_bits.cmp(&bits) {
                    std::cmp::Ordering::Less => emit(f, block, Opcode::Sextend, &[value], int),
                    std::cmp::Ordering::Greater => emit(f, block, Opcode::Ireduce, &[value], int),
                    std::cmp::Ordering::Equal => value,
                };
                if iconst_bits(f, value) == Some(0) {
                    continue;
                }
                value
            } else if let Some(index_bits) = const_index {
                let raw = index_bits.wrapping_mul(u128::from(stride)) & bit_mask(bits);
                if raw == 0 {
                    continue;
                }
                constant_bits(f, block, raw, int, bits)
            } else {
                let value = match source_bits.cmp(&bits) {
                    std::cmp::Ordering::Less => emit(f, block, Opcode::Sextend, &[value], int),
                    std::cmp::Ordering::Greater => emit(f, block, Opcode::Ireduce, &[value], int),
                    std::cmp::Ordering::Equal => value,
                };
                let stride = constant(f, block, stride, int, bits);
                emit(f, block, Opcode::Imul, &[value, stride], int)
            };
            add_offset(f, block, &mut address, base, int, offset);
        }
        let result = match address {
            None => base,
            Some(address) => emit(f, block, Opcode::Inttoptr, &[address], pointer),
        };
        // 生成指令整体插到 GEP 之前；然后直接把 GEP 的结果替换掉（不再保留
        // Copy → 后端 mov）。若没有地址运算（零偏移），结果就是 base 本身。
        {
            let order = &mut f.dfg.block_mut(block).inst_order;
            let generated = order.split_off(tail);
            let position = order.iter().position(|i| *i == id).expect("GEP in block");
            order.splice(position..position, generated);
        }
        f.replace_all_uses_and_kill(id, &[result]);
    }
    Ok(())
}

fn add_offset(
    f: &mut Function,
    block: Block,
    address: &mut Option<Value>,
    base: Value,
    int: TypeId,
    offset: Value,
) {
    let current = match *address {
        Some(addr) => addr,
        None => emit(f, block, Opcode::Ptrtoint, &[base], int),
    };
    // 动态偏移放在 Iadd 左操作数：两地址 ISA 的「mov out, lhs; op out, rhs」
    // 在 lhs 于本指令后死亡时可与 out 合并消除复制；常量偏移保持右侧以命中
    // 目标立即数加规则（`imm0` 契约只看 operand1）。
    let dynamic_offset = iconst_bits(f, offset).is_none()
        && !matches!(
            f.dfg.value_def(offset).copied(),
            Some(ValueDef::Inst(ii, _))
                if matches!(
                    f.dfg.inst_data(ii).opcode,
                    Opcode::Uextend | Opcode::Sextend
                )
        );
    let operands = if dynamic_offset {
        [offset, current]
    } else {
        [current, offset]
    };
    *address = Some(emit(f, block, Opcode::Iadd, &operands, int));
}

fn bit_mask(bits: u32) -> u128 {
    if bits >= 128 {
        u128::MAX
    } else {
        (1u128 << bits) - 1
    }
}

fn iconst_bits(f: &Function, value: Value) -> Option<u128> {
    let ValueDef::Inst(id, 0) = f.dfg.value_data(value).def else {
        return None;
    };
    let inst = f.dfg.inst_data(id);
    if inst.opcode != Opcode::Iconst {
        return None;
    }
    match inst.immediates.as_slice() {
        [Immediate::Const(c)] => f.constants.bits(*c).map(|b| b.bits),
        [Immediate::Int(n)] => Some(u128::from(*n as u64)),
        [Immediate::Uint(n)] => Some(u128::from(*n)),
        _ => None,
    }
}

fn constant_bits(f: &mut Function, block: Block, raw: u128, ty: TypeId, bits: u32) -> Value {
    let masked = raw & bit_mask(bits);
    let signed = if bits < 128 && masked & (1u128 << (bits - 1)) != 0 {
        (masked | !bit_mask(bits)) as i128
    } else {
        masked as i128
    };
    let c = f.constants.intern_int(signed, bits);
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

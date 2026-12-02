//! 汇编寄存器是目标机器的载体，源值宽度、指针宽度和载体宽度分别处理。
//! 输入高位零扩展（Rust 未指定的高位可取零），输出仅保留源类型有效位。
use super::{ChangeSet, IrSize, LegalizeCtx, LegalizePass};
use crate::TargetMachine;
use crate::machine::inline_asm::{AsmOperand, AsmRegisterFile};
use forge_ir::*;

pub(crate) struct AsmOperandsPass;

impl<M: TargetMachine> LegalizePass<M> for AsmOperandsPass {
    fn name(&self) -> &'static str {
        "asm-operands"
    }

    fn run(&self, f: &mut Function, ctx: &mut LegalizeCtx<'_, M>) -> Result<ChangeSet, IrError> {
        if !f.dfg.insts().any(|(_, d)| {
            matches!(
                d.opcode,
                Opcode::InlineAsm | Opcode::AsmBr | Opcode::AsmResult
            )
        }) {
            return Ok(ChangeSet::default());
        }
        expand(
            f,
            &AsmRegisterFile::from_target(ctx.machine.reg_info().as_ref()),
        )
    }
}

/// 每个约束仍对应一个寄存器；宽值不能由 WideSplit 擅自改成多个汇编槽。
pub(super) fn expand(f: &mut Function, registers: &AsmRegisterFile) -> Result<ChangeSet, IrError> {
    let before = IrSize::of(f);
    let jobs: Vec<_> = f
        .dfg
        .insts()
        .filter(|(_, d)| {
            matches!(
                d.opcode,
                Opcode::InlineAsm | Opcode::AsmBr | Opcode::AsmResult
            )
        })
        .map(|(id, _)| id)
        .collect();
    // 先检查所有边；改写单个捕获时，其类型会暂时与其他出口不同。
    for &id in &jobs {
        if f.dfg.inst_data(id).opcode == Opcode::AsmBr {
            f.asm_output_captures(f.dfg.inst_data(id).block)?;
        }
    }
    for id in jobs {
        lower(f, id, registers)?;
    }
    Ok(IrSize::of(f).delta_to(before, false))
}

fn shape(f: &Function, v: Value, operand: &AsmOperand) -> Result<(TypeId, TypeId), IrError> {
    let ty = f
        .dfg
        .value_type(v)
        .ok_or_else(|| IrError::Semantic("untyped asm value".into()))?;
    let store = f.types.borrow();
    let pointer = store.is_ptr(ty);
    let integer = store.is_int(ty);
    let float = store.is_float(ty);
    let vector = store.is_vector(ty);
    let class = operand
        .register
        .ok_or_else(|| IrError::Semantic("asm value has no carrier".into()))?
        .class;
    let width = u32::from(operand.max_bits);
    let bits = store
        .scalar_bits(ty)
        .unwrap_or_else(|| store.size_bytes(ty) * 8);
    // 已合法化的完整整数载体可再次通过；窄源的有效位已由输出截断保留。
    let integer_carrier = class.is_int() && integer && bits == u32::from(class.bits());
    if bits == 0 || (bits > width && !integer_carrier) || store.is_scalable_vector(ty) {
        return Err(IrError::Semantic(format!(
            "asm value {ty:?} ({bits} bits) requires a single register of at most {width} bits"
        )));
    }
    drop(store);
    let carrier = if class.is_int() {
        if !(integer || float || pointer) {
            return Err(IrError::Unsupported(
                "asm integer registers require scalar values".into(),
            ));
        }
        f.types.int_ty(u32::from(class.bits()))
    } else if float || vector {
        ty
    } else if integer {
        // 整数位模式通过同宽浮点载体进入非整数寄存器，绝不执行数值转换。
        match bits {
            32 => TypeId::F32,
            64 => TypeId::F64,
            _ => {
                return Err(IrError::Unsupported(
                    "asm scalar bits require a supported noninteger register carrier".into(),
                ));
            }
        }
    } else {
        return Err(IrError::Unsupported("unsupported asm value shape".into()));
    };
    Ok((ty, carrier))
}

fn cast(f: &mut Function, at: Inst, op: Opcode, v: Value, ty: TypeId) -> Inst {
    let source = f.dfg.inst_data(at);
    let block = source.block;
    let loc = source.loc.clone();
    let id = f.make_inst(
        op,
        block,
        smallvec::smallvec![v],
        Default::default(),
        &[ty],
        InstFlags::NONE,
    );
    f.dfg.inst_mut(id).loc = loc;
    id
}

/// 类型改变只搬位模式。浮点的窄位图先转整数再扩宽，写回按相反顺序处理。
fn convert(
    f: &mut Function,
    at: Inst,
    mut value: Value,
    from: TypeId,
    to: TypeId,
) -> (Value, Vec<Inst>) {
    let mut insts = Vec::new();
    let mut emit = |f: &mut Function, op, ty| {
        let id = cast(f, at, op, value, ty);
        value = f.dfg.inst_data(id).results[0];
        insts.push(id);
    };
    if f.types.is_ptr(from) {
        emit(f, Opcode::Ptrtoint, to);
    } else if f.types.is_ptr(to) {
        emit(f, Opcode::Inttoptr, to);
    } else {
        let source_bits = f.types.scalar_bits(from).unwrap();
        let target_bits = f.types.scalar_bits(to).unwrap();
        if !f.types.is_int(from) && source_bits != target_bits {
            let integer = f.types.int_ty(source_bits);
            emit(f, Opcode::Bitcast, integer);
        }
        if source_bits != target_bits {
            let integer = f.types.int_ty(target_bits);
            emit(
                f,
                if source_bits < target_bits {
                    Opcode::Uextend
                } else {
                    Opcode::Ireduce
                },
                integer,
            );
        }
        if !f.types.is_int(to) || source_bits == target_bits {
            emit(f, Opcode::Bitcast, to);
        }
    }
    (value, insts)
}

fn lower(f: &mut Function, id: Inst, registers: &AsmRegisterFile) -> Result<(), IrError> {
    let source = f.dfg.inst_data(id).clone();
    let (constraints, ordinal) = if source.opcode == Opcode::AsmResult {
        let owner = f
            .dfg
            .blocks()
            .find_map(|(b, _)| {
                let asm = f.dfg.term_asm_br(b)?;
                asm.edges
                    .iter()
                    .any(|edge| edge.target == source.block)
                    .then_some(asm.constraints)
            })
            .ok_or_else(|| IrError::Semantic("asm capture has no owner".into()))?;
        let [Immediate::Uint(index)] = source.immediates.as_slice() else {
            return Err(IrError::Semantic("invalid asm capture ordinal".into()));
        };
        (owner, Some(*index as usize))
    } else {
        let Some(Immediate::String(constraints)) = source.immediates.first() else {
            return Err(IrError::Semantic("asm has no constraints".into()));
        };
        (*constraints, None)
    };
    let constraints = f.types.borrow().lookup_str(constraints).to_string();
    let specs = registers.resolve(&constraints)?;
    let input_specs: Vec<_> = specs.iter().filter(|s| s.role.input()).collect();
    let outputs: Vec<_> = specs.iter().filter(|s| s.role.output()).collect();
    let output_specs = if let Some(ordinal) = ordinal {
        vec![
            *outputs
                .get(ordinal)
                .ok_or_else(|| IrError::Semantic("asm capture ordinal out of bounds".into()))?,
        ]
    } else {
        outputs
    };
    // AsmBr 的其余 operands 是出口实参，可能是宽整数或浮点，不能按汇编槽改写。
    let inputs = if source.opcode == Opcode::AsmBr {
        f.dfg
            .term_asm_br(source.block)
            .ok_or_else(|| IrError::Semantic("invalid AsmBr encoding".into()))?
            .inputs
            .to_vec()
    } else {
        source.operands.to_vec()
    };
    let input_shapes: Vec<_> = inputs
        .iter()
        .zip(&input_specs)
        .map(|(&v, s)| shape(f, v, s))
        .collect::<Result<_, _>>()?;
    let output_shapes: Vec<_> = source
        .results
        .iter()
        .zip(&output_specs)
        .map(|(&v, s)| shape(f, v, s))
        .collect::<Result<_, _>>()?;
    if inputs.len() != input_shapes.len() || source.results.len() != output_shapes.len() {
        return Err(IrError::Semantic(
            "asm constraint/value count mismatch".into(),
        ));
    }
    let mut prefix = Vec::new();
    let mut suffix = Vec::new();
    for (index, (&value, &(ty, carrier))) in inputs.iter().zip(&input_shapes).enumerate() {
        if ty == carrier {
            continue;
        }
        let (extended, conversions) = convert(f, id, value, ty, carrier);
        f.dfg.inst_mut(id).operands[index] = extended;
        prefix.extend(conversions);
    }
    f.refresh_inst_uses(id);
    for (&value, &(ty, carrier)) in source.results.iter().zip(&output_shapes) {
        if ty == carrier {
            continue;
        }
        f.dfg.set_value_type(value, carrier);
        let (reduced, conversions) = convert(f, id, value, carrier, ty);
        f.replace_all_uses(value, reduced);
        let first = conversions[0];
        f.dfg.inst_mut(first).operands[0] = value;
        f.refresh_inst_uses(first);
        suffix.extend(conversions);
    }
    let capture_end = (source.opcode == Opcode::AsmResult).then(|| {
        f.dfg
            .block(source.block)
            .inst_order
            .iter()
            .rposition(|&i| f.dfg.inst_data(i).opcode == Opcode::AsmResult)
            .unwrap()
            + 1
    });
    let order = &mut f.dfg.block_mut(source.block).inst_order;
    order.truncate(order.len() - prefix.len() - suffix.len());
    if source.opcode == Opcode::AsmBr {
        // 终结符不在 inst_order 内；输入准备紧接在其前面。
        order.extend(prefix);
    } else {
        let pos = order
            .iter()
            .position(|&i| i == id)
            .expect("live asm instruction");
        // 所有捕获必须相邻。截断和指针转换都放在完整捕获前缀之后，
        // 否则第一个结果的转换可能在后续输出仍占着物理寄存器时破坏它们。
        let after = capture_end.unwrap_or(pos + 1);
        order.splice(after..after, suffix);
        order.splice(pos..pos, prefix);
    }
    Ok(())
}

#[cfg(test)]
mod tests;

//! lane 的标量运算与精确对象表示；动态索引用选择表达，不计算越界内存地址。
use super::memory::{copy, load, scalar_load, select, slot, store, zero};
use super::*;

pub(super) fn validate(f: &Function, d: &Instruction) -> Result<(), IrError> {
    let allowed = matches!(
        d.opcode,
        Opcode::Vconst
            | Opcode::Copy
            | Opcode::Select
            | Opcode::Vadd
            | Opcode::Vsub
            | Opcode::Vmul
            | Opcode::Vdiv
            | Opcode::Vneg
            | Opcode::Vabs
            | Opcode::Vextract
            | Opcode::Vinsert
            | Opcode::Vbitcast
            | Opcode::Bitcast
            | Opcode::Vbroadcast
            | Opcode::Vsplit
            | Opcode::Vconcat
            | Opcode::ShuffleVector
            | Opcode::Load
            | Opcode::Store
            | Opcode::Fload
            | Opcode::Fstore
            | Opcode::Call
            | Opcode::CallIndirect
    );
    if !allowed {
        return Err(unsupported(format!(
            "向量指令 {:?} 尚无 lane 表示",
            d.opcode
        )));
    }
    if matches!(
        d.opcode,
        Opcode::Load | Opcode::Store | Opcode::Fload | Opcode::Fstore
    ) && (d.mem_flags.is_volatile() || d.flags.contains(InstFlags::ATOMIC))
    {
        return Err(unsupported(
            "不能把单次 volatile/atomic 向量访问改为多次标量访问",
        ));
    }
    for v in d.operands.iter().chain(&d.results) {
        let ty = f
            .dfg
            .value_type(*v)
            .ok_or_else(|| IrError::Semantic("向量指令值缺少类型".into()))?;
        if f.types.borrow().is_vector(ty) {
            shape(f, ty)?;
        }
    }
    let expected = match d.opcode {
        Opcode::Vconst => Some(0),
        Opcode::Copy
        | Opcode::Vneg
        | Opcode::Vabs
        | Opcode::Vbitcast
        | Opcode::Bitcast
        | Opcode::Vbroadcast
        | Opcode::Vsplit
        | Opcode::Load
        | Opcode::Fload => Some(1),
        Opcode::Vadd
        | Opcode::Vsub
        | Opcode::Vmul
        | Opcode::Vdiv
        | Opcode::Vextract
        | Opcode::Vconcat
        | Opcode::Store
        | Opcode::Fstore => Some(2),
        Opcode::Select | Opcode::Vinsert => Some(3),
        _ => None,
    };
    if expected.is_some_and(|n| d.operands.len() != n) {
        return Err(IrError::Semantic("向量指令操作数数量不匹配".into()));
    }
    if !matches!(d.opcode, Opcode::Call | Opcode::CallIndirect)
        && d.results.len() != usize::from(!matches!(d.opcode, Opcode::Store | Opcode::Fstore))
    {
        return Err(IrError::Semantic("向量指令结果数量不匹配".into()));
    }
    Ok(())
}

pub(super) fn rewrite(
    e: &mut Emit<'_>,
    d: &Instruction,
    parts: &Parts,
) -> Result<Vec<Value>, IrError> {
    let result_ty = d.results.first().and_then(|v| e.f.dfg.value_type(*v));
    let ty = result_ty.unwrap_or_else(|| e.f.dfg.value_type(d.operands[0]).unwrap());
    let values = |v: Value| parts.get(&v).cloned().unwrap_or_else(|| vec![v]);
    let require_same = |f: &Function, expected: TypeId, args: &[Value]| -> Result<(), IrError> {
        if args.iter().any(|v| f.dfg.value_type(*v) != Some(expected)) {
            Err(IrError::Semantic("向量操作类型不匹配".into()))
        } else {
            Ok(())
        }
    };
    let output = match d.opcode {
        Opcode::Vconst => {
            let (element, count, bytes) = shape(e.f, ty)?;
            let Some(Immediate::Const(id)) = d.immediates.first() else {
                return Err(IrError::Semantic("向量常量缺少池句柄".into()));
            };
            let data =
                e.f.constants
                    .vector(*id)
                    .ok_or_else(|| IrError::Semantic("向量常量句柄非法".into()))?
                    .to_vec();
            let endian = e.f.constants.vector_endian(*id).unwrap();
            if data.len() != count * bytes as usize {
                return Err(IrError::Semantic("向量常量字节数不匹配".into()));
            }
            let float = e.f.types.borrow().is_float(element);
            data.chunks_exact(bytes as usize)
                .map(|chunk| {
                    // 常量自带端序描述的是每个元素位模式；目标端序由后续有类型访存落实。
                    let mut bits = Big::from_u64(0);
                    for (index, byte) in chunk.iter().enumerate() {
                        let shift = if endian == Endianness::Little {
                            index
                        } else {
                            chunk.len() - 1 - index
                        };
                        bits = bits + (Big::from_u64(u64::from(*byte)) << (shift * 8));
                    }
                    let id = if bytes <= 16 {
                        if !float {
                            e.f.constants
                                .intern_int(bits.trunc_to_u128() as i128, bytes * 8)
                        } else {
                            e.f.constants.intern_bits(forge_ir::ir::constant::BitValue {
                                bits: bits.trunc_to_u128(),
                                width: bytes * 8,
                            })
                        }
                    } else {
                        e.f.constants.intern_big(bits)
                    };
                    e.value(
                        if float {
                            Opcode::Fconst
                        } else {
                            Opcode::Iconst
                        },
                        &[],
                        &[Immediate::Const(id)],
                        element,
                    )
                })
                .collect()
        }
        Opcode::Copy => {
            require_same(e.f, ty, &d.operands)?;
            values(d.operands[0])
        }
        Opcode::Load | Opcode::Fload => {
            let object = slot(e, ty);
            // 外部地址可能是 packed；先精确复制字节，再在私有对齐对象内按 lane 读取。
            copy(e, d.operands[0], object, ty, d, true)?;
            load(e, object, ty)?
        }
        Opcode::Store | Opcode::Fstore => {
            let object = slot(e, ty);
            store(e, object, ty, &values(d.operands[0]))?;
            copy(e, object, d.operands[1], ty, d, false)?;
            Vec::new()
        }
        Opcode::Vadd | Opcode::Vsub | Opcode::Vmul | Opcode::Vdiv => {
            require_same(e.f, ty, &d.operands)?;
            let (element, _, _) = shape(e.f, ty)?;
            let float = e.f.types.borrow().is_float(element);
            let op = match (d.opcode, float) {
                (Opcode::Vadd, true) => Opcode::Fadd,
                (Opcode::Vsub, true) => Opcode::Fsub,
                (Opcode::Vmul, true) => Opcode::Fmul,
                (Opcode::Vdiv, true) => Opcode::Fdiv,
                (Opcode::Vadd, false) => Opcode::Iadd,
                (Opcode::Vsub, false) => Opcode::Isub,
                (Opcode::Vmul, false) => Opcode::Imul,
                _ => return Err(unsupported("整数 Vdiv 未声明有符号或无符号除法语义")),
            };
            values(d.operands[0])
                .into_iter()
                .zip(values(d.operands[1]))
                .map(|(a, b)| {
                    let result = e.binary(op, a, b, element);
                    if let Some(ValueDef::Inst(id, _)) = e.f.dfg.value_def(result).copied() {
                        e.f.dfg.inst_mut(id).flags = d.flags;
                    }
                    result
                })
                .collect()
        }
        Opcode::Vneg | Opcode::Vabs => {
            require_same(e.f, ty, &d.operands)?;
            let (element, _, _) = shape(e.f, ty)?;
            if !e.f.types.borrow().is_float(element) {
                return Err(unsupported("Vneg/Vabs 的符号位语义要求浮点元素"));
            }
            values(d.operands[0])
                .into_iter()
                .map(|v| {
                    e.value(
                        if d.opcode == Opcode::Vneg {
                            Opcode::Fneg
                        } else {
                            Opcode::Fabs
                        },
                        &[v],
                        &[],
                        element,
                    )
                })
                .collect()
        }
        Opcode::Vbroadcast => {
            let (element, count, _) = shape(e.f, ty)?;
            require_same(e.f, element, &d.operands)?;
            vec![d.operands[0]; count]
        }
        Opcode::Vextract | Opcode::Vinsert => {
            let vector_ty = e.f.dfg.value_type(d.operands[0]).unwrap();
            let (element, _, _) = shape(e.f, vector_ty)?;
            let mut items = values(d.operands[0]);
            let index = d.operands[if d.opcode == Opcode::Vextract { 1 } else { 2 }];
            let index_ty = e.f.dfg.value_type(index).unwrap();
            let index_bits =
                e.f.types
                    .scalar_bits(index_ty)
                    .filter(|_| e.f.types.borrow().is_int(index_ty))
                    .ok_or_else(|| IrError::Semantic("lane 下标必须为整数".into()))?;
            if d.opcode == Opcode::Vextract {
                if ty != element {
                    return Err(IrError::Semantic("抽取结果元素类型不匹配".into()));
                }
            } else {
                require_same(e.f, element, &d.operands[1..2])?;
                if ty != vector_ty {
                    return Err(IrError::Semantic("插入结果向量类型不匹配".into()));
                }
            }
            let mut selected = zero(e, element);
            for (lane, item) in items.iter_mut().enumerate() {
                if index_bits < usize::BITS && lane >= (1usize << index_bits) {
                    continue;
                }
                let number = e.constant(lane as u32, index_ty);
                let match_lane = e.compare(IntCC::Eq, index, number);
                if d.opcode == Opcode::Vextract {
                    selected = select(e, match_lane, *item, selected, element);
                } else {
                    *item = select(e, match_lane, d.operands[1], *item, element);
                }
            }
            // 越界结果属于 poison：选择确定代表值，不读取未初始化或越界字节。
            if d.opcode == Opcode::Vextract {
                vec![selected]
            } else {
                items
            }
        }
        Opcode::Select => {
            require_same(e.f, ty, &d.operands[1..])?;
            let (element, _, _) = shape(e.f, ty)?;
            if e.f.dfg.value_type(d.operands[0]) != Some(TypeId::BOOL) {
                return Err(unsupported("向量掩码 Select 需要独立谓词表示"));
            }
            values(d.operands[1])
                .into_iter()
                .zip(values(d.operands[2]))
                .map(|(a, b)| select(e, d.operands[0], a, b, element))
                .collect()
        }
        Opcode::Vbitcast | Opcode::Bitcast => {
            let from = e.f.dfg.value_type(d.operands[0]).unwrap();
            let total_bits = |f: &Function, ty: TypeId| {
                let t = f.types.borrow();
                t.scalar_bits(ty).or_else(|| {
                    t.element_type(ty)
                        .and_then(|element| t.scalar_bits(element))
                        .zip(t.vector_len(ty))
                        .and_then(|(bits, count)| bits.checked_mul(count))
                })
            };
            if total_bits(e.f, from).is_none() || total_bits(e.f, from) != total_bits(e.f, ty) {
                return Err(IrError::Semantic("向量 bitcast 位宽不匹配".into()));
            }
            // 同一私有对象交换完整位模式，既支持元素位宽变化，也保留目标端序。
            let object_ty = if e.f.types.borrow().is_vector(from) {
                from
            } else {
                ty
            };
            let align =
                e.f.types
                    .borrow()
                    .alignment(from)
                    .max(e.f.types.borrow().alignment(ty));
            let object = e.value(
                Opcode::Alloca,
                &[],
                &AllocaInfo {
                    element: object_ty,
                    count: 1,
                    align,
                    address_space: 0,
                }
                .immediates(),
                TypeId::PTR,
            );
            if e.f.types.borrow().is_vector(from) {
                store(e, object, from, &values(d.operands[0]))?;
            } else {
                e.store(d.operands[0], object);
            }
            if e.f.types.borrow().is_vector(ty) {
                load(e, object, ty)?
            } else {
                vec![scalar_load(e, object, ty)]
            }
        }
        Opcode::Vsplit => {
            let (element, count, _) = shape(e.f, ty)?;
            let from = e.f.dfg.value_type(d.operands[0]).unwrap();
            if shape(e.f, from)?.0 != element {
                return Err(IrError::Semantic("分片元素类型不匹配".into()));
            }
            let fragment = match d.immediates.first() {
                Some(Immediate::Uint(v)) => usize::try_from(*v).ok(),
                Some(Immediate::Int(v)) => usize::try_from(*v).ok(),
                _ => None,
            }
            .ok_or_else(|| IrError::Semantic("分片索引非法".into()))?;
            let start = fragment
                .checked_mul(count)
                .ok_or_else(|| IrError::Semantic("分片索引溢出".into()))?;
            values(d.operands[0])
                .get(start..start.saturating_add(count))
                .ok_or_else(|| IrError::Semantic("分片索引越界".into()))?
                .to_vec()
        }
        Opcode::ShuffleVector => {
            let shuffle = VectorShuffle::decode_inst(d, &e.f.dfg, &e.f.types.borrow())
                .map_err(|detail| IrError::Semantic(detail.into()))?;
            let source: Vec<_> = shuffle.inputs.iter().flat_map(|v| values(*v)).collect();
            shuffle
                .lanes
                .iter()
                .map(|lane| match *lane {
                    ShuffleLane::Index(index) => source[index as usize],
                    ShuffleLane::Poison => zero(e, shuffle.element),
                })
                .collect()
        }
        Opcode::Vconcat => {
            let (element, count, _) = shape(e.f, ty)?;
            if d.operands.iter().any(|v| {
                shape(e.f, e.f.dfg.value_type(*v).unwrap())
                    .map(|s| s.0 != element)
                    .unwrap_or(true)
            }) {
                return Err(IrError::Semantic("拼接元素类型不匹配".into()));
            }
            let result: Vec<_> = d.operands.iter().flat_map(|v| values(*v)).collect();
            if result.len() != count {
                return Err(IrError::Semantic("拼接结果长度不匹配".into()));
            }
            result
        }
        _ => return Err(unsupported(format!("向量指令 {:?} 尚未展开", d.opcode))),
    };
    Ok(output)
}

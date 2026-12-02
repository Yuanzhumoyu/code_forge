//! 将原始 ABI 计划投影到物化后的参数序列，保持整签名已分配的寄存器与栈偏移。
//! 此处不调用分类器；拆开后的标量不能重新竞争寄存器，否则跨池分组会失真。
use crate::IrError;
use forge_abi::{AbiPlan, ArgLoc, Extension, Placement, Purpose, RetLoc};
use forge_ir::*;

#[derive(Default)]
pub(crate) struct AbiProjection {
    /// 入口实际保存的 SSA 指针，允许显式栈参数在物化后不再属于 formals。
    pub entry_sret_value: Option<Value>,
    /// 物化前的外部调用契约；栈参数仍属于函数签名。
    pub original_entry: Option<AbiPlan>,
    pub entry: Option<AbiPlan>,
    pub calls: forge_ir::entity::map::SecondaryMap<Inst, AbiPlan>,
}

fn project(
    mut plan: AbiPlan,
    shape: (usize, usize),
    materialized_sret: bool,
    changed: &std::collections::HashSet<usize>,
    pointer_bytes: u32,
    call: bool,
) -> Result<AbiPlan, IrError> {
    let (count, results) = shape;
    let mut args = Vec::new();
    if materialized_sret {
        let location = plan
            .hidden
            .sret
            .clone()
            .ok_or_else(|| IrError::Internal("间接返回缺少 sret 地址落点".into()))?;
        if let forge_abi::PointerLoc::Reg(reg) = location {
            args.push(ArgLoc {
                what: "<sret>".into(),
                index: Some(0),
                size: pointer_bytes,
                place: Placement::Reg {
                    reg,
                    ext: Extension::None,
                    purpose: Purpose::StructReturn,
                },
                parts: vec![],
                copies: vec![],
            });
        }
        plan.ret = RetLoc::Void;
    }
    for arg in plan.args {
        if !arg.index.is_some_and(|index| changed.contains(&index)) {
            args.push(arg);
            continue;
        }
        if matches!(
            arg.place,
            Placement::StackByVal { .. } | Placement::Stack { .. }
        ) {
            // 栈参数的装载/存储已显式物化；移除参数不意味着重排 plan.stack
            // 或重算 va_start 的命名边界，入口与调用者保持同一原始物理契约。
            continue;
        }
        let parts = arg.parts.clone();
        if !parts.is_empty() {
            for (part_index, (part, reg)) in parts.iter().zip(arg.place.reg_refs()).enumerate() {
                args.push(ArgLoc {
                    what: arg.what.clone(),
                    index: None,
                    size: part.carrier.bits().div_ceil(8),
                    place: Placement::Reg {
                        reg: reg.clone(),
                        ext: Extension::None,
                        purpose: Purpose::Normal,
                    },
                    parts: vec![],
                    // 每个物化参数只携带其源片段的副本，源序号归零。
                    copies: arg
                        .copies
                        .iter()
                        .filter(|copy| copy.part == part_index)
                        .map(|copy| forge_abi::ArgumentCopy {
                            part: 0,
                            reg: copy.reg.clone(),
                        })
                        .collect(),
                });
            }
        } else if matches!(arg.place, Placement::Ignore) && arg.size == 0 {
            continue;
        } else if let Placement::Indirect { pointer, .. } = &arg.place {
            if matches!(pointer, forge_abi::PointerLoc::Stack { .. }) {
                // 栈指针自身也已显式装载/存储，不留下供序言或调用发射重做的参数。
                continue;
            }
            // 对象已在 IR 中物化为地址；保留指针的原始寄存器或栈落点。
            // 副本区偏移不能用于传指针，两者属于不同的存储区域。
            args.push(ArgLoc {
                what: arg.what,
                index: None,
                size: pointer_bytes,
                place: pointer.as_placement(),
                parts: vec![],
                copies: vec![],
            });
        } else {
            args.push(arg);
        }
    }
    if call {
        // 值已追加到 IR 调用操作数；消费原始计划的物理落点，不重新统计拆分后的参数。
        for meta in std::mem::take(&mut plan.hidden.variadic) {
            args.push(ArgLoc {
                what: "<variadic>".into(),
                index: None,
                size: meta.carrier.bits() / 8,
                place: Placement::Reg {
                    reg: meta.reg,
                    ext: Extension::None,
                    purpose: Purpose::VariadicMeta,
                },
                parts: vec![],
                copies: vec![],
            });
        }
    }
    if args.len() != count {
        return Err(IrError::Internal(format!(
            "ABI 参数投影不一致：计划 {}，IR {count}",
            args.len()
        )));
    }
    for (index, arg) in args.iter_mut().enumerate() {
        arg.index = Some(index);
    }
    let expected_results = match &plan.ret {
        RetLoc::Void => 0,
        RetLoc::Indirect { .. } => {
            return Err(IrError::Internal("间接返回必须在 ABI 投影前物化".into()));
        }
        other => other.reg_refs().count(),
    };
    if expected_results != results {
        return Err(IrError::Internal(format!(
            "ABI 返回投影不一致：计划 {expected_results}，IR {results}",
        )));
    }
    plan.args = args;
    plan.ret_parts = vec![vec![]; results];
    Ok(plan)
}

pub(super) fn finish(
    func: &Function,
    edges: &super::plan::AbiEdges,
    sret: bool,
) -> Result<AbiProjection, IrError> {
    // 入口与调用投影处于同一只读阶段，签名和地址载体共用这一快照。
    let store = func.types.borrow();
    let signature = store.get_signature(func.signature);
    let pointer_bytes = store.size_bytes(TypeId::PTR);
    let entry = edges
        .entry_plan
        .clone()
        .map(|plan| {
            project(
                plan,
                (signature.params.len(), signature.returns.len()),
                sret,
                &edges.params.iter().map(|edge| edge.index).collect(),
                pointer_bytes,
                false,
            )
        })
        .transpose()?;
    let mut calls = forge_ir::entity::map::SecondaryMap::new();
    for (id, plan) in edges.call_plans.iter() {
        let inst = func.dfg.inst_data(id);
        let skip = usize::from(inst.opcode == Opcode::CallIndirect);
        let sret = matches!(edges.call_result_of(id), Some(RetLoc::Indirect { .. }));
        let mut projected = project(
            plan.clone(),
            (inst.operands.len() - skip, inst.results.len()),
            sret,
            &edges
                .call_args
                .iter()
                .filter(|edge| edge.inst == id)
                .map(|edge| edge.index)
                .collect(),
            pointer_bytes,
            true,
        )?;
        // 参数位置仍由原始计划固定；显式整数扩展只改变最终 SSA 载体的搬运宽度。
        for (arg, value) in projected
            .args
            .iter_mut()
            .zip(inst.operands.iter().skip(skip))
        {
            if matches!(
                arg.place,
                Placement::Reg {
                    ext: Extension::SignExt | Extension::ZeroExt,
                    ..
                }
            ) {
                let ty = func
                    .dfg
                    .value_type(*value)
                    .ok_or_else(|| IrError::Internal("投影实参缺少类型".into()))?;
                if store.is_int(ty) {
                    arg.size = store.size_bytes(ty);
                }
            }
        }
        calls.insert(id, projected);
    }
    Ok(AbiProjection {
        entry_sret_value: None,
        original_entry: edges.entry_plan.clone(),
        entry,
        calls,
    })
}

#[cfg(test)]
mod metadata_tests {
    use super::*;

    #[test]
    fn sparse_call_plans_preserve_ir_order_and_physical_projection() {
        let types = TypeContext::new();
        let mut builder = FunctionBuilder::new(
            "sparse_calls",
            types.clone(),
            FunctionSignature::new(&[(TypeId::I8, "narrow")], &[]),
        );
        let (block, args) = builder.create_entry_block();
        let attrs = [ParamAttributes {
            signext: true,
            ..Default::default()
        }];
        builder.const_int(1, TypeId::I8);
        builder.call_with_site(FuncRef::new(0), &args, &[], &attrs, Default::default());
        builder.const_int(2, TypeId::I8);
        builder.call(FuncRef::new(0), &args, &[]);
        builder.const_int(3, TypeId::I8);
        builder.call_with_site(FuncRef::new(0), &args, &[], &attrs, Default::default());
        builder.ret(&[]);
        let mut function = builder.finish().unwrap();
        let calls: Vec<_> = function
            .dfg
            .insts()
            .filter(|(_, data)| data.opcode == Opcode::Call)
            .map(|(id, _)| id)
            .collect();
        let [first, removed, second] = calls.as_slice() else {
            panic!("three calls");
        };
        let (first, removed, second) = (*first, *removed, *second);
        function.kill_inst(removed);
        // 指令分配序和实际执行序相反；两次调用不依赖中间常量。
        let order = &mut function.dfg.block_mut(block).inst_order;
        let a = order.iter().position(|id| *id == first).unwrap();
        let b = order.iter().position(|id| *id == second).unwrap();
        order.swap(a, b);
        let mut edges = super::super::plan::plan_abi_edges(
            &function,
            &crate::x86::TargetMachine::new(),
            &forge_abi::builtin::registry().unwrap(),
            "sysv64",
            None,
        )
        .unwrap();
        assert_eq!(edges.plans, 3, "入口及两个存活调用各规划一次");
        assert!(edges.call_plans.get(Inst::new(0)).is_none());
        assert!(edges.call_plans.get(removed).is_none());
        assert!(edges.call_plans.get(Inst::new(999)).is_none());
        assert_eq!(
            edges
                .call_plans
                .iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>(),
            [first, second]
        );
        assert_eq!(edges.call_plans[first], edges.call_plans[second]);
        let original = edges.call_plans[first].clone();
        for (id, byte) in [(first, 0x31), (second, 0x52)] {
            edges.call_plans[id].hidden.variadic = vec![forge_abi::VariadicValue {
                reg: forge_abi::RegRef::new(0, 0, RegClass::GPR(8), "metadata"),
                carrier: forge_abi::Carrier::Integer { bits: 8 },
                bytes: vec![byte],
            }];
        }
        super::super::agg_call::expand_integer_extensions(&mut function, &edges).unwrap();
        let first_arg = function.dfg.inst_data(first).operands[0];
        let second_arg = function.dfg.inst_data(second).operands[0];
        assert!(
            second_arg.index() < first_arg.index(),
            "扩展按执行序分配 SSA 值"
        );
        super::super::agg_call::metadata::expand(&mut function, &edges).unwrap();
        let mut constant_ids = Vec::new();
        for (id, expected) in [(second, 0x52), (first, 0x31)] {
            let operand = function.dfg.inst_data(id).operands[1];
            let (definition, data) = function
                .dfg
                .insts()
                .find(|(_, data)| data.results.contains(&operand))
                .unwrap();
            let Immediate::Const(constant) = data.immediates[0] else {
                panic!("metadata constant");
            };
            assert_eq!(function.constants.bits(constant).unwrap().bits, expected);
            constant_ids.push(constant.raw());
            let order = &function.dfg.block(block).inst_order;
            assert!(
                order.iter().position(|inst| *inst == definition).unwrap()
                    < order.iter().position(|inst| *inst == id).unwrap()
            );
        }
        assert!(
            constant_ids[0] < constant_ids[1],
            "元信息按执行序写入常量池"
        );
        let projection = finish(&function, &edges, false).unwrap();
        assert!(projection.calls.get(removed).is_none());
        assert_eq!(projection.calls[first], projection.calls[second]);
        for id in [first, second] {
            let projected = &projection.calls[id];
            assert_eq!(projected.args[0].place, original.args[0].place);
            assert_eq!(projected.stack, original.stack);
            assert_eq!(projected.ret, original.ret);
            assert!(projected.hidden.variadic.is_empty());
        }
        function.use_lists.verify(&function.dfg).unwrap();
        Verifier::with_ctx(types).verify(&function).unwrap();
    }

    #[test]
    fn metadata_constants_and_projection_preserve_original_protocol_values() {
        for bytes in [1u32, 2, 3, 4, 8] {
            for endian in [Endianness::Little, Endianness::Big] {
                for indirect in [false, true] {
                    let types = TypeContext::new();
                    types
                        .borrow_mut()
                        .data_layout
                        .pointer_layout
                        .insert(0, (bytes, bytes.next_power_of_two()));
                    types.borrow_mut().data_layout.endianness = endian;
                    let mut builder =
                        FunctionBuilder::new("metadata", types, FunctionSignature::new(&[], &[]));
                    let (block, _) = builder.create_entry_block();
                    builder.call(FuncRef::new(0), &[], &[]);
                    builder.ret(&[]);
                    let mut function = builder.finish().unwrap();
                    let call = function.dfg.block(block).inst_order[0];
                    if indirect {
                        // 目标地址始终是第一个操作数，不占协议值或用户参数的位置。
                        let constant = function.constants.intern_int(0, bytes * 8);
                        let inst = function.make_inst(
                            Opcode::Iconst,
                            block,
                            smallvec::smallvec![],
                            smallvec::smallvec![Immediate::Const(constant)],
                            &[TypeId::PTR],
                            InstFlags::NONE,
                        );
                        let target = function.dfg.inst_data(inst).results[0];
                        let order = &mut function.dfg.block_mut(block).inst_order;
                        order.pop();
                        order.insert(0, inst);
                        function.dfg.inst_mut(call).opcode = Opcode::CallIndirect;
                        function.dfg.inst_mut(call).operands.push(target);
                        function.refresh_inst_uses(call);
                    }
                    let mut plan = crate::pipeline::abi_target::plan_for_signature(
                        &crate::x86::TargetMachine::new(),
                        &forge_abi::builtin::registry().unwrap(),
                        "win64",
                        &forge_abi::Signature::new(vec![], None),
                        forge_abi::TyView::ptr(8),
                    )
                    .unwrap();
                    plan.variadic = true;
                    plan.hidden.variadic = vec![
                        forge_abi::VariadicValue {
                            reg: forge_abi::RegRef::new(0, 51, RegClass::KReg(8), "count"),
                            carrier: forge_abi::Carrier::Integer { bits: 8 },
                            bytes: vec![3],
                        },
                        forge_abi::VariadicValue {
                            reg: forge_abi::RegRef::new(1, 17, RegClass::VEC(24), "span"),
                            carrier: forge_abi::Carrier::Integer { bits: 24 },
                            bytes: vec![3, 2, 0x81],
                        },
                        forge_abi::VariadicValue {
                            reg: forge_abi::RegRef::new(2, 23, RegClass::VEC(256), "wide"),
                            carrier: forge_abi::Carrier::Integer { bits: 256 },
                            bytes: vec![0xa5; 32],
                        },
                        forge_abi::VariadicValue {
                            reg: forge_abi::RegRef::new(3, 25, RegClass::VEC(4096), "vector"),
                            carrier: forge_abi::Carrier::Vector { bits: 4096 },
                            bytes: (0..512).map(|n| (n * 7 + 3) as u8).collect(),
                        },
                        forge_abi::VariadicValue {
                            reg: forge_abi::RegRef::new(4, 29, RegClass::FPR(64), "float"),
                            carrier: forge_abi::Carrier::Float {
                                format: forge_ir::ir::types::FloatFmt::F64,
                            },
                            bytes: (-9.5f64).to_bits().to_le_bytes().to_vec(),
                        },
                    ];
                    for format in [
                        forge_ir::ir::types::FloatFmt::F16,
                        forge_ir::ir::types::FloatFmt::BF16,
                        forge_ir::ir::types::FloatFmt::new(7, 16),
                        forge_ir::ir::types::FloatFmt::F128,
                        forge_ir::ir::types::FloatFmt::new(15, 240),
                    ] {
                        plan.hidden.variadic.push(forge_abi::VariadicValue {
                            reg: forge_abi::RegRef::new(5, 31, RegClass::FPR(256), "custom"),
                            carrier: forge_abi::Carrier::Float { format },
                            bytes: vec![0xa5; usize::from(format.total_bits() / 8)],
                        });
                    }
                    let mut edges = super::super::plan::AbiEdges::default();
                    edges.call_plans.insert(call, plan.clone());
                    super::super::agg_call::metadata::expand(&mut function, &edges).unwrap();
                    let args = &function.dfg.inst_data(call).operands[usize::from(indirect)..];
                    assert_eq!(args.len(), plan.hidden.variadic.len());
                    for (arg, meta) in args.iter().zip(&plan.hidden.variadic) {
                        if let forge_abi::Carrier::Float { format } = meta.carrier {
                            assert_eq!(
                                function
                                    .types
                                    .borrow()
                                    .get(function.dfg.value_type(*arg).unwrap()),
                                &TypeEntry::Float { fmt: format }
                            );
                        }
                        assert_eq!(
                            function
                                .types
                                .borrow()
                                .size_bytes(function.dfg.value_type(*arg).unwrap())
                                * 8,
                            meta.carrier.bits()
                        );
                        let definition = function
                            .dfg
                            .insts()
                            .find(|(_, data)| data.results.contains(arg))
                            .unwrap();
                        let Immediate::Const(id) = definition.1.immediates[0] else {
                            panic!("constant")
                        };
                        if matches!(meta.carrier, forge_abi::Carrier::Vector { .. }) {
                            assert_eq!(definition.1.opcode, Opcode::Vconst);
                            let mut object = function.constants.vector(id).unwrap().to_vec();
                            assert_eq!(function.constants.vector_endian(id), Some(endian));
                            if endian == Endianness::Big {
                                object.reverse();
                            }
                            assert_eq!(object, meta.bytes);
                        } else if meta.carrier.bits() > 128 {
                            // 超过紧凑表示的完整高位仍须存在，不能经宿主整数截断。
                            assert_eq!(
                                definition.1.opcode,
                                if matches!(meta.carrier, forge_abi::Carrier::Float { .. }) {
                                    Opcode::Fconst
                                } else {
                                    Opcode::Iconst
                                }
                            );
                            assert_eq!(
                                function.constants.as_big(id).unwrap(),
                                meta.bytes.iter().rev().fold(
                                    forge_ir::util::big::Big::U_ZERO,
                                    |value, byte| {
                                        (value << 8) + forge_ir::util::big::Big::from(*byte)
                                    }
                                )
                            );
                        } else {
                            let expected =
                                if matches!(meta.carrier, forge_abi::Carrier::Float { .. }) {
                                    Opcode::Fconst
                                } else {
                                    Opcode::Iconst
                                };
                            assert_eq!(definition.1.opcode, expected);
                            let bits = function.constants.bits(id).unwrap();
                            assert_eq!(&bits.bits.to_le_bytes()[..meta.bytes.len()], meta.bytes);
                        }
                        let order = &function.dfg.block(block).inst_order;
                        assert!(
                            order.iter().position(|i| *i == definition.0).unwrap()
                                < order.iter().position(|i| *i == call).unwrap()
                        );
                    }
                    function.use_lists.verify(&function.dfg).unwrap();
                    let projected = finish(&function, &edges, false)
                        .unwrap()
                        .calls
                        .remove(call)
                        .unwrap();
                    assert!(projected.hidden.variadic.is_empty());
                    for (arg, meta) in projected.args.iter().zip(&plan.hidden.variadic) {
                        assert_eq!(arg.size, meta.carrier.bits() / 8);
                        assert_eq!(arg.place.as_reg().unwrap(), &meta.reg);
                        assert!(matches!(
                            arg.place,
                            Placement::Reg {
                                purpose: Purpose::VariadicMeta,
                                ..
                            }
                        ));
                    }
                }
            }
        }
    }
}

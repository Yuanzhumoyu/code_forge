//! 调用两侧都使用计划物理身份：无整数搬运、非零返回槽及独立寄存器文件。
use forge_codegen::{LowerCtx, TargetMachine};
use forge_ir::{RegClass, TypeContext, TypeId};
use forge_isa_runtime::machine::inst::{MachineInst, OperandRole};
use std::sync::Arc;

include!("isa/declarations/abi_call_moves.rs");

fn plan(class: RegClass, count: usize) -> forge_abi::AbiPlan {
    let machine = target::TargetMachine::new();
    let mut registry = forge_abi::AbiRegistry::new();
    registry.insert_rules_toml("name = 'test_call'\nposition = 'by_class'\nint_pool = 'int'\nstack_align = 4\nstack = { slot_bytes = 4, first_offset_slots = 0 }\nclassify = [{ when = { kind = 'scalar' }, do = { direct = { pool = 'int' } } }]\nret_classify = [{ when = { kind = 'scalar' }, do = { direct = { pool = 'ret_int' } } }]\nfallback = { stack = {} }\n").unwrap();
    registry.insert_binding_toml("isa = 'entry_receive32'\nconv = 'test_call'\n[pools]\nint = ['A0']\nret_int = ['A1']\n").unwrap();
    let pointer = forge_abi::TyView::ptr(4);
    let mut plan = forge_codegen::pipeline::abi_target::plan_for_signature(
        &machine,
        &registry,
        "test_call",
        &forge_abi::Signature::new(vec![("a".into(), pointer.clone())], Some(pointer.clone())),
        pointer,
    )
    .unwrap();
    let forge_abi::Placement::Reg { reg, .. } = &mut plan.args[0].place else {
        unreachable!()
    };
    reg.class = class;
    reg.slot = 1;
    let mut first = plan.ret.as_reg().unwrap().clone();
    first.class = class;
    first.slot = 1;
    if count == 0 {
        plan.ret = forge_abi::RetLoc::Void;
    } else if count == 1 {
        plan.ret = forge_abi::RetLoc::Reg { reg: first };
    } else {
        let mut second = first.clone();
        second.slot = 0;
        plan.ret = forge_abi::RetLoc::RegPair {
            lo: first,
            hi: second,
        };
    }
    plan
}

fn context(plan: forge_abi::AbiPlan) -> LowerCtx {
    let types = TypeContext::new();
    types
        .borrow_mut()
        .data_layout
        .pointer_layout
        .insert(0, (4, 4));
    let mut ctx = LowerCtx::new();
    ctx.type_store = Some(types.borrow());
    ctx.current_func_ref = Some(forge_ir::FuncRef::new(0));
    ctx.conv.name = "test_call".into();
    // 故意给 caller 不同的返回槽；调用必须从自己的计划取 F1/V1/K1。
    let mut caller = plan.clone();
    caller.ret = forge_abi::RetLoc::Void;
    caller.clobbers.clear();
    ctx.conv.layout = Some(caller);
    ctx.conv.planner = Some(Arc::new(
        move |_: &forge_isa_runtime::machine::call_plan::CallRequest| Ok(plan.clone()),
    ));
    ctx
}

#[test]
fn call_moves_all_declared_files_and_nonzero_results() {
    for (class, ty, opcode) in [
        (RegClass::FPR(48), TypeId::F32, 0x10),
        (RegClass::VEC(48), TypeId::I32, 0x11),
        (RegClass::KReg(16), TypeId::I16, 0x12),
    ] {
        for count in [1, 2] {
            let mut call_plan = plan(class, count);
            call_plan.clobbers = vec![forge_abi::Clobber {
                reg: forge_ir::PReg::new(1, class),
                start: 8,
                end: 16,
            }];
            let expected_clobbers: Vec<_> =
                call_plan.clobbers.iter().map(|c| c.physical()).collect();
            let mut ctx = context(call_plan);
            let arg = ctx.alloc_xreg(class);
            ctx.set_value_desc(arg, ty);
            let results: Vec<_> = (0..count)
                .map(|_| {
                    let r = ctx.alloc_xreg(class);
                    ctx.set_value_desc(r, ty);
                    r
                })
                .collect();
            let packet = target::TargetMachine::new()
                .lowering()
                .lower_inst(&forge_ir::Opcode::Call, &[arg], &results, &mut ctx)
                .unwrap();
            assert_eq!(packet.insts.len(), count + 2);
            assert_eq!(ctx.current_clobbers, expected_clobbers);
            let placeholder = if class == RegClass::FPR(48) { 1 } else { 0 };
            assert_eq!(
                target::encode(&packet.insts[0]).unwrap()[..2],
                [opcode, 0xc8 | placeholder]
            );
            for (i, inst) in packet.insts[2..].iter().enumerate() {
                let source = inst
                    .operands()
                    .into_iter()
                    .find(|o| o.role == OperandRole::Use)
                    .unwrap();
                assert_eq!(
                    inst.reg_field_physical(source.field as usize),
                    Some(forge_ir::PReg::new(if i == 0 { 1 } else { 0 }, class))
                );
                let bindings = &packet.inst_ops[i + 2];
                assert_eq!(bindings.len(), 1);
                assert_eq!(bindings[0].vreg, results[i]);
                assert_eq!(bindings[0].role, OperandRole::Def);
            }
        }
    }
}

fn return_packet(
    class: RegClass,
    ty: TypeId,
    expected: usize,
    actual: usize,
) -> Result<forge_isa_runtime::InstPacket<target::Inst>, forge_ir::IrError> {
    let mut ctx = context(plan(class, expected));
    ctx.conv.layout = Some(plan(class, expected));
    let types = TypeContext::new();
    let params: Vec<_> = (0..actual).map(|_| (ty, "part")).collect();
    let mut builder = forge_ir::FunctionBuilder::new(
        "return_parts",
        types.clone(),
        forge_ir::FunctionSignature::new(&params, &vec![ty; actual]),
    );
    let (entry, values) = builder.create_block_with_params(&params);
    builder.switch_to_block(entry);
    builder.ret(&values);
    let function = builder.finish().unwrap();
    ctx.type_store = Some(types.borrow());
    let mut map = forge_ir::entity::map::SecondaryMap::new();
    for value in values {
        let reg = ctx.alloc_xreg(class);
        ctx.set_value_desc(reg, ty);
        map.insert(value, reg);
    }
    target::TargetMachine::new().lowering().lower_terminator(
        &function.dfg,
        entry,
        &map,
        &forge_ir::entity::map::SecondaryMap::new(),
        &mut ctx,
    )
}

#[test]
fn return_uses_the_same_nonzero_physical_places_as_the_call() {
    for (class, ty) in [
        (RegClass::FPR(48), TypeId::F32),
        (RegClass::VEC(48), TypeId::I32),
        (RegClass::KReg(16), TypeId::I16),
    ] {
        for count in [1, 2] {
            let packet = return_packet(class, ty, count, count).unwrap();
            assert_eq!(packet.insts.len(), count);
            for (i, inst) in packet.insts.iter().enumerate() {
                let destination = inst
                    .operands()
                    .into_iter()
                    .find(|o| o.role == OperandRole::Def)
                    .unwrap();
                assert_eq!(
                    inst.reg_field_physical(destination.field as usize),
                    Some(forge_ir::PReg::new(if i == 0 { 1 } else { 0 }, class))
                );
                assert_eq!(packet.inst_ops[i].len(), 1);
                assert_eq!(packet.inst_ops[i][0].role, OperandRole::Use);
                target::encode(inst).unwrap();
            }
        }
    }
}

#[test]
fn return_count_mismatch_is_rejected_in_both_directions() {
    for (expected, actual) in [(0, 1), (1, 0), (1, 2), (2, 1), (2, 3)] {
        let error = return_packet(RegClass::KReg(16), TypeId::I16, expected, actual).unwrap_err();
        assert!(
            error.to_string().contains("do not match ABI registers"),
            "{error}"
        );
    }
}

#[test]
fn repeated_source_fields_survive_call_argument_allocation() {
    let class = RegClass::FPR(64);
    let mut ctx = context(plan(class, 1));
    let source = ctx.alloc_xreg(class);
    let result = ctx.alloc_xreg(class);
    ctx.set_value_desc(source, TypeId::F64);
    ctx.set_value_desc(result, TypeId::F64);
    let machine = forge_codegen::riscv64::TargetMachine::new();
    let mut packet = machine
        .lowering()
        .lower_inst(&forge_ir::Opcode::Call, &[source], &[result], &mut ctx)
        .unwrap();
    // FSGNJ 的两个源字段都必须回填；只记录其中一个会在分配后读取旧占位寄存器。
    assert_eq!(packet.inst_ops[0].len(), 2);
    for bind in &packet.inst_ops[0] {
        assert_eq!(bind.vreg, source);
        assert_eq!(bind.role, OperandRole::Use);
        packet.insts[0]
            .set_reg_field(bind.field as usize, forge_ir::PReg::new(13, class), class)
            .unwrap();
    }
    let bytes = forge_codegen::riscv64::encode(&packet.insts[0]).unwrap();
    let word = u32::from_le_bytes(bytes.try_into().unwrap());
    assert_eq!((word >> 15) & 31, 13);
    assert_eq!((word >> 20) & 31, 13);
    assert_eq!((word >> 7) & 31, 1);
}

#[test]
fn call_rejects_missing_width_and_disabled_cross_file_capability() {
    let class = RegClass::FPR(48);
    let mut ctx = context(plan(class, 1));
    let arg = ctx.alloc_xreg(RegClass::GPR(32));
    let result = ctx.alloc_xreg(class);
    ctx.set_value_desc(result, TypeId::I16);
    let machine = target::TargetMachine::new();
    let error = machine
        .lowering()
        .lower_inst(&forge_ir::Opcode::Call, &[arg], &[result], &mut ctx)
        .unwrap_err();
    assert!(error.to_string().contains("缺少类型描述"), "{error}");
    ctx.set_value_desc(arg, TypeId::I16);
    let error = machine
        .lowering()
        .lower_inst(&forge_ir::Opcode::Call, &[arg], &[result], &mut ctx)
        .unwrap_err();
    assert!(
        error.to_string().contains("no encodable register move"),
        "{error}"
    );
    ctx.target_features = forge_codegen::TargetFeatures::from_names(["cross"]).unwrap();
    let packet = machine
        .lowering()
        .lower_inst(&forge_ir::Opcode::Call, &[arg], &[result], &mut ctx)
        .unwrap();
    assert_eq!(target::encode(&packet.insts[0]).unwrap()[0], 0x13);
}

#[test]
fn materialized_plan_is_reused_without_reconstructing_a_scalar_signature() {
    let expected = plan(RegClass::KReg(16), 2);
    let mut ctx = LowerCtx::new();
    let inst = forge_ir::Inst::new(7);
    ctx.conv.materialized_calls.insert(inst, expected.clone());
    ctx.conv.current_inst = Some(inst);
    ctx.conv.planner = Some(Arc::new(
        |_: &forge_isa_runtime::machine::call_plan::CallRequest| {
            panic!("已物化计划不应重新分类");
        },
    ));
    // 没有 TypeStore 或原始聚合值描述也能读取原计划；发射仍会独立校验操作数。
    assert_eq!(ctx.call_plan(&[], &[]).unwrap(), expected);
    ctx.conv.planner = None;
    assert_eq!(
        ctx.conv
            .plan_call(&forge_isa_runtime::machine::call_plan::CallRequest::new(
                "different_request",
                forge_abi::TyView::ptr(4)
            ))
            .unwrap_err(),
        forge_isa_runtime::machine::call_plan::CallPlanError::NoPlanner
    );
    ctx.conv.current_inst = Some(forge_ir::Inst::new(8));
    assert!(
        ctx.call_plan(&[], &[])
            .unwrap_err()
            .to_string()
            .contains("缺少目标类型布局")
    );
}

#[test]
fn indirect_call_without_a_target_reports_an_error_instead_of_panicking() {
    let error = forge_codegen::x86::TargetMachine::new()
        .lowering()
        .lower_inst(
            &forge_ir::Opcode::CallIndirect,
            &[],
            &[],
            &mut LowerCtx::new(),
        )
        .unwrap_err();
    assert!(
        error.to_string().contains("missing its target address"),
        "{error}"
    );
}

#[test]
fn indirect_boundaries_require_materialization_even_with_no_result_operand() {
    let machine = target::TargetMachine::new();
    let mut raw = plan(RegClass::FPR(48), 1);
    raw.args[0].place = forge_abi::Placement::Indirect {
        pointer: forge_abi::PointerLoc::Reg(raw.args[0].place.as_reg().unwrap().clone()),
        copy_offset: Some(0),
    };
    raw.ret = forge_abi::RetLoc::Void;
    let mut ctx = context(raw.clone());
    let arg = ctx.alloc_xreg(RegClass::FPR(48));
    ctx.set_value_desc(arg, TypeId::F32);
    let error = machine
        .lowering()
        .lower_inst(&forge_ir::Opcode::Call, &[arg], &[], &mut ctx)
        .unwrap_err();
    assert!(error.to_string().contains("尚未物化"), "{error}");
    assert_eq!(ctx.max_stack_bytes, 0, "发射不得另建向量临时区");

    raw.args.clear();
    raw.ret = forge_abi::RetLoc::Indirect { size: 4, align: 4 };
    let mut ctx = context(raw.clone());
    let error = machine
        .lowering()
        .lower_inst(&forge_ir::Opcode::Call, &[], &[], &mut ctx)
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("indirect call result must be materialized"),
        "{error}"
    );

    let mut builder = forge_ir::FunctionBuilder::new(
        "unmaterialized_return",
        TypeContext::new(),
        forge_ir::FunctionSignature::new(&[], &[]),
    );
    let (entry, _) = builder.create_entry_block();
    builder.ret(&[]);
    let function = builder.finish().unwrap();
    ctx.conv.layout = Some(raw);
    let error = machine
        .lowering()
        .lower_terminator(
            &function.dfg,
            entry,
            &forge_ir::entity::map::SecondaryMap::new(),
            &forge_ir::entity::map::SecondaryMap::new(),
            &mut ctx,
        )
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("indirect return must be materialized"),
        "{error}"
    );
}

#[test]
fn sret_echo_uses_pointer_object_width_and_declared_register_file() {
    // 地址宽 16 位，回送目标是 16 位掩码文件；机器主地址池仍为 32 位，且没有 GPR 搬运。
    let machine = target::TargetMachine::new();
    // 使用真实目录规划，不再手工改写 RegRef；分类、指针类型和生成发射必须同时成立。
    let mut registry = forge_abi::AbiRegistry::new();
    registry.insert_rules_toml("name = 'mask_sret'\nstack_align = 4\nstack = { slot_bytes = 4, first_offset_slots = 0 }\nclassify = [{ when = { kind = 'ptr' }, do = { direct = { pool = 'address' } } }]\n[hidden]\nsret = [{ input={kind='fixed',pool= 'address' }, echo = { pool = 'output' } }]\n").unwrap();
    registry.insert_binding_toml("isa = 'entry_receive32'\nconv = 'mask_sret'\n[pools]\naddress = ['K0']\noutput = ['K1']\n").unwrap();
    let pointer_ty = forge_abi::TyView::ptr(2);
    let signature = forge_abi::Signature::new(vec![("result".into(), pointer_ty.clone())], None)
        .with_attrs(vec![forge_abi::DeclAttrs {
            sret: true,
            ..Default::default()
        }]);
    let layout = forge_codegen::pipeline::abi_target::plan_for_signature(
        &machine,
        &registry,
        "mask_sret",
        &signature,
        pointer_ty,
    )
    .unwrap();
    assert_eq!(
        layout
            .hidden
            .sret
            .as_ref()
            .and_then(forge_abi::PointerLoc::as_reg)
            .unwrap()
            .preg(),
        forge_ir::PReg::new(0, RegClass::KReg(16))
    );
    assert_eq!(
        layout.hidden.sret_echo.as_ref().unwrap().preg(),
        forge_ir::PReg::new(1, RegClass::KReg(16))
    );
    assert!(layout.args[0].parts.is_empty());
    assert_eq!(layout.ret, forge_abi::RetLoc::Void);
    let types = TypeContext::new();
    types
        .borrow_mut()
        .data_layout
        .pointer_layout
        .insert(0, (2, 2));
    let mut builder = forge_ir::FunctionBuilder::new(
        "echo",
        types.clone(),
        forge_ir::FunctionSignature::new(&[], &[]),
    );
    let (entry, _) = builder.create_entry_block();
    builder.ret(&[]);
    let function = builder.finish().unwrap();
    let mut ctx = context(layout.clone());
    ctx.type_store = Some(types.borrow());
    ctx.conv.layout = Some(layout);
    let pointer = ctx.alloc_xreg(RegClass::KReg(16));
    ctx.set_value_desc(pointer, TypeId::PTR);
    ctx.sret_value = Some(pointer);
    let packet = machine
        .lowering()
        .lower_terminator(
            &function.dfg,
            entry,
            &forge_ir::entity::map::SecondaryMap::new(),
            &forge_ir::entity::map::SecondaryMap::new(),
            &mut ctx,
        )
        .unwrap();
    assert_eq!(packet.insts.len(), 1);
    assert_eq!(target::encode(&packet.insts[0]).unwrap()[0], 0x12);
    assert_eq!(packet.inst_ops[0][0].vreg, pointer);
    assert_eq!(packet.inst_ops[0][0].role, OperandRole::Use);
}

fn lower_results<M: TargetMachine>(
    machine: &M,
    types: TypeContext,
    layout: forge_abi::AbiPlan,
    results: &[(TypeId, RegClass)],
    describe: bool,
    features: &[&str],
) -> Result<forge_isa_runtime::InstPacket<M::Inst>, forge_ir::IrError> {
    let params: Vec<_> = results.iter().map(|(ty, _)| (*ty, "part")).collect();
    let mut builder = forge_ir::FunctionBuilder::new(
        "return_contract",
        types.clone(),
        forge_ir::FunctionSignature::new(&params, &results.iter().map(|r| r.0).collect::<Vec<_>>()),
    );
    let (entry, values) = builder.create_entry_block();
    builder.ret(&values);
    let function = builder.finish().unwrap();
    let mut ctx = LowerCtx::new();
    ctx.type_store = Some(types.borrow());
    ctx.conv.layout = Some(layout);
    ctx.target_features =
        forge_codegen::TargetFeatures::from_names(features.iter().copied()).unwrap();
    let mut map = forge_ir::entity::map::SecondaryMap::new();
    for (value, (ty, class)) in values.into_iter().zip(results) {
        let reg = ctx.alloc_xreg(*class);
        if describe {
            ctx.set_value_desc(reg, *ty);
        }
        map.insert(value, reg);
    }
    machine.lowering().lower_terminator(
        &function.dfg,
        entry,
        &map,
        &forge_ir::entity::map::SecondaryMap::new(),
        &mut ctx,
    )
}

#[test]
fn mixed_return_files_preserve_object_width_across_pointer_layouts() {
    let machine = target::TargetMachine::new();
    let mut registry = forge_abi::AbiRegistry::new();
    registry.insert_rules_toml(
        "name = 'mixed_return'\nstack_align = 4\nstack = { slot_bytes = 4, first_offset_slots = 0 }\nret_classify = [{ when = { kind = 'float' }, do = { direct = { pool = 'float_result' } } }, { when = { kind = 'vector' }, do = { direct = { pool = 'vector_result' } } }, { when = { kind = 'int' }, do = { direct = { pool = 'mask_result', mapping = 'vector' } } }]\n"
    ).unwrap();
    registry.insert_binding_toml(
        "isa = 'entry_receive32'\nconv = 'mixed_return'\n[pools]\nfloat_result = ['F1']\nvector_result = ['V1']\nmask_result = ['K1']\n"
    ).unwrap();
    for bits in [8u32, 16, 24, 32, 64] {
        for endian in ["e", "E"] {
            let pointer = forge_abi::TyView::new(
                bits / 8,
                bits.next_power_of_two() / 8,
                forge_abi::TyKind::Ptr,
            );
            let layout = forge_codegen::pipeline::abi_target::plan_for_signature(
                &machine,
                &registry,
                "mixed_return",
                &forge_abi::Signature::with_rets(
                    vec![],
                    vec![
                        forge_abi::TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4),
                        forge_abi::TyView::new(
                            3,
                            1,
                            forge_abi::TyKind::Vector {
                                elem: forge_abi::Elem::Int { bits: 8 },
                                lanes: 3,
                            },
                        ),
                        forge_abi::TyView::int(2, 2),
                    ],
                ),
                pointer,
            )
            .unwrap();
            assert_eq!(layout.ret_parts[2][0].size, 2);
            assert_eq!(
                layout.ret_parts[2][0].carrier,
                forge_abi::Carrier::Vector { bits: 16 }
            );
            let types = TypeContext::new();
            types.borrow_mut().data_layout = forge_ir::DataLayout::parse(&format!(
                "{endian}-p:{bits}:{}-i8:8-i16:16-f32:32-v24:8",
                bits.next_power_of_two()
            ))
            .unwrap();
            let vector = types.vector_ty(TypeId::I8, 3);
            // 与 ABI 物化一致：掩码落点上的整数由对象字节组成完整位模式载体。
            let mask = types.vector_ty(TypeId::I8, 2);
            let results = [
                (TypeId::F32, RegClass::FPR(48)),
                (vector, RegClass::VEC(48)),
                (mask, RegClass::KReg(16)),
            ];
            let packet = lower_results(&machine, types, layout, &results, true, &[]).unwrap();
            assert_eq!(packet.insts.len(), 3);
            for (index, (inst, opcode)) in packet.insts.iter().zip([0x10, 0x11, 0x12]).enumerate() {
                assert_eq!(target::encode(inst).unwrap()[0], opcode);
                let dest = inst
                    .operands()
                    .into_iter()
                    .find(|op| op.role == OperandRole::Def)
                    .unwrap();
                assert_eq!(
                    inst.reg_field_physical(dest.field as usize),
                    Some(forge_ir::PReg::new(1, results[index].1))
                );
                assert_eq!(packet.inst_ops[index].len(), 1);
                assert_eq!(packet.inst_ops[index][0].role, OperandRole::Use);
            }
        }
    }
}

#[test]
fn return_rejects_missing_width_and_obeys_cross_file_features() {
    let machine = target::TargetMachine::new();
    for count in [1, 2] {
        let results = vec![(TypeId::I16, RegClass::GPR(32)); count];
        let layout = plan(RegClass::FPR(48), count);
        let error = lower_results(
            &machine,
            TypeContext::new(),
            layout.clone(),
            &results,
            false,
            &["cross"],
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("ABI value width missing"),
            "{error}"
        );
        let error = lower_results(
            &machine,
            TypeContext::new(),
            layout.clone(),
            &results,
            true,
            &[],
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("no encodable register move"),
            "{error}"
        );
        let packet = lower_results(
            &machine,
            TypeContext::new(),
            layout,
            &results,
            true,
            &["cross"],
        )
        .unwrap();
        assert_eq!(packet.insts.len(), count);
        for inst in &packet.insts {
            assert_eq!(target::encode(inst).unwrap()[0], 0x13);
        }
    }
}

#[test]
fn built_in_return_moves_follow_physical_plan_instead_of_source_kind() {
    let machine = forge_codegen::x86::TargetMachine::new();
    let mut registry = forge_abi::AbiRegistry::new();
    registry.insert_rules_toml("name = 'float_bits'\nstack_align = 16\nstack = { slot_bytes = 8, first_offset_slots = 0 }\nret_classify = [{ when = { kind = 'float' }, do = { direct = { pool = 'result' } } }]\n").unwrap();
    registry
        .insert_binding_toml(
            "isa = 'x86_64'\nconv = 'float_bits'\n[pools]\nresult = ['RDX', 'R8']\n",
        )
        .unwrap();
    for count in [1, 2] {
        let layout = forge_codegen::pipeline::abi_target::plan_for_signature(
            &machine,
            &registry,
            "float_bits",
            &forge_abi::Signature::with_rets(
                vec![],
                vec![forge_abi::TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8); count],
            ),
            forge_abi::TyView::ptr(8),
        )
        .unwrap();
        let destinations = layout
            .ret
            .reg_refs()
            .map(|reg| reg.preg())
            .collect::<Vec<_>>();
        // 源仍是浮点文件，约定却要求整数返回槽；旧 retf 模板会将整数槽塞进 XMM 操作数。
        let packet = lower_results(
            &machine,
            TypeContext::new(),
            layout,
            &vec![(TypeId::F64, RegClass::FPR(128)); count],
            true,
            &["sse2"],
        )
        .unwrap();
        assert_eq!(packet.insts.len(), count);
        for (inst, expected) in packet.insts.iter().zip(destinations) {
            let dest = inst
                .operands()
                .into_iter()
                .find(|op| op.role == OperandRole::Def)
                .unwrap();
            assert_eq!(inst.reg_field_physical(dest.field as usize), Some(expected));
            forge_codegen::x86::encode(inst).unwrap();
        }
    }
}

#[test]
fn return_binds_every_repeated_source_field() {
    let machine = forge_codegen::riscv64::TargetMachine::new();
    let registry = forge_abi::builtin::registry().unwrap();
    for count in [1, 2] {
        let layout = forge_codegen::pipeline::abi_target::plan_for_signature(
            &machine,
            &registry,
            "lp64d",
            &forge_abi::Signature::with_rets(
                vec![],
                vec![forge_abi::TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8); count],
            ),
            forge_abi::TyView::ptr(8),
        )
        .unwrap();
        let destinations = layout.ret.reg_refs().map(|r| r.slot).collect::<Vec<_>>();
        let mut packet = lower_results(
            &machine,
            TypeContext::new(),
            layout,
            &vec![(TypeId::F64, RegClass::FPR(64)); count],
            true,
            &[],
        )
        .unwrap();
        assert_eq!(packet.insts.len(), count);
        for (index, inst) in packet.insts.iter_mut().enumerate() {
            // FSGNJ 的 rs1 与 rs2 是同一语言结果；必须分别回填，不能残留占位编号。
            let bindings = &packet.inst_ops[index];
            assert_eq!(bindings.len(), 2);
            assert_eq!(bindings[0].vreg, bindings[1].vreg);
            for binding in bindings {
                assert_eq!(binding.role, OperandRole::Use);
                inst.set_reg_field(
                    binding.field as usize,
                    forge_ir::PReg::new(13, RegClass::FPR(64)),
                    RegClass::FPR(64),
                )
                .unwrap();
            }
            let bytes = forge_codegen::riscv64::encode(inst).unwrap();
            let word = u32::from_le_bytes(bytes.try_into().unwrap());
            assert_eq!((word >> 15) & 31, 13);
            assert_eq!((word >> 20) & 31, 13);
            assert_eq!((word >> 7) & 31, destinations[index]);
        }
    }
}

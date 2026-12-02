//! 窄目标的扩展搬运：参数接收、返回值与通用寄存器复制共用请求能力。
use forge_codegen::{CompileContext, CompileOptions, CompileSession, TargetFeatures};
use forge_ir::{CallConvId, FunctionBuilder, FunctionSignature, RegClass, TypeContext, TypeId};
use forge_isa_runtime::machine::inst::{MachineInst, MoveOperand, OperandRole};
use std::sync::Arc;

include!("isa/declarations/move_features.rs");

fn features(names: &[&str]) -> TargetFeatures {
    TargetFeatures::from_names(names.iter().copied()).unwrap()
}

fn physical(num: u32, class: RegClass) -> MoveOperand {
    MoveOperand::Physical(forge_ir::PReg::new(num, class))
}

#[test]
fn same_width_subsets_and_overlapping_fallback_choose_encodable_moves() {
    let class = RegClass::FPR(24);
    for dst in 0..3 {
        for src in 0..3 {
            let inst = domains::Inst::make_reg_move(
                physical(16 + dst, class),
                physical(16 + src, class),
                24,
                &features(&[]),
            )
            .unwrap();
            // 独立解释目标位域：子集互补，编码结果必须仍传输完整的 24 位值。
            let bytes: [u8; 4] = domains::encode(&inst).unwrap().try_into().unwrap();
            let word = u32::from_le_bytes(bytes);
            assert_eq!(word & 255, if dst < 2 { 0x60 } else { 0x61 });
            let mut regs = [0xabcdef, 0x123456, 0x987654];
            let expected = regs[src as usize];
            regs[((word >> 8) & 7) as usize] = regs[((word >> 11) & 7) as usize];
            assert_eq!(regs[dst as usize], expected);
        }
    }
    // 分配前不能用覆盖局部子集的占位假装支持整个虚拟类；应选完整接受域。
    let inst = domains::Inst::make_reg_move(
        MoveOperand::Virtual(class),
        MoveOperand::Virtual(class),
        24,
        &features(&[]),
    )
    .unwrap();
    assert!(matches!(inst, domains::Inst::FloatAll { .. }));
    assert!(
        domains::Inst::make_reg_move(physical(19, class), physical(16, class), 24, &features(&[]),)
            .is_err()
    );
}

#[test]
fn union_slots_transfer_between_files_and_encode_repeated_sources_independently() {
    let locations: Vec<_> = [(RegClass::VEC(24), 32), (RegClass::KReg(24), 48)]
        .into_iter()
        .flat_map(|(class, base)| (0..3).map(move |n| physical(base + n, class)))
        .collect();
    for (dst, destination) in locations.iter().enumerate() {
        for (src, source) in locations.iter().enumerate() {
            let inst =
                domains::Inst::make_reg_move(*destination, *source, 24, &features(&[])).unwrap();
            let bytes: [u8; 4] = domains::encode(&inst).unwrap().try_into().unwrap();
            let word = u32::from_le_bytes(bytes);
            assert_eq!(word & 255, 0x63);
            assert_eq!((word >> 8) & 7, dst as u32);
            assert_eq!((word >> 11) & 7, src as u32);
            assert_eq!((word >> 14) & 7, 5 - src as u32);
            let source_values = [0x101010, 0x202020, 0x303030, 0xa0a0a0, 0xb0b0b0, 0xc0c0c0];
            assert_eq!(
                source_values[((word >> 11) & 7) as usize],
                source_values[src]
            );
        }
    }
    assert!(domains::Inst::make_reg_move(locations[0], locations[3], 25, &features(&[]),).is_err());
}

#[test]
fn abi_entry_uses_subset_and_union_moves_without_core_registration() {
    use forge_codegen::{AllocResult, CodeSink, TargetMachine};
    use forge_ir::{Endianness, PReg, XReg};
    let machine = domains::TargetMachine::new();
    let mut registry = forge_abi::AbiRegistry::new();
    registry.insert_rules_toml(
        "name='domains'\nstack_align=2\nstack={slot_bytes=2}\nclassify=[{when={kind='scalar'},do={direct={pool='input'}}}]\n",
    ).unwrap();
    registry
        .insert_binding_toml("isa='demo16'\nconv='domains'\n[pools]\ninput=['F0','V1']\n")
        .unwrap();
    // 对象是 3 字节整数，指针是 2 字节，实际保存位置来自独立非整数文件。
    let signature = forge_abi::Signature::new(
        vec![
            ("a".into(), forge_abi::TyView::int(3, 1)),
            ("b".into(), forge_abi::TyView::int(3, 1)),
        ],
        None,
    );
    let plan = forge_codegen::pipeline::abi_target::plan_for_signature(
        &machine,
        &registry,
        "domains",
        &signature,
        forge_abi::TyView::ptr(2),
    )
    .unwrap();
    let mut alloc = AllocResult::new();
    alloc.param_vregs = vec![
        XReg::new(0, RegClass::FPR(24)),
        XReg::new(1, RegClass::KReg(24)),
    ];
    alloc.param_bytes = vec![3, 3];
    alloc.assignments = vec![
        Some(PReg::new(18, RegClass::FPR(24))),
        Some(PReg::new(50, RegClass::KReg(24))),
    ];
    alloc.call_layout = Some(plan);
    let mut sink = CodeSink::new(Endianness::Little);
    machine
        .frame_lowering()
        .emit_prologue(0, &alloc, &mut sink)
        .unwrap();
    // 独立位域预期：F2 <- F0；K2 <- V1，其中重复源 V1 的编码为 4。
    assert_eq!(sink.bytes(), [0x61, 0x02, 0, 0, 0x63, 0x0d, 0x01, 0]);
}

#[test]
fn object_mapping_reaches_external_entry_in_both_encoding_orders() {
    use forge_ir::Endianness;
    check_object_mapping(
        &domains::TargetMachine::new(),
        Endianness::Little,
        [0x61, 0x02, 0, 0, 0x63, 0x0d, 0x01, 0],
    );
    check_object_mapping(
        &domains_be::TargetMachine::new(),
        Endianness::Big,
        [0, 0, 0x02, 0x61, 0, 0x01, 0x0d, 0x63],
    );
}

fn check_object_mapping<M: forge_codegen::TargetMachine>(
    machine: &M,
    endian: forge_ir::Endianness,
    expected: [u8; 8],
) {
    use forge_abi::{Carrier, TyField, TyView};
    use forge_codegen::{AllocResult, CodeSink};
    use forge_ir::{PReg, XReg};
    for (mapping, ty, carrier) in [
        (
            "chunks",
            TyView::aggregate(3, 1, vec![]),
            Carrier::Integer { bits: 24 },
        ),
        (
            "fields",
            TyView::aggregate(
                3,
                1,
                vec![TyField::new(
                    0,
                    TyView::float(forge_ir::ir::types::FloatFmt::new(7, 16), 3, 1),
                )],
            ),
            Carrier::Float {
                format: forge_ir::ir::types::FloatFmt::new(7, 16),
            },
        ),
        ("vector", TyView::int(3, 1), Carrier::Vector { bits: 24 }),
    ] {
        let mut registry = forge_abi::AbiRegistry::new();
        registry.insert_rules_toml(&format!(
            "name='mapping16'\nstack_align=2\nstack={{slot_bytes=2}}\nfallback={{direct={{pool='input',mapping='{mapping}'}}}}\n"
        )).unwrap();
        registry
            .insert_binding_toml("isa='demo16'\nconv='mapping16'\n[pools]\ninput=['F0','V1']\n")
            .unwrap();
        let signature =
            forge_abi::Signature::new(vec![("a".into(), ty.clone()), ("b".into(), ty)], None);
        let plan = forge_codegen::pipeline::abi_target::plan_for_signature(
            machine,
            &registry,
            "mapping16",
            &signature,
            TyView::ptr(2),
        )
        .unwrap();
        for arg in &plan.args {
            assert_eq!(
                arg.parts,
                [forge_abi::RegisterPart {
                    offset: 0,
                    size: 3,
                    carrier
                }]
            );
        }
        // 验证真实 ABI 搬运入口；此夹具没有相应算术/内存规则，不冒充完整程序执行。
        let mut alloc = AllocResult::new();
        alloc.param_vregs = vec![
            XReg::new(0, RegClass::FPR(24)),
            XReg::new(1, RegClass::KReg(24)),
        ];
        alloc.param_bytes = vec![3, 3];
        alloc.assignments = vec![
            Some(PReg::new(18, RegClass::FPR(24))),
            Some(PReg::new(50, RegClass::KReg(24))),
        ];
        alloc.call_layout = Some(plan);
        let mut sink = CodeSink::new(endian);
        machine
            .frame_lowering()
            .emit_prologue(0, &alloc, &mut sink)
            .unwrap();
        assert_eq!(sink.bytes(), expected, "{mapping} {endian:?}");
    }
}

#[test]
fn physical_moves_use_topology_and_retry_restricted_candidates() {
    let class = RegClass::GPR(16);
    let limited = features(&["limited"]);
    let mov = sparse::Inst::make_reg_move(physical(40, class), physical(41, class), 16, &limited)
        .unwrap();
    assert!(matches!(mov, sparse::Inst::LimitedMove { .. }));
    let mov = sparse::Inst::make_reg_move(physical(42, class), physical(41, class), 16, &limited)
        .unwrap();
    assert!(matches!(mov, sparse::Inst::Mov16 { .. }));
    assert_eq!(sparse::encode(&mov).unwrap(), [0x20, 0x0a, 0, 0]);
    assert!(
        sparse::Inst::make_reg_move(
            physical(40, RegClass::VEC(16)),
            physical(41, RegClass::VEC(16)),
            16,
            &limited,
        )
        .is_err()
    );
    assert!(
        sparse::Inst::make_reg_move(physical(0, class), physical(41, class), 16, &limited).is_err()
    );
}

#[test]
fn field_rewrite_maps_alias_identity_and_preserves_failed_field() {
    let mut mov = memory::Inst::make_reg_move(
        physical(40, RegClass::GPR(16)),
        physical(41, RegClass::GPR(16)),
        16,
        &features(&[]),
    )
    .unwrap();
    assert_eq!(memory::encode(&mov).unwrap(), [0x89, 0xc8]);
    let dst = mov
        .operands()
        .iter()
        .find(|o| o.role == OperandRole::Def)
        .unwrap()
        .field as usize;
    mov.set_reg_field(
        dst,
        forge_ir::PReg::new(41, RegClass::GPR(16)),
        RegClass::GPR(16),
    )
    .unwrap();
    assert_eq!(
        mov.reg_field_physical(dst),
        Some(forge_ir::PReg::new(1, RegClass::GPR(32)))
    );
    let before = mov.clone();
    assert!(
        mov.set_reg_field(
            dst,
            forge_ir::PReg::new(1, RegClass::FPR(48)),
            RegClass::GPR(16)
        )
        .is_err()
    );
    assert_eq!(mov, before);
    // 该窄别名只保留 24 位写入边界；48 位编码槽不能越界破坏邻接值。
    assert!(
        narrow::Inst::make_reg_move(
            physical(18, RegClass::FPR(24)),
            physical(17, RegClass::FPR(48)),
            24,
            &features(&[]),
        )
        .is_err()
    );
}

#[test]
fn same_width_move_selects_extension_only_when_all_requirements_are_met() {
    for names in [
        &[][..],
        &["move.fast"][..],
        &["move.fast", "move.state"][..],
    ] {
        let inst = narrow::Inst::make_reg_move(
            physical(2, RegClass::GPR(16)),
            physical(1, RegClass::GPR(16)),
            16,
            &features(names),
        )
        .unwrap();
        assert_eq!(
            matches!(inst, narrow::Inst::ExtMove { .. }),
            names.len() == 2
        );
        let ops = inst.operands();
        assert_eq!(
            ops.iter()
                .find(|o| o.role == OperandRole::Def)
                .unwrap()
                .slot,
            Some(2)
        );
        assert_eq!(
            ops.iter()
                .find(|o| o.role == OperandRole::Use)
                .unwrap()
                .slot,
            Some(1)
        );
    }
}

#[test]
fn register_move_can_use_wider_baseline_and_preserves_repeated_sources() {
    // 物理寄存器号来自谱的独立 FPR 文件，不能沿用 GPR 的编号。
    let baseline = narrow::Inst::make_reg_move(
        physical(18, RegClass::FPR(48)),
        physical(17, RegClass::FPR(48)),
        24,
        &features(&[]),
    )
    .unwrap();
    assert!(matches!(baseline, narrow::Inst::Float48 { .. }));
    let sources: Vec<_> = baseline
        .operands()
        .into_iter()
        .filter(|o| o.role == OperandRole::Use)
        .map(|o| o.slot)
        .collect();
    assert_eq!(sources, [Some(17), Some(17)]);
    let enabled = narrow::Inst::make_reg_move(
        physical(18, RegClass::FPR(48)),
        physical(17, RegClass::FPR(48)),
        24,
        &features(&["move.float24"]),
    )
    .unwrap();
    assert!(matches!(enabled, narrow::Inst::Float24 { .. }));
    assert!(
        narrow::Inst::make_reg_move(
            physical(18, RegClass::FPR(48)),
            physical(17, RegClass::FPR(48)),
            72,
            &features(&["move.float24"])
        )
        .is_err()
    );
}

fn session_for<M: forge_codegen::TargetMachine>(machine: M, names: &[&str]) -> CompileSession<M> {
    let mut registry = forge_abi::AbiRegistry::new();
    registry
        .insert_rules_toml(
            r#"
name = "moves16"
position = "by_class"
int_pool = "int"
stack_align = 2
stack = { slot_bytes = 2, first_offset_slots = 0 }
classify = [{ when = { kind = "scalar" }, do = { direct = { pool = "int" } } }]
ret_classify = [{ when = { kind = "scalar" }, do = { direct = { pool = "ret_int" } } }]
fallback = { stack = {} }
"#,
        )
        .unwrap();
    registry
        .insert_binding_toml(
            "isa = 'demo16'\nconv = 'moves16'\n[pools]\nint = ['A0', 'A1']\nret_int = ['A0']\n",
        )
        .unwrap();
    let context = CompileContext::new(
        Arc::new(machine),
        CompileOptions::off().with_target_features(features(names)),
    )
    .with_abi_registry(Arc::new(registry));
    CompileSession::from_context(Arc::new(context))
}

fn session(names: &[&str]) -> CompileSession<narrow::TargetMachine> {
    session_for(narrow::TargetMachine::new(), names)
}

#[test]
fn entry_cross_file_move_binds_every_repeated_source() {
    use forge_codegen::{AllocResult, CodeSink, TargetMachine};
    use forge_ir::{Endianness, PReg, XReg};
    let machine = narrow::TargetMachine::new();
    // 与完整管线相同的引擎计划，目的改为独立 FPR 文件以覆盖生成序言分支。
    let mut registry = forge_abi::AbiRegistry::new();
    registry.insert_rules_toml("name = 'entry16'\nposition = 'by_class'\nint_pool = 'int'\nstack_align = 2\nstack = { slot_bytes = 2, first_offset_slots = 0 }\nclassify = [{ when = { kind = 'scalar' }, do = { direct = { pool = 'int' } } }]\nfallback = { stack = {} }\n").unwrap();
    registry
        .insert_binding_toml("isa = 'demo16'\nconv = 'entry16'\n[pools]\nint = ['A1']\n")
        .unwrap();
    let pointer = forge_abi::TyView::ptr(2);
    let plan = forge_codegen::pipeline::abi_target::plan_for_signature(
        &machine,
        &registry,
        "entry16",
        &forge_abi::Signature::new(vec![("a".into(), pointer.clone())], None),
        pointer,
    )
    .unwrap();
    let mut alloc = AllocResult::new();
    alloc.param_vregs = vec![XReg::new(0, RegClass::FPR(48))];
    alloc.param_bytes = vec![2];
    alloc.assignments = vec![Some(PReg::new(18, RegClass::FPR(48)))];
    alloc.call_layout = Some(plan);
    let mut sink = CodeSink::new(Endianness::Little);
    machine
        .frame_lowering()
        .emit_prologue(0, &alloc, &mut sink)
        .unwrap();
    // 独立位域预期：dst=F2，两个输入均为 A1。
    assert_eq!(sink.bytes(), [0x63, 0x4a, 0, 0]);
}

#[test]
fn sparse_registers_compile_entry_blocks_asm_and_return() {
    use forge_ir::PhysReg;
    let types = TypeContext::new();
    types
        .borrow_mut()
        .data_layout
        .pointer_layout
        .insert(0, (2, 2));
    let sig = FunctionSignature::new(&[(TypeId::I16, "a"), (TypeId::I16, "b")], &[TypeId::I16])
        .with_calling_convention(CallConvId::named("moves16"));
    let mut b = FunctionBuilder::new("sparse_sum", types, sig);
    let (entry, args) = b.create_entry_block();
    let (next, values) = b.create_block_with_tys(&[TypeId::I16, TypeId::I16]);
    b.switch_to_block(entry);
    b.jump(next, &[args[1], args[0]]);
    b.switch_to_block(next);
    let sum = b.isub(values[0], values[1]);
    let output = b.inline_asm_with("io,g", "nop", &[sum], &[TypeId::I16]);
    b.ret(&[output[0]]);
    let source = b.finish().unwrap();
    let result = session_for(sparse::TargetMachine::new(), &["limited"])
        .compile(&source)
        .unwrap()
        .function;
    // 独立解释编码字段：物理编号从 40 起，机器编码仍使用 0..7。
    let mut regs = [0u16; 8];
    regs[0] = 19;
    regs[1] = 37;
    regs[6] = 512;
    regs[7] = 512;
    let mut memory = std::collections::BTreeMap::new();
    let mut pc = 0usize;
    let mut remaining_steps = 128;
    while pc < result.code.len() {
        assert!(
            remaining_steps > 0,
            "unexpected loop in sparse test program"
        );
        remaining_steps -= 1;
        let word = u32::from_le_bytes(result.code[pc..pc + 4].try_into().unwrap());
        let d = ((word >> 8) & 7) as usize;
        let s = ((word >> 11) & 7) as usize;
        let t = ((word >> 14) & 7) as usize;
        let immediate = i16::from((word >> 16) as u8 as i8) as u16;
        let (decoded, len) = sparse::decode(&result.code[pc..]).unwrap();
        for operand in decoded.operands() {
            if let Some(p) = decoded.reg_field_physical(operand.field as usize) {
                assert!(p.num >= 40);
            }
        }
        match decoded {
            sparse::Inst::Mov16 { dst, .. } | sparse::Inst::LimitedMove { dst, .. } => {
                assert_eq!(dst.to_index() - 40, d as u32);
                regs[d] = regs[s];
            }
            sparse::Inst::Sub16 { .. } => regs[d] = regs[s].wrapping_sub(regs[t]),
            sparse::Inst::Subi16 { .. } => regs[d] = regs[s].wrapping_sub(immediate),
            sparse::Inst::Addi16 { .. } => regs[d] = regs[s].wrapping_add(immediate),
            sparse::Inst::St16 { .. } => {
                memory.insert(regs[s].wrapping_add(immediate), regs[d]);
            }
            sparse::Inst::Ld16 { .. } => {
                regs[d] = *memory
                    .get(&regs[s].wrapping_add(immediate))
                    .expect("initialized spill slot");
            }
            sparse::Inst::Jump { .. } => {
                // J 格式的 24 位有符号位移以指令起点为基准。
                let displacement = (word as i32) >> 8;
                pc = usize::try_from(pc as i64 + i64::from(displacement)).unwrap();
                continue;
            }
            sparse::Inst::Nop => {}
            sparse::Inst::Ret => break,
            other => panic!("unexpected {other:?}"),
        }
        pc += len;
    }
    assert_eq!(regs[0], 18);
    assert_eq!(regs[7], 512, "stack pointer must be restored");
}

#[test]
fn complete_pipeline_uses_request_moves_for_entry_asm_and_return() {
    let types = TypeContext::new();
    types
        .borrow_mut()
        .data_layout
        .pointer_layout
        .insert(0, (2, 2));
    let sig = FunctionSignature::new(&[(TypeId::I16, "a"), (TypeId::I16, "b")], &[TypeId::I16])
        .with_calling_convention(CallConvId::named("moves16"));
    let mut b = FunctionBuilder::new("sum16", types, sig);
    let (_, args) = b.create_entry_block();
    let sum = b.iadd(args[0], args[1]);
    // 不改变值的内联汇编强制产生固定寄存器的搬入/搬出，检验隐式复制也读请求能力。
    let output = b.inline_asm_with("io,g", "nop", &[sum], &[TypeId::I16]);
    b.ret(&[output[0]]);
    let source = b.finish().unwrap();
    for names in [
        &[][..],
        &["move.fast"][..],
        &["move.fast", "move.state"][..],
    ] {
        let result = session(names).compile(&source).unwrap().function;
        let mut remaining = result.code.as_slice();
        let mut instructions = Vec::new();
        while !remaining.is_empty() {
            let (inst, len) = narrow::decode(remaining).unwrap();
            instructions.push(inst);
            remaining = &remaining[len..];
        }
        let fast = instructions
            .iter()
            .filter(|i| matches!(i, narrow::Inst::ExtMove { .. }))
            .count();
        let base = instructions
            .iter()
            .filter(|i| matches!(i, narrow::Inst::Mov16 { .. }))
            .count();
        if names.len() == 2 {
            assert!(fast >= 5);
            assert_eq!(base, 0);
        } else {
            assert!(base >= 5);
            assert_eq!(fast, 0);
        }
        // 独立解释这份窄 ISA，验证字段名变化没有反转参数/返回值方向。
        let mut regs = [0u16; 8];
        regs[0] = 37;
        regs[1] = 19;
        use forge_ir::PhysReg;
        for instruction in instructions {
            match instruction {
                narrow::Inst::Mov16 { dst, src } => {
                    regs[dst.to_index() as usize] = regs[src.to_index() as usize]
                }
                narrow::Inst::ExtMove {
                    destination,
                    source,
                } => regs[destination.to_index() as usize] = regs[source.to_index() as usize],
                narrow::Inst::Add16 { dst, src, src2 } => {
                    regs[dst.to_index() as usize] =
                        regs[src.to_index() as usize].wrapping_add(regs[src2.to_index() as usize])
                }
                narrow::Inst::Ret => break,
                narrow::Inst::Nop => {}
                other => panic!("unexpected instruction {other:?}"),
            }
        }
        assert_eq!(regs[0], 56);
    }
}

#[test]
fn indirect_receiver_requires_exact_object_width_and_enabled_features() {
    use forge_codegen::{AllocResult, CodeSink, TargetMachine};
    use forge_ir::{Endianness, PReg, XReg};
    let machine = memory::TargetMachine::new();
    let mut registry = forge_abi::AbiRegistry::new();
    registry
        .insert_rules_toml(
            r#"
name = "memory32"
position = "by_class"
int_pool = "int"
stack_align = 4
stack = { slot_bytes = 4, first_offset_slots = 0 }
classify = [{ when = { kind = "scalar" }, do = { direct = { pool = "int" } } }]
fallback = { stack = {} }
"#,
        )
        .unwrap();
    registry
        .insert_binding_toml("isa = 'move_memory32'\nconv = 'memory32'\n[pools]\nint = ['A0']\n")
        .unwrap();
    let pointer = forge_abi::TyView::ptr(4);
    let mut plan = forge_codegen::pipeline::abi_target::plan_for_signature(
        &machine,
        &registry,
        "memory32",
        &forge_abi::Signature::new(vec![("pointer".into(), pointer.clone())], None),
        pointer,
    )
    .unwrap();
    let source = plan.args[0].place.as_reg().unwrap().clone();
    // 窄目的 B1 的物理编号为 41，同源宽视图 A1 为 1。转换必须查询拓扑，
    // 不能把 41 直接当作 GPR32 的编号，也不能把 A0 与 B1 原样交给同宽指令。
    let mut direct = AllocResult::new();
    direct.assignments = vec![Some(PReg::new(41, RegClass::GPR(16)))];
    direct.param_vregs = vec![XReg::new(0, RegClass::GPR(16))];
    direct.param_bytes = vec![2];
    direct.call_layout = Some(plan.clone());
    let mut sink = CodeSink::with_target_features(Endianness::Little, features(&[]));
    machine
        .frame_lowering()
        .emit_prologue(0, &direct, &mut sink)
        .unwrap();
    assert_eq!(sink.bytes(), [0x89, 0xc1]);
    plan.args[0].place = forge_abi::Placement::Indirect {
        pointer: forge_abi::PointerLoc::Reg(source),
        copy_offset: None,
    };
    let value = XReg::new(0, RegClass::FPR(48));
    let mut allocation = AllocResult::new();
    allocation.assignments = vec![Some(PReg::new(1, RegClass::FPR(48)))];
    allocation.param_vregs = vec![value];
    allocation.call_layout = Some(plan);
    for (bytes, names, expected) in [
        (3, &[][..], None),
        (3, &["memory24"][..], Some(0x11)),
        (6, &[][..], Some(0x12)),
        (6, &["memory24"][..], Some(0x12)),
        (4, &["memory24"][..], None),
        (0, &["memory24"][..], None),
    ] {
        allocation.param_bytes = vec![bytes];
        let mut sink = CodeSink::with_target_features(Endianness::Little, features(names));
        sink.put1(0xaa);
        let result = machine
            .frame_lowering()
            .emit_prologue(0, &allocation, &mut sink);
        if let Some(opcode) = expected {
            result.unwrap();
            // 独立字节预期：对象宽度选 opcode，目的 F1、来源地址 A0。
            assert_eq!(sink.bytes(), [0xaa, opcode, 0x08]);
        } else {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("memory24"), "{error}");
            assert!(error.contains("精确宽度"), "{error}");
            // 缺失扩展不能借用更宽访存，整个序言失败不留下字节。
            assert_eq!(sink.bytes(), [0xaa]);
        }
    }
}

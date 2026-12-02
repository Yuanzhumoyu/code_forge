//! 解释生成的实际机器字，验证窄地址、正负大偏移、scaled 位移和 spill 值保护。
use forge_codegen::{CodeSink, TargetMachine};
use forge_ir::RegClass;
use forge_isa_runtime::machine::frame::FrameAddress;

include!("isa/declarations/frame_address.rs");

fn check<M: TargetMachine>(machine: M, bits: u16, unsigned: bool) {
    let mask = (1u64 << bits) - 1;
    let class = RegClass::GPR(bits);
    let offsets: &[i32] = if bits == 8 {
        &[-200, -31, -1, 0, 1, 2, 30, 31, 32, 200]
    } else {
        &[-8192, -2049, -31, -1, 0, 1, 2, 30, 31, 32, 2048, 8192]
    };
    for &offset in offsets {
        for value_reg in [4, 5] {
            // 两个 spill 值暂存寄存器都可能仍活跃。
            for load in [false, true] {
                let mut sink = CodeSink::new(forge_ir::Endianness::Little);
                let frame = machine.frame_lowering();
                if load {
                    frame.emit_spill_load(
                        forge_ir::PReg::new(value_reg, class),
                        FrameAddress::from_fp(i64::from(offset)),
                        bits / 8,
                        &mut sink,
                    )
                } else {
                    frame.emit_spill_store(
                        forge_ir::PReg::new(value_reg, class),
                        FrameAddress::from_fp(i64::from(offset)),
                        bits / 8,
                        &mut sink,
                    )
                }
                .unwrap();
                let mut regs = [11, 22, 33, 44, 55, 66, 0, 77];
                regs[6] = if offset < 0 { mask - 8 } else { 8 };
                let initial = regs;
                let expected = (regs[6] as i64 + i64::from(offset)) as u64;
                assert!(expected <= mask, "本用例地址不能回绕");
                let mut accesses = 0;
                let (words, tail) = sink.bytes().as_chunks::<4>();
                assert!(tail.is_empty(), "生成物不得含部分指令字");
                for bytes in words {
                    // 独立解码夹具固定布局，不借用生产 decoder。
                    let word = u32::from_le_bytes(*bytes);
                    let dst = ((word >> 8) & 7) as usize;
                    let src = ((word >> 11) & 7) as usize;
                    let imm = (word >> 16) & 15;
                    match word & 255 {
                        1 => {
                            assert_eq!(dst, 3, "只能改专用地址暂存寄存器");
                            let signed = if unsigned {
                                imm as i32
                            } else {
                                (imm as i32) << 28 >> 28
                            };
                            regs[dst] = regs[src].wrapping_add_signed(i64::from(signed)) & mask;
                        }
                        5 if unsigned => {
                            assert_eq!(dst, 3);
                            regs[dst] = regs[src].wrapping_sub(u64::from(imm)) & mask;
                        }
                        2 | 3 => {
                            accesses += 1;
                            assert_eq!(regs[src] + u64::from(imm * 2), expected);
                            assert_eq!(dst, value_reg as usize);
                            if load {
                                regs[dst] = 99;
                            } else {
                                assert_eq!(regs[dst], initial[dst]);
                            }
                        }
                        op => panic!("unexpected opcode {op}"),
                    }
                }
                assert_eq!(accesses, 1);
                for r in 0..8 {
                    if r != 3 && !(load && r == value_reg as usize) {
                        assert_eq!(regs[r], initial[r], "寄存器 A{r} 被破坏");
                    }
                }
                if (0..=30).contains(&offset) && offset % 2 == 0 {
                    assert_eq!(sink.bytes().len(), 4, "短偏移不应物化地址");
                }
            }
        }
    }
}

#[test]
fn narrow_frame_addresses_preserve_values_and_bases() {
    check(frame_addr8::TargetMachine::new(), 8, false);
    check(frame_addr16::TargetMachine::new(), 16, false);
    check(frame_addr32::TargetMachine::new(), 32, false);
    check(frame_addr_unsigned16::TargetMachine::new(), 16, true);
}

/// 执行普通 lowering 的实际编码，同时依照虚拟寄存器绑定回填字段。
/// 不依赖加法被拆成几条，只核对最终地址、每步目标宽度及 FP 未被覆盖。
#[test]
fn narrow_stack_addresses_expand_before_allocation() {
    use forge_codegen::{LowerCtx, MachineInst};
    use forge_ir::{DataLayout, Opcode, TypeContext, TypeId};
    fn check<M: TargetMachine>(machine: M, bits: u16, unsigned: bool) {
        let mask = (1u64 << bits) - 1;
        let class = RegClass::GPR(bits);
        for offset in [-200i32, -9, -8, -1, 0, 1, 7, 8, 200] {
            for op in [Opcode::StackAddr, Opcode::Alloca] {
                let types = TypeContext::new();
                let mut layout = DataLayout::default();
                layout
                    .pointer_layout
                    .insert(0, (u32::from(bits / 8), u32::from(bits / 8)));
                types.borrow_mut().set_data_layout(layout);
                let mut ctx = LowerCtx::new();
                ctx.type_store = Some(types.borrow());
                ctx.addr_class = class;
                ctx.value_gpr_class = class;
                ctx.current_offset = i64::from(offset);
                ctx.current_alloca_offset = i64::from(offset);
                let output = ctx.alloc_xreg(class);
                ctx.set_value_desc(output, TypeId::PTR);
                let packet = machine
                    .lowering()
                    .lower_inst(&op, &[], &[output], &mut ctx)
                    .unwrap();
                let base = if offset < 0 { mask - 8 } else { 8 };
                let mut value = base;
                let mut previous = None;
                for (mut inst, bindings) in packet.insts.into_iter().zip(packet.inst_ops) {
                    let source_vreg = previous;
                    for bind in bindings {
                        assert_eq!(bind.vreg.class(), class);
                        if bind.role == forge_codegen::machine::inst::OperandRole::Use {
                            assert_eq!(Some(bind.vreg), source_vreg);
                        } else {
                            previous = Some(bind.vreg);
                        }
                        inst.set_reg_field(
                            bind.field as usize,
                            forge_ir::PReg::new(0, class),
                            class,
                        )
                        .unwrap();
                    }
                    let mut sink = CodeSink::new(forge_ir::Endianness::Little);
                    machine
                        .encoder()
                        .encode(&inst, &forge_codegen::AllocResult::new(), &mut sink)
                        .unwrap();
                    let word = u32::from_le_bytes(sink.bytes().try_into().unwrap());
                    assert!(word & 255 == 1 || unsigned && word & 255 == 5);
                    assert_eq!((word >> 8) & 7, 0, "FP 必须保持不变");
                    let source = (word >> 11) & 7;
                    assert!(source == 6 || source == 0);
                    let raw = ((word >> 16) & 15) as i32;
                    let imm = if unsigned {
                        if word & 255 == 5 { -raw } else { raw }
                    } else {
                        raw << 28 >> 28
                    };
                    value = (if source == 6 { base } else { value })
                        .wrapping_add_signed(i64::from(imm))
                        & mask;
                }
                assert_eq!(previous, Some(output));
                assert_eq!(value, base.wrapping_add_signed(i64::from(offset)) & mask);
            }
        }
    }
    check(frame_addr8::TargetMachine::new(), 8, false);
    check(frame_addr16::TargetMachine::new(), 16, false);
    check(frame_addr32::TargetMachine::new(), 32, false);
    check(frame_addr_unsigned16::TargetMachine::new(), 16, true);
}

#[test]
fn conflicting_abi_registers_are_rejected_before_emission() {
    use forge_abi::{RegRef, RetLoc, Signature, TyView};
    use forge_codegen::{AllocResult, riscv64};
    let machine = riscv64::TargetMachine::new();
    let signature = Signature::new(
        vec![("arg".into(), TyView::int(8, 8))],
        Some(TyView::int(8, 8)),
    );
    let base = forge_codegen::pipeline::abi_target::plan_for_signature(
        &machine,
        &forge_abi::builtin::registry().unwrap(),
        "lp64d",
        &signature,
        TyView::ptr(8),
    )
    .unwrap();
    // 使用不同宽度视图也占同一物理 GPR，不得逃过冲突检查。
    let scratch = RegRef::new(7, 7, RegClass::GPR(32), "X7");
    for case in 0..6 {
        let mut plan = base.clone();
        let mut allocation = AllocResult::new();
        match case {
            0 => {
                plan.args[0].copies = vec![forge_abi::ArgumentCopy {
                    part: 0,
                    reg: scratch.clone(),
                }]
            }
            1 => {
                plan.ret = RetLoc::Reg {
                    reg: scratch.clone(),
                }
            }
            2 => plan.callee_saved.regs.push(scratch.clone()),
            3 => plan.hidden.sret_echo = Some(scratch.clone()),
            4 => plan.hidden.context = Some(scratch.clone()),
            5 => {
                allocation.saved_registers =
                    forge_isa_runtime::machine::saved_registers::SavedRegisters::layout(
                        [scratch.preg()],
                        &machine.reg_info().register_topology(),
                        0,
                        forge_isa_runtime::machine::stack::StackBase::aligned(16).unwrap(),
                        |_| Ok(1),
                    )
                    .unwrap()
            }
            _ => unreachable!(),
        }
        allocation.call_layout = Some(plan);
        for prologue in [true, false] {
            let mut sink = CodeSink::new(forge_ir::Endianness::Little);
            let frame = machine.frame_lowering();
            let result = if prologue {
                frame.emit_prologue(4096, &allocation, &mut sink)
            } else {
                frame.emit_epilogue(4096, &allocation, &mut sink)
            };
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("scratch conflicts")
            );
            assert!(sink.bytes().is_empty(), "错误 ABI 不得发出部分序/尾声");
        }
    }
}

#[test]
fn frame_scratch_uses_physical_write_ranges_and_rejects_unknown_views() {
    use forge_abi::{RegRef, Signature, TyView};
    use forge_codegen::AllocResult;
    let machine = aliases::TargetMachine::new();
    let frame = machine.frame_lowering();
    let mut base = forge_codegen::pipeline::abi_target::plan_for_signature(
        &forge_codegen::riscv64::TargetMachine::new(),
        &forge_abi::builtin::registry().unwrap(),
        "lp64d",
        &Signature::new(vec![], None),
        TyView::ptr(8),
    )
    .unwrap();
    base.callee_saved.regs.clear();
    for (class, num, valid, message) in [
        (RegClass::FPR(16), 201, false, "scratch conflicts"),
        (RegClass::GPR(16), 3, true, ""),
        (RegClass::VEC(64), 97, false, "scratch conflicts"),
        (RegClass::FPR(16), 999, false, "undeclared frame ABI"),
    ] {
        let mut allocation = AllocResult::new();
        let mut plan = base.clone();
        plan.hidden.context = Some(RegRef::new(0, num, class, "probe"));
        allocation.call_layout = Some(plan);
        for prologue in [true, false] {
            let mut sink = CodeSink::new(forge_ir::Endianness::Little);
            let result = if prologue {
                frame.emit_prologue(0, &allocation, &mut sink)
            } else {
                frame.emit_epilogue(0, &allocation, &mut sink)
            };
            assert_eq!(result.is_ok(), valid, "{class:?}/{num}: {result:?}");
            if let Err(error) = result {
                assert!(error.to_string().contains(message), "{error}");
                assert!(sink.bytes().is_empty());
            }
        }
    }
}

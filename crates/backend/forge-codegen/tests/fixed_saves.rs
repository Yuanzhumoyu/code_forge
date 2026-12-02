//! 独立解释混合宽度帧指令：32 位地址、256 位返回地址、异号浮点编码与单字节掩码。
use forge_codegen::{AllocResult, CfiOp, CodeSink, TargetMachine};
use forge_ir::{Endianness, PReg, RegClass};
use forge_isa_runtime::machine::stack::StackBase;
use std::collections::BTreeMap;

include!("isa/declarations/fixed_saves.rs");

#[test]
fn mixed_fixed_saves_preserve_values_and_unwind_at_every_instruction() {
    check(mixed_fixed::TargetMachine::new(), false, false);
    check(outside::TargetMachine::new(), true, false);
    check(mixed_fixed_alias::TargetMachine::new(), false, true);
    check(mixed_fixed_alias_outside::TargetMachine::new(), true, true);
}

fn check(machine: impl TargetMachine, outside: bool, alias: bool) {
    let frame = machine.frame_lowering();
    let topology = machine.reg_info().register_topology();
    for prefix in [0, 3, 19] {
        let fixed = frame
            .fixed_save_layout(
                &topology,
                prefix,
                StackBase::aligned(16).unwrap().subtract(5),
            )
            .unwrap();
        assert_eq!(
            fixed.slots().iter().map(|s| s.reg).collect::<Vec<_>>(),
            [
                PReg::new(74, RegClass::VEC(256)),
                PReg::new(41, RegClass::FPR(32)),
                PReg::new(98, RegClass::KReg(8)),
                if alias {
                    PReg::new(199, RegClass::VEC(32))
                } else {
                    PReg::new(6, RegClass::GPR(32))
                },
            ]
        );
        // 手算实际地址对齐：入口余数 11，首槽至少 prefix+32，最低地址须 16 对齐。
        let first_depth = ((prefix + 32 + 4) / 16) * 16 + 11;
        assert_eq!(
            fixed.slots().iter().map(|s| s.depth).collect::<Vec<_>>(),
            [
                first_depth,
                first_depth + 4,
                first_depth + 5,
                first_depth + 9
            ]
        );
        for &size in if outside {
            &[0, 128, 4096][..]
        } else {
            &[128, 4096][..]
        } {
            let mut allocation = AllocResult::new();
            allocation.fixed_saved_registers = fixed.clone();
            // 本谱故意不提供普通收参 move。变参保存必须独立发射，且 SP 模板
            // 必须在实际分配局部帧后写入；不能碰到上方固定保存槽。
            if size != 0 {
                let mut plan = forge_codegen::pipeline::abi_target::plan_for_signature(
                    &forge_codegen::x86::TargetMachine::new(),
                    &forge_abi::builtin::registry().unwrap(),
                    "sysv64",
                    &forge_abi::Signature::new(vec![], None).variadic(0),
                    forge_abi::TyView::ptr(8),
                )
                .unwrap();
                // 仅复用变参形状构造器；保存义务由本测试目标的固定槽独立声明。
                plan.callee_saved.regs.clear();
                plan.hidden = Default::default();
                let save = plan.va_area.as_mut().unwrap().save.as_mut().unwrap();
                save.size = 32;
                save.align = 16;
                save.slots = vec![forge_isa_runtime::machine::call_layout::VaSaveSlot {
                    reg: forge_abi::RegRef::new(0, 74, RegClass::VEC(256), "V1"),
                    offset: 0,
                    size: 32,
                }];
                allocation.call_layout = Some(plan);
                // 初始 SP=100011，向下到 16 对齐的 99904，距离107。
                let final_fp = if outside { fixed.depth() } else { 0 };
                allocation.va_save_off = Some(i64::from(final_fp) - 107);
            }
            let mut sink = CodeSink::new(Endianness::Big);
            frame.emit_prologue(size, &allocation, &mut sink).unwrap();
            let body_end = sink.offset();
            frame.emit_epilogue(size, &allocation, &mut sink).unwrap();
            let cfi = sink.take_cfi().unwrap().unwrap();
            let initial_sp = 100_011u32;
            let initial_fp = 55_555u32;
            let columns = [100, 501, 900, 307, 46, 55, 706, 807];
            let mut gpr = [101u32, 202, 303, 404, 505, 606, initial_fp, initial_sp];
            let initial: BTreeMap<u32, Vec<u8>> = [
                (974, (0..32).map(|i| i * 7 + 1).collect()),
                (941, vec![0xde, 0xad, 0xbe, 0xef]),
                (998, vec![0xab]),
                (706, initial_fp.to_be_bytes().to_vec()),
            ]
            .into();
            let mut values = initial.clone();
            let mut memory = BTreeMap::<u32, u8>::new();
            let mut saves = BTreeMap::<u32, (i64, u16)>::new();
            let mut rule = (807, 3i64);
            let cfa = i64::from(initial_sp) + 3;
            let mut rows = cfi.rows.iter().peekable();
            let (words, tail) = sink.bytes().as_chunks::<4>();
            assert!(tail.is_empty());
            for (i, bytes) in words.iter().enumerate() {
                let word = u32::from_be_bytes(*bytes);
                let opcode = word & 255;
                let (column, width, base, offset, load) = if (5..=10).contains(&opcode) {
                    let encoded = (word >> 8) & 255;
                    let column = match opcode {
                        5 | 6 => {
                            assert_eq!(encoded, 201);
                            941
                        }
                        7 | 8 => {
                            assert_eq!(encoded, 74);
                            974
                        }
                        9 | 10 => {
                            assert_eq!(encoded, 98);
                            998
                        }
                        _ => unreachable!(),
                    };
                    let width = match column {
                        941 => 4,
                        974 => 32,
                        _ => 1,
                    };
                    (
                        column,
                        width,
                        ((word >> 16) & 7) as usize,
                        i64::from((word >> 19) as u8 as i8),
                        opcode % 2 == 1,
                    )
                } else {
                    let dst = ((word >> 8) & 7) as usize;
                    let src = ((word >> 11) & 7) as usize;
                    let offset = i64::from((word >> 16) as u8 as i8);
                    if opcode == 1 {
                        gpr[dst] = (i64::from(gpr[src]) + offset) as u32;
                    }
                    (
                        columns[dst],
                        if opcode == 2 || opcode == 3 { 4 } else { 0 },
                        src,
                        offset,
                        opcode == 2,
                    )
                };
                if width != 0 {
                    let address = (i64::from(gpr[base]) + offset) as u32;
                    assert!(address >= gpr[7], "任何保存都必须位于已经分配的 SP 之上");
                    let occupied = if outside { fixed.depth() + size } else { size };
                    assert!(
                        address >= initial_sp - occupied && address + width <= initial_sp - prefix
                    );
                    if load {
                        let value: Vec<_> = (0..width).map(|n| memory[&(address + n)]).collect();
                        if column == 706 {
                            gpr[6] = u32::from_be_bytes(value.as_slice().try_into().unwrap());
                        }
                        values.insert(column, value);
                    } else {
                        let value = &values[&column];
                        for (n, byte) in value.iter().enumerate() {
                            memory.insert(address + n as u32, *byte);
                        }
                    }
                }
                let pc = (i + 1) * 4;
                while rows.peek().is_some_and(|(at, _)| *at as usize == pc) {
                    for op in &rows.next().unwrap().1 {
                        match *op {
                            CfiOp::DefCfa { register, offset } => rule = (register, offset),
                            CfiOp::SaveReg {
                                register,
                                offset,
                                bytes,
                                register_bytes,
                            } => {
                                assert_eq!(bytes, register_bytes);
                                saves.insert(register, (offset, bytes));
                            }
                            CfiOp::SameValue(register) => {
                                saves.remove(&register);
                            }
                            _ => panic!("unexpected CFI {op:?}"),
                        }
                    }
                }
                let base = columns.iter().position(|c| *c == rule.0).unwrap();
                assert_eq!(i64::from(gpr[base]) + rule.1, cfa, "pc={pc}");
                for (&column, &(offset, bytes)) in &saves {
                    let actual: Vec<_> = (0..bytes)
                        .map(|n| memory[&((cfa + offset + i64::from(n)) as u32)])
                        .collect();
                    assert_eq!(actual, initial[&column]);
                }
                if pc == body_end {
                    if size != 0 {
                        let saved: Vec<_> = (0..32).map(|n| memory[&(99_904 + n)]).collect();
                        assert_eq!(saved, initial[&974], "SP 相对变参保存必须写入计划位置");
                    }
                    for column in [974, 941, 998] {
                        values.get_mut(&column).unwrap().fill(0);
                    }
                }
            }
            assert_eq!(values, initial);
            assert_eq!((gpr[6], gpr[7]), (initial_fp, initial_sp));
            assert!(saves.is_empty());
        }
    }
}

#[test]
fn missing_fixed_layout_cannot_silently_omit_required_saves() {
    let machine = mixed_fixed::TargetMachine::new();
    let mut sink = CodeSink::new(Endianness::Big);
    let error = machine
        .frame_lowering()
        .emit_prologue(128, &AllocResult::new(), &mut sink)
        .unwrap_err();
    assert!(error.to_string().contains("fixed save layout"));
    assert!(sink.bytes().is_empty());
}

#[test]
fn abi_save_obligations_use_actual_frame_views_without_integer_move_labels() {
    use forge_isa_runtime::machine::saved_registers::SavedRegisters;
    let machine = mixed_fixed::TargetMachine::new();
    let mut registry = forge_abi::AbiRegistry::new();
    registry
        .insert_rules_toml(
            "name='saved'\nstack_align=16\nstack={slot_bytes=4}\ncallee_saved={pools=['saved']}\n",
        )
        .unwrap();
    registry
        .insert_binding_toml("isa='mixed_fixed'\nconv='saved'\n[pools]\nsaved=['V0','M0']\n")
        .unwrap();
    let plan = forge_codegen::pipeline::abi_target::plan_for_signature(
        &machine,
        &registry,
        "saved",
        &forge_abi::Signature::new(vec![], None),
        forge_abi::TyView::ptr(4),
    )
    .unwrap();
    let frame = machine.frame_lowering();
    let topology = machine.reg_info().register_topology();
    let saved = SavedRegisters::layout(
        plan.callee_saved.regs.iter().map(|r| r.preg()),
        &topology,
        0,
        StackBase::aligned(16).unwrap(),
        |reg| frame.saved_register_alignment(reg),
    )
    .unwrap();
    assert_eq!(
        saved
            .slots()
            .iter()
            .map(|s| (s.reg.class, s.depth))
            .collect::<Vec<_>>(),
        [(RegClass::VEC(256), 32), (RegClass::KReg(8), 33)]
    );
    // 同一目标有 64 位浮点编码视图，但只声明 32 位保存对象。存在某条宽指令
    // 不能授予更宽的帧保存能力；在真实视图查询处失败，不能靠摘要最大值放行。
    assert!(
        frame
            .saved_register_alignment(PReg::new(201, RegClass::FPR(64)))
            .is_err()
    );
}

#[test]
fn fixed_layout_requires_actual_template_alignment() {
    let machine = mixed_fixed::TargetMachine::new();
    // 入口仅保证 8 对齐时，固定减栈不能保证向量槽的 16 对齐。
    let error = machine
        .frame_lowering()
        .fixed_save_layout(
            &machine.reg_info().register_topology(),
            0,
            StackBase::aligned(8).unwrap(),
        )
        .unwrap_err();
    assert!(error.to_string().contains("align"));
}

#[test]
fn variadic_save_checks_template_alignment_even_when_abi_area_allows_bytes() {
    let machine = mixed_fixed::TargetMachine::new();
    let frame = machine.frame_lowering();
    let mut allocation = AllocResult::new();
    allocation.fixed_saved_registers = frame
        .fixed_save_layout(
            &machine.reg_info().register_topology(),
            0,
            StackBase::aligned(16).unwrap().subtract(5),
        )
        .unwrap();
    let mut plan = forge_codegen::pipeline::abi_target::plan_for_signature(
        &forge_codegen::x86::TargetMachine::new(),
        &forge_abi::builtin::registry().unwrap(),
        "sysv64",
        &forge_abi::Signature::new(vec![], None).variadic(0),
        forge_abi::TyView::ptr(8),
    )
    .unwrap();
    plan.callee_saved.regs.clear();
    plan.hidden = Default::default();
    let save = plan.va_area.as_mut().unwrap().save.as_mut().unwrap();
    save.size = 32;
    save.align = 1;
    save.slots = vec![forge_isa_runtime::machine::call_layout::VaSaveSlot {
        reg: forge_abi::RegRef::new(0, 74, RegClass::VEC(256), "V1"),
        offset: 0,
        size: 32,
    }];
    allocation.call_layout = Some(plan);
    // FP 余数为 11：-107 的实际地址满足向量的 16 对齐，-106 则不满足。
    for (offset, valid) in [(-107, true), (-106, false)] {
        allocation.va_save_off = Some(offset);
        let mut sink = CodeSink::new(Endianness::Big);
        let result = frame.emit_prologue(128, &allocation, &mut sink);
        assert_eq!(result.is_ok(), valid, "offset={offset}, {result:?}");
        if let Err(error) = result {
            assert!(error.to_string().contains("alignment"), "{error}");
            assert!(
                sink.bytes().is_empty(),
                "晚期变参错误不能保留固定保存与减栈指令"
            );
            assert!(sink.take_cfi().unwrap().is_none());
        }
    }
}

//! 独立执行帧指令，逐条检查 CFA 与保存位置；不能只比较生成器自己的数据。
use forge_codegen::{AllocResult, CfiOp, CodeSink, TargetMachine};
use forge_ir::{Endianness, PReg, RegClass};
use forge_isa_runtime::machine::saved_registers::SavedRegisters;
use forge_isa_runtime::machine::stack::StackBase;
include!("isa/declarations/cfi_emission.rs");

#[test]
fn external_big_endian_32_bit_frame_tracks_every_instruction() {
    let machine = cfi32::TargetMachine::new();
    let frame = machine.frame_lowering();
    let mut allocation = AllocResult::new();
    allocation.fixed_saved_registers = frame
        .fixed_save_layout(
            &machine.reg_info().register_topology(),
            0,
            StackBase::aligned(4).unwrap(),
        )
        .unwrap();
    allocation.saved_registers = SavedRegisters::layout(
        [PReg::new(1, RegClass::GPR(32))],
        &machine.reg_info().register_topology(),
        8,
        StackBase::aligned(4).unwrap(),
        |_| Ok(1),
    )
    .unwrap();
    for size in [16, 256, 4096] {
        let mut sink = CodeSink::new(Endianness::Big);
        frame.emit_prologue(size, &allocation, &mut sink).unwrap();
        frame.emit_epilogue(size, &allocation, &mut sink).unwrap();
        let cfi = sink.take_cfi().unwrap().unwrap();
        assert_eq!(cfi.entry.return_register, 900);
        assert_eq!(cfi.entry.return_bytes, 4);
        let columns = [100, 501, 900, 307, 46, 55, 706, 807];
        let initial = [101u64, 202, 303, 404, 505, 606, 707, 100_000];
        let mut regs = initial;
        let cfa = initial[7] + 3;
        let mut rule = (807, 3i64);
        let mut saves = std::collections::BTreeMap::new();
        let mut memory = std::collections::BTreeMap::new();
        let mut rows = cfi.rows.iter().peekable();
        let (words, tail) = sink.bytes().as_chunks::<4>();
        assert!(tail.is_empty());
        for (i, bytes) in words.iter().enumerate() {
            let word = u32::from_be_bytes(*bytes);
            let dst = ((word >> 8) & 7) as usize;
            let src = ((word >> 11) & 7) as usize;
            let imm = i64::from((word >> 16) as u8 as i8);
            let address = regs[src].wrapping_add_signed(imm);
            match word & 255 {
                1 => regs[dst] = address,
                2 => regs[dst] = memory[&address],
                3 => {
                    memory.insert(address, regs[dst]);
                }
                4 => {}
                op => panic!("unexpected opcode {op}"),
            }
            let pc = (i as u32 + 1) * 4;
            while rows.peek().is_some_and(|(at, _)| *at == pc) {
                for op in &rows.next().unwrap().1 {
                    match *op {
                        CfiOp::DefCfa { register, offset } => rule = (register, offset),
                        CfiOp::SaveReg {
                            register,
                            offset,
                            bytes,
                            register_bytes,
                        } => {
                            assert_eq!((bytes, register_bytes), (4, 4));
                            saves.insert(register, offset);
                        }
                        CfiOp::SameValue(register) => {
                            saves.remove(&register);
                        }
                        _ => panic!("unexpected state operation"),
                    }
                }
            }
            let base = columns.iter().position(|r| *r == rule.0).unwrap();
            assert_eq!(
                regs[base].wrapping_add_signed(rule.1),
                cfa,
                "size={size}, pc={pc}"
            );
            for (&column, &offset) in &saves {
                let physical = columns.iter().position(|r| *r == column).unwrap();
                assert_eq!(memory[&cfa.wrapping_add_signed(offset)], initial[physical]);
            }
        }
        assert!(rows.next().is_none());
        assert!(saves.is_empty());
        for i in [1, 2, 6, 7] {
            assert_eq!(regs[i], initial[i]);
        }
    }
}

#[test]
fn mixed_views_keep_exact_save_widths_and_restore_fp_before_ret() {
    let machine = forge_codegen::arm64::TargetMachine::new();
    let frame = machine.frame_lowering();
    for size in [64, 4096] {
        for reverse in [false, true] {
            let mut regs = vec![
                PReg::new(19, RegClass::GPR(64)),
                PReg::new(8, RegClass::FPR(128)),
                PReg::new(9, RegClass::FPR(64)),
            ];
            if reverse {
                regs.reverse();
            }
            let mut allocation = AllocResult::new();
            allocation.fixed_saved_registers = frame
                .fixed_save_layout(
                    &machine.reg_info().register_topology(),
                    0,
                    StackBase::aligned(16).unwrap(),
                )
                .unwrap();
            allocation.saved_registers = SavedRegisters::layout(
                regs,
                &machine.reg_info().register_topology(),
                16,
                StackBase::aligned(16).unwrap(),
                |r| frame.saved_register_alignment(r),
            )
            .unwrap();
            let mut sink = CodeSink::new(Endianness::Little);
            frame.emit_prologue(size, &allocation, &mut sink).unwrap();
            let body_end = sink.offset() as u32;
            frame.emit_epilogue(size, &allocation, &mut sink).unwrap();
            let cfi = sink.take_cfi().unwrap().unwrap();
            let mut saved = std::collections::BTreeMap::new();
            assert!(
                cfi.rows
                    .iter()
                    .flat_map(|(_, ops)| ops)
                    .any(|op| *op == CfiOp::Undefined(73))
            );
            assert!(
                cfi.rows
                    .iter()
                    .flat_map(|(_, ops)| ops)
                    .any(|op| *op == CfiOp::SameValue(72))
            );
            for (pc, ops) in &cfi.rows {
                for op in ops {
                    if let CfiOp::SaveReg {
                        register,
                        offset,
                        bytes,
                        register_bytes,
                    } = *op
                    {
                        assert!(*pc <= body_end);
                        saved.insert(register, (offset, bytes, register_bytes));
                    }
                }
            }
            for slot in allocation.saved_registers.slots() {
                let (column, full) = if slot.reg.class.is_fp() {
                    (64 + slot.reg.num, 16)
                } else {
                    (slot.reg.num, 8)
                };
                assert_eq!(
                    saved[&column],
                    (-i64::from(slot.depth), slot.reg.class.bytes(), full)
                );
            }
            assert!(
                cfi.rows
                    .iter()
                    .any(|(pc, ops)| *pc > body_end && ops.contains(&CfiOp::SameValue(29)))
            );
            let final_cfa = cfi
                .rows
                .iter()
                .flat_map(|(_, ops)| ops)
                .filter_map(|op| match op {
                    CfiOp::DefCfa { register, offset } => Some((*register, *offset)),
                    _ => None,
                })
                .next_back();
            assert_eq!(final_cfa, Some((31, 0)));
        }
    }
}

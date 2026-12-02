//! 独立解释外部 16 位目标的实际指令字；不借生产解码器验证模板选择。
use forge_codegen::{AllocResult, CodeSink, TargetMachine};
use forge_ir::{Endianness, PReg, RegClass};
use forge_isa_runtime::machine::frame::FrameAddress;
use forge_isa_runtime::machine::stack::StackBase;

include!("isa/declarations/frame_operands.rs");

#[test]
fn transfer_selection_obeys_values_and_materializes_even_zero_offsets() {
    let machine = frame_operands::TargetMachine::new();
    let frame = machine.frame_lowering();
    let class = RegClass::GPR(16);
    let layout = frame.spill_layout(class).unwrap().unwrap();
    assert_eq!((layout.size, layout.align), (2, 8));
    for value in [0, 1, 2, 4, 5, 6] {
        for offset in [-819, -1, 0, 2, 818] {
            for load in [false, true] {
                let mut sink = CodeSink::new(Endianness::Big);
                if load {
                    frame.emit_spill_load(
                        PReg::new(value, class),
                        FrameAddress::from_fp(i64::from(offset)),
                        2,
                        &mut sink,
                    )
                } else {
                    frame.emit_spill_store(
                        PReg::new(value, class),
                        FrameAddress::from_fp(i64::from(offset)),
                        2,
                        &mut sink,
                    )
                }
                .unwrap();
                let mut regs = [11u16, 22, 33, 44, 55, 66, 16000, 24000];
                let initial = regs;
                let address = regs[6].wrapping_add_signed(offset as i16);
                let mut accesses = 0;
                let (words, tail) = sink.bytes().as_chunks::<4>();
                assert!(tail.is_empty());
                assert!(words.len() >= 2, "访存不接受 FP，零位移也需要地址复制");
                for word in words {
                    let word = u32::from_be_bytes(*word);
                    let dst = ((word >> 8) & 7) as usize;
                    let src = ((word >> 11) & 7) as usize;
                    let imm = ((word >> 16) & 255) as u8;
                    match word & 255 {
                        2 => {
                            assert_eq!(dst, 3);
                            regs[dst] = regs[src].wrapping_add_signed(i16::from(imm as i8));
                        }
                        opcode => {
                            let expected = if [0, 1, 4].contains(&value) { 3 } else { 5 };
                            assert_eq!(opcode, expected + u32::from(!load));
                            assert_eq!(dst, value as usize);
                            assert_eq!(src, 3);
                            assert_eq!(regs[src].wrapping_add(u16::from(imm) * 2), address);
                            accesses += 1;
                            if load {
                                regs[dst] = 123;
                            } else {
                                assert_eq!(regs[dst], initial[dst]);
                            }
                        }
                    }
                }
                assert_eq!(accesses, 1);
                for i in 0..8 {
                    if i != 3 && !(load && i == value as usize) {
                        assert_eq!(regs[i], initial[i]);
                    }
                }
            }
        }
    }
    for value in [3, 7, 99] {
        let mut sink = CodeSink::new(Endianness::Big);
        assert!(
            frame
                .emit_spill_store(
                    PReg::new(value, class),
                    FrameAddress::from_fp(819),
                    2,
                    &mut sink
                )
                .is_err()
        );
        assert!(sink.bytes().is_empty(), "拒绝候选前不能发出地址计算前缀");
    }
}

#[test]
fn fixed_saves_select_and_align_using_the_sp_context() {
    let machine = frame_operands::TargetMachine::new();
    let frame = machine.frame_lowering();
    let class = RegClass::GPR(16);
    assert_eq!(
        frame.saved_register_alignment(PReg::new(6, class)).unwrap(),
        8
    );
    let fixed = frame
        .fixed_save_layout(
            &machine.reg_info().register_topology(),
            0,
            StackBase::aligned(16).unwrap(),
        )
        .unwrap();
    assert_eq!(
        fixed.depth(),
        8,
        "固定保存只能选 SP 模板，普通保存的公共布局同样必须满足该候选的 8 字节对齐"
    );
    let mut allocation = AllocResult::new();
    allocation.fixed_saved_registers = fixed;
    for load in [false, true] {
        let mut sink = CodeSink::new(Endianness::Big);
        if load {
            frame.emit_epilogue(32, &allocation, &mut sink)
        } else {
            frame.emit_prologue(32, &allocation, &mut sink)
        }
        .unwrap();
        let words: Vec<_> = sink
            .bytes()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|w| u32::from_be_bytes(*w))
            .collect();
        let memory: Vec<_> = words
            .iter()
            .filter(|w| (3..=8).contains(&(*w & 255)))
            .collect();
        assert_eq!(memory.len(), 1);
        assert_eq!(memory[0] & 255, if load { 7 } else { 8 });
        assert_eq!((memory[0] >> 11) & 7, 7);
        assert_eq!((memory[0] >> 16) & 255, 12, "SP + 24 指向固定槽");
        assert!(
            words.iter().all(|w| w & 255 != 2),
            "地址加法不接受 SP，不能强行套用 FP 模板"
        );
    }
}

#[test]
fn push_pop_acceptance_controls_layout_and_both_emission_directions() {
    let machine = outside::TargetMachine::new();
    let frame = machine.frame_lowering();
    let class = RegClass::GPR(16);
    assert_eq!(
        frame.saved_register_alignment(PReg::new(0, class)).unwrap(),
        1
    );
    assert_eq!(
        frame.saved_register_alignment(PReg::new(6, class)).unwrap(),
        8
    );
    let mut allocation = AllocResult::new();
    allocation.fixed_saved_registers = frame
        .fixed_save_layout(
            &machine.reg_info().register_topology(),
            0,
            StackBase::aligned(16).unwrap(),
        )
        .unwrap();
    assert_eq!(allocation.fixed_saved_registers.depth(), 8);
    for load in [false, true] {
        let mut sink = CodeSink::new(Endianness::Big);
        if load {
            frame.emit_epilogue(32, &allocation, &mut sink)
        } else {
            frame.emit_prologue(32, &allocation, &mut sink)
        }
        .unwrap();
        let words: Vec<_> = sink
            .bytes()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|w| u32::from_be_bytes(*w))
            .collect();
        assert!(
            words.iter().all(|w| ![9, 10].contains(&(w & 255))),
            "push/pop 不接受保存视图"
        );
        let memory: Vec<_> = words
            .iter()
            .filter(|w| (3..=8).contains(&(*w & 255)))
            .collect();
        assert_eq!(memory.len(), 1);
        assert_eq!(memory[0] & 255, if load { 7 } else { 8 });
        assert_eq!((memory[0] >> 11) & 7, 7);
        assert_eq!((memory[0] >> 16) & 255, 0, "外置保存先减栈，再使用 SP + 0");
    }
}

#[test]
fn missing_scratch_readback_rejects_materialization_before_any_output() {
    let machine = no_chain::TargetMachine::new();
    let frame = machine.frame_lowering();
    let class = RegClass::GPR(16);
    assert!(
        frame.spill_layout(class).unwrap().is_none(),
        "可分配值不能有缺失搬运能力"
    );
    for load in [false, true] {
        let mut sink = CodeSink::new(Endianness::Big);
        let result = if load {
            frame.emit_spill_load(
                PReg::new(4, class),
                FrameAddress::from_fp(819),
                2,
                &mut sink,
            )
        } else {
            frame.emit_spill_store(
                PReg::new(4, class),
                FrameAddress::from_fp(819),
                2,
                &mut sink,
            )
        };
        assert!(result.is_err());
        assert!(
            sink.bytes().is_empty(),
            "不能在第二次地址加法失败前先发布第一条"
        );
    }
}

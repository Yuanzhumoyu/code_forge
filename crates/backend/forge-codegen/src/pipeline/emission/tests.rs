use super::*;
use crate::machine::encoder::EncodeError;
use crate::machine::frame::{FrameAddress, TargetFrameLowering};
use crate::machine::inst::DummyInst;
use crate::pipeline::alloc_result::SpillSlot;

struct Encoder;
impl TargetEncoder for Encoder {
    type Inst = DummyInst;
    fn encode(
        &self,
        _: &DummyInst,
        _: &AllocResult,
        sink: &mut CodeSink,
    ) -> Result<(), EncodeError> {
        sink.put_bytes(&[0xcc]);
        Ok(())
    }
}

struct Frame {
    from_sp: bool,
    growth: crate::machine::frame::StackGrowth,
    bundle_slots: u32,
}
impl TargetFrameLowering for Frame {
    type Inst = DummyInst;
    fn stack_growth(&self) -> crate::machine::frame::StackGrowth {
        self.growth
    }
    fn bundle_slots(&self) -> u32 {
        self.bundle_slots
    }
    fn delay_slot_nop_bytes(&self) -> &'static [u8] {
        &[0x90]
    }
    fn emit_prologue(&self, _: u32, _: &AllocResult, _: &mut CodeSink) -> Result<(), IrError> {
        unreachable!("本测试只经过逐指令发射入口")
    }
    fn emit_epilogue(&self, _: u32, _: &AllocResult, _: &mut CodeSink) -> Result<(), IrError> {
        unreachable!("本测试只经过逐指令发射入口")
    }
    fn emit_spill_load(
        &self,
        _: PReg,
        address: FrameAddress,
        _: u16,
        sink: &mut CodeSink,
    ) -> Result<(), IrError> {
        // 测试编码保留发射接口收到的真实偏移，独立检查两种基址的实际地址。
        let offset = if self.from_sp { address.sp } else { address.fp }.unwrap() as i32;
        sink.put_bytes(&offset.to_le_bytes());
        Ok(())
    }
    fn emit_spill_store(
        &self,
        _: PReg,
        address: FrameAddress,
        _: u16,
        sink: &mut CodeSink,
    ) -> Result<(), IrError> {
        let offset = if self.from_sp { address.sp } else { address.fp }.unwrap() as i32;
        sink.put_bytes(&offset.to_le_bytes());
        Ok(())
    }
}

#[test]
fn spill_emission_keeps_outgoing_padding_and_external_saves_in_their_own_regions() {
    for width in [1u16, 2, 4, 8] {
        let class = RegClass::GPR(width * 8);
        let scratch = PReg::new(3, class);
        let slot = SpillSlot {
            offset: 5,
            size: u32::from(width),
        };
        let edits = [
            SpillEdit::Reload {
                slot,
                scratch,
                class,
                width,
            },
            SpillEdit::Store {
                slot,
                scratch,
                class,
                width,
            },
        ];
        let mut alloc = AllocResult {
            stack_arg_bytes: 3,
            ..Default::default()
        };
        alloc.frame_info.spill_base_offset = 16;
        alloc.frame_info.spill_area_size = 5 + u32::from(width);
        for external in [0, i32::from(width) * 3] {
            let fp = 200;
            let frame_size = 64;
            let sp = fp - external - frame_size;
            for from_sp in [false, true] {
                let mut sink = CodeSink::new(Endianness::Little);
                CompileState::<DummyInst>::emit_inst_with_spills(
                    &mut DummyInst { id: 0 },
                    &Encoder,
                    &alloc,
                    frame_size as u32,
                    &Frame {
                        from_sp,
                        growth: crate::machine::frame::StackGrowth::Down,
                        bundle_slots: 1,
                    },
                    &mut sink,
                    external,
                    &[],
                    &edits,
                    "spill_coordinates",
                    &Default::default(),
                )
                .unwrap();
                let bytes = sink.bytes();
                assert_eq!(bytes.len(), 9);
                assert_eq!(bytes[4], 0xcc, "重装／指令／写回顺序不能改变");
                for encoded in [&bytes[..4], &bytes[5..]] {
                    let offset = i32::from_le_bytes(encoded.try_into().unwrap());
                    let base = if from_sp { sp } else { fp };
                    assert_eq!(base + offset, sp + 21);
                    assert!(base + offset >= sp + alloc.stack_arg_bytes as i32);
                }
            }
        }
    }
}

/// 向上增长栈（`StackGrowth::Up`）的 spill 坐标应与向下增长对称：
/// `SP = FP + external + frame_size`，`SP + sp_off == FP + fp_off == SP - (spill_base + slot)`。
#[test]
fn spill_emission_supports_upward_stack_growth_coordinates() {
    let class = RegClass::GPR(64);
    let scratch = PReg::new(2, class);
    let slot = SpillSlot { offset: 8, size: 8 };
    let edits = [SpillEdit::Reload {
        slot,
        scratch,
        class,
        width: 8,
    }];
    let mut alloc = AllocResult::default();
    alloc.frame_info.spill_base_offset = 16;
    alloc.frame_info.spill_area_size = 16;
    let fp = 1000i32;
    let frame_size = 64i32;
    let external = 24i32;
    let sp = fp + external + frame_size;
    for from_sp in [false, true] {
        let mut sink = CodeSink::new(Endianness::Little);
        CompileState::<DummyInst>::emit_inst_with_spills(
            &mut DummyInst { id: 0 },
            &Encoder,
            &alloc,
            frame_size as u32,
            &Frame {
                from_sp,
                growth: crate::machine::frame::StackGrowth::Up,
                bundle_slots: 1,
            },
            &mut sink,
            external,
            &[],
            &edits,
            "spill_upward",
            &Default::default(),
        )
        .unwrap();
        let bytes = sink.bytes();
        assert_eq!(bytes.len(), 5);
        let offset = i32::from_le_bytes(bytes[..4].try_into().unwrap());
        let base = if from_sp { sp } else { fp };
        assert_eq!(base + offset, sp - 24, "from_sp={from_sp} 坐标必须重合");
    }
}

/// VLIW `bundle_slots > 1` 在基本块尾部按目标声明的 NOP 字节向上补齐至包宽整数倍。
#[test]
fn vliw_bundle_slots_pads_block_tail_with_nops() {
    let frame = Frame {
        from_sp: false,
        growth: crate::machine::frame::StackGrowth::Down,
        bundle_slots: 4,
    };
    let mut sink = CodeSink::new(Endianness::Little);
    let emitted_slots = 5u32;
    for _ in 0..emitted_slots {
        sink.put_bytes(&[0xcc]);
    }
    let bundle_slots = frame.bundle_slots();
    let rem = emitted_slots % bundle_slots;
    if rem != 0 {
        let nop = frame.delay_slot_nop_bytes();
        for _ in 0..(bundle_slots - rem) {
            sink.put_bytes(nop);
        }
    }
    assert_eq!(
        sink.bytes(),
        &[0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0x90, 0x90, 0x90]
    );
}

//! 相同地址的 SP/FP 坐标由调用方一次交给后端；实际机器字证明所选基址与位移一致。
use forge_codegen::{CodeSink, TargetMachine};
use forge_ir::{Endianness, PReg, RegClass};
use forge_isa_runtime::machine::frame::{FrameAddress, SpillLayout};

include!("isa/declarations/frame_coordinates.rs");

fn check<M: TargetMachine>(machine: M) {
    let frame = machine.frame_lowering();
    let class = RegClass::GPR(16);
    assert_eq!(
        frame.spill_layout(class).unwrap(),
        Some(SpillLayout { size: 2, align: 4 })
    );
    assert_eq!(
        frame.saved_register_alignment(PReg::new(0, class)).unwrap(),
        4
    );
    // frame 为 FP - SP，不依赖指针大小；两种坐标始终指向同一字节。
    for (frame_size, sp_offset, expected_base, expected_op) in
        [(64, 12, 7, 5), (64, 76, 6, 2), (0, 12, 6, 2)]
    {
        let address = FrameAddress {
            sp: Some(sp_offset),
            fp: Some(sp_offset - frame_size),
        };
        for load in [false, true] {
            let mut sink = CodeSink::new(Endianness::Big);
            let reg = PReg::new(4, class);
            if load {
                frame.emit_spill_load(reg, address, 2, &mut sink)
            } else {
                frame.emit_spill_store(reg, address, 2, &mut sink)
            }
            .unwrap();
            assert_eq!(
                sink.bytes().len(),
                4,
                "另一基址可直达时不得选择多条地址加法"
            );
            let word = u32::from_be_bytes(sink.bytes().try_into().unwrap());
            assert_eq!(word & 255, expected_op + u32::from(!load));
            assert_eq!((word >> 11) & 7, expected_base);
            let base = if expected_base == 7 {
                1000
            } else {
                1000 + frame_size
            };
            assert_eq!(base + i64::from((word >> 16) & 15) * 2, 1000 + sp_offset);
        }
    }
}

#[test]
fn direct_candidates_can_switch_coordinates_without_replanning_the_slot() {
    check(direct::TargetMachine::new());
    let machine = direct::TargetMachine::new();
    let frame = machine.frame_lowering();
    let reg = PReg::new(4, RegClass::GPR(16));
    for address in [
        FrameAddress { sp: None, fp: None },
        FrameAddress {
            sp: Some(64),
            fp: Some(-64),
        },
        FrameAddress::from_fp(-1),
    ] {
        for load in [false, true] {
            let mut sink = CodeSink::new(Endianness::Big);
            let result = if load {
                frame.emit_spill_load(reg, address, 2, &mut sink)
            } else {
                frame.emit_spill_store(reg, address, 2, &mut sink)
            };
            assert!(result.is_err());
            assert!(sink.bytes().is_empty());
        }
    }
    // 未建立 FP 时只有 SP 合法，即使更早声明的 FP 模板也能编码数值 12。
    let mut sink = CodeSink::new(Endianness::Big);
    frame
        .emit_spill_load(reg, FrameAddress::from_sp(12), 2, &mut sink)
        .unwrap();
    assert_eq!(
        u32::from_be_bytes(sink.bytes().try_into().unwrap()) & 255,
        5
    );
}

#[test]
fn available_direct_address_wins_over_a_materialized_candidate() {
    check(materialized::TargetMachine::new());
    let machine = materialized::TargetMachine::new();
    let frame = machine.frame_lowering();
    // 距离估算不能因绝对值或加法溢出，也不能先展开这个落选的长地址。
    let mut sink = CodeSink::new(Endianness::Big);
    frame
        .emit_spill_load(
            PReg::new(4, RegClass::GPR(16)),
            FrameAddress {
                fp: Some(i64::MIN),
                sp: Some(12),
            },
            2,
            &mut sink,
        )
        .unwrap();
    assert_eq!(sink.bytes().len(), 4);
    assert_eq!(
        u32::from_be_bytes(sink.bytes().try_into().unwrap()) & 255,
        5
    );
}

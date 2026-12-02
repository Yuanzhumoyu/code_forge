//! 连续编码保留符号、端序、固定边界与辅助调用身份，失败不会发布半截产物。
use forge_codegen::machine::{fixed_sequence::FixedSequence, inst::MachineInst};
use forge_codegen::{AllocResult, CodeSink, SymbolRef, TargetFeatures, TargetMachine};
use forge_ir::{Endianness, PReg, RegClass, TlsRelocationKind};
include!("isa/declarations/fixed_sequence.rs");

fn lower() -> forge_codegen::machine::lowering::InstPacket<sequence100::Inst> {
    let mut ctx = forge_codegen::LowerCtx::new();
    ctx.current_address = Some(SymbolRef::named("state"));
    let out = ctx.alloc_xreg(RegClass::GPR(16));
    sequence100::TargetMachine::new()
        .lowering()
        .lower_inst(&forge_ir::Opcode::TlsAddr, &[], &[out], &mut ctx)
        .unwrap()
}

#[test]
fn dsl_bundles_fixed_region_and_keeps_virtual_result_outside() {
    let packet = lower();
    assert_eq!(packet.insts.len(), 2);
    assert_eq!(packet.inst_ops.len(), 2);
    assert!(packet.inst_ops[0].is_empty());
    assert_eq!(packet.inst_ops[1].len(), 1);
    let bundle = &packet.insts[0];
    assert_eq!(bundle.encoded_sequence().unwrap().len(), 2);
    assert!(bundle.is_call() && bundle.has_side_effects());
    assert_eq!(
        bundle.call_clobbers().unwrap(),
        [
            forge_ir::RegClobber::All(PReg::new(41, RegClass::GPR(16))),
            forge_ir::RegClobber::All(PReg::new(42, RegClass::GPR(16))),
        ]
    );
    assert!(bundle.operands().iter().all(|o| !o.settable));
    assert_eq!(bundle.defs().as_slice(), &[41, 42]);
}

#[test]
fn encoder_keeps_child_relocations_and_big_endian_nonbyte_width() {
    // 纯编码部件不要求 MachineInst；同一份目标仍能在工具侧编码单条指令。
    assert_eq!(
        sequence100_bytes::encode(&sequence100_bytes::Inst::Mov {
            dst: sequence100_bytes::Reg::R0,
            src: sequence100_bytes::Reg::R1,
        })
        .unwrap()
        .len(),
        13
    );
    let machine = sequence100::TargetMachine::new();
    let packet = lower();
    let bundle = &packet.insts[0];
    // 符号编号不是按 16 字节对齐的立即数；纯编码拒绝，链接编码保留其重定位身份。
    assert!(sequence100::encode(bundle).is_err());
    let mut sink = CodeSink::new(Endianness::Big);
    sink.set_address_symbols(vec![SymbolRef::named("state")].into())
        .unwrap();
    sink.put_bytes(&[0xa5, 0x5a]);
    machine
        .encoder()
        .encode(bundle, &AllocResult::new(), &mut sink)
        .unwrap();
    let (bytes, relocs) = sink.finish().unwrap();
    assert_eq!(bytes.len(), 28);
    assert_eq!(&bytes[..2], &[0xa5, 0x5a]);
    assert_eq!(bytes[3], 0x20);
    assert_eq!(bytes[16], 0x30);
    assert_eq!(relocs.len(), 1);
    assert_eq!(relocs[0].offset, 2);
    assert_eq!(relocs[0].symbol, SymbolRef::named("state"));
    assert!(matches!(
        relocs[0].kind,
        forge_codegen::RelocKind::Tls {
            width: 13,
            kind: TlsRelocationKind::GotDescriptor,
            relative: false,
            ..
        }
    ));
}

#[test]
fn child_feature_checks_and_midsequence_failures_leave_sink_unchanged() {
    use sequence100::{Inst, Reg};
    let machine = sequence100::TargetMachine::new();
    for child in [
        Inst::Extended {
            dst: Reg::R0,
            src: Reg::R1,
        },
        Inst::Descriptor {
            dst: Reg::R0,
            offset: -2,
        },
    ] {
        let sequence = Inst::FixedSequence(Box::new(
            FixedSequence::new(
                vec![
                    Inst::Mov {
                        dst: Reg::R0,
                        src: Reg::R1,
                    },
                    child,
                ],
                None,
                vec![],
            )
            .unwrap(),
        ));
        let mut sink = CodeSink::with_target_features(Endianness::Big, TargetFeatures::default());
        sink.set_address_symbols(vec![SymbolRef::named("state")].into())
            .unwrap();
        sink.put_bytes(&[0x7f]);
        assert!(
            machine
                .encoder()
                .encode(&sequence, &AllocResult::new(), &mut sink)
                .is_err()
        );
        let (bytes, relocs) = sink.finish().unwrap();
        assert_eq!(bytes, [0x7f]);
        assert!(relocs.is_empty());
    }
}

#[test]
fn sequence_rejects_nesting_and_retains_read_effects() {
    use sequence100::{Inst, Reg};
    let read = Inst::Descriptor {
        dst: Reg::R0,
        offset: 0,
    };
    let inner = FixedSequence::new(vec![read], None, vec![]).unwrap();
    assert!(inner.has_side_effects());
    assert!(
        inner
            .effects()
            .contains(&forge_codegen::machine::inst::EffectKind::Read)
    );
    assert!(FixedSequence::new(vec![Inst::FixedSequence(Box::new(inner))], None, vec![]).is_err());
}

#[test]
fn local_branches_use_actual_big_endian_100_bit_instruction_boundaries() {
    use sequence100::{Inst, Reg};
    let sequence = Inst::FixedSequence(Box::new(
        FixedSequence::new(
            vec![
                Inst::Mov {
                    dst: Reg::R0,
                    src: Reg::R1,
                },
                Inst::Bne {
                    lhs: Reg::R0,
                    rhs: Reg::R1,
                    target: 0,
                },
                Inst::Mov {
                    dst: Reg::R1,
                    src: Reg::R0,
                },
                Inst::Bne {
                    lhs: Reg::R1,
                    rhs: Reg::R0,
                    target: 0,
                },
            ],
            None,
            vec![[1, 4], [3, 0]],
        )
        .unwrap(),
    ));
    let bytes = sequence100::encode(&sequence).unwrap();
    // 100 位指令占 13 字节，前向出口和向后重试均按实际长度计算。
    assert_eq!(bytes.len(), 52);
    for (index, expected) in [(1, 39), (3, -39)] {
        let (inst, length) = sequence100::decode(&bytes[index * 13..]).unwrap();
        assert_eq!(length, 13);
        assert!(matches!(inst, Inst::Bne { target, .. } if target == expected));
    }
    let mut sink = CodeSink::new(Endianness::Big);
    sink.put_bytes(&[0xa5]);
    sequence100::TargetMachine::new()
        .encoder()
        .encode(&sequence, &AllocResult::new(), &mut sink)
        .unwrap();
    let (encoded, relocs) = sink.finish().unwrap();
    assert_eq!(&encoded[1..], bytes);
    assert!(relocs.is_empty());
}

#[test]
fn variable_length_local_branches_use_the_next_instruction_as_origin() {
    use sequence_vlen::{Inst, Reg};
    let sequence = Inst::FixedSequence(Box::new(
        FixedSequence::new(
            vec![
                Inst::Short {
                    dst: Reg::R0,
                    imm: 0,
                },
                Inst::Jump { target: 0 },
                Inst::Wide {
                    dst: Reg::R0,
                    imm: 0x1234,
                },
                Inst::Jump { target: 0 },
            ],
            None,
            vec![[1, 4], [3, 0]],
        )
        .unwrap(),
    ));
    // 首个跳转结束在偏移 4，出口在 9；末个跳转结束在 9，重试入口在 0。
    let expected = [0x10, 0, 0x40, 5, 0x18, 0x34, 0x12, 0x40, 0xf7];
    assert_eq!(sequence_vlen::encode(&sequence).unwrap(), expected);
    let mut sink = CodeSink::new(Endianness::Little);
    sequence_vlen::TargetMachine::new()
        .encoder()
        .encode(&sequence, &AllocResult::new(), &mut sink)
        .unwrap();
    let (bytes, relocs) = sink.finish().unwrap();
    assert_eq!(bytes, expected);
    assert!(relocs.is_empty());
}

#[test]
fn short_local_branch_cannot_silently_truncate_an_out_of_range_offset() {
    use sequence_vlen::{Inst, Reg};
    let mut children = vec![Inst::Jump { target: 0 }];
    children.extend((0..50).map(|_| Inst::Wide {
        dst: Reg::R0,
        imm: 0,
    }));
    let end = children.len();
    let sequence = Inst::FixedSequence(Box::new(
        FixedSequence::new(children, None, vec![[0, end]]).unwrap(),
    ));
    assert!(sequence_vlen::encode(&sequence).is_err());
    let mut sink = CodeSink::new(Endianness::Little);
    sink.put_bytes(&[0x7f]);
    assert!(
        sequence_vlen::TargetMachine::new()
            .encoder()
            .encode(&sequence, &AllocResult::new(), &mut sink)
            .is_err()
    );
    let (bytes, relocs) = sink.finish().unwrap();
    assert_eq!(bytes, [0x7f]);
    assert!(relocs.is_empty());
}

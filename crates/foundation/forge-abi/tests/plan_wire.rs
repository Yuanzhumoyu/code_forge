//! 传输编译结果的计划本身；用实际引擎产物、开放宽度模型及手写帧交叉验证。
mod common;
use forge_abi::AbiPlan;
use forge_abi_model::plan::*;
use forge_ir::{PReg, RegClass};

fn limits() -> PlanCodecLimits {
    PlanCodecLimits {
        max_frame_bytes: 1 << 20,
        max_allocation_bytes: 4 << 20,
    }
}

fn roundtrip(plan: &AbiPlan) {
    let frame = plan.encode_wire(limits()).unwrap();
    let decoded = AbiPlan::decode_wire(&frame, limits()).unwrap();
    assert_eq!(&decoded, plan);
    assert!(decoded.same_call_contract(plan));
    assert_eq!(decoded.encode_wire(limits()).unwrap(), frame);
}

#[test]
fn engine_outputs_keep_all_fields_including_variadic_state() {
    let registry = forge_abi::builtin::registry().unwrap();
    for (conv, isa) in [
        ("win64", "x86_64"),
        ("sysv64", "x86_64"),
        ("aapcs64", "arm64"),
        ("lp64d", "riscv64"),
    ] {
        let target = common::target_for(isa).unwrap();
        for case in common::corpus().into_iter().chain(common::variadic_cases()) {
            let plan = registry.plan(&target, conv, &case.sig).unwrap();
            roundtrip(&plan);
        }
    }
}

fn empty() -> AbiPlan {
    AbiPlan {
        conv: "c".into(),
        revision: None,
        variadic: false,
        position: forge_abi::PositionRule::ByClass,
        args: vec![],
        ret: RetLoc::Void,
        ret_parts: vec![],
        stack: StackLayout {
            align: 1,
            slot_bytes: 1,
            named_slot_bytes: 1,
            named_scalar_placement: Default::default(),
            shadow_bytes: 0,
            first_arg_offset: 0,
            arg_area_bytes: 0,
            byval_area_bytes: 0,
            caller_copy_min_align: 1,
            red_zone: None,
        },
        callee_saved: CalleeSavedPlan::default(),
        hidden: HiddenSlots::default(),
        clobbers: vec![],
        callee_pop_bytes: 0,
        va_area: None,
        widen_to_bits: None,
        note: None,
    }
}

#[test]
fn explicit_variadic_policies_do_not_require_a_known_shape_name() {
    let registry = forge_abi::builtin::registry().unwrap();
    let mut plan = registry
        .plan(
            &common::riscv64(),
            "lp64d",
            &common::variadic_cases().remove(0).sig,
        )
        .unwrap();
    for passing in [
        VaArgPassing::Inline,
        VaArgPassing::Indirect,
        VaArgPassing::IndirectAbove { bytes: 37 },
        VaArgPassing::IndirectNonWord { max_bytes: 32 },
    ] {
        for align in [
            VaArgAlign::Slot,
            VaArgAlign::Natural,
            VaArgAlign::Capped { max: 2 },
        ] {
            let area = plan.va_area.as_mut().unwrap();
            area.shape = Some("custom-narrow-va".into());
            let mut rule = area.arg_rules.int;
            rule.passing = passing;
            rule.align = align;
            rule.cursor_origin = 0x12345678;
            rule.limit = 0x0123456789abcdef;
            area.arg_rules.int = rule;
            area.arg_rules.float = rule;
            area.arg_rules.aggregate = Some(VaAggregateArgRule::Linear { rule });
            roundtrip(&plan);
            plan.va_area.as_mut().unwrap().shape = None;
            roundtrip(&plan);
            for max_members in [1, 7] {
                let area = plan.va_area.as_mut().unwrap();
                area.shape = Some("external-homogeneous".into());
                area.arg_rules.aggregate = Some(VaAggregateArgRule::LinearWithInlineHomogeneous {
                    max_members,
                    vector_bytes: vec![8, 16],
                    rule,
                });
                roundtrip(&plan);
                let area = plan.va_area.as_mut().unwrap();
                area.arg_rules.aggregate = Some(VaAggregateArgRule::Homogeneous {
                    vector_bytes: vec![],
                    placement: forge_abi::plan::SlotPlacement::Start,
                    max_members,
                    indirect_above: 37,
                });
                roundtrip(&plan);
                plan.va_area.as_mut().unwrap().shape = None;
                roundtrip(&plan);
            }
        }
    }
}

#[test]
fn index_is_always_u64_and_allocation_budget_is_cumulative() {
    // 手写一个 Ignore 实参的线格式，不从编码器获取字段偏移。
    let mut frame = b"FGPLAN10".to_vec();
    frame.extend_from_slice(&[1, 0, 0, 0, b'c', 0, 0, 0]);
    frame.extend_from_slice(&[1, 0, 0, 0]); // one argument
    frame.extend_from_slice(&[1, 0, 0, 0, b'a', 1]); // name, present index
    let index_offset = frame.len();
    frame.extend_from_slice(&0x0102u64.to_le_bytes());
    frame.extend_from_slice(&[3, 0, 0, 0, 7]); // size, Ignore
    frame.extend_from_slice(&[0; 8]); // copies, parts
    // 后半段与最小记录的返回值起始相同，但内容仍独立手写。
    frame.extend_from_slice(&[4, 0, 0, 0, 0]);
    for value in [1u32, 1, 0, 0, 0, 0, 1] {
        frame.extend_from_slice(&value.to_le_bytes());
    }
    frame.extend_from_slice(&[0, 1, 0, 0, 0, 0]); // red zone, named slot and policy
    frame.extend_from_slice(&[0; 24]);
    let mut plan = empty();
    plan.args.push(ArgLoc {
        what: "a".into(),
        index: Some(0x0102),
        size: 3,
        place: Placement::Ignore,
        copies: vec![],
        parts: vec![],
    });
    assert_eq!(AbiPlan::decode_wire(&frame, limits()).unwrap(), plan);
    assert_eq!(plan.encode_wire(limits()).unwrap(), frame);
    let required = 2 + std::mem::size_of::<ArgLoc>();
    assert_eq!(
        AbiPlan::decode_wire(
            &frame,
            PlanCodecLimits {
                max_allocation_bytes: required,
                ..limits()
            }
        )
        .unwrap(),
        plan
    );
    assert_eq!(
        AbiPlan::decode_wire(
            &frame,
            PlanCodecLimits {
                max_allocation_bytes: required - 1,
                ..limits()
            }
        ),
        Err(PlanCodecError::AllocationLimit)
    );
    frame[index_offset..index_offset + 8].copy_from_slice(&u64::MAX.to_le_bytes());
    match usize::try_from(u64::MAX) {
        Ok(index) => assert_eq!(
            AbiPlan::decode_wire(&frame, limits()).unwrap().args[0].index,
            Some(index)
        ),
        Err(_) => assert_eq!(
            AbiPlan::decode_wire(&frame, limits()),
            Err(PlanCodecError::IntegerRange)
        ),
    }
}

#[test]
fn independent_frame_has_fixed_endian_tags_and_index_widths() {
    // 格式 v10 手写最小记录。数值使用非对称字节，并保留负帧坐标，
    // 避免“编码器和解码器碰巧同错”的自证；本机 usize 不决定线格式。
    let mut frame = b"FGPLAN10".to_vec();
    frame.extend_from_slice(&[1, 0, 0, 0, b'c', 0, 0, 0]);
    frame.extend_from_slice(&[0, 0, 0, 0, 4, 0, 0, 0, 0]);
    for value in [1u32, 1, 0, 0x87654321, 0, 0, 1] {
        frame.extend_from_slice(&value.to_le_bytes());
    }
    frame.extend_from_slice(&[0, 1, 0, 0, 0, 0]);
    frame.extend_from_slice(&[0; 13]); // red zone, saved regs/flags, hidden refs/values
    frame.extend_from_slice(&[0; 11]); // clobbers, pop, va, widening, note
    let mut expected = empty();
    expected.stack.first_arg_offset = 0x87654321u32 as i32;
    assert_eq!(AbiPlan::decode_wire(&frame, limits()).unwrap(), expected);
    assert_eq!(expected.encode_wire(limits()).unwrap(), frame);
}

#[test]
fn open_names_widths_and_all_placement_variants_survive() {
    for bits in [1, 7, 8, 16, 24, 32, 64, 128, 257, u16::MAX] {
        let reg = |slot, class| RegRef::new(73 + slot, slot, class, format!("外部-{slot}"));
        let a = reg(1, RegClass::GPR(bits));
        let b = reg(2, RegClass::FPR(bits));
        let c = reg(3, RegClass::VEC(bits));
        let d = reg(4, RegClass::KReg(bits));
        let mut plan = empty();
        plan.conv = "external.any-width".into();
        plan.revision = Some(forge_abi::AbiRevision::new("私有:修订1").unwrap());
        plan.note = Some("opaque diagnostic".into());
        let mut places = vec![
            Placement::RegPair {
                lo: a.clone(),
                hi: b.clone(),
            },
            Placement::RegGroup {
                regs: vec![a.clone(), c.clone(), d.clone()],
            },
            Placement::RegStack {
                regs: vec![a.clone()],
                split: 3,
                offset: -37,
                size: 19,
                align: 2,
            },
            Placement::Stack {
                offset: -17,
                size: 3,
                align: 1,
            },
            Placement::StackByVal {
                offset: 23,
                size: 257,
                align: 65536,
            },
            Placement::Indirect {
                pointer: PointerLoc::Reg(a.clone()),
                copy_offset: Some(37),
            },
            Placement::Indirect {
                pointer: PointerLoc::Stack {
                    offset: 29,
                    size: 3,
                    align: 1,
                },
                copy_offset: None,
            },
            Placement::Ignore,
        ];
        for ext in [Extension::None, Extension::ZeroExt, Extension::SignExt] {
            for purpose in [
                Purpose::Normal,
                Purpose::StructReturn,
                Purpose::Context,
                Purpose::VariadicMeta,
                Purpose::ByVal,
            ] {
                places.push(Placement::Reg {
                    reg: a.clone(),
                    ext,
                    purpose,
                });
            }
        }
        plan.args = places
            .into_iter()
            .enumerate()
            .map(|(i, place)| ArgLoc {
                what: format!("arg-{i}"),
                index: (i != 0).then_some(i),
                size: 3,
                place,
                copies: vec![ArgumentCopy {
                    part: 7,
                    reg: d.clone(),
                }],
                parts: vec![RegisterPart {
                    offset: 2,
                    size: 1,
                    carrier: Carrier::Integer { bits: 7 },
                }],
            })
            .collect();
        plan.hidden.sret = Some(forge_abi::PointerLoc::Reg(a.clone()));
        plan.hidden.sret_echo = Some(b.clone());
        plan.hidden.context = Some(d.clone());
        plan.hidden.variadic = vec![VariadicValue {
            reg: c.clone(),
            carrier: Carrier::Vector { bits: 24 },
            bytes: vec![0x12, 0x34, 0x56],
        }];
        plan.clobbers = vec![Clobber {
            reg: PReg::new(41, RegClass::VEC(bits)),
            start: 0,
            end: bits,
        }];
        plan.callee_saved = CalleeSavedPlan {
            regs: vec![a.clone(), c.clone()],
            includes_fp: true,
            includes_link: true,
        };
        plan.callee_pop_bytes = 19;
        plan.widen_to_bits = Some(bits);
        plan.stack.red_zone = Some(37);
        plan.stack.slot_bytes = 3;
        plan.stack.byval_area_bytes = 257;
        plan.ret_parts = vec![vec![RegisterPart {
            offset: 17,
            size: 2,
            carrier: Carrier::Float {
                format: forge_ir::ir::types::FloatFmt::BF16,
            },
        }]];
        for ret in [
            RetLoc::Void,
            RetLoc::Reg { reg: a.clone() },
            RetLoc::RegPair {
                lo: a.clone(),
                hi: b,
            },
            RetLoc::RegGroup {
                regs: vec![a, c, d],
            },
            RetLoc::Indirect {
                size: 257,
                align: 65536,
            },
        ] {
            plan.ret = ret;
            roundtrip(&plan);
        }
    }
}

#[test]
fn every_truncation_unknown_version_trailing_and_invalid_tags_are_rejected() {
    let bytes = empty().encode_wire(limits()).unwrap();
    for end in 0..bytes.len() {
        assert!(
            AbiPlan::decode_wire(&bytes[..end], limits()).is_err(),
            "end={end}"
        );
    }
    // 版本已经跨越十位；只改最后一位会把 FGPLAN10 本身误作旧版。
    for magic in [
        *b"FGPLAN00",
        *b"FGPLAN01",
        *b"FGPLAN02",
        *b"FGPLAN03",
        *b"FGPLAN04",
        *b"FGPLAN05",
        *b"FGPLAN06",
        *b"FGPLAN07",
        *b"FGPLAN08",
        *b"FGPLAN09",
        *b"FGPLAN11",
    ] {
        let mut bad = bytes.clone();
        bad[..8].copy_from_slice(&magic);
        assert_eq!(
            AbiPlan::decode_wire(&bad, limits()),
            Err(PlanCodecError::Version)
        );
    }
    for (offset, value, error) in [
        (12, 255, PlanCodecError::Utf8),
        (13, 2, PlanCodecError::Tag),
        (14, 2, PlanCodecError::Tag),
        (15, 2, PlanCodecError::Tag),
        (20, 255, PlanCodecError::Tag),
    ] {
        let mut bad = bytes.clone();
        bad[offset] = value;
        assert_eq!(
            AbiPlan::decode_wire(&bad, limits()),
            Err(error),
            "offset={offset}"
        );
    }
    let mut trailing = bytes;
    trailing.push(0);
    assert_eq!(
        AbiPlan::decode_wire(&trailing, limits()),
        Err(PlanCodecError::Trailing)
    );
}

#[test]
fn populated_plan_truncation_and_invalid_revision_are_rejected() {
    let registry = forge_abi::builtin::registry().unwrap();
    let plan = registry
        .plan(
            &common::x86_64(),
            "sysv64",
            &common::variadic_cases().remove(0).sig,
        )
        .unwrap();
    let frame = plan.encode_wire(limits()).unwrap();
    for end in 0..frame.len() {
        assert!(
            AbiPlan::decode_wire(&frame[..end], limits()).is_err(),
            "end={end}"
        );
    }
    let mut plan = empty();
    plan.revision = Some(forge_abi::AbiRevision::new("x").unwrap());
    let mut frame = plan.encode_wire(limits()).unwrap();
    frame[18] = b' '; // magic + conv + presence + revision length
    assert_eq!(
        AbiPlan::decode_wire(&frame, limits()),
        Err(PlanCodecError::Value)
    );
}

#[test]
fn budgets_and_short_frames_reject_large_counts_before_allocation() {
    let plan = empty();
    let bytes = plan.encode_wire(limits()).unwrap();
    let short = PlanCodecLimits {
        max_frame_bytes: bytes.len() - 1,
        ..limits()
    };
    assert_eq!(plan.encode_wire(short), Err(PlanCodecError::FrameLimit));
    assert_eq!(
        AbiPlan::decode_wire(&bytes, short),
        Err(PlanCodecError::FrameLimit)
    );
    let zero = PlanCodecLimits {
        max_allocation_bytes: 0,
        ..limits()
    };
    assert_eq!(
        AbiPlan::decode_wire(&bytes, zero),
        Err(PlanCodecError::AllocationLimit)
    );
    for offset in [8, 16, 21, 55, 64, 68] {
        let mut bad = bytes.clone();
        bad[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(
            AbiPlan::decode_wire(&bad, limits()).is_err(),
            "offset={offset}"
        );
    }
}

#[test]
fn payload_coordinates_follow_the_carrier_and_region() {
    use forge_abi::plan::SlotPlacement::*;
    let mut plan = empty();
    plan.stack = StackLayout {
        align: 16,
        slot_bytes: 4,
        named_slot_bytes: 8,
        named_scalar_placement: LeastSignificant,
        first_arg_offset: 5,
        arg_area_bytes: 56,
        shadow_bytes: 8,
        byval_area_bytes: 0,
        caller_copy_min_align: 1,
        red_zone: None,
    };
    let normal = Placement::Stack {
        offset: 13,
        size: 2,
        align: 2,
    };
    let passed = Placement::StackByVal {
        offset: 13,
        size: 2,
        align: 2,
    };
    let tail = Placement::RegStack {
        regs: vec![],
        split: 16,
        offset: 13,
        size: 2,
        align: 2,
    };
    let addr = Placement::Indirect {
        pointer: PointerLoc::Stack {
            offset: 13,
            size: 4,
            align: 4,
        },
        copy_offset: Some(20),
    };
    for (place, big, sp, bytes) in [
        (&normal, true, 14, 2),
        (&normal, false, 8, 2),
        (&passed, true, 8, 2),
        (&tail, true, 8, 2),
        (&addr, true, 12, 4),
    ] {
        let op = plan.stack_operand(place, big).unwrap();
        assert_eq!(
            (op.outgoing, op.incoming, op.bytes),
            (sp, 5 + sp as i32, bytes)
        );
    }
    // 第一个非命名槽采用单独的步长与起点。跨越边界、占用 shadow 的计划不能发射。
    let registry = forge_abi::builtin::registry().unwrap();
    let case = common::variadic_cases().into_iter().next().unwrap();
    let sample = registry
        .plan(&common::riscv64(), "lp64d", &case.sig)
        .unwrap();
    plan.va_area = sample.va_area;
    plan.va_area.as_mut().unwrap().start.stack_bytes = 24;
    assert!(
        plan.stack_operand(
            &Placement::Stack {
                offset: 33,
                size: 2,
                align: 2
            },
            true
        )
        .is_none()
    ); // 没有原始实参的伪造落点
    for (offset, size) in [(5, 2), (21, 9), (29, 33)] {
        assert!(
            plan.stack_operand(
                &Placement::Stack {
                    offset,
                    size,
                    align: 1
                },
                true
            )
            .is_none()
        );
    }
}

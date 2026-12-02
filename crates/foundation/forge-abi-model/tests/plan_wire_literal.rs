//! Literal external frames pin the transport contract independently of round trips.
use forge_abi_model::plan::{PlanCodecError, PlanCodecLimits};
use forge_abi_model::{
    AbiPlan, ArgLoc, CalleeSavedPlan, Extension, HiddenSlots, Placement, PointerLoc, PositionRule,
    Purpose, RegRef, RetLoc, StackLayout,
};
use forge_ir::RegClass;

const LIMITS: PlanCodecLimits = PlanCodecLimits {
    max_frame_bytes: 1024,
    max_allocation_bytes: 16 * 1024,
};

// Integers use fixed little-endian widths, including the u64 source index.
// The 3-byte address, 8-byte pointer alignment, 3-byte stack slot and 32-bit
// register view deliberately differ; the directory index differs from the slot.
const STACK_FRAME: &str = concat!(
    "4647504c414e3130",                        // FGPLAN10
    "0100000071 00 00 01 01000000",            // q, no revision, nonvariadic, by-position, one arg
    "0100000070 01 0500000000000000 03000000", // p, source index 5, size 3
    "04 f8ffffff 03000000 08000000",           // Stack: offset -8, size 3, align 8
    "00000000 00000000 04 00000000",           // no copies/parts, void return, no return parts
    "10000000 03000000 02000000 f0ffffff 20000000 00000000 40000000 00 06000000 01", // stack layout
    "00000000 01 00",                          // no saved register views, save FP, no link register
    "01 01 f8ffffff 03000000 08000000",        // hidden address: present, Stack
    "01 07000000 04030201 00 2000 0100000045", // echo: index 7, slot 0x01020304, GPR32, E
    "00 00000000 00000000 00000000 00 00 00",  // context, metadata, clobbers, pop, va, widen, note
);

const REGISTER_FRAME: &str = concat!(
    "4647504c414e3130",
    "0100000071 00 00 01 01000000",
    "0100000070 01 0500000000000000 03000000",
    "00 09000000 0d000000 00 2000 0100000049 00 01", // Reg: index 9, slot 13, GPR32, I; no ext, sret
    "00000000 00000000 04 00000000",
    "10000000 03000000 02000000 f0ffffff 20000000 00000000 40000000 00 06000000 01",
    "00000000 01 00",
    "01 00 09000000 0d000000 00 2000 0100000049", // hidden address: present, Reg
    "01 07000000 04030201 00 2000 0100000045",
    "00 00000000 00000000 00000000 00 00 00",
);

fn literal(text: &str) -> Vec<u8> {
    let digits: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    assert_eq!(digits.len() % 2, 0);
    (0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&digits[i..i + 2], 16).unwrap())
        .collect()
}

fn plan(location: PointerLoc) -> AbiPlan {
    let place = match &location {
        PointerLoc::Stack {
            offset,
            size,
            align,
        } => Placement::Stack {
            offset: *offset,
            size: *size,
            align: *align,
        },
        PointerLoc::Reg(reg) => Placement::Reg {
            reg: reg.clone(),
            ext: Extension::None,
            purpose: Purpose::StructReturn,
        },
    };
    AbiPlan {
        conv: "q".into(),
        revision: None,
        variadic: false,
        position: PositionRule::ByPosition,
        args: vec![ArgLoc {
            what: "p".into(),
            index: Some(5),
            size: 3,
            place,
            copies: vec![],
            parts: vec![],
        }],
        ret: RetLoc::Void,
        ret_parts: vec![],
        stack: StackLayout {
            align: 16,
            slot_bytes: 3,
            named_slot_bytes: 6,
            named_scalar_placement: forge_abi_model::plan::SlotPlacement::LeastSignificant,
            shadow_bytes: 2,
            first_arg_offset: -16,
            arg_area_bytes: 32,
            byval_area_bytes: 0,
            caller_copy_min_align: 64,
            red_zone: None,
        },
        callee_saved: CalleeSavedPlan {
            regs: vec![],
            includes_fp: true,
            includes_link: false,
        },
        hidden: HiddenSlots {
            sret: Some(location),
            sret_echo: Some(RegRef::new(7, 0x01020304, RegClass::GPR(32), "E")),
            context: None,
            variadic: vec![],
        },
        clobbers: vec![],
        callee_pop_bytes: 0,
        va_area: None,
        widen_to_bits: None,
        note: None,
    }
}

#[test]
fn literal_stack_address_retains_layout_and_independent_echo() {
    let frame = literal(STACK_FRAME);
    let expected = plan(PointerLoc::Stack {
        offset: -8,
        size: 3,
        align: 8,
    });
    assert_eq!(frame.len(), 151);
    assert_eq!(AbiPlan::decode_wire(&frame, LIMITS).unwrap(), expected);
    assert_eq!(expected.encode_wire(LIMITS).unwrap(), frame);
}

#[test]
fn literal_register_address_retains_both_register_coordinates() {
    let frame = literal(REGISTER_FRAME);
    let expected = plan(PointerLoc::Reg(RegRef::new(9, 13, RegClass::GPR(32), "I")));
    assert_eq!(frame.len(), 161);
    assert_eq!(AbiPlan::decode_wire(&frame, LIMITS).unwrap(), expected);
    assert_eq!(expected.encode_wire(LIMITS).unwrap(), frame);
}

#[test]
fn literal_hidden_address_rejects_old_version_unknown_tag_and_partial_frames() {
    let frame = literal(STACK_FRAME);
    let mut old = frame.clone();
    old[..8].copy_from_slice(b"FGPLAN09");
    assert_eq!(
        AbiPlan::decode_wire(&old, LIMITS),
        Err(PlanCodecError::Version)
    );
    // Offset 105 is the literal frame's hidden PointerLoc tag, after its Some flag.
    let mut unknown = frame.clone();
    assert_eq!(unknown[105], 1);
    unknown[105] = 2;
    assert_eq!(
        AbiPlan::decode_wire(&unknown, LIMITS),
        Err(PlanCodecError::Tag)
    );
    for bytes in [literal(STACK_FRAME), literal(REGISTER_FRAME)] {
        for end in 0..bytes.len() {
            assert!(
                AbiPlan::decode_wire(&bytes[..end], LIMITS).is_err(),
                "prefix {end}"
            );
        }
    }
}

#[test]
fn literal_homogeneous_rules_pin_widths_placement_and_indirection() {
    use forge_abi_model::plan::{VaAggregateArgRule, VaArgAlign, VaArgPassing, VaArgRule};
    // 固定外部字节，不从待测序列化器生成期望值。q 的原始地址帧已覆盖所有前缀字段；
    // 最后三个 None 分别是 va_area、widen、note。现在接上真实的变参记录。
    let mut frame = literal(STACK_FRAME);
    assert_eq!(&frame[148..], &[0, 0, 0]);
    frame.truncate(148);
    frame[14] = 1; // variadic，位于名称及 revision 之后。
    frame.extend(literal(concat!(
        "01 00 04000000 04000000 01", // 有 va_area，无形状名，32 位地址，stack-only
        "00000000 00000000 20000000", // 起始槽及命名参数区末尾
        "01000000 0100000063 00000000 04000000 00 00", // 一个字段 c，无保存区
    )));
    let tail = literal(concat!(
        "0000000000000000 00 00 0000000000000000 00", // cursor、base、overflow、limit
        "04000000 04000000 00000000 00 01 00",        // 两条步长、游标原点和方向
    ));
    for _ in 0..2 {
        frame.extend([0, 1]); // 整数、浮点均 inline、natural
        frame.extend(&tail);
    }
    frame.push(1); // Some(aggregate)
    let tag_at = frame.len();
    frame.extend(literal(
        "03 04030201 02000000 08000000 10000000 02 10000000 01",
    )); // 新标签、u32 成员上限、间接阈值 16、natural
    frame.extend(&tail);
    // 一个有符号帧偏移、宽度和步长不同的栈载体，末尾才是 widen/note。
    frame.extend(literal("01000000 fcffffff 03000000 06000000 01 00 00"));
    let decoded = AbiPlan::decode_wire(&frame, LIMITS).unwrap();
    assert!(decoded.variadic);
    let slot = decoded.va_area.as_ref().unwrap().stack_slot(-4).unwrap();
    assert_eq!(
        (slot.bytes, slot.unit, slot.placement),
        (3, 6, forge_abi_model::plan::SlotPlacement::LeastSignificant)
    );
    let va = decoded.va_area.as_ref().unwrap();
    assert_eq!(
        (va.size, va.fields[0].size, va.start.stack_bytes),
        (4, 4, 32)
    );
    let scalar = VaArgRule {
        slot_placement: forge_abi_model::plan::SlotPlacement::LeastSignificant,
        overflow_placement: Default::default(),
        passing: VaArgPassing::Inline,
        align: VaArgAlign::Natural,
        cursor: 0,
        base: None,
        overflow: None,
        limit: 0,
        signed_limit: false,
        step: 4,
        overflow_step: 4,
        cursor_origin: 0,
        cursor_counts_down: false,
    };
    assert_eq!(va.arg_rules.int, scalar);
    assert_eq!(va.arg_rules.float, scalar);
    assert_eq!(
        va.arg_rules.aggregate,
        Some(VaAggregateArgRule::LinearWithInlineHomogeneous {
            max_members: 0x0102_0304,
            vector_bytes: vec![8, 16],
            rule: VaArgRule {
                passing: VaArgPassing::IndirectAbove { bytes: 16 },
                ..scalar
            }
        })
    );
    assert_eq!(decoded.encode_wire(LIMITS).unwrap(), frame);
    for end in tag_at..frame.len() {
        assert!(AbiPlan::decode_wire(&frame[..end], LIMITS).is_err());
    }
    // 独立的线性聚合字节参照：标签 0 为 linear，传递标签 3 后跟小端上限，不是间接阈值。
    let mut word = frame[..tag_at].to_vec();
    word.extend(literal("00 03 20000000 01"));
    word.extend(&tail);
    // 先故意省略栈载体表长度：即使是空表也不能靠帧结尾猜默认值。
    let mut missing_count = word.clone();
    missing_count.extend([0, 0]);
    assert_eq!(
        AbiPlan::decode_wire(&missing_count, LIMITS),
        Err(PlanCodecError::Truncated)
    );
    word.extend(literal("00000000 00 00")); // 空载体表、无 widen、无 note。
    let word_plan = AbiPlan::decode_wire(&word, LIMITS).unwrap();
    assert_eq!(
        word_plan.va_area.as_ref().unwrap().arg_rules.aggregate,
        Some(VaAggregateArgRule::Linear {
            rule: VaArgRule {
                passing: VaArgPassing::IndirectNonWord { max_bytes: 32 },
                ..scalar
            }
        })
    );
    assert_eq!(word_plan.encode_wire(LIMITS).unwrap(), word);
    let mut saved = frame[..tag_at].to_vec();
    saved.extend(literal(
        "02 03000000 01000000 08000000 01 18000000 00000000 00 00",
    ));
    let plan = AbiPlan::decode_wire(&saved, LIMITS).unwrap();
    assert_eq!(
        plan.va_area.as_ref().unwrap().arg_rules.aggregate,
        Some(VaAggregateArgRule::Homogeneous {
            max_members: 3,
            vector_bytes: vec![8],
            placement: forge_abi_model::plan::SlotPlacement::LeastSignificant,
            indirect_above: 24,
        })
    );
    assert_eq!(plan.encode_wire(LIMITS).unwrap(), saved);
    saved[tag_at + 13] = 2;
    assert_eq!(
        AbiPlan::decode_wire(&saved, LIMITS),
        Err(PlanCodecError::Tag)
    );
    frame[tag_at] = 4;
    assert_eq!(
        AbiPlan::decode_wire(&frame, LIMITS),
        Err(PlanCodecError::Tag)
    );
}

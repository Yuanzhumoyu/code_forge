//! 分槽只消费规则与整数池容量；指针可比计算寄存器窄，也可更宽。
use super::*;

#[test]
fn consecutive_groups_are_atomic_and_keep_rule_defined_pool_state() {
    use forge_abi::rules::{ClassAction, PoolExhaustion, SlotAlignment, SlotsSpec};
    for pointer_bytes in [1, 2, 4, 8, 16] {
        for register_bytes in [1u8, 2, 4, 8, 16] {
            let width = u32::from(register_bytes);
            let target = Target {
                pointer: TyView::new(pointer_bytes, 1, forge_abi::TyKind::Ptr),
                register_bytes,
            };
            for policy in [
                PoolExhaustion::Preserve,
                PoolExhaustion::Exhaust,
                PoolExhaustion::Split { stack_align: width },
            ] {
                for aggregate in [false, true] {
                    let (mut rules, binding) = rules(width);
                    rules.classify.clear();
                    rules.fallback = ClassAction::Direct {
                        pool: "int".into(),
                        slots: SlotsSpec::Named("register".into()),
                        mapping: Default::default(),
                        on_exhaustion: policy,
                        start_align: SlotAlignment::None,
                    };
                    rules.classify.push(forge_abi::ClassRule {
                        when: Default::default(),
                        inreg: true,
                        requires_registers: false,
                        do_: rules.fallback.clone(),
                    });
                    let group = if aggregate {
                        TyView::aggregate(width * 2, width * 2, vec![])
                    } else {
                        TyView::int(width * 2, width * 2)
                    };
                    let sig = Signature::new(
                        vec![
                            ("before".into(), TyView::int(width, width)),
                            ("group".into(), group),
                            ("after".into(), TyView::int(width, width)),
                        ],
                        None,
                    )
                    .with_attrs(vec![
                        DeclAttrs::default(),
                        DeclAttrs {
                            consecutive: true,
                            inreg: true,
                            ..Default::default()
                        },
                    ]);
                    let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
                    assert!(matches!(plan.args[1].place,
                        Placement::Stack { size, align, .. } | Placement::StackByVal { size, align, .. }
                        if size == 2 * width && align == 2 * width));
                    assert!(plan.args[1].parts.is_empty());
                    assert_eq!(
                        plan.args[1].place.stack_offset().unwrap() - plan.stack.first_arg_offset,
                        (4 * width) as i32
                    );
                    if policy == PoolExhaustion::Exhaust {
                        assert!(matches!(plan.args[2].place, Placement::Stack { .. }));
                    } else {
                        assert_eq!(plan.args[2].place.as_reg().unwrap().index, 1);
                    }
                    // 有两个可用槽时整组仍走寄存器；声明不能强制无条件落栈。
                    let sig = Signature::new(vec![("group".into(), sig.params[1].1.clone())], None)
                        .with_attrs(vec![sig.attrs[1]]);
                    let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
                    assert!(matches!(plan.args[0].place, Placement::RegPair { .. }));
                    assert_eq!(plan.args[0].parts.len(), 2);
                }
            }
        }
    }
}

#[test]
fn consecutive_does_not_bypass_aligned_register_group_start() {
    use forge_abi::rules::{ClassAction, PoolExhaustion, SlotAlignment, SlotsSpec};
    let target = Target {
        pointer: TyView::ptr(4),
        register_bytes: 4,
    };
    let (mut rules, binding) = rules(4);
    rules.classify.clear();
    rules.fallback = ClassAction::Direct {
        pool: "int".into(),
        slots: SlotsSpec::Named("register".into()),
        mapping: Default::default(),
        on_exhaustion: PoolExhaustion::Split { stack_align: 4 },
        start_align: SlotAlignment::Natural { max_slots: 2 },
    };
    let sig = Signature::new(
        vec![
            ("before".into(), TyView::int(4, 4)),
            ("aligned".into(), TyView::int(4, 8)),
            ("after".into(), TyView::int(4, 4)),
        ],
        None,
    )
    .with_attrs(vec![
        DeclAttrs::default(),
        DeclAttrs {
            consecutive: true,
            ..Default::default()
        },
    ]);
    let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
    assert!(matches!(
        plan.args[1].place,
        Placement::Stack { align: 8, .. }
    ));
    assert_eq!(plan.args[2].place.as_reg().unwrap().index, 1);
}

#[test]
fn integer_prefix_and_stack_tail_use_independent_coordinates() {
    for pointer_bytes in [1, 2, 4, 8, 16] {
        for register_bytes in [1u8, 2, 4, 8, 16] {
            let width = u32::from(register_bytes);
            let target = Target {
                pointer: TyView::new(pointer_bytes, 1, forge_abi::TyKind::Ptr),
                register_bytes,
            };
            let (mut rules, binding) = rules(width);
            rules.classify.clear();
            rules.classify.push(forge_abi::rules::ClassRule {
                inreg: false,
                requires_registers: false,
                when: forge_abi::rules::TyPred {
                    kind: Some("int".into()),
                    ..Default::default()
                },
                do_: forge_abi::rules::ClassAction::Direct {
                    pool: "int".into(),
                    slots: forge_abi::rules::SlotsSpec::Named("register".into()),
                    on_exhaustion: forge_abi::rules::PoolExhaustion::Split { stack_align: width },
                    start_align: Default::default(),
                    mapping: Default::default(),
                },
            });
            rules.stack_align = width.max(16);
            // 仅剩一个寄存器；双槽整数必须将前缀放 r1，尾部进入 shadow 之后。
            let sig = Signature::new(
                vec![
                    ("prefix".into(), TyView::int(width, width)),
                    ("split".into(), TyView::int(width * 2, width * 2)),
                    ("after".into(), TyView::int(width, width)),
                ],
                None,
            );
            let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
            let Placement::RegStack {
                regs,
                split,
                offset,
                size,
                align,
            } = &plan.args[1].place
            else {
                panic!("expected register/stack split: {:?}", plan.args[1]);
            };
            assert_eq!(regs.iter().map(|r| r.index).collect::<Vec<_>>(), [1]);
            assert_eq!((*split, *size, *align), (width, width, width));
            assert_eq!(*offset - plan.stack.first_arg_offset, (3 * width) as i32);
            assert_eq!(
                plan.args[1].parts,
                [forge_abi::RegisterPart {
                    offset: 0,
                    size: width,
                    carrier: forge_abi::Carrier::Integer { bits: width * 8 },
                }]
            );
            let Placement::Stack {
                offset: next, size, ..
            } = plan.args[2].place
            else {
                panic!("pool must stay exhausted")
            };
            assert_eq!(next, *offset + width as i32);
            assert_eq!(size, width);
        }
    }
}

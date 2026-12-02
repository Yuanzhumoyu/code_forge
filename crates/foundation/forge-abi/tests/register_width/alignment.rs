use super::*;
use forge_abi::rules::{ClassAction, PoolExhaustion, SlotAlignment};

fn aligned_rules(slot: u32, exhaustion: PoolExhaustion) -> AbiRules {
    let mut rules = AbiRules::from_toml(RULES).unwrap();
    rules.stack.slot_bytes = slot;
    let ClassAction::Direct {
        start_align,
        on_exhaustion,
        ..
    } = &mut rules.classify[0].do_
    else {
        unreachable!()
    };
    *start_align = SlotAlignment::Natural { max_slots: 2 };
    *on_exhaustion = exhaustion;
    // 序列化是对外规则契约：None/自然对齐和耗尽策略不得互相覆盖。
    AbiRules::from_toml(&toml::to_string(&rules).unwrap()).unwrap()
}

#[test]
fn alignment_uses_pool_position_and_register_width() {
    // 故意让物理寄存器号与池位置奇偶相反，对齐不得基于编号或名称。
    let binding =
        AbiBinding::from_toml(&BINDING.replace("int = [0, 1, 2, 3]", "int = [1, 2, 3, 0]"))
            .unwrap();
    for bytes in [1, 2, 4, 8] {
        for pointer_bytes in [1, 2, 4, 8] {
            for slot in [1, 2, 4, 8] {
                for position in [
                    forge_abi::PositionRule::ByClass,
                    forge_abi::PositionRule::ByPosition,
                ] {
                    let mut rules = aligned_rules(slot, PoolExhaustion::Exhaust);
                    rules.position = position;
                    let target = Target {
                        widths: [bytes; 4],
                        float: false,
                        pointer_bytes,
                    };
                    let object =
                        TyView::aggregate(2 * u32::from(bytes), 2 * u32::from(bytes), vec![]);
                    let sig = Signature::new(
                        vec![
                            ("head".into(), TyView::int(1, 1)),
                            ("object".into(), object),
                            ("tail".into(), TyView::int(1, 1)),
                        ],
                        None,
                    );
                    let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
                    assert_eq!(
                        plan.args[1]
                            .place
                            .reg_refs()
                            .map(|r| r.index)
                            .collect::<Vec<_>>(),
                        [3, 0]
                    );
                    assert!(matches!(
                        plan.args[2].place,
                        Placement::Stack { offset: 0, .. }
                    ));
                }
            }
        }
    }
}

#[test]
fn failed_aligned_group_obeys_exhaustion_policy() {
    let binding = AbiBinding::from_toml(BINDING).unwrap();
    for bytes in [1, 2, 4, 8] {
        for exhaustion in [PoolExhaustion::Preserve, PoolExhaustion::Exhaust] {
            let rules = aligned_rules(1, exhaustion);
            let target = Target {
                widths: [bytes; 4],
                float: false,
                pointer_bytes: 4,
            };
            let mut params = vec![("head".into(), TyView::int(1, 1)); 3];
            params.push((
                "object".into(),
                TyView::aggregate(2 * u32::from(bytes), 2 * u32::from(bytes), vec![]),
            ));
            params.push(("tail".into(), TyView::int(1, 1)));
            let plan = forge_abi::plan_fn(
                &target,
                &rules,
                &binding,
                &Signature::new(params, None),
                None,
            )
            .unwrap();
            assert!(matches!(plan.args[3].place, Placement::StackByVal { .. }));
            if exhaustion == PoolExhaustion::Preserve {
                assert_eq!(plan.args[4].place.as_reg().unwrap().index, 3);
            } else {
                assert!(matches!(plan.args[4].place, Placement::Stack { .. }));
            }
        }
    }
}

#[test]
fn object_overalignment_does_not_change_register_natural_alignment() {
    let binding = AbiBinding::from_toml(BINDING).unwrap();
    let rules = aligned_rules(1, PoolExhaustion::Exhaust);
    let target = Target {
        widths: [4; 4],
        float: false,
        pointer_bytes: 8,
    };
    let object = TyView::aggregate(8, 8, vec![forge_abi::TyField::new(0, TyView::int(4, 4))]);
    assert_eq!(object.natural_align, 4);
    let mut sig = Signature::new(
        vec![
            ("head".into(), TyView::int(4, 4)),
            ("object".into(), object),
        ],
        None,
    );
    sig.attrs = vec![
        Default::default(),
        forge_abi::DeclAttrs {
            align: Some(32),
            ..Default::default()
        },
    ];
    let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
    assert_eq!(
        plan.args[1]
            .place
            .reg_refs()
            .map(|r| r.index)
            .collect::<Vec<_>>(),
        [1, 2]
    );
}

#[test]
fn hidden_register_cannot_break_aligned_group() {
    let binding =
        AbiBinding::from_toml(&BINDING.replace("limited = [3]", "limited = [2]")).unwrap();
    let mut rules = aligned_rules(1, PoolExhaustion::Preserve);
    rules.hidden.context_pool = Some("limited".into());
    let target = Target {
        widths: [4; 4],
        float: false,
        pointer_bytes: 4,
    };
    let sig = Signature::new(
        vec![
            ("head".into(), TyView::int(4, 4)),
            ("object".into(), TyView::aggregate(8, 8, vec![])),
            ("tail".into(), TyView::int(4, 4)),
        ],
        None,
    );
    let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
    assert!(matches!(plan.args[1].place, Placement::StackByVal { .. }));
    assert_eq!(plan.args[2].place.as_reg().unwrap().index, 1);
}

#[test]
fn invalid_start_alignment_is_rejected_in_all_rule_lists() {
    for side in ["classify", "ret_classify", "variadic_classify"] {
        for max in [0, 3] {
            let text = format!(
                r#"name = "invalid"
{side} = [{{ when = {{ kind = "int" }}, do = {{ direct = {{ pool = "int", start_align = {{ natural = {{ max_slots = {max} }} }} }} }} }}]
"#
            );
            let error = AbiRules::from_toml(&text).unwrap().validate().unwrap_err();
            assert!(error.to_string().contains("start_align"));
        }
    }
    for max in [0, 3] {
        let text = format!(
            r#"name = "invalid"
fallback = {{ direct = {{ pool = "int", start_align = {{ natural = {{ max_slots = {max} }} }} }} }}
"#
        );
        assert!(
            AbiRules::from_toml(&text)
                .unwrap()
                .validate()
                .unwrap_err()
                .to_string()
                .contains("start_align")
        );
    }
}

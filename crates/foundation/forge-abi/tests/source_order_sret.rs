// Prepared model tests; not part of the frozen workspace and not yet executed.
use forge_abi::{
    AbiBinding, AbiRules, AbiTarget, DeclAttrs, PointerLoc, Signature, TyKind, TyView, plan_fn,
};
use forge_ir::{PReg, RegClass, RegRegion, RegStorage, RegTopology};

struct Target {
    pointer: TyView,
}

impl AbiTarget for Target {
    fn isa_name(&self) -> &str {
        "unlisted_pointer_model"
    }
    fn pointer_layout(&self) -> TyView {
        self.pointer.clone()
    }
    fn reg_count(&self) -> u32 {
        10
    }
    fn reg_class(&self, index: u32) -> RegClass {
        if index < 5 {
            RegClass::GPR(32)
        } else {
            RegClass::FPR(64)
        }
    }
    fn reg_slot(&self, index: u32) -> u32 {
        11 + 7 * index
    }
    fn reg_name(&self, index: u32) -> Option<String> {
        (index < 10).then(|| format!("lane{index}"))
    }
    fn reg_index(&self, name: &str) -> Option<u32> {
        name.strip_prefix("lane")?
            .parse()
            .ok()
            .filter(|&index| index < 10)
    }
    fn pinned(&self, _: u32) -> bool {
        false
    }
    fn allocatable(&self) -> Vec<u32> {
        (0..10).collect()
    }
    fn register_topology(&self) -> RegTopology {
        RegTopology::new((0..10).map(|index| {
            let reg = PReg::new(self.reg_slot(index), self.reg_class(index));
            let span = RegRegion::new(101 + 13 * index, 0, u32::from(reg.class.bits()));
            (reg, RegStorage::new(span, span))
        }))
        .unwrap()
    }
}

fn rules(position: &str, input: &str) -> AbiRules {
    AbiRules::from_toml(&format!(
        r#"
name = 'source_pointer'
position = '{position}'
int_pool = 'word'
float_pool = 'real'
stack_align = 8
stack = {{ slot_bytes = 3, first_offset_slots = 2 }}
classify = [
    {{ when = {{ kind = 'float' }}, do = {{ direct = {{ pool = 'real' }} }} }},
    {{ when = {{ kind = 'scalar' }}, do = {{ direct = {{ pool = 'word' }} }} }},
]
hidden = {{ sret = [{{ input = {input}, echo = {{ pool = 'echo' }} }}] }}
"#
    ))
    .unwrap()
}

fn binding() -> AbiBinding {
    AbiBinding::from_toml(
        r#"
isa = 'unlisted_pointer_model'
conv = 'source_pointer'
[pools]
word = ['lane0', 'lane1', 'lane2', 'lane3']
real = ['lane5', 'lane6', 'lane7', 'lane8']
echo = ['lane4']
"#,
    )
    .unwrap()
}

fn signature(target: &Target, position: usize, prefix: TyView) -> Signature {
    let mut params = vec![("prefix".into(), prefix); position];
    params.push(("buffer".into(), target.pointer_layout()));
    params.push(("tail".into(), TyView::int(1, 1)));
    let mut attrs = vec![DeclAttrs::default(); params.len()];
    // This is result-object alignment, not pointer-carrier alignment.
    attrs[position] = DeclAttrs {
        sret: true,
        align: Some(64),
        ..Default::default()
    };
    Signature::new(params, None).with_attrs(attrs)
}

#[test]
fn source_pointer_follows_the_selected_cursor_and_retains_independent_echo() {
    let target = Target {
        pointer: TyView::new(3, 8, TyKind::Ptr),
    };
    for (position, prefix, expected) in [
        ("by_class", TyView::int(1, 1), 1),
        ("by_class", TyView::float(forge_ir::FloatFmt::F64, 8, 8), 0),
        ("by_position", TyView::int(1, 1), 1),
        (
            "by_position",
            TyView::float(forge_ir::FloatFmt::F64, 8, 8),
            1,
        ),
    ] {
        let sig = signature(&target, 1, prefix);
        let plan = plan_fn(
            &target,
            &rules(position, "{ kind = 'source_parameter', pool = 'word' }"),
            &binding(),
            &sig,
            None,
        )
        .unwrap();
        assert_eq!(
            plan.hidden
                .sret
                .as_ref()
                .and_then(PointerLoc::as_reg)
                .unwrap()
                .index,
            expected
        );
        assert_eq!(plan.hidden.sret_echo.as_ref().unwrap().index, 4);
        assert_eq!(plan.args[1].place.as_reg().unwrap().index, expected);
        assert_eq!(plan.args[2].place.as_reg().unwrap().index, expected + 1);
    }
}

#[test]
fn exhausted_source_pointer_uses_actual_size_alignment_and_stack_extent() {
    let target = Target {
        pointer: TyView::new(3, 8, TyKind::Ptr),
    };
    let sig = signature(&target, 5, TyView::int(1, 1));
    let plan = plan_fn(
        &target,
        &rules("by_class", "{ kind = 'source_parameter', pool = 'word' }"),
        &binding(),
        &sig,
        None,
    )
    .unwrap();
    // Fifth scalar occupies call-SP bytes 0..1, padded to the three-byte slot.
    // lcm(pointer alignment 8, slot 3) places the pointer at call-SP 24.
    let expected = PointerLoc::Stack {
        offset: 30,
        size: 3,
        align: 8,
    };
    assert_eq!(plan.hidden.sret, Some(expected.clone()));
    assert_eq!(plan.args[5].place, expected.as_placement());
    assert_eq!(plan.args[6].place.stack_offset(), Some(33));
    assert_eq!(plan.stack.arg_area_bytes, 30);
    assert_eq!(plan.hidden.sret_echo.as_ref().unwrap().index, 4);
}

#[test]
fn source_pointer_can_follow_more_than_two_parameters_without_a_position_list() {
    let target = Target {
        pointer: TyView::new(3, 8, TyKind::Ptr),
    };
    for position in 0..12 {
        let sig = signature(&target, position, TyView::int(1, 1));
        let plan = plan_fn(
            &target,
            &rules("by_class", "{ kind = 'source_parameter', pool = 'word' }"),
            &binding(),
            &sig,
            None,
        )
        .unwrap();
        assert_eq!(plan.args[position].index, Some(position));
        assert_eq!(
            plan.hidden
                .sret
                .as_ref()
                .unwrap()
                .as_placement()
                .as_reg()
                .map(|reg| reg.index),
            (position < 4).then_some(position as u32)
        );
    }
}

#[test]
fn fixed_pointer_reservation_is_distinct_from_source_order() {
    let target = Target {
        pointer: TyView::new(3, 8, TyKind::Ptr),
    };
    let sig = signature(&target, 2, TyView::int(1, 1));
    let plan = plan_fn(
        &target,
        &rules("by_class", "{ kind = 'fixed', pool = 'word' }"),
        &binding(),
        &sig,
        None,
    )
    .unwrap();
    assert_eq!(
        plan.hidden
            .sret
            .as_ref()
            .and_then(PointerLoc::as_reg)
            .unwrap()
            .index,
        0
    );
    assert_eq!(plan.args[0].place.as_reg().unwrap().index, 1);
    assert_eq!(plan.args[1].place.as_reg().unwrap().index, 2);
    assert_eq!(plan.args[3].place.as_reg().unwrap().index, 3);
}

#[test]
fn rejection_fallback_reports_exhaustion_without_a_partial_pointer() {
    let target = Target {
        pointer: TyView::new(3, 8, TyKind::Ptr),
    };
    let sig = signature(&target, 4, TyView::int(1, 1));
    let rule = rules(
        "by_class",
        "{ kind = 'source_parameter', pool = 'word', fallback = { kind = 'reject' } }",
    );
    assert!(matches!(
        plan_fn(&target, &rule, &binding(), &sig, None),
        Err(forge_abi::AbiError::PoolExhausted { .. })
    ));
}

#[test]
fn fixed_fallback_has_its_own_location_and_rejects_a_preceding_alias() {
    let target = Target {
        pointer: TyView::new(3, 8, TyKind::Ptr),
    };
    let sig = signature(&target, 4, TyView::int(1, 1));
    let independent = rules(
        "by_class",
        "{ kind = 'source_parameter', pool = 'word', fallback = { kind = 'fixed', pool = 'echo' } }",
    );
    let plan = plan_fn(&target, &independent, &binding(), &sig, None).unwrap();
    assert_eq!(
        plan.hidden
            .sret
            .as_ref()
            .and_then(PointerLoc::as_reg)
            .unwrap()
            .index,
        4
    );
    assert_eq!(plan.hidden.sret_echo.as_ref().unwrap().index, 4);
    let conflict = rules(
        "by_class",
        "{ kind = 'source_parameter', pool = 'word', fallback = { kind = 'fixed', pool = 'word' } }",
    );
    let error = plan_fn(&target, &conflict, &binding(), &sig, None).unwrap_err();
    assert!(error.to_string().contains("冲突"));
}

#[test]
fn source_pointer_spills_when_the_selected_view_cannot_hold_the_whole_address() {
    let target = Target {
        pointer: TyView::new(5, 8, TyKind::Ptr),
    };
    let sig = signature(&target, 0, TyView::int(1, 1));
    let rule = rules("by_class", "{ kind = 'source_parameter', pool = 'word' }");
    let mut rule = rule;
    // Return echo is independent and must also have sufficient address capacity.
    rule.hidden.sret[0].echo = None;
    let plan = plan_fn(&target, &rule, &binding(), &sig, None).unwrap();
    assert_eq!(
        plan.hidden.sret,
        Some(PointerLoc::Stack {
            offset: 6,
            size: 5,
            align: 8
        })
    );
    assert_eq!(plan.args[1].place.as_reg().unwrap().index, 0);
    assert_eq!(plan.stack.arg_area_bytes, 6);
}

#[test]
fn implicit_source_pointer_is_a_prefix_even_when_ordinary_registers_remain() {
    let target = Target {
        pointer: TyView::new(3, 8, TyKind::Ptr),
    };
    let mut rule = rules("by_class", "{ kind = 'source_parameter', pool = 'word' }");
    rule.ret_classify = AbiRules::from_toml(
        r#"
name = 'return_fragment'
ret_classify = [{ when = { kind = 'aggregate' }, do = { indirect = { via = 'hidden_sret' } } }]
"#,
    )
    .unwrap()
    .ret_classify;
    let sig = Signature::new(
        vec![("prefix".into(), TyView::int(1, 1))],
        Some(TyView::aggregate(17, 1, vec![])),
    );
    let plan = plan_fn(&target, &rule, &binding(), &sig, None).unwrap();
    assert_eq!(
        plan.hidden
            .sret
            .as_ref()
            .and_then(PointerLoc::as_reg)
            .unwrap()
            .index,
        0
    );
    assert_eq!(plan.args[0].place.as_reg().unwrap().index, 1);
}

#[derive(Clone, Copy)]
enum PointerChange {
    DropInput,
    MoveInputOnly,
    OverlapBoth,
    DropEcho,
    NarrowEcho,
    SavedEcho,
}
struct AdjustPointer(PointerChange);
impl forge_abi::AbiHooks for AdjustPointer {
    fn adjust_plan(&self, plan: &mut forge_abi::AbiPlan) {
        match self.0 {
            PointerChange::DropInput => plan.hidden.sret = None,
            PointerChange::MoveInputOnly => {
                if let Some(PointerLoc::Stack { offset, .. }) = &mut plan.hidden.sret {
                    *offset += 24;
                }
            }
            PointerChange::OverlapBoth => {
                let location = PointerLoc::Stack {
                    offset: 6,
                    size: 3,
                    align: 8,
                };
                plan.hidden.sret = Some(location.clone());
                plan.args[5].place = location.as_placement();
            }
            PointerChange::DropEcho => plan.hidden.sret_echo = None,
            PointerChange::NarrowEcho => {
                plan.hidden.sret_echo.as_mut().unwrap().class = RegClass::GPR(8);
            }
            PointerChange::SavedEcho => {
                plan.callee_saved
                    .regs
                    .push(plan.hidden.sret_echo.clone().unwrap());
            }
        }
    }
}

#[test]
fn hook_adjustments_cannot_lose_mismatch_overlap_or_corrupt_stack_pointer_obligations() {
    let target = Target {
        pointer: TyView::new(3, 8, TyKind::Ptr),
    };
    for change in [
        PointerChange::DropInput,
        PointerChange::MoveInputOnly,
        PointerChange::OverlapBoth,
        PointerChange::DropEcho,
        PointerChange::NarrowEcho,
        PointerChange::SavedEcho,
    ] {
        let mut registry = forge_abi::AbiRegistry::new();
        registry
            .insert_rules(rules(
                "by_class",
                "{ kind = 'source_parameter', pool = 'word' }",
            ))
            .unwrap();
        registry.insert_binding(binding()).unwrap();
        registry.insert_hooks("source_pointer", std::sync::Arc::new(AdjustPointer(change)));
        assert!(
            registry
                .plan(
                    &target,
                    "source_pointer",
                    &signature(&target, 5, TyView::int(1, 1))
                )
                .is_err()
        );
    }
}

#[test]
fn selected_register_and_stack_pointer_plans_preserve_the_complete_wire_contract() {
    let target = Target {
        pointer: TyView::new(3, 8, TyKind::Ptr),
    };
    let limits = forge_abi::plan::PlanCodecLimits {
        max_frame_bytes: 65536,
        max_allocation_bytes: 65536,
    };
    for position in [0, 1, 5, 11] {
        let plan = plan_fn(
            &target,
            &rules("by_class", "{ kind = 'source_parameter', pool = 'word' }"),
            &binding(),
            &signature(&target, position, TyView::int(1, 1)),
            None,
        )
        .unwrap();
        let bytes = plan.encode_wire(limits).unwrap();
        assert_eq!(&bytes[..8], b"FGPLAN10");
        let decoded = forge_abi::AbiPlan::decode_wire(&bytes, limits).unwrap();
        assert_eq!(decoded, plan);
        assert!(decoded.same_call_contract(&plan));
        let mut moved = decoded.clone();
        if let Some(PointerLoc::Stack { offset, .. }) = &mut moved.hidden.sret {
            *offset += 24;
        } else if let Some(PointerLoc::Reg(reg)) = &mut moved.hidden.sret {
            reg.slot += 7;
        }
        assert!(!moved.same_call_contract(&plan));
        let mut old_version = bytes.clone();
        old_version[..8].copy_from_slice(b"FGPLAN03");
        assert!(matches!(
            forge_abi::AbiPlan::decode_wire(&old_version, limits),
            Err(forge_abi::plan::PlanCodecError::Version)
        ));
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(forge_abi::AbiPlan::decode_wire(&trailing, limits).is_err());
        assert!(forge_abi::AbiPlan::decode_wire(&bytes[..bytes.len() - 1], limits).is_err());
    }
}

#[test]
fn ambiguous_legacy_and_partial_pointer_policies_are_rejected() {
    for input in [
        "{ pool = 'word' }",
        "{ kind = 'source_parameter', pool = 'word', on_exhaustion = { split = { stack_align = 8 } } }",
        "{ kind = 'source_parameter', pool = 'word', fallback = { kind = 'stack', align = 0 } }",
        "{ kind = 'source_parameter', pool = 'word', fallback = { kind = 'fixed', pool = '' } }",
    ] {
        let source = format!("name = 'invalid'\nhidden = {{ sret = [{{ input = {input} }}] }}");
        assert!(
            forge_abi::AbiRegistry::new()
                .insert_rules_toml(&source)
                .is_err()
        );
    }
}

#[test]
fn source_pointer_exhaustion_reports_the_actual_source_parameter() {
    let target = Target {
        pointer: TyView::new(3, 8, TyKind::Ptr),
    };
    let rule = rules(
        "by_class",
        "{ kind = 'source_parameter', pool = 'word', fallback = { kind = 'reject' } }",
    );
    for position in 4..12 {
        let error = plan_fn(
            &target,
            &rule,
            &binding(),
            &signature(&target, position, TyView::int(1, 1)),
            None,
        )
        .unwrap_err();
        assert!(
            matches!(error, forge_abi::AbiError::PoolExhausted { arg, ref pool, .. }
            if arg == position && pool == "word")
        );
    }
}

#[test]
fn source_pointer_alignment_advances_the_actual_pool_cursor() {
    let target = Target {
        pointer: TyView::new(3, 8, TyKind::Ptr),
    };
    let rule = rules(
        "by_class",
        "{ kind = 'source_parameter', pool = 'word', start_align = { slots = 2 } }",
    );
    let plan = plan_fn(
        &target,
        &rule,
        &binding(),
        &signature(&target, 1, TyView::int(1, 1)),
        None,
    )
    .unwrap();
    assert_eq!(plan.args[0].place.as_reg().unwrap().index, 0);
    assert_eq!(
        plan.hidden.sret.as_ref().unwrap().as_reg().unwrap().index,
        2
    );
    assert_eq!(plan.args[2].place.as_reg().unwrap().index, 3);
}

#[test]
fn insufficient_pointer_capacity_obeys_the_declared_pool_exhaustion_state() {
    let target = Target {
        pointer: TyView::new(5, 8, TyKind::Ptr),
    };
    for exhaustion in ["preserve", "exhaust"] {
        let mut rule = rules(
            "by_class",
            &format!(
                "{{ kind = 'source_parameter', pool = 'word', on_exhaustion = '{exhaustion}' }}"
            ),
        );
        rule.hidden.sret[0].echo = None;
        let plan = plan_fn(
            &target,
            &rule,
            &binding(),
            &signature(&target, 0, TyView::int(1, 1)),
            None,
        )
        .unwrap();
        assert_eq!(
            plan.hidden.sret,
            Some(PointerLoc::Stack {
                offset: 6,
                size: 5,
                align: 8
            })
        );
        if exhaustion == "preserve" {
            assert_eq!(plan.args[1].place.as_reg().unwrap().index, 0);
        } else {
            assert_eq!(plan.args[1].place.stack_offset(), Some(12));
        }
    }
}

#[test]
fn fixed_fallback_uses_its_declared_slot_and_actual_view_capacity() {
    let target = Target {
        pointer: TyView::new(3, 8, TyKind::Ptr),
    };
    let rule = rules(
        "by_class",
        "{ kind = 'source_parameter', pool = 'word', fallback = { kind = 'fixed', pool = 'real', slot = 3 } }",
    );
    let plan = plan_fn(
        &target,
        &rule,
        &binding(),
        &signature(&target, 4, TyView::int(1, 1)),
        None,
    )
    .unwrap();
    assert_eq!(
        plan.hidden.sret.as_ref().unwrap().as_reg().unwrap().index,
        8
    );
    assert_eq!(plan.hidden.sret_echo.as_ref().unwrap().index, 4);
}

#[test]
fn declared_stack_pointer_uses_source_position_without_consuming_a_register() {
    let target = Target {
        pointer: TyView::new(3, 8, TyKind::Ptr),
    };
    for mode in ["by_class", "by_position"] {
        for position in 0..12 {
            let plan = plan_fn(
                &target,
                &rules(mode, "{ kind = 'stack' }"),
                &binding(),
                &signature(&target, position, TyView::int(1, 1)),
                None,
            )
            .unwrap();
            let location = plan.hidden.sret.as_ref().unwrap();
            assert_eq!(plan.args[position].index, Some(position));
            assert_eq!(plan.args[position].place, location.as_placement());
            if let PointerLoc::Stack {
                offset,
                size,
                align,
            } = location
            {
                assert_eq!((*size, *align), (3, 8));
                assert_eq!((offset - plan.stack.first_arg_offset) % 8, 0);
            } else {
                panic!("declared stack input unexpectedly consumed a register");
            }
            assert_eq!(
                plan.args[position + 1].place.as_reg().map(|reg| reg.index),
                (position < 4).then_some(position as u32)
            );
            assert_eq!(plan.hidden.sret_echo.as_ref().unwrap().index, 4);
        }
    }
}

#[test]
fn implicit_declared_stack_pointer_is_a_prefix_and_preserves_ordinary_pools() {
    let target = Target {
        pointer: TyView::new(3, 8, TyKind::Ptr),
    };
    let mut rule = rules("by_position", "{ kind = 'stack' }");
    rule.ret_classify = AbiRules::from_toml(
        "name = 'return_fragment'\nret_classify = [{ when = { kind = 'aggregate' }, do = { indirect = { via = 'hidden_sret' } } }]"
    ).unwrap().ret_classify;
    let sig = Signature::new(
        vec![("ordinary".into(), TyView::int(1, 1))],
        Some(TyView::aggregate(17, 1, vec![])),
    );
    let plan = plan_fn(&target, &rule, &binding(), &sig, None).unwrap();
    assert_eq!(
        plan.hidden.sret,
        Some(PointerLoc::Stack {
            offset: 6,
            size: 3,
            align: 8
        })
    );
    assert_eq!(plan.args[0].place.as_reg().unwrap().index, 0);
    assert_eq!(plan.stack.arg_area_bytes, 3);
    assert_eq!(plan.hidden.sret_echo.as_ref().unwrap().index, 4);
    let limits = forge_abi::plan::PlanCodecLimits {
        max_frame_bytes: 65536,
        max_allocation_bytes: 65536,
    };
    let bytes = plan.encode_wire(limits).unwrap();
    assert_eq!(
        forge_abi::AbiPlan::decode_wire(&bytes, limits).unwrap(),
        plan
    );
}

struct StackOnlyTarget;
impl AbiTarget for StackOnlyTarget {
    fn isa_name(&self) -> &str {
        "registerless_pointer_model"
    }
    fn pointer_layout(&self) -> TyView {
        TyView::new(3, 8, TyKind::Ptr)
    }
    fn reg_count(&self) -> u32 {
        0
    }
    fn reg_class(&self, _: u32) -> RegClass {
        panic!("stack input must not query a register")
    }
    fn reg_slot(&self, _: u32) -> u32 {
        panic!("stack input must not query a register")
    }
    fn reg_name(&self, _: u32) -> Option<String> {
        None
    }
    fn reg_index(&self, _: &str) -> Option<u32> {
        None
    }
    fn pinned(&self, _: u32) -> bool {
        true
    }
    fn allocatable(&self) -> Vec<u32> {
        Vec::new()
    }
    fn register_topology(&self) -> RegTopology {
        RegTopology::new(std::iter::empty::<(PReg, RegStorage)>()).unwrap()
    }
}

#[test]
fn declared_stack_pointer_needs_no_register_directory_or_dummy_pool() {
    let target = StackOnlyTarget;
    let mut rule = rules("by_class", "{ kind = 'stack' }");
    rule.hidden.sret[0].echo = None;
    let mut binding = binding();
    binding.isa = target.isa_name().into();
    binding.pools.clear();
    let sig =
        Signature::new(vec![("buffer".into(), target.pointer_layout())], None).with_attrs(vec![
            DeclAttrs {
                sret: true,
                ..Default::default()
            },
        ]);
    let plan = plan_fn(&target, &rule, &binding, &sig, None).unwrap();
    assert_eq!(
        plan.hidden.sret,
        Some(PointerLoc::Stack {
            offset: 6,
            size: 3,
            align: 8
        })
    );
    assert_eq!(plan.hidden.sret_echo, None);
    assert_eq!(plan.stack.arg_area_bytes, 3);
}

#[test]
fn declared_stack_alignment_preserves_pointer_layout_and_rejects_invalid_policies() {
    let target = Target {
        pointer: TyView::new(3, 8, TyKind::Ptr),
    };
    for (requested, expected_offset, expected_align) in [(1, 30, 8), (32, 102, 32)] {
        let rule = rules(
            "by_class",
            &format!("{{ kind = 'stack', align = {requested} }}"),
        );
        let plan = plan_fn(
            &target,
            &rule,
            &binding(),
            &signature(&target, 5, TyView::int(1, 1)),
            None,
        )
        .unwrap();
        assert_eq!(
            plan.hidden.sret,
            Some(PointerLoc::Stack {
                offset: expected_offset,
                size: 3,
                align: expected_align
            })
        );
    }
    for input in [
        "{ kind = 'stack', align = 0 }",
        "{ kind = 'stack', align = 3 }",
        "{ kind = 'stack', pool = 'word' }",
    ] {
        let source = format!("name = 'invalid'\nhidden = {{ sret = [{{ input = {input} }}] }}");
        assert!(
            forge_abi::AbiRegistry::new()
                .insert_rules_toml(&source)
                .is_err()
        );
    }
}

//! 间接地址复用目标指针分类，不从整数池名或对象类别推断物理落点。
use super::registers::{Target, registry};
use forge_abi::*;
use forge_ir::RegClass;
use std::sync::{Arc, Mutex};

fn setup(bytes: u32) -> (Target, AbiRegistry) {
    let target = Target {
        bytes,
        classes: [RegClass::GPR(64), RegClass::KReg(64), RegClass::VEC(64)],
        pinned: None,
    };
    let mut registry = registry();
    let mut rules = registry.rules("pointer_files").unwrap().clone();
    // 整数池仍有效，但副本地址必须从明确的 ptr 规则选择 output 池。
    let ClassAction::Direct { pool, .. } = &mut rules.classify[1].do_ else {
        unreachable!()
    };
    *pool = "output".into();
    registry.insert_rules(rules).unwrap();
    (target, registry)
}

fn signature(byval: bool) -> Signature {
    let mut sig = Signature::new(
        vec![("object".into(), TyView::aggregate(17, 1, vec![]))],
        None,
    );
    sig.attrs = vec![DeclAttrs {
        byval,
        align: Some(32),
        ..Default::default()
    }];
    sig
}

#[test]
fn indirect_address_uses_pointer_pool_and_independent_stack_alignment() {
    for bytes in [1, 2, 3, 4, 8] {
        for byval in [false, true] {
            let (target, mut registry) = setup(bytes);
            // 非变参的这条约定完全不需要整数池，不能用“恰好也有 int”掩盖回退。
            let mut binding = registry
                .binding("pointer_files", "pointer_files")
                .unwrap()
                .clone();
            binding.pools.remove("int");
            registry.insert_binding(binding).unwrap();
            let sig = signature(byval);
            let plan = registry.plan(&target, "pointer_files", &sig).unwrap();
            assert_eq!(plan.args[0].place.indirect_ptr().unwrap().index, 1);
            assert_eq!(plan.stack.byval_area_bytes, 17);
            let mut rules = registry.rules("pointer_files").unwrap().clone();
            rules.classify[1].do_ = ClassAction::Stack { align: Some(16) };
            registry.insert_rules(rules).unwrap();
            let plan = registry.plan(&target, "pointer_files", &sig).unwrap();
            assert_eq!(
                plan.args[0].place,
                Placement::Indirect {
                    pointer: PointerLoc::Stack {
                        offset: 0,
                        size: bytes,
                        align: 16
                    },
                    copy_offset: Some(0),
                }
            );
            assert_eq!(plan.stack.arg_area_bytes, bytes);
        }
    }
}

fn variadic(registry: &mut AbiRegistry, stack_only: bool, bytes: u32) {
    let mut rules = registry.rules("pointer_files").unwrap().clone();
    rules.variadic_classify = rules.classify.clone();
    let ClassAction::Direct { pool, .. } = &mut rules.variadic_classify[1].do_ else {
        unreachable!()
    };
    *pool = "unnamed".into();
    rules.variadic_stack_only = stack_only;
    let mut shape = forge_abi::rules::preset_va_shape("win64_stack")
        .unwrap()
        .clone();
    shape.align = bytes.next_power_of_two();
    shape.size = shape.align;
    shape.fields[0].size = bytes;
    rules.hidden.va_list = Some(forge_abi::rules::VaListDecl::Shape(Box::new(shape)));
    registry.insert_rules(rules).unwrap();
    let mut binding = registry
        .binding("pointer_files", "pointer_files")
        .unwrap()
        .clone();
    binding
        .pools
        .insert("unnamed".into(), vec![RegSelector::Index(2)]);
    registry.insert_binding(binding).unwrap();
}

#[test]
fn unnamed_indirect_addresses_obey_pointer_rules_without_losing_the_copy() {
    for bytes in [1, 2, 3, 4, 8] {
        for byval in [false, true] {
            for stack_only in [false, true] {
                let (target, mut registry) = setup(bytes);
                variadic(&mut registry, stack_only, bytes);
                let mut sig = signature(byval);
                sig.params.push(sig.params[0].clone());
                sig.attrs.push(sig.attrs[0]);
                sig = sig.variadic(1);
                let plan = registry.plan(&target, "pointer_files", &sig).unwrap();
                assert_eq!(plan.args[0].place.indirect_ptr().unwrap().index, 1);
                let Placement::Indirect {
                    pointer,
                    copy_offset,
                } = &plan.args[1].place
                else {
                    panic!("不能将间接对象改成按值栈对象")
                };
                assert_eq!(*copy_offset, Some(32));
                assert_eq!(plan.stack.byval_area_bytes, 49);
                if stack_only {
                    assert_eq!(
                        *pointer,
                        PointerLoc::Stack {
                            offset: 0,
                            size: bytes,
                            align: bytes.next_power_of_two()
                        }
                    );
                } else {
                    assert_eq!(pointer.as_reg().unwrap().index, 2);
                }
            }
        }
    }
}

struct PointerHook(Mutex<Vec<TyKind>>);
impl AbiHooks for PointerHook {
    fn classify(
        &self,
        _: &AbiRules,
        ty: &TyView,
        _: ClassDir,
        _: &DeclAttrs,
    ) -> Option<ClassAction> {
        self.0.lock().unwrap().push(ty.kind.clone());
        matches!(ty.kind, TyKind::Ptr).then(|| ClassAction::Direct {
            pool: "output".into(),
            slots: SlotsSpec::Fixed(1),
            on_exhaustion: forge_abi::rules::PoolExhaustion::Preserve,
            start_align: SlotAlignment::default(),
            mapping: Default::default(),
        })
    }
}

#[test]
fn byval_classifies_the_object_then_its_indirect_address() {
    let (target, mut registry) = setup(2);
    let hook = Arc::new(PointerHook(Mutex::new(vec![])));
    registry.insert_hooks("pointer_files", hook.clone());
    let plan = registry
        .plan(&target, "pointer_files", &signature(true))
        .unwrap();
    assert_eq!(plan.args[0].place.indirect_ptr().unwrap().index, 1);
    assert_eq!(
        *hook.0.lock().unwrap(),
        [TyView::aggregate(17, 1, vec![]).kind, TyKind::Ptr]
    );
}

#[test]
fn recursive_or_missing_pointer_delivery_is_rejected() {
    let (target, mut registry) = setup(2);
    for action in [
        ClassAction::Ignore,
        ClassAction::Indirect {
            via: IndirectVia::CallerStackCopy,
        },
    ] {
        let mut rules = registry.rules("pointer_files").unwrap().clone();
        rules.classify[1].do_ = action;
        registry.insert_rules(rules).unwrap();
        let error = registry
            .plan(&target, "pointer_files", &signature(false))
            .unwrap_err();
        assert!(error.to_string().contains("间接对象地址必须"), "{error}");
    }
}

struct WrongDirection(IndirectVia);
impl AbiHooks for WrongDirection {
    fn classify(
        &self,
        _: &AbiRules,
        _: &TyView,
        _: ClassDir,
        _: &DeclAttrs,
    ) -> Option<ClassAction> {
        Some(ClassAction::Indirect { via: self.0 })
    }
}

#[test]
fn indirect_actions_reject_reversed_directions_in_rules_and_hooks() {
    for via in [IndirectVia::HiddenSret, IndirectVia::CallerStackCopy] {
        for hook in [false, true] {
            let (target, mut registry) = setup(2);
            let sig = if via == IndirectVia::HiddenSret {
                signature(false)
            } else {
                Signature::new(vec![], Some(TyView::aggregate(17, 1, vec![])))
            };
            if hook {
                registry.insert_hooks("pointer_files", Arc::new(WrongDirection(via)));
            } else {
                let mut rules = registry.rules("pointer_files").unwrap().clone();
                let list = if via == IndirectVia::HiddenSret {
                    &mut rules.classify
                } else {
                    &mut rules.ret_classify
                };
                list[0].do_ = ClassAction::Indirect { via };
                registry.insert_rules(rules).unwrap();
            }
            let error = registry.plan(&target, "pointer_files", &sig).unwrap_err();
            assert!(error.to_string().contains("不适用于"), "{error}");
        }
    }
}

#[test]
fn insufficient_pointer_capacity_obeys_declared_pool_exhaustion() {
    for position in [PositionRule::ByClass, PositionRule::ByPosition] {
        for exhaust in [false, true] {
            let (mut target, mut registry) = setup(2);
            target.classes[1] = RegClass::GPR(8);
            let mut rules = registry.rules("pointer_files").unwrap().clone();
            rules.position = position;
            let ClassAction::Direct { on_exhaustion, .. } = &mut rules.classify[1].do_ else {
                unreachable!()
            };
            *on_exhaustion = if exhaust {
                forge_abi::rules::PoolExhaustion::Exhaust
            } else {
                forge_abi::rules::PoolExhaustion::Preserve
            };
            let mut scalar = rules.classify[1].clone();
            scalar.when.kind = Some("int".into());
            rules.classify.push(scalar);
            registry.insert_rules(rules).unwrap();
            let mut sig = signature(false);
            sig.params.push(("tail".into(), TyView::int(1, 1)));
            let plan = registry.plan(&target, "pointer_files", &sig).unwrap();
            assert!(matches!(
                plan.args[0].place,
                Placement::Indirect {
                    pointer: PointerLoc::Stack { size: 2, .. },
                    ..
                }
            ));
            assert_eq!(plan.args[1].place.as_reg().is_none(), exhaust);
            if !exhaust {
                assert_eq!(plan.args[1].place.as_reg().unwrap().index, 1);
            }
        }
    }
}

#[test]
fn indirect_address_alignment_uses_pointer_layout_and_pool_positions() {
    let (mut target, mut registry) = setup(4);
    target.classes = [RegClass::GPR(32); 3];
    let mut binding = registry
        .binding("pointer_files", "pointer_files")
        .unwrap()
        .clone();
    binding.pools.insert(
        "output".into(),
        vec![
            RegSelector::Index(0),
            RegSelector::Index(1),
            RegSelector::Index(2),
        ],
    );
    registry.insert_binding(binding).unwrap();
    let mut rules = registry.rules("pointer_files").unwrap().clone();
    let mut scalar = rules.classify[1].clone();
    scalar.when.kind = Some("int".into());
    rules.classify.push(scalar);
    let ClassAction::Direct { start_align, .. } = &mut rules.classify[1].do_ else {
        unreachable!()
    };
    *start_align = SlotAlignment::Natural { max_slots: 2 };
    registry.insert_rules(rules).unwrap();
    let mut sig = signature(false);
    sig.params.insert(0, ("prefix".into(), TyView::int(1, 1)));
    sig.attrs.insert(0, DeclAttrs::default());
    let plan = registry.plan(&target, "pointer_files", &sig).unwrap();
    // 对象副本对齐 32 不会强迫其 4 字节地址跳过一个池位置。
    assert_eq!(plan.args[1].place.indirect_ptr().unwrap().index, 1);
}

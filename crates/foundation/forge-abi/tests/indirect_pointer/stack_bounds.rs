//! 边界取自目标与公开计划表示；大对象仅规划，不分配相应主机内存。
use super::*;
use forge_abi::{AbiError, ClassAction, RetLoc};

fn stack_rules(slot: u32) -> (AbiRules, AbiBinding) {
    let (mut rules, binding) = rules(slot);
    rules.classify.clear();
    rules.fallback = ClassAction::Stack { align: None };
    (rules, binding)
}

fn signature(objects: Vec<TyView>) -> Signature {
    Signature::new(
        objects
            .into_iter()
            .enumerate()
            .map(|(i, ty)| (format!("arg{i}"), ty))
            .collect(),
        None,
    )
}

// 使用目标宽度的显式游标形状，不能把 64 位预置 ABI 当成 32 位 ABI。
fn va_shape(pointer_bytes: u32) -> forge_abi::rules::VaListShape {
    let mut shape = forge_abi::rules::preset_va_shape("win64_stack")
        .unwrap()
        .clone();
    shape.size = pointer_bytes;
    shape.align = pointer_bytes;
    shape.fields[0].size = pointer_bytes;
    shape.aggregate_arg = None;
    shape
}

#[test]
fn large_objects_and_alignments_remain_exact_on_32_and_64_bit_targets() {
    for pointer_bytes in [4, 8] {
        let target = Target {
            pointer: TyView::ptr(pointer_bytes),
            register_bytes: 4,
        };
        let (rules, binding) = stack_rules(4);
        let sig = signature(vec![
            TyView::int(4, 4),
            TyView::aggregate(65537, 65536, vec![]),
            TyView::int(4, 4),
        ]);
        let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
        assert_eq!(
            plan.args[1].place,
            Placement::StackByVal {
                offset: 65536 + 8,
                size: 65537,
                align: 65536
            }
        );
        assert_eq!(plan.args[2].place.stack_offset(), Some(131084));
        assert_eq!(plan.stack.arg_area_bytes, 131080);
        // 同一对象按引用时，副本与指针分别保留完整大小和落点。
        let (mut rules, binding) = super::rules(4);
        let sig = signature(vec![TyView::aggregate(65537, 65536, vec![]); 2]);
        let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
        assert_eq!(plan.stack.byval_area_bytes, 196612);
        assert!(matches!(
            plan.args[1].place,
            Placement::Indirect {
                copy_offset: Some(131072),
                ..
            }
        ));
        rules.hidden.sret = vec![forge_abi::SretRule {
            inreg: false,
            when: Default::default(),
            input: forge_abi::SretInput::Fixed(forge_abi::PoolSlot {
                pool: "int".into(),
                slot: 0,
            }),
            echo: None,
        }];
        rules.ret_classify.clear();
        rules.fallback = ClassAction::Indirect {
            via: forge_abi::IndirectVia::HiddenSret,
        };
        rules.classify.clear();
        let sig = Signature::new(vec![], Some(TyView::aggregate(65537, 65536, vec![])));
        // 上面的窄池允许整指针落栈；隐藏结果槽是固定寄存器，必须真实容纳目标地址。
        if pointer_bytes > u32::from(target.register_bytes) {
            assert!(forge_abi::plan_fn(&target, &rules, &binding, &sig, None).is_err());
        }
        let target = Target {
            pointer: target.pointer,
            register_bytes: pointer_bytes as u8,
        };
        let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
        assert_eq!(
            plan.ret,
            RetLoc::Indirect {
                size: 65537,
                align: 65536
            }
        );
        let sig = sig.with_ret_attrs(DeclAttrs {
            align: Some(131072),
            ..Default::default()
        });
        let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
        assert!(matches!(plan.ret, RetLoc::Indirect { align: 131072, .. }));
    }
}

#[test]
fn alignment_is_applied_before_allocation_for_scalars_objects_and_variadics() {
    for variadic in [false, true] {
        for aggregate in [false, true] {
            let target = Target {
                pointer: TyView::ptr(4),
                register_bytes: 4,
            };
            let (mut rules, binding) = stack_rules(4);
            rules.variadic_stack_only = true;
            rules.hidden.va_list = Some(forge_abi::rules::VaListDecl::Shape(Box::new(va_shape(4))));
            let ty = if aggregate {
                TyView::aggregate(3, 1, vec![])
            } else {
                TyView::int(3, 1)
            };
            let mut sig = signature(vec![TyView::int(4, 4), ty, TyView::int(4, 4)]);
            sig.attrs = vec![
                DeclAttrs::default(),
                DeclAttrs {
                    align: Some(64),
                    ..Default::default()
                },
            ];
            if variadic {
                sig = sig.variadic(1);
                // 线性 va 游标的起点在**首个未命名实参之前**冻结（caller 与 callee
                // 必须得到同一初值），调用方不能在游标不会跳过的位置插入 64 字节
                // 填充。与 `aapcs_alignment::mixed_stack_units_follow_linear_va_cursors_
                // without_natural_padding` 的契约一致：声明对齐无法由载体保证时，
                // plan 必须报错，而不是静默降级。
                let err = forge_abi::plan_fn(&target, &rules, &binding, &sig, None)
                    .expect_err("变参栈载体无法保证声明对齐时必须拒绝");
                assert!(err.to_string().contains("声明对齐"), "{err}");
                continue;
            }
            let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
            assert_eq!(plan.args[1].place.stack_offset(), Some(72));
            assert_eq!(plan.args[2].place.stack_offset(), Some(76));
            assert_eq!(plan.stack.arg_area_bytes, 72);
        }
    }
    // 槽单位不必是二的幂；起点必须同时整除槽单位和对象对齐。
    let target = Target {
        pointer: TyView::ptr(4),
        register_bytes: 4,
    };
    let (rules, binding) = stack_rules(3);
    let sig = signature(vec![TyView::int(1, 4), TyView::int(1, 4)]);
    let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
    assert_eq!(plan.args[0].place.stack_offset(), Some(18));
    assert_eq!(plan.args[1].place.stack_offset(), Some(30));
}

#[test]
fn narrow_address_and_frame_overflow_are_errors_without_panics() {
    for pointer_bytes in [1, 2, 4, 8] {
        let bound = if pointer_bytes < 4 {
            (1u32 << (pointer_bytes * 8)) - 1
        } else {
            i32::MAX as u32
        };
        let target = Target {
            pointer: TyView::ptr(pointer_bytes),
            register_bytes: 4,
        };
        let (mut rules, binding) = stack_rules(1);
        rules.shadow_bytes = 0;
        rules.stack.first_offset_slots = 0;
        rules.stack_align = 1;
        for objects in [
            vec![TyView::aggregate(bound, 1, vec![]), TyView::int(1, 1)],
            vec![TyView::aggregate(bound - 1, 1, vec![]), TyView::int(1, 16)],
            vec![TyView::aggregate(u32::MAX, 1, vec![])],
        ] {
            let sig = signature(objects);
            let result = forge_abi::plan_fn(&target, &rules, &binding, &sig, None);
            assert!(
                matches!(result, Err(AbiError::StackLayout { .. })),
                "{pointer_bytes}: {result:?}"
            );
        }
        let sig = signature(vec![TyView::aggregate(bound, 1, vec![])]);
        assert_eq!(
            forge_abi::plan_fn(&target, &rules, &binding, &sig, None)
                .unwrap()
                .stack
                .arg_area_bytes,
            bound
        );
        rules.stack.first_offset_slots = u32::MAX;
        rules.stack.slot_bytes = 8;
        assert!(matches!(
            forge_abi::plan_fn(&target, &rules, &binding, &signature(vec![]), None),
            Err(AbiError::StackLayout { .. })
        ));
    }
}

#[test]
fn caller_offset_cannot_wrap_at_public_api_boundary() {
    let target = Target {
        pointer: TyView::ptr(4),
        register_bytes: 4,
    };
    let (rules, binding) = stack_rules(4);
    let plan = forge_abi::plan_fn(&target, &rules, &binding, &signature(vec![]), None).unwrap();
    assert_eq!(plan.caller_offset(0), Some(12));
    assert_eq!(plan.caller_offset(u32::MAX), None);
    assert_eq!(plan.caller_offset(i32::MAX as u32 / 4), None);
}

#[test]
fn byval_alignment_and_combined_regions_use_target_bounds() {
    for pointer_bytes in [1, 2, 4, 8] {
        let target = Target {
            pointer: TyView::ptr(pointer_bytes),
            register_bytes: 4,
        };
        let (mut rules, binding) = super::rules(1);
        let mut sig = signature(vec![TyView::aggregate(3, 1, vec![]); 2]);
        sig.attrs = vec![
            DeclAttrs {
                byval: true,
                ..Default::default()
            },
            DeclAttrs {
                byval: true,
                align: Some(64),
                ..Default::default()
            },
        ];
        let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
        assert_eq!(plan.stack.byval_area_bytes, 67);
        assert!(matches!(
            plan.args[1].place,
            Placement::Indirect {
                copy_offset: Some(64),
                ..
            }
        ));
        sig.attrs[0].align = Some(0);
        assert!(matches!(
            forge_abi::plan_fn(&target, &rules, &binding, &sig, None),
            Err(AbiError::StackLayout { .. })
        ));
        // 两块区域各自可表示但总量不可表示时，也不能发布计划。
        let bound = if pointer_bytes < 4 {
            (1u32 << (pointer_bytes * 8)) - 1
        } else {
            i32::MAX as u32
        };
        rules.shadow_bytes = 1;
        sig = signature(vec![TyView::aggregate(bound, 1, vec![])]).with_attrs(vec![DeclAttrs {
            byval: true,
            ..Default::default()
        }]);
        assert!(matches!(
            forge_abi::plan_fn(&target, &rules, &binding, &sig, None),
            Err(AbiError::StackLayout { .. })
        ));
    }
}

#[test]
fn variadic_ranges_cannot_overflow_overlap_or_exceed_target() {
    use forge_abi::rules::{VaListDecl, VaSaveDecl};
    for pointer_bytes in [1, 2, 4, 8] {
        let target = Target {
            pointer: TyView::ptr(pointer_bytes),
            register_bytes: 4,
        };
        let (mut rules, binding) = stack_rules(1);
        let sig = signature(vec![]).variadic(0);
        let bound = if pointer_bytes < 4 {
            (1u32 << (pointer_bytes * 8)) - 1
        } else {
            i32::MAX as u32
        };
        for corruption in 0..5 {
            let mut shape = va_shape(pointer_bytes);
            match corruption {
                0 => {
                    shape.save = Some(VaSaveDecl {
                        int_slot: bound,
                        ..Default::default()
                    })
                }
                1 => {
                    shape.save = Some(VaSaveDecl {
                        int_slot: u32::MAX,
                        ..Default::default()
                    })
                }
                2 => shape.fields[0].offset = u32::MAX,
                3 => shape.fields.push(shape.fields[0].clone()),
                _ => shape.int_arg.step = Some(bound + 1),
            }
            rules.hidden.va_list = Some(VaListDecl::Shape(Box::new(shape)));
            let result = forge_abi::plan_fn(&target, &rules, &binding, &sig, None);
            assert!(
                matches!(result, Err(AbiError::StackLayout { .. })),
                "{pointer_bytes}/{corruption}: {result:?}"
            );
        }
        let mut shape = va_shape(pointer_bytes);
        shape.save = Some(VaSaveDecl::default());
        rules.hidden.va_list = Some(VaListDecl::Shape(Box::new(shape)));
        let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
        let save = plan.va_area.unwrap().save.unwrap();
        assert_eq!(save.size, 0);
        assert!(save.slots.is_empty(), "零宽保存槽应完全省略");
    }
}

#[test]
fn hook_cannot_publish_overlapping_misaligned_or_truncated_stack_ranges() {
    struct Corrupt(u8);
    impl forge_abi::AbiHooks for Corrupt {
        fn adjust_plan(&self, plan: &mut forge_abi::AbiPlan) {
            match self.0 {
                0 => plan.args[1].place = plan.args[0].place.clone(),
                1 => {
                    if let Placement::Stack { offset, .. } = &mut plan.args[1].place {
                        *offset += 1;
                    }
                }
                2 => {
                    if let Placement::Stack { size, .. } = &mut plan.args[1].place {
                        *size = 1;
                    }
                }
                3 => plan.stack.arg_area_bytes = u32::MAX,
                4 => plan.va_area.as_mut().unwrap().fields[0].offset = u32::MAX,
                5 => plan.va_area.as_mut().unwrap().arg_rules.int.cursor = usize::MAX,
                _ => {
                    plan.args[1].size = 1;
                    if let Placement::Stack { size, .. } = &mut plan.args[1].place {
                        *size = 1;
                    }
                }
            }
        }
    }
    let target = Target {
        pointer: TyView::ptr(4),
        register_bytes: 4,
    };
    for corruption in 0..7 {
        let (mut rules, binding) = stack_rules(4);
        rules.hidden.va_list = Some(forge_abi::rules::VaListDecl::Shape(Box::new(va_shape(4))));
        let mut registry = forge_abi::AbiRegistry::new();
        registry.insert_rules(rules).unwrap();
        registry.insert_binding(binding).unwrap();
        registry.insert_hooks("pointer_probe", std::sync::Arc::new(Corrupt(corruption)));
        let result = registry.plan(
            &target,
            "pointer_probe",
            &signature(vec![TyView::int(4, 4); 2]).variadic(2),
        );
        assert!(
            matches!(result, Err(AbiError::StackLayout { .. })),
            "{result:?}"
        );
    }
}

#[test]
fn packed_named_stack_and_variadic_start_share_one_checked_boundary() {
    use forge_abi::rules::VaListDecl;
    // 帧坐标单位、对象自然对齐、指针位宽、未命名槽与命名槽是五个独立事实。
    for pointer_bytes in [2, 4, 8] {
        let target = Target {
            pointer: TyView::ptr(pointer_bytes),
            register_bytes: 4,
        };
        for slot in [2, 4, 8] {
            let (mut rules, binding) = stack_rules(slot);
            rules.stack.named_slot_bytes = Some(1);
            rules.variadic_stack_only = true;
            rules.hidden.va_list = Some(VaListDecl::Shape(Box::new(va_shape(pointer_bytes))));
            let named = vec![
                TyView::int(1, 1),
                TyView::int(1, 1),
                TyView::int(2, 2),
                TyView::int(1, 1),
            ];
            let start = (rules.shadow_bytes + 5).next_multiple_of(slot);
            let fp = 2 * slot;
            let check =
                |sig: &Signature| forge_abi::plan_fn(&target, &rules, &binding, sig, None).unwrap();
            let fixed = check(&signature(named.clone()));
            assert_eq!(fixed.stack.arg_area_bytes, rules.shadow_bytes + 5);
            let definition = check(&signature(named.clone()).variadic(4));
            let mut all = named;
            all.extend([TyView::int(1, 1), TyView::int(1, 1)]);
            let caller = check(&signature(all).variadic(4));
            for plan in [&fixed, &definition, &caller] {
                for (arg, relative) in plan.args.iter().zip([0, 1, 2, 4]) {
                    assert_eq!(
                        arg.place.stack_offset(),
                        Some((fp + rules.shadow_bytes + relative) as i32)
                    );
                }
            }
            assert_eq!(definition.stack.arg_area_bytes, start);
            assert_eq!(caller.stack.arg_area_bytes, start + 2 * slot);
            // `va_area` 的描述部分（shape/start/arg_rules/…）只由被调方约定决定，
            // 与调用点实参数量无关；`stack_operands` 是**调用点**实际传递的未命名
            // 栈载体，只出现在调用方计划里（定义侧没有未命名实参）。
            let mut caller_area = caller.va_area.clone().unwrap();
            assert_eq!(
                caller_area.stack_operands.len(),
                2,
                "调用方应记录两个未命名栈载体"
            );
            caller_area.stack_operands.clear();
            assert_eq!(Some(caller_area), definition.va_area);
            let area = caller.va_area.unwrap();
            assert_eq!(
                (area.start.stack_bytes, area.arg_rules.int.step),
                (start, slot)
            );
            assert_eq!(
                caller.args[4].place.stack_offset(),
                Some((fp + start) as i32)
            );
            assert_eq!(
                caller.args[5].place.stack_offset(),
                Some((fp + start + slot) as i32)
            );
        }
    }
}

#[test]
fn packed_stack_rejects_invalid_slot_overflow_and_corrupt_va_start() {
    use forge_abi::rules::VaListDecl;
    let (mut rules, binding) = stack_rules(8);
    rules.shadow_bytes = 0;
    rules.stack.first_offset_slots = 0;
    rules.stack.named_slot_bytes = Some(0);
    assert!(rules.validate().is_err());
    rules.stack.named_slot_bytes = Some(1);
    rules.hidden.va_list = Some(VaListDecl::Shape(Box::new(va_shape(1))));
    let target = Target {
        pointer: TyView::ptr(1),
        register_bytes: 1,
    };
    // 255 字节的对象可放入 8 位地址空间，但变参边界补齐到 256 必须失败。
    let named = signature(vec![TyView::aggregate(255, 1, vec![])]);
    forge_abi::plan_fn(&target, &rules, &binding, &named, None).unwrap();
    assert!(matches!(
        forge_abi::plan_fn(&target, &rules, &binding, &named.variadic(1), None),
        Err(AbiError::StackLayout { .. })
    ));
    struct Corrupt;
    impl forge_abi::AbiHooks for Corrupt {
        fn adjust_plan(&self, plan: &mut forge_abi::AbiPlan) {
            plan.va_area.as_mut().unwrap().start.stack_bytes = 1;
        }
    }
    let mut registry = forge_abi::AbiRegistry::new();
    registry.insert_rules(rules).unwrap();
    registry.insert_binding(binding).unwrap();
    let snapshot = registry.encode_snapshot().unwrap();
    let mut registry = forge_abi::AbiRegistry::decode_snapshot(&snapshot).unwrap();
    assert_eq!(
        registry
            .rules("pointer_probe")
            .unwrap()
            .stack
            .named_slot_bytes,
        Some(1)
    );
    registry.insert_hooks("pointer_probe", std::sync::Arc::new(Corrupt));
    assert!(matches!(
        registry.plan(
            &target,
            "pointer_probe",
            &signature(vec![TyView::int(1, 1)]).variadic(1)
        ),
        Err(AbiError::StackLayout { .. })
    ));
}

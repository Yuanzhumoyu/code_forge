//! 对齐规则与完整签名的池状态一起验证，不能只检查孤立的 i128 分类。
mod common;
use forge_abi::{Placement, RetLoc, Signature, TyField, TyView};

#[test]
fn aligned_integer_and_aggregate_skip_odd_slot_and_keep_named_boundary() {
    let registry = forge_abi::builtin::registry().unwrap();
    let target = common::arm64_with_fpr();
    for object in [
        TyView::int(16, 16),
        TyView::aggregate(16, 16, vec![TyField::new(0, TyView::int(16, 16))]),
    ] {
        for prefix in [1, 5, 7] {
            let mut params = vec![("head".into(), TyView::int(8, 8)); prefix];
            params.extend([
                ("object".into(), object.clone()),
                ("tail".into(), TyView::int(8, 8)),
            ]);
            let mut sig = Signature::new(params, None);
            sig.variadic = true;
            sig.fixed_count = prefix + 1;
            let plan = registry.plan(&target, "aapcs64", &sig).unwrap();
            if prefix < 7 {
                let start = (prefix + 1) as u32;
                assert_eq!(
                    plan.args[prefix]
                        .place
                        .reg_refs()
                        .map(|r| r.index)
                        .collect::<Vec<_>>(),
                    [start, start + 1]
                );
                if prefix == 1 {
                    assert_eq!(plan.args[prefix + 1].place.as_reg().unwrap().index, 4);
                } else {
                    assert!(matches!(
                        plan.args[prefix + 1].place,
                        Placement::Stack { offset: 0, .. }
                    ));
                }
                assert_eq!(plan.va_area.as_ref().unwrap().start.int_slots, start + 2);
                assert_eq!(plan.va_area.as_ref().unwrap().start.stack_bytes, 0);
            } else {
                assert_eq!(plan.args[prefix].place.stack_offset(), Some(0));
                assert_eq!(plan.args[prefix + 1].place.stack_offset(), Some(16));
                assert_eq!(plan.va_area.as_ref().unwrap().start.int_slots, 8);
                assert_eq!(plan.va_area.as_ref().unwrap().start.stack_bytes, 16);
            }
        }
    }
}

#[test]
fn aapcs_i128_returns_in_two_integer_registers() {
    let registry = forge_abi::builtin::registry().unwrap();
    let plan = registry
        .plan(
            &common::arm64_with_fpr(),
            "aapcs64",
            &Signature::new(vec![], Some(TyView::int(16, 16))),
        )
        .unwrap();
    assert!(
        matches!(plan.ret, RetLoc::RegPair { ref lo, ref hi } if lo.index == 0 && hi.index == 1)
    );
}

#[test]
fn aggregate_overalignment_and_indirect_copy_do_not_skip_integer_slots() {
    let registry = forge_abi::builtin::registry().unwrap();
    for object in [
        TyView::aggregate(16, 16, vec![TyField::new(0, TyView::int(8, 8))]),
        TyView::aggregate(32, 32, vec![TyField::new(0, TyView::int(8, 8))]),
    ] {
        let sig = Signature::new(
            vec![
                ("head".into(), TyView::int(8, 8)),
                ("object".into(), object),
                ("tail".into(), TyView::int(8, 8)),
            ],
            None,
        );
        let plan = registry
            .plan(&common::arm64_with_fpr(), "aapcs64", &sig)
            .unwrap();
        let place = &plan.args[1].place;
        let reg = place
            .reg_refs()
            .next()
            .or_else(|| place.indirect_ptr())
            .unwrap();
        assert_eq!(reg.index, 1);
    }
}

#[test]
fn darwin_stack_shape_matches_clang_variadic_payloads_and_definitions() {
    use forge_abi::plan::{VaAggregateArgRule, VaArgAlign, VaArgPassing};
    use forge_abi::rules::VaListDecl;
    // 只验证匿名区，不把 Linux 的对象绑定或命名寄存器规则当作 Apple 的宿主 ABI。
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut rules = registry.rules("aapcs64").unwrap().clone();
    rules.name = "stack-shape-control".into();
    rules.aliases.clear();
    rules.variadic_stack_only = true;
    rules.stack.named_slot_bytes = Some(1);
    rules.hidden.va_list = Some(VaListDecl::Preset("darwin_arm64_stack".into()));
    let mut binding = registry.binding("arm64", "aapcs64").unwrap().clone();
    binding.conv = rules.name.clone();
    binding.frontend.clear();
    binding.link.clear();
    binding.object.clear();
    registry.insert_rules(rules).unwrap();
    registry.insert_binding(binding).unwrap();
    let registry =
        forge_abi::AbiRegistry::decode_snapshot(&registry.encode_snapshot().unwrap()).unwrap();
    let target = common::arm64_with_fpr();
    let mut params = vec![("tag".into(), TyView::int(4, 4))];
    let definition = registry
        .plan(
            &target,
            "stack-shape-control",
            &Signature::new(params.clone(), None).variadic(1),
        )
        .unwrap();
    let quad = |ty: TyView| {
        TyView::aggregate(
            32,
            8,
            (0..4).map(|i| TyField::new(i * 8, ty.clone())).collect(),
        )
    };
    params.extend([
        ("first".into(), TyView::int(8, 8)),
        ("wide".into(), TyView::int(16, 16)),
        ("hfa".into(), quad(common::f64_())),
        ("big".into(), quad(TyView::int(8, 8))),
    ]);
    let call = registry
        .plan(
            &target,
            "stack-shape-control",
            &Signature::new(params, None).variadic(1),
        )
        .unwrap();
    let va = call.va_area.as_ref().unwrap();
    assert_eq!(va.start, definition.va_area.as_ref().unwrap().start);
    assert_eq!(va.start.stack_bytes, 0);
    assert!(va.save.is_none() && va.stack_only);
    let Some(VaAggregateArgRule::LinearWithInlineHomogeneous {
        max_members: 4,
        vector_bytes,
        rule,
    }) = &va.arg_rules.aggregate
    else {
        panic!("未投影连续 HFA 规则")
    };
    assert_eq!(vector_bytes.as_slice(), &[8, 16]);
    assert_eq!(rule.passing, VaArgPassing::IndirectAbove { bytes: 16 });
    assert_eq!(rule.align, VaArgAlign::Natural);
    assert_eq!(
        (rule.cursor, rule.base, rule.overflow, rule.step),
        (0, None, None, 8)
    );
    // 对照 verification/fixtures/darwin-arm64-varargs.c 的独立调用端 issue 和读取端 consume。
    assert!(matches!(
        call.args[1].place,
        Placement::Stack {
            offset: 0,
            size: 8,
            ..
        }
    ));
    assert!(matches!(
        call.args[2].place,
        Placement::Stack {
            offset: 16,
            size: 16,
            ..
        }
    ));
    assert!(matches!(
        call.args[3].place,
        Placement::StackByVal {
            offset: 32,
            size: 32,
            ..
        }
    ));
    assert!(matches!(
        call.args[4].place,
        Placement::Indirect {
            pointer: forge_abi::PointerLoc::Stack {
                offset: 64,
                size: 8,
                ..
            },
            copy_offset: Some(_)
        }
    ));
}

/// 调用者按完整签名规划；接收者只有具名参数。用独立的常量坐标断言写入位置，
/// 不能让同一个错误的布局函数既算出被测结果又充当预期。
#[test]
fn unnamed_u32_and_same_size_composite_after_integer_exhaustion() {
    let registry = forge_abi::builtin::registry().unwrap();
    let target = common::arm64_with_fpr();
    let word = TyView::int(4, 4);
    let wide = TyView::int(8, 8);
    let blob = TyView::aggregate(
        4,
        1,
        (0..4).map(|n| TyField::new(n, TyView::int(1, 1))).collect(),
    );
    for named_spill in [false, true] {
        let mut args = vec![("g".into(), wide.clone()); 8];
        if named_spill {
            args.push(("last".into(), word.clone()));
        }
        let fixed = args.len();
        let start = if named_spill { 8 } else { 0 };
        let callee = registry
            .plan(
                &target,
                "aapcs64",
                &Signature::new(args.clone(), None).variadic(fixed),
            )
            .unwrap();
        args.extend([
            ("x".into(), word.clone()),
            ("b".into(), blob.clone()),
            ("y".into(), word.clone()),
            ("tail".into(), wide.clone()),
        ]);
        let caller = registry
            .plan(
                &target,
                "aapcs64",
                &Signature::new(args, None).variadic(fixed),
            )
            .unwrap();
        let va = callee.va_area.as_ref().unwrap();
        assert_eq!(va.start, caller.va_area.as_ref().unwrap().start);
        assert_eq!((va.start.int_slots, va.start.stack_bytes), (8, start));
        assert_eq!(va.arg_rules.int.overflow_step, 8);
        for big in [false, true] {
            let bias = if big { 4 } else { 0 };
            assert_eq!(
                va.arg_rules
                    .int
                    .overflow_placement
                    .payload_offset(big, 8, 4),
                Some(bias)
            );
            for (i, (reserved, payload, bytes)) in
                [(0, bias, 4), (8, 8, 4), (16, 16 + bias, 4), (24, 24, 8)]
                    .into_iter()
                    .enumerate()
            {
                let place = &caller.args[fixed + i].place;
                assert_eq!(place.stack_offset(), Some((start + reserved) as i32));
                let carrier = caller
                    .stack_operand(place, big)
                    .expect("栈参数必须有实际载体");
                assert_eq!(
                    (carrier.outgoing, carrier.incoming, carrier.bytes),
                    (start + payload, (start + payload) as i32, bytes),
                    "index={i} big={big} named_spill={named_spill}"
                );
            }
        }
    }
}

#[test]
fn mixed_stack_units_follow_linear_va_cursors_without_natural_padding() {
    use forge_abi::rules::{SlotPlacement, VaArgAlign, VaListDecl, preset_va_shape};
    // 没有保存区或溢出指针：实际步长按原始实参类别选择，不能依赖类型等宽。
    let mut reg = forge_abi::builtin::registry().unwrap();
    let mut rules = reg.rules("aapcs64").unwrap().clone();
    rules.name = "linear-mixed-steps".into();
    rules.aliases.clear();
    rules.variadic_stack_only = true;
    let mut shape = preset_va_shape("darwin_arm64_stack").unwrap().clone();
    shape.int_arg.step = Some(12);
    shape.float_arg.step = Some(16);
    shape.int_arg.align = VaArgAlign::Slot;
    shape.float_arg.align = VaArgAlign::Slot;
    shape.int_arg.slot_placement = SlotPlacement::Start;
    shape.float_arg.slot_placement = SlotPlacement::LeastSignificant;
    let Some(forge_abi::rules::VaAggregateDecl::LinearWithInlineHomogeneous { rule, .. }) =
        shape.aggregate_arg.as_mut()
    else {
        panic!("缺少线性对象声明")
    };
    rule.step = Some(12);
    rule.align = VaArgAlign::Slot;
    rule.slot_placement = SlotPlacement::LeastSignificant;
    rules.hidden.va_list = Some(VaListDecl::Shape(Box::new(shape)));
    let mut binding = reg.binding("arm64", "aapcs64").unwrap().clone();
    binding.conv = rules.name.clone();
    binding.frontend.clear();
    binding.link.clear();
    binding.object.clear();
    reg.insert_rules(rules).unwrap();
    reg.insert_binding(binding).unwrap();
    let target = common::arm64_with_fpr();
    let params = vec![("head".into(), TyView::int(4, 4))];
    let def = reg
        .plan(
            &target,
            "linear-mixed-steps",
            &Signature::new(params.clone(), None).variadic(1),
        )
        .unwrap();
    let mut params = params;
    params.extend([
        ("i".into(), TyView::int(8, 8)),
        ("f".into(), common::f64_()),
        ("j".into(), TyView::int(8, 8)),
    ]);
    let big = TyView::aggregate(
        32,
        8,
        (0..4)
            .map(|i| TyField::new(8 * i, TyView::int(8, 8)))
            .collect(),
    );
    params.push(("j2".into(), TyView::int(8, 8)));
    params.push(("object".into(), big));
    let mut explicit = Signature::new(params.clone(), None).variadic(1);
    explicit.attrs.resize(3, Default::default());
    explicit.attrs[2].align = Some(8);
    // 不能在 va_arg 不会跳过的地方擅加填充，也不能对显式声明谎称 8B 对齐。
    let reject = reg
        .plan(&target, "linear-mixed-steps", &explicit)
        .unwrap_err()
        .to_string();
    assert!(reject.contains("声明对齐"), "{reject}");
    let call = reg
        .plan(
            &target,
            "linear-mixed-steps",
            &Signature::new(params, None).variadic(1),
        )
        .expect("mixed-unit caller plan");
    assert_eq!(
        def.va_area.as_ref().unwrap().start,
        call.va_area.as_ref().unwrap().start
    );
    assert_eq!(def.va_area.as_ref().unwrap().start.stack_bytes, 0);
    let p = &call.args[5].place;
    let Placement::Indirect {
        pointer:
            forge_abi::PointerLoc::Stack {
                offset: 52,
                size: 8,
                align: 4,
            },
        copy_offset: Some(copy),
    } = p
    else {
        panic!("错误的间接地址载体 {p:?}")
    };
    assert!(copy.is_multiple_of(8)); // 对象副本仍满足原始自然对齐。
    for (be, addr) in [(false, 52), (true, 56)] {
        let op = call.stack_operand(p, be).unwrap();
        assert_eq!((op.outgoing, op.bytes), (addr, 8));
        let Placement::Indirect { pointer, .. } = p else {
            unreachable!()
        };
        assert_eq!(call.stack_operand(&pointer.as_placement(), be), Some(op));
    }
    assert!(matches!(
        call.args[2].place,
        Placement::Stack {
            offset: 12,
            align: 4,
            ..
        }
    ));
    for (i, (reserved, little, big)) in [(0, 0, 0), (12, 12, 20), (28, 28, 28)]
        .into_iter()
        .enumerate()
    {
        let place = &call.args[1 + i].place;
        assert_eq!(place.stack_offset(), Some(reserved));
        for (be, expected) in [(false, little), (true, big)] {
            let op = call.stack_operand(place, be).unwrap();
            assert_eq!(
                (op.outgoing, op.incoming, op.bytes),
                (expected, expected as i32, 8)
            );
        }
    }
}

// 保留物理寄存器拓扑，只替换目标指针布局；该夹具不是 32 位机器执行。
struct ReprTarget(common::TestTarget, u32);
impl forge_abi::AbiTarget for ReprTarget {
    fn register_topology(&self) -> forge_ir::RegTopology {
        self.0.register_topology()
    }
    fn pointer_layout(&self) -> TyView {
        TyView::ptr(self.1)
    }
    fn isa_name(&self) -> &str {
        self.0.isa_name()
    }
    fn reg_count(&self) -> u32 {
        self.0.reg_count()
    }
    fn reg_name(&self, i: u32) -> Option<String> {
        self.0.reg_name(i)
    }
    fn reg_class(&self, i: u32) -> forge_ir::RegClass {
        self.0.reg_class(i)
    }
    fn reg_slot(&self, i: u32) -> u32 {
        self.0.reg_slot(i)
    }
    fn reg_index(&self, n: &str) -> Option<u32> {
        self.0.reg_index(n)
    }
    fn pinned(&self, i: u32) -> bool {
        self.0.pinned(i)
    }
    fn allocatable(&self) -> Vec<u32> {
        self.0.allocatable()
    }
    fn spill_scratch(&self) -> Vec<u32> {
        self.0.spill_scratch()
    }
    fn link_reg(&self) -> Option<u32> {
        self.0.link_reg()
    }
}
#[test]
fn varg_repr_declared_object_or_copy() {
    use forge_abi::plan::VaAggregateArgRule;
    use forge_abi::rules::{
        SlotPlacement, VaAggregateDecl, VaArgPassing, VaListDecl, preset_va_shape,
    };
    let mut mismatches = Vec::new();
    for ptr in [4, 8] {
        let target = ReprTarget(common::arm64_with_fpr(), ptr);
        let mut reg = forge_abi::builtin::registry().unwrap();
        let mut rules = reg.rules("aapcs64").unwrap().clone();
        rules.name = "repr-separate".into();
        rules.aliases.clear();
        rules.variadic_stack_only = true;
        let mut sh = preset_va_shape("darwin_arm64_stack").unwrap().clone();
        sh.size = ptr;
        sh.align = ptr;
        sh.fields[0].size = ptr;
        sh.int_arg.passing = VaArgPassing::Indirect;
        sh.float_arg.passing = VaArgPassing::IndirectAbove { bytes: 4 };
        let Some(VaAggregateDecl::LinearWithInlineHomogeneous { rule, .. }) =
            sh.aggregate_arg.as_mut()
        else {
            panic!("缺少线性同质例外")
        };
        rule.passing = VaArgPassing::IndirectAbove { bytes: 8 };
        for rule in [&mut sh.int_arg, &mut sh.float_arg, rule] {
            rule.slot_placement = SlotPlacement::LeastSignificant;
        }
        rules.hidden.va_list = Some(VaListDecl::Shape(Box::new(sh)));
        let mut binding = reg.binding("arm64", "aapcs64").unwrap().clone();
        binding.conv = rules.name.clone();
        binding.frontend.clear();
        binding.link.clear();
        binding.object.clear();
        reg.insert_rules(rules).unwrap();
        reg.insert_binding(binding).unwrap();
        let params = vec![("head".into(), TyView::int(4, 4))];
        let def = reg
            .plan(
                &target,
                "repr-separate",
                &Signature::new(params.clone(), None).variadic(1),
            )
            .unwrap();
        let va = def.va_area.as_ref().unwrap();
        assert!(va.arg_rules.float.passing.is_indirect(8));
        assert!(va.arg_rules.int.passing.is_indirect(4));
        let Some(VaAggregateArgRule::LinearWithInlineHomogeneous { rule, .. }) =
            &va.arg_rules.aggregate
        else {
            panic!("定义缺少聚合规则")
        };
        assert!(!rule.passing.is_indirect(8) && rule.passing.is_indirect(16));
        // 使用独立字面预期，不从调用方分类反推；等宽地址和值不可凭宽度混同。
        for (label, obj, indirect) in [
            ("integer", TyView::int(4, 4), true),
            ("promoted-float", common::f64_(), true),
            (
                "threshold-equal",
                TyView::aggregate(8, 8, vec![TyField::new(0, TyView::int(8, 8))]),
                false,
            ),
            (
                "non-hfa",
                TyView::aggregate(
                    16,
                    8,
                    vec![
                        TyField::new(0, TyView::int(8, 8)),
                        TyField::new(8, common::f64_()),
                    ],
                ),
                true,
            ),
            (
                "hfa",
                TyView::aggregate(
                    16,
                    8,
                    vec![
                        TyField::new(0, common::f64_()),
                        TyField::new(8, common::f64_()),
                    ],
                ),
                false,
            ),
        ] {
            let mut args = params.clone();
            args.push((label.into(), obj.clone()));
            let call = reg
                .plan(
                    &target,
                    "repr-separate",
                    &Signature::new(args, None).variadic(1),
                )
                .unwrap();
            assert_eq!(va.start, call.va_area.as_ref().unwrap().start);
            let place = &call.args[1].place;
            let has_copy = matches!(place, Placement::Indirect { .. });
            println!(
                "REPR ptr={ptr} object={label} want={indirect} got={has_copy} place={place:?}"
            );
            if has_copy != indirect {
                mismatches.push((ptr, label));
                continue;
            }
            let size = if indirect { ptr } else { obj.size };
            if indirect {
                let Placement::Indirect {
                    pointer: forge_abi::PointerLoc::Stack { size: n, .. },
                    copy_offset: Some(copy),
                } = place
                else {
                    panic!("缺少栈地址或副本")
                };
                assert_eq!(*n, ptr);
                assert_eq!(copy % obj.align, 0);
                assert!(copy.checked_add(obj.size).unwrap() <= call.stack.byval_area_bytes);
            } else {
                assert_eq!(call.stack.byval_area_bytes, 0);
            }
            for be in [false, true] {
                let op = call.stack_operand(place, be).unwrap();
                let off = if be && indirect { 8 - ptr } else { 0 };
                assert_eq!(
                    (op.outgoing, op.incoming, op.bytes),
                    (off, off as i32, size)
                );
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "DECLARED_CARRIER_MISMATCH: {mismatches:?}"
    );
}

#[test]
fn varg_repr_address_tracks_declared_saved_cursor_and_exhaustion() {
    use forge_abi::rules::{VaArgPassing, VaListDecl, preset_va_shape};
    let mut reg = forge_abi::builtin::registry().unwrap();
    let mut rules = reg.rules("aapcs64").unwrap().clone();
    rules.name = "repr-two-cursors".into();
    rules.aliases.clear();
    let mut sh = preset_va_shape("aapcs64_struct").unwrap().clone();
    sh.float_arg.passing = VaArgPassing::Indirect;
    rules.hidden.va_list = Some(VaListDecl::Shape(Box::new(sh)));
    let mut binding = reg.binding("arm64", "aapcs64").unwrap().clone();
    binding.conv = rules.name.clone();
    binding.frontend.clear();
    binding.link.clear();
    binding.object.clear();
    reg.insert_rules(rules).unwrap();
    reg.insert_binding(binding).unwrap();
    let target = common::arm64_with_fpr();
    // 预先用尽 GP 并不能决定 FP 游标是否溢出；反之亦然。
    for (gp, fp, in_fp) in [(8, 0, true), (0, 7, true), (0, 8, false)] {
        let mut params = vec![("g".into(), TyView::int(8, 8)); gp];
        params.extend(vec![("f".into(), common::f64_()); fp]);
        let n = params.len();
        params.push(("v".into(), common::f64_()));
        let call = reg
            .plan(
                &target,
                "repr-two-cursors",
                &Signature::new(params, None).variadic(n),
            )
            .unwrap();
        let va = call.va_area.as_ref().unwrap();
        assert_ne!(va.arg_rules.int.cursor, va.arg_rules.float.cursor);
        let Placement::Indirect {
            pointer,
            copy_offset: Some(copy),
        } = &call.args[n].place
        else {
            panic!("声明的浮点游标应读取副本地址")
        };
        assert!(copy.checked_add(8).unwrap() <= call.stack.byval_area_bytes);
        if in_fp {
            let forge_abi::PointerLoc::Reg(r) = pointer else {
                panic!("地址应占浮点保存槽")
            };
            assert!(r.class.is_fp());
            assert_eq!(r.slot, fp as u32);
        } else {
            let forge_abi::PointerLoc::Stack { size, .. } = pointer else {
                panic!("浮点槽耗尽后应走栈，即使还有整数寄存器")
            };
            assert_eq!(*size, 8);
        }
    }
}

mod inline_hook_contract {
    use super::common;
    // 只改变地址载体，不改变物理落点。没有副本并不会把一个地址变成内联整数。
    use forge_abi::{AbiHooks, AbiPlan, Placement, PointerLoc, Signature, TyView};
    struct AddressInsteadOfInteger;
    impl AbiHooks for AddressInsteadOfInteger {
        fn adjust_plan(&self, plan: &mut AbiPlan) {
            let arg = plan.args.last_mut().unwrap();
            let pointer = match &arg.place {
                Placement::Reg { reg, .. } => PointerLoc::Reg(reg.clone()),
                Placement::Stack {
                    offset,
                    size,
                    align,
                } => PointerLoc::Stack {
                    offset: *offset,
                    size: *size,
                    align: *align,
                },
                got => panic!("控制组应为直接载体: {got:?}"),
            };
            arg.place = Placement::Indirect {
                pointer,
                copy_offset: None,
            };
        }
    }
    #[test]
    fn inline_integer_cannot_become_an_address_without_copy() {
        let t = common::arm64_with_fpr();
        let mut bad = Vec::new();
        for named in [0, 8] {
            let mut registry = forge_abi::builtin::registry().unwrap();
            let sig = Signature::new(vec![("v".into(), TyView::int(8, 8)); named + 1], None)
                .variadic(named);
            let control = registry.plan(&t, "aapcs64", &sig).unwrap();
            assert!(matches!(
                (named, &control.args[named].place),
                (0, Placement::Reg { .. }) | (8, Placement::Stack { .. })
            ));
            registry.insert_hooks("aapcs64", std::sync::Arc::new(AddressInsteadOfInteger));
            match registry.plan(&t, "aapcs64", &sig) {
                Ok(p) => {
                    assert!(matches!(
                        p.args[named].place,
                        Placement::Indirect {
                            copy_offset: None,
                            ..
                        }
                    ));
                    println!("accepted unsuitable address for named={named}");
                    bad.push(named);
                }
                Err(e) => println!("rejected for named={named}: {e}"),
            }
        }
        assert!(
            bad.is_empty(),
            "accepted address instead of inline integer: {bad:?}"
        );
    }
}

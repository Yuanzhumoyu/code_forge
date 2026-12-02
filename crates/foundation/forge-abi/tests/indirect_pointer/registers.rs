//! 地址按完整对象交付；参数池名、编码号和输入视图容量都不能代替目标指针布局。
use forge_abi::*;
use forge_ir::{PReg, RegClass, RegRegion, RegStorage, RegTopology};
use std::sync::Arc;

pub(super) struct Target {
    pub(super) bytes: u32,
    pub(super) classes: [RegClass; 3],
    pub(super) pinned: Option<u32>,
}
impl AbiTarget for Target {
    fn pointer_layout(&self) -> TyView {
        // 24 位地址也是合法对象；对齐独立声明，不把 3 字节大小误当成对齐。
        TyView::new(self.bytes, self.bytes.next_power_of_two(), TyKind::Ptr)
    }
    fn register_topology(&self) -> RegTopology {
        RegTopology::new((0..3).map(|i| {
            let class = self.reg_class(i);
            let region = RegRegion::new(i, 0, u32::from(class.bits()));
            (
                PReg::new(self.reg_slot(i), class),
                RegStorage::new(region, region),
            )
        }))
        .unwrap()
    }
    fn isa_name(&self) -> &str {
        "pointer_files"
    }
    fn reg_count(&self) -> u32 {
        3
    }
    fn reg_name(&self, i: u32) -> Option<String> {
        (i < 3).then(|| format!("p{i}"))
    }
    fn reg_class(&self, i: u32) -> RegClass {
        self.classes[i as usize]
    }
    fn reg_slot(&self, i: u32) -> u32 {
        3 + i * 7
    }
    fn reg_index(&self, name: &str) -> Option<u32> {
        name.strip_prefix('p')?.parse().ok().filter(|i| *i < 3)
    }
    fn pinned(&self, i: u32) -> bool {
        self.pinned == Some(i)
    }
    fn allocatable(&self) -> Vec<u32> {
        (0..3).filter(|i| !self.pinned(*i)).collect()
    }
}

pub(super) fn registry() -> AbiRegistry {
    let mut registry = AbiRegistry::new();
    registry
        .insert_rules_toml(
            r#"
name = 'pointer_files'
stack_align = 8
stack = { slot_bytes = 1, first_offset_slots = 0 }
classify = [
  { when = { kind = 'aggregate' }, do = { indirect = { via = 'caller_stack_copy' } } },
  { when = { kind = 'ptr' }, do = { direct = { pool = 'int' } } },
]
ret_classify = [
  { when = { kind = 'aggregate' }, do = { indirect = { via = 'hidden_sret' } } },
  { when = { kind = 'ptr' }, do = { direct = { pool = 'output' } } },
]
[hidden]
sret = [{ input={kind='fixed',pool= 'int' }, echo = { pool = 'output' } }]
"#,
        )
        .unwrap();
    registry
        .insert_binding_toml(
            r#"
isa = 'pointer_files'
conv = 'pointer_files'
[pools]
int = [0, 2]
output = [1]
"#,
        )
        .unwrap();
    registry
}

fn object() -> TyView {
    TyView::aggregate(17, 1, vec![])
}

#[test]
fn single_integer_objects_use_complete_carriers_in_every_register_file() {
    for bits in [8, 16, 24, 32, 64, 2040, 2048, 2056, 4096, 65528] {
        for class in [
            RegClass::GPR(bits),
            RegClass::FPR(bits),
            RegClass::VEC(bits),
            RegClass::KReg(bits),
        ] {
            let target = Target {
                bytes: 2,
                classes: [class; 3],
                pinned: None,
            };
            let mut registry = registry();
            let mut rules = registry.rules("pointer_files").unwrap().clone();
            rules.classify[1].when.kind = Some("int".into());
            rules.ret_classify[1].when.kind = Some("int".into());
            registry.insert_rules(rules).unwrap();
            let object = TyView::int(u32::from(bits / 8), u32::from(bits / 8).next_power_of_two());
            let sig = Signature::new(vec![("value".into(), object.clone())], Some(object));
            let plan = registry.plan(&target, "pointer_files", &sig).unwrap();
            assert_eq!(plan.args[0].place.as_reg().unwrap().class, class);
            assert_eq!(plan.ret.as_reg().unwrap().class, class);
            assert_eq!(plan.args[0].parts, plan.ret_parts[0]);
            // 默认单槽保留标量；显式向量表示由规则选择，不能通过绑定文件暗中选择。
            assert!(plan.ret_parts[0].is_empty());
            // 同一规则不能把超过所选视图容量的标量当作完整值交付。
            let too_wide = TyView::int(u32::from(bits / 8) + 1, 1);
            assert!(
                registry
                    .plan(
                        &target,
                        "pointer_files",
                        &Signature::new(vec![], Some(too_wide))
                    )
                    .is_err()
            );
        }
    }
}

/// 对象以完整字节描述，寄存器位数不必为八的倍数；余下位不能虚构另一个对象字节。
#[test]
fn partial_byte_views_preserve_exact_carriers_and_reject_oversized_objects() {
    for bits in [9, 15, 17, 23, 31, 2047, 2049, 65535] {
        let target = Target {
            bytes: 2,
            classes: [RegClass::GPR(bits); 3],
            pinned: None,
        };
        let mut registry = registry();
        let mut rules = registry.rules("pointer_files").unwrap().clone();
        rules.classify[1].when.kind = Some("int".into());
        rules.ret_classify[1].when.kind = Some("int".into());
        for action in [&mut rules.classify[1].do_, &mut rules.ret_classify[1].do_] {
            let ClassAction::Direct { slots, .. } = action else {
                unreachable!()
            };
            *slots = forge_abi::rules::SlotsSpec::Named("register".into());
        }
        registry.insert_rules(rules).unwrap();
        let mut binding = registry
            .binding("pointer_files", "pointer_files")
            .unwrap()
            .clone();
        binding.pools.insert(
            "output".into(),
            vec![
                binding::RegSelector::Index(0),
                binding::RegSelector::Index(2),
            ],
        );
        registry.insert_binding(binding).unwrap();
        let bytes = u32::from(bits) / 8;
        let object = TyView::int(bytes + 1, 1);
        let sig = Signature::new(vec![("value".into(), object.clone())], Some(object));
        let plan = registry.plan(&target, "pointer_files", &sig).unwrap();
        let expected = [
            RegisterPart {
                offset: 0,
                size: bytes,
                carrier: Carrier::Integer {
                    bits: u32::from(bits),
                },
            },
            RegisterPart {
                offset: bytes,
                size: 1,
                carrier: Carrier::Integer {
                    bits: u32::from(bits),
                },
            },
        ];
        assert_eq!(plan.args[0].parts, expected);
        assert_eq!(plan.ret_parts[0], expected);

        // 切回单槽时同一个对象必须失败，不能使用向上取整的内存槽大小放行。
        let mut rules = registry.rules("pointer_files").unwrap().clone();
        let ClassAction::Direct { slots, .. } = &mut rules.classify[1].do_ else {
            unreachable!()
        };
        *slots = forge_abi::rules::SlotsSpec::Fixed(1);
        registry.insert_rules(rules).unwrap();
        assert!(registry.plan(&target, "pointer_files", &sig).is_err());
        if bits > 9 {
            // 两个槽即便可容纳的完整字节相同，也不能绕过等宽池契约。
            let mut mixed = target;
            mixed.classes[2] = RegClass::GPR(bits - 1);
            let mut rules = registry.rules("pointer_files").unwrap().clone();
            let ClassAction::Direct { slots, .. } = &mut rules.classify[1].do_ else {
                unreachable!()
            };
            *slots = forge_abi::rules::SlotsSpec::Named("register".into());
            registry.insert_rules(rules).unwrap();
            assert!(
                registry
                    .plan(&mixed, "pointer_files", &sig)
                    .unwrap_err()
                    .to_string()
                    .contains("等宽")
            );
        }
    }
}

#[test]
fn wide_protocol_destinations_use_exact_storage_capacity() {
    for bits in [2048, 2056, 4096, 65528] {
        let mut target = Target {
            bytes: 2,
            classes: [RegClass::KReg(bits); 3],
            pinned: None,
        };
        let mut registry = registry();
        // 通过公开 TOML 入口声明宽协议对象，避免测试绕过规则校验。
        let rules = format!(
            "name='protocol_capacity'\nstack_align=2\nstack={{slot_bytes=2}}\nhidden={{va_list='win64_stack',variadic=[{{pool='meta',carrier={{integer={{bits={bits}}}}},value={{kind='constant',bytes=[7]}}}}]}}\n"
        );
        registry.insert_rules_toml(&rules).unwrap();
        registry
            .insert_binding_toml(
                "isa='pointer_files'\nconv='protocol_capacity'\n[pools]\nmeta=['p0']\n",
            )
            .unwrap();
        let sig = Signature::new(vec![], None).variadic(0);
        let plan = registry.plan(&target, "protocol_capacity", &sig).unwrap();
        assert_eq!(plan.hidden.variadic[0].carrier.bits(), u32::from(bits));
        assert_eq!(plan.hidden.variadic[0].bytes[0], 7);
        target.classes[0] = RegClass::KReg(bits - 1);
        assert!(registry.plan(&target, "protocol_capacity", &sig).is_err());
    }
}

#[test]
fn carrier_hooks_change_files_without_changing_the_object_mapping() {
    struct MoveOutput(RegRef);
    impl AbiHooks for MoveOutput {
        fn adjust_plan(&self, plan: &mut AbiPlan) {
            plan.ret = RetLoc::Reg {
                reg: self.0.clone(),
            };
        }
    }
    for output in [
        RegClass::GPR(32),
        RegClass::VEC(32),
        RegClass::KReg(16),
        RegClass::KReg(8),
    ] {
        let mut target = Target {
            bytes: 2,
            classes: [RegClass::GPR(64), RegClass::FPR(64), output],
            pinned: None,
        };
        let mut registry = registry();
        let mut rules = registry.rules("pointer_files").unwrap().clone();
        rules.ret_classify[1].when.kind = Some("int".into());
        registry.insert_rules(rules).unwrap();
        let sig = Signature::new(vec![], Some(TyView::int(2, 2)));
        let expected = registry
            .plan(&target, "pointer_files", &sig)
            .unwrap()
            .ret_parts;
        let reg = RegRef {
            index: 2,
            name: "p2".into(),
            slot: target.reg_slot(2),
            class: output,
        };
        registry.insert_hooks("pointer_files", Arc::new(MoveOutput(reg.clone())));
        let plan = registry.plan(&target, "pointer_files", &sig);
        if output.bits() < 16 {
            assert!(plan.is_err(), "钩子不能将载体截窄");
            continue;
        }
        assert_eq!(plan.unwrap().ret_parts, expected);
        let mut forged = reg;
        forged.slot += 1;
        registry.insert_hooks("pointer_files", Arc::new(MoveOutput(forged)));
        assert!(registry.plan(&target, "pointer_files", &sig).is_err());
        target.pinned = Some(2);
        registry.insert_hooks(
            "pointer_files",
            Arc::new(MoveOutput(RegRef {
                index: 2,
                name: "p2".into(),
                slot: target.reg_slot(2),
                class: output,
            })),
        );
        assert!(registry.plan(&target, "pointer_files", &sig).is_err());
    }
}

#[test]
fn pointers_preserve_their_type_in_every_declared_register_file() {
    for bits in [8, 16, 24, 32, 64] {
        for class in [
            RegClass::GPR(bits),
            RegClass::FPR(bits),
            RegClass::VEC(bits),
            RegClass::KReg(bits),
        ] {
            let target = Target {
                bytes: u32::from(bits / 8),
                classes: [class; 3],
                pinned: None,
            };
            let registry = registry();
            let signature = Signature::new(
                vec![("address".into(), target.pointer_layout())],
                Some(target.pointer_layout()),
            );
            let plan = registry.plan(&target, "pointer_files", &signature).unwrap();
            assert_eq!(
                plan.args[0].place.as_reg().unwrap().preg(),
                PReg::new(3, class)
            );
            assert_eq!(plan.ret.as_reg().unwrap().preg(), PReg::new(10, class));
            assert!(plan.args[0].parts.is_empty());
            assert!(plan.ret_parts[0].is_empty(), "地址不能被改写成向量对象");
            for byval in [false, true] {
                let mut signature = Signature::new(vec![("object".into(), object())], None);
                if byval {
                    signature.attrs = vec![DeclAttrs {
                        byval: true,
                        ..Default::default()
                    }];
                }
                let plan = registry.plan(&target, "pointer_files", &signature).unwrap();
                assert_eq!(
                    plan.args[0].place.indirect_ptr().unwrap().preg(),
                    PReg::new(3, class)
                );
                assert_eq!(plan.stack.byval_area_bytes, 17);
            }
        }
    }
}

#[test]
fn sret_input_and_echo_use_object_width_independently() {
    for bits in [8, 16, 24, 32, 64] {
        let target = Target {
            bytes: u32::from(bits / 8),
            classes: [RegClass::FPR(128), RegClass::KReg(bits), RegClass::VEC(128)],
            pinned: None,
        };
        for explicit in [false, true] {
            let signature = if explicit {
                Signature::new(vec![("result".into(), target.pointer_layout())], None).with_attrs(
                    vec![DeclAttrs {
                        sret: true,
                        ..Default::default()
                    }],
                )
            } else {
                Signature::new(vec![], Some(object()))
            };
            let mut registry = registry();
            for stack_result in [false, true] {
                if stack_result {
                    let mut rules = registry.rules("pointer_files").unwrap().clone();
                    rules.ret_classify[0].do_ = ClassAction::Stack { align: None };
                    registry.insert_rules(rules).unwrap();
                }
                let plan = registry.plan(&target, "pointer_files", &signature).unwrap();
                assert_eq!(
                    plan.hidden
                        .sret
                        .as_ref()
                        .and_then(forge_abi::PointerLoc::as_reg)
                        .unwrap()
                        .preg(),
                    PReg::new(3, RegClass::FPR(128))
                );
                assert_eq!(
                    plan.hidden.sret_echo.as_ref().unwrap().preg(),
                    PReg::new(10, RegClass::KReg(bits))
                );
                assert_eq!(
                    plan.ret,
                    if explicit {
                        RetLoc::Void
                    } else {
                        RetLoc::Indirect { size: 17, align: 1 }
                    }
                );
            }
        }
    }
}

#[test]
fn fixed_or_truncating_sret_registers_are_rejected_on_all_paths() {
    for classes in [
        [RegClass::GPR(8), RegClass::GPR(64), RegClass::GPR(64)],
        [RegClass::GPR(64), RegClass::KReg(8), RegClass::GPR(64)],
    ] {
        for explicit in [false, true] {
            let target = Target {
                bytes: 2,
                classes,
                pinned: None,
            };
            let mut registry = registry();
            let signature = if explicit {
                Signature::new(vec![("result".into(), target.pointer_layout())], None).with_attrs(
                    vec![DeclAttrs {
                        sret: true,
                        ..Default::default()
                    }],
                )
            } else {
                Signature::new(vec![], Some(object()))
            };
            for stack_result in [false, true] {
                if stack_result {
                    let mut rules = registry.rules("pointer_files").unwrap().clone();
                    rules.ret_classify[0].do_ = ClassAction::Stack { align: None };
                    registry.insert_rules(rules).unwrap();
                }
                let error = registry
                    .plan(&target, "pointer_files", &signature)
                    .unwrap_err();
                assert!(error.to_string().contains("2 字节指针"), "{error}");
            }
        }
    }
    for pinned in [0, 1] {
        let target = Target {
            bytes: 2,
            classes: [RegClass::KReg(16); 3],
            pinned: Some(pinned),
        };
        let error = registry()
            .plan(
                &target,
                "pointer_files",
                &Signature::new(vec![], Some(object())),
            )
            .unwrap_err();
        assert!(error.to_string().contains("可写视图"), "{error}");
    }
}

struct Corrupt(u8);
impl AbiHooks for Corrupt {
    fn adjust_plan(&self, plan: &mut AbiPlan) {
        match self.0 {
            0 => plan.hidden.sret_echo.as_mut().unwrap().slot += 1,
            1 => plan.hidden.sret_echo.as_mut().unwrap().index = 99,
            2 => plan.hidden.sret = None,
            3 => plan
                .callee_saved
                .regs
                .push(plan.hidden.sret_echo.clone().unwrap()),
            4 => {
                let reg = plan.hidden.sret.as_mut().unwrap();
                *reg = forge_abi::PointerLoc::Reg(RegRef::new(2, 17, RegClass::GPR(8), "p2"));
            }
            5 => plan.hidden.sret_echo = None,
            _ => unreachable!(),
        }
    }
}

#[test]
fn hook_adjustments_cannot_bypass_pointer_validation() {
    let target = Target {
        bytes: 2,
        classes: [RegClass::FPR(64), RegClass::KReg(16), RegClass::GPR(8)],
        pinned: None,
    };
    for mutation in 0..6 {
        let mut registry = registry();
        registry.insert_hooks("pointer_files", Arc::new(Corrupt(mutation)));
        let error = registry
            .plan(
                &target,
                "pointer_files",
                &Signature::new(vec![], Some(object())),
            )
            .unwrap_err();
        assert!(matches!(error, AbiError::Unsupported { .. }), "{error}");
    }
}

struct TruncateBoundary;
impl AbiHooks for TruncateBoundary {
    fn adjust_plan(&self, plan: &mut AbiPlan) {
        let narrow = || RegRef::new(2, 17, RegClass::GPR(8), "p2");
        if let Some(arg) = plan.args.first_mut() {
            match &mut arg.place {
                Placement::Reg { reg, .. }
                | Placement::Indirect {
                    pointer: PointerLoc::Reg(reg),
                    ..
                } => *reg = narrow(),
                _ => unreachable!(),
            }
        } else {
            let RetLoc::Reg { reg } = &mut plan.ret else {
                unreachable!()
            };
            *reg = narrow();
        }
    }
}

#[test]
fn hooks_cannot_truncate_direct_or_indirect_pointer_boundaries() {
    let target = Target {
        bytes: 2,
        classes: [RegClass::FPR(64), RegClass::KReg(16), RegClass::GPR(8)],
        pinned: None,
    };
    for signature in [
        Signature::new(vec![("address".into(), target.pointer_layout())], None),
        Signature::new(vec![("object".into(), object())], None),
        Signature::new(vec![], Some(target.pointer_layout())),
    ] {
        let mut registry = registry();
        registry.insert_hooks("pointer_files", Arc::new(TruncateBoundary));
        let error = registry
            .plan(&target, "pointer_files", &signature)
            .unwrap_err();
        assert!(error.to_string().contains("2 字节指针"), "{error}");
    }
}

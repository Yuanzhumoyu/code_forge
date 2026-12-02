//! 声明分类使用约定动作，不假定地址宽度、整数池或固定 ISA。
use super::*;
use forge_abi::rules::{ClassAction, ClassRule, SlotsSpec};

#[test]
fn inreg_rules_choose_their_own_parameter_and_return_pools() {
    for pointer_bytes in [1, 2, 4, 8, 16] {
        for register_bytes in [1u8, 2, 4, 8, 16] {
            let target = Target {
                pointer: TyView::ptr(pointer_bytes),
                register_bytes,
            };
            let (mut rules, _) = rules(1);
            rules.classify = vec![ClassRule {
                when: Default::default(),
                inreg: true,
                requires_registers: false,
                do_: ClassAction::Direct {
                    pool: "marked_input".into(),
                    slots: SlotsSpec::Fixed(1),
                    mapping: Default::default(),
                    on_exhaustion: Default::default(),
                    start_align: Default::default(),
                },
            }];
            rules.ret_classify = vec![ClassRule {
                do_: ClassAction::Direct {
                    pool: "marked_output".into(),
                    slots: SlotsSpec::Fixed(1),
                    mapping: Default::default(),
                    on_exhaustion: Default::default(),
                    start_align: Default::default(),
                },
                ..rules.classify[0].clone()
            }];
            rules.validate().unwrap();
            let binding = AbiBinding::from_toml("isa='pointer_probe'\nconv='pointer_probe'\n[pools]\nmarked_input=[1]\nmarked_output=[0]\n").unwrap();
            let ty = TyView::int(u32::from(register_bytes), 1);
            let attrs = DeclAttrs {
                inreg: true,
                signext: true,
                ..Default::default()
            };
            let sig = Signature::new(vec![("value".into(), ty.clone())], Some(ty))
                .with_attrs(vec![attrs])
                .with_ret_attrs(attrs);
            let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
            assert_eq!(plan.args[0].place.as_reg().unwrap().index, 1);
            assert!(matches!(plan.ret, forge_abi::RetLoc::Reg { ref reg } if reg.index == 0));
            assert_eq!(
                plan.args[0].place.as_reg().unwrap().class.bits(),
                u16::from(register_bytes) * 8
            );
        }
    }
}

#[test]
fn inreg_cannot_use_plain_fallback_or_collapse_a_group_when_a_rule_is_missing() {
    let target = Target {
        pointer: TyView::ptr(2),
        register_bytes: 8,
    };
    let (rules, binding) = rules(1);
    let attrs = DeclAttrs {
        inreg: true,
        ..Default::default()
    };
    for sig in [
        Signature::new(vec![("x".into(), TyView::int(8, 1))], None).with_attrs(vec![attrs]),
        Signature::new(vec![], Some(TyView::int(8, 1))).with_ret_attrs(attrs),
        Signature::new(vec![], None).with_ret_attrs(attrs),
        Signature::new(vec![("group".into(), TyView::int(16, 1))], None).with_attrs(vec![
            DeclAttrs {
                consecutive: true,
                ..attrs
            },
        ]),
        Signature::new(vec![("result".into(), TyView::ptr(2))], None).with_attrs(vec![DeclAttrs {
            sret: true,
            ..attrs
        }]),
    ] {
        assert!(
            forge_abi::plan_fn(&target, &rules, &binding, &sig, None)
                .unwrap_err()
                .to_string()
                .contains("inreg")
        );
    }
}

struct MarkedHook(std::sync::Mutex<Vec<(forge_abi::ClassDir, bool)>>);
impl forge_abi::AbiHooks for MarkedHook {
    fn classify(
        &self,
        _: &AbiRules,
        _: &TyView,
        dir: forge_abi::ClassDir,
        attrs: &DeclAttrs,
    ) -> Option<ClassAction> {
        self.0.lock().unwrap().push((dir, attrs.inreg));
        attrs.inreg.then(|| ClassAction::Direct {
            pool: "int".into(),
            slots: SlotsSpec::Fixed(1),
            mapping: Default::default(),
            on_exhaustion: Default::default(),
            start_align: Default::default(),
        })
    }
}

#[test]
fn declaration_hooks_receive_parameter_and_return_attributes() {
    let target = Target {
        pointer: TyView::ptr(2),
        register_bytes: 4,
    };
    let (rules, binding) = rules(1);
    let attrs = DeclAttrs {
        inreg: true,
        ..Default::default()
    };
    let hook = MarkedHook(Default::default());
    let signature = Signature::new(
        vec![("x".into(), TyView::int(4, 1))],
        Some(TyView::int(4, 1)),
    )
    .with_attrs(vec![attrs])
    .with_ret_attrs(attrs);
    forge_abi::plan_fn(&target, &rules, &binding, &signature, Some(&hook)).unwrap();
    assert_eq!(
        *hook.0.lock().unwrap(),
        [
            (forge_abi::ClassDir::Ret, true),
            (forge_abi::ClassDir::Param, true)
        ]
    );
}

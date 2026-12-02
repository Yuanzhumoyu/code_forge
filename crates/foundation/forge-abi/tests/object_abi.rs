//! 对象 ABI 声明跨快照保留；任意 ISA 和前端不依赖中央架构分派。
use forge_abi::{AbiBinding, AbiRegistry, builtin};

#[test]
fn arbitrary_object_abi_and_feature_bits_survive_snapshot() {
    let mut registry = AbiRegistry::new();
    registry.insert_rules_toml("name = 'custom'").unwrap();
    registry
        .insert_binding_toml(
            r#"
isa = "external16"
conv = "custom"
pools = {}
[object.elf]
target_abi = "external-float"
flags = 2147483648
feature_flags = { extension = 512, another = 16 }
"#,
        )
        .unwrap();
    let wire = registry.encode_snapshot().unwrap();
    let restored = AbiRegistry::decode_snapshot(&wire).unwrap();
    assert_eq!(restored.encode_snapshot().unwrap(), wire);
    let before = registry.binding("external16", "custom").unwrap();
    let after = restored.binding("external16", "custom").unwrap();
    assert_eq!(before, after);
    assert_eq!(
        after.object["elf"]
            .resolve("external-float", ["extension", "another", "unknown"])
            .unwrap(),
        0x8000_0210
    );
    assert!(after.object["elf"].resolve("soft-float", []).is_err());
    assert!(
        AbiRegistry::decode_snapshot(&wire.replacen("version = 21", "version = 13", 1)).is_err()
    );
}

#[test]
fn both_riscv_pointer_models_declare_their_own_hard_float_identity() {
    let registry = builtin::registry().unwrap();
    for (isa, abi) in [("riscv32", "ilp32d"), ("riscv64", "lp64d")] {
        let declaration = &registry.binding(isa, abi).unwrap().object["elf"];
        assert_eq!(declaration.resolve(abi, []).unwrap(), 4);
        assert_eq!(declaration.resolve(abi, ["zca", "ztso"]).unwrap(), 21);
        assert!(declaration.resolve("ilp32", ["zca"]).is_err());
    }
}

#[test]
fn invalid_object_flags_are_rejected_before_registry_publication() {
    for declaration in [
        "[object.unknown]\ntarget_abi = ''\nflags = 0",
        "[object.coff]\ntarget_abi = ''\nflags = 65536",
        "[object.elf]\ntarget_abi = ' invalid'\nflags = 0",
        "[object.elf]\ntarget_abi = ''\nflags = 4\nfeature_flags = { extension = 4 }",
        "[object.elf]\ntarget_abi = ''\nflags = 0\nfeature_flags = { extension = 1, other = 3 }",
        "[object.elf]\ntarget_abi = ''\nflags = 0\nfeature_flags = { extension = 0 }",
        "[object.elf]\ntarget_abi = ''\nflags = 0\nfeature_flags = { ' ' = 1 }",
        "[object.xcoff]\ntarget_abi = ''\nflags = 0\nfeature_flags = { extension = 65536 }",
    ] {
        let text = format!("isa = 'external'\nconv = 'custom'\npools = {{}}\n{declaration}");
        let binding = AbiBinding::from_toml(&text).unwrap();
        let mut registry = AbiRegistry::new();
        registry.insert_rules_toml("name = 'custom'").unwrap();
        assert!(registry.insert_binding(binding).is_err(), "{text}");
        assert!(registry.binding_names().is_empty());
    }
}

mod common;

#[test]
fn win64_word_sizes_agree_for_named_unnamed_and_returned_records() {
    use forge_abi::{Placement, RetLoc, Signature, TyView};
    let registry = builtin::registry().unwrap();
    let registry = AbiRegistry::decode_snapshot(&registry.encode_snapshot().unwrap()).unwrap();
    let target = common::x86_64();
    for n in 1..=17 {
        let obj = TyView::aggregate(n, 1, vec![]);
        let indirect = !matches!(n, 1 | 2 | 4 | 8);
        let ret = registry
            .plan(&target, "win64", &Signature::new(vec![], Some(obj.clone())))
            .unwrap();
        assert_eq!(
            matches!(ret.ret, RetLoc::Indirect { .. }),
            indirect,
            "ret {n}"
        );
        for prefix in [1, 4] {
            let mut args = vec![("head".into(), TyView::int(8, 8)); prefix];
            args.push(("object".into(), obj.clone()));
            let named = Signature::new(args.clone(), None);
            let anon = Signature::new(args, None).variadic(prefix);
            for sig in [named, anon] {
                let plan = registry.plan(&target, "win64", &sig).unwrap();
                let loc = &plan.args[prefix].place;
                match loc {
                    Placement::Indirect {
                        pointer,
                        copy_offset: Some(_),
                        ..
                    } if indirect => {
                        assert_eq!(pointer.as_reg().is_some(), prefix == 1);
                    }
                    _ if !indirect && prefix == 1 => assert!(loc.as_reg().is_some()),
                    _ if !indirect => assert!(loc.stack_offset().is_some()),
                    _ => panic!("unexpected {n}-byte object: {loc:?}"),
                }
            }
        }
    }
    // IR 的真零宽对象沿用原先不额外传地址的语义；这不声称 C 的空结构大小是零。
    let policy = forge_abi::plan::VaArgPassing::IndirectNonWord { max_bytes: 32 };
    for (bytes, expected) in [(0, false), (16, false), (24, true), (32, false), (64, true)] {
        assert_eq!(policy.is_indirect(bytes), expected);
    }
}

#[test]
fn caller_copy_alignment_is_independent_of_the_pointer_carrier() {
    use forge_abi::{DeclAttrs, Placement, Signature, TyView};
    let registry = builtin::registry().unwrap();
    let target = common::x86_64();
    for (prefix, natural, declared, second) in
        [(2, 1, 1, 16), (3, 1, 1, 16), (2, 32, 1, 32), (3, 1, 32, 32)]
    {
        let mut args = vec![("prefix".into(), TyView::int(8, 8)); prefix];
        args.push(("first".into(), TyView::aggregate(3, 1, vec![])));
        args.push(("second".into(), TyView::aggregate(9, natural, vec![])));
        let mut attrs = vec![DeclAttrs::default(); args.len()];
        attrs[prefix + 1].align = Some(declared);
        let plan = registry
            .plan(
                &target,
                "win64",
                &Signature::new(args, None).with_attrs(attrs),
            )
            .unwrap();
        assert_eq!(plan.stack.caller_copy_min_align, 16);
        // 必须检查第二个副本；区域起点 0 恰好能被任何对齐整除。
        for (i, expected) in [(prefix, 0), (prefix + 1, second)] {
            let Placement::Indirect {
                pointer,
                copy_offset,
            } = &plan.args[i].place
            else {
                panic!()
            };
            assert_eq!(*copy_offset, Some(expected));
            assert_eq!(pointer.as_reg().is_some(), i < 4);
            if let forge_abi::PointerLoc::Stack { size, align, .. } = pointer {
                assert_eq!((*size, *align), (8, 8));
            }
        }
    }
    assert_eq!(
        registry
            .rules("sysv64")
            .unwrap()
            .stack
            .caller_copy_min_align,
        1
    );
    let mut custom = registry.rules("win64").unwrap().clone();
    for invalid in [0, 3] {
        custom.stack.caller_copy_min_align = invalid;
        assert!(custom.validate().is_err());
    }
}

#[test]
fn post_hook_validation_rejects_wrong_copy_floor_and_copy_region() {
    use forge_abi::{AbiError, AbiHooks, AbiPlan, Placement, Signature, TyView};
    struct Damage(u8);
    impl AbiHooks for Damage {
        fn adjust_plan(&self, plan: &mut AbiPlan) {
            if self.0 == 0 {
                // 偏移仍合法；接收方不能把约定下限偷偷降成自然对齐。
                plan.stack.caller_copy_min_align = 1;
            } else {
                let Placement::Indirect { copy_offset, .. } = &mut plan.args[1].place else {
                    panic!()
                };
                // 8 不覆盖前一个 3 字节对象，但违反约定；32 对齐却超出区域末尾。
                *copy_offset = Some(if self.0 == 1 { 8 } else { 32 });
            }
        }
    }
    let target = common::x86_64();
    let signature = Signature::new(
        vec![
            ("a".into(), TyView::aggregate(3, 1, vec![])),
            ("b".into(), TyView::aggregate(9, 1, vec![])),
        ],
        None,
    );
    let mut registry = builtin::registry().unwrap();
    assert!(registry.plan(&target, "win64", &signature).is_ok());
    for mode in 0..3 {
        registry.insert_hooks("win64", std::sync::Arc::new(Damage(mode)));
        assert!(matches!(
            registry.plan(&target, "win64", &signature),
            Err(AbiError::StackLayout { .. })
        ));
    }
}

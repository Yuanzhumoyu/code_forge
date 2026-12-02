//! 快照替换目标目录，不能依赖接收方版本、注册顺序或 Rust 回调。
use forge_abi::rules::VaListDecl;
use forge_abi::{AbiHooks, AbiRegistry, builtin};
use std::sync::Arc;
mod common;

#[test]
fn builtin_data_and_expanded_inheritance_survive_exact_snapshot() {
    let original = builtin::registry().unwrap();
    let encoded = original.encode_snapshot().unwrap();
    let decoded = AbiRegistry::decode_snapshot(&encoded).unwrap();
    assert_eq!(original.conv_names(), decoded.conv_names());
    assert_eq!(original.binding_names(), decoded.binding_names());
    for name in original.conv_names() {
        let source = original.rules(name).unwrap();
        let mut expected = source.clone();
        if let Some(decl) = &source.hidden.va_list {
            assert!(matches!(decl, VaListDecl::Preset(_)));
            expected.hidden.va_list =
                Some(VaListDecl::Shape(Box::new(decl.resolve().unwrap().clone())));
        }
        assert_eq!(Some(&expected), decoded.rules(name));
        assert!(
            !toml::to_string(decoded.rules(name).unwrap())
                .unwrap()
                .contains("parent =")
        );
    }
    for (isa, conv) in original.binding_names() {
        assert_eq!(original.binding(&isa, &conv), decoded.binding(&isa, &conv));
    }
    assert_eq!(decoded.encode_snapshot().unwrap(), encoded);
}

#[test]
fn empty_registry_remains_empty_and_scope_is_supplied_by_request() {
    let empty = AbiRegistry::new();
    let text = empty.encode_snapshot().unwrap();
    assert_eq!(text, "version = 21\nrules = []\nbindings = []\n");
    assert!(
        AbiRegistry::decode_snapshot(&text)
            .unwrap()
            .conv_names()
            .is_empty()
    );
    let registry = builtin::registry().unwrap();
    let plain = registry.encode_snapshot().unwrap();
    let scoped = registry.with_target(
        Some("arbitrary32-vendor-system-env-tail".into()),
        "frontend",
    );
    assert_eq!(scoped.encode_snapshot().unwrap(), plain);
}

#[test]
fn malformed_or_ambiguous_records_are_rejected_before_publication() {
    // 版本错误和内容错误分别验证，合法空注册表不应被当作未来版本的负例。
    let empty = AbiRegistry::new().encode_snapshot().unwrap();
    let (header, records) = empty.split_once('\n').unwrap();
    let version: u32 = header.strip_prefix("version = ").unwrap().parse().unwrap();
    for unsupported in (0..version).chain(version.checked_add(1)) {
        let wire = format!("version = {unsupported}\n{records}");
        let error = AbiRegistry::decode_snapshot(&wire).unwrap_err().to_string();
        assert!(
            error.contains("unsupported ABI snapshot version"),
            "{wire}: {error}"
        );
    }
    for text in [
        "version = 21\nrules = []\nbindings = []\nunknown = 7",
        "version = 21\nbindings = []\n[[rules]]\nname = 'a'\nparent = 'b'",
        "version = 21\nbindings = []\n[[rules]]\nname = 'a'\n[[rules]]\nname = 'a'",
        "version = 21\nrules = []\n[[bindings]]\nisa = 'tiny'\nconv = 'absent'\npools = {}",
        "version = 21\n[[rules]]\nname = 'a'\n[[bindings]]\nisa = 'tiny'\nconv = 'a'\npools = {}\n[[bindings]]\nisa = 'tiny'\nconv = 'a'\npools = {}",
    ] {
        assert!(AbiRegistry::decode_snapshot(text).is_err(), "{text}");
    }
}

#[test]
fn sender_rejects_unknown_presets_and_receiver_rejects_all_preset_references() {
    for name in ["riscv_save_area", "future32_shape"] {
        let snapshot = format!(
            "version = 21\nbindings = []\n[[rules]]\nname = 'custom'\nhidden = {{ va_list = '{name}' }}"
        );
        let error = AbiRegistry::decode_snapshot(&snapshot)
            .unwrap_err()
            .to_string();
        assert!(error.contains("expanded va_list presets"), "{error}");
    }
    let mut registry = AbiRegistry::new();
    registry
        .insert_rules_toml("name = 'custom'\nhidden = { va_list = 'future32_shape' }")
        .unwrap();
    let error = registry.encode_snapshot().unwrap_err().to_string();
    assert!(error.contains("future32_shape"), "{error}");
    assert!(error.contains("cannot resolve"), "{error}");
}

#[test]
fn hooks_cannot_disappear_during_transfer() {
    struct Hook;
    impl AbiHooks for Hook {}
    let mut registry = builtin::registry().unwrap();
    registry.insert_hooks("custom-language", Arc::new(Hook));
    let error = registry.encode_snapshot().unwrap_err().to_string();
    assert!(error.contains("custom-language"), "{error}");
    assert!(error.contains("cannot transfer Rust hooks"), "{error}");
}

#[test]
fn explicit_variadic_alignment_survives_snapshot() {
    let mut original = builtin::registry().unwrap();
    let mut rules = original.rules("lp64d").unwrap().clone();
    let mut shape = rules
        .hidden
        .va_list
        .as_ref()
        .unwrap()
        .resolve()
        .unwrap()
        .clone();
    // 自定义值不能由接收方的同名预置恢复；验证完整读取规则确实被传输。
    shape.int_arg.align = forge_abi::rules::VaArgAlign::Capped { max: 8 };
    shape.int_arg.passing = forge_abi::rules::VaArgPassing::IndirectAbove { bytes: 3 };
    shape.float_arg.passing = forge_abi::rules::VaArgPassing::Indirect;
    // 两类的两个区域刻意采用相反策略，禁止将其中一项当作其余各项的默认值。
    use forge_abi::plan::SlotPlacement::{LeastSignificant, Start};
    shape.int_arg.slot_placement = LeastSignificant;
    shape.int_arg.overflow_placement = Start;
    shape.float_arg.slot_placement = Start;
    shape.float_arg.overflow_placement = LeastSignificant;
    rules.hidden.va_list = Some(forge_abi::rules::VaListDecl::Shape(Box::new(shape)));
    original.insert_rules(rules).unwrap();
    let encoded = original.encode_snapshot().unwrap();
    let decoded = AbiRegistry::decode_snapshot(&encoded).unwrap();
    assert_eq!(original.rules("lp64d"), decoded.rules("lp64d"));
}

#[test]
fn homogeneous_snapshot_retains_nondefault_policy_and_rejects_stale_revision() {
    for (members, threshold) in [(1, 3), (7, 37)] {
        let mut original = AbiRegistry::new();
        let mut rules = forge_abi::AbiRules::from_toml("name = 'external-homogeneous'").unwrap();
        let mut shape = forge_abi::rules::preset_va_shape("aapcs64_struct")
            .unwrap()
            .clone();
        shape.aggregate_arg = Some(forge_abi::rules::VaAggregateDecl::Homogeneous {
            vector_bytes: vec![],
            placement: forge_abi::plan::SlotPlacement::Start,
            max_members: members,
            indirect_above: threshold,
        });
        shape.int_arg.align = forge_abi::rules::VaArgAlign::Capped { max: 32 };
        rules.hidden.va_list = Some(VaListDecl::Shape(Box::new(shape)));
        original.insert_rules(rules.clone()).unwrap();
        let encoded = original.encode_snapshot().unwrap();
        let decoded = AbiRegistry::decode_snapshot(&encoded).unwrap();
        assert_eq!(decoded.rules("external-homogeneous"), Some(&rules));
        assert_eq!(decoded.encode_snapshot().unwrap(), encoded);
        let stale = encoded.replacen("version = 21", "version = 20", 1);
        assert_ne!(stale, encoded);
        assert!(
            AbiRegistry::decode_snapshot(&stale)
                .unwrap_err()
                .to_string()
                .contains("unsupported ABI snapshot version")
        );
    }
    let registry = builtin::registry().unwrap();
    for (convention, revision) in [("sysv64", "forge-sysv64-3"), ("aapcs64", "forge-aapcs64-6")] {
        assert_eq!(
            registry
                .rules(convention)
                .unwrap()
                .revision
                .as_ref()
                .unwrap()
                .as_str(),
            revision
        );
    }
}

#[test]
fn frozen_presets_keep_call_contracts_for_every_builtin_binding() {
    let original = builtin::registry().unwrap();
    let decoded = AbiRegistry::decode_snapshot(&original.encode_snapshot().unwrap()).unwrap();
    for (isa, conv) in original.binding_names() {
        let target = common::target_for(&isa).unwrap();
        for count in [0, 1, 7, 9] {
            let signature = forge_abi::Signature::new(
                (0..count)
                    .map(|i| (format!("p{i}"), forge_abi::TyView::int(8, 8)))
                    .collect(),
                None,
            )
            .variadic(count);
            let before = original.plan(&target, &conv, &signature).unwrap();
            let after = decoded.plan(&target, &conv, &signature).unwrap();
            assert!(before.same_call_contract(&after), "{isa}/{conv}/{count}");
            assert!(after.va_area.as_ref().unwrap().shape.is_none());
        }
    }
}

#[test]
fn explicit_shapes_preserve_independent_pointer_cursor_and_slot_widths() {
    for pointer in [1, 2, 4, 8, 16] {
        for cursor in [1, 2, 4, 8] {
            for slot in [1, 2, 4, 8, 16, 32] {
                let mut rules = forge_abi::AbiRules::from_toml("name = 'external-layout'").unwrap();
                let mut shape = forge_abi::rules::preset_va_shape("sysv_reg_save")
                    .unwrap()
                    .clone();
                shape.size = 2 * cursor + 2 * pointer;
                shape.align = 1;
                for (field, (offset, size)) in shape.fields.iter_mut().zip([
                    (0, cursor),
                    (cursor, cursor),
                    (2 * cursor, pointer),
                    (2 * cursor + pointer, pointer),
                ]) {
                    field.offset = offset;
                    field.size = size;
                }
                shape.save.as_mut().unwrap().int_slot = slot;
                shape.int_arg.align = forge_abi::rules::VaArgAlign::Capped { max: slot };
                rules.hidden.va_list = Some(VaListDecl::Shape(Box::new(shape)));
                let mut source = AbiRegistry::new();
                source.insert_rules(rules.clone()).unwrap();
                let wire = source.encode_snapshot().unwrap();
                let target = AbiRegistry::decode_snapshot(&wire).unwrap();
                assert_eq!(target.rules("external-layout"), Some(&rules));
                assert_eq!(target.encode_snapshot().unwrap(), wire);
            }
        }
    }
}

#[test]
fn removed_linear_fields_cannot_silently_change_the_representation() {
    for stale in [
        "scalar_align = 8",
        "indirect = true",
        "indirect_size_gt = 8",
    ] {
        let text = format!("cursor = 'area'\n{stale}\n");
        assert!(toml::from_str::<forge_abi::rules::VaArgDecl>(&text).is_err());
    }
    for stale in ["indirect = true", "indirect_size_gt = 8"] {
        let text = format!("[linear]\nrule = {{ cursor = 'area' }}\n{stale}\n");
        assert!(toml::from_str::<forge_abi::rules::VaAggregateDecl>(&text).is_err());
    }
}

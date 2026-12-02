//! 精确版本身份与物理布局分别验证；不靠 ISA 名称或版本排序判断兼容。
mod common;
use forge_abi::{AbiHooks, AbiPlan, AbiRegistry, AbiRevision, Signature, TyView};
use std::sync::Arc;

#[test]
fn same_register_plan_requires_the_same_declared_revision() {
    for conv in ["win64", "sysv64", "aapcs64", "lp64d"] {
        let target = match conv {
            "win64" | "sysv64" => common::x86_64(),
            "aapcs64" => common::arm64_with_fpr(),
            _ => common::riscv64(),
        };
        for bytes in [1, 2, 4, 8] {
            let signature = Signature::new(
                vec![("value".into(), TyView::int(bytes, bytes))],
                Some(TyView::int(bytes, bytes)),
            );
            let original = forge_abi::builtin::registry().unwrap();
            let before = original.plan(&target, conv, &signature).unwrap();
            for revision in [
                None,
                Some(AbiRevision::new("external-2026.11+abi2").unwrap()),
            ] {
                let mut changed = original.clone();
                let mut rules = changed.rules(conv).unwrap().clone();
                rules.revision = revision.clone();
                changed.insert_rules(rules).unwrap();
                let after = changed.plan(&target, conv, &signature).unwrap();
                assert_eq!(before.args, after.args);
                assert_eq!(before.ret, after.ret);
                assert!(!before.same_call_contract(&after));
                assert!(!after.same_call_contract(&before));
                let decoded =
                    AbiRegistry::decode_snapshot(&changed.encode_snapshot().unwrap()).unwrap();
                let transported = decoded.plan(&target, conv, &signature).unwrap();
                assert_eq!(transported.revision, revision);
                assert!(after.same_call_contract(&transported));
            }
        }
    }
}

#[test]
fn revision_tokens_are_exact_and_invalid_tokens_are_rejected() {
    for value in ["", " ", " v1", "v1 ", "v\n1", "v\t1", "v\u{0000}1"] {
        assert!(AbiRevision::new(value).is_err());
    }
    for value in ["规范-二", "2026-11-09", "v0", "toolchain+vendor:1"] {
        let revision = AbiRevision::new(value).unwrap();
        assert_eq!(revision.as_str(), value);
        let text = format!("name = 'local'\nrevision = '{value}'");
        assert_eq!(
            forge_abi::AbiRules::from_toml(&text).unwrap().revision,
            Some(revision)
        );
    }
    assert_ne!(
        AbiRevision::new("v1").unwrap(),
        AbiRevision::new("V1").unwrap()
    );
    assert!(forge_abi::AbiRules::from_toml("name = 'local'\nrevision = ''").is_err());
}

#[test]
fn child_identity_is_local_and_aliases_preserve_the_resolved_revision() {
    let mut registry = forge_abi::builtin::registry().unwrap();
    registry
        .insert_rules_toml("name = 'child'\nparent = 'lp64d'")
        .unwrap();
    assert_eq!(registry.rules("child").unwrap().revision, None);
    registry
        .insert_rules_toml("name = 'child'\nparent = 'lp64d'\nrevision = 'child-1'")
        .unwrap();
    assert_eq!(
        registry
            .rules("child")
            .unwrap()
            .revision
            .as_ref()
            .unwrap()
            .as_str(),
        "child-1"
    );
    let sig = Signature::new(vec![], None);
    let target = common::riscv64();
    let alias = registry.plan(&target, "c", &sig).unwrap();
    let canonical = registry.plan(&target, "lp64d", &sig).unwrap();
    assert!(alias.same_call_contract(&canonical));
}

#[test]
fn hooks_cannot_erase_or_replace_the_selected_identity() {
    struct Hook(bool);
    impl AbiHooks for Hook {
        fn adjust_plan(&self, plan: &mut AbiPlan) {
            if self.0 {
                plan.conv = "other".into();
            } else {
                plan.revision = None;
            }
        }
    }
    for rename in [false, true] {
        let mut registry = forge_abi::builtin::registry().unwrap();
        registry.insert_hooks("lp64d", Arc::new(Hook(rename)));
        let error = registry
            .plan(&common::riscv64(), "lp64d", &Signature::new(vec![], None))
            .unwrap_err();
        assert!(
            error.to_string().contains("identity or revision"),
            "{error}"
        );
    }
}

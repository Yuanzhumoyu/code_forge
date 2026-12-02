//! 新后端必须能完整覆写约定；显式默认值、空表和清除均不能被当成继承。
use forge_abi::rules::{HiddenRules, StackRules, TailCallRules};
use forge_abi::{AbiRegistry, AbiRules, AbiRulesDecl, OptionalRule, PositionRule};

const PARENT: &str = r#"
name = 'parent'
revision = 'parent-2'
aliases = ['parent_alias']
note = 'local parent documentation'
position = 'by_position'
return_position = 'by_position'
int_pool = 'custom_int'
float_pool = 'custom_float'
vector_pool = 'custom_vector'
stack_align = 32
red_zone = 128
shadow_bytes = 32
stack = { slot_bytes = 4, first_offset_slots = 7, right_to_left = true }
classify = [{ when = { kind = 'int' }, do = 'ignore' }]
ret_classify = [{ when = { kind = 'float' }, do = 'ignore' }]
variadic_classify = [{ when = { kind = 'ptr' }, do = 'ignore' }]
fallback = 'ignore'
callee_saved = { pools = ['saved'], includes_fp = true, includes_link = true }
callee_pop = 'sum_stack_args'
hidden = { sret = [{ input={kind='fixed',pool= 'sret', slot = 3 } }], context_pool = 'context' }
extensions = { widen_to_bits = 32, callee_ignores_upper_bits = true }
variadic_stack_only = true
tail_calls = { allowed = true, must_match_stack = false }
"#;

fn registry() -> AbiRegistry {
    let mut registry = AbiRegistry::new();
    registry.insert_rules_toml(PARENT).unwrap();
    registry
}

#[test]
fn omitted_fields_inherit_but_identity_and_documentation_are_local() {
    let mut registry = registry();
    registry
        .insert_rules_toml("name = 'child'\nparent = 'parent'")
        .unwrap();
    let mut expected = registry.rules("parent").unwrap().clone();
    expected.name = "child".into();
    expected.revision = None;
    expected.aliases.clear();
    expected.note = None;
    assert_eq!(registry.rules("child"), Some(&expected));
}

#[test]
fn explicit_defaults_empty_tables_and_lists_replace_all_parent_fields() {
    let mut registry = registry();
    registry
        .insert_rules_toml(
            r#"
name = 'child'
parent = 'parent'
position = 'by_class'
return_position = { clear = true }
int_pool = 'int'
float_pool = 'float'
vector_pool = { clear = true }
stack_align = 16
red_zone = { clear = true }
shadow_bytes = 0
stack = {}
classify = []
ret_classify = []
variadic_classify = []
fallback = { stack = {} }
callee_saved = {}
callee_pop = 'none'
hidden = {}
extensions = {}
variadic_stack_only = false
tail_calls = {}
"#,
        )
        .unwrap();
    assert_eq!(
        registry.rules("child"),
        Some(&AbiRules::from_toml("name = 'child'").unwrap())
    );
}

#[test]
fn partial_tables_replace_whole_fields_and_defaults_agree() {
    let mut registry = registry();
    registry
        .insert_rules_toml(
            r#"
name = 'child'
parent = 'parent'
stack = { slot_bytes = 2 }
hidden = { context_pool = 'own' }
tail_calls = { allowed = true }
"#,
        )
        .unwrap();
    let child = registry.rules("child").unwrap();
    assert_eq!(
        child.stack,
        StackRules {
            slot_bytes: 2,
            ..Default::default()
        }
    );
    assert_eq!(
        child.hidden,
        HiddenRules {
            context_pool: Some("own".into()),
            ..Default::default()
        }
    );
    assert_eq!(
        child.tail_calls,
        TailCallRules {
            allowed: true,
            ..Default::default()
        }
    );
    assert_eq!(
        AbiRules::from_toml("name = 'empty'\ntail_calls = {}")
            .unwrap()
            .tail_calls,
        TailCallRules::default()
    );
}

#[test]
fn optional_values_can_be_replaced_or_cleared_and_survive_declaration_roundtrip() {
    let mut registry = registry();
    let declaration = AbiRulesDecl::from_toml(
        r#"
name = 'child'
parent = 'parent'
return_position = 'by_class'
vector_pool = { clear = true }
red_zone = 0
"#,
    )
    .unwrap();
    let encoded = toml::to_string(&declaration).unwrap();
    let decoded = AbiRulesDecl::from_toml(&encoded).unwrap();
    assert_eq!(decoded, declaration);
    registry.insert_rules_decl(decoded).unwrap();
    let child = registry.rules("child").unwrap();
    assert_eq!(child.return_position, Some(PositionRule::ByClass));
    assert_eq!(child.vector_pool, None);
    assert_eq!(child.red_zone, Some(0));
    assert_eq!(child.shadow_bytes, 32);
}

#[test]
fn malformed_clear_directives_and_unknown_fields_are_rejected() {
    for field in ["return_position", "vector_pool", "red_zone"] {
        for value in ["{ clear = false }", "{}", "{ clear = true, typo = 1 }"] {
            let text = format!("name = 'child'\n{field} = {value}");
            assert!(AbiRulesDecl::from_toml(&text).is_err(), "{text}");
        }
    }
    assert!(AbiRulesDecl::from_toml("name = 'x'\nshadow_byets = 0").is_err());
    assert!(AbiRules::from_toml("name = 'x'\nparent = 'parent'").is_err());
}

#[test]
fn programmatic_declarations_and_complete_rule_edits_have_unambiguous_semantics() {
    let mut registry = registry();
    let mut declaration = AbiRulesDecl::from_toml("name = 'child'\nparent = 'parent'").unwrap();
    declaration.shadow_bytes = Some(0);
    declaration.variadic_stack_only = Some(false);
    declaration.vector_pool = Some(OptionalRule::Clear);
    registry.insert_rules_decl(declaration).unwrap();
    let mut child = registry.rules("child").unwrap().clone();
    assert_eq!(child.shadow_bytes, 0);
    assert!(!child.variadic_stack_only);
    assert_eq!(child.vector_pool, None);
    child.stack_align = 16;
    child.hidden = HiddenRules::default();
    registry.insert_rules(child.clone()).unwrap();
    assert_eq!(registry.rules("child"), Some(&child));
}

#[test]
fn chained_inheritance_and_snapshot_preserve_explicit_resets() {
    let mut registry = registry();
    registry
        .insert_rules_toml("name = 'child'\nparent = 'parent'\nshadow_bytes = 0\nhidden = {}")
        .unwrap();
    registry
        .insert_rules_toml("name = 'grandchild'\nparent = 'child'\nvariadic_stack_only = false")
        .unwrap();
    let before = registry.rules("grandchild").unwrap();
    assert_eq!(before.shadow_bytes, 0);
    assert_eq!(before.hidden, HiddenRules::default());
    assert!(!before.variadic_stack_only);
    let snapshot = registry.encode_snapshot().unwrap();
    let decoded = AbiRegistry::decode_snapshot(&snapshot).unwrap();
    assert_eq!(decoded.rules("grandchild"), Some(before));
    assert!(!snapshot.contains("parent ="));
    assert!(!snapshot.contains("clear ="));
}

#[test]
fn validation_uses_resolved_layout_and_failed_insertions_are_atomic() {
    let mut registry = registry();
    // 4 字节 shadow 对父规则的 4 字节槽合法；未继承时默认 8 字节槽会误拒绝。
    registry
        .insert_rules_toml("name = 'child'\nparent = 'parent'\nshadow_bytes = 4")
        .unwrap();
    let before = registry.encode_snapshot().unwrap();
    for source in [
        "name = 'child'\nparent = 'absent'",
        // 原声明默认 shadow=0 合法，但继承后的 shadow=4 不整除新槽宽 8。
        "name = 'child'\nparent = 'child'\nstack = { slot_bytes = 8 }",
        "name = 'new'\nparent = 'child'\nstack = { slot_bytes = 8 }",
    ] {
        assert!(registry.insert_rules_toml(source).is_err(), "{source}");
        assert_eq!(registry.encode_snapshot().unwrap(), before);
    }
    assert!(
        registry
            .prepare_extension(
                "name = 'new'\nparent = 'child'\nstack = { slot_bytes = 8 }",
                ""
            )
            .is_err()
    );
    assert_eq!(registry.encode_snapshot().unwrap(), before);
}

#[test]
fn resolver_checks_parent_identity() {
    let parent = AbiRules::from_toml(PARENT).unwrap();
    let declaration = AbiRulesDecl::from_toml("name = 'child'\nparent = 'other'").unwrap();
    assert!(declaration.clone().resolve(Some(&parent)).is_err());
    assert!(declaration.resolve(None).is_err());
    let independent = AbiRulesDecl::from_toml("name = 'independent'").unwrap();
    assert!(independent.clone().resolve(Some(&parent)).is_err());
    assert!(independent.resolve(None).is_ok());
}

#[test]
fn alignment_alone_is_a_valid_classification_predicate() {
    let mut registry = AbiRegistry::new();
    registry
        .insert_rules_toml(
            "name = 'aligned'\nclassify = [{ when = { align_gt = 2 }, do = { stack = {} } }]",
        )
        .unwrap();
}

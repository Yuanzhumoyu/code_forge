use super::*;
use forge_abi::{AbiHooks, AbiPlan, Placement, RegRef};
use std::sync::Arc;

#[test]
fn missing_marked_strategy_cannot_borrow_a_plain_slot_or_ordinary_classification() {
    let mut rules = rules("sret=[{input={kind='fixed',pool='user'}}]");
    let mut ordinary = rules.classify[0].clone();
    ordinary.inreg = true;
    rules.classify.insert(0, ordinary);
    let target = Target::new(2, RegClass::GPR(64));
    let binding = binding("user=[0,1,2]");
    let error = forge_abi::plan_fn(
        &target,
        &rules,
        &binding,
        &signature(&target, 2, true),
        None,
    )
    .unwrap_err();
    assert!(error.to_string().contains("hidden.sret"), "{error}");
    assert!(error.to_string().contains("inreg=true"), "{error}");
}

#[test]
fn pointer_width_and_writable_view_are_validated_for_input_and_echo() {
    for echo in [false, true] {
        let hidden = if echo {
            "sret=[{inreg=true,input={kind='fixed',pool='input'},echo={pool='invalid'}}]"
        } else {
            "sret=[{inreg=true,input={kind='fixed',pool='invalid'}}]"
        };
        let rules = rules(hidden);
        for invalid in ["narrow", "fixed", "absent"] {
            let mut target = Target::new(3, RegClass::GPR(64));
            let mut binding = binding("user=[0,1,2]\ninput=[3]\ninvalid=[4]");
            match invalid {
                "narrow" => target.classes[4] = RegClass::GPR(23),
                "fixed" => target.pinned = Some(4),
                "absent" => {
                    binding.pools.get_mut("invalid").unwrap().clear();
                }
                _ => unreachable!(),
            }
            let result = forge_abi::plan_fn(
                &target,
                &rules,
                &binding,
                &signature(&target, 1, true),
                None,
            );
            assert!(result.is_err(), "echo={echo}, {invalid}");
        }
    }
    let rules = rules("sret=[{inreg=true,input={kind='fixed',pool='input'}}]");
    let binding = binding("user=[0,1,2]\ninput=[3]");
    let target = Target::new(3, RegClass::GPR(64));
    let mut sig = signature(&target, 0, true);
    sig.params[0].1 = TyView::ptr(2);
    let error = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap_err();
    assert!(
        error.to_string().contains("大小与目标布局不一致"),
        "{error}"
    );
}

#[test]
fn hidden_alias_conflicts_are_rejected_for_explicit_and_implicit_addresses() {
    for context in [false, true] {
        let extra = if context {
            "context_pool='other'"
        } else {
            "va_list='win64_stack'\nvariadic=[{pool='other',carrier={integer={bits=8}},value={kind='constant',bytes=[0]}}]"
        };
        let rules = rules(&format!(
            "sret=[{{input={{kind='fixed',pool='input'}}}},{{inreg=true,input={{kind='fixed',pool='input'}}}}]\n{extra}"
        ));
        let binding = binding("user=[0,1,2]\ninput=[3]\nother=[4]");
        let mut target = Target::new(2, RegClass::GPR(64));
        // Different encoding and directory identity, same underlying storage.
        target.resources[4] = target.resources[3];
        target.classes[4] = RegClass::GPR(8);
        for explicit in [false, true] {
            let mut sig = if explicit {
                signature(&target, 1, true)
            } else {
                Signature::new(vec![], Some(TyView::aggregate(20, 1, vec![])))
            };
            if !context {
                let fixed = sig.params.len();
                sig = sig.variadic(fixed);
            }
            let error = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap_err();
            assert!(
                error.to_string().contains("冲突"),
                "explicit={explicit}, context={context}: {error}"
            );
        }
    }
}

#[derive(Clone, Copy)]
enum Change {
    User,
    ContextAlias,
    ContextMissing,
    DropEcho,
    NarrowEcho,
    SavedEcho,
}
struct Adjust {
    change: Change,
    reg: RegRef,
}
impl AbiHooks for Adjust {
    fn adjust_plan(&self, plan: &mut AbiPlan) {
        match self.change {
            Change::User => {
                plan.args[0].place = Placement::Reg {
                    reg: self.reg.clone(),
                    ext: Default::default(),
                    purpose: Default::default(),
                }
            }
            Change::ContextAlias | Change::ContextMissing => {
                plan.hidden.context = Some(self.reg.clone())
            }
            Change::DropEcho => plan.hidden.sret_echo = None,
            Change::NarrowEcho => plan.hidden.sret_echo = Some(self.reg.clone()),
            Change::SavedEcho => plan
                .callee_saved
                .regs
                .push(plan.hidden.sret_echo.clone().unwrap()),
        }
    }
}

#[test]
fn hooks_cannot_introduce_alias_conflicts_invalid_views_or_lose_required_echo() {
    for change in [
        Change::User,
        Change::ContextAlias,
        Change::ContextMissing,
        Change::DropEcho,
        Change::NarrowEcho,
        Change::SavedEcho,
    ] {
        let rules =
            rules("sret=[{inreg=true,input={kind='fixed',pool='input'},echo={pool='reply'}}]");
        let binding = binding("user=[0,1,2]\ninput=[3]\nreply=[5]");
        let mut target = Target::new(2, RegClass::GPR(64));
        target.resources[4] = target.resources[3];
        target.classes[4] = RegClass::GPR(8);
        let reg = if matches!(change, Change::ContextMissing) {
            RegRef::new(999, 999, RegClass::GPR(64), "missing")
        } else {
            RegRef::new(4, target.reg_slot(4), target.reg_class(4), "r4")
        };
        let mut registry = AbiRegistry::new();
        registry.insert_rules(rules).unwrap();
        registry.insert_binding(binding).unwrap();
        registry.insert_hooks("hidden", Arc::new(Adjust { change, reg }));
        assert!(
            registry
                .plan(&target, "hidden", &signature(&target, 2, true))
                .is_err()
        );
    }
}

#[test]
fn removed_fields_and_invalid_declarations_are_rejected_at_load_time() {
    for hidden in [
        "sret_pool='user'",
        "sret_slot=1",
        "sret_echo_pool='user'",
        "sret_echo_slot=1",
        "sret=[{input={kind='fixed',pool=''}}]",
        "sret=[{input={kind='fixed',pool='user'},echo={pool=' '}}]",
        "sret=[{input={kind='fixed',pool='user'},when={kind='unknown'}}]",
        "sret=[{input={kind='fixed',pool='user'},when={fields=[]}}]",
        "sret=[{input={kind='fixed',pool='user',register=1}}]",
    ] {
        assert!(
            AbiRegistry::new()
                .insert_rules_toml(&format!("name='invalid'\n[hidden]\n{hidden}"))
                .is_err(),
            "{hidden}"
        );
    }
}

//! 隐藏地址规则独立于 ISA、参数顺序、物理文件和指针宽度。
use forge_abi::{
    AbiBinding, AbiRegistry, AbiRules, AbiTarget, DeclAttrs, RetLoc, Signature, TyKind, TyView,
};
use forge_ir::{PReg, RegClass, RegRegion, RegStorage, RegTopology};

#[path = "hidden_sret_declarations/validation.rs"]
mod validation;

struct Target {
    pointer_bytes: u32,
    classes: [RegClass; 6],
    resources: [u32; 6],
    pinned: Option<u32>,
}

impl Target {
    fn new(pointer_bytes: u32, class: RegClass) -> Self {
        Self {
            pointer_bytes,
            classes: [class; 6],
            resources: [0, 1, 2, 3, 4, 5],
            pinned: None,
        }
    }
}

impl AbiTarget for Target {
    fn isa_name(&self) -> &str {
        "hidden_pointer_probe"
    }
    fn pointer_layout(&self) -> TyView {
        TyView::new(
            self.pointer_bytes,
            self.pointer_bytes.next_power_of_two(),
            TyKind::Ptr,
        )
    }
    fn reg_count(&self) -> u32 {
        6
    }
    fn reg_class(&self, index: u32) -> RegClass {
        self.classes[index as usize]
    }
    fn reg_slot(&self, index: u32) -> u32 {
        5 + index * 7
    }
    fn reg_name(&self, index: u32) -> Option<String> {
        (index < 6).then(|| format!("r{index}"))
    }
    fn reg_index(&self, name: &str) -> Option<u32> {
        name.strip_prefix('r')?
            .parse()
            .ok()
            .filter(|&index| index < 6)
    }
    fn pinned(&self, index: u32) -> bool {
        self.pinned == Some(index)
    }
    fn allocatable(&self) -> Vec<u32> {
        (0..6).filter(|&index| !self.pinned(index)).collect()
    }
    fn register_topology(&self) -> RegTopology {
        RegTopology::new((0..6).map(|index| {
            let class = self.reg_class(index);
            let region = RegRegion::new(self.resources[index as usize], 0, u32::from(class.bits()));
            (
                PReg::new(self.reg_slot(index), class),
                RegStorage::new(region, region),
            )
        }))
        .unwrap()
    }
}

fn rules(hidden: &str) -> AbiRules {
    AbiRules::from_toml(&format!(r#"
name = 'hidden'
stack_align = 1
stack = {{ slot_bytes = 1, first_offset_slots = 0 }}
classify = [{{ when = {{ kind = 'scalar' }}, do = {{ direct = {{ pool = 'user' }} }} }}]
ret_classify = [
    {{ when = {{ kind = 'aggregate' }}, do = {{ indirect = {{ via = 'hidden_sret' }} }} }},
    {{ inreg = true, when = {{ kind = 'aggregate' }}, do = {{ indirect = {{ via = 'hidden_sret' }} }} }},
]
[hidden]
{hidden}
"#)).unwrap()
}

fn binding(pools: &str) -> AbiBinding {
    AbiBinding::from_toml(&format!(
        "isa='hidden_pointer_probe'\nconv='hidden'\n[pools]\n{pools}"
    ))
    .unwrap()
}

fn signature(target: &Target, position: usize, inreg: bool) -> Signature {
    let mut params = vec![
        ("a".into(), TyView::int(1, 1)),
        ("b".into(), TyView::int(1, 1)),
    ];
    params.insert(position, ("output".into(), target.pointer_layout()));
    let mut attrs = vec![DeclAttrs::default(); params.len()];
    attrs[position] = DeclAttrs {
        sret: true,
        inreg,
        ..Default::default()
    };
    Signature::new(params, None).with_attrs(attrs)
}

#[test]
fn marked_and_plain_addresses_reserve_slots_before_any_parameter_position() {
    let rules = rules(
        "sret=[{input={kind='fixed',pool='user'},echo={pool='reply'}},{inreg=true,input={kind='fixed',pool='marked',slot=1}}]",
    );
    let binding = binding("user=[0,1,2,3]\nmarked=[4,1]\nreply=[2]");
    for pointer_bytes in [1, 2, 3, 4, 8, 16] {
        for class in [
            RegClass::GPR(128),
            RegClass::FPR(256),
            RegClass::VEC(512),
            RegClass::KReg(129),
        ] {
            let target = Target::new(pointer_bytes, class);
            for position in 0..3 {
                for inreg in [false, true] {
                    let sig = signature(&target, position, inreg);
                    let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
                    let hidden = plan
                        .hidden
                        .sret
                        .as_ref()
                        .and_then(forge_abi::PointerLoc::as_reg)
                        .unwrap();
                    assert_eq!(hidden.index, u32::from(inreg));
                    assert_eq!(hidden.slot, target.reg_slot(hidden.index));
                    assert_eq!(hidden.class, class);
                    assert_eq!(plan.args[position].place.as_reg(), Some(hidden));
                    assert_eq!(
                        plan.hidden.sret_echo.as_ref().map(|reg| reg.index),
                        (!inreg).then_some(2)
                    );
                    assert_eq!(plan.ret, RetLoc::Void);
                    // Echo overlaps a normal input but must not advance its cursor.
                    let users = plan
                        .args
                        .iter()
                        .filter(|arg| arg.index != Some(position))
                        .map(|arg| arg.place.as_reg().unwrap().index)
                        .collect::<Vec<_>>();
                    assert_eq!(users, if inreg { vec![0, 2] } else { vec![1, 2] });
                }
            }
        }
    }
}

#[test]
fn ordered_predicates_match_pointer_layout_and_never_fall_through_after_selection() {
    let mut rules = rules(
        "sret=[{inreg=true,when={size_le=4},input={kind='fixed',pool='small'}},{inreg=true,input={kind='fixed',pool='large'}}]",
    );
    let binding = binding("user=[0,1,2]\nsmall=[3]\nlarge=[4]");
    for pointer_bytes in [1, 2, 3, 4, 8, 16] {
        for bits in [128, 512] {
            let target = Target::new(pointer_bytes, RegClass::GPR(bits));
            let sig = signature(&target, 1, true);
            let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
            assert_eq!(
                plan.hidden
                    .sret
                    .as_ref()
                    .and_then(forge_abi::PointerLoc::as_reg)
                    .unwrap()
                    .index,
                if pointer_bytes <= 4 { 3 } else { 4 }
            );
        }
    }
    let forge_abi::SretInput::Fixed(input) = &mut rules.hidden.sret[0].input else {
        panic!("fixed fixture");
    };
    input.slot = 99;
    let target = Target::new(2, RegClass::GPR(64));
    let error = forge_abi::plan_fn(
        &target,
        &rules,
        &binding,
        &signature(&target, 0, true),
        None,
    )
    .unwrap_err();
    assert!(error.to_string().contains("没有第 99 个槽"), "{error}");
}

#[test]
fn implicit_addresses_use_pointer_defaults_instead_of_result_inreg_or_object_size() {
    let rules = rules(
        "sret=[{when={size_le=4},input={kind='fixed',pool='small'}},{input={kind='fixed',pool='large'}},{inreg=true,input={kind='fixed',pool='marked'}}]",
    );
    let binding = binding("user=[0,1]\nsmall=[2]\nlarge=[3]\nmarked=[4]");
    for pointer_bytes in [2, 8, 16] {
        let target = Target::new(pointer_bytes, RegClass::GPR(128));
        for object_bytes in [1, 256] {
            for inreg in [false, true] {
                let sig = Signature::new(vec![], Some(TyView::aggregate(object_bytes, 1, vec![])))
                    .with_ret_attrs(DeclAttrs {
                        inreg,
                        ..Default::default()
                    });
                let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
                assert_eq!(
                    plan.hidden
                        .sret
                        .as_ref()
                        .and_then(forge_abi::PointerLoc::as_reg)
                        .unwrap()
                        .index,
                    if pointer_bytes <= 4 { 2 } else { 3 }
                );
                assert!(matches!(plan.ret, RetLoc::Indirect {size, ..} if size == object_bytes));
            }
        }
    }
}

#[test]
fn declarations_survive_inheritance_and_snapshot_and_can_be_cleared_explicitly() {
    let rules = rules(
        "sret=[{input={kind='fixed',pool='user'}},{inreg=true,when={size_gt=1,align_gt=1},input={kind='fixed',pool='marked',slot=1},echo={pool='reply',slot=1}}]",
    );
    let binding = binding("user=[0,1,2]\nmarked=[4,3]\nreply=[0,5]");
    let mut registry = AbiRegistry::new();
    registry.insert_rules(rules.clone()).unwrap();
    registry
        .insert_rules_toml("name='child'\nparent='hidden'")
        .unwrap();
    registry
        .insert_rules_toml("name='cleared'\nparent='hidden'\n[hidden]\nsret=[]")
        .unwrap();
    for name in ["hidden", "child", "cleared"] {
        registry
            .insert_binding(AbiBinding {
                conv: name.into(),
                ..binding.clone()
            })
            .unwrap();
    }
    let encoded = registry.encode_snapshot().unwrap();
    assert!(encoded.starts_with("version = 21\n"));
    let restored = AbiRegistry::decode_snapshot(&encoded).unwrap();
    let target = Target::new(3, RegClass::GPR(64));
    for registry in [&registry, &restored] {
        assert_eq!(registry.rules("hidden"), Some(&rules));
        assert_eq!(registry.rules("child").unwrap().hidden, rules.hidden);
        for name in ["hidden", "child"] {
            let plan = registry
                .plan(&target, name, &signature(&target, 2, true))
                .unwrap();
            assert_eq!(
                plan.hidden
                    .sret
                    .as_ref()
                    .and_then(forge_abi::PointerLoc::as_reg)
                    .unwrap()
                    .index,
                3
            );
            assert_eq!(plan.hidden.sret_echo.unwrap().index, 5);
        }
        assert!(
            registry
                .plan(&target, "cleared", &signature(&target, 0, false))
                .is_err()
        );
    }
    for old in 1..19 {
        assert!(
            AbiRegistry::decode_snapshot(&encoded.replacen(
                "version = 21",
                &format!("version = {old}"),
                1
            ))
            .is_err()
        );
    }
}

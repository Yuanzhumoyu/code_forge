//! InReg 是约定声明：池、字段映射与资源条件不能从 ISA 或属性名字推断。
use forge_abi::{
    AbiBinding, AbiRegistry, AbiRules, AbiTarget, DeclAttrs, Placement, RetLoc, Signature, TyField,
    TyView,
};
use forge_ir::{PReg, RegClass, RegRegion, RegStorage, RegTopology, ir::types::FloatFmt};

struct Target {
    pointer_bytes: u32,
    classes: [RegClass; 4],
}

impl AbiTarget for Target {
    fn isa_name(&self) -> &str {
        "declaration_probe"
    }
    fn pointer_layout(&self) -> TyView {
        TyView::ptr(self.pointer_bytes)
    }
    fn reg_count(&self) -> u32 {
        4
    }
    fn reg_class(&self, i: u32) -> RegClass {
        self.classes[i as usize]
    }
    fn reg_slot(&self, i: u32) -> u32 {
        i
    }
    fn reg_name(&self, i: u32) -> Option<String> {
        (i < 4).then(|| format!("r{i}"))
    }
    fn reg_index(&self, name: &str) -> Option<u32> {
        name.strip_prefix('r')?.parse().ok().filter(|&i| i < 4)
    }
    fn pinned(&self, _: u32) -> bool {
        false
    }
    fn allocatable(&self) -> Vec<u32> {
        (0..4).collect()
    }
    fn register_topology(&self) -> RegTopology {
        RegTopology::new((0..4).map(|i| {
            let class = self.reg_class(i);
            let region = RegRegion::new(i, 0, u32::from(class.bits()));
            (PReg::new(i, class), RegStorage::new(region, region))
        }))
        .unwrap()
    }
}

const MARKED: DeclAttrs = DeclAttrs {
    inreg: true,
    byval: false,
    sret: false,
    consecutive: false,
    zeroext: false,
    signext: false,
    align: None,
};

fn rules(classify: &str, returns: &str) -> AbiRules {
    AbiRules::from_toml(&format!(
        "name='decl'\nstack_align=1\nclassify=[{classify}]\nret_classify=[{returns}]\nfallback={{ stack={{}} }}"
    )).unwrap()
}

fn binding(pools: &str) -> AbiBinding {
    AbiBinding::from_toml(&format!(
        "isa='declaration_probe'\nconv='decl'\n[pools]\n{pools}"
    ))
    .unwrap()
}

#[test]
fn inreg_float_parameters_and_returns_use_declared_floating_pools() {
    let rules = rules(
        "{ inreg=true, when={kind='float'}, do={direct={pool='marked_input'}} }",
        "{ inreg=true, when={kind='float'}, do={direct={pool='marked_output'}} }",
    );
    let binding = binding("marked_input=[2]\nmarked_output=[3]");
    for pointer_bytes in [1, 2, 4, 8, 16] {
        for (format, bytes) in [(FloatFmt::F32, 4), (FloatFmt::F64, 8)] {
            for register_bits in [64, 128, 256] {
                let target = Target {
                    pointer_bytes,
                    classes: [
                        RegClass::GPR(8),
                        RegClass::GPR(128),
                        RegClass::FPR(register_bits),
                        RegClass::FPR(register_bits),
                    ],
                };
                let ty = TyView::float(format, bytes, bytes);
                let signature = Signature::new(vec![("value".into(), ty.clone())], Some(ty))
                    .with_attrs(vec![MARKED])
                    .with_ret_attrs(MARKED);
                let plan = forge_abi::plan_fn(&target, &rules, &binding, &signature, None).unwrap();
                let argument = plan.args[0].place.as_reg().unwrap();
                assert_eq!(
                    (argument.index, argument.class),
                    (2, RegClass::FPR(register_bits))
                );
                assert!(matches!(plan.ret, RetLoc::Reg { ref reg }
                    if reg.index == 3 && reg.class == RegClass::FPR(register_bits)));
            }
        }
    }
}

#[test]
fn inreg_mixed_fields_keep_independent_classes_and_object_offsets() {
    let rule = "{ inreg=true, when={fields=[{kind='float'},{kind='int'}]}, do={pair={lo='fp',hi='integer',mapping='fields'}} }";
    let rules = rules(rule, rule);
    let binding = binding("fp=[2]\ninteger=[0]");
    let target = Target {
        pointer_bytes: 2,
        classes: [
            RegClass::GPR(64),
            RegClass::GPR(8),
            RegClass::FPR(128),
            RegClass::FPR(32),
        ],
    };
    let object = TyView::aggregate(
        24,
        8,
        vec![
            TyField {
                offset: 0,
                ty: TyView::float(FloatFmt::F32, 4, 4),
            },
            TyField {
                offset: 16,
                ty: TyView::int(8, 8),
            },
        ],
    );
    let signature = Signature::new(vec![("object".into(), object.clone())], Some(object))
        .with_attrs(vec![DeclAttrs {
            byval: true,
            ..MARKED
        }])
        .with_ret_attrs(MARKED);
    let plan = forge_abi::plan_fn(&target, &rules, &binding, &signature, None).unwrap();
    assert!(
        matches!(plan.args[0].place, Placement::RegPair { ref lo, ref hi }
        if lo.index == 2 && lo.class.is_fp() && hi.index == 0 && hi.class == RegClass::GPR(64))
    );
    assert!(matches!(plan.ret, RetLoc::RegPair { ref lo, ref hi }
        if lo.index == 2 && lo.class.is_fp() && hi.index == 0 && hi.class == RegClass::GPR(64)));
    for parts in [&plan.args[0].parts, &plan.ret_parts[0]] {
        assert_eq!(
            parts.iter().map(|p| (p.offset, p.size)).collect::<Vec<_>>(),
            [(0, 4), (16, 8)]
        );
    }
}

#[test]
fn inreg_on_first_result_does_not_reclassify_additional_results() {
    let rules = rules(
        "",
        "{ inreg=true, when={}, do={direct={pool='marked'}} },
        { when={kind='int'}, do={direct={pool='plain'}} }",
    );
    let binding = binding("marked=[2]\nplain=[0,1]");
    let target = Target {
        pointer_bytes: 16,
        classes: [
            RegClass::GPR(64),
            RegClass::GPR(64),
            RegClass::FPR(128),
            RegClass::FPR(32),
        ],
    };
    let signature = Signature::with_rets(vec![], vec![TyView::int(4, 4); 3]).with_ret_attrs(MARKED);
    let plan = forge_abi::plan_fn(&target, &rules, &binding, &signature, None).unwrap();
    assert!(matches!(plan.ret, RetLoc::RegGroup { ref regs }
        if regs.iter().map(|r| r.index).collect::<Vec<_>>() == [2,0,1]));
}

#[test]
fn inreg_resource_conditions_never_consume_plain_rules_or_pool_cursors() {
    let rules = rules(
        "{ inreg=true, requires_registers=true, when={}, do={pair={lo='fp',hi='integer',mapping='fields'}} },
        { inreg=true, when={}, do={stack={}} },
        { when={kind='float'}, do={direct={pool='fp'}} },
        { when={kind='int'}, do={direct={pool='integer'}} }", "");
    let binding = binding("fp=[2]\ninteger=[0]");
    let target = Target {
        pointer_bytes: 1,
        classes: [
            RegClass::GPR(64),
            RegClass::GPR(8),
            RegClass::FPR(128),
            RegClass::FPR(32),
        ],
    };
    let object = TyView::agg(
        8,
        vec![TyView::float(FloatFmt::F64, 8, 8), TyView::int(8, 8)],
    );
    let signature = Signature::new(
        vec![
            ("prefix".into(), TyView::float(FloatFmt::F64, 8, 8)),
            ("object".into(), object),
            ("tail".into(), TyView::int(8, 8)),
        ],
        None,
    )
    .with_attrs(vec![
        DeclAttrs::default(),
        DeclAttrs {
            byval: true,
            ..MARKED
        },
    ]);
    let plan = forge_abi::plan_fn(&target, &rules, &binding, &signature, None).unwrap();
    assert!(matches!(
        plan.args[1].place,
        Placement::StackByVal { size: 16, .. }
    ));
    assert_eq!(plan.args[0].place.as_reg().unwrap().index, 2);
    assert_eq!(plan.args[2].place.as_reg().unwrap().index, 0);
}

#[test]
fn inreg_rule_inheritance_and_snapshot_preserve_declaration_matching() {
    let source = rules(
        "{ inreg=true, when={}, do={direct={pool='marked'}} },
        { when={kind='int'}, do={direct={pool='plain'}} }",
        "",
    );
    let binding = binding("marked=[2]\nplain=[0]");
    let mut registry = AbiRegistry::new();
    registry.insert_rules(source.clone()).unwrap();
    registry
        .insert_rules_toml("name='child'\nparent='decl'")
        .unwrap();
    registry.insert_binding(binding.clone()).unwrap();
    registry
        .insert_binding(AbiBinding {
            conv: "child".into(),
            ..binding
        })
        .unwrap();
    let encoded = registry.encode_snapshot().unwrap();
    let restored = AbiRegistry::decode_snapshot(&encoded).unwrap();
    assert_eq!(restored.rules("decl"), Some(&source));
    assert_eq!(restored.rules("child").unwrap().classify, source.classify);
    assert!(
        AbiRegistry::decode_snapshot(&encoded.replacen("version = 21", "version = 13", 1)).is_err()
    );
    let target = Target {
        pointer_bytes: 4,
        classes: [
            RegClass::GPR(64),
            RegClass::GPR(8),
            RegClass::FPR(128),
            RegClass::FPR(32),
        ],
    };
    let signature = Signature::new(
        vec![
            ("marked".into(), TyView::int(8, 8)),
            ("plain".into(), TyView::int(8, 8)),
        ],
        None,
    )
    .with_attrs(vec![MARKED]);
    for registry in [&registry, &restored] {
        for name in ["decl", "child"] {
            let plan = registry.plan(&target, name, &signature).unwrap();
            assert_eq!(
                plan.args
                    .iter()
                    .map(|a| a.place.as_reg().unwrap().index)
                    .collect::<Vec<_>>(),
                [2, 0]
            );
        }
    }
}

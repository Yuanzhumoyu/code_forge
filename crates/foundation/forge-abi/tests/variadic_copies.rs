//! 池间复制独立于 ISA、寄存器文件和指针宽度；这里仅验证规划，不冒充目标执行。
use forge_abi::*;
use forge_ir::{PReg, RegClass, RegRegion, RegStorage, RegTopology};
use std::sync::Arc;

struct Target {
    classes: [RegClass; 8],
    pointer: u32,
    pinned: Option<u32>,
    alias: bool,
    wide_write: bool,
}
impl Target {
    fn new(source: RegClass, destination: RegClass, pointer: u32) -> Self {
        Self {
            classes: [
                source,
                source,
                destination,
                destination,
                destination,
                destination,
                source,
                source,
            ],
            pointer,
            pinned: None,
            alias: false,
            wide_write: false,
        }
    }
}
impl AbiTarget for Target {
    fn isa_name(&self) -> &str {
        "copies"
    }
    fn pointer_layout(&self) -> TyView {
        let mut pointer = TyView::ptr(self.pointer);
        pointer.align = self.pointer.next_power_of_two();
        pointer
    }
    fn reg_count(&self) -> u32 {
        8
    }
    fn reg_class(&self, i: u32) -> RegClass {
        self.classes[i as usize]
    }
    fn reg_slot(&self, i: u32) -> u32 {
        11 + i * 3
    }
    fn reg_name(&self, i: u32) -> Option<String> {
        (i < 8).then(|| format!("r{i}"))
    }
    fn reg_index(&self, name: &str) -> Option<u32> {
        name.strip_prefix('r')?.parse().ok().filter(|i| *i < 8)
    }
    fn pinned(&self, i: u32) -> bool {
        self.pinned == Some(i)
    }
    fn allocatable(&self) -> Vec<u32> {
        (0..8).filter(|i| !self.pinned(*i)).collect()
    }
    fn register_topology(&self) -> RegTopology {
        RegTopology::new((0..8).map(|i| {
            let class = self.reg_class(i);
            let resource = if (self.alias || self.wide_write) && i == 6 {
                0
            } else {
                i
            };
            let start = if self.wide_write && i == 6 { 32 } else { 0 };
            let value = RegRegion::new(resource, start, start + u32::from(class.bits()));
            let write = RegRegion::new(resource, 0, value.end);
            (
                PReg::new(self.reg_slot(i), class),
                RegStorage::new(value, write),
            )
        }))
        .unwrap()
    }
}

fn registry(action: &str, copies: &str) -> AbiRegistry {
    let mut registry = AbiRegistry::new();
    registry.insert_rules_toml(&format!(
        "name='copies'\nposition='by_class'\nint_pool='ordinary'\nstack_align=8\nstack={{slot_bytes=1}}\nfallback={action}\nhidden={{va_list='win64_stack',variadic_copies=[{copies}]}}"
    )).unwrap();
    registry.insert_binding_toml(
        "isa='copies'\nconv='copies'\n[pools]\nvalues=[0,1]\nfirst=[2,3]\nsecond=[4,5]\nordinary=[7]\nalias=[6]\n"
    ).unwrap();
    registry
}

fn signature(types: Vec<TyView>) -> Signature {
    Signature::new(
        types
            .into_iter()
            .enumerate()
            .map(|(i, ty)| (format!("a{i}"), ty))
            .collect(),
        None,
    )
    .variadic(0)
}

fn files(bits: u16) -> [RegClass; 4] {
    [
        RegClass::GPR(bits),
        RegClass::FPR(bits),
        RegClass::VEC(bits),
        RegClass::KReg(bits),
    ]
}

#[test]
fn copies_use_pool_positions_across_files_and_independent_widths() {
    let registry = registry(
        "{direct={pool='values'}}",
        "{from='values',to='first'},{from='values',to='second'}",
    );
    for bits in [8, 16, 24, 32, 64, 257, 4096, 65535] {
        for pointer in [1, 2, 3, 4, 8] {
            for source in files(bits) {
                for destination in files(bits) {
                    let target = Target::new(source, destination, pointer);
                    // 栈上的第三个值保持一字节，避免把“超出窄地址空间”混入复制测试。
                    let sig = signature(vec![
                        TyView::float(
                            forge_ir::ir::types::FloatFmt::new(3, bits / 8 * 8 - 4),
                            u32::from(bits) / 8,
                            1,
                        ),
                        TyView::float(
                            forge_ir::ir::types::FloatFmt::new(3, bits / 8 * 8 - 4),
                            u32::from(bits) / 8,
                            1,
                        ),
                        TyView::float(forge_ir::ir::types::FloatFmt::new(4, 3), 1, 1),
                    ]);
                    let plan = registry.plan(&target, "copies", &sig).unwrap();
                    for (i, arg) in plan.args[..2].iter().enumerate() {
                        assert_eq!(
                            arg.copies
                                .iter()
                                .map(|copy| (copy.part, copy.reg.index))
                                .collect::<Vec<_>>(),
                            [(0, 2 + i as u32), (0, 4 + i as u32)]
                        );
                    }
                    assert!(matches!(plan.args[2].place, Placement::Stack { .. }));
                    assert!(plan.args[2].copies.is_empty());
                }
            }
        }
    }
}

#[test]
fn multiple_copies_preserve_each_object_carrier() {
    for mapping in ["fields", "chunks"] {
        let registry = registry(
            &format!("{{direct={{pool='values',slots=2,mapping='{mapping}'}}}}"),
            "{from='values',to='first'},{from='values',to='second'}",
        );
        let target = Target::new(RegClass::KReg(32), RegClass::VEC(64), 2);
        let sig = signature(vec![TyView::agg(
            4,
            vec![TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4); 2],
        )]);
        let plan = registry.plan(&target, "copies", &sig).unwrap();
        assert_eq!(
            plan.args[0]
                .copies
                .iter()
                .map(|copy| (copy.part, copy.reg.index))
                .collect::<Vec<_>>(),
            [(0, 2), (1, 3), (0, 4), (1, 5)]
        );
        assert_eq!(plan.args[0].parts.len(), 2);
    }
}

#[test]
fn predicates_named_prefix_and_nonvariadic_calls_control_copies() {
    let registry = registry(
        "{direct={pool='values'}}",
        "{from='values',to='first',when={kind='float'},unnamed=true}",
    );
    let target = Target::new(RegClass::VEC(32), RegClass::FPR(32), 4);
    let mut sig = signature(vec![
        TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4);
        2
    ])
    .variadic(1);
    let plan = registry.plan(&target, "copies", &sig).unwrap();
    assert!(plan.args[0].copies.is_empty());
    assert_eq!(plan.args[1].copies[0].reg.index, 3);
    sig.params[1].1 = TyView::int(4, 4);
    assert!(
        registry
            .plan(&target, "copies", &sig)
            .unwrap()
            .args
            .iter()
            .all(|a| a.copies.is_empty())
    );
    sig.params[1].1 = TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4);
    sig.variadic = false;
    assert!(
        registry
            .plan(&target, "copies", &sig)
            .unwrap()
            .args
            .iter()
            .all(|a| a.copies.is_empty())
    );
}

#[test]
fn unrelated_source_pool_does_not_panic_and_narrow_alias_matches() {
    let registry = registry("{direct={pool='values'}}", "{from='alias',to='first'}");
    let mut target = Target::new(RegClass::FPR(16), RegClass::KReg(16), 2);
    target.classes[6] = RegClass::VEC(32);
    let sig = signature(vec![TyView::float(
        forge_ir::ir::types::FloatFmt::F16,
        2,
        2,
    )]);
    assert!(
        registry.plan(&target, "copies", &sig).unwrap().args[0]
            .copies
            .is_empty()
    );
    target.alias = true;
    assert_eq!(
        registry.plan(&target, "copies", &sig).unwrap().args[0].copies[0]
            .reg
            .index,
        2
    );
}

#[test]
fn invalid_capacity_positions_and_simultaneous_inputs_are_rejected() {
    let sig = signature(vec![
        TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4);
        2
    ]);
    for mutation in 0..10 {
        let mut registry = registry("{direct={pool='values'}}", "{from='values',to='first'}");
        let mut target = Target::new(RegClass::FPR(32), RegClass::VEC(32), 2);
        let mut binding = registry.binding("copies", "copies").unwrap().clone();
        let mut rules = registry.rules("copies").unwrap().clone();
        match mutation {
            0 => {
                binding.pools.get_mut("first").unwrap().pop();
            }
            1 => target.classes[2] = RegClass::VEC(16),
            2 => target.pinned = Some(2),
            3 => {
                binding.pools.insert(
                    "first".into(),
                    vec![RegSelector::Index(1), RegSelector::Index(3)],
                );
            }
            4 => {
                binding
                    .pools
                    .get_mut("values")
                    .unwrap()
                    .push(RegSelector::Index(6));
                target.alias = true;
            }
            5 => {
                binding.pools.insert(
                    "first".into(),
                    vec![RegSelector::Index(6), RegSelector::Index(3)],
                );
                target.alias = true;
            }
            6 => rules
                .hidden
                .variadic_copies
                .push(rules.hidden.variadic_copies[0].clone()),
            7 => {
                rules.hidden.context_pool = Some("first".into());
            }
            8 => {
                rules.hidden.variadic = vec![rules::VariadicRule {
                    pool: "first".into(),
                    slot: 0,
                    carrier: Carrier::Integer { bits: 8 },
                    value: rules::VariadicSource::Constant { bytes: vec![1] },
                }]
            }
            9 => {
                // 目标值与主输入不重叠，但目标写入会清掉主输入低位。
                binding.pools.insert(
                    "first".into(),
                    vec![RegSelector::Index(6), RegSelector::Index(3)],
                );
                target.wide_write = true;
            }
            _ => unreachable!(),
        }
        registry.insert_rules(rules).unwrap();
        registry.insert_binding(binding).unwrap();
        assert!(
            registry.plan(&target, "copies", &sig).is_err(),
            "mutation {mutation}"
        );
    }
}

struct Corrupt(u8);
impl AbiHooks for Corrupt {
    fn adjust_plan(&self, plan: &mut AbiPlan) {
        match self.0 {
            0 => plan.args[0].copies.clear(),
            1 => plan.args[0].copies[0].part = 1,
            2 => plan.args[0].copies[0].reg.slot += 1,
            3 | 4 => {
                // 主落点改变后旧副本关系已失效；同步改副本也不能改写规则要求的输入。
                plan.args[0].place = Placement::Reg {
                    reg: RegRef::new(1, 14, RegClass::FPR(32), "r1"),
                    ext: Extension::None,
                    purpose: Purpose::Normal,
                };
                if self.0 == 4 {
                    plan.args[0].copies[0].reg = RegRef::new(3, 20, RegClass::VEC(32), "r3");
                }
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn hooks_cannot_silently_change_required_copies() {
    for mutation in 0..5 {
        let mut registry = registry("{direct={pool='values'}}", "{from='values',to='first'}");
        registry.insert_hooks("copies", Arc::new(Corrupt(mutation)));
        let target = Target::new(RegClass::FPR(32), RegClass::VEC(32), 2);
        assert!(
            registry
                .plan(
                    &target,
                    "copies",
                    &signature(vec![TyView::float(
                        forge_ir::ir::types::FloatFmt::F32,
                        4,
                        4
                    )])
                )
                .is_err(),
            "mutation {mutation}"
        );
    }
}

#[test]
fn old_boolean_protocol_is_rejected() {
    assert!(
        AbiRules::from_toml(
            "name='old'\nstack_align=8\nstack={slot_bytes=8}\nhidden={va_float_duplicate=true}"
        )
        .is_err()
    );
}

#[test]
fn copies_do_not_advance_destination_pool_cursors() {
    let mut registry = registry(
        "{direct={pool='values'}}",
        "{from='values',to='first',unnamed=true}",
    );
    registry.insert_rules_toml("name='copies'\nposition='by_class'\nint_pool='first'\nstack_align=8\nstack={slot_bytes=1}\nclassify=[{when={kind='int'},do={direct={pool='first'}}}]\nfallback={direct={pool='values'}}\nhidden={va_list='win64_stack',variadic_copies=[{from='values',to='first',unnamed=true}]}").unwrap();
    let target = Target::new(RegClass::VEC(32), RegClass::KReg(32), 2);
    let sig = signature(vec![
        TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4),
        TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4),
        TyView::int(4, 4),
    ])
    .variadic(1);
    let plan = registry.plan(&target, "copies", &sig).unwrap();
    assert_eq!(plan.args[1].copies[0].reg.index, 3);
    assert_eq!(plan.args[2].place.as_reg().unwrap().index, 2);
}

#[test]
fn home_slots_accept_any_readable_file_with_sufficient_capacity() {
    for bits in [8, 16, 32, 64] {
        let bytes = u32::from(bits) / 8;
        for class in files(bits) {
            let target = Target::new(class, class, bytes);
            let mut registry = registry("{direct={pool='values'}}", "");
            let mut rule = registry.rules("copies").unwrap().clone();
            rule.int_pool = "values".into();
            rule.stack.slot_bytes = bytes;
            rule.shadow_bytes = bytes * 2;
            rule.stack.first_offset_slots = 0;
            let mut shape = rules::preset_va_shape("win64_home").unwrap().clone();
            shape.size = bytes;
            shape.align = bytes;
            shape.fields[0].size = bytes;
            shape.save.as_mut().unwrap().int_slot = bytes;
            shape.save.as_mut().unwrap().frame_offset = Some(0);
            shape.int_arg.step = Some(bytes);
            shape.float_arg.step = Some(bytes);
            shape.aggregate_arg = None;
            rule.hidden.va_list = Some(rules::VaListDecl::Shape(Box::new(shape)));
            registry.insert_rules(rule).unwrap();
            let sig = signature(vec![TyView::int(bytes, bytes)]);
            let plan = registry.plan(&target, "copies", &sig).unwrap();
            assert_eq!(plan.va_area.unwrap().save.unwrap().slots.len(), 2);
            if bits > 8 {
                let mut narrow = target;
                narrow.classes[1] = RegClass::FPR(8);
                assert!(registry.plan(&narrow, "copies", &sig).is_err());
            }
        }
    }
}

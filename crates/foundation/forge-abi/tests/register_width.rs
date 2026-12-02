//! 合成窄寄存器验证 ABI 引擎的容量计算；不代表这些 ISA 已能原生发射机器码。
use forge_abi::{AbiBinding, AbiRules, AbiTarget, Placement, RetLoc, Signature, TyView};
use forge_ir::RegClass;

struct Target {
    widths: [u16; 4],
    float: bool,
    pointer_bytes: u32,
}

impl AbiTarget for Target {
    fn register_topology(&self) -> forge_ir::RegTopology {
        // 此测试机器的每个目录项是独立资源；编号相同不表示跨文件别名。
        forge_ir::RegTopology::new(
            (0..self.reg_count())
                .filter(|&i| self.widths[i as usize] != 0)
                .map(|i| {
                    let class = self.reg_class(i);
                    let region = forge_ir::RegRegion::new(i, 0, u32::from(class.bits()));
                    (
                        forge_ir::PReg::new(self.reg_slot(i), class),
                        forge_ir::RegStorage::new(region, region),
                    )
                }),
        )
        .unwrap()
    }
    fn pointer_layout(&self) -> TyView {
        TyView::ptr(self.pointer_bytes)
    }
    fn isa_name(&self) -> &str {
        "width_probe"
    }
    fn reg_count(&self) -> u32 {
        4
    }
    fn reg_name(&self, index: u32) -> Option<String> {
        (index < 4).then(|| format!("r{index}"))
    }
    fn reg_class(&self, index: u32) -> RegClass {
        if self.float {
            RegClass::FPR(self.widths[index as usize] * 8)
        } else {
            RegClass::GPR(self.widths[index as usize] * 8)
        }
    }
    fn reg_slot(&self, index: u32) -> u32 {
        index
    }
    fn reg_index(&self, name: &str) -> Option<u32> {
        name.strip_prefix('r')?.parse().ok().filter(|i| *i < 4)
    }
    fn pinned(&self, _: u32) -> bool {
        false
    }
    fn allocatable(&self) -> Vec<u32> {
        (0..4).collect()
    }
}

const RULES: &str = r#"
name = "width_probe"
stack_align = 1
stack = { slot_bytes = 1, first_offset_slots = 0 }
classify = [
  { when = { kind = "aggregate" }, do = { direct = { pool = "int", slots = "register" } } },
  { when = { kind = "ptr" }, do = { stack = {} } },
  { when = { kind = "scalar" }, do = { direct = { pool = "int" } } },
]
ret_classify = [
  { when = { kind = "aggregate" }, do = { direct = { pool = "ret_int", slots = "register" } } },
]
fallback = "ignore"
"#;

const BINDING: &str = r#"
isa = "width_probe"
conv = "width_probe"
[pools]
int = [0, 1, 2, 3]
ret_int = [0, 1]
limited = [3]
"#;

#[path = "register_width/alignment.rs"]
mod alignment;

#[path = "register_width/resources.rs"]
mod resources;

/// 继承后的分类必须影响真实落点；指针宽、寄存器宽与栈槽宽分别来自目标及声明。
#[test]
fn inherited_overrides_change_placements_across_independent_widths() {
    for pointer_bytes in [1, 2, 4, 8] {
        for register_bytes in [1, 2, 4, 8] {
            let target = Target {
                widths: [register_bytes; 4],
                float: false,
                pointer_bytes,
            };
            let mut registry = forge_abi::AbiRegistry::new();
            registry
                .insert_rules_toml(&format!(
                    r#"
name = 'parent'
stack_align = 1
shadow_bytes = 16
stack = {{ slot_bytes = {pointer_bytes} }}
classify = [{{ when = {{ kind = 'int' }}, do = {{ direct = {{ pool = 'int' }} }} }}]
fallback = 'ignore'
"#
                ))
                .unwrap();
            registry
                .insert_rules_toml(
                    r#"
name = 'width_probe'
parent = 'parent'
shadow_bytes = 0
classify = []
fallback = { stack = {} }
"#,
                )
                .unwrap();
            registry.insert_binding_toml(BINDING).unwrap();
            let mut parent_binding = AbiBinding::from_toml(BINDING).unwrap();
            parent_binding.conv = "parent".into();
            registry.insert_binding(parent_binding).unwrap();
            let ty = TyView::int(u32::from(register_bytes), u32::from(register_bytes));
            let sig = Signature::new(vec![("value".into(), ty)], None);
            let parent = registry.plan(&target, "parent", &sig).unwrap();
            assert!(matches!(parent.args[0].place, Placement::Reg { .. }));
            let child = registry.plan(&target, "width_probe", &sig).unwrap();
            assert!(matches!(child.args[0].place, Placement::Stack { .. }));
            assert_eq!(registry.rules("width_probe").unwrap().shadow_bytes, 0);
            assert_eq!(
                registry.rules("width_probe").unwrap().stack.slot_bytes,
                pointer_bytes
            );
            let decoded =
                forge_abi::AbiRegistry::decode_snapshot(&registry.encode_snapshot().unwrap())
                    .unwrap();
            assert_eq!(decoded.plan(&target, "width_probe", &sig).unwrap(), child);
        }
    }
}

/// 单个语言整数可以使用任意数量的较窄寄存器；字节映射必须由引擎提供。
#[test]
fn wide_integer_parts_are_complete_and_hooks_cannot_change_them() {
    struct Corrupt;
    impl forge_abi::AbiHooks for Corrupt {
        fn adjust_plan(&self, plan: &mut forge_abi::AbiPlan) {
            plan.args[0].parts[0].offset = 1;
        }
    }
    let rules = RULES.replace("kind = \"aggregate\"", "kind = \"int\"");
    let binding = BINDING.replace("ret_int = [0, 1]", "ret_int = [0, 1, 2, 3]");
    for bytes in [1, 2, 4, 8, 255, 256, 257, 512, 8191] {
        let target = Target {
            widths: [bytes; 4],
            float: false,
            pointer_bytes: 4,
        };
        let mut registry = forge_abi::AbiRegistry::new();
        registry.insert_rules_toml(&rules).unwrap();
        registry.insert_binding_toml(&binding).unwrap();
        let object = TyView::int(u32::from(bytes) * 3 - 1, 1);
        let sig = Signature::new(
            vec![("integer".into(), object.clone())],
            Some(object.clone()),
        );
        let plan = registry.plan(&target, "width_probe", &sig).unwrap();
        assert_eq!(plan.args[0].parts, plan.ret_parts[0]);
        assert_eq!(
            plan.args[0].parts.iter().map(|p| p.size).sum::<u32>(),
            object.size
        );
        assert_eq!(
            plan.args[0].parts.len(),
            object.size.div_ceil(u32::from(bytes)) as usize
        );
        registry.insert_hooks("width_probe", std::sync::Arc::new(Corrupt));
        assert!(
            registry
                .plan(&target, "width_probe", &sig)
                .unwrap_err()
                .to_string()
                .contains("载体不一致")
        );
    }
}

#[test]
fn slots_follow_register_capacity_not_pointer_or_stack_width() {
    let rules = AbiRules::from_toml(RULES).unwrap();
    let binding = AbiBinding::from_toml(BINDING).unwrap();
    for bytes in [1, 2, 4, 8] {
        for pointer_bytes in [1, 2, 4, 8] {
            let target = Target {
                widths: [bytes; 4],
                float: false,
                pointer_bytes,
            };
            for size in [
                0,
                1,
                u32::from(bytes),
                u32::from(bytes) + 1,
                2 * u32::from(bytes),
            ] {
                let object = TyView::aggregate(size, 1, vec![]);
                // 指针走栈以独立变化地址宽度，避免把宽指针强塞入窄寄存器。
                // 对象应按寄存器容量分槽，不受前一指针的大小或对齐影响。
                let sig = Signature::new(
                    vec![
                        ("p".into(), TyView::ptr(pointer_bytes)),
                        ("obj".into(), object.clone()),
                        ("tail".into(), TyView::int(1, 1)),
                    ],
                    Some(object),
                );
                let plan =
                    forge_abi::engine::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
                let slots = size.div_ceil(u32::from(bytes));
                assert_eq!(plan.args[1].place.reg_refs().count(), slots as usize);
                assert_eq!(plan.ret.reg_refs().count(), slots as usize);
                assert_eq!(plan.args[2].place.reg_refs().next().unwrap().index, slots);
                assert_eq!(plan.stack.arg_area_bytes, pointer_bytes);
                assert_eq!(plan.stack.slot_bytes, 1);
                assert_eq!(plan.args[1].parts, plan.ret_parts[0]);
                assert_eq!(
                    plan.args[1].parts.iter().map(|part| part.size).sum::<u32>(),
                    size
                );
                for (index, part) in plan.args[1].parts.iter().enumerate() {
                    assert_eq!(part.offset, index as u32 * u32::from(bytes));
                    assert_eq!(
                        part.carrier,
                        forge_abi::Carrier::Integer {
                            bits: u32::from(bytes) * 8
                        }
                    );
                }
                if size == 0 {
                    assert!(matches!(plan.args[1].place, Placement::Ignore));
                    assert!(matches!(plan.ret, RetLoc::Void));
                }
            }
        }
    }
}

#[test]
fn eightbyte_is_explicit_policy_not_a_pointer_width_default() {
    let rules = AbiRules::from_toml(r#"
name = "width_probe"
stack_align = 1
stack = { slot_bytes = 1, first_offset_slots = 0 }
classify = [{ when = { kind = "aggregate" }, do = { eightbyte = { int_pool = "int", float_pool = "float" } } }]
"#).unwrap();
    let binding = AbiBinding::from_toml(BINDING).unwrap();
    let sig = Signature::new(
        vec![("obj".into(), TyView::agg(4, vec![TyView::int(4, 4)]))],
        None,
    );
    for pointer_bytes in [1, 2, 4, 8] {
        for bytes in [1, 2, 4, 8] {
            let target = Target {
                widths: [bytes; 4],
                float: false,
                pointer_bytes,
            };
            let result = forge_abi::plan_fn(&target, &rules, &binding, &sig, None);
            if bytes < 8 {
                assert!(result.unwrap_err().to_string().contains("载体不一致"));
            } else {
                let p = result.unwrap();
                assert_eq!(p.args[0].parts[0].size, 4);
                assert_eq!(
                    p.args[0].parts[0].carrier,
                    forge_abi::Carrier::Integer { bits: 64 }
                );
            }
        }
    }
}

#[test]
fn capacity_failure_leaves_later_registers_available() {
    let rules = AbiRules::from_toml(RULES).unwrap();
    let binding = AbiBinding::from_toml(BINDING).unwrap();
    for bytes in [1, 2, 4, 8] {
        let target = Target {
            widths: [bytes; 4],
            float: false,
            pointer_bytes: 8,
        };
        let scalar = || TyView::int(1, 1);
        let sig = Signature::new(
            vec![
                ("first".into(), scalar()),
                (
                    "obj".into(),
                    TyView::aggregate(4 * u32::from(bytes), 1, vec![]),
                ),
                ("tail".into(), scalar()),
            ],
            None,
        );
        let plan = forge_abi::engine::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
        assert!(matches!(plan.args[1].place, Placement::StackByVal { .. }));
        assert_eq!(plan.args[2].place.reg_refs().next().unwrap().index, 1);
    }
}

#[test]
fn exhaustion_policy_uses_pool_capacity_across_target_widths() {
    use forge_abi::rules::{ClassAction, PoolExhaustion};
    let binding = AbiBinding::from_toml(BINDING).unwrap();
    for position in [
        forge_abi::PositionRule::ByClass,
        forge_abi::PositionRule::ByPosition,
    ] {
        for bytes in [1, 2, 4, 8] {
            for pointer_bytes in [1, 2, 4, 8] {
                for exhaustion in [PoolExhaustion::Preserve, PoolExhaustion::Exhaust] {
                    let mut rules = AbiRules::from_toml(RULES).unwrap();
                    rules.position = position;
                    let ClassAction::Direct { on_exhaustion, .. } = &mut rules.classify[0].do_
                    else {
                        unreachable!()
                    };
                    *on_exhaustion = exhaustion;
                    // 显式策略序列化后仍相同，默认 Preserve 的含义不依赖架构名。
                    let rules = AbiRules::from_toml(&toml::to_string(&rules).unwrap()).unwrap();
                    let target = Target {
                        widths: [bytes; 4],
                        float: false,
                        pointer_bytes,
                    };
                    let sig = Signature::new(
                        vec![
                            ("first".into(), TyView::int(1, 1)),
                            (
                                "object".into(),
                                TyView::aggregate(4 * u32::from(bytes), 1, vec![]),
                            ),
                            ("tail".into(), TyView::int(1, 1)),
                        ],
                        None,
                    );
                    let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
                    assert!(matches!(plan.args[1].place, Placement::StackByVal { .. }));
                    if exhaustion == PoolExhaustion::Preserve {
                        assert_eq!(plan.args[2].place.as_reg().unwrap().index, 1);
                    } else {
                        assert!(matches!(plan.args[2].place, Placement::Stack { offset, .. }
                            if offset == 4 * i32::from(bytes)));
                    }
                }
            }
        }
    }
}

#[test]
fn ambiguous_register_pools_are_rejected() {
    let rules = AbiRules::from_toml(RULES).unwrap();
    let binding = AbiBinding::from_toml(BINDING).unwrap();
    let sig = Signature::new(vec![("obj".into(), TyView::aggregate(4, 1, vec![]))], None);
    for target in [
        Target {
            widths: [1, 2, 4, 8],
            float: false,
            pointer_bytes: 8,
        },
        Target {
            widths: [0; 4],
            float: false,
            pointer_bytes: 8,
        },
    ] {
        let error = forge_abi::engine::plan_fn(&target, &rules, &binding, &sig, None).unwrap_err();
        // 零宽物理视图在绑定入口已被拓扑校验拒绝，不能等到对象分槽再诊断。
        if target.widths == [0; 4] {
            assert!(matches!(error, forge_abi::AbiError::UnresolvedReg { .. }));
        } else {
            assert!(error.to_string().contains("slots=register"));
        }
    }
}

#[test]
fn failed_pair_restores_both_cursor_modes() {
    for position in ["by_class", "by_position"] {
        for (lo, hi) in [("int", "limited"), ("limited", "int")] {
            let text = format!(
                r#"
name = "width_probe"
position = "{position}"
classify = [
  {{ when = {{ kind = "other" }}, do = {{ direct = {{ pool = "limited" }} }} }},
  {{ when = {{ kind = "aggregate" }}, do = {{ pair = {{ lo = "{lo}", hi = "{hi}" }} }} }},
  {{ when = {{ kind = "scalar" }}, do = {{ direct = {{ pool = "int" }} }} }},
]
fallback = "ignore"
"#
            );
            let rules = AbiRules::from_toml(&text).unwrap();
            let binding = AbiBinding::from_toml(BINDING).unwrap();
            let target = Target {
                widths: [4; 4],
                float: false,
                pointer_bytes: 8,
            };
            let sig = Signature::new(
                vec![
                    ("head".into(), TyView::new(4, 4, forge_abi::TyKind::Other)),
                    ("obj".into(), TyView::aggregate(8, 4, vec![])),
                    ("tail".into(), TyView::int(4, 4)),
                ],
                None,
            );
            let plan = forge_abi::engine::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
            assert!(matches!(plan.args[1].place, Placement::StackByVal { .. }));
            assert_eq!(
                plan.args[2].place.reg_refs().next().unwrap().index,
                u32::from(position == "by_position")
            );
        }
    }
}

#[test]
fn hfa_return_parts_use_field_width_in_wide_float_registers() {
    let rules = AbiRules::from_toml(r#"
name = "width_probe"
classify = [{ when = { kind = "aggregate" }, do = { direct = { pool = "int", slots = "hfa", mapping = "fields" } } }]
ret_classify = [{ when = { kind = "aggregate" }, do = { direct = { pool = "int", slots = "hfa", mapping = "fields" } } }]
"#).unwrap();
    let binding = AbiBinding::from_toml(BINDING).unwrap();
    for register_bytes in [4, 8, 16] {
        for fields in [1, 2, 3, 4] {
            let target = Target {
                widths: [register_bytes; 4],
                float: true,
                pointer_bytes: 8,
            };
            let object = TyView::agg(
                4,
                vec![TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4); fields],
            );
            let sig = Signature::new(vec![("obj".into(), object.clone())], Some(object));
            let plan = forge_abi::engine::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
            let expected: Vec<_> = (0..fields)
                .map(|i| forge_abi::RegisterPart {
                    offset: i as u32 * 4,
                    size: 4,
                    carrier: forge_abi::Carrier::Float {
                        format: forge_ir::ir::types::FloatFmt::F32,
                    },
                })
                .collect();
            assert_eq!(plan.args[0].parts, expected);
            assert_eq!(plan.ret_parts, vec![expected]);
            assert_eq!(plan.ret.reg_refs().count(), fields);
        }
    }
}

#[test]
fn hooks_must_preserve_complete_object_parts() {
    struct Adjust(u8);
    impl forge_abi::AbiHooks for Adjust {
        fn adjust_plan(&self, plan: &mut forge_abi::AbiPlan) {
            match self.0 {
                0 => plan.args[0].parts.clear(),
                1 => plan.args[0].parts[0].offset = 1,
                2 => plan.args[0].parts[0].size = 4,
                // 合法的物理换槽无需复制/更新 RegisterPart 里的寄存器引用。
                _ => {
                    let Placement::Reg { reg, .. } = &mut plan.args[0].place else {
                        panic!("reg")
                    };
                    reg.index = 2;
                    reg.slot = 2;
                    reg.name = "r2".into();
                }
            }
        }
    }
    let target = Target {
        widths: [4; 4],
        float: false,
        pointer_bytes: 8,
    };
    let sig = Signature::new(vec![("obj".into(), TyView::aggregate(3, 1, vec![]))], None);
    for mode in 0..4 {
        let mut registry = forge_abi::AbiRegistry::new();
        registry.insert_rules_toml(RULES).unwrap();
        registry.insert_binding_toml(BINDING).unwrap();
        registry.insert_hooks("width_probe", std::sync::Arc::new(Adjust(mode)));
        let result = registry.plan(&target, "width_probe", &sig);
        if mode == 3 {
            assert_eq!(result.unwrap().args[0].place.as_reg().unwrap().index, 2);
        } else {
            assert!(result.unwrap_err().to_string().contains("载体不一致"));
        }
    }
}

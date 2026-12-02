//! 间接对象副本与指针参数属于两个区域：分别验证容量、对齐与后续参数位置。
//! 合成窄目标只验证规划，不宣称完整原生 ISA 已实现。
use forge_abi::{
    AbiBinding, AbiRules, AbiTarget, DeclAttrs, Placement, PointerLoc, Signature, TyView,
};
use forge_ir::RegClass;

#[path = "indirect_pointer/stack_bounds.rs"]
mod stack_bounds;

#[path = "indirect_pointer/split.rs"]
mod split;

#[path = "indirect_pointer/registers.rs"]
mod registers;

#[path = "indirect_pointer/policy.rs"]
mod policy;

#[path = "indirect_pointer/inreg.rs"]
mod inreg;

struct Target {
    pointer: TyView,
    register_bytes: u8,
}
impl AbiTarget for Target {
    fn register_topology(&self) -> forge_ir::RegTopology {
        // 此测试机器的每个目录项是独立资源；编号相同不表示跨文件别名。
        forge_ir::RegTopology::new((0..self.reg_count()).map(|i| {
            let class = self.reg_class(i);
            let region = forge_ir::RegRegion::new(i, 0, u32::from(class.bits()));
            (
                forge_ir::PReg::new(self.reg_slot(i), class),
                forge_ir::RegStorage::new(region, region),
            )
        }))
        .unwrap()
    }
    fn pointer_layout(&self) -> TyView {
        self.pointer.clone()
    }
    fn isa_name(&self) -> &str {
        "pointer_probe"
    }
    fn reg_count(&self) -> u32 {
        2
    }
    fn reg_name(&self, i: u32) -> Option<String> {
        (i < 2).then(|| format!("r{i}"))
    }
    fn reg_class(&self, _: u32) -> RegClass {
        RegClass::GPR(u16::from(self.register_bytes) * 8)
    }
    fn reg_slot(&self, i: u32) -> u32 {
        i
    }
    fn reg_index(&self, n: &str) -> Option<u32> {
        n.strip_prefix('r')?.parse().ok().filter(|i| *i < 2)
    }
    fn pinned(&self, _: u32) -> bool {
        false
    }
    fn allocatable(&self) -> Vec<u32> {
        vec![0, 1]
    }
}

fn rules(slot: u32) -> (AbiRules, AbiBinding) {
    let rules = AbiRules::from_toml(&format!(
        r#"
name = "pointer_probe"
shadow_bytes = {}
stack_align = 16
stack = {{ slot_bytes = {slot}, first_offset_slots = 2 }}
classify = [
  {{ when = {{ kind = "aggregate" }}, do = {{ indirect = {{ via = "caller_stack_copy" }} }} }},
  {{ when = {{ kind = "scalar" }}, do = {{ direct = {{ pool = "int" }} }} }},
]
"#,
        3 * slot
    ))
    .unwrap();
    let binding = AbiBinding::from_toml(
        r#"
isa = "pointer_probe"
conv = "pointer_probe"
[pools]
int = [0, 1]
"#,
    )
    .unwrap();
    (rules, binding)
}

fn align_up(n: u32, align: u32) -> u32 {
    (n + align - 1) & !(align - 1)
}

#[test]
fn wire_plan_keeps_independent_pointer_register_and_slot_widths() {
    let limits = forge_abi_model::plan::PlanCodecLimits {
        max_frame_bytes: 65536,
        max_allocation_bytes: 65536,
    };
    for pointer_bytes in [1, 2, 4, 8] {
        for register_bytes in [1, 2, 4, 8] {
            for slot in [1, 2, 4, 8] {
                let target = Target {
                    pointer: TyView::ptr(pointer_bytes),
                    register_bytes,
                };
                let (rules, binding) = rules(slot);
                let sig = Signature::new(
                    vec![
                        ("a".into(), TyView::int(1, 1)),
                        ("b".into(), TyView::int(1, 1)),
                        ("object".into(), TyView::agg(1, vec![TyView::int(1, 1); 3])),
                    ],
                    None,
                );
                let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
                let decoded =
                    forge_abi::AbiPlan::decode_wire(&plan.encode_wire(limits).unwrap(), limits)
                        .unwrap();
                assert_eq!(decoded, plan);
                assert_eq!(decoded.stack.slot_bytes, slot);
                assert_eq!(
                    decoded.args[0].place.as_reg().unwrap().class.bits(),
                    u16::from(register_bytes) * 8
                );
                assert!(matches!(decoded.args[2].place, Placement::Indirect {
                    pointer: PointerLoc::Stack { size, .. }, ..
                } if size == pointer_bytes));
            }
        }
    }
}

#[test]
fn revision_contract_is_independent_of_pointer_register_and_slot_widths() {
    for pointer_bytes in [1, 2, 4, 8] {
        for register_bytes in [1, 2, 4, 8] {
            for slot in [1, 2, 4, 8] {
                let target = Target {
                    pointer: TyView::ptr(pointer_bytes),
                    register_bytes,
                };
                let (mut rules, binding) = rules(slot);
                let sig = Signature::new(vec![("x".into(), TyView::int(1, 1))], None);
                rules.revision = Some(forge_abi::AbiRevision::new("open-target-v1").unwrap());
                let first = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
                rules.revision = Some(forge_abi::AbiRevision::new("open-target-v2").unwrap());
                let second = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
                assert_eq!(first.args, second.args);
                assert_eq!(first.stack, second.stack);
                assert!(!first.same_call_contract(&second));
            }
        }
    }
}

#[test]
fn stack_pointer_layout_is_independent_of_object_register_and_slot_width() {
    for pointer_bytes in [1, 2, 4, 8] {
        for pointer_align in [1, 2, 4, 8, 16] {
            for register_bytes in [1, 2, 4, 8] {
                for slot in [1, 2, 4, 8] {
                    for declared_byval in [false, true] {
                        let target = Target {
                            pointer: TyView::new(
                                pointer_bytes,
                                pointer_align,
                                forge_abi::TyKind::Ptr,
                            ),
                            register_bytes,
                        };
                        let (rules, binding) = rules(slot);
                        let object = TyView::aggregate(17, 1, vec![]);
                        let mut sig = Signature::new(
                            vec![
                                ("r0".into(), TyView::int(1, 1)),
                                ("r1".into(), TyView::int(1, 1)),
                                ("prefix".into(), TyView::int(1, 1)),
                                ("first".into(), object.clone()),
                                ("tail".into(), TyView::int(1, 1)),
                                ("second".into(), object),
                            ],
                            None,
                        );
                        if declared_byval {
                            sig.attrs = vec![DeclAttrs::default(); 6];
                            sig.attrs[3].byval = true;
                            sig.attrs[5].byval = true;
                        }
                        let plan =
                            forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
                        // 调用者已预留三槽 shadow 和一槽 prefix；对齐只发生在 SP 坐标。
                        let first = align_up(4 * slot, pointer_align.max(slot)) + 2 * slot;
                        let pointer_span = align_up(pointer_bytes, slot);
                        let tail = first + pointer_span;
                        let second =
                            align_up(tail - 2 * slot + slot, pointer_align.max(slot)) + 2 * slot;
                        let copy_span = align_up(17, slot);
                        for (i, offset, copy) in [(3, first, 0), (5, second, copy_span)] {
                            assert_eq!(
                                plan.args[i].place,
                                Placement::Indirect {
                                    pointer: PointerLoc::Stack {
                                        offset: offset as i32,
                                        size: pointer_bytes,
                                        align: pointer_align
                                    },
                                    copy_offset: Some(copy),
                                }
                            );
                        }
                        assert_eq!(plan.args[4].place.stack_offset(), Some(tail as i32));
                        assert_eq!(plan.stack.arg_area_bytes, second + pointer_span - 2 * slot);
                        assert_eq!(plan.stack.byval_area_bytes, copy_span * 2);
                    }
                }
            }
        }
    }
}

#[test]
fn wide_pointer_does_not_truncate_or_consume_a_narrow_register() {
    for register_bytes in [1, 2, 4] {
        for pointer_bytes in [2, 4, 8]
            .into_iter()
            .filter(|w| *w > u32::from(register_bytes))
        {
            let target = Target {
                pointer: TyView::ptr(pointer_bytes),
                register_bytes,
            };
            let (rules, binding) = rules(1);
            let sig = Signature::new(
                vec![
                    ("object".into(), TyView::aggregate(17, 1, vec![])),
                    ("scalar".into(), TyView::int(1, 1)),
                ],
                None,
            );
            let plan = forge_abi::plan_fn(&target, &rules, &binding, &sig, None).unwrap();
            assert!(matches!(
                plan.args[0].place,
                Placement::Indirect {
                    pointer: PointerLoc::Stack { .. },
                    ..
                }
            ));
            assert_eq!(plan.args[1].place.as_reg().unwrap().index, 0);
        }
    }
}

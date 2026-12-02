//! 同一规则绑定不同文件时，对象映射不变；合成目标只证明规划，不宣称原生执行。
use forge_abi::*;
use forge_ir::{PReg, RegClass, RegRegion, RegStorage, RegTopology};

struct Target([RegClass; 4]);
impl AbiTarget for Target {
    fn isa_name(&self) -> &str {
        "mapping_probe"
    }
    fn pointer_layout(&self) -> TyView {
        TyView::ptr(2)
    }
    fn reg_count(&self) -> u32 {
        4
    }
    fn reg_class(&self, i: u32) -> RegClass {
        self.0[i as usize]
    }
    fn reg_slot(&self, i: u32) -> u32 {
        7 + i * 3
    }
    fn reg_name(&self, i: u32) -> Option<String> {
        (i < 4).then(|| format!("r{i}"))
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
    fn register_topology(&self) -> RegTopology {
        RegTopology::new((0..4).map(|i| {
            let class = self.reg_class(i);
            let range = RegRegion::new(i, 0, u32::from(class.bits()));
            (
                PReg::new(self.reg_slot(i), class),
                RegStorage::new(range, range),
            )
        }))
        .unwrap()
    }
}

fn registry(action: &str) -> AbiRegistry {
    let mut registry = AbiRegistry::new();
    registry
        .insert_rules_toml(&format!(
            "name='mapping'\nstack_align=8\nstack={{slot_bytes=1}}\nfallback={action}\n"
        ))
        .unwrap();
    registry.insert_binding_toml(
        "isa='mapping_probe'\nconv='mapping'\n[pools]\nvalues=[0,1,2,3]\nfirst=[0]\nsecond=[1]\n",
    ).unwrap();
    registry
}

fn classes(bits: u16) -> [RegClass; 4] {
    [
        RegClass::GPR(bits),
        RegClass::FPR(bits),
        RegClass::VEC(bits),
        RegClass::KReg(bits),
    ]
}

#[test]
fn floating_bit_patterns_can_cross_register_slots_without_copying_padding() {
    let registry = registry("{direct={pool='values',slots=2}}");
    for class in classes(32) {
        let target = Target([class; 4]);
        let object = TyView::float(forge_ir::ir::types::FloatFmt::F64, 11, 1);
        let plan = registry
            .plan(&target, "mapping", &signature(object))
            .unwrap();
        assert_eq!(plan.args[0].size, 11);
        assert_eq!(
            plan.args[0].parts,
            [
                RegisterPart {
                    offset: 0,
                    size: 4,
                    carrier: Carrier::Integer { bits: 32 }
                },
                RegisterPart {
                    offset: 4,
                    size: 4,
                    carrier: Carrier::Integer { bits: 32 }
                },
            ]
        );
    }
}

fn signature(ty: TyView) -> Signature {
    Signature::new(vec![("object".into(), ty.clone())], Some(ty))
}

#[test]
fn explicit_float_formats_and_object_padding_are_independent_of_register_files() {
    use forge_ir::ir::types::FloatFmt;
    for class in classes(128) {
        let target = Target([class; 4]);
        for format in [
            FloatFmt::F16,
            FloatFmt::BF16,
            FloatFmt::new(7, 16),
            FloatFmt::F128,
        ] {
            let size = u32::from(format.total_bits()).div_ceil(8);
            // 尾部填充不属于浮点值；原对象范围和实际字段搬运范围分别记录。
            let object = TyView::float(format, size + 3, 1);
            let registry = registry("{direct={pool='values'}}");
            let mut sig = Signature::new(vec![("value".into(), object.clone())], None);
            sig.attrs = vec![DeclAttrs {
                byval: true,
                ..Default::default()
            }];
            let plan = registry.plan(&target, "mapping", &sig).unwrap();
            assert_eq!(plan.args[0].size, size + 3);
            assert_eq!(
                plan.args[0].parts,
                [RegisterPart {
                    offset: 0,
                    size,
                    carrier: Carrier::Float { format }
                }]
            );
        }
    }
    let target = Target([RegClass::FPR(128); 4]);
    let registry = registry("{direct={pool='values',slots='float_members',mapping='fields'}}");
    let format = FloatFmt::BF16;
    let object = TyView::agg(1, vec![TyView::float(format, 5, 1); 2]);
    let plan = registry
        .plan(&target, "mapping", &signature(object))
        .unwrap();
    assert_eq!(
        plan.args[0].parts,
        [0, 5].map(|offset| RegisterPart {
            offset,
            size: 2,
            carrier: Carrier::Float { format }
        })
    );
}

#[test]
fn malformed_or_truncated_float_objects_fail_before_classification() {
    use forge_ir::ir::types::FloatFmt;
    let target = Target([RegClass::GPR(128); 4]);
    // 即使规则只要求间接／栈传递，也不能掩盖畸形源格式。
    let registry = registry("{stack={}}");
    for format in [
        FloatFmt::new(0, 7),
        FloatFmt::new(3, 0),
        FloatFmt::new(255, u16::MAX),
    ] {
        for object in [
            TyView::float(format, 32, 1),
            TyView::vector(Elem::Float { format }, 2, 32),
        ] {
            assert!(
                registry
                    .plan(&target, "mapping", &signature(object))
                    .is_err()
            );
        }
    }
    assert!(
        registry
            .plan(
                &target,
                "mapping",
                &signature(TyView::float(FloatFmt::F64, 4, 4))
            )
            .is_err()
    );
}

#[test]
fn byval_scalar_carriers_come_from_objects_in_every_register_file() {
    let registry = registry("{direct={pool='values'}}");
    for class in classes(128) {
        let target = Target([class; 4]);
        for (ty, carrier) in [
            (TyView::int(3, 1), Carrier::Integer { bits: 24 }),
            (TyView::ptr(2), Carrier::Integer { bits: 16 }),
            (
                TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4),
                Carrier::Float {
                    format: forge_ir::ir::types::FloatFmt::F32,
                },
            ),
            (
                TyView::vector(Elem::Int { bits: 8 }, 16, 1),
                Carrier::Vector { bits: 128 },
            ),
        ] {
            let mut sig = Signature::new(vec![("object".into(), ty.clone())], None);
            let plain = registry.plan(&target, "mapping", &sig).unwrap();
            sig.attrs = vec![DeclAttrs {
                byval: true,
                ..Default::default()
            }];
            let byval = registry.plan(&target, "mapping", &sig).unwrap();
            assert_eq!(byval.args[0].place, plain.args[0].place);
            assert_eq!(byval.stack.byval_area_bytes, 0);
            assert_eq!(
                byval.args[0].parts,
                [RegisterPart {
                    offset: 0,
                    size: ty.size,
                    carrier
                }]
            );
        }
    }
}

#[test]
fn chunks_follow_exact_capacity_in_all_files_and_mixed_file_pools() {
    let registry = registry("{direct={pool='values',slots='register'}}");
    for bits in [8, 15, 16, 24, 32, 64, 257, 4096, 65535] {
        let bytes = u32::from(bits) / 8;
        for views in classes(bits)
            .map(|class| [class; 4])
            .into_iter()
            .chain([classes(bits)])
        {
            let target = Target(views);
            // 不透明聚合没有字段可展开；对象的最后一个字节也不能被寄存器补齐。
            let sig = signature(TyView::aggregate(bytes + 1, 1, vec![]));
            let plan = registry.plan(&target, "mapping", &sig).unwrap();
            let expected = [
                RegisterPart {
                    offset: 0,
                    size: bytes,
                    carrier: Carrier::Integer {
                        bits: u32::from(bits),
                    },
                },
                RegisterPart {
                    offset: bytes,
                    size: 1,
                    carrier: Carrier::Integer {
                        bits: u32::from(bits),
                    },
                },
            ];
            assert_eq!(plan.args[0].parts, expected);
            assert_eq!(plan.ret_parts[0], expected);
        }
    }
}

fn padded_fields() -> TyView {
    // 声明顺序不同于内存顺序，嵌套层与尾部均有填充。
    TyView::aggregate(
        16,
        8,
        vec![
            TyField::new(8, TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4)),
            TyField::new(
                0,
                TyView::aggregate(4, 1, vec![TyField::new(1, TyView::int(1, 1))]),
            ),
        ],
    )
}

#[test]
fn fields_keep_offsets_and_types_for_direct_and_pair_in_every_file() {
    let expected = [
        RegisterPart {
            offset: 1,
            size: 1,
            carrier: Carrier::Integer { bits: 8 },
        },
        RegisterPart {
            offset: 8,
            size: 4,
            carrier: Carrier::Float {
                format: forge_ir::ir::types::FloatFmt::F32,
            },
        },
    ];
    for action in [
        "{direct={pool='values',slots=2,mapping='fields'}}",
        "{pair={lo='first',hi='second',mapping='fields'}}",
    ] {
        let registry = registry(action);
        for first in classes(32) {
            for second in classes(128) {
                let target = Target([first, second, first, second]);
                let plan = registry
                    .plan(&target, "mapping", &signature(padded_fields()))
                    .unwrap();
                assert_eq!(plan.args[0].parts, expected);
                assert_eq!(plan.ret_parts[0], expected);
            }
        }
    }
}

#[test]
fn field_count_does_not_implicitly_select_field_mapping() {
    let object = TyView::agg(
        4,
        vec![TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4); 2],
    );
    for slots in ["hfa", "float_members"] {
        let chunks = registry(&format!("{{direct={{pool='values',slots='{slots}'}}}}"));
        let fields = registry(&format!(
            "{{direct={{pool='values',slots='{slots}',mapping='fields'}}}}"
        ));
        for class in classes(32) {
            let target = Target([class; 4]);
            let a = chunks
                .plan(&target, "mapping", &signature(object.clone()))
                .unwrap();
            let b = fields
                .plan(&target, "mapping", &signature(object.clone()))
                .unwrap();
            assert_eq!(a.args[0].parts[0].carrier, Carrier::Integer { bits: 32 });
            assert_eq!(
                b.args[0].parts[0].carrier,
                Carrier::Float {
                    format: forge_ir::ir::types::FloatFmt::F32
                }
            );
            assert_eq!(a.args[0].place, b.args[0].place);
        }
    }
}

#[test]
fn vector_mapping_is_explicit_and_preserved_for_multiple_returns() {
    let registry = registry("{direct={pool='values',mapping='vector'}}");
    for bits in [8, 16, 24, 32, 64, 128, 4096] {
        let bytes = u32::from(bits) / 8;
        let ty = TyView::int(bytes, 1);
        let mut sig = signature(ty.clone());
        sig.rets.push(ty);
        for class in classes(bits) {
            let plan = registry.plan(&Target([class; 4]), "mapping", &sig).unwrap();
            let expected = vec![RegisterPart {
                offset: 0,
                size: bytes,
                carrier: Carrier::Vector {
                    bits: u32::from(bits),
                },
            }];
            assert_eq!(plan.args[0].parts, expected);
            assert_eq!(plan.ret_parts, [expected.clone(), expected]);
        }
    }
}

#[test]
fn mapping_rejects_missing_layout_wrong_slot_count_and_truncation() {
    for class in classes(32) {
        let target = Target([class; 4]);
        let fields = registry("{direct={pool='values',slots=2,mapping='fields'}}");
        for ty in [
            TyView::int(4, 1),
            TyView::aggregate(8, 1, vec![]),
            TyView::agg(
                4,
                vec![TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4)],
            ),
            TyView::agg(
                8,
                vec![TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8); 2],
            ),
        ] {
            assert!(fields.plan(&target, "mapping", &signature(ty)).is_err());
        }
        let vector = registry("{direct={pool='values',mapping='vector'}}");
        assert!(
            vector
                .plan(&target, "mapping", &signature(TyView::int(5, 1)))
                .is_err()
        );
        let extra = registry("{direct={pool='values',slots=2,mapping='vector'}}");
        assert!(
            extra
                .plan(&target, "mapping", &signature(TyView::int(4, 1)))
                .is_err()
        );
    }
}

#[test]
fn split_and_natural_alignment_use_capacity_without_a_file_whitelist() {
    let registry = registry(
        "{direct={pool='values',slots='register',start_align={natural={max_slots=2}},on_exhaustion={split={stack_align=2}}}}",
    );
    for class in classes(16) {
        let target = Target([class; 4]);
        let sig = Signature::new(
            vec![
                ("first".into(), TyView::int(2, 2)),
                ("aligned".into(), TyView::int(2, 4)),
                ("split".into(), TyView::int(4, 2)),
            ],
            None,
        );
        let plan = registry.plan(&target, "mapping", &sig).unwrap();
        assert_eq!(plan.args[1].place.as_reg().unwrap().index, 2);
        let Placement::RegStack {
            regs, split, size, ..
        } = &plan.args[2].place
        else {
            panic!("expected split");
        };
        assert_eq!((regs[0].index, *split, *size), (3, 2, 2));
        assert_eq!(
            plan.args[2].parts,
            [RegisterPart {
                offset: 0,
                size: 2,
                carrier: Carrier::Integer { bits: 16 }
            }]
        );
    }
}

#[test]
fn split_aggregate_keeps_full_object_alignment_when_no_prefix_fits() {
    for bytes in [1u16, 2, 4, 8, 16, 32] {
        let width = u32::from(bytes);
        let mut registry = registry(&format!(
            "{{direct={{pool='values',slots='register',on_exhaustion={{split={{stack_align={width}}}}}}}}}"
        ));
        let mut rules = registry.rules("mapping").unwrap().clone();
        rules.stack_align = width * 2;
        registry.insert_rules(rules).unwrap();
        for class in classes(bytes * 8) {
            let target = Target([class; 4]);
            for prefix in [3, 5] {
                let mut params: Vec<_> = (0..prefix)
                    .map(|i| (format!("p{i}"), TyView::int(width, width)))
                    .collect();
                // 对象自然对齐为一个寄存器，但对象本身过对齐为两个；整栈不能丢失它。
                let object = TyView::agg(width * 2, vec![TyView::int(width, width); 2]);
                params.push(("object".into(), object));
                let plan = registry
                    .plan(&target, "mapping", &Signature::new(params, None))
                    .unwrap();
                if prefix == 3 {
                    assert!(
                        matches!(plan.args[prefix].place, Placement::RegStack { split, size, align, .. } if split == width && size == width && align == width)
                    );
                } else {
                    assert!(
                        matches!(plan.args[prefix].place, Placement::StackByVal { offset, size, align } if offset == (width * 2) as i32 && size == width * 2 && align == width * 2)
                    );
                }
            }
        }
    }
}

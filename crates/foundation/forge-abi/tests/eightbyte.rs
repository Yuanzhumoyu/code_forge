//! 独立断言 psABI 的物理槽与对象片段；不以 Forge 两端自调用作为规范证据。
mod common;
use forge_abi::{Carrier, Elem, Placement, RetLoc, Signature, TyField, TyView};

#[test]
fn aggregate_varargs_policy_roundtrips_and_rejects_inconsistent_regions() {
    use forge_abi::rules::{VaAggregateDecl, VaListDecl};
    let mut registry = forge_abi::builtin::registry().unwrap();
    assert!(forge_abi::rules::preset_va_shape("win64_reg_save").is_none());
    for name in ["sysv64", "win64", "aapcs64"] {
        let rules = registry.rules(name).unwrap();
        let text = toml::to_string(rules).unwrap();
        assert_eq!(&forge_abi::AbiRules::from_toml(&text).unwrap(), rules);
    }
    // 验证显式 TOML 形状，而非仅往返预置名字；旧的平铺字段直接拒绝。
    for preset in ["sysv_reg_save", "win64_home", "aapcs64_struct"] {
        let shape = forge_abi::rules::preset_va_shape(preset).unwrap();
        let encoded = toml::to_string(shape).unwrap();
        assert_eq!(
            &toml::from_str::<forge_abi::rules::VaListShape>(&encoded).unwrap(),
            shape
        );
        for removed in [
            "aggregate_indirect = true",
            "aggregate_indirect_size_gt = 8",
        ] {
            let old = format!("{removed}\n{encoded}");
            assert!(toml::from_str::<forge_abi::rules::VaListShape>(&old).is_err());
        }
    }
    // 使用显式形状避免预置名字掩盖错误数据；变参签名即使没有 va_arg 也必须拒绝。
    for mode in 0..4 {
        let mut rules = registry.rules("sysv64").unwrap().clone();
        let mut shape = forge_abi::rules::preset_va_shape("sysv_reg_save")
            .unwrap()
            .clone();
        assert!(matches!(
            shape.aggregate_arg,
            Some(VaAggregateDecl::Eightbyte)
        ));
        match mode {
            0 => shape.float_arg.cursor = shape.int_arg.cursor.clone(),
            1 => shape.float_arg.overflow = shape.float_arg.base.clone(),
            2 => shape.float_arg.step = Some(8),
            _ => shape.int_arg.base = Some(shape.int_arg.cursor.clone()),
        }
        rules.hidden.va_list = Some(VaListDecl::Shape(Box::new(shape)));
        registry.insert_rules(rules).unwrap();
        let error = registry
            .plan(
                &common::x86_64(),
                "sysv64",
                &Signature::new(vec![], None).variadic(0),
            )
            .unwrap_err();
        assert!(error.to_string().contains("eightbyte"), "{error}");
    }
}

fn plan(params: Vec<TyView>, ret: Option<TyView>) -> forge_abi::AbiPlan {
    forge_abi::builtin::registry()
        .unwrap()
        .plan(
            &common::x86_64(),
            "sysv64",
            &Signature::new(
                params
                    .into_iter()
                    .enumerate()
                    .map(|(i, ty)| (format!("a{i}"), ty))
                    .collect(),
                ret,
            ),
        )
        .unwrap()
}

#[test]
fn sysv_does_not_guess_standard_float_semantics_from_field_width() {
    use forge_ir::ir::types::FloatFmt;
    let registry = forge_abi::builtin::registry().unwrap();
    for format in [FloatFmt::new(7, 24), FloatFmt::new(10, 53)] {
        let size = u32::from(format.total_bits()) / 8;
        let object = TyView::agg(size, vec![TyView::float(format, size, size)]);
        let sig = Signature::new(vec![("object".into(), object.clone())], Some(object));
        assert!(registry.plan(&common::x86_64(), "sysv64", &sig).is_err());
    }
}

#[test]
fn groups_bytes_instead_of_counting_fields() {
    for (fields, names, widths) in [
        (
            vec![TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4); 2],
            vec!["XMM0"],
            vec![64],
        ),
        (
            vec![TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4); 3],
            vec!["XMM0", "XMM1"],
            vec![64, 32],
        ),
        (
            vec![TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8); 2],
            vec!["XMM0", "XMM1"],
            vec![64, 64],
        ),
        (
            vec![
                TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
                TyView::int(8, 8),
            ],
            vec!["XMM0", "RDI"],
            vec![64, 64],
        ),
        (
            vec![
                TyView::int(8, 8),
                TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
            ],
            vec!["RDI", "XMM0"],
            vec![64, 64],
        ),
        (
            vec![
                TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4),
                TyView::int(4, 4),
            ],
            vec!["RDI"],
            vec![64],
        ),
    ] {
        let object = TyView::agg(1, fields);
        let p = plan(
            vec![
                object.clone(),
                TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
                TyView::int(8, 8),
            ],
            Some(object),
        );
        assert_eq!(
            p.args[0]
                .place
                .reg_refs()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            names
        );
        assert_eq!(
            p.args[0]
                .parts
                .iter()
                .map(|p| p.carrier.bits())
                .collect::<Vec<_>>(),
            widths
        );
        assert_eq!(p.args[0].parts, p.ret_parts[0]);
        let returns: Vec<_> = names
            .iter()
            .map(|name| if *name == "RDI" { "RAX" } else { name })
            .collect();
        assert_eq!(
            p.ret
                .reg_refs()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            returns
        );
    }
}

#[test]
fn packed_memory_and_missing_layout_are_distinct() {
    let packed = TyView::aggregate(
        9,
        1,
        vec![
            TyField::new(0, TyView::int(1, 1)),
            TyField::new(1, TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8)),
        ],
    );
    let p = plan(vec![packed.clone(), TyView::int(8, 8)], Some(packed));
    assert!(matches!(
        p.args[0].place,
        Placement::StackByVal { size: 9, .. }
    ));
    assert!(matches!(p.ret, RetLoc::Indirect { size: 9, .. }));
    assert_eq!(
        p.hidden
            .sret
            .as_ref()
            .and_then(forge_abi::PointerLoc::as_reg)
            .unwrap()
            .name,
        "RDI"
    );
    assert_eq!(p.args[1].place.as_reg().unwrap().name, "RSI");
    let error = forge_abi::builtin::registry()
        .unwrap()
        .plan(
            &common::x86_64(),
            "sysv64",
            &Signature::new(
                vec![("opaque".into(), TyView::aggregate(8, 8, vec![]))],
                None,
            ),
        )
        .unwrap_err();
    assert!(error.to_string().contains("字段布局"));
}

#[test]
fn nested_arrays_padding_and_sseup_preserve_offsets() {
    let pair = TyView::agg(
        4,
        vec![TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4); 2],
    );
    let p = plan(vec![TyView::agg(4, vec![pair.clone(), pair])], None);
    assert_eq!(
        p.args[0]
            .parts
            .iter()
            .map(|p| (p.offset, p.size))
            .collect::<Vec<_>>(),
        [(0, 8), (8, 8)]
    );
    let padded = TyView::aggregate(
        16,
        16,
        vec![TyField::new(
            0,
            TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4),
        )],
    );
    let p = plan(vec![padded], None);
    assert_eq!(p.args[0].parts.len(), 1);
    assert_eq!(p.args[0].parts[0].size, 4);
    let vector = TyView::agg(
        16,
        vec![TyView::vector(
            Elem::Float {
                format: forge_ir::ir::types::FloatFmt::F32,
            },
            4,
            4,
        )],
    );
    let p = plan(vec![vector.clone()], Some(vector));
    assert_eq!(p.args[0].place.as_reg().unwrap().name, "XMM0");
    assert_eq!(p.args[0].parts[0].carrier, Carrier::Vector { bits: 128 });
    assert_eq!(p.args[0].parts, p.ret_parts[0]);
    let aligned_byte = TyView::aggregate(8, 8, vec![TyField::new(0, TyView::int(1, 1))]);
    let packed_wrapper = TyView::aggregate(
        9,
        1,
        vec![
            TyField::new(0, TyView::int(1, 1)),
            TyField::new(1, aligned_byte),
        ],
    );
    let p = plan(vec![packed_wrapper], None);
    assert!(matches!(p.args[0].place, Placement::StackByVal { .. }));
}

#[test]
fn either_exhausted_pool_rolls_back_whole_object() {
    for exhaust_float in [false, true] {
        let mut params = if exhaust_float {
            vec![TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8); 8]
        } else {
            vec![TyView::int(8, 8); 6]
        };
        let used = params.len();
        // 先取尚有空位的池，后取耗尽的池，才能检测部分预留是否真正回滚。
        params.push(TyView::agg(
            8,
            if exhaust_float {
                vec![
                    TyView::int(8, 8),
                    TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
                ]
            } else {
                vec![
                    TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
                    TyView::int(8, 8),
                ]
            },
        ));
        params.push(if exhaust_float {
            TyView::int(8, 8)
        } else {
            TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8)
        });
        let p = plan(params, None);
        assert!(matches!(p.args[used].place, Placement::StackByVal { .. }));
        assert!(p.args[used].parts.is_empty());
        assert_eq!(
            p.args[used + 1].place.as_reg().unwrap().name,
            if exhaust_float { "RDI" } else { "XMM0" }
        );
    }
}

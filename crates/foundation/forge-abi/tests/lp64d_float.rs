//! LP64D 浮点池耗尽和字段展开；寄存器名是本 psABI 的测试预期，不参与引擎分派。
mod common;
use forge_abi::{AbiPlan, Carrier, Placement, Signature, TyField, TyView};
use forge_ir::ir::types::FloatFmt;

fn fp() -> TyView {
    TyView::float(FloatFmt::F64, 8, 8)
}

#[test]
fn lp64d_preserves_all_twelve_float_registers_at_abi_flen() {
    let registry = forge_abi::builtin::registry().unwrap();
    for signature in [
        Signature::new(vec![], None),
        Signature::new(vec![("f".into(), fp())], Some(fp())),
    ] {
        let plan = registry
            .plan(&common::riscv64(), "lp64d", &signature)
            .unwrap();
        assert_eq!(
            plan.revision.as_ref().map(|revision| revision.as_str()),
            Some("forge-lp64d-4"),
            "共享 XLEN 规则仍须保留浮点保存与源顺序结果地址契约"
        );
        let saved: Vec<_> = plan
            .callee_saved
            .regs
            .iter()
            .filter(|reg| reg.class.is_fp())
            .collect();
        let expected = [8, 9, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27];
        assert_eq!(
            saved.iter().map(|reg| reg.slot).collect::<Vec<_>>(),
            expected
        );
        assert!(saved.iter().all(|reg| reg.class.bits() == 64));
        assert!(saved.iter().all(|reg| {
            plan.clobbers
                .iter()
                .all(|clobber| clobber.reg != reg.preg())
        }));
        for slot in [0, 1, 7, 10, 17, 28, 31] {
            assert!(
                plan.clobbers
                    .iter()
                    .any(|clobber| clobber.reg.num == slot && clobber.reg.class.is_fp())
            );
        }
    }
}

fn plan(ints: usize, floats: usize, object: TyView, variadic: bool) -> AbiPlan {
    let mut params: Vec<_> = (0..ints)
        .map(|i| (format!("i{i}"), TyView::int(8, 8)))
        .collect();
    params.extend((0..floats).map(|i| (format!("f{i}"), fp())));
    let fixed = params.len();
    params.extend([("object".into(), object), ("tail".into(), fp())]);
    let mut sig = Signature::new(params, None);
    if variadic {
        sig = sig.variadic(fixed);
    }
    forge_abi::builtin::registry()
        .unwrap()
        .plan(&common::riscv64(), "lp64d", &sig)
        .unwrap()
}

fn regs(place: &Placement) -> Vec<&str> {
    place.reg_refs().map(|reg| reg.name.as_str()).collect()
}

#[test]
fn ninth_scalar_float_falls_back_to_integer_register_then_stack() {
    for ints in 0..=9 {
        let p = plan(ints, 8, fp(), false);
        let object = &p.args[ints + 8];
        if ints < 8 {
            assert_eq!(regs(&object.place), [format!("X{}", 10 + ints)]);
            // 单寄存器标量沿原始参数类型搬运，不额外生成聚合片段。
            assert!(object.parts.is_empty());
        } else {
            assert_eq!(object.place.stack_offset(), Some(((ints - 8) * 8) as i32));
        }
    }
}

#[test]
fn failed_two_float_probe_keeps_last_float_register_for_next_argument() {
    let object = TyView::agg(8, vec![fp(), fp()]);
    for ints in 0..=8 {
        let p = plan(ints, 7, object.clone(), false);
        let arg = &p.args[ints + 7];
        match ints {
            0..=6 => {
                assert_eq!(
                    regs(&arg.place),
                    [format!("X{}", 10 + ints), format!("X{}", 11 + ints)]
                );
                assert!(
                    arg.parts
                        .iter()
                        .all(|part| matches!(part.carrier, Carrier::Integer { bits: 64 }))
                );
            }
            7 => assert!(matches!(
                arg.place,
                Placement::RegStack {
                    split: 8,
                    size: 8,
                    ..
                }
            )),
            _ => assert_eq!(arg.place.stack_offset(), Some(0)),
        }
        assert_eq!(regs(&p.args[ints + 8].place), ["F17"]);
    }
}

#[test]
fn different_float_formats_and_nested_fields_preserve_offsets_in_both_directions() {
    let small = TyView::float(FloatFmt::F32, 4, 4);
    let nested = TyView::aggregate(
        16,
        8,
        vec![
            TyField::new(0, TyView::agg(4, vec![small])),
            TyField::new(8, fp()),
        ],
    );
    let registry = forge_abi::builtin::registry().unwrap();
    let signature = Signature::new(vec![("object".into(), nested.clone())], Some(nested));
    let p = registry
        .plan(&common::riscv64(), "lp64d", &signature)
        .unwrap();
    assert_eq!(regs(&p.args[0].place), ["F10", "F11"]);
    assert_eq!(
        p.args[0]
            .parts
            .iter()
            .map(|part| (part.offset, part.size))
            .collect::<Vec<_>>(),
        [(0, 4), (8, 8)]
    );
    assert_eq!(p.ret_parts[0], p.args[0].parts);
    assert!(matches!(p.ret, forge_abi::RetLoc::RegPair { .. }));
    // 完整规则传输不得把有资源条件的字段表示重新解释成同质聚合。
    let decoded =
        forge_abi::AbiRegistry::decode_snapshot(&registry.encode_snapshot().unwrap()).unwrap();
    assert_eq!(
        decoded
            .plan(&common::riscv64(), "lp64d", &signature)
            .unwrap(),
        p
    );
}

#[test]
fn mixed_fields_allocate_in_object_order_and_rollback_both_pools() {
    for reverse in [false, true] {
        let fields = if reverse {
            vec![TyView::int(8, 8), fp()]
        } else {
            vec![fp(), TyView::int(8, 8)]
        };
        let object = TyView::agg(8, fields);
        let available = plan(0, 0, object.clone(), false);
        let expected = if reverse {
            ["X10", "F10"]
        } else {
            ["F10", "X10"]
        };
        assert_eq!(regs(&available.args[0].place), expected);
        let signature = Signature::new(vec![], Some(object.clone()));
        let returned = forge_abi::builtin::registry()
            .unwrap()
            .plan(&common::riscv64(), "lp64d", &signature)
            .unwrap();
        let forge_abi::RetLoc::RegPair { lo, hi } = &returned.ret else {
            panic!("{:?}", returned.ret)
        };
        assert_eq!([lo.name.as_str(), hi.name.as_str()], expected);

        let no_int = plan(8, 0, object.clone(), false);
        assert_eq!(no_int.args[8].place.stack_offset(), Some(0));
        assert_eq!(regs(&no_int.args[9].place), ["F10"]);
        let no_float = plan(0, 8, object, false);
        assert_eq!(regs(&no_float.args[8].place), ["X10", "X11"]);
        assert_eq!(regs(&no_float.args[9].place), ["X12"]);
    }
}

#[test]
fn unnamed_fields_use_integer_rules_even_with_free_float_registers() {
    for object in [
        TyView::agg(8, vec![fp(), fp()]),
        TyView::agg(8, vec![fp(), TyView::int(8, 8)]),
    ] {
        let p = plan(1, 0, object, true);
        assert_eq!(regs(&p.args[1].place), ["X11", "X12"]);
        assert!(
            p.args[1]
                .parts
                .iter()
                .all(|part| matches!(part.carrier, Carrier::Integer { bits: 64 }))
        );
    }
}

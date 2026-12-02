//! LP64D 整数边界按 psABI 和 Clang rv64gc/lp64d 的独立汇编核对。
mod common;
use forge_abi::{Placement, RetLoc, Signature, TyView};

#[test]
fn invalid_alignment_contracts_are_rejected_at_rule_boundary() {
    for invalid in [0, 3, 6] {
        let text = format!(
            "name = 'bad'\nclassify = [{{ when = {{ kind = 'int' }}, do = {{ direct = {{ pool = 'int', start_align = {{ slots = {invalid} }} }} }} }}]"
        );
        assert!(
            forge_abi::AbiRules::from_toml(&text)
                .unwrap()
                .validate()
                .is_err()
        );
        let mut rules = forge_abi::AbiRegistry::with_builtin_rules()
            .unwrap()
            .rules("lp64d")
            .unwrap()
            .clone();
        let mut shape = forge_abi::rules::preset_va_shape("riscv_save_area")
            .unwrap()
            .clone();
        shape.int_arg.align = forge_abi::rules::VaArgAlign::Capped { max: invalid };
        rules.hidden.va_list = Some(forge_abi::rules::VaListDecl::Shape(Box::new(shape)));
        assert!(rules.validate().is_err());
    }
}

fn plan(prefix: usize, object: TyView, variadic: bool) -> forge_abi::AbiPlan {
    let mut params: Vec<_> = (0..prefix)
        .map(|i| (format!("p{i}"), TyView::int(8, 8)))
        .collect();
    params.push(("object".into(), object));
    params.push(("tail".into(), TyView::int(8, 8)));
    let mut sig = Signature::new(params, None);
    if variadic {
        sig = sig.variadic(1);
    }
    forge_abi::builtin::registry()
        .unwrap()
        .plan(&common::riscv64(), "lp64d", &sig)
        .unwrap()
}

#[test]
fn named_wide_integer_and_aggregate_use_last_register_then_stack() {
    for object in [
        TyView::int(16, 16),
        TyView::agg(8, vec![TyView::int(8, 8); 2]),
    ] {
        for prefix in 0..=9 {
            let p = plan(prefix, object.clone(), false);
            let arg = &p.args[prefix];
            match prefix {
                0..=6 => {
                    let regs: Vec<_> = arg.place.reg_refs().map(|r| r.name.as_str()).collect();
                    assert_eq!(
                        regs,
                        [format!("X{}", 10 + prefix), format!("X{}", 11 + prefix)]
                    );
                    assert_eq!(
                        arg.parts
                            .iter()
                            .map(|p| (p.offset, p.size))
                            .collect::<Vec<_>>(),
                        [(0, 8), (8, 8)]
                    );
                }
                7 => {
                    let Placement::RegStack {
                        regs,
                        split,
                        offset,
                        size,
                        align,
                    } = &arg.place
                    else {
                        panic!("{:?}", arg.place)
                    };
                    assert_eq!(regs[0].name, "X17");
                    assert_eq!((*split, *offset, *size, *align), (8, 0, 8, 8));
                    assert_eq!(arg.parts[0].offset, 0);
                    assert!(matches!(
                        p.args[prefix + 1].place,
                        Placement::Stack { offset: 8, .. }
                    ));
                }
                _ => {
                    let expected = if prefix == 8 { 0 } else { object.align as i32 };
                    assert_eq!(arg.place.stack_offset(), Some(expected));
                    assert_eq!(p.args[prefix + 1].place.stack_offset(), Some(expected + 16));
                }
            }
        }
    }
}

#[test]
fn wide_return_is_two_registers_and_larger_integer_is_indirect() {
    let registry = forge_abi::builtin::registry().unwrap();
    for size in [16, 24, 32] {
        let object = TyView::int(size, 16);
        let signature = Signature::new(vec![("value".into(), object.clone())], Some(object));
        let p = registry
            .plan(&common::riscv64(), "lp64d", &signature)
            .unwrap();
        if size == 16 {
            let RetLoc::RegPair { lo, hi } = &p.ret else {
                panic!("{:?}", p.ret)
            };
            assert_eq!((lo.name.as_str(), hi.name.as_str()), ("X10", "X11"));
            assert_eq!(p.args[0].parts, p.ret_parts[0]);
        } else {
            assert!(matches!(p.ret, RetLoc::Indirect { size: found, .. } if found == size));
            assert_eq!(
                p.hidden
                    .sret
                    .as_ref()
                    .and_then(forge_abi::PointerLoc::as_reg)
                    .unwrap()
                    .name,
                "X10"
            );
            assert_eq!(p.args[0].place.indirect_ptr().unwrap().name, "X11");
        }
    }
}

#[test]
fn variadic_alignment_skips_odd_slot_and_exhaustion_is_sticky() {
    for prefix in 1..=9 {
        let p = plan(prefix, TyView::int(16, 16), true);
        let arg = &p.args[prefix];
        if prefix <= 6 {
            let first = prefix.next_multiple_of(2) + 10;
            assert_eq!(
                arg.place
                    .reg_refs()
                    .map(|r| r.name.clone())
                    .collect::<Vec<_>>(),
                [format!("X{first}"), format!("X{}", first + 1)]
            );
        } else {
            let expected = if prefix <= 8 { 0 } else { 16 };
            assert_eq!(arg.place.stack_offset(), Some(expected));
            assert_eq!(p.args[prefix + 1].place.stack_offset(), Some(expected + 16));
        }
        assert_eq!(
            p.va_area.as_ref().unwrap().arg_rules.int.align,
            forge_abi::rules::VaArgAlign::Capped { max: 16 }
        );
    }
    // 未过对齐的双字聚合按整数约定允许拆分，不应套用 i128 的偶数槽要求。
    let p = plan(7, TyView::agg(8, vec![TyView::int(8, 8); 2]), true);
    assert!(matches!(
        p.args[7].place,
        Placement::RegStack {
            split: 8,
            offset: 0,
            ..
        }
    ));
}

#[test]
fn indirect_variadic_integer_and_aggregate_consume_one_pointer_slot() {
    for prefix in [1, 7, 8, 9] {
        for aggregate in [false, true] {
            let object = if aggregate {
                TyView::agg(16, vec![TyView::int(8, 8); 4])
            } else {
                TyView::int(32, 16)
            };
            let p = plan(prefix, object, true);
            let place = &p.args[prefix].place;
            if prefix < 8 {
                assert_eq!(
                    place.indirect_ptr().unwrap().name,
                    format!("X{}", prefix + 10)
                );
            } else {
                let Placement::Indirect {
                    pointer:
                        forge_abi::PointerLoc::Stack {
                            offset,
                            size,
                            align,
                        },
                    ..
                } = place
                else {
                    panic!("{place:?}")
                };
                assert_eq!((*offset, *size, *align), ((prefix as i32 - 8) * 8, 8, 8));
            }
            let tail = &p.args[prefix + 1].place;
            if prefix < 7 {
                assert_eq!(
                    tail.reg_refs().next().unwrap().name,
                    format!("X{}", prefix + 11)
                );
            } else {
                assert_eq!(tail.stack_offset(), Some((prefix as i32 - 7) * 8));
            }
            let rules = &p.va_area.as_ref().unwrap().arg_rules;
            let rule = if aggregate {
                let Some(forge_abi::plan::VaAggregateArgRule::Linear { rule }) = rules.aggregate
                else {
                    panic!("linear")
                };
                rule
            } else {
                rules.int
            };
            assert_eq!(
                rule.passing,
                forge_abi::rules::VaArgPassing::IndirectAbove { bytes: 16 }
            );
        }
    }
}

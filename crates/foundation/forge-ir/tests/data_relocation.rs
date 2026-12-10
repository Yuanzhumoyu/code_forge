use forge_ir::{
    DataBinaryOp as Op, DataExpression as Expr, DataExpressionKind as Kind,
    DataRelocation as Reloc, Endianness, Module, util::big::Big,
};

fn symbol(bits: u32, name: &str) -> Expr {
    Expr {
        bits,
        kind: Kind::Symbol {
            name: name.into(),
            addr_space: 0,
        },
    }
}

#[test]
fn pointer_authentication_is_validated_before_retaining_unsupported_semantics() {
    for (arguments, message) in [
        ("i64 0, i32 0", "base pointer"),
        ("ptr @base, i64 0", "key"),
        ("ptr @base, i32 0, i32 0", "integer discriminator"),
        ("ptr @base, i32 0, i64 0, i64 0", "address discriminator"),
    ] {
        let source = format!("@base = global i8 0 @p = constant ptr ptrauth ({arguments})");
        let err = forge_ir_llvm::parse_module(&source)
            .err()
            .expect("invalid ptrauth must be rejected")
            .to_string();
        assert!(err.contains(message), "{err}");
    }
    let module = forge_ir_llvm::parse_module(
        "@base = global i8 0 @p = constant ptr ptrauth (ptr @base, i32 0)",
    )
    .unwrap();
    let global = module.get_global(module.find_global("p").unwrap()).unwrap();
    let forge_ir::GlobalInitExpression::LinkTime { relocations, .. } =
        global.init_expression.as_ref().unwrap()
    else {
        panic!()
    };
    assert!(matches!(relocations[0].value.kind, Kind::Unsupported(_)));
    let error = relocations[0].value.validate().unwrap_err();
    assert_eq!(
        error.gap_id().as_deref(),
        Some("ABI_DATA_EXPRESSION_PROVIDER")
    );
}

#[test]
fn missing_expression_provider_keeps_identity_and_rejects_before_resolution() {
    let expression = Expr {
        bits: 8,
        kind: Kind::Unsupported("missing provider".into()),
    };
    expression.validate_structure().unwrap();
    let error = expression
        .evaluate(&|_, _| panic!("unsupported expression cannot resolve symbols"))
        .unwrap_err();
    assert_eq!(
        error.gap_id().as_deref(),
        Some("ABI_DATA_EXPRESSION_PROVIDER")
    );
    assert!(error.to_string().contains("missing provider"));
    let mut bytes = [0x5a; 4];
    let relocations = [
        Reloc {
            offset: 0,
            value: symbol(8, "good"),
        },
        Reloc {
            offset: 2,
            value: expression,
        },
    ];
    let error = Reloc::apply_all(&relocations, &mut bytes, Endianness::Big, |_, _| {
        panic!("all providers must be checked before resolving")
    })
    .unwrap_err();
    assert_eq!(
        error.gap_id().as_deref(),
        Some("ABI_DATA_EXPRESSION_PROVIDER")
    );
    assert_eq!(bytes, [0x5a; 4]);
    let malformed = Expr {
        bits: 0,
        kind: Kind::Unsupported("missing provider".into()),
    };
    assert_eq!(
        malformed.validate().unwrap_err().gap_id(),
        None,
        "畸形表达式先于提供者能力检查"
    );
}

#[test]
fn bare_symbol_initializers_compose_with_linkage_address_space_and_comments() {
    let source = r#"
@external = external global ptr
@data ; definition head can cross whitespace and comments
= global i32 42
@a = private constant ptr @data
@b = internal global ptr @a
@c = addrspace(7) constant ptr addrspace(7) @d
@d = external addrspace(7) global i8
"#;
    let module = forge_ir_llvm::parse_module(source).unwrap();
    assert_eq!(module.global_count(), 6);
    let reparsed = forge_ir_llvm::parse_module(
        &forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint).expect("print"),
    )
    .unwrap();
    for name in ["a", "b", "c"] {
        let original = module
            .get_global(module.find_global(name).unwrap())
            .unwrap();
        let restored = reparsed
            .get_global(reparsed.find_global(name).unwrap())
            .unwrap();
        assert_eq!(original.init_expression, restored.init_expression);
    }
    assert!(
        module
            .get_global(module.find_global("external").unwrap())
            .unwrap()
            .init
            .is_none()
    );
}

#[test]
fn binary_rejects_malformed_expression_trees_and_truncated_relocations() {
    for value in [
        Expr::integer(0, 1),
        Expr {
            bits: 8,
            kind: Kind::Integer(Big::F_ONE),
        },
        Expr {
            bits: 8,
            kind: Kind::Binary {
                op: Op::Add,
                lhs: Box::new(Expr::integer(8, 1)),
                rhs: Box::new(Expr::integer(16, 2)),
            },
        },
        symbol(8, ""),
    ] {
        let mut module = Module::new();
        let mut global =
            forge_ir::GlobalVariable::mutable("bad", forge_ir::TypeId::I8).with_init(vec![0]);
        global.init_expression = Some(forge_ir::GlobalInitExpression::LinkTime {
            text: "diagnostic text".into(),
            relocations: vec![Reloc { offset: 0, value }],
        });
        module.add_global(global).unwrap();
        assert!(Module::from_binary(&module.to_binary()).is_err());
    }
    let module = forge_ir_llvm::parse_module("@a = global ptr @b @b = global i8 1").unwrap();
    let bytes = module.to_binary();
    for end in 0..bytes.len() {
        assert!(Module::from_binary(&bytes[..end]).is_err(), "{end}");
    }
}
fn binary(op: Op, lhs: Expr, rhs: Expr) -> Expr {
    Expr {
        bits: lhs.bits,
        kind: Kind::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        },
    }
}

#[test]
fn arbitrary_width_fields_and_signed_resize_obey_each_node_width() {
    for bits in [8, 16, 24, 32, 64, 128, 256, 1024] {
        for endian in [Endianness::Little, Endianness::Big] {
            let value = binary(Op::Add, symbol(bits, "base"), Expr::integer(bits, -3));
            let size = bits.div_ceil(8) as usize;
            let mut bytes = vec![0x5a; size + 2];
            Reloc::apply_all(&[Reloc { offset: 1, value }], &mut bytes, endian, |_, _| {
                Ok(Big::from(0x43))
            })
            .unwrap();
            let mut expected = vec![0; size];
            expected[if endian == Endianness::Little {
                0
            } else {
                size - 1
            }] = 0x40;
            assert_eq!(&bytes[1..1 + size], expected);
            assert_eq!((bytes[0], bytes[size + 1]), (0x5a, 0x5a));
            let signed = Expr {
                bits: bits * 2,
                kind: Kind::Resize {
                    value: Box::new(Expr::integer(bits, -1)),
                    signed: true,
                },
            };
            assert_eq!(
                signed.evaluate(&|_, _| unreachable!()).unwrap(),
                Big::from(-1).truncate_to_bits(bits * 2)
            );
        }
    }
    let value = binary(Op::Sub, symbol(256, "a"), symbol(256, "b"));
    let base = Big::U_ONE << 200usize;
    assert_eq!(
        value
            .evaluate(&|name, _| Ok(base.clone() + Big::from(if name == "a" { 19 } else { 7 })))
            .unwrap(),
        Big::from(12u32)
    );
}

#[test]
fn arithmetic_boundaries_follow_ir_semantics_at_arbitrary_widths() {
    for bits in [3, 8, 24, 32, 64, 128, 256, 1024] {
        let all_ones = Big::from(-1).truncate_to_bits(bits);
        let minimum = Big::U_ONE << (bits - 1) as usize;
        for op in [Op::UDiv, Op::SDiv, Op::URem, Op::SRem] {
            let expression = binary(op, symbol(bits, "value"), Expr::integer(bits, 0));
            let result = expression.evaluate(&|_, _| Ok(minimum.clone())).unwrap();
            assert_eq!(
                result,
                if matches!(op, Op::URem | Op::SRem) {
                    minimum.clone()
                } else {
                    all_ones.clone()
                }
            );
        }
        for count in [Big::from(bits), all_ones.clone()] {
            for op in [Op::Shl, Op::LShr, Op::AShr] {
                let expression = binary(
                    op,
                    symbol(bits, "value"),
                    Expr::integer(bits, count.clone()),
                );
                let result = expression.evaluate(&|_, _| Ok(minimum.clone())).unwrap();
                assert_eq!(
                    result,
                    if op == Op::AShr {
                        all_ones.clone()
                    } else {
                        Big::U_ZERO
                    }
                );
            }
        }
        for (op, expected) in [(Op::SDiv, minimum.clone()), (Op::SRem, Big::U_ZERO)] {
            let expression = binary(op, symbol(bits, "value"), Expr::integer(bits, -1));
            assert_eq!(
                expression.evaluate(&|_, _| Ok(minimum.clone())).unwrap(),
                expected
            );
        }
    }
}

#[test]
fn expression_failure_never_partially_modifies_the_object() {
    for value in [
        symbol(8, "overflow"),
        Expr {
            bits: 8,
            kind: Kind::Unsupported("missing provider".into()),
        },
    ] {
        let mut bytes = [0x5a; 4];
        let relocations = [
            Reloc {
                offset: 0,
                value: symbol(8, "good"),
            },
            Reloc { offset: 2, value },
        ];
        assert!(
            Reloc::apply_all(&relocations, &mut bytes, Endianness::Little, |name, _| Ok(
                Big::from(if name == "overflow" { 256 } else { 7 })
            ))
            .is_err()
        );
        assert_eq!(bytes, [0x5a; 4]);
    }
    for offsets in [[0, 0], [0, 4], [0, u64::MAX]] {
        let mut bytes = [0x5a; 4];
        let relocations = offsets.map(|offset| Reloc {
            offset,
            value: symbol(8, "good"),
        });
        assert!(
            Reloc::apply_all(&relocations, &mut bytes, Endianness::Big, |_, _| Ok(
                Big::from(7)
            ))
            .is_err()
        );
        assert_eq!(bytes, [0x5a; 4]);
    }
}

#[test]
fn parsed_nested_gep_and_symbol_difference_survive_binary_without_text_evaluation() {
    for bits in [8, 16, 24, 32, 64, 128, 256] {
        for endian in ["e", "E"] {
            let source = format!(
                r#"target datalayout = "{endian}-p:{bits}:8-i24:32"
@base = global [4 x i24] zeroinitializer
@other = external global i24
@table = constant <{{ i8, ptr, ptr }}> <{{ i8 7, ptr getelementptr ([4 x i24], ptr @base, i32 0, i32 2), ptr getelementptr (i24, ptr @other, i8 -1) }}>
@delta = global i{bits} sub (i{bits} ptrtoint (ptr @other to i{bits}), i{bits} ptrtoint (ptr @base to i{bits}))
"#
            );
            let module = forge_ir_llvm::parse_module(&source).unwrap();
            let text = forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint)
                .expect("print");
            let reparsed =
                forge_ir_llvm::parse_module(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
            let binary = Module::from_binary(&module.to_binary()).unwrap();
            for candidate in [&module, &reparsed, &binary] {
                for (name, expected_values) in [
                    (
                        "table",
                        vec![(1usize, 0x28u8), (1 + bits as usize / 8, 0x2c)],
                    ),
                    ("delta", vec![(0, 0x10)]),
                ] {
                    let global = candidate
                        .get_global(candidate.find_global(name).unwrap())
                        .unwrap();
                    let forge_ir::GlobalInitExpression::LinkTime { relocations, .. } =
                        global.init_expression.as_ref().unwrap()
                    else {
                        panic!()
                    };
                    let mut bytes = global.init.clone().unwrap();
                    let order = if endian == "e" {
                        Endianness::Little
                    } else {
                        Endianness::Big
                    };
                    Reloc::apply_all(relocations, &mut bytes, order, |name, _| {
                        Ok(Big::from(if name == "base" { 0x20 } else { 0x30 }))
                    })
                    .unwrap();
                    for (offset, value) in expected_values {
                        let index = offset
                            + if endian == "e" {
                                0
                            } else {
                                bits as usize / 8 - 1
                            };
                        assert_eq!(bytes[index], value, "{source}");
                        for (i, &byte) in bytes
                            .iter()
                            .enumerate()
                            .skip(offset)
                            .take(bits as usize / 8)
                        {
                            if i != index {
                                assert_eq!(byte, 0);
                            }
                        }
                    }
                    if name == "table" {
                        assert_eq!(bytes[0], 7);
                    }
                }
            }
        }
    }
}

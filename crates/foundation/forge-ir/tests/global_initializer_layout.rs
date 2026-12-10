//! 字节期望独立写出；只比较两次解析会让编码器与打印器的同类错误互相掩盖。
use forge_ir::Module;
use forge_ir_llvm::parse_module;

fn data<'a>(module: &'a Module, name: &str) -> &'a [u8] {
    module
        .get_global(module.find_global(name).unwrap())
        .unwrap()
        .init
        .as_deref()
        .unwrap()
}

fn roundtrip(module: Module) {
    let text =
        forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint).expect("print");
    let loaded = parse_module(&text).unwrap_or_else(|error| panic!("{error}\n{text}"));
    for (_, global) in module.iter_globals() {
        assert_eq!(
            data(&loaded, &global.name),
            global.init.as_deref().unwrap(),
            "{}",
            global.name
        );
    }
    let binary = Module::from_binary(&module.to_binary()).unwrap();
    for (_, global) in module.iter_globals() {
        assert_eq!(
            data(&binary, &global.name),
            global.init.as_deref().unwrap(),
            "{}",
            global.name
        );
    }
    assert_eq!(
        forge_ir::text::TextExt::to_text(&loaded, &forge_ir_llvm_text::LlvmPrint).expect("print"),
        text
    );
}

#[test]
fn nested_symbolic_initializers_preserve_link_time_state_through_text_and_binary() {
    use forge_ir::ir::function::GlobalInitExpression;
    for bits in [8, 16, 32, 64, 128] {
        for endian in ["e", "E"] {
            let source = format!(
                r#"target datalayout = "{endian}-p:{bits}:8"
@base = global i8 9
@symbolic = global [1 x <{{ i8, ptr }}>] [<{{ i8, ptr }}> <{{ i8 7, ptr bitcast (ptr @base to ptr) }}>]
@literal = global ptr inttoptr (i64 42 to ptr)
"#
            );
            let module = parse_module(&source).unwrap();
            let text = forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint)
                .expect("print");
            let reparsed = parse_module(&text).unwrap_or_else(|error| panic!("{error}\n{text}"));
            let binary = Module::from_binary(&module.to_binary()).unwrap();
            for candidate in [&module, &reparsed, &binary] {
                let symbolic = candidate
                    .get_global(candidate.find_global("symbolic").unwrap())
                    .unwrap();
                let Some(GlobalInitExpression::LinkTime {
                    text: expression,
                    relocations,
                }) = &symbolic.init_expression
                else {
                    panic!("nested symbol was lost: {text}");
                };
                assert!(expression.contains("@base"));
                assert_eq!(relocations.len(), 1);
                assert_eq!(relocations[0].offset, 1);
                let literal = candidate
                    .get_global(candidate.find_global("literal").unwrap())
                    .unwrap();
                assert!(matches!(
                    literal.init_expression,
                    Some(GlobalInitExpression::Evaluated(_))
                ));
                let expected = if endian == "e" { 0 } else { bits / 8 - 1 };
                assert_eq!(literal.init.as_ref().unwrap()[expected], 42);
            }
            assert_eq!(
                forge_ir::text::TextExt::to_text(&reparsed, &forge_ir_llvm_text::LlvmPrint)
                    .expect("print"),
                text
            );
            assert_eq!(
                forge_ir::text::TextExt::to_text(&binary, &forge_ir_llvm_text::LlvmPrint)
                    .expect("print"),
                text
            );
        }
    }
}

#[test]
fn array_stride_packed_fields_and_nested_tail_padding_use_target_layout() {
    for pointer_bits in [8, 16, 32, 64, 128] {
        for endian in ["e", "E"] {
            let source = format!(
                r#"target datalayout = "{endian}-p:{pointer_bits}:8-i24:32-a:128"
@array = global [2 x i24] [i24 66051, i24 263430]
@packed = global <{{i24, i8}}> <{{i24 66051, i8 7}}>
@nested = global [2 x {{i24, i8}}] [{{i24, i8}} {{i24 66051, i8 7}}, {{i24, i8}} {{i24 263430, i8 8}}]
"#
            );
            let module = parse_module(&source).unwrap();
            let (first, second) = if endian == "e" {
                ([3, 2, 1], [6, 5, 4])
            } else {
                ([1, 2, 3], [4, 5, 6])
            };
            assert_eq!(
                data(&module, "array"),
                [
                    first[0], first[1], first[2], 0, second[0], second[1], second[2], 0
                ]
            );
            assert_eq!(
                data(&module, "packed"),
                [first[0], first[1], first[2], 0, 7]
            );
            let mut nested = [0u8; 32];
            nested[..3].copy_from_slice(&first);
            nested[4] = 7;
            nested[16..19].copy_from_slice(&second);
            nested[20] = 8;
            assert_eq!(data(&module, "nested"), nested);
            roundtrip(module);
        }
    }
}

#[test]
fn scalar_values_respect_byte_order_and_address_space_widths() {
    for endian in ["e", "E"] {
        for pointer_bits in [8, 16, 32, 64, 128] {
            let module = parse_module(&format!(
                r#"target datalayout = "{endian}-p:{pointer_bits}:8-p7:32:32"
@p = global ptr inttoptr (i64 258 to ptr)
@other = global ptr addrspace(7) inttoptr (i64 16909060 to ptr addrspace(7))
@null = global ptr null
@negative = global i128 -2
@huge = global i128 1512366075204170929049582354406559215
@float = global float 1.5
@half = global half 1.5
@i5 = global i5 -1
"#
            ))
            .unwrap();
            let mut pointer = vec![0; pointer_bits / 8];
            pointer[0] = 2;
            if pointer.len() > 1 {
                pointer[1] = 1;
            }
            let mut negative = [255; 16];
            negative[0] = 254;
            let mut huge = [
                0xef, 0xcd, 0xab, 0x89, 0x67, 0x45, 0x23, 0x01, 0xef, 0xcd, 0xab, 0x89, 0x67, 0x45,
                0x23, 0x01,
            ];
            let mut other = [4, 3, 2, 1];
            let mut float = [0, 0, 192, 63];
            let mut half = [0, 62];
            if endian == "E" {
                pointer.reverse();
                negative.reverse();
                huge.reverse();
                other.reverse();
                float.reverse();
                half.reverse();
            }
            assert_eq!(data(&module, "p"), pointer);
            assert_eq!(data(&module, "other"), other);
            assert_eq!(data(&module, "null"), vec![0; pointer_bits / 8]);
            assert_eq!(data(&module, "negative"), negative);
            assert_eq!(data(&module, "huge"), huge);
            assert_eq!(data(&module, "float"), float);
            assert_eq!(data(&module, "half"), half);
            assert_eq!(data(&module, "i5"), [31]);
            roundtrip(module);
        }
    }
}

#[test]
fn vector_lanes_use_access_size_and_strings_use_allocation_stride() {
    for endian in ["e", "E"] {
        let module = parse_module(&format!(
            r#"target datalayout = "{endian}-p:32:32-i8:16-i24:32"
@v = global <2 x i24> <i24 66051, i24 263430>
@s = global <2 x i24> splat (i24 66051)
@text = global [2 x i8] c"ab"
"#
        ))
        .unwrap();
        assert_eq!(
            data(&module, "v"),
            if endian == "e" {
                [3, 2, 1, 6, 5, 4]
            } else {
                [1, 2, 3, 4, 5, 6]
            }
        );
        assert_eq!(
            data(&module, "s"),
            if endian == "e" {
                [3, 2, 1, 3, 2, 1]
            } else {
                [1, 2, 3, 1, 2, 3]
            }
        );
        assert_eq!(data(&module, "text"), [b'a', 0, b'b', 0]);
        roundtrip(module);
    }
}

#[test]
fn constant_gep_uses_complete_first_object_and_signed_target_width_indices() {
    for endian in ["e", "E"] {
        for bits in [8, 16, 32, 64, 128] {
            let module = parse_module(&format!(r#"target datalayout = "{endian}-p:{bits}:8-i24:32"
@array = global ptr getelementptr ([3 x i24], ptr null, i32 2, i32 1)
@field = global ptr getelementptr ({{i24, i8}}, ptr null, i32 1, i32 1)
@negative = global ptr getelementptr (i24, ptr null, i8 255)
@vector = global <2 x ptr> getelementptr ([3 x i24], <2 x ptr> zeroinitializer, <2 x i32> <i32 1, i32 2>, <2 x i32> <i32 2, i32 0>)
@cast = global <2 x i32> bitcast (<4 x i16> <i16 -1, i16 -1, i16 -1, i16 -1> to <2 x i32>)
"#)).unwrap();
            let bytes = bits / 8;
            let encode = |low, negative| {
                let mut out = vec![if negative { 255 } else { 0 }; bytes];
                out[0] = low;
                if endian == "E" {
                    out.reverse();
                }
                out
            };
            assert_eq!(data(&module, "array"), encode(28, false));
            assert_eq!(data(&module, "field"), encode(12, false));
            assert_eq!(data(&module, "negative"), encode(252, true));
            assert_eq!(
                data(&module, "vector"),
                [encode(20, false), encode(24, false)].concat()
            );
            assert_eq!(data(&module, "cast"), [255; 8]);
            roundtrip(module);
        }
    }
}

#[test]
fn malformed_initializer_is_rejected_instead_of_padded_or_truncated() {
    for source in [
        "@s = global [4 x i8] c\"abc\"",
        "@s = global [2 x i8] c\"abc\"",
        "@s = global i32 null",
        "@s = global {i8, i8} {i8 1}",
        "@s = global {i8} {i32 1}",
        "@s = global {i8} {i8 %local}",
        "@s = global <2 x i32> <float 1.0, float 2.0>",
        "@s = global target(\"spirv.DeviceEvent\") zeroinitializer",
    ] {
        assert!(parse_module(source).is_err(), "accepted {source}");
    }
}

#[test]
fn nested_values_keep_types_wide_integers_and_constant_expressions() {
    for endian in ["e", "E"] {
        let module = parse_module(&format!(r#"target datalayout = "{endian}-p:16:16-i128:8"
@nested = global {{i128, ptr, i1, [2 x i8]}} {{i128 1512366075204170929049582354406559215, ptr inttoptr (i32 258 to ptr), i1 true, [2 x i8] zeroinitializer}}
@wrap = global ptr getelementptr (i8, ptr inttoptr (i32 65535 to ptr), i8 2)
"#)).unwrap();
        let mut wide = [
            0xef, 0xcd, 0xab, 0x89, 0x67, 0x45, 0x23, 0x01, 0xef, 0xcd, 0xab, 0x89, 0x67, 0x45,
            0x23, 0x01,
        ];
        let mut pointer = [2, 1];
        if endian == "E" {
            wide.reverse();
            pointer.reverse();
        }
        let mut expected = vec![0; 22];
        expected[..16].copy_from_slice(&wide);
        expected[16..18].copy_from_slice(&pointer);
        expected[18] = 1;
        assert_eq!(data(&module, "nested"), expected);
        assert_eq!(
            data(&module, "wrap"),
            if endian == "e" { [1, 0] } else { [0, 1] }
        );
        roundtrip(module);
    }
}

fn vectors(module: &Module) -> Vec<(Vec<u8>, forge_ir::Endianness)> {
    module
        .iter_functions()
        .flat_map(|function| {
            function
                .dfg
                .insts()
                .filter_map(|(_, instruction)| {
                    if instruction.opcode != forge_ir::Opcode::Vconst {
                        return None;
                    }
                    let forge_ir::Immediate::Const(id) = instruction.immediates[0] else {
                        panic!("vconst immediate")
                    };
                    Some((
                        function.constants.vector(id).unwrap().to_vec(),
                        function.constants.vector_endian(id).unwrap(),
                    ))
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn instruction_pointer_vectors_keep_nonzero_bytes_and_endian() {
    for bits in [8, 16, 32, 64, 128] {
        for endian in ["e", "E"] {
            let module = parse_module(&format!(
                r#"target datalayout = "{endian}-p:{bits}:8"
define <2 x ptr> @p() {{
entry:
    ret <2 x ptr> getelementptr (i8, <2 x ptr> zeroinitializer, <2 x i32> <i32 258, i32 -1>)
}}
"#
            ))
            .unwrap();
            let mut first = vec![0; bits / 8];
            first[0] = 2;
            if bits > 8 {
                first[1] = 1;
            }
            let order = if endian == "e" {
                forge_ir::Endianness::Little
            } else {
                first.reverse();
                forge_ir::Endianness::Big
            };
            let expected = vec![([first, vec![255; bits / 8]].concat(), order)];
            assert_eq!(vectors(&module), expected);
            let text = forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint)
                .expect("print");
            let reparsed = parse_module(&text).unwrap_or_else(|error| panic!("{error}\n{text}"));
            assert_eq!(vectors(&reparsed), expected, "{text}");
            assert_eq!(
                forge_ir::text::TextExt::to_text(&reparsed, &forge_ir_llvm_text::LlvmPrint)
                    .expect("print"),
                text
            );
        }
    }
}

#[test]
fn malformed_global_bytes_print_a_diagnostic_without_panicking() {
    let mut module = Module::new();
    module
        .add_global(
            forge_ir::GlobalVariable::mutable("g", forge_ir::TypeId::I32).with_init(vec![7]),
        )
        .unwrap();
    let printed =
        forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint).expect("print");
    assert!(printed.contains("<invalid-initializer:"), "{printed}");
    assert!(parse_module(&printed).is_err());
}

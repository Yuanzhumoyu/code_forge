//! 预期值来自字节算术；不按宿主 usize/指针宽度推导目标布局。
use forge_ir::{DataLayout, FloatFmt, Module, TypeField, TypeId, TypeStore};

#[test]
fn object_size_bounds_are_independent_of_pointer_width() {
    for bits in [8, 16, 32, 64, 128] {
        for endian in ["e", "E"] {
            let mut types = TypeStore::with_data_layout(
                DataLayout::parse(&format!("{endian}-p:{bits}:8-i64:64")).unwrap(),
            );
            let last = types.array_ty(TypeId::I8, u64::from(u32::MAX));
            assert_eq!(types.layout(last).unwrap().size, u32::MAX);
            for len in [u64::from(u32::MAX) + 1, u64::MAX] {
                let huge = types.array_ty(TypeId::I8, len);
                assert!(
                    types
                        .layout(huge)
                        .unwrap_err()
                        .to_string()
                        .contains("array size")
                );
            }
            let multiply_overflow = types.array_ty(TypeId::I64, u64::MAX);
            assert!(types.layout(multiply_overflow).is_err());
            let empty = types.struct_anon(vec![], false);
            let many_empty = types.array_ty(empty, u64::MAX);
            assert_eq!(types.layout(many_empty).unwrap().size, 0);
            let field_overflow = types.struct_anon(vec![last, TypeId::I8], true);
            assert!(
                types
                    .layout(field_overflow)
                    .unwrap_err()
                    .to_string()
                    .contains("struct size")
            );
            let padding_overflow = types.struct_anon(vec![last, TypeId::I64], false);
            assert!(
                types
                    .layout(padding_overflow)
                    .unwrap_err()
                    .to_string()
                    .contains("allocation size")
            );
        }
    }
}

#[test]
fn recursion_unknown_types_and_invalid_float_width_are_errors() {
    let mut types = TypeStore::new();
    let recursive = types.struct_named("recursive", vec![], false);
    types.struct_named("recursive", vec![TypeField::new(recursive)], false);
    assert!(
        types
            .layout(recursive)
            .unwrap_err()
            .to_string()
            .contains("recursive")
    );
    assert!(types.layout(TypeId::new(u32::MAX)).is_err());
    let float = types.float_ty_fmt(FloatFmt::new(u8::MAX, u16::MAX));
    assert!(
        types
            .layout(float)
            .unwrap_err()
            .to_string()
            .contains("float width")
    );
}

#[test]
fn repeated_subtypes_do_not_cause_exponential_layout_work() {
    let mut types = TypeStore::new();
    let mut shared = types.struct_anon(vec![], false);
    for _ in 0..100 {
        shared = types.struct_anon(vec![shared, shared], false);
    }
    assert_eq!(types.layout(shared).unwrap().allocation_size, 0);
    types.validate_layouts().unwrap();
}

#[test]
fn whole_table_validation_cannot_hide_deep_types_behind_cached_children() {
    let mut types = TypeStore::new();
    let mut nested = TypeId::I8;
    for _ in 0..260 {
        nested = types.array_ty(nested, 1);
    }
    assert!(
        types
            .layout(nested)
            .unwrap_err()
            .to_string()
            .contains("nesting")
    );
    assert!(
        types
            .validate_layouts()
            .unwrap_err()
            .to_string()
            .contains("nesting")
    );
}

#[test]
fn highest_byte_alignment_roundtrips_in_bit_units() {
    let bits = 1u64 << 34;
    let text = format!("e-p:32:{bits}-i24:{bits}-f80:{bits}-v256:{bits}-a:{bits}-S{bits}");
    let data = DataLayout::parse(&text).unwrap();
    assert_eq!(data.pointer_align(0), 1 << 31);
    assert_eq!(DataLayout::parse(&data.to_string()).unwrap(), data);
    assert!(DataLayout::parse("e-i24:34359738368").is_err());
}

#[test]
fn binary_ingestion_rejects_invalid_numeric_layouts() {
    for case in 0..8 {
        let mut data = DataLayout::x86_32_linux();
        match case {
            0 => {
                data.pointer_layout.insert(0, (0, 4));
            }
            1 => {
                data.pointer_layout.insert(0, (4, 0));
            }
            2 => {
                data.pointer_layout.insert(7, (4, 3));
            }
            3 => {
                data.integer_alignments.insert(24, 3);
            }
            4 => {
                data.vector_alignments.insert(0, 4);
            }
            5 => data.aggregate_align = 3,
            6 => data.stack_align = 3,
            _ => data.native_integer_widths = vec![32, 16],
        }
        let mut module = Module::new();
        module.set_data_layout(data);
        let error = Module::from_binary(&module.to_binary())
            .err()
            .expect("invalid binary layout");
        assert!(
            error.to_string().contains("invalid data layout"),
            "{case}: {error}"
        );
    }
    let module = Module::new();
    module.types.array_ty(TypeId::I64, u64::MAX);
    assert!(
        Module::from_binary(&module.to_binary())
            .err()
            .expect("oversized binary type")
            .to_string()
            .contains("array size")
    );
}

#[test]
fn verifier_reports_layout_failure_before_type_dependent_checks() {
    use forge_ir::{FunctionBuilder, FunctionSignature, TypeContext, Verifier, VerifyError};
    let mut builder = FunctionBuilder::new(
        "bad_layout",
        TypeContext::new(),
        FunctionSignature::new(&[], &[]),
    );
    builder.create_entry_block();
    builder.ret(&[]);
    let function = builder.finish().unwrap();
    function.types.array_ty(TypeId::I64, u64::MAX);
    let errors = Verifier::with_ctx(function.types.clone())
        .verify(&function)
        .unwrap_err();
    assert!(
        matches!(errors.as_slice(), [VerifyError::InvalidLayout { detail }] if detail.contains("array size"))
    );
}

#[test]
#[cfg(feature = "text")]
fn text_rejects_huge_types_before_allocating_initializers_or_building_instructions() {
    for text in [
        "@g = global [4294967296 x i8] zeroinitializer",
        "%Huge = type { [4294967296 x i8] }",
        "define void @f() { entry: %p = alloca [4294967296 x i8]\n ret void\n}",
    ] {
        let error = forge_ir::text::parser::parse_module(text)
            .err()
            .expect("oversized text type");
        assert!(error.to_string().contains("array size"), "{error}");
    }
}

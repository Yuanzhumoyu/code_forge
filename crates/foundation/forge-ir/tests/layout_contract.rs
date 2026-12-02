//! Layout facts must survive serialization and remain independent of pointer width.
use forge_ir::{DataLayout, Endianness, Module, TypeId, TypeStore};

#[test]
fn byte_units_and_complete_layout_survive_text_and_binary() {
    for bits in [8, 16, 32, 64, 128] {
        for endian in ["e", "E"] {
            let text = format!(
                "{endian}-p:{bits}:8-p7:32:16-i24:32-f80:128-v256:256-a:128:128-n8:16:32-S64"
            );
            let layout = DataLayout::parse(&text).unwrap();
            assert_eq!(layout.pointer_size(0), bits / 8);
            assert_eq!(layout.pointer_align(0), 1);
            assert_eq!(layout.pointer_size(7), 4);
            assert_eq!(layout.pointer_align(7), 2);
            assert_eq!(layout.stack_align, 8);
            assert_eq!(layout.aggregate_align, 16);
            assert_eq!(layout.float_align(80), 16);
            assert_eq!(layout.vector_align(256), 32);
            assert_eq!(
                layout.endianness,
                if endian == "e" {
                    Endianness::Little
                } else {
                    Endianness::Big
                }
            );
            assert_eq!(DataLayout::parse(&layout.to_string()).unwrap(), layout);
            let mut module = Module::new();
            module.set_data_layout(layout.clone());
            let loaded = Module::from_binary(&module.to_binary()).unwrap();
            assert_eq!(loaded.data_layout(), layout);
        }
    }
    let layout = DataLayout::parse("e-p7:32:16").unwrap();
    assert_eq!(
        layout.pointer_layout[&0],
        (8, 8),
        "LLVM omitted p0 default is explicit"
    );
    assert_eq!(DataLayout::parse(&layout.to_string()).unwrap(), layout);
}

#[test]
fn malformed_layout_never_becomes_a_plausible_default() {
    for text in [
        "pwrong:32:32",
        "p:0:8",
        "p:52:64",
        "p:32:0",
        "p:32:24",
        "p:32:32:16",
        "p:32:32:32:16",
        "i0:8",
        "i24:0",
        "i24:24",
        "i24:",
        "i24:32:junk",
        "f65536:8",
        "f0:8",
        "v0:8",
        "a:7",
        "a:32:16",
        "a:32:64:128",
        "n8:bad:32",
        "n0",
        "Sbad",
        "S24",
        "eextra",
        "unknown",
        "A1",
        "P1",
        "ni:1",
        "F32",
        "Fx32",
        "Fi0",
        "Fn0",
        "Fi24",
        "Fn32:64",
    ] {
        assert!(DataLayout::parse(text).is_err(), "accepted {text}");
    }
    assert_eq!(DataLayout::parse("a:0:64-S0").unwrap().aggregate_align, 0);
}

#[test]
fn function_address_alignment_does_not_change_pointer_storage_layout() {
    // 地址优化事实不参与类型布局投影；两个模式、不同地址宽度和端序都须成立。
    for bits in [8, 16, 32, 64, 128] {
        for endian in ["e", "E"] {
            let base = format!("{endian}-p:{bits}:8-i64:64");
            let expected = DataLayout::parse(&base).unwrap();
            for spec in ["Fi64", "Fn32"] {
                let layout = DataLayout::parse(&format!("{base}-{spec}")).unwrap();
                assert_eq!(layout, expected);
                let store = TypeStore::with_data_layout(layout);
                assert_eq!(store.size_bytes(TypeId::PTR), bits / 8);
                assert_eq!(store.alignment(TypeId::PTR), 1);
            }
        }
    }
}

#[test]
fn implicit_integer_table_and_natural_vector_alignment_are_distinct() {
    let layout = DataLayout::parse("e-p:32:16").unwrap();
    for (bits, align) in [
        (0, 1),
        (1, 1),
        (8, 1),
        (9, 2),
        (24, 4),
        (40, 8),
        (129, 32),
        (u32::MAX, 1 << 29),
    ] {
        assert_eq!(layout.vector_align(bits), align);
    }
    // LLVM 的隐式 i64 ABI 对齐为 4；更宽整数继承最大已声明宽度的对齐。
    for bits in [24, 40, 64, 128, 129, u32::MAX] {
        assert_eq!(layout.integer_align(bits), 4);
    }
    let custom = DataLayout::parse("p:16:8-i64:64-i128:128").unwrap();
    assert_eq!(custom.integer_align(40), 8);
    assert_eq!(custom.integer_align(65), 16);
    assert_eq!(custom.integer_align(129), 16);
}

#[test]
fn array_stride_and_aggregate_tail_padding_agree_with_field_offsets() {
    for bits in [8, 16, 32, 64, 128] {
        for endian in ["e", "E"] {
            let layout =
                DataLayout::parse(&format!("{endian}-p:{bits}:8-i24:32-a:128-S8")).unwrap();
            let mut store = TypeStore::with_data_layout(layout);
            let i24 = store.int_ty(24);
            assert_eq!(store.size_bytes(i24), 3);
            assert_eq!(store.allocation_size(i24), 4);
            let array = store.array_ty(i24, 3);
            assert_eq!(store.size_bytes(array), 12);
            assert_eq!(store.field_offset(array, 2), Some(8));
            let object = store.struct_anon(vec![i24, TypeId::I8], false);
            assert_eq!(store.field_offset(object, 1), Some(4));
            assert_eq!(store.size_bytes(object), 8);
            assert_eq!(store.allocation_size(object), 16);
            assert_eq!(store.alignment(object), 16);
            let packed = store.struct_anon(vec![i24, TypeId::I8], true);
            assert_eq!(store.field_offset(packed, 1), Some(4));
            assert_eq!(store.size_bytes(packed), 5);
            assert_eq!(store.alignment(packed), 1);
            let vector = store.vector_ty(TypeId::I32, 8);
            let wide = store.struct_anon(vec![vector], false);
            assert_eq!(
                store.alignment(wide),
                32,
                "aggregate minimum cannot lower member alignment"
            );
            assert_eq!(store.size_bytes(wide), 32);
        }
    }
}

#[test]
fn i686_layout_does_not_inherit_lp64_scalar_alignment() {
    let layout = DataLayout::x86_32_linux();
    assert_eq!(layout.integer_align(64), 4);
    assert_eq!(layout.float_align(64), 4);
    assert_eq!(layout.pointer_size(0), 4);
    assert_eq!(layout.stack_align, 16);
    let mut store = TypeStore::with_data_layout(layout);
    let object = store.struct_anon(vec![TypeId::I8, TypeId::I64], false);
    assert_eq!(store.field_offset(object, 1), Some(4));
    assert_eq!(store.size_bytes(object), 12);
}

#[test]
fn narrow_gep_wraparound_cannot_prove_disjoint_memory() {
    use forge_ir::{AliasAnalysis, AliasResult, FunctionBuilder, FunctionSignature, TypeContext};
    for pointer_bits in [8, 16, 32] {
        let mut b =
            FunctionBuilder::new("wrap", TypeContext::new(), FunctionSignature::new(&[], &[]));
        b.set_data_layout(DataLayout::parse(&format!("e-p:{pointer_bits}:8")).unwrap());
        b.create_entry_block();
        let base = b.alloca(TypeId::I8, 1);
        let index = b.constant(1i64 << pointer_bits);
        let same = b.gep(base, &[index], TypeId::I8);
        b.ret(&[]);
        let f = b.finish().unwrap();
        let analysis = AliasAnalysis::new();
        assert_eq!(
            analysis
                .region(&f, base, TypeId::I8)
                .alias(analysis.region(&f, same, TypeId::I8)),
            AliasResult::MayAlias
        );
    }
}

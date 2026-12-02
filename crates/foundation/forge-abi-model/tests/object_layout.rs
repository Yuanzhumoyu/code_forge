//! 布局是目标事实：指针大小、对齐和字段偏移分别验证，不使用宿主布局作期望值。
use forge_abi_model::{TyField, TyKind, TyView};
use forge_ir::ir::data_layout::DataLayout;
use forge_ir::ir::types::TypeStore;
use forge_ir::{Endianness, TypeId};

#[test]
fn float_formats_survive_views_vectors_and_homogeneous_classification() {
    use forge_ir::ir::types::FloatFmt;
    for bytes in [1u32, 2, 3, 4, 8] {
        for endian in [Endianness::Little, Endianness::Big] {
            let mut layout = DataLayout {
                endianness: endian,
                ..Default::default()
            };
            layout
                .pointer_layout
                .insert(0, (bytes, bytes.next_power_of_two()));
            layout.float_alignments.insert(16, 1);
            let mut store = TypeStore::with_data_layout(layout);
            for format in [
                FloatFmt::F16,
                FloatFmt::BF16,
                FloatFmt::new(7, 16),
                FloatFmt::F128,
            ] {
                let id = store.float_ty_fmt(format);
                let view = TyView::from_ir_type(&store, id);
                assert_eq!(view.kind, TyKind::Float { format });
                assert_eq!(view.size, u32::from(format.total_bits()).div_ceil(8));
                let vector = store.vector_ty(id, 3);
                assert_eq!(
                    TyView::from_ir_type(&store, vector).kind,
                    TyKind::Vector {
                        elem: forge_abi_model::Elem::Float { format },
                        lanes: 3,
                    }
                );
                let same = TyView::agg(1, vec![view.clone(); 2]);
                assert_eq!(same.homogeneous_float_members(4), Some(2));
            }
            let f16 = TyView::from_ir_type(&store, TypeId::F16);
            let bf16_id = store.float_ty_fmt(FloatFmt::BF16);
            let bf16 = TyView::from_ir_type(&store, bf16_id);
            assert_eq!((f16.size, f16.align), (bf16.size, bf16.align));
            assert_ne!(f16, bf16);
            let mixed = TyView::agg(1, vec![f16, bf16]);
            assert_eq!(mixed.homogeneous_float_members(4), None);
            assert_eq!(mixed.homogeneous_float_agg(4), None);
        }
    }
}

#[test]
fn natural_alignment_survives_overalignment_packing_and_projection_limits() {
    for bytes in [1, 2, 4, 8] {
        let mut layout = DataLayout::default();
        layout.pointer_layout.insert(0, (bytes, bytes));
        layout.aggregate_align = bytes * 2;
        let mut store = TypeStore::with_data_layout(layout);
        let object = store.struct_anon(vec![TypeId::PTR], false);
        let view = TyView::from_ir_type(&store, object);
        assert_eq!((view.align, view.natural_align), (bytes * 2, bytes));
        let packed = store.struct_anon(vec![TypeId::PTR], true);
        let view = TyView::from_ir_type(&store, packed);
        assert_eq!((view.align, view.natural_align), (1, 1));
        // 成员类型自身已过对齐，外层的自然对齐必须包含该成员要求。
        let outer = store.struct_anon(vec![object], false);
        assert_eq!(TyView::from_ir_type(&store, outer).natural_align, bytes * 2);
        // 多层展开到深度上限，最内层字段被省略，已知自然对齐仍要保留。
        let mut nested = object;
        for _ in 0..4 {
            nested = store.struct_anon(vec![nested], false);
        }
        let mut view = TyView::from_ir_type(&store, nested);
        for _ in 0..4 {
            let TyKind::Aggregate { mut fields } = view.kind else {
                panic!("aggregate")
            };
            view = fields.remove(0).ty;
        }
        assert_eq!((view.align, view.natural_align), (bytes * 2, bytes));
        assert!(matches!(view.kind, TyKind::Aggregate { fields } if fields.is_empty()));
    }
}

#[test]
fn projection_preserves_target_offsets_and_alignment() {
    for bytes in [1, 2, 4, 8] {
        for endian in [Endianness::Little, Endianness::Big] {
            let mut layout = DataLayout {
                endianness: endian,
                ..DataLayout::default()
            };
            layout.pointer_layout.insert(0, (bytes, 1));
            layout.float_alignments.insert(64, 2);
            let mut store = TypeStore::with_data_layout(layout);
            // 允许指针尺寸大于其 ABI 对齐；i386 的 f64 对齐也未必等于 8。
            let pointer = TyView::from_ir_type(&store, TypeId::PTR);
            assert_eq!((pointer.size, pointer.align), (bytes, 1));
            let float = TyView::from_ir_type(&store, TypeId::F64);
            assert_eq!((float.size, float.align), (8, 2));
            for packed in [false, true] {
                let object = store.struct_anon(vec![TypeId::I8, TypeId::PTR, TypeId::F64], packed);
                let view = TyView::from_ir_type(&store, object);
                let float_offset = if packed {
                    1 + bytes
                } else {
                    (1 + bytes).next_multiple_of(2)
                };
                let size = if packed {
                    float_offset + 8
                } else {
                    (float_offset + 8).next_multiple_of(2)
                };
                assert_eq!(view.size, size);
                assert_eq!(view.align, if packed { 1 } else { 2 });
                let fields = view.scalar_fields().unwrap();
                assert_eq!(
                    fields.iter().map(|f| f.offset).collect::<Vec<_>>(),
                    [0, 1, float_offset]
                );
                let array = store.array_ty(object, 2);
                let fields = TyView::from_ir_type(&store, array).scalar_fields().unwrap();
                assert_eq!(
                    fields.iter().map(|f| f.offset).collect::<Vec<_>>(),
                    [0, 1, float_offset, size, size + 1, size + float_offset]
                );
            }
        }
    }
}

#[test]
fn natural_layout_includes_internal_and_tail_padding() {
    let object = TyView::agg(
        1,
        vec![TyView::int(1, 1), TyView::int(4, 4), TyView::int(1, 1)],
    );
    assert_eq!((object.size, object.align), (12, 4));
    assert_eq!(
        object
            .scalar_fields()
            .unwrap()
            .iter()
            .map(|f| f.offset)
            .collect::<Vec<_>>(),
        [0, 4, 8]
    );
}

#[test]
fn float_members_keep_offsets_but_padded_objects_are_not_hfa() {
    let nested = TyView::aggregate(
        12,
        4,
        vec![
            TyField::new(0, TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4)),
            TyField::new(8, TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4)),
        ],
    );
    let object = TyView::aggregate(
        24,
        8,
        vec![
            TyField::new(20, TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4)),
            TyField::new(0, TyView::aggregate(0, 1, vec![])),
            TyField::new(4, nested),
        ],
    );
    assert_eq!(object.homogeneous_float_members(4), Some(3));
    assert_eq!(object.homogeneous_float_agg(4), None);
    assert_eq!(object.homogeneous_float_agg(2), None);
    assert_eq!(
        object
            .scalar_fields()
            .unwrap()
            .iter()
            .map(|f| f.offset)
            .collect::<Vec<_>>(),
        [4, 12, 20]
    );
    let store = TypeStore::new();
    assert_eq!(TyView::from_ir_type(&store, TypeId::VOID).size, 0);
}

#[test]
fn hfa_uses_dense_leaf_layout_including_nested_and_zero_sized_fields() {
    let pair = TyView::agg(
        4,
        vec![TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4); 2],
    );
    let dense = TyView::agg(
        4,
        vec![
            TyView::aggregate(0, 1, vec![]),
            pair,
            TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4),
        ],
    );
    assert_eq!(dense.homogeneous_float_agg(4), Some(3));
    assert_eq!(dense.homogeneous_float_agg(2), None);
    let padded = TyView::agg(
        16,
        vec![TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4); 3],
    );
    assert_eq!(padded.homogeneous_float_agg(4), None);
    // 对齐增加但大小未增加的四成员聚合仍是 HFA，不能仅凭 align > 元素宽度拒绝。
    let aligned = TyView::agg(
        16,
        vec![TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4); 4],
    );
    assert_eq!(aligned.homogeneous_float_agg(4), Some(4));
}

#[test]
fn invalid_and_unknown_fields_cannot_classify_as_hfa() {
    for object in [
        TyView::aggregate(8, 4, vec![]),
        TyView::aggregate(
            0,
            1,
            vec![TyField::new(
                0,
                TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4),
            )],
        ),
        TyView::aggregate(4, 4, vec![TyField::new(5, TyView::aggregate(0, 1, vec![]))]),
        TyView::aggregate(
            4,
            4,
            vec![TyField::new(
                2,
                TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4),
            )],
        ),
        TyView::aggregate(
            8,
            4,
            vec![
                TyField::new(0, TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4)),
                TyField::new(2, TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4)),
            ],
        ),
        TyView::aggregate(
            u32::MAX,
            4,
            vec![TyField::new(
                u32::MAX - 1,
                TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4),
            )],
        ),
    ] {
        assert!(object.scalar_fields().is_none());
        assert_eq!(object.homogeneous_float_agg(4), None);
    }
    let mixed = TyView::agg(
        8,
        vec![
            TyView::float(forge_ir::ir::types::FloatFmt::F32, 4, 4),
            TyView::float(forge_ir::ir::types::FloatFmt::F64, 8, 8),
        ],
    );
    assert_eq!(mixed.homogeneous_float_agg(4), None);
    assert!(matches!(mixed.kind, TyKind::Aggregate { .. }));
}

#[test]
#[should_panic(expected = "tail padding overflow")]
fn synthetic_layout_cannot_wrap_in_release_mode() {
    TyView::agg(8, vec![TyView::int(u32::MAX, 1)]);
}

#[test]
fn homogeneous_vectors_use_authoritative_value_width_and_object_offsets() {
    use forge_abi_model::Elem;
    use forge_ir::ir::types::FloatFmt;
    let v = |lanes, bits| TyView::vector(Elem::Int { bits }, lanes, bits / 8);
    let short = |t: &TyView, max| t.homogeneous_vector_agg(max, &[8, 16]);
    let mixed = TyView::agg(
        16,
        vec![
            v(4, 32),
            TyView::vector(
                Elem::Float {
                    format: FloatFmt::F64,
                },
                2,
                8,
            ),
        ],
    );
    assert_eq!(short(&mixed, 2), Some(2));
    assert_eq!(short(&mixed, 1), None);
    assert_eq!(mixed.homogeneous_vector_agg(4, &[8]), None);
    let nested = TyView::agg(
        8,
        vec![
            TyView::agg(8, vec![v(2, 32); 2]),
            TyView::agg(8, vec![v(4, 16); 2]),
        ],
    );
    assert_eq!(short(&nested, 4), Some(4));
    assert_eq!(nested.homogeneous_float_agg(4), None);
    assert_eq!(nested.homogeneous_float_members(4), None);
    // IR 中 i1 每个占用一个存储字节；必须保留有效位宽，不能误认作 8 个 i8。
    let mut store = TypeStore::new();
    for (elem, lanes, expected) in [(TypeId::BOOL, 8, None), (TypeId::I8, 8, Some(1))] {
        let vector = store.vector_ty(elem, lanes);
        let array = store.array_ty(vector, 1);
        assert_eq!(short(&TyView::from_ir_type(&store, array), 4), expected);
    }
    // 同一字节长度的布尔、指针、不透明对象、含填充对象以及混合宽度均不是 HVA。
    for t in [
        TyView::agg(8, vec![TyView::vector(Elem::Int { bits: 1 }, 8, 1)]),
        TyView::agg(
            8,
            vec![TyView::new(
                8,
                8,
                TyKind::Vector {
                    elem: Elem::Other,
                    lanes: 1,
                },
            )],
        ),
        TyView::aggregate(32, 16, vec![]),
        TyView::aggregate(
            48,
            16,
            vec![TyField::new(0, v(4, 32)), TyField::new(32, v(4, 32))],
        ),
        TyView::aggregate(32, 16, vec![TyField::new(0, v(4, 32))]),
        TyView::agg(8, vec![v(4, 32), v(2, 32)]),
        TyView::agg(16, vec![v(4, 32); 5]),
    ] {
        assert_eq!(short(&t, 4), None);
    }
}

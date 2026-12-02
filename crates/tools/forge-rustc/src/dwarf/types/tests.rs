use super::*;
use std::collections::HashMap;

fn location(metadata_offset: u64, metadata_bytes: u8) -> DebugLocation {
    DebugLocation {
        storage: StorageLocation::Frame {
            offset: -65,
            align: 16,
        },
        storage_bytes: metadata_offset + u64::from(metadata_bytes),
        object: ObjectAddress::Indirect(ScalarSlot {
            offset: 0,
            bytes: 3,
        }),
        metadata: Some(ScalarSlot {
            offset: metadata_offset,
            bytes: metadata_bytes,
        }),
    }
}

#[test]
fn one_type_graph_keeps_each_instances_dynamic_length_and_complete_object_size() {
    use super::super::collection::{
        Field, Layout, Representation, ScalarKind, Shape, TypeCollection, TypeId, TypeNode,
    };
    let fixed = |bytes, align| Layout {
        bytes,
        align,
        sized: true,
        representation: Representation::Memory,
    };
    let collection = TypeCollection {
        roots: vec![TypeId(3)],
        nodes: vec![
            TypeNode {
                name: "u32".into(),
                layout: fixed(4, 4),
                shape: Shape::Scalar(ScalarKind::Unsigned),
            },
            TypeNode {
                name: "u16".into(),
                layout: fixed(2, 2),
                shape: Shape::Scalar(ScalarKind::Unsigned),
            },
            TypeNode {
                name: "[u32]".into(),
                layout: Layout {
                    sized: false,
                    ..fixed(0, 4)
                },
                shape: Shape::Slice {
                    element: TypeId(0),
                    stride: 4,
                },
            },
            TypeNode {
                name: "Tail<[u32]>".into(),
                layout: Layout {
                    sized: false,
                    ..fixed(2, 2)
                },
                shape: Shape::Aggregate {
                    fields: vec![
                        Field {
                            name: "tag".into(),
                            ty: TypeId(1),
                            offset: 0,
                        },
                        Field {
                            name: "tail".into(),
                            ty: TypeId(2),
                            offset: 2,
                        },
                    ],
                    union: false,
                    packed_align: None,
                    tail_field: Some(1),
                },
            },
        ],
    };
    let plan =
        super::super::object_layout::object_layout_plan(&collection, TypeId(3), None).unwrap();
    for (count, expected) in [(0, 4), (1, 8), (3, 16), (11, 48)] {
        let mut never_read = |_, _, _| Err("slice length must not read a vtable".into());
        assert_eq!(
            plan.evaluate(Some(count), 24, &mut never_read).unwrap(),
            (expected, 4, vec![0, 4])
        );
        assert_eq!(collection.get(TypeId(3)).unwrap().name, "Tail<[u32]>");
    }
}

#[test]
fn dynamic_alignment_uses_the_declared_tail_and_packed_cap() {
    let tail = ObjectLayout {
        size: LayoutExpr::Constant(32),
        align: LayoutExpr::Metadata,
    };
    let natural = ObjectLayout::with_tail(3, 2, &tail, None);
    let packed = ObjectLayout::with_tail(3, 2, &tail, Some(2));
    let mut never_read = |_, _| Err("alignment is a scalar input".into());
    let mut values = ValueInputs {
        metadata: Some(16),
        value_bits: 32,
        read: &mut never_read,
    };
    assert_eq!(natural.size.evaluate(&mut values).unwrap(), 48);
    assert_eq!(natural.align.evaluate(&mut values).unwrap(), 16);
    assert_eq!(packed.size.evaluate(&mut values).unwrap(), 36);
    assert_eq!(packed.align.evaluate(&mut values).unwrap(), 2);
}

#[test]
fn recursive_pointers_are_valid_but_inline_cycles_and_unfinished_types_reject() {
    use super::super::collection::{
        Carrier, Field, Layout, Primitive, Representation, Shape, TypeCollection, TypeId, TypeNode,
    };
    let fixed = |bytes| Layout {
        bytes,
        align: 1,
        sized: true,
        representation: Representation::Memory,
    };
    let collection = TypeCollection {
        roots: vec![TypeId(0)],
        nodes: vec![
            TypeNode {
                name: "Node".into(),
                layout: fixed(3),
                shape: Shape::Aggregate {
                    fields: vec![Field {
                        name: "next".into(),
                        ty: TypeId(1),
                        offset: 0,
                    }],
                    union: false,
                    packed_align: None,
                    tail_field: None,
                },
            },
            TypeNode {
                name: "*const Node".into(),
                layout: Layout {
                    representation: Representation::Scalar(Carrier {
                        primitive: Primitive::Pointer { address_space: 17 },
                        bytes: 3,
                    }),
                    ..fixed(3)
                },
                shape: Shape::Pointer {
                    pointee: TypeId(0),
                    reference: false,
                    mutable: false,
                },
            },
        ],
    };
    collection.validate().unwrap();
    let mut invalid = collection.clone();
    let Shape::Aggregate { fields, .. } = &mut invalid.nodes[0].shape else {
        unreachable!();
    };
    fields[0].ty = TypeId(0);
    assert!(invalid.validate().is_err());
    let mut unfinished = collection;
    unfinished.nodes.pop();
    assert!(unfinished.validate().is_err());
}

#[test]
fn metadata_absence_overflow_and_bad_alignment_do_not_produce_zero_sized_objects() {
    let mut never_read = |_, _| Err("unexpected read".into());
    let mut values = ValueInputs {
        metadata: None,
        value_bits: 24,
        read: &mut never_read,
    };
    assert!(LayoutExpr::Metadata.evaluate(&mut values).is_err());
    for expr in [
        LayoutExpr::Constant(1 << 24),
        LayoutExpr::Mul(
            Box::new(LayoutExpr::Constant(1 << 23)),
            Box::new(LayoutExpr::Constant(2)),
        ),
        LayoutExpr::AlignUp(
            Box::new(LayoutExpr::Constant(7)),
            Box::new(LayoutExpr::Constant(3)),
        ),
    ] {
        assert!(expr.evaluate(&mut values).is_err());
    }
    values.value_bits = 64;
    assert!(
        LayoutExpr::Add(
            Box::new(LayoutExpr::Constant(u64::MAX)),
            Box::new(LayoutExpr::Constant(1))
        )
        .evaluate(&mut values)
        .is_err()
    );
}

#[test]
fn location_resolution_retains_independent_metadata_offsets_and_deleted_state() {
    let mut a = location(20, 3);
    a.storage = StorageLocation::Object(7);
    let mut b = a;
    a.resolve(&HashMap::from([(7, (-65, 16))]));
    b.resolve(&HashMap::from([(7, (-129, 32))]));
    assert_ne!(a.storage, b.storage);
    assert_eq!(a.metadata, b.metadata);
    let encoding = ExpressionEncoding {
        address_bytes: 3,
        byte_order: ByteOrder::Big,
        has_frame_base: true,
    };
    assert_ne!(
        encoded_metadata(&a, encoding).unwrap(),
        encoded_metadata(&b, encoding).unwrap()
    );
    b.storage = StorageLocation::Object(7);
    b.resolve(&HashMap::new());
    assert_eq!(b.storage, StorageLocation::Unavailable);
    assert_eq!(encoded_metadata(&b, encoding).unwrap(), None);
    assert_eq!(
        layout_expression(&LayoutExpr::Metadata, &b, encoding).unwrap(),
        None
    );
    a.metadata = None;
    assert!(layout_expression(&LayoutExpr::Metadata, &a, encoding).is_err());
}

#[test]
fn invalid_pointer_metadata_storage_and_wide_typed_reads_reject() {
    let encoding = ExpressionEncoding {
        address_bytes: 3,
        byte_order: ByteOrder::Little,
        has_frame_base: true,
    };
    for mut invalid in [location(1, 3), location(20, 4)] {
        assert!(encoded_metadata(&invalid, encoding).is_err());
        invalid.storage_bytes = 1;
        assert!(invalid.validate().is_err());
    }
}

fn interpret(
    code: &[u8],
    encoding: ExpressionEncoding,
    frame: u64,
    memory: &HashMap<(u64, u8), u64>,
) -> u64 {
    let mut read = |space, address, width| {
        assert_eq!(space, 0);
        memory
            .get(&(address, width))
            .copied()
            .ok_or_else(|| "missing test memory".into())
    };
    super::super::recipe::tests::run_property(code, encoding, frame, None, &mut read, 0)
        .unwrap()
        .unwrap()
}

fn context(
    location: &DebugLocation,
) -> Result<super::super::materialized::MaterializedContext, String> {
    use super::super::collection::{
        Carrier, Layout, Primitive, Representation, ScalarKind, Shape, TypeCollection, TypeId,
        TypeNode,
    };
    use super::super::instances::{FrameObject, FunctionDebug, StorageView};
    let width = location.metadata.map_or(1, |slot| u64::from(slot.bytes));
    let nodes = vec![
        TypeNode {
            name: "u8".into(),
            layout: Layout {
                bytes: 1,
                align: 1,
                sized: true,
                representation: Representation::Memory,
            },
            shape: Shape::Scalar(ScalarKind::Unsigned),
        },
        TypeNode {
            name: "slice".into(),
            layout: Layout {
                bytes: 0,
                align: 1,
                sized: false,
                representation: Representation::Memory,
            },
            shape: Shape::Slice {
                element: TypeId(0),
                stride: 1,
            },
        },
    ];
    let data = match location.object {
        ObjectAddress::Indirect(slot) => slot,
        _ => return Err("test needs indirect storage".into()),
    };
    let metadata = location.metadata.unwrap_or(ScalarSlot {
        offset: location.storage_bytes,
        bytes: width as u8,
    });
    let storage = Layout {
        bytes: location.storage_bytes,
        align: match location.storage {
            StorageLocation::Frame { align, .. } => align,
            _ => 16,
        },
        sized: true,
        representation: Representation::Pair {
            first: Carrier {
                primitive: Primitive::Pointer { address_space: 0 },
                bytes: u64::from(data.bytes),
            },
            second: Carrier {
                primitive: Primitive::Integer { signed: false },
                bytes: u64::from(metadata.bytes),
            },
            second_offset: metadata.offset,
        },
    };
    let mut function = FunctionDebug::new(
        "test".into(),
        TypeCollection {
            roots: vec![TypeId(1)],
            nodes,
        },
        vec![
            if matches!(location.storage, StorageLocation::Unavailable) {
                StorageView::Unavailable
            } else {
                StorageView::Indirect { object: 7, storage }
            },
        ],
        crate::dwarf::collection::FunctionSignature::default(),
    )?;
    if let StorageLocation::Frame { offset, align } = location.storage {
        function.resolve_locations(&[FrameObject {
            id: 7,
            offset,
            align,
        }])?;
    }
    super::super::materialized::MaterializedContext::from_storage(&function.roots()[0], 0, 0)
}

fn layout_expression(
    expression: &LayoutExpr,
    location: &DebugLocation,
    encoding: ExpressionEncoding,
) -> Result<Option<Vec<u8>>, String> {
    context(location)?.layout_expression(
        expression,
        None,
        encoding,
        0,
        super::super::materialized::LayoutProperty::Value,
    )
}

fn encoded_metadata(
    location: &DebugLocation,
    encoding: ExpressionEncoding,
) -> Result<Option<Vec<u8>>, String> {
    layout_expression(&LayoutExpr::Metadata, location, encoding)
}

fn encoded_object(
    location: &DebugLocation,
    encoding: ExpressionEncoding,
) -> Result<Option<Vec<u8>>, String> {
    context(location)?.location_expression(encoding, 0)
}

#[test]
fn encoded_unsigned_selection_and_alignment_agree_with_independent_math_at_every_address_width() {
    let loc = location(20, 1);
    for bytes in 1..=8 {
        let bits = u32::from(bytes) * 8;
        let max = u64::MAX >> (64 - bits);
        for byte_order in [ByteOrder::Little, ByteOrder::Big] {
            let encoding = ExpressionEncoding {
                address_bytes: bytes,
                byte_order,
                has_frame_base: true,
            };
            for (a, b) in [(0, max), (max, 0), (max - 1, max), (127, 129), (9, 9)] {
                for (expr, expected) in [
                    (
                        LayoutExpr::Min(
                            Box::new(LayoutExpr::Constant(a)),
                            Box::new(LayoutExpr::Constant(b)),
                        ),
                        a.min(b),
                    ),
                    (
                        LayoutExpr::Max(
                            Box::new(LayoutExpr::Constant(a)),
                            Box::new(LayoutExpr::Constant(b)),
                        ),
                        a.max(b),
                    ),
                ] {
                    let code = layout_expression(&expr, &loc, encoding).unwrap().unwrap();
                    assert_eq!(interpret(&code, encoding, 0, &HashMap::new()), expected);
                }
            }
            let expr = LayoutExpr::AlignUp(
                Box::new(LayoutExpr::Constant(17)),
                Box::new(LayoutExpr::Max(
                    Box::new(LayoutExpr::Constant(2)),
                    Box::new(LayoutExpr::Constant(16)),
                )),
            );
            assert_eq!(
                interpret(
                    &layout_expression(&expr, &loc, encoding).unwrap().unwrap(),
                    encoding,
                    0,
                    &HashMap::new()
                ),
                32
            );
        }
    }
}

#[test]
fn encoded_count_reads_the_real_metadata_slot_for_all_frame_low_bits() {
    let loc = location(20, 3);
    for byte_order in [ByteOrder::Little, ByteOrder::Big] {
        let encoding = ExpressionEncoding {
            address_bytes: 3,
            byte_order,
            has_frame_base: true,
        };
        for low in 0u64..16 {
            let frame = 192 + low;
            let slot = (frame - 65).next_multiple_of(16);
            let memory = HashMap::from([((slot, 3), 0x810203), ((slot + 20, 3), 3)]);
            assert_eq!(
                interpret(
                    &encoded_object(&loc, encoding).unwrap().unwrap(),
                    encoding,
                    frame,
                    &memory
                ),
                0x810203
            );
            assert_eq!(
                interpret(
                    &layout_expression(&LayoutExpr::Metadata, &loc, encoding)
                        .unwrap()
                        .unwrap(),
                    encoding,
                    frame,
                    &memory
                ),
                3
            );
            let size = LayoutExpr::Add(
                Box::new(LayoutExpr::Constant(4)),
                Box::new(LayoutExpr::Mul(
                    Box::new(LayoutExpr::Metadata),
                    Box::new(LayoutExpr::Constant(4)),
                )),
            );
            assert_eq!(
                interpret(
                    &layout_expression(&size, &loc, encoding).unwrap().unwrap(),
                    encoding,
                    frame,
                    &memory
                ),
                16
            );
        }
    }
}

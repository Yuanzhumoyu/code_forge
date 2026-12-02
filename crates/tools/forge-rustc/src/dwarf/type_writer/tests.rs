use super::super::collection::{
    Field, FunctionSignature, Layout, TypeCollection, TypeNode, Variant,
};
use super::super::instances::{
    FrameObject, FunctionSources, SourceDescription, SourceValue, SourceVariable, StorageView,
};
use super::super::object_layout::{RuntimeLayoutContract, RuntimeSlot};
use super::super::scopes::{Declaration, Scope, ScopeTree};
use super::super::test_decode::{Value, decode};
use super::*;

fn fixed(bytes: u64, align: u64) -> Layout {
    Layout {
        bytes,
        align,
        sized: true,
        representation: Representation::Memory,
    }
}
fn integer(bytes: u64, signed: bool) -> Carrier {
    Carrier {
        primitive: Primitive::Integer { signed },
        bytes,
    }
}
fn scalar(name: &str, bytes: u64, signed: bool) -> TypeNode {
    TypeNode {
        name: name.into(),
        layout: Layout {
            representation: Representation::Scalar(integer(bytes, signed)),
            ..fixed(bytes, 1)
        },
        shape: Shape::Scalar(if signed {
            ScalarKind::Signed
        } else {
            ScalarKind::Unsigned
        }),
    }
}
fn declaration() -> Declaration {
    Declaration {
        file: Some("source.rs".into()),
        line: Some(7),
        column: Some(3),
    }
}
fn function(
    nodes: Vec<TypeNode>,
    root: TypeId,
    storage: StorageView,
    contracts: Vec<RuntimeLayoutContract>,
) -> FunctionDebug {
    let mut function = FunctionDebug::new(
        "probe".into(),
        TypeCollection {
            roots: vec![root],
            nodes,
        },
        vec![storage],
        crate::dwarf::collection::FunctionSignature::default(),
    )
    .unwrap()
    .publish_sources(FunctionSources {
        storage_space: 5,
        scopes: ScopeTree::new(vec![Scope::root()], Vec::new()).unwrap(),
        variables: vec![SourceVariable {
            name: "value".into(),
            argument_index: Some(1),
            scope: 0,
            declaration: declaration(),
            description: SourceDescription::Whole(SourceValue::Place {
                root: 0,
                projections: Vec::new(),
            }),
        }],
        contracts,
    })
    .unwrap();
    function
        .resolve_locations(&[FrameObject {
            id: 7,
            offset: -65,
            align: 1,
        }])
        .unwrap();
    function
}
fn encoding(order: ByteOrder) -> ExpressionEncoding {
    ExpressionEncoding {
        address_bytes: 8,
        byte_order: order,
        has_frame_base: true,
    }
}
fn emit(
    function: &FunctionDebug,
    spaces: &DwarfAddressSpaces,
    order: ByteOrder,
) -> Result<super::super::die::EncodedUnit, String> {
    let mut unit = UnitWriter::new(encoding(order))?;
    let root = unit.reserve();
    let source = &function.sources()[0];
    let context = function.source_type(source)?;
    let mut writer = TypeWriter::new(&mut unit, function, spaces, encoding(order));
    writer.source(context)?;
    let children = writer.finish();
    unit.define(&root, 0x11, Vec::new(), children)?;
    unit.finish(&root)
}
fn spaces() -> DwarfAddressSpaces {
    DwarfAddressSpaces {
        default: 5,
        classes: HashMap::from([(17, 43), (31, 71)]),
    }
}

#[test]
fn callable_signature_keeps_result_parameter_order_and_variadic_tail() {
    for bytes in [3, 4, 8] {
        let pointer = Layout {
            representation: Representation::Scalar(Carrier {
                primitive: Primitive::Pointer { address_space: 17 },
                bytes,
            }),
            ..fixed(bytes, 1)
        };
        let function = function(
            vec![
                scalar("same", 4, true),
                scalar("same", 8, false),
                TypeNode {
                    name: "callback".into(),
                    layout: pointer.clone(),
                    shape: Shape::Function {
                        signature: FunctionSignature {
                            output: Some(TypeId(0)),
                            inputs: vec![TypeId(1), TypeId(0)],
                            variadic: true,
                        },
                    },
                },
            ],
            TypeId(2),
            StorageView::Direct {
                object: 7,
                offset: 0,
                storage: pointer,
            },
            Vec::new(),
        );
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let encoded = emit(&function, &spaces(), order).unwrap();
            let dies = decode(&encoded.info, &encoded.abbrev, order);
            let pointer = named(&dies, "callback");
            assert_eq!(pointer.tag, 0x0f);
            assert_eq!(pointer.attributes[&0x0b], Value::Unsigned(bytes));
            assert_eq!(pointer.attributes[&0x33], Value::Unsigned(43));
            let Value::Reference(signature_id) = pointer.attributes[&0x49] else {
                panic!("missing callable type");
            };
            let signature = dies.iter().find(|die| die.offset == signature_id).unwrap();
            assert_eq!(signature.tag, 0x15);
            assert_eq!(signature.attributes[&0x27], Value::Flag(true));
            let signed = dies
                .iter()
                .find(|die| die.attributes.get(&0x3e) == Some(&Value::Unsigned(5)))
                .unwrap();
            let unsigned = dies
                .iter()
                .find(|die| die.attributes.get(&0x3e) == Some(&Value::Unsigned(7)))
                .unwrap();
            assert_eq!(signature.attributes[&0x49], Value::Reference(signed.offset));
            let parameters: Vec<_> = dies
                .iter()
                .filter(|die| die.depth == signature.depth + 1)
                .collect();
            assert_eq!(
                parameters.iter().map(|die| die.tag).collect::<Vec<_>>(),
                vec![0x05, 0x05, 0x18]
            );
            assert_eq!(
                parameters[0].attributes[&0x49],
                Value::Reference(unsigned.offset)
            );
            assert_eq!(
                parameters[1].attributes[&0x49],
                Value::Reference(signed.offset)
            );
            assert!(!parameters[2].attributes.contains_key(&0x49));
            assert!(dies.iter().all(|die| !die.attributes.contains_key(&0x5a)));
        }
    }
}

#[test]
fn recursive_callable_results_and_void_function_items_have_complete_types() {
    let pointer = Layout {
        representation: Representation::Scalar(Carrier {
            primitive: Primitive::Pointer { address_space: 5 },
            bytes: 4,
        }),
        ..fixed(4, 1)
    };
    let function = function(
        vec![
            TypeNode {
                name: "recursive".into(),
                layout: pointer,
                shape: Shape::Function {
                    signature: FunctionSignature {
                        output: Some(TypeId(0)),
                        inputs: Vec::new(),
                        variadic: false,
                    },
                },
            },
            TypeNode {
                name: "item".into(),
                layout: fixed(0, 1),
                shape: Shape::Function {
                    signature: FunctionSignature {
                        output: None,
                        inputs: vec![TypeId(0)],
                        variadic: false,
                    },
                },
            },
        ],
        TypeId(1),
        StorageView::Unavailable,
        Vec::new(),
    );
    for order in [ByteOrder::Little, ByteOrder::Big] {
        let encoded = emit(&function, &spaces(), order).unwrap();
        let dies = decode(&encoded.info, &encoded.abbrev, order);
        let item = named(&dies, "item");
        assert_eq!(item.attributes[&0x0b], Value::Unsigned(0));
        let Value::Reference(item_signature) = item.attributes[&0x49] else {
            panic!("missing item signature");
        };
        assert!(
            !dies
                .iter()
                .find(|die| die.offset == item_signature)
                .unwrap()
                .attributes
                .contains_key(&0x49)
        );
        let pointer = named(&dies, "recursive");
        let Value::Reference(signature_id) = pointer.attributes[&0x49] else {
            panic!("missing recursive signature");
        };
        let signature = dies.iter().find(|die| die.offset == signature_id).unwrap();
        assert_eq!(
            signature.attributes[&0x49],
            Value::Reference(pointer.offset)
        );
        assert!(dies.iter().all(|die| die.tag != 0x18));
    }
}

#[test]
fn string_descriptor_data_pointer_has_the_byte_carrier_instead_of_an_unbound_array() {
    let pointer = Layout {
        bytes: 9,
        align: 1,
        sized: true,
        representation: Representation::Pair {
            first: Carrier {
                primitive: Primitive::Pointer { address_space: 17 },
                bytes: 3,
            },
            second: integer(2, false),
            second_offset: 7,
        },
    };
    let function = function(
        vec![
            TypeNode {
                name: "str".into(),
                layout: Layout {
                    sized: false,
                    ..fixed(0, 1)
                },
                shape: Shape::String,
            },
            TypeNode {
                name: "&str".into(),
                layout: pointer.clone(),
                shape: Shape::Pointer {
                    pointee: TypeId(0),
                    reference: true,
                    mutable: false,
                },
            },
        ],
        TypeId(1),
        StorageView::Direct {
            object: 7,
            offset: 0,
            storage: pointer,
        },
        Vec::new(),
    );
    let encoded = emit(&function, &spaces(), ByteOrder::Big).unwrap();
    let dies = decode(&encoded.info, &encoded.abbrev, ByteOrder::Big);
    assert_eq!(named(&dies, "&str").tag, 0x13);
    let data = named(&dies, "data_ptr");
    let Value::Reference(pointer_id) = data.attributes[&0x49] else {
        panic!("data pointer type missing");
    };
    let pointer = dies.iter().find(|die| die.offset == pointer_id).unwrap();
    assert_eq!(pointer.tag, 0x0f);
    let Value::Reference(byte_id) = pointer.attributes[&0x49] else {
        panic!("byte carrier missing");
    };
    let byte = dies.iter().find(|die| die.offset == byte_id).unwrap();
    assert_eq!(byte.tag, 0x24);
    assert_eq!(byte.attributes[&0x0b], Value::Unsigned(1));
    assert_eq!(byte.attributes[&0x3e], Value::Unsigned(7));
}
fn named<'a>(
    dies: &'a [super::super::test_decode::Die],
    name: &str,
) -> &'a super::super::test_decode::Die {
    dies.iter()
        .find(|die| die.attributes.get(&3) == Some(&Value::Text(name.into())))
        .unwrap()
}

#[test]
fn complete_unit_keeps_recursive_references_and_equal_names_as_distinct_types() {
    let nodes = vec![
        scalar("same", 4, true),
        scalar("same", 8, false),
        TypeNode {
            name: "pointer".into(),
            layout: Layout {
                representation: Representation::Scalar(Carrier {
                    primitive: Primitive::Pointer { address_space: 5 },
                    bytes: 8,
                }),
                ..fixed(8, 1)
            },
            shape: Shape::Pointer {
                pointee: TypeId(3),
                reference: false,
                mutable: false,
            },
        },
        TypeNode {
            name: "Node".into(),
            layout: fixed(24, 1),
            shape: Shape::Aggregate {
                fields: vec![
                    Field {
                        name: "a".into(),
                        ty: TypeId(0),
                        offset: 0,
                    },
                    Field {
                        name: "b".into(),
                        ty: TypeId(1),
                        offset: 8,
                    },
                    Field {
                        name: "next".into(),
                        ty: TypeId(2),
                        offset: 16,
                    },
                ],
                union: false,
                packed_align: None,
                tail_field: None,
            },
        },
    ];
    let function = function(
        nodes,
        TypeId(3),
        StorageView::Direct {
            object: 7,
            offset: 0,
            storage: fixed(24, 1),
        },
        Vec::new(),
    );
    for order in [ByteOrder::Little, ByteOrder::Big] {
        let encoded = emit(&function, &spaces(), order).unwrap();
        let dies = decode(&encoded.info, &encoded.abbrev, order);
        let same: Vec<_> = dies
            .iter()
            .filter(|die| die.attributes.get(&3) == Some(&Value::Text("same".into())))
            .collect();
        assert_eq!(same.len(), 2);
        assert_ne!(same[0].offset, same[1].offset);
        assert!(
            same.iter()
                .any(|die| die.attributes[&0x0b] == Value::Unsigned(4)
                    && die.attributes[&0x3e] == Value::Unsigned(5))
        );
        assert!(
            same.iter()
                .any(|die| die.attributes[&0x0b] == Value::Unsigned(8)
                    && die.attributes[&0x3e] == Value::Unsigned(7))
        );
        let node = named(&dies, "Node");
        let pointer = named(&dies, "pointer");
        assert_eq!(pointer.attributes[&0x49], Value::Reference(node.offset));
        assert_eq!(named(&dies, "next").attributes[&0x38], Value::Unsigned(16));
        assert_eq!(named(&dies, "a").depth, node.depth + 1);
    }
    let foreign = function_type_owner(&function);
    let mut unit = UnitWriter::new(encoding(ByteOrder::Little)).unwrap();
    assert!(
        TypeWriter::new(&mut unit, &foreign, &spaces(), encoding(ByteOrder::Little))
            .source(function.source_type(&function.sources()[0]).unwrap())
            .is_err()
    );
}

fn function_type_owner(original: &FunctionDebug) -> FunctionDebug {
    function(
        original.roots()[0].ty().collection().nodes.clone(),
        original.roots()[0].ty().in_collection().1,
        StorageView::Unavailable,
        Vec::new(),
    )
}

#[test]
fn one_array_element_type_reads_each_padded_fat_pointers_own_metadata() {
    let nodes = vec![
        scalar("u32", 4, false),
        TypeNode {
            name: "slice".into(),
            layout: Layout {
                sized: false,
                ..fixed(0, 1)
            },
            shape: Shape::Slice {
                element: TypeId(0),
                stride: 4,
            },
        },
        TypeNode {
            name: "fat".into(),
            layout: Layout {
                representation: Representation::Pair {
                    first: Carrier {
                        primitive: Primitive::Pointer { address_space: 17 },
                        bytes: 3,
                    },
                    second: integer(2, false),
                    second_offset: 9,
                },
                ..fixed(11, 1)
            },
            shape: Shape::Pointer {
                pointee: TypeId(1),
                reference: true,
                mutable: false,
            },
        },
        TypeNode {
            name: "array".into(),
            layout: fixed(33, 1),
            shape: Shape::Array {
                element: TypeId(2),
                count: 3,
                stride: 11,
            },
        },
    ];
    let function = function(
        nodes,
        TypeId(3),
        StorageView::Direct {
            object: 7,
            offset: 0,
            storage: fixed(33, 1),
        },
        Vec::new(),
    );
    for order in [ByteOrder::Little, ByteOrder::Big] {
        let encoded = emit(&function, &spaces(), order).unwrap();
        let dies = decode(&encoded.info, &encoded.abbrev, order);
        assert!(
            dies.iter()
                .all(|die| die.attributes.get(&3) != Some(&Value::Text("slice".into())))
        );
        assert!(dies.iter().all(|die| !die.attributes.contains_key(&0x50)));
        let descriptor = named(&dies, "fat");
        assert_eq!(descriptor.attributes[&0x0b], Value::Unsigned(11));
        let metadata_scalar = dies
            .iter()
            .find(|die| {
                die.tag == 0x24 && die.attributes.get(&3) == Some(&Value::Text("length".into()))
            })
            .unwrap();
        assert_eq!(metadata_scalar.attributes[&0x0b], Value::Unsigned(2));
        let offsets: Vec<_> = dies
            .iter()
            .filter(|die| {
                die.tag == 0x0d && die.attributes.get(&3) == Some(&Value::Text("length".into()))
            })
            .collect();
        assert_eq!(offsets[0].attributes[&0x38], Value::Unsigned(9));
        let pointer = dies.iter().find(|die| die.tag == 0x0f).unwrap();
        assert_eq!(pointer.attributes[&0x0b], Value::Unsigned(3));
        assert_eq!(
            pointer.attributes[&0x49],
            Value::Reference(named(&dies, "u32").offset)
        );
        let template =
            MaterializedContext::from_type(function.roots()[0].ty().with_id(TypeId(2)).unwrap(), 5);
        let view = template.dereference().unwrap();
        let count = view
            .layout_expression(
                &LayoutExpr::Metadata,
                None,
                encoding(order),
                5,
                super::super::materialized::LayoutProperty::Value,
            )
            .unwrap()
            .unwrap();
        let size = view
            .layout_expression(
                &LayoutExpr::Mul(
                    Box::new(LayoutExpr::Metadata),
                    Box::new(LayoutExpr::Constant(4)),
                ),
                None,
                encoding(order),
                5,
                super::super::materialized::LayoutProperty::Value,
            )
            .unwrap()
            .unwrap();
        let location = view
            .location_expression(encoding(order), 5)
            .unwrap()
            .unwrap();
        for (object, length, data) in [(40, 3, 120), (51, 7, 160), (62, 0, 180)] {
            let mut read = |space, address, bytes| match (space, address, bytes) {
                (5, address, 2) if address == object + 9 => Ok(length),
                (5, address, 3) if address == object => Ok(data),
                _ => Err("another element's descriptor was read".into()),
            };
            assert_eq!(
                super::super::recipe::tests::run_property(
                    &count,
                    encoding(order),
                    0,
                    Some(object),
                    &mut read,
                    5
                )
                .unwrap(),
                Some(length)
            );
            assert_eq!(
                super::super::recipe::tests::run_property(
                    &size,
                    encoding(order),
                    0,
                    Some(object),
                    &mut read,
                    5
                )
                .unwrap(),
                Some(length * 4)
            );
            assert_eq!(
                super::super::recipe::tests::run_at(
                    &location,
                    encoding(order),
                    0,
                    Some(object),
                    &mut read,
                    5
                )
                .unwrap(),
                Some(data)
            );
        }
    }
}

#[test]
fn lost_storage_omits_dynamic_properties_and_zero_arrays_keep_real_zero() {
    let nodes = vec![
        scalar("u8", 1, false),
        TypeNode {
            name: "slice".into(),
            layout: Layout {
                sized: false,
                ..fixed(0, 1)
            },
            shape: Shape::Slice {
                element: TypeId(0),
                stride: 1,
            },
        },
    ];
    let lost = function(
        nodes.clone(),
        TypeId(1),
        StorageView::Unavailable,
        Vec::new(),
    );
    let encoded = emit(&lost, &spaces(), ByteOrder::Little).unwrap();
    let dies = decode(&encoded.info, &encoded.abbrev, ByteOrder::Little);
    assert!(!named(&dies, "slice").attributes.contains_key(&0x0b));
    assert!(
        dies.iter()
            .filter(|die| die.tag == 0x21)
            .all(|die| !die.attributes.contains_key(&0x37))
    );
    let mut nodes = nodes;
    nodes.push(TypeNode {
        name: "zero".into(),
        layout: fixed(0, 1),
        shape: Shape::Array {
            element: TypeId(0),
            count: 0,
            stride: 1,
        },
    });
    let zero = function(
        nodes,
        TypeId(2),
        StorageView::Direct {
            object: 7,
            offset: 0,
            storage: fixed(0, 1),
        },
        Vec::new(),
    );
    let encoded = emit(&zero, &spaces(), ByteOrder::Big).unwrap();
    let dies = decode(&encoded.info, &encoded.abbrev, ByteOrder::Big);
    assert_eq!(named(&dies, "zero").attributes[&0x0b], Value::Unsigned(0));
    assert_eq!(
        dies.iter().find(|die| die.tag == 0x21).unwrap().attributes[&0x37],
        Value::Unsigned(0)
    );
}

#[test]
fn packed_dynamic_tail_uses_actual_runtime_slots_and_raw_alignment_guard() {
    let nodes = vec![
        scalar("head", 1, false),
        TypeNode {
            name: "dyn".into(),
            layout: Layout {
                sized: false,
                ..fixed(0, 1)
            },
            shape: Shape::Dynamic,
        },
        TypeNode {
            name: "packed".into(),
            layout: Layout {
                sized: false,
                ..fixed(1, 1)
            },
            shape: Shape::Aggregate {
                fields: vec![
                    Field {
                        name: "head".into(),
                        ty: TypeId(0),
                        offset: 0,
                    },
                    Field {
                        name: "tail".into(),
                        ty: TypeId(1),
                        offset: 1,
                    },
                ],
                union: false,
                packed_align: Some(1),
                tail_field: Some(1),
            },
        },
    ];
    let storage = Layout {
        representation: Representation::Pair {
            first: Carrier {
                primitive: Primitive::Pointer { address_space: 17 },
                bytes: 3,
            },
            second: Carrier {
                primitive: Primitive::Pointer { address_space: 31 },
                bytes: 2,
            },
            second_offset: 9,
        },
        ..fixed(11, 1)
    };
    let contract = RuntimeLayoutContract {
        metadata_address_space: 31,
        size: RuntimeSlot {
            offset: 13,
            bytes: 2,
        },
        align: RuntimeSlot {
            offset: 29,
            bytes: 1,
        },
    };
    let function = function(
        nodes,
        TypeId(2),
        StorageView::Indirect { object: 7, storage },
        vec![contract],
    );
    for order in [ByteOrder::Little, ByteOrder::Big] {
        let encoded = emit(&function, &spaces(), order).unwrap();
        let dies = decode(&encoded.info, &encoded.abbrev, order);
        let packed = named(&dies, "packed");
        let dynamic = named(&dies, "dyn");
        // 完整对象和动态尾均沿变量/字段位置寻址，不再重复声明类型数据位置。
        assert!(dies.iter().all(|die| !die.attributes.contains_key(&0x50)));
        assert!(!packed.attributes.contains_key(&0x88));
        assert!(!dynamic.attributes.contains_key(&0x88));
        let Value::Bytes(size) = &packed.attributes[&0x0b] else {
            panic!("runtime size not encoded");
        };
        let Value::Bytes(member) = &named(&dies, "tail").attributes[&0x38] else {
            panic!("dynamic member location not encoded");
        };
        let mut read = |space, address, bytes| match (space, address, bytes) {
            (5, 968, 2) => Ok(2000),
            (31, 2013, 2) => Ok(37),
            (31, 2029, 1) => Ok(16),
            _ => Err("wrong runtime contract".into()),
        };
        assert_eq!(
            super::super::recipe::tests::run_property(
                size,
                encoding(order),
                1024,
                None,
                &mut read,
                5
            )
            .unwrap(),
            Some(38)
        );
        // data_member_location 求值前，对象基址已经在栈上。
        let mut address = vec![0x10, 120];
        address.extend(member);
        assert_eq!(
            super::super::recipe::tests::run_property(
                &address,
                encoding(order),
                1024,
                None,
                &mut read,
                5
            )
            .unwrap(),
            Some(121)
        );
        let mut bad = |space, address, bytes| match (space, address, bytes) {
            (5, 968, 2) => Ok(2000),
            (31, 2013, 2) => Ok(37),
            (31, 2029, 1) => Ok(3),
            _ => Err("wrong runtime contract".into()),
        };
        let invalid = super::super::recipe::tests::run_property(
            size,
            encoding(order),
            1024,
            None,
            &mut bad,
            5,
        );
        assert_eq!(invalid.unwrap(), None);
        // 失败必须清除初始基址，并跳过成功路径的字段地址加法。
        assert_eq!(
            super::super::recipe::tests::run_property(
                &address,
                encoding(order),
                1024,
                None,
                &mut bad,
                5
            )
            .unwrap(),
            None
        );
    }
}

#[test]
fn signed_unsigned_and_wide_enum_constants_preserve_target_bit_patterns() {
    for (bytes, signed, value) in [
        (1, true, u128::MAX),
        (8, false, u128::from(u64::MAX)),
        (16, false, u128::MAX),
    ] {
        let nodes = vec![
            scalar("base", bytes, signed),
            TypeNode {
                name: "Enum".into(),
                layout: fixed(bytes, 1),
                shape: Shape::Enumeration {
                    semantic_discriminant: TypeId(0),
                    tag: Tag::Multiple {
                        carrier: integer(bytes, signed),
                        offset: 0,
                        encoding: TagEncoding::Direct,
                    },
                    variants: vec![Variant {
                        name: "Value".into(),
                        index: 0,
                        discriminant_bits: value,
                        fields: Vec::new(),
                        uninhabited: false,
                    }],
                },
            },
        ];
        let function = function(
            nodes,
            TypeId(1),
            StorageView::Direct {
                object: 7,
                offset: 0,
                storage: fixed(bytes, 1),
            },
            Vec::new(),
        );
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let encoded = emit(&function, &spaces(), order).unwrap();
            let dies = decode(&encoded.info, &encoded.abbrev, order);
            let actual = &named(&dies, "Value").attributes[&0x1c];
            assert_eq!(
                actual,
                &if bytes == 1 {
                    Value::Signed(-1)
                } else if bytes == 8 {
                    Value::Unsigned(u64::MAX)
                } else {
                    Value::Bytes(vec![255; 16])
                }
            );
        }
    }
}

#[test]
fn nondefault_pointer_classes_require_the_target_mapping_and_exact_pointer_width() {
    let nodes = vec![
        scalar("u8", 1, false),
        TypeNode {
            name: "pointer".into(),
            layout: Layout {
                representation: Representation::Scalar(Carrier {
                    primitive: Primitive::Pointer { address_space: 17 },
                    bytes: 3,
                }),
                ..fixed(3, 1)
            },
            shape: Shape::Pointer {
                pointee: TypeId(0),
                reference: false,
                mutable: false,
            },
        },
    ];
    let function = function(
        nodes,
        TypeId(1),
        StorageView::Direct {
            object: 7,
            offset: 0,
            storage: fixed(3, 1),
        },
        Vec::new(),
    );
    assert!(
        emit(
            &function,
            &DwarfAddressSpaces {
                default: 5,
                classes: HashMap::new()
            },
            ByteOrder::Little
        )
        .is_err()
    );
    let encoded = emit(&function, &spaces(), ByteOrder::Big).unwrap();
    let dies = decode(&encoded.info, &encoded.abbrev, ByteOrder::Big);
    assert_eq!(
        named(&dies, "pointer").attributes[&0x33],
        Value::Unsigned(43)
    );
    assert_eq!(
        named(&dies, "pointer").attributes[&0x0b],
        Value::Unsigned(3)
    );
}

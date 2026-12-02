use super::super::collection::{Field, ScalarKind, TypeNode};
use super::*;

fn scopes(count: usize) -> ScopeTree {
    let mut scopes = vec![Scope::root()];
    scopes.extend((1..count).map(|_| Scope {
        parent: Some(0),
        ..Scope::root()
    }));
    ScopeTree::new(scopes, Vec::new()).unwrap()
}

fn integer(bytes: u64) -> Carrier {
    Carrier {
        primitive: Primitive::Integer { signed: false },
        bytes,
    }
}
fn pointer(bytes: u64, address_space: u32) -> Carrier {
    Carrier {
        primitive: Primitive::Pointer { address_space },
        bytes,
    }
}
fn fixed(bytes: u64, align: u64) -> Layout {
    Layout {
        bytes,
        align,
        sized: true,
        representation: Representation::Memory,
    }
}

fn slice_collection() -> TypeCollection {
    TypeCollection {
        roots: vec![TypeId(1)],
        nodes: vec![
            TypeNode {
                name: "u32".into(),
                layout: fixed(4, 4),
                shape: Shape::Scalar(ScalarKind::Unsigned),
            },
            TypeNode {
                name: "slice".into(),
                layout: Layout {
                    bytes: 0,
                    align: 4,
                    sized: false,
                    representation: Representation::Memory,
                },
                shape: Shape::Slice {
                    element: TypeId(0),
                    stride: 4,
                },
            },
        ],
    }
}

fn pointer_storage(offset: u64, address_space: u32, metadata_space: Option<u32>) -> Layout {
    Layout {
        bytes: offset + 2,
        align: 16,
        sized: true,
        representation: Representation::Pair {
            first: pointer(3, address_space),
            second: metadata_space.map_or_else(|| integer(2), |space| pointer(2, space)),
            second_offset: offset,
        },
    }
}

fn unsized_function(symbol: &str, metadata_offset: u64) -> FunctionDebug {
    FunctionDebug::new(
        symbol.into(),
        slice_collection(),
        vec![StorageView::Indirect {
            object: 7,
            storage: pointer_storage(metadata_offset, 0, None),
        }],
        crate::dwarf::collection::FunctionSignature::default(),
    )
    .unwrap()
}

#[test]
fn same_object_and_type_ids_in_different_functions_never_share_frames_or_metadata_slots() {
    let mut a = unsized_function("a", 20);
    let mut b = unsized_function("b", 29);
    a.resolve_locations(&[FrameObject {
        id: 7,
        offset: -65,
        align: 16,
    }])
    .unwrap();
    b.resolve_locations(&[FrameObject {
        id: 7,
        offset: -129,
        align: 16,
    }])
    .unwrap();
    let mut one = DebugTasks::default();
    one.add(a).unwrap();
    let mut two = DebugTasks::default();
    two.add(b).unwrap();
    one.append(two).unwrap();
    assert_eq!(
        one.functions()
            .iter()
            .map(FunctionDebug::symbol)
            .collect::<Vec<_>>(),
        vec!["a", "b"]
    );
    for (function, frame, metadata) in [
        (&one.functions()[0], -65, 20),
        (&one.functions()[1], -129, 29),
    ] {
        let variable = &function.roots()[0];
        assert_eq!(
            variable.position().location().storage,
            StorageLocation::Frame {
                offset: frame,
                align: 16
            }
        );
        assert_eq!(
            variable.position().location().metadata,
            Some(ScalarSlot {
                offset: metadata,
                bytes: 2
            })
        );
        assert_eq!(
            variable.position().location().object,
            ObjectAddress::Indirect(ScalarSlot {
                offset: 0,
                bytes: 3
            })
        );
    }
    assert!(!Arc::ptr_eq(
        &one.functions()[0].roots()[0].ty.collection,
        &one.functions()[1].roots()[0].ty.collection
    ));
}

#[test]
fn type_owner_survives_task_release_without_display_name_deduplication() {
    let function = unsized_function("a", 20);
    let ty = function.roots()[0].ty().clone();
    let weak = Arc::downgrade(&ty.collection);
    drop(function);
    assert!(weak.upgrade().is_some());
    assert!(matches!(ty.node().shape, Shape::Slice { stride: 4, .. }));
    let mut different = slice_collection();
    different.nodes[0].layout = fixed(8, 8);
    different.nodes[1].shape = Shape::Slice {
        element: TypeId(0),
        stride: 8,
    };
    different.nodes[1].layout.align = 8;
    let other = FunctionDebug::new(
        "b".into(),
        different,
        vec![StorageView::Indirect {
            object: 7,
            storage: pointer_storage(20, 0, None),
        }],
        crate::dwarf::collection::FunctionSignature::default(),
    )
    .unwrap();
    assert_eq!(ty.node().name, other.roots()[0].ty().node().name);
    assert_ne!(ty.node().shape, other.roots()[0].ty().node().shape);
    drop(ty);
    assert!(weak.upgrade().is_none());
}

#[test]
fn duplicate_frames_and_alignment_drift_fail_atomically_deleted_objects_remain_unavailable() {
    let mut function = unsized_function("a", 20);
    for objects in [
        vec![
            FrameObject {
                id: 7,
                offset: -32,
                align: 16,
            },
            FrameObject {
                id: 7,
                offset: -64,
                align: 16,
            },
        ],
        vec![FrameObject {
            id: 7,
            offset: -32,
            align: 8,
        }],
        vec![FrameObject {
            id: 7,
            offset: -32,
            align: 3,
        }],
    ] {
        assert!(function.resolve_locations(&objects).is_err());
        assert_eq!(
            function.roots()[0].position().location().storage,
            StorageLocation::Object(7)
        );
    }
    function.resolve_locations(&[]).unwrap();
    assert_eq!(
        function.roots()[0].position().location().storage,
        StorageLocation::Unavailable
    );
    assert_eq!(
        function.roots()[0].position().location().metadata,
        Some(ScalarSlot {
            offset: 20,
            bytes: 2
        })
    );
    assert!(matches!(
        function.roots()[0].ty().node().shape,
        Shape::Slice { .. }
    ));
}

#[test]
fn each_fat_pointer_referent_derives_its_own_storage_offset_and_address_spaces() {
    let mut graph = slice_collection();
    graph.nodes[1].shape = Shape::Dynamic;
    graph.nodes.push(TypeNode {
        name: "pointer".into(),
        layout: pointer_storage(20, 17, Some(23)),
        shape: Shape::Pointer {
            pointee: TypeId(1),
            reference: true,
            mutable: false,
        },
    });
    graph.roots = vec![TypeId(2), TypeId(2)];
    let mut function = FunctionDebug::new(
        "a".into(),
        graph,
        vec![
            StorageView::Direct {
                object: 7,
                offset: 5,
                storage: fixed(64, 16),
            },
            StorageView::Direct {
                object: 7,
                offset: 33,
                storage: fixed(64, 16),
            },
        ],
        crate::dwarf::collection::FunctionSignature::default(),
    )
    .unwrap();
    function
        .resolve_locations(&[FrameObject {
            id: 7,
            offset: -129,
            align: 16,
        }])
        .unwrap();
    for (variable, data, metadata) in [
        (&function.roots()[0], 5, 25),
        (&function.roots()[1], 33, 53),
    ] {
        let context = MaterializedContext::from_storage(variable, 5, 5)
            .unwrap()
            .dereference()
            .unwrap();
        assert_eq!(context.address_space(), 17);
        assert_eq!(
            context.metadata_meaning(),
            Some(super::super::materialized::MetadataMeaning::RuntimeAddress { address_space: 23 })
        );
        assert!(matches!(context.node().shape, Shape::Dynamic));
        assert!(Arc::ptr_eq(
            &context.ty().collection,
            &variable.ty.collection
        ));
        let mut reads = Vec::new();
        let mut read = |space, address, bytes| {
            reads.push((space, address, bytes));
            match (space, address, bytes) {
                (5, address, 3) if address == 896 + data => Ok(2000),
                (5, address, 2) if address == 896 + metadata => Ok(4000),
                (23, 4013, 2) => Ok(37),
                (23, 4029, 1) => Ok(16),
                _ => Err("pointer read another object's slot or address space".into()),
            }
        };
        let mut inputs = super::super::materialized::MemoryInputs {
            frame_base: 1024,
            value_bits: 64,
            read: &mut read,
        };
        assert_eq!(context.object_address(&mut inputs).unwrap(), Some(2000));
        let runtime = RuntimeLayoutContract {
            metadata_address_space: 23,
            size: super::super::object_layout::RuntimeSlot {
                offset: 13,
                bytes: 2,
            },
            align: super::super::object_layout::RuntimeSlot {
                offset: 29,
                bytes: 1,
            },
        };
        assert_eq!(
            context.complete_layout(Some(runtime), &mut inputs).unwrap(),
            Some((37, 16, Vec::new()))
        );
        assert!(reads.contains(&(5, 896 + metadata, 2)));
    }
}

#[test]
fn failed_task_merge_and_invalid_storage_never_publish_partial_variables() {
    let mut destination = DebugTasks::default();
    destination.add(unsized_function("a", 20)).unwrap();
    destination.add_line_entry("a", code_forge::ir::SourceLocation::new("first.rs", 1, 1));
    let mut source = DebugTasks::default();
    source.add(unsized_function("b", 29)).unwrap();
    source.add(unsized_function("a", 20)).unwrap();
    source.add_line_entry("b", code_forge::ir::SourceLocation::new("second.rs", 2, 1));
    assert!(destination.append(source).is_err());
    assert_eq!(destination.functions().len(), 1);
    // 函数发布失败时，源码行也不能部分并入对象。
    assert_eq!(destination.line_entries().len(), 1);
    assert_eq!(destination.line_entries()[0].0, "a");
    let short = Layout {
        bytes: 21,
        ..pointer_storage(20, 0, None)
    };
    assert!(
        FunctionDebug::new(
            "bad".into(),
            slice_collection(),
            vec![StorageView::Indirect {
                object: 7,
                storage: short
            }],
            crate::dwarf::collection::FunctionSignature::default(),
        )
        .is_err()
    );
    let overlap = pointer_storage(2, 0, None);
    assert!(
        FunctionDebug::new(
            "bad".into(),
            slice_collection(),
            vec![StorageView::Indirect {
                object: 7,
                storage: overlap
            }],
            crate::dwarf::collection::FunctionSignature::default(),
        )
        .is_err()
    );
    assert!(
        FunctionDebug::new(
            "bad".into(),
            slice_collection(),
            vec![],
            crate::dwarf::collection::FunctionSignature::default(),
        )
        .is_err()
    );
    let graph = TypeCollection {
        roots: vec![TypeId(0)],
        nodes: vec![
            TypeNode {
                name: "aggregate".into(),
                layout: fixed(8, 8),
                shape: Shape::Aggregate {
                    fields: vec![Field {
                        name: "byte".into(),
                        ty: TypeId(1),
                        offset: 0,
                    }],
                    union: false,
                    packed_align: None,
                    tail_field: None,
                },
            },
            TypeNode {
                name: "byte".into(),
                layout: fixed(1, 1),
                shape: Shape::Scalar(ScalarKind::Unsigned),
            },
        ],
    };
    assert!(
        FunctionDebug::new(
            "bad".into(),
            graph,
            vec![StorageView::Direct {
                object: 7,
                offset: 1,
                storage: fixed(8, 8)
            }],
            crate::dwarf::collection::FunctionSignature::default(),
        )
        .is_err()
    );
}

#[test]
fn source_projection_chains_keep_each_pointer_metadata_and_actual_index_storage() {
    let mut graph = slice_collection();
    graph.nodes.push(TypeNode {
        name: "pointer".into(),
        layout: pointer_storage(20, 17, None),
        shape: Shape::Pointer {
            pointee: TypeId(1),
            reference: true,
            mutable: false,
        },
    });
    graph.nodes.push(TypeNode {
        name: "array".into(),
        layout: fixed(44, 1),
        shape: Shape::Array {
            element: TypeId(2),
            count: 2,
            stride: 22,
        },
    });
    graph.nodes.push(TypeNode {
        name: "index".into(),
        layout: Layout {
            bytes: 3,
            align: 1,
            sized: true,
            representation: Representation::Scalar(integer(3)),
        },
        shape: Shape::Scalar(ScalarKind::Unsigned),
    });
    graph.roots = vec![TypeId(3), TypeId(4)];
    let declaration = Declaration {
        file: Some("projection.rs".into()),
        line: Some(17),
        column: Some(9),
    };
    let sources = vec![
        SourceVariable {
            name: "first".into(),
            argument_index: None,
            scope: 0,
            declaration: declaration.clone(),
            description: SourceDescription::Whole(SourceValue::Place {
                root: 0,
                projections: vec![
                    Projection::ConstantIndex {
                        offset: 0,
                        from_end: false,
                        min_length: 2,
                    },
                    Projection::Dereference,
                ],
            }),
        },
        SourceVariable {
            name: "second".into(),
            argument_index: None,
            scope: 0,
            declaration: declaration.clone(),
            description: SourceDescription::Whole(SourceValue::Place {
                root: 0,
                projections: vec![
                    Projection::ConstantIndex {
                        offset: 1,
                        from_end: false,
                        min_length: 2,
                    },
                    Projection::Dereference,
                ],
            }),
        },
        SourceVariable {
            name: "selected".into(),
            argument_index: None,
            scope: 0,
            declaration,
            description: SourceDescription::Whole(SourceValue::Place {
                root: 0,
                projections: vec![Projection::Index { root: 1 }, Projection::Dereference],
            }),
        },
    ];
    let mut function = FunctionDebug::new(
        "projection".into(),
        graph,
        vec![
            StorageView::Direct {
                object: 7,
                offset: 5,
                storage: fixed(96, 16),
            },
            StorageView::Direct {
                object: 8,
                offset: 0,
                storage: fixed(3, 1),
            },
        ],
        crate::dwarf::collection::FunctionSignature::default(),
    )
    .unwrap()
    .publish_sources(FunctionSources {
        storage_space: 5,
        scopes: scopes(1),
        variables: sources,
        contracts: vec![],
    })
    .unwrap();
    function
        .resolve_locations(&[
            FrameObject {
                id: 7,
                offset: -129,
                align: 16,
            },
            FrameObject {
                id: 8,
                offset: -65,
                align: 1,
            },
        ])
        .unwrap();
    let memory = HashMap::from([
        ((5, 901, 3), 2000),
        ((5, 921, 2), 3),
        ((5, 923, 3), 4000),
        ((5, 943, 2), 5),
        ((5, 959, 3), 1),
    ]);
    let mut read = |space, address, width| {
        memory
            .get(&(space, address, width))
            .copied()
            .ok_or("unexpected source projection read".into())
    };
    let mut inputs = super::super::recipe::MemoryInputs {
        frame_base: 1024,
        value_bits: 64,
        read: &mut read,
    };
    for (index, address, size) in [(0, 2000, 12), (1, 4000, 20), (2, 4000, 20)] {
        let source = &function.sources()[index];
        let context = function.source_type(source).unwrap();
        assert_eq!(context.address_space(), 17);
        assert_eq!(context.object_address(&mut inputs).unwrap(), Some(address));
        assert_eq!(
            context.complete_layout(None, &mut inputs).unwrap(),
            Some((size, 4, vec![]))
        );
        assert_eq!(source.declaration.column, Some(9));
    }
}

#[test]
fn projected_views_are_rebuilt_after_frame_resolution_and_reject_foreign_roots() {
    let source = SourceVariable {
        name: "tail".into(),
        argument_index: Some(1),
        scope: 0,
        declaration: Declaration {
            file: None,
            line: None,
            column: None,
        },
        description: SourceDescription::Whole(SourceValue::Place {
            root: 0,
            projections: Vec::new(),
        }),
    };
    let mut function = unsized_function("projected", 20)
        .publish_sources(FunctionSources {
            storage_space: 5,
            scopes: scopes(1),
            variables: vec![source.clone()],
            contracts: vec![],
        })
        .unwrap();
    let mut read = |_, _, _| -> Result<u64, String> { panic!("unavailable storage read memory") };
    let mut inputs = super::super::recipe::MemoryInputs {
        frame_base: 1024,
        value_bits: 64,
        read: &mut read,
    };
    assert!(
        function
            .source_type(&source)
            .unwrap()
            .object_address(&mut inputs)
            .is_err()
    );
    function.resolve_locations(&[]).unwrap();
    assert_eq!(
        function
            .source_type(&source)
            .unwrap()
            .object_address(&mut inputs)
            .unwrap(),
        None
    );
    assert!(
        function
            .source_type(&SourceVariable {
                description: SourceDescription::Whole(SourceValue::Place {
                    root: 1,
                    projections: Vec::new()
                }),
                ..source.clone()
            })
            .is_err()
    );
    assert!(
        unsized_function("invalid", 20)
            .publish_sources(FunctionSources {
                storage_space: 5,
                scopes: scopes(1),
                variables: vec![SourceVariable {
                    description: SourceDescription::Whole(SourceValue::Place {
                        root: 0,
                        projections: vec![Projection::Index { root: 99 }]
                    }),
                    ..source
                }],
                contracts: vec![]
            })
            .is_err()
    );
}

fn fragmented_function() -> (FunctionDebug, SourceVariable) {
    let graph = TypeCollection {
        roots: vec![TypeId(0), TypeId(1)],
        nodes: vec![
            TypeNode {
                name: "Original".into(),
                layout: fixed(16, 4),
                shape: Shape::Aggregate {
                    fields: vec![
                        Field {
                            name: "first".into(),
                            ty: TypeId(1),
                            offset: 12,
                        },
                        Field {
                            name: "second".into(),
                            ty: TypeId(1),
                            offset: 0,
                        },
                    ],
                    union: false,
                    packed_align: None,
                    tail_field: None,
                },
            },
            TypeNode {
                name: "u32".into(),
                layout: fixed(4, 4),
                shape: Shape::Scalar(ScalarKind::Unsigned),
            },
        ],
    };
    let source = SourceVariable {
        name: "original".into(),
        argument_index: Some(7),
        scope: 19,
        declaration: Declaration {
            file: Some("fragment.rs".into()),
            line: Some(11),
            column: Some(3),
        },
        description: SourceDescription::Composite {
            root: 0,
            fragments: vec![
                SourceFragment {
                    fields: vec![0],
                    value: SourceValue::Place {
                        root: 1,
                        projections: Vec::new(),
                    },
                },
                SourceFragment {
                    fields: vec![1],
                    value: SourceValue::Constant {
                        root: 1,
                        value: ConstantValue::Immediate {
                            bytes: vec![23, 0, 0, 0],
                            addresses: Vec::new(),
                        },
                    },
                },
            ],
        },
    };
    let function = FunctionDebug::new(
        "fragments".into(),
        graph,
        vec![
            StorageView::Unavailable,
            StorageView::Direct {
                object: 7,
                offset: 0,
                storage: fixed(4, 4),
            },
        ],
        crate::dwarf::collection::FunctionSignature::default(),
    )
    .unwrap();
    (function, source)
}

#[test]
fn composite_variables_keep_full_type_argument_identity_and_constant_pieces_after_storage_deletion()
{
    let (mut function, source) = fragmented_function();
    function = function
        .publish_sources(FunctionSources {
            storage_space: 0,
            scopes: scopes(20),
            variables: vec![source],
            contracts: Vec::new(),
        })
        .unwrap();
    function.resolve_locations(&[]).unwrap();
    let source = &function.sources()[0];
    assert_eq!(source.argument_index, Some(7));
    assert_eq!(source.scope, 19);
    assert_eq!(
        function.source_type(source).unwrap().node().name,
        "Original"
    );
    let expression = function
        .source_expression(
            source,
            super::super::types::ExpressionEncoding {
                address_bytes: 4,
                byte_order: super::super::types::ByteOrder::Big,
                has_frame_base: false,
            },
            &DwarfAddressSpaces {
                default: 0,
                classes: HashMap::new(),
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        expression.bytes,
        [0x9e, 4, 23, 0, 0, 0, 0x93, 4, 0x93, 8, 0x93, 4]
    );
}

#[test]
fn composite_variables_reject_overlaps_wrong_field_types_and_foreign_roots_before_publication() {
    let (function, source) = fragmented_function();
    let mut overlap = source.clone();
    let SourceDescription::Composite { fragments, .. } = &mut overlap.description else {
        unreachable!();
    };
    fragments[1].fields = vec![0];
    assert!(
        function
            .clone()
            .publish_sources(FunctionSources {
                storage_space: 0,
                scopes: scopes(20),
                variables: vec![overlap],
                contracts: Vec::new()
            })
            .is_err()
    );
    let mut wrong_type = source.clone();
    let SourceDescription::Composite { fragments, .. } = &mut wrong_type.description else {
        unreachable!();
    };
    fragments[0].value = SourceValue::Place {
        root: 0,
        projections: Vec::new(),
    };
    assert!(
        function
            .clone()
            .publish_sources(FunctionSources {
                storage_space: 0,
                scopes: scopes(20),
                variables: vec![wrong_type],
                contracts: Vec::new()
            })
            .is_err()
    );
    let mut foreign = source.clone();
    let SourceDescription::Composite { root, .. } = &mut foreign.description else {
        unreachable!();
    };
    *root = 99;
    assert!(
        function
            .clone()
            .publish_sources(FunctionSources {
                storage_space: 0,
                scopes: scopes(20),
                variables: vec![foreign],
                contracts: Vec::new()
            })
            .is_err()
    );
    assert!(
        function
            .publish_sources(FunctionSources {
                storage_space: 0,
                scopes: scopes(20),
                variables: vec![SourceVariable {
                    argument_index: Some(0),
                    ..source
                }],
                contracts: Vec::new()
            })
            .is_err()
    );
}

fn reference_fragment(bytes: u64) -> (FunctionDebug, SourceVariable) {
    let layout = Layout {
        representation: Representation::Scalar(pointer(bytes, 0)),
        ..fixed(bytes, bytes)
    };
    let graph = TypeCollection {
        roots: vec![TypeId(0), TypeId(2)],
        nodes: vec![
            TypeNode {
                name: "Capture".into(),
                layout: fixed(bytes * 2, bytes),
                shape: Shape::Aggregate {
                    fields: vec![Field {
                        name: "shared".into(),
                        ty: TypeId(1),
                        offset: bytes,
                    }],
                    union: false,
                    packed_align: None,
                    tail_field: None,
                },
            },
            TypeNode {
                name: "&u8".into(),
                layout: layout.clone(),
                shape: Shape::Pointer {
                    pointee: TypeId(3),
                    reference: true,
                    mutable: false,
                },
            },
            TypeNode {
                name: "&mut u8".into(),
                layout,
                shape: Shape::Pointer {
                    pointee: TypeId(3),
                    reference: true,
                    mutable: true,
                },
            },
            TypeNode {
                name: "u8".into(),
                layout: fixed(1, 1),
                shape: Shape::Scalar(ScalarKind::Unsigned),
            },
        ],
    };
    let source = SourceVariable {
        name: "capture".into(),
        argument_index: None,
        scope: 0,
        declaration: Declaration::default(),
        description: SourceDescription::Composite {
            root: 0,
            fragments: vec![SourceFragment {
                fields: vec![0],
                value: SourceValue::Place {
                    root: 1,
                    projections: Vec::new(),
                },
            }],
        },
    };
    (
        FunctionDebug::new(
            "reference_fragment".into(),
            graph,
            vec![StorageView::Unavailable, StorageView::Unavailable],
            FunctionSignature::default(),
        )
        .unwrap(),
        source,
    )
}

#[test]
fn optimized_reference_fragments_keep_source_type_with_distinct_transport_type() {
    // rustc GVN 消除重借用后，闭包的共享字段可直接引用可变参数槽。
    // 8／16／32／64 位均使用目标宽度，源字段类型与根的可变性各自保留。
    for bytes in [1, 2, 4, 8] {
        let (function, source) = reference_fragment(bytes);
        let function = function
            .publish_sources(FunctionSources {
                storage_space: 0,
                scopes: scopes(1),
                variables: vec![source],
                contracts: Vec::new(),
            })
            .unwrap();
        let source = &function.sources()[0];
        let fragments = function.locate_fragments(source).unwrap();
        assert_eq!((fragments[0].offset, fragments[0].bytes), (bytes, bytes));
        let source_type = function.source_type(source).unwrap().ty();
        assert_eq!(source_type.collection().get(TypeId(1)).unwrap().name, "&u8");
        assert_eq!(
            function
                .materialize(fragments[0].value)
                .unwrap()
                .node()
                .name,
            "&mut u8"
        );
    }
}

#[test]
fn fragment_transport_rejects_equal_size_with_different_carriers_and_pair_offsets() {
    let (function, source) = reference_fragment(4);
    let original = function.roots()[0].ty().collection().clone();
    // 等长整数与指针、不同地址空间及标量对偏移都不能作为相同传输表示。
    for (expected, supplied) in [
        (
            Representation::Scalar(pointer(4, 0)),
            Representation::Scalar(integer(4)),
        ),
        (
            Representation::Scalar(pointer(4, 0)),
            Representation::Scalar(pointer(4, 23)),
        ),
        (
            Representation::Pair {
                first: pointer(1, 0),
                second: integer(1),
                second_offset: 1,
            },
            Representation::Pair {
                first: pointer(1, 0),
                second: integer(1),
                second_offset: 2,
            },
        ),
    ] {
        let mut graph = original.clone();
        graph.nodes[1].layout.representation = expected;
        if matches!(
            supplied,
            Representation::Scalar(Carrier {
                primitive: Primitive::Integer { .. },
                ..
            })
        ) {
            graph.nodes[2].name = "u32".into();
            graph.nodes[2].shape = Shape::Scalar(ScalarKind::Unsigned);
        }
        graph.nodes[2].layout.representation = supplied;
        let function = FunctionDebug::new(
            "invalid_transport".into(),
            graph,
            vec![StorageView::Unavailable, StorageView::Unavailable],
            FunctionSignature::default(),
        )
        .unwrap();
        let error = function
            .publish_sources(FunctionSources {
                storage_space: 0,
                scopes: scopes(1),
                variables: vec![source.clone()],
                contracts: Vec::new(),
            })
            .unwrap_err();
        assert!(
            error.contains("debug fragment value representation differs"),
            "{error}"
        );
    }
}

#[test]
fn constant_source_addresses_resolve_with_their_own_task_data_graph() {
    let (function, source) = fragmented_function();
    let constant = SourceVariable {
        description: SourceDescription::Whole(SourceValue::Constant {
            root: 1,
            value: ConstantValue::Immediate {
                bytes: vec![0; 4],
                addresses: vec![super::super::values::ConstantAddress {
                    offset: 0,
                    bytes: 4,
                    address_space: 0,
                    symbol: "$forge_data_root_0".into(),
                    addend: 3,
                }],
            },
        }),
        ..source
    };
    let mut one = DebugTasks::default();
    let mut two = DebugTasks::default();
    one.add(
        function
            .clone()
            .publish_sources(FunctionSources {
                storage_space: 0,
                scopes: scopes(20),
                variables: vec![constant.clone()],
                contracts: Vec::new(),
            })
            .unwrap(),
    )
    .unwrap();
    two.add(
        function
            .publish_sources(FunctionSources {
                storage_space: 0,
                scopes: scopes(20),
                variables: vec![constant],
                contracts: Vec::new(),
            })
            .unwrap(),
    )
    .unwrap();
    one.resolve_data_symbols(&HashMap::from([(
        "$forge_data_root_0".into(),
        "left_allocation".into(),
    )]));
    two.resolve_data_symbols(&HashMap::from([(
        "$forge_data_root_0".into(),
        "right_allocation".into(),
    )]));
    for (tasks, symbol) in [(one, "left_allocation"), (two, "right_allocation")] {
        let function = &tasks.functions()[0];
        let expression = function
            .source_expression(
                &function.sources()[0],
                super::super::types::ExpressionEncoding {
                    address_bytes: 4,
                    byte_order: super::super::types::ByteOrder::Little,
                    has_frame_base: false,
                },
                &DwarfAddressSpaces {
                    default: 0,
                    classes: HashMap::new(),
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            expression.relocations[0].target,
            code_forge::forge_object::DebugTarget::Symbol(symbol.into())
        );
        assert_eq!(expression.relocations[0].addend, 3);
    }
}

#[test]
fn wide_pointer_constants_inside_mir_fragments_compose_without_nested_piece_descriptions() {
    let pair_layout = Layout {
        bytes: 16,
        align: 8,
        sized: true,
        representation: Representation::Pair {
            first: pointer(8, 0),
            second: integer(8),
            second_offset: 8,
        },
    };
    let graph = TypeCollection {
        roots: vec![TypeId(0), TypeId(1)],
        nodes: vec![
            TypeNode {
                name: "Outer".into(),
                layout: fixed(24, 8),
                shape: Shape::Aggregate {
                    fields: vec![Field {
                        name: "view".into(),
                        ty: TypeId(1),
                        offset: 8,
                    }],
                    union: false,
                    packed_align: None,
                    tail_field: None,
                },
            },
            TypeNode {
                name: "&[u32]".into(),
                layout: pair_layout,
                shape: Shape::Pointer {
                    pointee: TypeId(2),
                    reference: true,
                    mutable: false,
                },
            },
            TypeNode {
                name: "[u32]".into(),
                layout: Layout {
                    sized: false,
                    ..fixed(0, 4)
                },
                shape: Shape::Slice {
                    element: TypeId(3),
                    stride: 4,
                },
            },
            TypeNode {
                name: "u32".into(),
                layout: fixed(4, 4),
                shape: Shape::Scalar(ScalarKind::Unsigned),
            },
        ],
    };
    let mut bytes = vec![0; 16];
    bytes[8] = 3;
    let source = SourceVariable {
        name: "outer".into(),
        argument_index: None,
        scope: 0,
        declaration: Declaration {
            file: None,
            line: None,
            column: None,
        },
        description: SourceDescription::Composite {
            root: 0,
            fragments: vec![SourceFragment {
                fields: vec![0],
                value: SourceValue::Constant {
                    root: 1,
                    value: ConstantValue::Immediate {
                        bytes,
                        addresses: vec![super::super::values::ConstantAddress {
                            offset: 0,
                            bytes: 8,
                            address_space: 0,
                            symbol: "data".into(),
                            addend: 0,
                        }],
                    },
                },
            }],
        },
    };
    let function = FunctionDebug::new(
        "nested".into(),
        graph,
        vec![StorageView::Unavailable, StorageView::Unavailable],
        crate::dwarf::collection::FunctionSignature::default(),
    )
    .unwrap()
    .publish_sources(FunctionSources {
        storage_space: 0,
        scopes: scopes(1),
        variables: vec![source],
        contracts: Vec::new(),
    })
    .unwrap();
    let expression = function
        .source_expression(
            &function.sources()[0],
            super::super::types::ExpressionEncoding {
                address_bytes: 8,
                byte_order: super::super::types::ByteOrder::Little,
                has_frame_base: false,
            },
            &DwarfAddressSpaces {
                default: 0,
                classes: HashMap::new(),
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        expression.bytes,
        [
            0x93, 8, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0x9f, 0x93, 8, 0x9e, 8, 3, 0, 0, 0, 0, 0, 0, 0,
            0x93, 8
        ]
    );
    assert_eq!(expression.relocations[0].offset, 3);
}

fn borrowed_function(width: u64) -> (FunctionDebug, SourceVariable) {
    let graph = TypeCollection {
        roots: vec![TypeId(2), TypeId(1)],
        nodes: vec![
            TypeNode {
                name: "word".into(),
                layout: fixed(4, 4),
                shape: Shape::Scalar(ScalarKind::Unsigned),
            },
            TypeNode {
                name: "reference".into(),
                layout: Layout {
                    representation: Representation::Scalar(pointer(width, 0)),
                    ..fixed(width, 1)
                },
                shape: Shape::Pointer {
                    pointee: TypeId(0),
                    reference: true,
                    mutable: false,
                },
            },
            TypeNode {
                name: "object".into(),
                layout: fixed(8, 4),
                shape: Shape::Aggregate {
                    fields: vec![Field {
                        name: "value".into(),
                        ty: TypeId(0),
                        offset: 4,
                    }],
                    union: false,
                    packed_align: None,
                    tail_field: None,
                },
            },
        ],
    };
    let source = SourceVariable {
        name: "borrowed".into(),
        argument_index: Some(1),
        scope: 0,
        declaration: Declaration::default(),
        description: SourceDescription::Whole(SourceValue::Address {
            root: 1,
            place: SourcePlace {
                root: 0,
                projections: vec![Projection::Field(0)],
            },
        }),
    };
    let function = FunctionDebug::new(
        "borrow".into(),
        graph,
        vec![
            StorageView::Direct {
                object: 7,
                offset: 0,
                storage: fixed(8, 4),
            },
            StorageView::Unavailable,
        ],
        crate::dwarf::collection::FunctionSignature::default(),
    )
    .unwrap();
    (function, source)
}

#[test]
fn borrowed_addresses_use_the_live_object_across_target_widths_and_byte_orders() {
    for width in [1, 2, 3, 4, 8] {
        let (mut function, source) = borrowed_function(width);
        function
            .resolve_locations(&[FrameObject {
                id: 7,
                offset: -16,
                align: 4,
            }])
            .unwrap();
        let function = function
            .publish_sources(FunctionSources {
                storage_space: 0,
                scopes: scopes(1),
                variables: vec![source],
                contracts: vec![],
            })
            .unwrap();
        for byte_order in [
            super::super::types::ByteOrder::Little,
            super::super::types::ByteOrder::Big,
        ] {
            let encoding = ExpressionEncoding {
                address_bytes: width as u8,
                byte_order,
                has_frame_base: true,
            };
            let expression = function
                .source_expression(
                    &function.sources()[0],
                    encoding,
                    &DwarfAddressSpaces {
                        default: 0,
                        classes: HashMap::new(),
                    },
                )
                .unwrap()
                .unwrap();
            // 不读取已删除的指针槽；独立求值器验证被借用字段的真实地址。
            let mut read =
                |_, _, _| Err("borrowed address unexpectedly read a pointer slot".into());
            assert_eq!(
                super::super::recipe::tests::run_composite(
                    &expression.bytes,
                    encoding,
                    64,
                    &mut read,
                    0
                )
                .unwrap(),
                vec![(width * 8, Some(52))]
            );
            assert!(expression.relocations.is_empty());
            assert!(
                function
                    .source_expression(
                        &function.sources()[0],
                        ExpressionEncoding {
                            has_frame_base: false,
                            ..encoding
                        },
                        &DwarfAddressSpaces {
                            default: 0,
                            classes: HashMap::new()
                        }
                    )
                    .unwrap()
                    .is_none()
            );
        }
    }
}

#[test]
fn borrowed_addresses_reject_foreign_roots_pointee_drift_and_address_space_changes() {
    let (function, _) = borrowed_function(4);
    for value in [
        SourceValue::Address {
            root: 99,
            place: SourcePlace {
                root: 0,
                projections: vec![Projection::Field(0)],
            },
        },
        SourceValue::Address {
            root: 1,
            place: SourcePlace {
                root: 99,
                projections: vec![],
            },
        },
        SourceValue::Address {
            root: 0,
            place: SourcePlace {
                root: 0,
                projections: vec![],
            },
        },
        SourceValue::Address {
            root: 1,
            place: SourcePlace {
                root: 0,
                projections: vec![],
            },
        },
    ] {
        assert!(function.materialize(&value).is_err());
    }
    let (mut function, source) = borrowed_function(4);
    function.resolve_locations(&[]).unwrap();
    assert!(
        function
            .source_expression(
                &source,
                ExpressionEncoding {
                    address_bytes: 4,
                    byte_order: super::super::types::ByteOrder::Little,
                    has_frame_base: true
                },
                &DwarfAddressSpaces {
                    default: 0,
                    classes: HashMap::new()
                }
            )
            .unwrap()
            .is_none()
    );
    let (function, source) = borrowed_function(4);
    let context = function
        .materialize_place(0, &[Projection::Field(0)])
        .unwrap();
    let (other, _) = borrowed_function(4);
    assert!(
        context
            .validate_address_type(other.roots()[1].ty())
            .is_err()
    );
    let mut graph = function.roots()[0].ty().collection().clone();
    graph.nodes[1].layout.representation = Representation::Scalar(pointer(4, 17));
    let function = FunctionDebug::new(
        "space".into(),
        graph,
        vec![StorageView::Unavailable, StorageView::Unavailable],
        crate::dwarf::collection::FunctionSignature::default(),
    )
    .unwrap();
    assert!(function.source_type(&source).is_err());
}

#[test]
fn wide_borrowed_addresses_flatten_into_source_fragments_with_real_metadata_and_padding() {
    let graph = TypeCollection {
        roots: vec![TypeId(0), TypeId(1), TypeId(2), TypeId(4)],
        nodes: vec![
            TypeNode {
                name: "array".into(),
                layout: fixed(12, 4),
                shape: Shape::Array {
                    element: TypeId(3),
                    count: 3,
                    stride: 4,
                },
            },
            TypeNode {
                name: "view".into(),
                layout: Layout {
                    bytes: 7,
                    align: 1,
                    sized: true,
                    representation: Representation::Pair {
                        first: pointer(3, 0),
                        second: integer(2),
                        second_offset: 5,
                    },
                },
                shape: Shape::Pointer {
                    pointee: TypeId(2),
                    reference: true,
                    mutable: false,
                },
            },
            TypeNode {
                name: "slice".into(),
                layout: Layout {
                    sized: false,
                    ..fixed(0, 4)
                },
                shape: Shape::Slice {
                    element: TypeId(3),
                    stride: 4,
                },
            },
            TypeNode {
                name: "word".into(),
                layout: fixed(4, 4),
                shape: Shape::Scalar(ScalarKind::Unsigned),
            },
            TypeNode {
                name: "outer".into(),
                layout: fixed(12, 1),
                shape: Shape::Aggregate {
                    fields: vec![Field {
                        name: "view".into(),
                        ty: TypeId(1),
                        offset: 2,
                    }],
                    union: false,
                    packed_align: None,
                    tail_field: None,
                },
            },
        ],
    };
    let source = SourceVariable {
        name: "outer".into(),
        argument_index: None,
        scope: 0,
        declaration: Declaration::default(),
        description: SourceDescription::Composite {
            root: 3,
            fragments: vec![SourceFragment {
                fields: vec![0],
                value: SourceValue::Address {
                    root: 1,
                    place: SourcePlace {
                        root: 0,
                        projections: vec![Projection::Subslice {
                            from: 1,
                            to: 3,
                            from_end: false,
                            result_root: 2,
                        }],
                    },
                },
            }],
        },
    };
    let mut function = FunctionDebug::new(
        "wide".into(),
        graph,
        vec![
            StorageView::Direct {
                object: 7,
                offset: 0,
                storage: fixed(12, 4),
            },
            StorageView::Unavailable,
            StorageView::Unavailable,
            StorageView::Unavailable,
        ],
        crate::dwarf::collection::FunctionSignature::default(),
    )
    .unwrap()
    .publish_sources(FunctionSources {
        storage_space: 0,
        scopes: scopes(1),
        variables: vec![source],
        contracts: vec![],
    })
    .unwrap();
    let mut unavailable = function.clone();
    unavailable.resolve_locations(&[]).unwrap();
    function
        .resolve_locations(&[FrameObject {
            id: 7,
            offset: -16,
            align: 4,
        }])
        .unwrap();
    let encoding = ExpressionEncoding {
        address_bytes: 4,
        byte_order: super::super::types::ByteOrder::Big,
        has_frame_base: true,
    };
    let spaces = DwarfAddressSpaces {
        default: 0,
        classes: HashMap::new(),
    };
    let expression = function
        .source_expression(&function.sources()[0], encoding, &spaces)
        .unwrap()
        .unwrap();
    assert_eq!(&expression.bytes[..2], [0x93, 2]);
    let data_end = expression
        .bytes
        .iter()
        .position(|byte| *byte == 0x9f)
        .unwrap();
    let mut read = |_, _, _| Err("wide borrow unexpectedly read a pointer spill slot".into());
    assert_eq!(
        super::super::recipe::tests::run(
            &expression.bytes[2..data_end],
            encoding,
            64,
            &mut read,
            0
        )
        .unwrap(),
        Some(52)
    );
    assert_eq!(
        &expression.bytes[data_end + 1..data_end + 5],
        [0x93, 3, 0x93, 2]
    );
    let metadata_start = data_end + 5;
    let metadata_end = metadata_start
        + expression.bytes[metadata_start..]
            .iter()
            .position(|byte| *byte == 0x9f)
            .unwrap();
    assert_eq!(
        super::super::recipe::tests::run(
            &expression.bytes[metadata_start..metadata_end],
            encoding,
            64,
            &mut read,
            0
        )
        .unwrap(),
        Some(2)
    );
    assert_eq!(&expression.bytes[metadata_end + 1..], [0x93, 2, 0x93, 3]);
    // 整个地址来源消失时，不发射可用 metadata 或残留的指针组件。
    assert_eq!(
        unavailable
            .source_expression(&unavailable.sources()[0], encoding, &spaces)
            .unwrap()
            .unwrap()
            .bytes,
        [0x93, 12]
    );
}

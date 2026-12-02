use super::super::collection::{Carrier, Field, Layout, ScalarKind, TypeCollection};
use super::super::instances::{FrameObject, FunctionDebug, StorageView};
use super::super::object_layout::RuntimeSlot;
use super::*;

fn fixed(bytes: u64, align: u64) -> Layout {
    Layout {
        bytes,
        align,
        sized: true,
        representation: Representation::Memory,
    }
}
fn pointer(bytes: u64, space: u32) -> Carrier {
    Carrier {
        primitive: Primitive::Pointer {
            address_space: space,
        },
        bytes,
    }
}
fn pair(data_space: u32, meta_space: Option<u32>, offset: u64) -> Layout {
    Layout {
        bytes: offset + 2,
        align: 1,
        sized: true,
        representation: Representation::Pair {
            first: pointer(3, data_space),
            second: meta_space.map_or(
                Carrier {
                    primitive: Primitive::Integer { signed: false },
                    bytes: 2,
                },
                |space| pointer(2, space),
            ),
            second_offset: offset,
        },
    }
}
fn slice_graph() -> TypeCollection {
    TypeCollection {
        roots: vec![],
        nodes: vec![
            TypeNode {
                name: "element".into(),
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
            TypeNode {
                name: "pointer".into(),
                layout: pair(17, None, 9),
                shape: Shape::Pointer {
                    pointee: TypeId(1),
                    reference: true,
                    mutable: false,
                },
            },
        ],
    }
}
fn function(mut graph: TypeCollection, root: TypeId, storage: StorageView) -> FunctionDebug {
    graph.roots = vec![root];
    FunctionDebug::new(
        "probe".into(),
        graph,
        vec![storage],
        crate::dwarf::collection::FunctionSignature::default(),
    )
    .unwrap()
}
fn resolve(function: &mut FunctionDebug, align: u64) {
    function
        .resolve_locations(&[FrameObject {
            id: 7,
            offset: -65,
            align,
        }])
        .unwrap();
}
fn read_memory<'a>(
    memory: &'a HashMap<(u32, u64, u8), u64>,
    reads: &'a mut Vec<(u32, u64, u8)>,
) -> impl FnMut(u32, u64, u8) -> Result<u64, String> + 'a {
    move |space, address, bytes| {
        reads.push((space, address, bytes));
        memory
            .get(&(space, address, bytes))
            .copied()
            .ok_or_else(|| format!("unexpected read {space}/{address}/{bytes}"))
    }
}

#[test]
fn aggregate_pointers_have_independent_lengths_offsets_and_spaces() {
    let mut graph = slice_graph();
    graph.nodes.push(TypeNode {
        name: "two".into(),
        layout: fixed(40, 16),
        shape: Shape::Aggregate {
            fields: vec![
                Field {
                    name: "first".into(),
                    ty: TypeId(2),
                    offset: 5,
                },
                Field {
                    name: "second".into(),
                    ty: TypeId(2),
                    offset: 25,
                },
            ],
            union: false,
            packed_align: None,
            tail_field: None,
        },
    });
    let mut function = function(
        graph,
        TypeId(3),
        StorageView::Direct {
            object: 7,
            offset: 0,
            storage: fixed(48, 16),
        },
    );
    resolve(&mut function, 16);
    let root = MaterializedContext::from_storage(&function.roots()[0], 5, 5).unwrap();
    let first = root.field(0, None).unwrap().dereference().unwrap();
    let second = root.field(1, None).unwrap().dereference().unwrap();
    drop(root);
    drop(function);
    let memory = HashMap::from([
        ((5, 965, 3), 2000),
        ((5, 974, 2), 3),
        ((5, 985, 3), 4000),
        ((5, 994, 2), 7),
    ]);
    let mut reads = vec![];
    {
        let mut read = read_memory(&memory, &mut reads);
        let mut inputs = MemoryInputs {
            frame_base: 1024,
            value_bits: 64,
            read: &mut read,
        };
        assert_eq!(first.object_address(&mut inputs).unwrap(), Some(2000));
        assert_eq!(
            first.complete_layout(None, &mut inputs).unwrap(),
            Some((12, 4, vec![]))
        );
        assert_eq!(second.object_address(&mut inputs).unwrap(), Some(4000));
        assert_eq!(
            second.complete_layout(None, &mut inputs).unwrap(),
            Some((28, 4, vec![]))
        );
        assert_eq!(first.address_space(), 17);
    }
    assert!(reads.contains(&(5, 974, 2)) && reads.contains(&(5, 994, 2)));
}

#[test]
fn indirectly_stored_pointer_chain_keeps_each_new_metadata_source() {
    let mut graph = slice_graph();
    graph.nodes.push(TypeNode {
        name: "pointer-to-pointer".into(),
        layout: Layout {
            representation: Representation::Scalar(pointer(3, 31)),
            ..fixed(3, 1)
        },
        shape: Shape::Pointer {
            pointee: TypeId(2),
            reference: false,
            mutable: false,
        },
    });
    let mut function = function(
        graph,
        TypeId(3),
        StorageView::Direct {
            object: 7,
            offset: 0,
            storage: fixed(16, 16),
        },
    );
    resolve(&mut function, 16);
    let context = MaterializedContext::from_storage(&function.roots()[0], 5, 5)
        .unwrap()
        .dereference()
        .unwrap()
        .dereference()
        .unwrap();
    let memory = HashMap::from([
        ((5, 960, 3), 2000),
        ((31, 2000, 3), 4000),
        ((31, 2009, 2), 6),
    ]);
    let mut reads = vec![];
    {
        let mut read = read_memory(&memory, &mut reads);
        let mut inputs = MemoryInputs {
            frame_base: 1024,
            value_bits: 64,
            read: &mut read,
        };
        assert_eq!(context.object_address(&mut inputs).unwrap(), Some(4000));
        assert_eq!(
            context.complete_layout(None, &mut inputs).unwrap(),
            Some((24, 4, vec![]))
        );
    }
    assert!(reads.contains(&(31, 2009, 2)));
    assert!(reads.iter().all(|&(space, _, _)| space == 5 || space == 31));
}

#[test]
fn pointer_inside_unsized_wrapper_does_not_borrow_outer_tail_length() {
    let mut graph = slice_graph();
    graph.nodes.push(TypeNode {
        name: "wrapper".into(),
        layout: Layout {
            bytes: 12,
            align: 4,
            sized: false,
            representation: Representation::Memory,
        },
        shape: Shape::Aggregate {
            fields: vec![
                Field {
                    name: "inner".into(),
                    ty: TypeId(2),
                    offset: 0,
                },
                Field {
                    name: "tail".into(),
                    ty: TypeId(1),
                    offset: 12,
                },
            ],
            union: false,
            packed_align: None,
            tail_field: Some(1),
        },
    });
    let mut function = function(
        graph,
        TypeId(3),
        StorageView::Indirect {
            object: 7,
            storage: Layout {
                align: 16,
                ..pair(17, None, 20)
            },
        },
    );
    resolve(&mut function, 16);
    let root = MaterializedContext::from_storage(&function.roots()[0], 5, 17).unwrap();
    let inner = root.field(0, None).unwrap().dereference().unwrap();
    let tail = root.field(1, None).unwrap();
    let memory = HashMap::from([
        ((5, 960, 3), 2000),
        ((5, 980, 2), 3),
        ((17, 2000, 3), 4000),
        ((17, 2009, 2), 7),
    ]);
    let mut reads = vec![];
    let mut read = read_memory(&memory, &mut reads);
    let mut inputs = MemoryInputs {
        frame_base: 1024,
        value_bits: 64,
        read: &mut read,
    };
    assert_eq!(
        root.complete_layout(None, &mut inputs).unwrap(),
        Some((24, 4, vec![0, 12]))
    );
    assert_eq!(tail.object_address(&mut inputs).unwrap(), Some(2012));
    assert_eq!(
        tail.complete_layout(None, &mut inputs).unwrap(),
        Some((12, 4, vec![]))
    );
    assert_eq!(
        inner.complete_layout(None, &mut inputs).unwrap(),
        Some((28, 4, vec![]))
    );
}

#[test]
fn dynamic_packed_tail_reads_actual_vtable_space_and_checks_raw_alignment() {
    let mut graph = slice_graph();
    graph.nodes[1].shape = Shape::Dynamic;
    graph.nodes.push(TypeNode {
        name: "packed-tail".into(),
        layout: Layout {
            bytes: 2,
            align: 1,
            sized: false,
            representation: Representation::Memory,
        },
        shape: Shape::Aggregate {
            fields: vec![
                Field {
                    name: "prefix".into(),
                    ty: TypeId(4),
                    offset: 0,
                },
                Field {
                    name: "tail".into(),
                    ty: TypeId(1),
                    offset: 2,
                },
            ],
            union: false,
            packed_align: Some(1),
            tail_field: Some(1),
        },
    });
    graph.nodes.push(TypeNode {
        name: "u16".into(),
        layout: fixed(2, 2),
        shape: Shape::Scalar(ScalarKind::Unsigned),
    });
    let mut function = function(
        graph,
        TypeId(3),
        StorageView::Indirect {
            object: 7,
            storage: Layout {
                align: 16,
                ..pair(17, Some(23), 20)
            },
        },
    );
    resolve(&mut function, 16);
    let root = MaterializedContext::from_storage(&function.roots()[0], 5, 17).unwrap();
    let contract = RuntimeLayoutContract {
        metadata_address_space: 23,
        size: RuntimeSlot {
            offset: 7,
            bytes: 2,
        },
        align: RuntimeSlot {
            offset: 13,
            bytes: 1,
        },
    };
    assert!(
        root.field(
            1,
            Some(RuntimeLayoutContract {
                metadata_address_space: 0,
                ..contract
            })
        )
        .is_err()
    );
    let tail = root.field(1, Some(contract)).unwrap();
    for (align, valid) in [(32, true), (3, false), (0, false)] {
        let memory = HashMap::from([
            ((5, 960, 3), 2000),
            ((5, 980, 2), 4000),
            ((23, 4007, 2), 32),
            ((23, 4013, 1), align),
        ]);
        let mut reads = vec![];
        let mut read = read_memory(&memory, &mut reads);
        let mut inputs = MemoryInputs {
            frame_base: 1024,
            value_bits: 64,
            read: &mut read,
        };
        if valid {
            assert_eq!(
                root.complete_layout(Some(contract), &mut inputs).unwrap(),
                Some((34, 1, vec![0, 2]))
            );
            assert_eq!(tail.object_address(&mut inputs).unwrap(), Some(2002));
            assert_eq!(
                tail.complete_layout(Some(contract), &mut inputs).unwrap(),
                Some((32, 32, vec![]))
            );
        } else {
            assert!(root.complete_layout(Some(contract), &mut inputs).is_err());
            assert!(tail.object_address(&mut inputs).is_err());
        }
        for address_bytes in 3..=8 {
            for byte_order in [
                super::super::types::ByteOrder::Little,
                super::super::types::ByteOrder::Big,
            ] {
                let encoding = ExpressionEncoding {
                    address_bytes,
                    byte_order,
                    has_frame_base: true,
                };
                let bytes = root
                    .source_expression(Some(contract), encoding, 5)
                    .unwrap()
                    .unwrap();
                let mut reads = Vec::new();
                let mut read = read_memory(&memory, &mut reads);
                assert_eq!(
                    super::super::recipe::tests::run_property(
                        &bytes, encoding, 1024, None, &mut read, 5
                    )
                    .unwrap(),
                    valid.then_some(2000)
                );
                drop(read);
                // 源码位置不读取对象内容，虚表布局使用自身地址空间与槽宽。
                assert!(reads.iter().all(|input| memory.contains_key(input)));
            }
        }
    }
}

#[test]
fn deleted_objects_remain_unavailable_without_any_read() {
    let graph = slice_graph();
    let mut function = function(
        graph,
        TypeId(2),
        StorageView::Direct {
            object: 7,
            offset: 0,
            storage: fixed(16, 16),
        },
    );
    function.resolve_locations(&[]).unwrap();
    let context = MaterializedContext::from_storage(&function.roots()[0], 5, 5)
        .unwrap()
        .dereference()
        .unwrap();
    let mut read =
        |_, _, _| -> Result<u64, String> { panic!("deleted object performed a memory read") };
    let mut inputs = MemoryInputs {
        frame_base: 1024,
        value_bits: 64,
        read: &mut read,
    };
    assert_eq!(context.object_address(&mut inputs).unwrap(), None);
    assert_eq!(context.complete_layout(None, &mut inputs).unwrap(), None);
}

#[test]
fn read_width_errors_target_overflow_and_unresolved_frames_are_explicit() {
    let graph = slice_graph();
    let mut function = function(
        graph,
        TypeId(2),
        StorageView::Direct {
            object: 7,
            offset: 0,
            storage: fixed(16, 16),
        },
    );
    let unresolved = MaterializedContext::from_storage(&function.roots()[0], 5, 5)
        .unwrap()
        .dereference()
        .unwrap();
    let mut read = |_, _, _| Ok(2000);
    let mut inputs = MemoryInputs {
        frame_base: 1024,
        value_bits: 64,
        read: &mut read,
    };
    assert!(unresolved.object_address(&mut inputs).is_err());
    resolve(&mut function, 16);
    assert!(MaterializedContext::from_storage(&function.roots()[0], 5, 17).is_err());
    let context = MaterializedContext::from_storage(&function.roots()[0], 5, 5)
        .unwrap()
        .dereference()
        .unwrap();
    for (value, bits) in [(1u64 << 24, 64), (70000, 16), (2000, 0), (2000, 65)] {
        let mut read = |_, _, _| Ok(value);
        let mut inputs = MemoryInputs {
            frame_base: 1024,
            value_bits: bits,
            read: &mut read,
        };
        assert!(context.object_address(&mut inputs).is_err());
    }
}

#[test]
fn array_fat_pointer_elements_use_each_slots_own_length() {
    let mut graph = slice_graph();
    graph.nodes.push(TypeNode {
        name: "pointer-array".into(),
        layout: fixed(22, 1),
        shape: Shape::Array {
            element: TypeId(2),
            count: 2,
            stride: 11,
        },
    });
    let mut function = function(
        graph,
        TypeId(3),
        StorageView::Direct {
            object: 7,
            offset: 5,
            storage: fixed(40, 16),
        },
    );
    resolve(&mut function, 16);
    let array = MaterializedContext::from_storage(&function.roots()[0], 5, 5).unwrap();
    let first = array
        .element(ElementIndex::constant(0))
        .unwrap()
        .dereference()
        .unwrap();
    let second = array
        .element(ElementIndex::constant(1))
        .unwrap()
        .dereference()
        .unwrap();
    assert!(array.element(ElementIndex::constant(2)).is_err());
    let memory = HashMap::from([
        ((5, 965, 3), 2000),
        ((5, 974, 2), 3),
        ((5, 976, 3), 4000),
        ((5, 985, 2), 5),
    ]);
    let mut reads = vec![];
    {
        let mut read = read_memory(&memory, &mut reads);
        let mut inputs = MemoryInputs {
            frame_base: 1024,
            value_bits: 64,
            read: &mut read,
        };
        assert_eq!(first.object_address(&mut inputs).unwrap(), Some(2000));
        assert_eq!(second.object_address(&mut inputs).unwrap(), Some(4000));
        assert_eq!(
            first.complete_layout(None, &mut inputs).unwrap(),
            Some((12, 4, vec![]))
        );
        assert_eq!(
            second.complete_layout(None, &mut inputs).unwrap(),
            Some((20, 4, vec![]))
        );
    }
    assert!(reads.contains(&(5, 974, 2)) && reads.contains(&(5, 985, 2)));
}

#[test]
fn slice_runtime_index_uses_its_actual_unequal_width_and_independent_storage_space() {
    let mut graph = slice_graph();
    graph.nodes.push(TypeNode {
        name: "u24-index".into(),
        layout: Layout {
            representation: Representation::Scalar(Carrier {
                primitive: Primitive::Integer { signed: false },
                bytes: 3,
            }),
            ..fixed(3, 1)
        },
        shape: Shape::Scalar(ScalarKind::Unsigned),
    });
    graph.roots = vec![TypeId(1), TypeId(3)];
    let mut function = FunctionDebug::new(
        "probe".into(),
        graph,
        vec![
            StorageView::Indirect {
                object: 7,
                storage: Layout {
                    align: 16,
                    ..pair(17, None, 20)
                },
            },
            StorageView::Direct {
                object: 8,
                offset: 0,
                storage: fixed(16, 16),
            },
        ],
        crate::dwarf::collection::FunctionSignature::default(),
    )
    .unwrap();
    function
        .resolve_locations(&[
            FrameObject {
                id: 7,
                offset: -65,
                align: 16,
            },
            FrameObject {
                id: 8,
                offset: -113,
                align: 16,
            },
        ])
        .unwrap();
    let array = MaterializedContext::from_storage(&function.roots()[0], 5, 17).unwrap();
    let index = MaterializedContext::from_storage(&function.roots()[1], 7, 7).unwrap();
    let element = array.element(index.unsigned_index().unwrap()).unwrap();
    assert_eq!(element.address_space(), 17);
    assert_eq!(element.metadata_meaning(), None);
    drop(function);
    drop(array);
    drop(index);
    for (index, expected) in [(0, Some(2000)), (2, Some(2008)), (3, None)] {
        let memory = HashMap::from([((5, 960, 3), 2000), ((5, 980, 2), 3), ((7, 912, 3), index)]);
        let mut reads = vec![];
        {
            let mut read = read_memory(&memory, &mut reads);
            let mut inputs = MemoryInputs {
                frame_base: 1024,
                value_bits: 64,
                read: &mut read,
            };
            if let Some(expected) = expected {
                assert_eq!(element.object_address(&mut inputs).unwrap(), Some(expected));
            } else {
                assert!(element.object_address(&mut inputs).is_err());
            }
        }
        assert!(reads.contains(&(7, 912, 3)));
    }
}

#[test]
fn zero_stride_keeps_exact_count_and_array_empty_bounds() {
    let mut graph = slice_graph();
    graph.nodes[0].layout = fixed(0, 1);
    graph.nodes.push(TypeNode {
        name: "zero-array".into(),
        layout: fixed(0, 1),
        shape: Shape::Array {
            element: TypeId(0),
            count: 9,
            stride: 0,
        },
    });
    graph.nodes[1].shape = Shape::Slice {
        element: TypeId(0),
        stride: 0,
    };
    let mut function = function(
        graph,
        TypeId(3),
        StorageView::Direct {
            object: 7,
            offset: 0,
            storage: fixed(1, 1),
        },
    );
    function
        .resolve_locations(&[FrameObject {
            id: 7,
            offset: 0,
            align: 1,
        }])
        .unwrap();
    let array = MaterializedContext::from_storage(&function.roots()[0], 5, 5).unwrap();
    assert!(array.element(ElementIndex::constant(9)).is_err());
    let mut read = |_, _, _| -> Result<u64, String> { panic!("static zero array read memory") };
    let mut inputs = MemoryInputs {
        frame_base: 256,
        value_bits: 16,
        read: &mut read,
    };
    for index in [0, 4, 8] {
        let element = array.element(ElementIndex::constant(index)).unwrap();
        assert_eq!(element.object_address(&mut inputs).unwrap(), Some(256));
        assert_eq!(
            element.complete_layout(None, &mut inputs).unwrap(),
            Some((0, 1, vec![]))
        );
    }
    assert!(array.unsigned_index().is_err());
}

fn range_function(address_bytes: u8, stride: u64) -> FunctionDebug {
    let align = if stride == 0 { 1 } else { 4 };
    let mut graph = slice_graph();
    graph.nodes[0].layout = fixed(stride, align);
    graph.nodes[1].layout.align = align;
    graph.nodes[1].shape = Shape::Slice {
        element: TypeId(0),
        stride,
    };
    for count in [2, 5, 0] {
        graph.nodes.push(TypeNode {
            name: format!("array-{count}"),
            layout: fixed(stride * count, align),
            shape: Shape::Array {
                element: TypeId(0),
                count,
                stride,
            },
        });
    }
    graph.roots = vec![TypeId(4), TypeId(1), TypeId(3), TypeId(5)];
    let pointer_bytes = u64::from(address_bytes);
    let descriptor = Layout {
        bytes: pointer_bytes + 3,
        align: 1,
        sized: true,
        representation: Representation::Pair {
            first: pointer(pointer_bytes, 17),
            second: Carrier {
                primitive: Primitive::Integer { signed: false },
                bytes: 1,
            },
            second_offset: pointer_bytes + 2,
        },
    };
    FunctionDebug::new(
        "ranges".into(),
        graph,
        vec![
            StorageView::Direct {
                object: 7,
                offset: 0,
                storage: fixed((stride * 5).max(1), align),
            },
            StorageView::Indirect {
                object: 8,
                storage: descriptor,
            },
            StorageView::Unavailable,
            StorageView::Unavailable,
        ],
        crate::dwarf::collection::FunctionSignature::default(),
    )
    .unwrap()
}

fn resolve_range(function: &mut FunctionDebug, stride: u64) {
    function
        .resolve_locations(&[
            FrameObject {
                id: 7,
                offset: 32,
                align: if stride == 0 { 1 } else { 4 },
            },
            FrameObject {
                id: 8,
                offset: 64,
                align: 1,
            },
        ])
        .unwrap();
}

#[test]
fn static_subslices_check_both_endpoints_exact_array_count_and_zero_stride() {
    for stride in [0, 4] {
        let mut function = range_function(4, stride);
        resolve_range(&mut function, stride);
        let array = MaterializedContext::from_storage(&function.roots()[0], 5, 5).unwrap();
        let mut read =
            |_, _, _| -> Result<u64, String> { panic!("static range read a runtime descriptor") };
        let mut inputs = MemoryInputs {
            frame_base: 128,
            value_bits: 32,
            read: &mut read,
        };
        for (from, to, from_end, expected_length) in [
            (1, 3, false, 2),
            (2, 1, true, 2),
            (0, 5, false, 5),
            (5, 5, false, 0),
        ] {
            let view = array
                .subslice(from, to, from_end, function.roots()[1].ty().clone())
                .unwrap();
            assert_eq!(
                view.object_address(&mut inputs).unwrap(),
                Some(160 + from * stride)
            );
            assert_eq!(
                view.complete_layout(None, &mut inputs).unwrap(),
                Some((
                    expected_length * stride,
                    if stride == 0 { 1 } else { 4 },
                    vec![]
                ))
            );
        }
        for (from, to, from_end) in [
            (4, 3, false),
            (0, 6, false),
            (0, 6, true),
            (5, 1, true),
            (u64::MAX, 0, true),
        ] {
            assert!(
                array
                    .subslice(from, to, from_end, function.roots()[1].ty().clone())
                    .is_err()
            );
        }
        assert!(
            array
                .subslice(1, 4, false, function.roots()[2].ty().clone())
                .is_err()
        );
        assert!(
            array
                .subslice(1, 3, false, function.roots()[2].ty().clone())
                .is_ok()
        );
        assert!(
            array
                .subslice(5, 5, false, function.roots()[3].ty().clone())
                .is_ok()
        );
        assert!(
            array
                .subslice(4, 5, false, function.roots()[3].ty().clone())
                .is_err()
        );
    }
}

#[test]
fn dynamic_subslices_check_the_actual_count_and_fixed_result_in_both_target_orders() {
    for address_bytes in [1, 2, 3, 4, 8] {
        let mut function = range_function(address_bytes, 4);
        resolve_range(&mut function, 4);
        let source = MaterializedContext::from_storage(&function.roots()[1], 5, 17).unwrap();
        let view = source
            .subslice(2, 1, true, function.roots()[1].ty().clone())
            .unwrap();
        let fixed = source
            .subslice(2, 1, true, function.roots()[2].ty().clone())
            .unwrap();
        for byte_order in [
            super::super::types::ByteOrder::Little,
            super::super::types::ByteOrder::Big,
        ] {
            let encoding = ExpressionEncoding {
                address_bytes,
                byte_order,
                has_frame_base: true,
            };
            let variable = view.location_expression(encoding, 5).unwrap().unwrap();
            let array = fixed.location_expression(encoding, 5).unwrap().unwrap();
            for count in 0..=5 {
                let mut read = |space, address, bytes| match (space, address, bytes) {
                    (5, 192, bytes) if bytes == address_bytes => Ok(32),
                    (5, address, 1) if address == 194 + u64::from(address_bytes) => Ok(count),
                    _ => Err(
                        "subslice read the wrong metadata or an element outside the descriptor"
                            .into(),
                    ),
                };
                let expected = (count >= 3).then_some(40);
                let model = view.object_address(&mut MemoryInputs {
                    frame_base: 128,
                    value_bits: u32::from(address_bytes) * 8,
                    read: &mut read,
                });
                if count >= 3 {
                    assert_eq!(model.unwrap(), expected);
                } else {
                    assert!(model.is_err());
                }
                assert_eq!(
                    super::super::recipe::tests::run(&variable, encoding, 128, &mut read, 5)
                        .unwrap(),
                    expected
                );
                assert_eq!(
                    super::super::recipe::tests::run(&array, encoding, 128, &mut read, 5).unwrap(),
                    (count == 5).then_some(40)
                );
                if count >= 3 {
                    assert_eq!(
                        view.complete_layout(
                            None,
                            &mut MemoryInputs {
                                frame_base: 128,
                                value_bits: u32::from(address_bytes) * 8,
                                read: &mut read
                            }
                        )
                        .unwrap(),
                        Some(((count - 3) * 4, 4, vec![]))
                    );
                }
            }
        }
    }
}

#[test]
fn endpoint_indices_preserve_mir_minimum_lengths_and_reject_zero_or_wrapped_offsets() {
    let mut function = range_function(4, 4);
    resolve_range(&mut function, 4);
    let array = MaterializedContext::from_storage(&function.roots()[0], 5, 5).unwrap();
    assert!(array.constant_index(0, true, 0).is_err());
    assert!(array.constant_index(6, true, 0).is_err());
    assert!(array.constant_index(0, false, 6).is_err());
    let slice = MaterializedContext::from_storage(&function.roots()[1], 5, 17).unwrap();
    let last = slice.constant_index(1, true, 3).unwrap();
    let first = slice.constant_index(0, false, 3).unwrap();
    let encoding = ExpressionEncoding {
        address_bytes: 4,
        byte_order: super::super::types::ByteOrder::Big,
        has_frame_base: true,
    };
    for (view, from_end) in [(&last, true), (&first, false)] {
        let bytes = view.location_expression(encoding, 5).unwrap().unwrap();
        for count in 0..=5 {
            let mut read = |space, address, bytes| match (space, address, bytes) {
                (5, 192, 4) => Ok(32),
                (5, 198, 1) => Ok(count),
                _ => Err("constant index read an unrelated descriptor".into()),
            };
            let expected = if count < 3 {
                None
            } else {
                Some(32 + if from_end { (count - 1) * 4 } else { 0 })
            };
            assert_eq!(
                super::super::recipe::tests::run(&bytes, encoding, 128, &mut read, 5).unwrap(),
                expected
            );
        }
    }
}

#[test]
fn deleted_subslice_roots_suppress_metadata_and_owner_changes_are_rejected() {
    let mut function = range_function(4, 4);
    function.resolve_locations(&[]).unwrap();
    let source = MaterializedContext::from_storage(&function.roots()[1], 5, 17).unwrap();
    let view = source
        .subslice(2, 1, true, function.roots()[1].ty().clone())
        .unwrap();
    let mut read = |_, _, _| -> Result<u64, String> { panic!("deleted source read metadata") };
    let mut inputs = MemoryInputs {
        frame_base: 128,
        value_bits: 32,
        read: &mut read,
    };
    assert_eq!(view.object_address(&mut inputs).unwrap(), None);
    assert_eq!(view.complete_layout(None, &mut inputs).unwrap(), None);
    assert!(
        view.location_expression(
            ExpressionEncoding {
                address_bytes: 4,
                byte_order: super::super::types::ByteOrder::Little,
                has_frame_base: true
            },
            5
        )
        .unwrap()
        .is_none()
    );
    let foreign = range_function(4, 4);
    assert!(
        source
            .subslice(2, 1, true, foreign.roots()[1].ty().clone())
            .is_err()
    );
}

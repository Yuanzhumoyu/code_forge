use super::super::collection::{Field, Layout, Representation, ScalarKind, TypeNode};
use super::*;

fn node(name: &str, bytes: u64, align: u64, sized: bool, shape: Shape) -> TypeNode {
    TypeNode {
        name: name.into(),
        layout: Layout {
            bytes,
            align,
            sized,
            representation: Representation::Memory,
        },
        shape,
    }
}

fn collection(dynamic: bool, packed: Option<u64>) -> TypeCollection {
    let element = node("word", 4, 4, true, Shape::Scalar(ScalarKind::Unsigned));
    let tail = if dynamic {
        Shape::Dynamic
    } else {
        Shape::Slice {
            element: TypeId(0),
            stride: 4,
        }
    };
    TypeCollection {
        roots: vec![TypeId(2)],
        nodes: vec![
            element,
            node("tail", 0, if dynamic { 1 } else { 4 }, false, tail),
            node(
                "wrapper",
                2,
                2,
                false,
                Shape::Aggregate {
                    fields: vec![Field {
                        name: "tail".into(),
                        ty: TypeId(1),
                        offset: 2,
                    }],
                    union: false,
                    packed_align: packed,
                    tail_field: Some(0),
                },
            ),
        ],
    }
}

#[test]
fn slice_layout_uses_each_instances_length_and_preserves_zero_sized_elements() {
    let collection = collection(false, None);
    let plan = object_layout_plan(&collection, TypeId(2), None).unwrap();
    let mut read = |_, _, _| -> Result<u64, String> {
        panic!("slice count must not read memory");
    };
    for (count, size) in [(0, 4), (1, 8), (3, 16), (7, 32)] {
        assert_eq!(
            plan.evaluate(Some(count), 64, &mut read).unwrap(),
            (size, 4, vec![4])
        );
    }
    assert!(plan.evaluate(None, 64, &mut read).is_err());
    let zero = TypeCollection {
        roots: vec![TypeId(1)],
        nodes: vec![
            node(
                "unit",
                0,
                1,
                true,
                Shape::Aggregate {
                    fields: vec![],
                    union: false,
                    packed_align: None,
                    tail_field: None,
                },
            ),
            node(
                "slice unit",
                0,
                1,
                false,
                Shape::Slice {
                    element: TypeId(0),
                    stride: 0,
                },
            ),
        ],
    };
    let plan = object_layout_plan(&zero, TypeId(1), None).unwrap();
    assert_eq!(
        plan.evaluate(Some(u64::MAX), 64, &mut read).unwrap(),
        (0, 1, vec![])
    );
}

#[test]
fn runtime_slots_use_actual_offsets_widths_and_address_space_for_complete_object_layout() {
    let collection = collection(true, None);
    let contract = RuntimeLayoutContract {
        metadata_address_space: 17,
        size: RuntimeSlot {
            offset: 13,
            bytes: 3,
        },
        align: RuntimeSlot {
            offset: 29,
            bytes: 2,
        },
    };
    let plan = object_layout_plan(&collection, TypeId(2), Some(contract)).unwrap();
    assert_eq!(plan.runtime_metadata_address_space, Some(17));
    assert!(matches!(plan.layout().align, LayoutExpr::Max(..)));
    for (tail_size, tail_align, complete, offset) in [(5, 1, 8, 2), (32, 32, 64, 32), (3, 8, 16, 8)]
    {
        let mut reads = Vec::new();
        let mut read = |space, address, bytes| {
            reads.push((space, address, bytes));
            match (space, address, bytes) {
                (17, 0x100d, 3) => Ok(tail_size),
                (17, 0x101d, 2) => Ok(tail_align),
                _ => Err("unexpected runtime slot read".into()),
            }
        };
        assert_eq!(
            plan.evaluate(Some(0x1000), 24, &mut read).unwrap(),
            (complete, tail_align.max(2), vec![offset])
        );
        assert!(reads.contains(&(17, 0x100d, 3)) && reads.contains(&(17, 0x101d, 2)));
    }
}

#[test]
fn packed_and_nested_dynamic_tails_keep_each_complete_padding_rule() {
    let mut collection = collection(true, Some(2));
    let contract = RuntimeLayoutContract {
        metadata_address_space: 0,
        size: RuntimeSlot {
            offset: 8,
            bytes: 8,
        },
        align: RuntimeSlot {
            offset: 24,
            bytes: 8,
        },
    };
    let plan = object_layout_plan(&collection, TypeId(2), Some(contract)).unwrap();
    let mut read = |_, address, bytes| match (address, bytes) {
        (0x1008, 8) => Ok(32),
        (0x1018, 8) => Ok(32),
        _ => Err("wrong slot".into()),
    };
    assert_eq!(
        plan.evaluate(Some(0x1000), 64, &mut read).unwrap(),
        (34, 2, vec![2])
    );
    collection.nodes.push(node(
        "outer",
        8,
        8,
        false,
        Shape::Aggregate {
            fields: vec![Field {
                name: "inner".into(),
                ty: TypeId(2),
                offset: 8,
            }],
            union: false,
            packed_align: None,
            tail_field: Some(0),
        },
    ));
    let plan = object_layout_plan(&collection, TypeId(3), Some(contract)).unwrap();
    assert_eq!(
        plan.evaluate(Some(0x1000), 64, &mut read).unwrap(),
        (48, 8, vec![8])
    );
    let mut invalid_alignment = |_, address, _| if address == 0x1008 { Ok(32) } else { Ok(3) };
    assert!(
        plan.evaluate(Some(0x1000), 64, &mut invalid_alignment)
            .is_err()
    );
}

#[test]
fn unsized_prefix_and_missing_runtime_contract_cannot_be_published_as_full_size() {
    let collection = collection(true, None);
    assert!(object_layout_plan(&collection, TypeId(2), None).is_err());
    let invalid = RuntimeLayoutContract {
        metadata_address_space: 0,
        size: RuntimeSlot {
            offset: 4,
            bytes: 3,
        },
        align: RuntimeSlot {
            offset: 6,
            bytes: 3,
        },
    };
    assert!(object_layout_plan(&collection, TypeId(2), Some(invalid)).is_err());
    let contract = RuntimeLayoutContract {
        align: RuntimeSlot {
            offset: 10,
            bytes: 3,
        },
        ..invalid
    };
    let plan = object_layout_plan(&collection, TypeId(2), Some(contract)).unwrap();
    let mut missing = |_, _, _| Err("metadata memory unavailable".into());
    assert!(plan.evaluate(Some(0x100), 24, &mut missing).is_err());
    let mut invalid_align = |_, address, _| if address == 0x104 { Ok(8) } else { Ok(3) };
    assert!(plan.evaluate(Some(0x100), 24, &mut invalid_align).is_err());
    let mut valid = |_, address, _| if address == 0x104 { Ok(8) } else { Ok(4) };
    assert!(plan.evaluate(None, 24, &mut valid).is_err());
}

#[test]
fn integer_capacity_is_checked_for_every_expressible_address_width() {
    let collection = collection(false, None);
    let plan = object_layout_plan(&collection, TypeId(2), None).unwrap();
    let mut read = |_, _, _| Err("slice has no memory reads".into());
    for bytes in 1..=8 {
        let bits = bytes * u8::BITS;
        assert_eq!(
            plan.evaluate(Some(3), bits, &mut read).unwrap(),
            (16, 4, vec![4])
        );
        let max = u64::MAX >> (u64::BITS - bits);
        assert!(plan.evaluate(Some(max), bits, &mut read).is_err());
    }
}

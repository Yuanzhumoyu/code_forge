use super::*;

fn encoding(order: ByteOrder, width: u8) -> ExpressionEncoding {
    ExpressionEncoding {
        address_bytes: width,
        byte_order: order,
        has_frame_base: true,
    }
}

#[test]
fn references_offsets_and_relocations_belong_to_one_complete_unit() {
    for width in 1..=8 {
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let mut unit = UnitWriter::new(encoding(order, width)).unwrap();
            let root = unit.reserve();
            let first = unit.reserve();
            let second = unit.reserve();
            unit.define(
                &first,
                0x0f,
                vec![
                    (0x49, Attribute::Reference(second.clone())),
                    (0x0b, Attribute::Unsigned(u64::from(width))),
                ],
                Vec::new(),
            )
            .unwrap();
            unit.define(
                &second,
                0x24,
                vec![
                    (0x03, Attribute::Text("same name".into())),
                    (0x3e, Attribute::Unsigned(7)),
                ],
                Vec::new(),
            )
            .unwrap();
            unit.define(
                &root,
                0x11,
                vec![
                    (
                        0x11,
                        Attribute::Address {
                            symbol: "probe".into(),
                            addend: 23,
                        },
                    ),
                    (
                        0x10,
                        Attribute::SectionOffset {
                            section: ".debug_line".into(),
                            addend: 9,
                        },
                    ),
                ],
                vec![first.clone(), second.clone()],
            )
            .unwrap();
            let encoded = unit.finish(&root).unwrap();
            assert_eq!(encoded.info[7], width);
            let read = |bytes: &[u8]| match order {
                ByteOrder::Little => bytes
                    .iter()
                    .rev()
                    .fold(0u64, |n, b| (n << 8) | u64::from(*b)),
                ByteOrder::Big => bytes.iter().fold(0u64, |n, b| (n << 8) | u64::from(*b)),
            };
            assert_eq!(read(&encoded.info[..4]), (encoded.info.len() - 4) as u64);
            let pointer = encoded.offset(&first).unwrap() as usize;
            assert_eq!(
                read(&encoded.info[pointer + 1..pointer + 5]),
                u64::from(encoded.offset(&second).unwrap())
            );
            assert_eq!(encoded.info.last(), Some(&0));
            assert_eq!(encoded.abbrev.last(), Some(&0));
            assert_eq!(encoded.relocations.len(), 3);
            for relocation in &encoded.relocations {
                assert!(
                    encoded.info
                        [relocation.offset..relocation.offset + usize::from(relocation.width)]
                        .iter()
                        .all(|byte| *byte == 0)
                );
            }
            assert_eq!(encoded.relocations[1].width, width);
            assert_eq!(encoded.relocations[1].addend, 23);
            assert_eq!(encoded.relocations[2].width, 4);
            assert_eq!(encoded.relocations[2].addend, 9);
        }
    }
}

#[test]
fn foreign_references_unfinished_definitions_and_invalid_trees_are_rejected() {
    let mut first = UnitWriter::new(encoding(ByteOrder::Little, 8)).unwrap();
    let mut second = UnitWriter::new(encoding(ByteOrder::Little, 8)).unwrap();
    let root = first.reserve();
    let foreign = second.reserve();
    assert!(
        first
            .define(
                &root,
                0x11,
                vec![(0x49, Attribute::Reference(foreign))],
                Vec::new()
            )
            .is_err()
    );
    assert!(
        first
            .define(
                &root,
                0x11,
                vec![(3, Attribute::Text("bad\0name".into()))],
                Vec::new()
            )
            .is_err()
    );
    first.define(&root, 0x11, Vec::new(), Vec::new()).unwrap();
    first.reserve();
    assert!(first.finish(&root).is_err());
    for duplicate in [true, false] {
        let mut unit = UnitWriter::new(encoding(ByteOrder::Big, 3)).unwrap();
        let root = unit.reserve();
        let child = unit.reserve();
        unit.define(
            &child,
            0x13,
            Vec::new(),
            if duplicate {
                Vec::new()
            } else {
                vec![root.clone()]
            },
        )
        .unwrap();
        unit.define(
            &root,
            0x11,
            Vec::new(),
            if duplicate {
                vec![child.clone(), child]
            } else {
                vec![child]
            },
        )
        .unwrap();
        assert!(unit.finish(&root).is_err());
    }
    assert!(dwarf32_offset(0xfffffff0).is_err());
    assert_eq!(dwarf32_offset(0xffffffef).unwrap(), 0xffffffef);
}

#[test]
fn deep_trees_and_many_abbreviations_keep_full_uleb_codes() {
    let mut unit = UnitWriter::new(encoding(ByteOrder::Big, 3)).unwrap();
    let root = unit.reserve();
    let mut children = Vec::new();
    for index in 0..160 {
        let id = unit.reserve();
        unit.define(&id, 0x100 + index, Vec::new(), Vec::new())
            .unwrap();
        children.push(id);
    }
    let mut leaf = unit.reserve();
    unit.define(&leaf, 0x13, Vec::new(), Vec::new()).unwrap();
    for _ in 0..2048 {
        let parent = unit.reserve();
        unit.define(&parent, 0x13, Vec::new(), vec![leaf]).unwrap();
        leaf = parent;
    }
    children.push(leaf);
    unit.define(&root, 0x11, Vec::new(), children).unwrap();
    let encoded = unit.finish(&root).unwrap();
    assert!(encoded.abbrev.windows(2).any(|bytes| bytes == [0x80, 1]));
    assert_eq!(
        encoded
            .info
            .iter()
            .rev()
            .take_while(|byte| **byte == 0)
            .count(),
        2049
    );
}

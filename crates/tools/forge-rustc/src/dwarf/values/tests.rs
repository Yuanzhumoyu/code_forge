use super::super::types::ByteOrder;
use super::*;

fn encoding(width: u8, order: ByteOrder) -> ExpressionEncoding {
    ExpressionEncoding {
        address_bytes: width,
        byte_order: order,
        has_frame_base: false,
    }
}
fn spaces() -> DwarfAddressSpaces {
    DwarfAddressSpaces {
        default: 0,
        classes: HashMap::new(),
    }
}
fn piece(offset_bits: u64, size_bits: u64, bytes: Option<Vec<u8>>) -> Piece {
    Piece {
        offset_bits,
        size_bits,
        source_bit_offset: 0,
        expression: bytes.map(Expression::bytes),
    }
}

#[test]
fn composite_sorts_source_ranges_and_preserves_unavailable_gaps() {
    let value = composite(
        80,
        vec![
            piece(56, 16, Some(vec![0x9e, 2, 7, 11])),
            piece(16, 24, Some(vec![0x9e, 3, 19, 23, 31])),
        ],
    )
    .unwrap();
    assert_eq!(
        value.bytes,
        [
            0x93, 2, 0x9e, 3, 19, 23, 31, 0x93, 3, 0x93, 2, 0x9e, 2, 7, 11, 0x93, 2, 0x93, 1
        ]
    );
    assert!(value.relocations.is_empty());
}

#[test]
fn bit_pieces_keep_the_supplied_value_bit_offset() {
    let mut supplied = piece(3, 5, Some(vec![0x9e, 1, 0xab]));
    supplied.source_bit_offset = 2;
    assert_eq!(
        composite(16, vec![supplied]).unwrap().bytes,
        [0x9d, 3, 0, 0x9e, 1, 0xab, 0x9d, 5, 2, 0x93, 1]
    );
}

#[test]
fn composite_rejects_overlapping_out_of_bounds_and_overflowing_ranges() {
    assert!(composite(32, vec![piece(0, 24, None), piece(16, 8, None)]).is_err());
    assert!(composite(32, vec![piece(24, 16, None)]).is_err());
    assert!(composite(u64::MAX, vec![piece(u64::MAX, 1, None)]).is_err());
    assert_eq!(composite(0, Vec::new()).unwrap().bytes, Vec::<u8>::new());
}

#[test]
fn constant_addresses_keep_target_bytes_and_relocations_for_every_address_width() {
    for width in 1..=8 {
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let value = ConstantValue::Immediate {
                bytes: vec![0; usize::from(width)],
                addresses: vec![ConstantAddress {
                    offset: 0,
                    bytes: width,
                    address_space: 0,
                    symbol: "object".into(),
                    addend: -1,
                }],
            };
            let expression = value.encode(encoding(width, order), &spaces()).unwrap();
            assert_eq!(expression.bytes[0], 3);
            assert!(
                expression.bytes[1..1 + usize::from(width)]
                    .iter()
                    .all(|byte| *byte == 0)
            );
            assert_eq!(expression.bytes.last(), Some(&0x9f));
            assert_eq!(
                expression.relocations,
                [DebugRelocation::address(1, width, "object", -1)]
            );
        }
    }
}

#[test]
fn constant_relocations_are_rebased_once_when_composing_and_writing_the_die() {
    let address = ConstantValue::Immediate {
        bytes: vec![0; 3],
        addresses: vec![ConstantAddress {
            offset: 0,
            bytes: 3,
            address_space: 0,
            symbol: "payload".into(),
            addend: 7,
        }],
    }
    .encode(encoding(3, ByteOrder::Big), &spaces())
    .unwrap();
    let expression = composite(
        40,
        vec![Piece {
            offset_bits: 8,
            size_bits: 24,
            source_bit_offset: 0,
            expression: Some(address),
        }],
    )
    .unwrap();
    assert_eq!(
        expression.relocations,
        [DebugRelocation::address(3, 3, "payload", 7)]
    );
    let mut unit = super::super::die::UnitWriter::new(encoding(3, ByteOrder::Big)).unwrap();
    let root = unit.reserve();
    let variable = unit.reserve();
    unit.define(
        &variable,
        0x34,
        vec![(2, super::super::die::Attribute::Expression(expression))],
        Vec::new(),
    )
    .unwrap();
    unit.define(&root, 0x11, Vec::new(), vec![variable.clone()])
        .unwrap();
    let encoded = unit.finish(&root).unwrap();
    let relocation = encoded
        .relocations
        .iter()
        .find(|relocation| {
            relocation.target == code_forge::forge_object::DebugTarget::Symbol("payload".into())
        })
        .unwrap();
    let start = encoded.offset(&variable).unwrap() as usize;
    assert_eq!(relocation.offset, start + 1 + 1 + 3);
    assert_eq!(relocation.addend, 7);
    assert_eq!(
        &encoded.info[relocation.offset..relocation.offset + 3],
        &[0, 0, 0]
    );
}

#[test]
fn constant_validation_rejects_wrong_extents_overlap_nonzero_slots_and_unresolved_data() {
    let mut value = ConstantValue::Immediate {
        bytes: vec![0; 4],
        addresses: vec![ConstantAddress {
            offset: 0,
            bytes: 3,
            address_space: 0,
            symbol: "$forge_data_root_0".into(),
            addend: 0,
        }],
    };
    assert!(value.validate(3).is_err());
    assert!(
        value
            .encode(encoding(4, ByteOrder::Little), &spaces())
            .is_err()
    );
    value.resolve_symbols(&HashMap::from([(
        "$forge_data_root_0".into(),
        "resolved".into(),
    )]));
    assert!(
        value
            .encode(encoding(4, ByteOrder::Little), &spaces())
            .is_ok()
    );
    let ConstantValue::Immediate { bytes, .. } = &mut value else {
        unreachable!();
    };
    bytes[1] = 1;
    assert!(value.validate(4).is_err());
    let ConstantValue::Immediate { bytes, addresses } = &mut value else {
        unreachable!();
    };
    bytes[1] = 0;
    addresses.push(ConstantAddress {
        offset: 2,
        bytes: 2,
        address_space: 0,
        symbol: "other".into(),
        addend: 0,
    });
    assert!(value.validate(4).is_err());
}

#[test]
fn allocation_constants_reuse_symbols_offsets_and_require_the_actual_address_space() {
    let value = ConstantValue::Allocation {
        symbol: "allocation".into(),
        offset: 19,
        bytes: 96,
        address_space: 0,
    };
    value.validate(96).unwrap();
    let expression = value
        .encode(encoding(4, ByteOrder::Big), &spaces())
        .unwrap();
    assert_eq!(expression.bytes, [3, 0, 0, 0, 0]);
    assert_eq!(
        expression.relocations,
        [DebugRelocation::address(1, 4, "allocation", 19)]
    );
    let value = ConstantValue::Immediate {
        bytes: vec![0; 3],
        addresses: vec![ConstantAddress {
            offset: 0,
            bytes: 3,
            address_space: 17,
            symbol: "different_space".into(),
            addend: 0,
        }],
    };
    assert!(
        value
            .encode(encoding(4, ByteOrder::Little), &spaces())
            .is_err()
    );
    let mapped = DwarfAddressSpaces {
        default: 0,
        classes: HashMap::from([(17, 43)]),
    };
    assert!(
        value
            .encode(encoding(4, ByteOrder::Little), &mapped)
            .is_ok()
    );
}

#[test]
fn pointer_pair_constants_expose_flat_components_with_symbolic_address_operations() {
    let value = ConstantValue::Immediate {
        bytes: vec![0, 0, 0, 0, 0, 0, 7, 0],
        addresses: vec![ConstantAddress {
            offset: 0,
            bytes: 3,
            address_space: 0,
            symbol: "slice_data".into(),
            addend: 19,
        }],
    };
    let pieces = value
        .pieces(encoding(4, ByteOrder::Big), &spaces())
        .unwrap();
    assert_eq!(pieces.len(), 2);
    assert_eq!((pieces[0].offset_bits, pieces[0].size_bits), (0, 24));
    assert_eq!(
        pieces[0].expression.as_ref().unwrap().bytes,
        [3, 0, 0, 0, 0, 0x9f]
    );
    assert_eq!((pieces[1].offset_bits, pieces[1].size_bits), (24, 40));
    assert_eq!(
        pieces[1].expression.as_ref().unwrap().bytes,
        [0x9e, 5, 0, 0, 0, 7, 0]
    );
    let expression = value
        .encode(encoding(4, ByteOrder::Big), &spaces())
        .unwrap();
    assert_eq!(
        expression.bytes,
        [
            3, 0, 0, 0, 0, 0x9f, 0x93, 3, 0x9e, 5, 0, 0, 0, 7, 0, 0x93, 5
        ]
    );
    assert_eq!(
        expression.relocations,
        [DebugRelocation::address(1, 4, "slice_data", 19)]
    );
}

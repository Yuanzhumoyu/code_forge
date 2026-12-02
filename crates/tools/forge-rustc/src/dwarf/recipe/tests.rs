//! 独立 DWARF 字节码求值器校验表达式图的目标编码与失败路径。
use super::super::types::ByteOrder;
use super::*;

pub(crate) fn run(
    bytes: &[u8],
    encoding: ExpressionEncoding,
    frame: u64,
    read: &mut dyn FnMut(u32, u64, u8) -> Result<u64, String>,
    default_space: u32,
) -> Result<Option<u64>, String> {
    run_at(bytes, encoding, frame, None, read, default_space)
}

pub(crate) fn run_at(
    bytes: &[u8],
    encoding: ExpressionEncoding,
    frame: u64,
    object: Option<u64>,
    read: &mut dyn FnMut(u32, u64, u8) -> Result<u64, String>,
    default_space: u32,
) -> Result<Option<u64>, String> {
    let mut pieces = Vec::new();
    let result = run_parts(
        bytes,
        encoding,
        frame,
        object,
        read,
        default_space,
        &mut pieces,
    )?;
    if !pieces.is_empty() {
        return Err("expected a single location rather than composite pieces".into());
    }
    Ok(result)
}

fn run_parts(
    bytes: &[u8],
    encoding: ExpressionEncoding,
    frame: u64,
    object: Option<u64>,
    read: &mut dyn FnMut(u32, u64, u8) -> Result<u64, String>,
    default_space: u32,
    pieces: &mut Vec<(u64, Option<u64>)>,
) -> Result<Option<u64>, String> {
    let bits = u32::from(encoding.address_bytes) * 8;
    let mask = u64::MAX >> (64 - bits);
    let signed = |value: u64| ((value << (64 - bits)) as i64) >> (64 - bits);
    let mut stack = Vec::<u64>::new();
    let mut at = 0usize;
    let leb = |at: &mut usize, signed_value: bool| {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let byte = bytes[*at];
            *at += 1;
            value |= u64::from(byte & 127) << shift;
            shift += 7;
            if byte & 128 == 0 {
                if signed_value && byte & 64 != 0 && shift < 64 {
                    value |= u64::MAX << shift;
                }
                return value;
            }
        }
    };
    while at < bytes.len() {
        let opcode = bytes[at];
        at += 1;
        match opcode {
            0x10 => stack.push(leb(&mut at, false) & mask),
            0x11 => stack.push(leb(&mut at, true) & mask),
            0x91 => stack.push(frame.wrapping_add(leb(&mut at, true)) & mask),
            0x97 => stack.push(object.ok_or("missing current object")?),
            0x93 => {
                let bytes = leb(&mut at, false);
                if stack.len() > 1 {
                    return Err("piece left extra operands on the expression stack".into());
                }
                pieces.push((bytes * 8, stack.pop()));
            }
            0x9f => {
                stack.last().ok_or("empty stack value")?;
                if at < bytes.len() && !matches!(bytes[at], 0x93 | 0x9d) {
                    return Err("stack value must terminate its value description".into());
                }
            }
            0x12 => stack.push(*stack.last().ok_or("empty dup")?),
            0x13 => {
                stack.pop().ok_or("empty drop")?;
            }
            0x14 => {
                if stack.len() < 2 {
                    return Err("empty over".into());
                }
                stack.push(stack[stack.len() - 2]);
            }
            0x15 => {
                let depth = usize::from(bytes[at]);
                at += 1;
                let index = stack.len().checked_sub(depth + 1).ok_or("empty pick")?;
                stack.push(stack[index]);
            }
            0x16 => {
                let len = stack.len();
                if len < 2 {
                    return Err("empty swap".into());
                }
                stack.swap(len - 1, len - 2);
            }
            0x1f => {
                let value = stack.pop().ok_or("empty neg")?;
                stack.push(value.wrapping_neg() & mask);
            }
            0x23 => {
                let value = stack.pop().ok_or("empty plus_uconst")?;
                stack.push(value.wrapping_add(leb(&mut at, false)) & mask);
            }
            0x28 | 0x2f => {
                let raw = [bytes[at], bytes[at + 1]];
                at += 2;
                let offset = match encoding.byte_order {
                    ByteOrder::Little => i16::from_le_bytes(raw),
                    ByteOrder::Big => i16::from_be_bytes(raw),
                };
                let jump = opcode == 0x2f || stack.pop().ok_or("empty branch")? != 0;
                if jump {
                    at = at
                        .checked_add_signed(isize::from(offset))
                        .ok_or("invalid branch")?;
                }
            }
            0x94 | 0x95 => {
                let width = bytes[at];
                at += 1;
                let address = stack.pop().ok_or("empty read address")?;
                let space = if opcode == 0x95 {
                    u32::try_from(stack.pop().ok_or("empty read space")?)
                        .map_err(|_| "invalid space")?
                } else {
                    default_space
                };
                stack.push(read(space, address, width)? & mask);
            }
            operation => {
                let right = stack.pop().ok_or("empty right operand")?;
                let left = stack.pop().ok_or("empty left operand")?;
                let value = match operation {
                    0x1a => left & right,
                    0x1b => {
                        (signed(left)
                            .checked_div(signed(right))
                            .ok_or("invalid signed division")?) as u64
                    }
                    0x1c => left.wrapping_sub(right),
                    0x1d => {
                        (signed(left)
                            .checked_rem(signed(right))
                            .ok_or("invalid signed remainder")?) as u64
                    }
                    0x1e => left.wrapping_mul(right),
                    0x21 => left | right,
                    0x22 => left.wrapping_add(right),
                    0x27 => left ^ right,
                    0x29 => u64::from(left == right),
                    0x2a => u64::from(signed(left) >= signed(right)),
                    0x2b => u64::from(signed(left) > signed(right)),
                    0x2c => u64::from(signed(left) <= signed(right)),
                    0x2d => u64::from(signed(left) < signed(right)),
                    0x2e => u64::from(left != right),
                    _ => return Err(format!("unknown opcode {operation}")),
                };
                stack.push(value & mask);
            }
        }
    }
    if stack.len() > 1 {
        return Err("expression left extra stack values".into());
    }
    Ok(stack.pop())
}

pub(crate) fn run_property(
    bytes: &[u8],
    encoding: ExpressionEncoding,
    frame: u64,
    object: Option<u64>,
    read: &mut dyn FnMut(u32, u64, u8) -> Result<u64, String>,
    default_space: u32,
) -> Result<Option<u64>, String> {
    let mut pieces = Vec::new();
    let result = run_parts(
        bytes,
        encoding,
        frame,
        object,
        read,
        default_space,
        &mut pieces,
    )?;
    if pieces.is_empty() {
        return Ok(result);
    }
    if result.is_some() || pieces.as_slice() != [(0, None)] {
        return Err("unavailable property must produce one empty piece".into());
    }
    Ok(pieces[0].1)
}

pub(crate) fn run_composite(
    bytes: &[u8],
    encoding: ExpressionEncoding,
    frame: u64,
    read: &mut dyn FnMut(u32, u64, u8) -> Result<u64, String>,
    default_space: u32,
) -> Result<Vec<(u64, Option<u64>)>, String> {
    let mut pieces = Vec::new();
    if run_parts(
        bytes,
        encoding,
        frame,
        None,
        read,
        default_space,
        &mut pieces,
    )?
    .is_some()
    {
        return Err("composite expression left an unterminated piece".into());
    }
    Ok(pieces)
}

#[test]
fn shared_type_expression_reads_each_elements_own_descriptor() {
    for width in 1..=8 {
        for byte_order in [ByteOrder::Little, ByteOrder::Big] {
            let encoding = ExpressionEncoding {
                address_bytes: width,
                byte_order,
                has_frame_base: false,
            };
            let recipe = ValueRecipe::object().offset(3).read(17, 1).unwrap();
            let bytes = recipe.encode(encoding, 5).unwrap().unwrap();
            for (object, expected) in [(40, 3), (60, 7)] {
                let mut read = |space, address, bytes| match (space, address, bytes) {
                    (17, 43, 1) => Ok(3),
                    (17, 63, 1) => Ok(7),
                    _ => Err("wrong descriptor".into()),
                };
                let actual = recipe
                    .evaluate_at(
                        Some(object),
                        &mut MemoryInputs {
                            frame_base: 100,
                            value_bits: u32::from(width) * 8,
                            read: &mut read,
                        },
                    )
                    .unwrap();
                assert_eq!(actual, Some(expected));
                assert_eq!(
                    run_at(&bytes, encoding, 100, Some(object), &mut read, 5).unwrap(),
                    actual
                );
            }
        }
    }
}

#[test]
fn encoded_arithmetic_rejects_target_overflow_without_reading_the_wrapped_address() {
    for address_bytes in 1..=8 {
        for byte_order in [ByteOrder::Little, ByteOrder::Big] {
            let bits = u32::from(address_bytes) * 8;
            let max = u64::MAX >> (64 - bits);
            let high = 1u64 << (bits - 1);
            let encoding = ExpressionEncoding {
                address_bytes,
                byte_order,
                has_frame_base: false,
            };
            for operation in [
                Operation::Add,
                Operation::Subtract,
                Operation::Multiply,
                Operation::AlignUp,
            ] {
                let left = ValueRecipe::constant(16)
                    .read(5, u64::from(address_bytes))
                    .unwrap();
                let right = ValueRecipe::constant(32)
                    .read(5, u64::from(address_bytes))
                    .unwrap();
                let recipe = left.binary(operation, right);
                let encoded = recipe.encode_property(encoding, 5).unwrap().unwrap();
                let dependent = recipe
                    .read(5, 1)
                    .unwrap()
                    .encode_property(encoding, 5)
                    .unwrap()
                    .unwrap();
                let values = [0, 1, 2, 3, 4, 7, 8, high - 1, high, high + 1, max - 1, max];
                for left in values {
                    for right in values {
                        let expected = match operation {
                            Operation::Add => left.checked_add(right),
                            Operation::Subtract => left.checked_sub(right),
                            Operation::Multiply => left.checked_mul(right),
                            Operation::AlignUp if right.is_power_of_two() => {
                                left.checked_add(right - 1).map(|sum| sum & !(right - 1))
                            }
                            Operation::AlignUp => None,
                            _ => unreachable!(),
                        }
                        .filter(|value| *value <= max);
                        let mut read = |space, address, width| {
                            assert_eq!((space, width), (5, address_bytes));
                            match address {
                                16 => Ok(left),
                                32 => Ok(right),
                                _ => panic!("算术读取了未声明的描述符"),
                            }
                        };
                        assert_eq!(
                            run_property(&encoded, encoding, 0, None, &mut read, 5).unwrap(),
                            expected,
                            "{address_bytes}/{byte_order:?}/{operation:?}/{left}/{right}"
                        );
                        if expected.is_none() {
                            assert_eq!(
                                run_property(&dependent, encoding, 0, None, &mut read, 5).unwrap(),
                                None
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn multiply_overflow_check_covers_every_one_byte_operand_pair_and_both_byte_orders() {
    for byte_order in [ByteOrder::Little, ByteOrder::Big] {
        let encoding = ExpressionEncoding {
            address_bytes: 1,
            byte_order,
            has_frame_base: false,
        };
        let recipe = ValueRecipe::constant(16).read(5, 1).unwrap().binary(
            Operation::Multiply,
            ValueRecipe::constant(32).read(5, 1).unwrap(),
        );
        let encoded = recipe.encode_property(encoding, 5).unwrap().unwrap();
        // 逐对枚举独立数学结果，覆盖无符号高半区、零因子和所有首次越界情况。
        for left in 0..=u64::from(u8::MAX) {
            for right in 0..=u64::from(u8::MAX) {
                let mut read = |_, address, _| match address {
                    16 => Ok(left),
                    32 => Ok(right),
                    _ => panic!("乘法读取了未声明的描述符"),
                };
                assert_eq!(
                    run_property(&encoded, encoding, 0, None, &mut read, 5).unwrap(),
                    (left * right <= u64::from(u8::MAX)).then_some(left * right),
                    "{byte_order:?}/{left}/{right}"
                );
            }
        }
    }
}

#[test]
fn member_base_addition_uses_the_same_target_overflow_and_stack_cleanup_contract() {
    for address_bytes in 1..=8 {
        for byte_order in [ByteOrder::Little, ByteOrder::Big] {
            let bits = u32::from(address_bytes) * 8;
            let max = u64::MAX >> (64 - bits);
            let encoding = ExpressionEncoding {
                address_bytes,
                byte_order,
                has_frame_base: false,
            };
            let offset = ValueRecipe::constant(7)
                .encode_member(encoding, 5)
                .unwrap()
                .unwrap();
            for base in [0, max - 7, max - 6, max] {
                let mut bytes = vec![0x10];
                let mut remaining = base;
                loop {
                    let part = (remaining & 127) as u8;
                    remaining >>= 7;
                    bytes.push(part | if remaining != 0 { 128 } else { 0 });
                    if remaining == 0 {
                        break;
                    }
                }
                bytes.extend(&offset);
                let mut read = |_, _, _| -> Result<u64, String> {
                    panic!("纯字段位置不应读取内存")
                };
                assert_eq!(
                    run_property(&bytes, encoding, 0, None, &mut read, 5).unwrap(),
                    base.checked_add(7).filter(|value| *value <= max)
                );
            }
        }
    }
}

#[test]
fn each_read_keeps_its_own_address_space_width_and_target_byte_order() {
    for address_bytes in 1..=8 {
        for byte_order in [ByteOrder::Little, ByteOrder::Big] {
            let encoding = ExpressionEncoding {
                address_bytes,
                byte_order,
                has_frame_base: true,
            };
            let root = ValueRecipe::frame(DebugLocation {
                storage: StorageLocation::Frame {
                    offset: -17,
                    align: 8,
                },
                storage_bytes: 9,
                object: super::super::types::ObjectAddress::Direct { offset: 0 },
                metadata: None,
            })
            .unwrap();
            let recipe = root
                .offset(3)
                .read(17, 1)
                .unwrap()
                .offset(7)
                .read(31, 1)
                .unwrap();
            let mut read = |space, address, width| match (space, address, width) {
                (17, 83, 1) => Ok(120),
                (31, 127, 1) => Ok(19),
                _ => Err("read lost its actual contract".into()),
            };
            let value = recipe
                .evaluate(&mut MemoryInputs {
                    frame_base: 96,
                    value_bits: u32::from(address_bytes) * 8,
                    read: &mut read,
                })
                .unwrap();
            let encoded = recipe.encode(encoding, 5).unwrap().unwrap();
            assert_eq!(value, Some(19));
            assert_eq!(run(&encoded, encoding, 96, &mut read, 5).unwrap(), value);
        }
    }
}

#[test]
fn high_unsigned_indices_and_raw_alignment_guards_agree_in_both_execution_paths() {
    for address_bytes in 1..=8 {
        for byte_order in [ByteOrder::Little, ByteOrder::Big] {
            let bits = u32::from(address_bytes) * 8;
            let high = 1u64 << (bits - 1);
            let encoding = ExpressionEncoding {
                address_bytes,
                byte_order,
                has_frame_base: true,
            };
            let mut read =
                |_, _, _| -> Result<u64, String> { panic!("constant recipe read memory") };
            for (index, count, valid) in [
                (high + 1, high + 2, true),
                (high + 2, high + 1, false),
                (0, 0, false),
                (0, high, true),
            ] {
                let recipe = ValueRecipe::constant(40)
                    .read(5, u64::from(address_bytes))
                    .unwrap()
                    .constrain(Relation::LessThan, ValueRecipe::constant(count))
                    .unwrap();
                let mut index_read = |space, address, bytes| {
                    assert_eq!((space, address, bytes), (5, 40, address_bytes));
                    Ok(index)
                };
                let value = recipe.evaluate(&mut MemoryInputs {
                    frame_base: 0,
                    value_bits: bits,
                    read: &mut index_read,
                });
                let encoded = run(
                    &recipe.encode(encoding, 5).unwrap().unwrap(),
                    encoding,
                    0,
                    &mut index_read,
                    5,
                );
                if valid {
                    assert_eq!(value.unwrap(), Some(index));
                    assert_eq!(encoded.unwrap(), Some(index));
                } else {
                    assert!(value.is_err());
                    assert!(encoded.is_err() || encoded.unwrap().is_none());
                }
            }
            for (align, valid) in [(0, false), (1, true), (3, false), (16, true)] {
                let recipe = ValueRecipe::constant(align)
                    .alignment()
                    .binary(Operation::Minimum, ValueRecipe::constant(1));
                let value = recipe.evaluate(&mut MemoryInputs {
                    frame_base: 0,
                    value_bits: bits,
                    read: &mut read,
                });
                let encoded = run(
                    &recipe.encode(encoding, 5).unwrap().unwrap(),
                    encoding,
                    0,
                    &mut read,
                    5,
                );
                if valid {
                    assert_eq!(value.unwrap(), Some(1));
                    assert_eq!(encoded.unwrap(), Some(1));
                } else {
                    assert!(value.is_err());
                    assert!(encoded.is_err() || encoded.unwrap().is_none());
                }
            }
        }
    }
}

#[test]
fn removed_storage_and_unresolved_frames_never_become_fake_addresses() {
    let location = DebugLocation {
        storage: StorageLocation::Unavailable,
        storage_bytes: 2,
        object: super::super::types::ObjectAddress::Direct { offset: 0 },
        metadata: None,
    };
    let mut read = |_, _, _| -> Result<u64, String> { panic!("removed storage was read") };
    let recipe = ValueRecipe::frame(location).unwrap().read(19, 2).unwrap();
    assert_eq!(
        recipe
            .evaluate(&mut MemoryInputs {
                frame_base: 100,
                value_bits: 64,
                read: &mut read
            })
            .unwrap(),
        None
    );
    assert!(
        recipe
            .encode(
                ExpressionEncoding {
                    address_bytes: 8,
                    byte_order: ByteOrder::Little,
                    has_frame_base: true
                },
                5
            )
            .unwrap()
            .is_none()
    );
    let recipe = ValueRecipe::frame(DebugLocation {
        storage: StorageLocation::Object(7),
        ..location
    })
    .unwrap();
    assert!(
        recipe
            .evaluate(&mut MemoryInputs {
                frame_base: 100,
                value_bits: 64,
                read: &mut read
            })
            .is_err()
    );
}

#[test]
fn deleted_base_suppresses_independent_index_and_metadata_reads() {
    let location = DebugLocation {
        storage: StorageLocation::Unavailable,
        storage_bytes: 0,
        object: super::super::types::ObjectAddress::Direct { offset: 0 },
        metadata: None,
    };
    let base = ValueRecipe::frame(location).unwrap();
    let index = ValueRecipe::constant(40).read(7, 3).unwrap();
    let offset = index
        .constrain(Relation::LessThan, ValueRecipe::constant(19))
        .unwrap()
        .binary(Operation::Multiply, ValueRecipe::constant(8));
    let recipe = base.binary(Operation::Add, offset);
    let mut read =
        |_, _, _| -> Result<u64, String> { panic!("deleted base read an independent index") };
    assert_eq!(
        recipe
            .evaluate(&mut MemoryInputs {
                frame_base: 100,
                value_bits: 64,
                read: &mut read
            })
            .unwrap(),
        None
    );
}

#[test]
fn shared_dependencies_are_read_once_and_deep_paths_use_an_explicit_work_stack() {
    let shared = ValueRecipe::constant(40).read(7, 2).unwrap();
    let recipe = shared.clone().binary(Operation::Add, shared);
    let mut reads = 0;
    let mut read = |space, address, width| {
        assert_eq!((space, address, width), (7, 40, 2));
        reads += 1;
        Ok(17)
    };
    assert_eq!(
        recipe
            .evaluate(&mut MemoryInputs {
                frame_base: 0,
                value_bits: 64,
                read: &mut read
            })
            .unwrap(),
        Some(34)
    );
    assert_eq!(reads, 1);
    let mut recipe = ValueRecipe::constant(3);
    for _ in 0..2048 {
        recipe = recipe.offset(1);
    }
    let mut read = |_, _, _| -> Result<u64, String> { panic!("offset path read memory") };
    assert_eq!(
        recipe
            .evaluate(&mut MemoryInputs {
                frame_base: 0,
                value_bits: 24,
                read: &mut read
            })
            .unwrap(),
        Some(2051)
    );
}

#[test]
fn static_relations_reject_invalid_bounds_without_erasing_the_original_value() {
    for (relation, left, right, valid) in [
        (Relation::LessThan, 2, 3, true),
        (Relation::LessThan, 3, 3, false),
        (Relation::LessEqual, 3, 3, true),
        (Relation::LessEqual, 4, 3, false),
        (Relation::Equal, 3, 3, true),
        (Relation::Equal, 2, 3, false),
    ] {
        let recipe = ValueRecipe::constant(17).guard(
            relation,
            ValueRecipe::constant(left),
            ValueRecipe::constant(right),
        );
        if valid {
            assert_eq!(recipe.unwrap().constant_value(), Some(17));
        } else {
            assert!(recipe.is_err());
        }
    }
}

#[test]
fn failed_constraints_exit_nested_parent_arithmetic_and_suppress_dependent_reads() {
    for address_bytes in 1..=8 {
        for byte_order in [ByteOrder::Little, ByteOrder::Big] {
            let encoding = ExpressionEncoding {
                address_bytes,
                byte_order,
                has_frame_base: false,
            };
            for stride in [0, 4] {
                let index = ValueRecipe::constant(40)
                    .read(5, 1)
                    .unwrap()
                    .constrain(Relation::LessThan, ValueRecipe::constant(2))
                    .unwrap();
                let address = ValueRecipe::constant(48).binary(
                    Operation::Add,
                    index.binary(Operation::Multiply, ValueRecipe::constant(stride)),
                );
                for operation in [
                    Operation::Add,
                    Operation::Subtract,
                    Operation::Multiply,
                    Operation::Minimum,
                    Operation::Maximum,
                    Operation::AlignUp,
                ] {
                    let recipe = ValueRecipe::constant(8)
                        .binary(operation, address.clone())
                        .read(5, 1)
                        .unwrap();
                    let bytes = recipe.encode(encoding, 5).unwrap().unwrap();
                    let mut reads = Vec::new();
                    let mut read = |space, address, width| {
                        reads.push((space, address, width));
                        if (space, address, width) == (5, 40, 1) {
                            Ok(2)
                        } else {
                            Err("invalid constraint reached a dependent object read".into())
                        }
                    };
                    assert_eq!(run(&bytes, encoding, 0, &mut read, 5).unwrap(), None);
                    assert!(reads.iter().all(|input| *input == (5, 40, 1)));
                }
            }
        }
    }
}

#[test]
fn dynamic_relations_compare_the_full_unsigned_target_range() {
    for address_bytes in 1..=8 {
        for byte_order in [ByteOrder::Little, ByteOrder::Big] {
            let bits = u32::from(address_bytes) * 8;
            let max = u64::MAX >> (64 - bits);
            let high = 1u64 << (bits - 1);
            let encoding = ExpressionEncoding {
                address_bytes,
                byte_order,
                has_frame_base: false,
            };
            for relation in [Relation::LessThan, Relation::LessEqual, Relation::Equal] {
                for left in [0, high - 1, high, max] {
                    for right in [0, high - 1, high, max] {
                        let dynamic = ValueRecipe::constant(40)
                            .read(5, u64::from(address_bytes))
                            .unwrap();
                        let recipe = ValueRecipe::constant(17)
                            .guard(relation, dynamic, ValueRecipe::constant(right))
                            .unwrap();
                        let mut read = |space, address, bytes| {
                            assert_eq!((space, address, bytes), (5, 40, address_bytes));
                            Ok(left)
                        };
                        let expected = match relation {
                            Relation::LessThan => left < right,
                            Relation::LessEqual => left <= right,
                            Relation::Equal => left == right,
                        };
                        let bytes = recipe.encode(encoding, 5).unwrap().unwrap();
                        assert_eq!(
                            run(&bytes, encoding, 0, &mut read, 5).unwrap(),
                            expected.then_some(17)
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn required_layout_preserves_the_address_and_stops_after_an_invalid_dependency() {
    for address_bytes in 1..=8 {
        for byte_order in [ByteOrder::Little, ByteOrder::Big] {
            let encoding = ExpressionEncoding {
                address_bytes,
                byte_order,
                has_frame_base: false,
            };
            let alignment = ValueRecipe::constant(40).read(17, 1).unwrap().alignment();
            let later = ValueRecipe::constant(60).read(23, 1).unwrap();
            let recipe = ValueRecipe::constant(48).require(alignment).require(later);
            let bytes = recipe.encode_property(encoding, 5).unwrap().unwrap();
            for alignment in [0u64, 1, 3, 32, 128, 255] {
                let mut reads = Vec::new();
                let mut read = |space, address, width| {
                    reads.push((space, address, width));
                    match (space, address, width) {
                        (17, 40, 1) => Ok(alignment),
                        (23, 60, 1) if alignment.is_power_of_two() => Ok(7),
                        _ => Err("failed layout reached another dependency".into()),
                    }
                };
                assert_eq!(
                    run_property(&bytes, encoding, 0, None, &mut read, 5).unwrap(),
                    alignment.is_power_of_two().then_some(48)
                );
                assert_eq!(
                    reads,
                    if alignment.is_power_of_two() {
                        vec![(17, 40, 1), (23, 60, 1)]
                    } else {
                        vec![(17, 40, 1)]
                    }
                );
            }
        }
    }
}

#[test]
fn failed_value_constraints_leave_an_unavailable_piece_and_preserve_later_pieces() {
    use super::super::values::{Expression, Piece, composite};
    for address_bytes in 1..=8 {
        for byte_order in [ByteOrder::Little, ByteOrder::Big] {
            let encoding = ExpressionEncoding {
                address_bytes,
                byte_order,
                has_frame_base: false,
            };
            let condition = ValueRecipe::constant(40).read(5, 1).unwrap();
            let value = ValueRecipe::constant(17)
                .guard(Relation::LessThan, condition, ValueRecipe::constant(2))
                .unwrap();
            let encoded = value.encode_value(encoding, 5).unwrap().unwrap();
            let later = ValueRecipe::constant(23)
                .encode_value(encoding, 5)
                .unwrap()
                .unwrap();
            let expression = composite(
                24,
                vec![
                    Piece {
                        offset_bits: 0,
                        size_bits: 8,
                        source_bit_offset: 0,
                        expression: Some(Expression::bytes(encoded.clone())),
                    },
                    Piece {
                        offset_bits: 16,
                        size_bits: 8,
                        source_bit_offset: 0,
                        expression: Some(Expression::bytes(later)),
                    },
                ],
            )
            .unwrap();
            for count in [0, 1, 2, 255] {
                let mut read = |space, address, width| {
                    assert_eq!((space, address, width), (5, 40, 1));
                    Ok(count)
                };
                let expected = (count < 2).then_some(17);
                assert_eq!(run(&encoded, encoding, 0, &mut read, 5).unwrap(), expected);
                let mut pieces = Vec::new();
                assert_eq!(
                    run_parts(
                        &expression.bytes,
                        encoding,
                        0,
                        None,
                        &mut read,
                        5,
                        &mut pieces
                    )
                    .unwrap(),
                    None
                );
                assert_eq!(pieces, vec![(8, expected), (8, None), (8, Some(23))]);
            }
        }
    }
}

#[test]
fn member_constraints_clear_initial_base_and_skip_dependent_reads() {
    for address_bytes in 1..=8 {
        for byte_order in [ByteOrder::Little, ByteOrder::Big] {
            let encoding = ExpressionEncoding {
                address_bytes,
                byte_order,
                has_frame_base: false,
            };
            let dynamic = ValueRecipe::constant(40).read(17, 1).unwrap();
            let guarded = dynamic
                .clone()
                .constrain(Relation::LessThan, ValueRecipe::constant(2))
                .unwrap();
            let recipes = [
                ValueRecipe::constant(7).binary(Operation::Add, guarded.clone()),
                ValueRecipe::constant(7)
                    .guard(
                        Relation::LessThan,
                        guarded.clone(),
                        ValueRecipe::constant(2),
                    )
                    .unwrap(),
                ValueRecipe::constant(7)
                    .guard(
                        Relation::LessThan,
                        ValueRecipe::constant(0),
                        guarded.clone(),
                    )
                    .unwrap(),
                ValueRecipe::constant(120)
                    .binary(Operation::Add, guarded)
                    .read(31, 1)
                    .unwrap(),
            ];
            for (case, recipe) in recipes.iter().enumerate() {
                // 独立求值器从对象基址开始，失败必须清除它，且不能读取依赖内存。
                let mut bytes = vec![0x10, 120];
                bytes.extend(recipe.encode_member(encoding, 5).unwrap().unwrap());
                for count in [0, 1, 2, 255] {
                    let mut dependent_reads = 0;
                    let mut read = |space, address, width| match (space, address, width) {
                        (17, 40, 1) => Ok(count),
                        (31, address, 1) if count < 2 && address == 120 + count => {
                            dependent_reads += 1;
                            Ok(9)
                        }
                        _ => Err("member failure continued into a dependent read".into()),
                    };
                    let valid = count < 2 && (case != 2 || count != 0);
                    let offset = match case {
                        0 => 7 + count,
                        1 | 2 => 7,
                        3 => 9,
                        _ => unreachable!(),
                    };
                    assert_eq!(
                        run_property(&bytes, encoding, 0, None, &mut read, 5).unwrap(),
                        valid.then_some(120 + offset)
                    );
                    assert_eq!(dependent_reads, usize::from(case == 3 && valid));
                }
            }
        }
    }
}

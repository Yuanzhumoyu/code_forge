//! 按缩写表独立解码完整发射单元，检查实际字节而非写入器内部状态。
use super::types::ByteOrder;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Value {
    Text(String),
    Unsigned(u64),
    Signed(i64),
    Reference(u32),
    Bytes(Vec<u8>),
    Flag(bool),
}

#[derive(Debug)]
pub(super) struct Die {
    pub offset: u32,
    pub tag: u64,
    pub depth: usize,
    pub attributes: BTreeMap<u64, Value>,
}

pub(super) fn fixed(bytes: &[u8], order: ByteOrder) -> u64 {
    match order {
        ByteOrder::Little => bytes.iter().rev().fold(0, |n, b| (n << 8) | u64::from(*b)),
        ByteOrder::Big => bytes.iter().fold(0, |n, b| (n << 8) | u64::from(*b)),
    }
}

pub(super) fn leb(bytes: &[u8], at: &mut usize, signed: bool) -> u64 {
    let mut n = 0u64;
    let mut shift = 0;
    loop {
        let b = bytes[*at];
        *at += 1;
        n |= u64::from(b & 127) << shift;
        shift += 7;
        if b & 128 == 0 {
            if signed && b & 64 != 0 && shift < 64 {
                n |= u64::MAX << shift;
            }
            return n;
        }
    }
}

pub(super) fn decode(info: &[u8], abbrev: &[u8], order: ByteOrder) -> Vec<Die> {
    assert_eq!(fixed(&info[..4], order), (info.len() - 4) as u64);
    assert_eq!(fixed(&info[4..6], order), 5);
    assert_eq!(info[6], 1);
    let width = info[7] as usize;
    let mut shapes = HashMap::new();
    let mut at = 0;
    loop {
        let code = leb(abbrev, &mut at, false);
        if code == 0 {
            assert_eq!(at, abbrev.len());
            break;
        }
        let tag = leb(abbrev, &mut at, false);
        let children = abbrev[at] != 0;
        at += 1;
        let mut attributes = Vec::new();
        loop {
            let name = leb(abbrev, &mut at, false);
            let form = leb(abbrev, &mut at, false);
            if name == 0 || form == 0 {
                assert_eq!((name, form), (0, 0));
                break;
            }
            attributes.push((name, form));
        }
        assert!(shapes.insert(code, (tag, children, attributes)).is_none());
    }
    at = 12;
    let mut depth = 0usize;
    let mut result = Vec::new();
    while at < info.len() {
        let offset = at as u32;
        let code = leb(info, &mut at, false);
        if code == 0 {
            depth = depth.checked_sub(1).expect("unmatched child terminator");
            continue;
        }
        let (tag, children, attributes) = &shapes[&code];
        let mut values = BTreeMap::new();
        for (name, form) in attributes {
            let value = match form {
                0x08 => {
                    let end = at + info[at..].iter().position(|b| *b == 0).unwrap();
                    let text = String::from_utf8(info[at..end].to_vec()).unwrap();
                    at = end + 1;
                    Value::Text(text)
                }
                0x0f => Value::Unsigned(leb(info, &mut at, false)),
                0x0d => Value::Signed(leb(info, &mut at, true) as i64),
                0x13 => {
                    let value = fixed(&info[at..at + 4], order);
                    at += 4;
                    Value::Reference(value as u32)
                }
                0x17 => {
                    let value = fixed(&info[at..at + 4], order);
                    at += 4;
                    Value::Unsigned(value)
                }
                0x01 => {
                    let value = fixed(&info[at..at + width], order);
                    at += width;
                    Value::Unsigned(value)
                }
                0x0c => {
                    let value = info[at] != 0;
                    at += 1;
                    Value::Flag(value)
                }
                0x09 | 0x18 => {
                    let length = leb(info, &mut at, false) as usize;
                    let bytes = info[at..at + length].to_vec();
                    at += length;
                    Value::Bytes(bytes)
                }
                other => panic!("unexpected form {other:x}"),
            };
            assert!(values.insert(*name, value).is_none());
        }
        result.push(Die {
            offset,
            tag: *tag,
            depth,
            attributes: values,
        });
        if *children {
            depth += 1;
        }
    }
    assert_eq!(depth, 0);
    let offsets: std::collections::HashSet<_> = result.iter().map(|die| die.offset).collect();
    for die in &result {
        for value in die.attributes.values() {
            if let Value::Reference(offset) = value {
                assert!(offsets.contains(offset), "invalid CU ref4 {offset:x}");
            }
        }
    }
    result
}

//! 各方向独立比较目标对象字节，保留 NaN 载荷、负零与符号位；不依赖往返掩盖错误。
use super::*;
use std::collections::HashMap;

fn check(word: u32, endian: Endianness, bits: u16, raw: u64, direction: u8) {
    let types = TypeContext::new();
    let float = types.float_ty(bits);
    let integer = types.int_ty(u32::from(bits));
    let mut builder = FunctionBuilder::new(
        "float_bits",
        types,
        FunctionSignature::new(&[(TypeId::PTR, "input"), (TypeId::PTR, "output")], &[]),
    );
    let mut layout = DataLayout {
        endianness: endian,
        ..Default::default()
    };
    layout.pointer_layout.insert(0, (word / 8, word / 8));
    builder.set_data_layout(layout);
    let (_, parameters) = builder.create_entry_block();
    let value = match direction {
        0 => builder.const_float(raw, float),
        1 => {
            let input = builder.load(parameters[0], integer);
            builder.bitcast(input, float)
        }
        2 => {
            let input = builder.fload(parameters[0], float);
            builder.bitcast(input, integer)
        }
        _ => unreachable!(),
    };
    if direction == 2 {
        builder.store(value, parameters[1]);
    } else {
        builder.fstore(value, parameters[1]);
    }
    builder.ret(&[]);
    let mut function = builder.finish().unwrap();
    assert!(needed(&function, word));
    assert!(expand(&mut function, word).unwrap().total() > 0);
    assert_eq!(expand(&mut function, word).unwrap().total(), 0);
    super::super::wide_split::split(&mut function, word).unwrap();
    Verifier::with_ctx(function.types.clone())
        .verify(&function)
        .unwrap();
    let bytes = u32::from(bits) / 8;
    let expected: Vec<_> = (0..bytes)
        .map(|i| {
            let shift = if endian == Endianness::Little {
                i
            } else {
                bytes - 1 - i
            } * 8;
            (raw >> shift) as u8
        })
        .collect();
    let mut memory = HashMap::new();
    for (i, &byte) in expected.iter().enumerate() {
        memory.insert(160 + i as u64, byte);
        memory.insert(192 + i as u64, 0xcc);
    }
    super::super::wide_split::conversion_tests::execute(&function, &mut memory, &[160, 192]);
    let actual: Vec<_> = (0..bytes).map(|i| memory[&(192 + u64::from(i))]).collect();
    assert_eq!(
        actual, expected,
        "{word}/{endian:?}/{bits}/{raw:x}/{direction}"
    );
}

#[test]
fn constants_and_each_reinterpretation_preserve_complete_target_bit_patterns() {
    for word in [8, 16, 32] {
        for endian in [Endianness::Little, Endianness::Big] {
            for bits in [32, 64] {
                if u32::from(bits) <= word {
                    continue;
                }
                let patterns = if bits == 32 {
                    vec![
                        0, 0x80000000, 1, 0x7f800000, 0x7fc12345, 0xffffffff, 0xa5b6c7d8,
                    ]
                } else {
                    vec![
                        0,
                        0x8000000000000000,
                        1,
                        0x7ff0000000000000,
                        0x7ff8123456789abc,
                        u64::MAX,
                        0xa5b6c7d8e9f01234,
                    ]
                };
                for raw in patterns {
                    for direction in [0, 1, 2] {
                        check(word, endian, bits, raw, direction);
                    }
                }
            }
        }
    }
}

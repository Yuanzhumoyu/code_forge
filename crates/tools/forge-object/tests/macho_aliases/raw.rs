//! 原始nlist字符串载荷与大小端容器独立验证，不借用生产别名编码器构造输入。
use forge_object::{TargetConfig, compose_objects};
use object::{Endianness, Object, ObjectSymbol};
#[path = "../macho_composition_validation/raw.rs"]
mod base;

fn fixture(endian: Endianness, is_64: bool) -> (Vec<u8>, usize) {
    let mut input = base::fixture(endian, is_64, false);
    input.bytes[input.relocations..input.relocations + 16].fill(0);
    // 保留原始本地数据定义，但将第一个记录改为外部别名并引用现有payload字符串。
    input.bytes[input.symbols + 4] = 0x0b;
    input.bytes[input.symbols + 5] = 0;
    input.bytes[input.symbols + 8..input.symbols + 8 + if is_64 { 8 } else { 4 }].fill(0);
    base::word(&mut input.bytes, input.symbols + 8, 7, endian);
    if is_64 && endian == Endianness::Big {
        base::word(&mut input.bytes, input.symbols + 8, 0, endian);
        base::word(&mut input.bytes, input.symbols + 12, 7, endian);
    }
    input.bytes[input.symbols + if is_64 { 16 } else { 12 } + 4] = 0x0f;
    // 第一个记录不再拥有文本地址，无关的旧重定位清空。
    let width = if is_64 { 8 } else { 4 };
    base::word(
        &mut input.bytes,
        input.data_section + 32 + 2 * width + 8,
        0,
        endian,
    );
    base::word(
        &mut input.bytes,
        input.data_section + 32 + 2 * width + 12,
        0,
        endian,
    );
    (input.bytes, input.symbols)
}

#[test]
fn raw_alias_payloads_resolve_in_32_and_64_bit_little_and_big_endian_objects() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let (input, _) = fixture(endian, is_64);
            let target = TargetConfig::from_object(&input).unwrap();
            let mut output = compose_objects(&target, &[&input]).unwrap();
            for _ in 0..2 {
                let file = object::File::parse(output.as_slice()).unwrap();
                let alias = file.symbols().find(|s| s.name() == Ok("ltmp0")).unwrap();
                let defined = file.symbols().find(|s| s.name() == Ok("payload")).unwrap();
                assert_eq!(alias.address(), defined.address());
                assert_eq!(alias.section_index(), defined.section_index());
                assert!(super::alias_names(&output).is_empty());
                output = compose_objects(&target, &[&output]).unwrap();
            }
        }
    }
}

#[test]
fn invalid_alias_string_offsets_and_cycles_fail_transactionally() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let (input, symbol) = fixture(endian, is_64);
            let target = TargetConfig::from_object(&input).unwrap();
            for (value, expected) in [
                (u32::MAX, "alias string offset"),
                (0, "empty Mach-O alias"),
                (1, "cyclic Mach-O symbol alias"),
            ] {
                let mut bad = input.clone();
                let offset = symbol
                    + 8
                    + if is_64 && endian == Endianness::Big {
                        4
                    } else {
                        0
                    };
                base::word(&mut bad, offset, value, endian);
                let before = bad.clone();
                assert!(
                    compose_objects(&target, &[&bad])
                        .unwrap_err()
                        .to_string()
                        .contains(expected)
                );
                assert_eq!(bad, before);
            }
        }
    }
}

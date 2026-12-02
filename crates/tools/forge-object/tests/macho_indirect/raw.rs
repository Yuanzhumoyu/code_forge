//! 原始格式夹具独立修改段类型和目录位置；验证32/64位、大小端及输入只读失败。
use forge_object::{TargetConfig, compose_objects};
use object::{Endianness, Object, ObjectSection, macho};

#[path = "../macho_composition_validation/raw.rs"]
mod base;
use base::word;

fn get(bytes: &[u8], offset: usize, endian: Endianness) -> u32 {
    let value = bytes[offset..offset + 4].try_into().unwrap();
    if endian == Endianness::Little {
        u32::from_le_bytes(value)
    } else {
        u32::from_be_bytes(value)
    }
}

fn fixture(endian: Endianness, is_64: bool, sentinel: bool) -> Vec<u8> {
    let mut input = base::fixture(endian, is_64, false);
    let header = if is_64 { 32 } else { 28 };
    let width = if is_64 { 8 } else { 4 };
    let segment = if is_64 { 72 } else { 56 };
    let section_size = if is_64 { 80 } else { 68 };
    let commands_end = header + get(&input.bytes, 20, endian) as usize;
    let old_len = input.bytes.len();
    // 夹具原有的重定位载体变为空洞；新槽没有显式重定位，地址由LOCAL目录提供。
    input.bytes[input.relocations..input.relocations + 16].fill(0);
    input.bytes.splice(commands_end..commands_end, vec![0; 80]);
    word(&mut input.bytes, 16, 3, endian);
    word(
        &mut input.bytes,
        20,
        (commands_end - header + 80) as u32,
        endian,
    );
    let fileoff = header + 24 + 2 * width;
    if is_64 {
        let value = (commands_end + 80) as u64;
        input.bytes[fileoff..fileoff + 8].copy_from_slice(&if endian == Endianness::Little {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        });
    } else {
        word(
            &mut input.bytes,
            fileoff,
            (commands_end + 80) as u32,
            endian,
        );
    }
    for (index, section) in [header + segment, input.data_section]
        .into_iter()
        .enumerate()
    {
        let tail = section + 32 + 2 * width;
        let old = get(&input.bytes, tail, endian);
        word(&mut input.bytes, tail, old + 80, endian);
        if index == 1 {
            word(&mut input.bytes, tail + 8, 0, endian);
            word(&mut input.bytes, tail + 12, 0, endian);
            word(&mut input.bytes, tail + 16, 6, endian);
            word(&mut input.bytes, tail + 20, 0, endian);
        }
    }
    let symtab = header + segment + 2 * section_size;
    word(
        &mut input.bytes,
        symtab + 8,
        (input.symbols + 80) as u32,
        endian,
    );
    let old = get(&input.bytes, symtab + 16, endian);
    word(&mut input.bytes, symtab + 16, old + 80, endian);
    word(&mut input.bytes, commands_end, 0xb, endian);
    word(&mut input.bytes, commands_end + 4, 80, endian);
    word(&mut input.bytes, commands_end + 12, 2, endian);
    word(&mut input.bytes, commands_end + 16, 2, endian);
    word(&mut input.bytes, commands_end + 24, 2, endian);
    word(
        &mut input.bytes,
        commands_end + 56,
        (old_len + 80) as u32,
        endian,
    );
    word(
        &mut input.bytes,
        commands_end + 60,
        (8 / width) as u32,
        endian,
    );
    let data = commands_end + 80 + 16;
    if is_64 {
        input.bytes[data..data + 8].copy_from_slice(&if endian == Endianness::Little {
            3u64.to_le_bytes()
        } else {
            3u64.to_be_bytes()
        });
    } else {
        word(&mut input.bytes, data, 3, endian);
        word(&mut input.bytes, data + 4, 17, endian);
    }
    for value in if is_64 {
        vec![if sentinel { 0x8000_0000 } else { 0 }]
    } else {
        vec![if sentinel { 0x8000_0000 } else { 0 }, 0xc000_0000]
    } {
        let offset = input.bytes.len();
        input.bytes.resize(offset + 4, 0);
        word(&mut input.bytes, offset, value, endian);
    }
    input.bytes
}

#[test]
fn local_pointer_addresses_without_relocations_rebase_and_abs_sentinels_stay_constant() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let input = fixture(endian, is_64, true);
            let target = TargetConfig::from_object(&input).unwrap();
            let mut bytes = compose_objects(&target, &[&input, &input]).unwrap();
            for _ in 0..2 {
                let file = object::File::parse(bytes.as_slice()).unwrap();
                let sections: Vec<_> = file.sections().collect();
                for (index, section) in sections
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.name().unwrap() == "__data")
                {
                    let data = section.data().unwrap();
                    let value = if is_64 {
                        let value = data[..8].try_into().unwrap();
                        if endian == Endianness::Little {
                            u64::from_le_bytes(value)
                        } else {
                            u64::from_be_bytes(value)
                        }
                    } else {
                        u64::from(get(data, 0, endian))
                    };
                    assert_eq!(value, sections[index - 1].address() + 3);
                    if !is_64 {
                        assert_eq!(get(data, 4, endian), 17);
                    }
                    assert_eq!(section.relocations().count(), 1);
                }
                bytes = compose_objects(&target, &[&bytes]).unwrap();
            }
        }
    }
}

fn reject(good: &[u8], bad: &[u8], expected: &str) {
    let target = TargetConfig::from_object(good).unwrap();
    let snapshot = bad.to_vec();
    for inputs in [[good, bad], [bad, good]] {
        let error = compose_objects(&target, &inputs).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
        assert_eq!(bad, snapshot);
    }
}

#[test]
fn malformed_table_fields_indices_sentinels_and_partial_slots_fail_transactionally() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let good = fixture(endian, is_64, true);
            let header = if is_64 { 32 } else { 28 };
            let segment = if is_64 { 72 } else { 56 };
            let section_size = if is_64 { 80 } else { 68 };
            let width = if is_64 { 8 } else { 4 };
            let command = header + segment + 2 * section_size + 24;
            let table = get(&good, command + 56, endian) as usize;
            for (value, diagnostic) in [
                (2, "outside nlist"),
                (0x8000_0001, "sentinel"),
                (0x4000_0000, "sentinel"),
            ] {
                let mut bad = good.clone();
                word(&mut bad, table, value, endian);
                reject(&good, &bad, diagnostic);
            }
            let mut bad = good.clone();
            word(&mut bad, command + 56, u32::MAX, endian);
            reject(&good, &bad, "table lies outside");
            let mut bad = good.clone();
            word(&mut bad, command + 60, 0, endian);
            reject(&good, &bad, "range exceeds");
            let tail = header + segment + section_size + 32 + 2 * width;
            let mut bad = good.clone();
            word(&mut bad, tail + 20, u32::MAX, endian);
            reject(&good, &bad, "range exceeds");
            let mut bad = good.clone();
            word(&mut bad, tail + 16, 8, endian);
            reject(&good, &bad, "zero stub width");
            let mut bad = good.clone();
            word(&mut bad, tail + 16, 8, endian);
            word(&mut bad, tail + 24, 3, endian);
            reject(&good, &bad, "incomplete Mach-O indirect slot");
            let mut bad = good.clone();
            word(&mut bad, tail + 16, 7, endian);
            reject(&good, &bad, "sentinel requires");
            let mut bad = good.clone();
            let relocation = base::fixture(endian, is_64, false).relocations + 80;
            word(&mut bad, tail + 8, relocation as u32, endian);
            word(&mut bad, tail + 12, 1, endian);
            let length = if is_64 { 2 } else { 1 };
            let flags = if endian == Endianness::Little {
                1 | (length << 25)
            } else {
                (1 << 8) | (length << 5)
            };
            word(&mut bad, relocation + 4, flags, endian);
            reject(&good, &bad, "complete relocation field");
        }
    }
}

#[test]
fn shared_input_directory_ranges_expand_per_section_and_orphans_are_rejected() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            for typ in [
                macho::S_NON_LAZY_SYMBOL_POINTERS,
                macho::S_LAZY_SYMBOL_POINTERS,
                macho::S_LAZY_DYLIB_SYMBOL_POINTERS,
                macho::S_THREAD_LOCAL_VARIABLE_POINTERS,
                macho::S_SYMBOL_STUBS,
            ] {
                let mut input = fixture(endian, is_64, false);
                let header = if is_64 { 32 } else { 28 };
                let segment = if is_64 { 72 } else { 56 };
                let section_size = if is_64 { 80 } else { 68 };
                let width = if is_64 { 8 } else { 4 };
                let command = header + segment + 2 * section_size + 24;
                let tail = header + segment + 32 + 2 * width;
                let other_tail = tail + section_size;
                // LLVM未生成的lazy-dylib种类也按公开目录规则验证，不能只覆盖常用指针段。
                word(&mut input, tail + 16, u32::from(typ.0), endian);
                word(&mut input, other_tail + 16, u32::from(typ.0), endian);
                if typ == macho::S_SYMBOL_STUBS {
                    word(&mut input, tail + 24, width as u32, endian);
                    word(&mut input, other_tail + 24, width as u32, endian);
                }
                let table = get(&input, command + 56, endian) as usize;
                let count = 16 / width;
                input.resize(table + count * 4, 0);
                // 两个输入段共享从零开始的nlist目录；输出必须按各段的完整槽分别重建。
                for index in 0..count {
                    word(&mut input, table + index * 4, 0, endian);
                }
                word(&mut input, command + 60, count as u32, endian);
                let target = TargetConfig::from_object(&input).unwrap();
                let expected = super::directory(&input);
                let mut output = compose_objects(&target, &[&input, &input]).unwrap();
                for _ in 0..2 {
                    assert_eq!(
                        super::directory(&output),
                        [expected.clone(), expected.clone()].concat()
                    );
                    output = compose_objects(&target, &[&output]).unwrap();
                }
                let mut bad = input.clone();
                bad.extend_from_slice(&[0; 4]);
                word(&mut bad, command + 60, (count + 1) as u32, endian);
                reject(&input, &bad, "orphan Mach-O indirect table entry");
            }
        }
    }
}

#[test]
fn empty_indirect_sections_keep_zero_table_fields_on_second_composition() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let mut input = fixture(endian, is_64, true);
            let header = if is_64 { 32 } else { 28 };
            let segment = if is_64 { 72 } else { 56 };
            let section_size = if is_64 { 80 } else { 68 };
            let width = if is_64 { 8 } else { 4 };
            let command = header + segment + 2 * section_size + 24;
            word(&mut input, command + 60, 0, endian);
            let size = header + segment + section_size + 32 + width;
            input[size..size + width].fill(0);
            let target = TargetConfig::from_object(&input).unwrap();
            let mut output = compose_objects(&target, &[&input, &input]).unwrap();
            for _ in 0..2 {
                for (_, _, entries) in super::directory(&output) {
                    assert!(entries.is_empty());
                }
                // 空目录没有历史文件偏移；独立读取命令也必须观察到offset/count为零。
                let command = header + segment + 4 * section_size + 24;
                assert_eq!(get(&output, command + 56, endian), 0);
                assert_eq!(get(&output, command + 60, endian), 0);
                output = compose_objects(&target, &[&output]).unwrap();
            }
        }
    }
}

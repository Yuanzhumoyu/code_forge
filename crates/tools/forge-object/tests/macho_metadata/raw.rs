//! 手工编码公开格式字段；不调用生产布局或 Encoder，目录的文件位置与段地址刻意不同。
use forge_object::{TargetConfig, compose_objects};
use object::{Endianness, Object, ObjectSection};

#[path = "../macho_composition_validation/raw.rs"]
mod base;
use base::word;

fn get(bytes: &[u8], start: usize, endian: Endianness) -> u32 {
    let value = bytes[start..start + 4].try_into().unwrap();
    if endian == Endianness::Little {
        u32::from_le_bytes(value)
    } else {
        u32::from_be_bytes(value)
    }
}

fn half(bytes: &mut [u8], start: usize, value: u16, endian: Endianness) {
    bytes[start..start + 2].copy_from_slice(&if endian == Endianness::Little {
        value.to_le_bytes()
    } else {
        value.to_be_bytes()
    });
}

fn command(bytes: &[u8], typ: u32) -> Vec<usize> {
    let file = object::File::parse(bytes).unwrap();
    let endian = file.endianness();
    let mut offset = if file.is_64() { 32 } else { 28 };
    let mut commands = Vec::new();
    for _ in 0..get(bytes, 16, endian) {
        if get(bytes, offset, endian) == typ {
            commands.push(offset);
        }
        offset += get(bytes, offset + 4, endian) as usize;
    }
    commands
}

pub fn ranges(bytes: &[u8]) -> Vec<(u32, u16, u16)> {
    let endian = object::File::parse(bytes).unwrap().endianness();
    let Some(offset) = command(bytes, 0x29).first().copied() else {
        return vec![];
    };
    let start = get(bytes, offset + 8, endian) as usize;
    let length = get(bytes, offset + 12, endian) as usize;
    bytes[start..start + length]
        .as_chunks::<8>()
        .0
        .iter()
        .map(|entry| {
            let read = |offset| {
                let value = entry[offset..offset + 2].try_into().unwrap();
                if endian == Endianness::Little {
                    u16::from_le_bytes(value)
                } else {
                    u16::from_be_bytes(value)
                }
            };
            (get(entry, 0, endian), read(4), read(6))
        })
        .collect()
}

pub fn options(bytes: &[u8]) -> Vec<Vec<Vec<u8>>> {
    let endian = object::File::parse(bytes).unwrap().endianness();
    command(bytes, 0x2d)
        .into_iter()
        .map(|offset| {
            let count = get(bytes, offset + 8, endian);
            let mut strings = &bytes[offset + 12..offset + get(bytes, offset + 4, endian) as usize];
            (0..count)
                .map(|_| {
                    let end = strings.iter().position(|&b| b == 0).unwrap();
                    let value = strings[..end].to_vec();
                    strings = &strings[end + 1..];
                    value
                })
                .collect()
        })
        .collect()
}

fn fixture(
    endian: Endianness,
    is_64: bool,
    options: &[Vec<Vec<u8>>],
    ranges: &[(u32, u16, u16)],
) -> Vec<u8> {
    let mut input = base::fixture(endian, is_64, false);
    let header = if is_64 { 32 } else { 28 };
    let width = if is_64 { 8 } else { 4 };
    let segment_size = if is_64 { 72 } else { 56 };
    let commands_end = header + get(&input.bytes, 20, endian) as usize;
    let mut commands = Vec::new();
    for options in options {
        let size =
            (12 + options.iter().map(|s| s.len() + 1).sum::<usize>() + width - 1) & !(width - 1);
        let start = commands.len();
        commands.resize(start + size, 0);
        word(&mut commands, start, 0x2d, endian);
        word(&mut commands, start + 4, size as u32, endian);
        word(&mut commands, start + 8, options.len() as u32, endian);
        let mut offset = start + 12;
        for option in options {
            commands[offset..offset + option.len()].copy_from_slice(option);
            offset += option.len() + 1;
        }
    }
    let table_command = commands.len();
    commands.resize(table_command + 16, 0);
    let delta = commands.len();
    let original_length = input.bytes.len();
    word(&mut commands, table_command, 0x29, endian);
    word(&mut commands, table_command + 4, 16, endian);
    word(
        &mut commands,
        table_command + 8,
        (original_length + delta) as u32,
        endian,
    );
    word(
        &mut commands,
        table_command + 12,
        (ranges.len() * 8) as u32,
        endian,
    );
    input.bytes.splice(commands_end..commands_end, commands);
    let count = get(&input.bytes, 16, endian);
    let size = get(&input.bytes, 20, endian);
    word(
        &mut input.bytes,
        16,
        count + options.len() as u32 + 1,
        endian,
    );
    word(&mut input.bytes, 20, size + delta as u32, endian);
    let fileoff = header + 24 + 2 * width;
    if is_64 {
        let value = (commands_end + delta) as u64;
        input.bytes[fileoff..fileoff + 8].copy_from_slice(&if endian == Endianness::Little {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        });
    } else {
        word(
            &mut input.bytes,
            fileoff,
            (commands_end + delta) as u32,
            endian,
        );
    }
    for i in 0..2 {
        let section = if i == 0 {
            header + segment_size
        } else {
            input.data_section
        };
        let tail = section + 32 + 2 * width;
        let old = get(&input.bytes, tail, endian);
        word(&mut input.bytes, tail, old + delta as u32, endian);
        if i == 1 {
            word(
                &mut input.bytes,
                tail + 8,
                (input.relocations + delta) as u32,
                endian,
            );
        }
        if i == 0 {
            word(&mut input.bytes, tail + 16, 0x8000_0400, endian);
        }
    }
    let symtab = commands_end - 24;
    word(
        &mut input.bytes,
        symtab + 8,
        (input.symbols + delta) as u32,
        endian,
    );
    let strings = get(&input.bytes, symtab + 16, endian);
    word(
        &mut input.bytes,
        symtab + 16,
        strings + delta as u32,
        endian,
    );
    for (start, length, kind) in ranges {
        let offset = input.bytes.len();
        input.bytes.resize(offset + 8, 0);
        word(&mut input.bytes, offset, *start, endian);
        half(&mut input.bytes, offset + 4, *length, endian);
        half(&mut input.bytes, offset + 6, *kind, endian);
    }
    input.bytes
}

#[test]
fn grouped_options_and_sorted_ranges_preserve_32_64_bit_and_both_endiannesses() {
    let configured = vec![
        vec![b"-framework".to_vec(), "库 目录".as_bytes().to_vec()],
        vec![],
        vec![b"-lfixture".to_vec()],
    ];
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let input = fixture(
                endian,
                is_64,
                &configured,
                &[(8, 4, 1), (4, 2, 0x7ffe), (6, 0, 2)],
            );
            let target = TargetConfig::from_object(&input).unwrap();
            let mut output = compose_objects(&target, &[&input, &input]).unwrap();
            for _ in 0..2 {
                let file = object::File::parse(output.as_slice()).unwrap();
                assert_eq!(file.is_64(), is_64);
                assert_eq!(file.endianness(), endian);
                assert_eq!(
                    options(&output),
                    [configured.clone(), configured.clone()].concat()
                );
                let expected: Vec<_> = file
                    .sections()
                    .filter(|s| s.name().unwrap() == "__text")
                    .flat_map(|s| {
                        [
                            (s.address() as u32 + 4, 2, 0x7ffe),
                            (s.address() as u32 + 6, 0, 2),
                            (s.address() as u32 + 8, 4, 1),
                        ]
                    })
                    .collect();
                assert_eq!(ranges(&output), expected);
                // MH_OBJECT 的首条范围不含头和命令大小，故不能误用其文件 offset。
                assert_ne!(
                    u64::from(expected[0].0),
                    file.sections().next().unwrap().file_range().unwrap().0 + 4
                );
                output = compose_objects(&target, &[&output]).unwrap();
            }
        }
    }
}

fn reject(good: &[u8], bad: &[u8], diagnostic: &str) {
    let target = TargetConfig::from_object(good).unwrap();
    let snapshot = bad.to_vec();
    for inputs in [[good, bad], [bad, good]] {
        let error = compose_objects(&target, &inputs).unwrap_err().to_string();
        assert!(error.contains(diagnostic), "{error}");
        assert_eq!(bad, snapshot);
    }
}

#[test]
fn malformed_option_strings_counts_and_padding_fail_without_output() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let good = fixture(endian, is_64, &[vec![b"ok".to_vec()]], &[(4, 2, 1)]);
            let option = command(&good, 0x2d)[0];
            let mut bad = good.clone();
            word(&mut bad, option + 8, u32::MAX, endian);
            reject(&good, &bad, "string count");
            let mut bad = good.clone();
            bad[option + 12..option + 16].fill(b'x');
            reject(&good, &bad, "NUL terminated");
            let mut bad = good.clone();
            bad[option + 15] = 1;
            reject(&good, &bad, "padding/size");
            let mut bad = good.clone();
            bad[option + 12] = 0xff;
            reject(&good, &bad, "UTF-8");
        }
    }
}

#[test]
fn malformed_range_tables_and_non_code_ranges_fail_in_both_input_orders() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let good = fixture(endian, is_64, &[vec![b"ok".to_vec()]], &[(4, 2, 1)]);
            let command = command(&good, 0x29)[0];
            let start = get(&good, command + 8, endian) as usize;
            let mut bad = good.clone();
            word(&mut bad, command + 8, u32::MAX, endian);
            reject(&good, &bad, "table lies outside");
            let mut bad = good.clone();
            word(&mut bad, command + 12, 7, endian);
            reject(&good, &bad, "incomplete");
            let mut bad = good.clone();
            word(&mut bad, start, 15, endian);
            reject(&good, &bad, "outside a code section");
            let mut bad = good.clone();
            word(&mut bad, start, 16, endian);
            reject(&good, &bad, "outside a code section");
            let mut bad = good.clone();
            let section = if is_64 { 32 + 72 + 64 } else { 28 + 56 + 56 };
            word(&mut bad, section, 0, endian);
            reject(&good, &bad, "outside a code section");
            for flags in [0x400, 0x9000_0000, 0x8000_0003] {
                let mut bad = good.clone();
                word(&mut bad, section, flags, endian);
                reject(&good, &bad, "outside a code section");
            }
        }
    }
}

#[test]
fn empty_tables_are_omitted_and_duplicate_data_commands_are_rejected() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let empty = fixture(endian, is_64, &[vec![]], &[]);
            let target = TargetConfig::from_object(&empty).unwrap();
            let output = compose_objects(&target, &[&empty]).unwrap();
            assert!(command(&output, 0x29).is_empty());
            assert_eq!(options(&output), vec![Vec::<Vec<u8>>::new()]);
            let good = fixture(endian, is_64, &[vec![b"ok".to_vec()]], &[(4, 2, 1)]);
            let offset = command(&good, 0x2d)[0];
            let table = command(&good, 0x29)[0];
            let mut bad = good.clone();
            let duplicate = good[table..table + 16].to_vec();
            bad[offset..offset + 16].copy_from_slice(&duplicate);
            reject(&good, &bad, "multiple Mach-O data-in-code commands");
        }
    }
}

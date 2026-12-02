//! STAB通过独立 nlist ABI 对照，不以会忽略调试记录的LLD绿灯代替语义验收。
use forge_object::{TargetConfig, compose_objects};
use object::{Endianness, Object, ObjectSection, ObjectSymbol};

#[path = "macho_stabs/owners.rs"]
mod owners;
#[path = "macho_stabs/raw.rs"]
mod raw;
#[path = "macho_stabs/scopes.rs"]
mod scopes;
#[path = "macho_composition/tools.rs"]
#[allow(dead_code)]
mod tools;
use raw::{Entry, entry};

fn debug(bytes: &[u8]) -> Vec<Entry> {
    raw::describe(bytes)
        .into_iter()
        .filter(|entry| entry.typ & 0xe0 != 0)
        .collect()
}

fn records(is_64: bool) -> Vec<Entry> {
    vec![
        entry("单元.rs", 0x64, 1, 0, 0),
        entry("source.o", 0x66, 0xab, 0, 0x1020_3040),
        entry("types.ast", 0x32, 0, 0, 19),
        entry("func:F1", 0x24, 1, 11, 0),
        entry("", 0xc0, 0, 1, 1),
        entry("", 0x44, 1, 17, 2),
        entry(
            "argument:p1",
            0xa0,
            0,
            3,
            if is_64 {
                u64::MAX - 15
            } else {
                u64::from(u32::MAX - 15)
            },
        ),
        entry("register:r1", 0x40, 0, 5, 11),
        entry("constant:c=-7;", 0x24, 0, 0, 91),
        entry("", 0xe0, 0, 1, 3),
        entry("", 0x24, 0, 0, 4),
        entry("static:S1", 0x26, 2, 7, 16),
        entry("payload:t1", 0x80, 0, 9, 0),
        entry("payload", 0xfe, 0, 0, 8),
        entry("", 0x64, 0, 0, 0),
    ]
}

#[test]
fn container_matrix_preserves_order_values_and_rebases_addresses_on_recomposition() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let base = raw::base::fixture(endian, is_64, false);
            let expected = records(is_64);
            let input = raw::insert(&base.bytes, &expected);
            let before = input.clone();
            let target = TargetConfig::from_object(&input).unwrap();
            let mut output = compose_objects(&target, &[&input, &input]).unwrap();
            for _ in 0..2 {
                let file = object::File::parse(output.as_slice()).unwrap();
                let sections: Vec<_> = file.sections().collect();
                let actual = debug(&output);
                assert_eq!(actual.len(), expected.len() * 2);
                for (unit, actual) in actual.chunks_exact(expected.len()).enumerate() {
                    let text = &sections[unit * 2];
                    let data = &sections[unit * 2 + 1];
                    for (index, original) in expected.iter().enumerate() {
                        let mut wanted = original.clone();
                        match index {
                            0 => {
                                wanted.value = text.address();
                                wanted.other = text.index().0 as u8;
                            }
                            3 => {
                                wanted.value = text.address();
                            }
                            4 | 5 | 9 => {
                                wanted.value += text.address();
                                wanted.other = text.index().0 as u8;
                            }
                            11 => {
                                wanted.value = data.address();
                                wanted.other = data.index().0 as u8;
                            }
                            _ => {}
                        }
                        assert_eq!(
                            actual[index], wanted,
                            "{endian:?}, is64={is_64}, entry={index}"
                        );
                    }
                }
                output = compose_objects(&target, &[&output]).unwrap();
            }
            assert_eq!(input, before);
        }
    }
}

#[test]
fn external_relocations_keep_original_link_symbols_after_stab_indices_are_removed() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let mut base = raw::base::fixture(endian, is_64, false);
            raw::base::word(
                &mut base.bytes,
                base.relocations + 4,
                if endian == Endianness::Little {
                    (2 << 25) | (1 << 27)
                } else {
                    (2 << 5) | (1 << 4)
                },
                endian,
            );
            let input = raw::insert(
                &base.bytes,
                &[
                    entry("type:t1", 0x80, 0, 0, 0),
                    entry("source.o", 0x66, 0xfe, 0, 7),
                ],
            );
            let target = TargetConfig::from_object(&input).unwrap();
            let output = compose_objects(&target, &[&input, &input]).unwrap();
            let file = object::File::parse(output.as_slice()).unwrap();
            for section in file
                .sections()
                .filter(|section| section.name().unwrap() == "__data")
            {
                let (_, relocation) = section.relocations().next().unwrap();
                let object::RelocationTarget::Symbol(index) = relocation.target() else {
                    panic!("外部引用应保留符号身份")
                };
                assert_eq!(
                    file.symbol_by_index(index).unwrap().name().unwrap(),
                    "ltmp0"
                );
                assert_eq!(
                    section.data().unwrap()[..4],
                    if endian == Endianness::Little {
                        3u32.to_le_bytes()
                    } else {
                        3u32.to_be_bytes()
                    }
                );
            }
        }
    }
}

#[test]
fn invalid_scope_addresses_and_lengths_fail_before_weak_selection() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let base = raw::base::fixture(endian, is_64, false);
            for (records, expected) in [
                (vec![entry("", 0x24, 0, 0, 1)], "orphan"),
                (vec![entry("", 0x4e, 1, 0, 0)], "orphan"),
                (vec![entry("", 0xe0, 0, 0, 0)], "orphan"),
                (vec![entry("header.h", 0x82, 0, 0, 7)], "unclosed"),
                (vec![entry("", 0xa2, 0, 0, 0)], "orphan"),
                (vec![entry("unknown", 0xf0, 0, 0, 0)], "unsupported"),
                (
                    vec![
                        entry("function:F1", 0x24, 1, 0, 0),
                        entry("", 0x24, 0, 0, 17),
                    ],
                    "length exceeds",
                ),
                (
                    vec![
                        entry("function:F1", 0x24, 1, 0, 0),
                        entry("", 0x44, 1, 1, 3),
                        entry("", 0x24, 0, 0, 2),
                    ],
                    "exceeds function",
                ),
                (vec![entry("function:F1", 0x24, 1, 0, 25)], "no section"),
                (
                    vec![
                        entry("function:F1", 0x24, 1, 0, 0),
                        entry("", 0xc0, 0, 1, 1),
                        entry("", 0xe0, 0, 2, 2),
                    ],
                    "lexical scope",
                ),
            ] {
                let input = raw::insert(&base.bytes, &records);
                let before = input.clone();
                let target = TargetConfig::from_object(&input).unwrap();
                let error = compose_objects(&target, &[&input]).unwrap_err().to_string();
                assert!(error.contains(expected), "{error}");
                assert_eq!(input, before);
            }
        }
    }
}

#[test]
fn global_debug_names_require_an_unambiguous_link_symbol_on_recomposition() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let base = raw::base::fixture(endian, is_64, false);
            let input = raw::insert(
                &base.bytes,
                &[entry("payload", 0x20, 0, 9, 0), entry("", 0xfe, 0, 0, 8)],
            );
            let target = TargetConfig::from_object(&input).unwrap();
            let output = compose_objects(&target, &[&input]).unwrap();
            let again = compose_objects(&target, &[&output]).unwrap();
            assert_eq!(debug(&again), debug(&output));
            let before = input.clone();
            let error = compose_objects(&target, &[&input, &input])
                .unwrap_err()
                .to_string();
            assert!(error.contains("ambiguous Mach-O STAB global"), "{error}");
            assert_eq!(input, before);
        }
    }
}

#[test]
fn unit_end_markers_and_one_past_section_addresses_recompose_stably() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let base = raw::base::fixture(endian, is_64, false);
            for end in [
                entry("", 0x64, 0, 0, 0),
                entry("", 0x64, 1, 0, 0),
                entry("", 0x64, 1, 0, 16),
            ] {
                let expected = vec![
                    entry("source.rs", 0x64, 1, 0, 0),
                    entry("func:F1", 0x24, 0xfe, 0, 0),
                    entry("static:S1", 0x26, 2, 0, 16),
                    entry("", 0xfe, 0, 0, 8),
                    entry("", 0x24, 0, 0, 16),
                    end.clone(),
                ];
                let input = raw::insert(&base.bytes, &expected);
                let target = TargetConfig::from_object(&input).unwrap();
                let output = compose_objects(&target, &[&input, &input]).unwrap();
                let file = object::File::parse(output.as_slice()).unwrap();
                let sections: Vec<_> = file.sections().collect();
                let entries = debug(&output);
                for (unit, records) in entries.chunks_exact(expected.len()).enumerate() {
                    assert_eq!(
                        records[1].other, 0xfe,
                        "FUN 的 other 是开始标记，不是段序号"
                    );
                    assert_eq!(records[3], expected[3], "长度附属项不能继承静态变量的段号");
                    let mut wanted = end.clone();
                    if end.value != 0 {
                        wanted.value = sections[unit * 2].address() + 16;
                        wanted.other = sections[unit * 2].index().0 as u8;
                    }
                    assert_eq!(records[5], wanted);
                }
                let again = compose_objects(&target, &[&output]).unwrap();
                assert_eq!(debug(&again), entries);
            }
        }
    }
}

#[test]
fn external_relocation_cannot_use_a_debug_record_as_a_link_symbol() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let base = raw::base::fixture(endian, is_64, false);
            let mut input = raw::insert(&base.bytes, &[entry("type:t1", 0x80, 0, 0, 0)]);
            raw::base::word(
                &mut input,
                base.relocations + 4,
                if endian == Endianness::Little {
                    (2 << 25) | (1 << 27)
                } else {
                    (2 << 5) | (1 << 4)
                },
                endian,
            );
            let before = input.clone();
            let target = TargetConfig::from_object(&input).unwrap();
            assert!(
                compose_objects(&target, &[&input])
                    .unwrap_err()
                    .to_string()
                    .contains("targets STAB")
            );
            assert_eq!(input, before);
        }
    }
}

#[test]
fn old_functions_without_end_records_keep_separate_scopes() {
    for endian in [Endianness::Little, Endianness::Big] {
        for is_64 in [false, true] {
            let base = raw::base::fixture(endian, is_64, false);
            let expected = vec![
                entry("first:F1", 0x24, 1, 0, 0),
                entry("", 0x44, 1, 17, 1),
                entry("second:F1", 0x24, 1, 0, 4),
                entry("", 0x44, 1, 23, 5),
                entry("", 0x64, 1, 0, 0),
            ];
            let input = raw::insert(&base.bytes, &expected);
            let target = TargetConfig::from_object(&input).unwrap();
            let output = compose_objects(&target, &[&input]).unwrap();
            assert_eq!(debug(&output), expected);
            let again = compose_objects(&target, &[&output]).unwrap();
            assert_eq!(debug(&again), expected);
        }
    }
}

#[test]
fn native_weak_definitions_drop_losing_debug_scopes_and_indirect_references_still_link() {
    for (arch, triple, leaf, width, pointers) in [
        ("x86_64", "x86_64-apple-macosx11.0.0", "retq", 1, ".quad"),
        ("arm64", "arm64-apple-macosx11.0.0", "ret", 4, ".quad"),
    ] {
        let root = tools::directory(&format!("stabs-{arch}"));
        let mut objects = Vec::new();
        for tag in ["first", "second"] {
            let input = tools::assemble(
                &root,
                triple,
                tag,
                &format!(
                    ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _keep_{tag}\n_keep_{tag}:\n{leaf}\n.p2align 4\n.globl _weak\n.weak_definition _weak\n_weak:\n{leaf}\n.p2align 4\n.globl _tail_{tag}\n_tail_{tag}:\n{leaf}\n.data\n.globl _data_{tag}\n_data_{tag}:\n{pointers} 7\n.section __DATA,__nl_symbol_ptr,non_lazy_symbol_pointers\n.indirect_symbol _missing\n{pointers} 0\n"
                ),
            );
            let file = object::File::parse(input.as_slice()).unwrap();
            let function = file.symbol_by_name("_weak").unwrap();
            let start = function.address();
            let section = function.section_index().unwrap().0 as u8;
            let data = file.symbol_by_name(&format!("_data_{tag}")).unwrap();
            let records = vec![
                entry(tag, 0x64, section, 0, start),
                entry("", 0x2e, section, 0, start),
                entry(&format!("{tag}:F1"), 0x24, 1, 0, start),
                entry("", 0x44, section, 17, start),
                entry("shared.h", 0x82, 0, 0, 0x777),
                entry("field:1", 0x60, 0, 0, 4),
                entry(&format!("ns::{tag}:t(1,1)=r(1,1);0;7;"), 0x80, 0, 0, 0),
                entry("", 0xa2, 0, 0, 0),
                entry(
                    &format!("data_{tag}:S1"),
                    0x26,
                    data.section_index().unwrap().0 as u8,
                    0,
                    data.address(),
                ),
                entry(&format!("data_{tag}:G1"), 0x20, 0, 0, 0),
                entry("", 0xfe, 0, 0, 8),
                entry("", 0x24, 0, 0, width),
                entry("", 0x4e, section, 0, start + width),
                entry("", 0x64, 0, 0, 0),
            ];
            objects.push(raw::insert(&input, &records));
        }
        let target = TargetConfig::from_object(&objects[0]).unwrap();
        let mut invalid = objects[0].clone();
        raw::reference_first_stab_from_indirect(&mut invalid);
        let before = invalid.clone();
        assert!(
            compose_objects(&target, &[&invalid])
                .unwrap_err()
                .to_string()
                .contains("targets STAB")
        );
        assert_eq!(invalid, before);
        // 第一份对象获胜也不能掩盖第二份被淘汰函数中超出范围的行号。
        let base = std::fs::read(root.join("second.o")).unwrap();
        let file = object::File::parse(base.as_slice()).unwrap();
        let weak = file.symbol_by_name("_weak").unwrap();
        let bad = raw::insert(
            &base,
            &[
                entry("second:F1", 0x24, 1, 0, weak.address()),
                entry(
                    "",
                    0x44,
                    weak.section_index().unwrap().0 as u8,
                    99,
                    weak.address() + width + 1,
                ),
                entry("", 0x24, 0, 0, width),
            ],
        );
        assert!(
            compose_objects(&target, &[&objects[0], &bad])
                .unwrap_err()
                .to_string()
                .contains("exceeds function")
        );
        for reverse in [false, true] {
            let (inputs, winner) = if reverse {
                ([objects[1].as_slice(), objects[0].as_slice()], "second:F1")
            } else {
                ([objects[0].as_slice(), objects[1].as_slice()], "first:F1")
            };
            let output = compose_objects(&target, &inputs).unwrap();
            let file = object::File::parse(output.as_slice()).unwrap();
            let start = file.symbol_by_name("_weak").unwrap().address();
            let entries = debug(&output);
            let functions: Vec<_> = entries
                .iter()
                .filter(|entry| entry.typ == 0x24 && !entry.name.is_empty())
                .collect();
            assert_eq!(functions.len(), 1);
            assert_eq!(functions[0].name, winner);
            assert_eq!(functions[0].value, start);
            assert_eq!(
                entries.iter().filter(|entry| entry.typ == 0x26).count(),
                2,
                "另一 atom 中的静态数据目录不能随弱函数一起淘汰"
            );
            assert_eq!(
                entries
                    .iter()
                    .filter(|entry| entry.name.contains(":t("))
                    .count(),
                2,
                "header 类型定义必须在弱函数淘汰后保留，其他单元仍可引用它们"
            );
            assert_eq!(entries.iter().filter(|entry| entry.typ == 0x82).count(), 2);
            assert_eq!(entries.iter().filter(|entry| entry.typ == 0xa2).count(), 2);
            assert_eq!(
                entries.iter().filter(|entry| entry.typ == 0x60).count(),
                2,
                "结构成员是类型目录，偏移不能被当成函数地址或随函数淘汰"
            );
            assert_eq!(
                entries
                    .iter()
                    .find(|entry| entry.typ == 0x4e)
                    .unwrap()
                    .value,
                start
            );
            assert_eq!(raw::indirect_names(&output), vec!["_missing", "_missing"]);
            let again = compose_objects(&target, &[&output]).unwrap();
            assert_eq!(debug(&again), debug(&output));
            std::fs::write(root.join("composed.o"), &output).unwrap();
            tools::assemble(
                &root,
                triple,
                "provider",
                &format!(
                    ".build_version macos,11,0\n.text\n.globl _caller\n_caller:\n.globl _missing\n_missing:\n{leaf}\n"
                ),
            );
            let native = tools::linked(
                &root,
                arch,
                &format!("image-{reverse}"),
                &["composed.o", "provider.o"],
            );
            let file = object::File::parse(native.as_slice()).unwrap();
            assert_ne!(tools::address(&file, "_weak"), 0);
        }
    }
}

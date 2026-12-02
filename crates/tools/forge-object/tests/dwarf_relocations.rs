//! 通过 object 的独立 reader 验证目标重定位和显式/隐式 addend，不执行异构代码。
use forge_codegen::CompiledFunction;
#[path = "common/target.rs"]
mod target_fixture;
use forge_object::{DebugRelocation, DebugSection, ObjectWriter, TargetConfig};
use object::{Object, ObjectSection, ObjectSymbol};

fn function(target: &TargetConfig, size: usize) -> CompiledFunction {
    CompiledFunction {
        target: target_fixture::target(target),
        alignment: 1,
        code: vec![0; size],
        code_size: size,
        relocations: vec![],
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    }
}

#[test]
fn debug_addresses_use_target_relocations_and_preserve_addends() {
    for (target, width) in [
        (
            (
                object::BinaryFormat::Coff,
                object::Architecture::I386,
                object::Endianness::Little,
            ),
            4,
        ),
        (
            (
                object::BinaryFormat::Coff,
                object::Architecture::X86_64,
                object::Endianness::Little,
            ),
            8,
        ),
        (
            (
                object::BinaryFormat::Coff,
                object::Architecture::Aarch64,
                object::Endianness::Little,
            ),
            8,
        ),
        (
            (
                object::BinaryFormat::Elf,
                object::Architecture::I386,
                object::Endianness::Little,
            ),
            4,
        ),
        (
            (
                object::BinaryFormat::Elf,
                object::Architecture::Arm,
                object::Endianness::Little,
            ),
            4,
        ),
        (
            (
                object::BinaryFormat::Elf,
                object::Architecture::Arm,
                object::Endianness::Big,
            ),
            4,
        ),
        (
            (
                object::BinaryFormat::Elf,
                object::Architecture::Riscv32,
                object::Endianness::Little,
            ),
            4,
        ),
        (
            (
                object::BinaryFormat::Elf,
                object::Architecture::Aarch64,
                object::Endianness::Little,
            ),
            8,
        ),
    ] {
        let config = TargetConfig::new(target.0, target.1, target.2).unwrap();
        let mut writer = ObjectWriter::new(&config).unwrap();
        let body = function(&config, 37);
        writer.add_function("probe", &body).unwrap();
        let little = target.2 == object::Endianness::Little;
        let mut data = vec![0x7e; 3];
        data.resize(3 + width, 0);
        data.push(0xa7);
        writer
            .add_dwarf(&[DebugSection {
                name: ".debug_line".into(),
                data,
                relocations: vec![DebugRelocation::address(3, width as u8, "probe", 17)],
            }])
            .unwrap();
        let bytes = writer.write_to_vec().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let section = file.section_by_name(".debug_line").unwrap();
        let relocs: Vec<_> = section.relocations().collect();
        assert_eq!(relocs.len(), 1, "{target:?}");
        let (offset, reloc) = &relocs[0];
        assert_eq!(*offset, 3);
        assert_eq!(reloc.size(), width as u8 * 8, "{target:?}");
        assert_eq!(reloc.kind(), object::RelocationKind::Absolute);
        let data = section.data().unwrap();
        assert_eq!(&data[..3], &[0x7e; 3]);
        assert_eq!(data[3 + width], 0xa7);
        let encoded = &data[3..3 + width];
        let implicit = if little {
            encoded
                .iter()
                .rev()
                .fold(0u64, |n, b| (n << 8) | u64::from(*b))
        } else {
            encoded.iter().fold(0u64, |n, b| (n << 8) | u64::from(*b))
        };
        assert_eq!(reloc.addend() + implicit as i64, 17, "{target:?}");
        if !reloc.has_implicit_addend() {
            assert_eq!(implicit, 0, "{target:?}");
        }
    }
}

#[test]
fn actual_text_span_includes_padding_and_invalid_addresses_are_rejected() {
    let config = TargetConfig::new(
        object::BinaryFormat::Elf,
        object::Architecture::I386,
        object::Endianness::Little,
    )
    .unwrap();
    let mut writer = ObjectWriter::new(&config).unwrap();
    writer.add_function("a", &function(&config, 3)).unwrap();
    let mut aligned = function(&config, 5);
    // 非法入口对齐不能发布定义；同名修正后的产物可以重试。
    for alignment in [0, 13] {
        aligned.alignment = alignment;
        assert!(writer.add_function("b", &aligned).is_err());
    }
    aligned.alignment = 32;
    writer.add_function("b", &aligned).unwrap();
    let bytes = writer.write_to_vec().unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(
        file.symbols()
            .find(|s| s.name() == Ok("b"))
            .unwrap()
            .address(),
        32
    );
    assert_eq!(file.section_by_name(".text").unwrap().align(), 32);
    assert_eq!(
        writer.text_span_from("a").unwrap(),
        file.section_by_name(".text").unwrap().size()
    );
    assert_eq!(writer.text_span_from("b").unwrap(), 5);
    assert!(writer.text_span_from("absent").is_err());
    for off in [6, usize::MAX] {
        assert!(
            writer
                .add_dwarf(&[DebugSection {
                    name: ".debug_info".into(),
                    data: vec![0; 8],
                    relocations: vec![DebugRelocation::address(off, 4, "a", 0)]
                }])
                .is_err()
        );
    }
    assert!(
        writer
            .add_dwarf(&[DebugSection {
                name: ".debug_info".into(),
                data: vec![0; 8],
                relocations: vec![DebugRelocation::address(0, 3, "a", 0)]
            }])
            .is_err()
    );
}

#[test]
fn section_offsets_are_local_and_keep_dwarf_width_after_composition() {
    for target in [
        (
            object::BinaryFormat::Coff,
            object::Architecture::I386,
            object::Endianness::Little,
        ),
        (
            object::BinaryFormat::Coff,
            object::Architecture::X86_64,
            object::Endianness::Little,
        ),
        (
            object::BinaryFormat::Coff,
            object::Architecture::Aarch64,
            object::Endianness::Little,
        ),
        (
            object::BinaryFormat::Elf,
            object::Architecture::I386,
            object::Endianness::Little,
        ),
        (
            object::BinaryFormat::Elf,
            object::Architecture::Arm,
            object::Endianness::Little,
        ),
        (
            object::BinaryFormat::Elf,
            object::Architecture::Arm,
            object::Endianness::Big,
        ),
        (
            object::BinaryFormat::Elf,
            object::Architecture::Riscv32,
            object::Endianness::Little,
        ),
        (
            object::BinaryFormat::Elf,
            object::Architecture::Aarch64,
            object::Endianness::Little,
        ),
    ] {
        let config = TargetConfig::new(target.0, target.1, target.2).unwrap();
        let make = |marker: u8| {
            let mut writer = ObjectWriter::new(&config).unwrap();
            writer
                .add_dwarf(&[
                    DebugSection {
                        name: ".debug_info".into(),
                        data: vec![0; 4],
                        relocations: vec![DebugRelocation::section_offset(
                            0,
                            4,
                            ".debug_abbrev",
                            7,
                        )],
                    },
                    DebugSection {
                        name: ".debug_abbrev".into(),
                        data: vec![marker; 11],
                        relocations: vec![],
                    },
                ])
                .unwrap();
            writer.write_to_vec().unwrap()
        };
        let first = make(0x19);
        let second = make(0x27);
        let combined = forge_object::compose_objects(&config, &[&first, &second]).unwrap();
        let file = object::File::parse(combined.as_slice()).unwrap();
        let mut markers = Vec::new();
        for section in file.sections().filter(|s| s.name() == Ok(".debug_info")) {
            let (offset, reloc) = section.relocations().next().unwrap();
            assert_eq!(offset, 0);
            assert_eq!(reloc.size(), 32, "{target:?}");
            assert_eq!(
                reloc.kind(),
                if file.format() == object::BinaryFormat::Coff {
                    object::RelocationKind::SectionOffset
                } else {
                    object::RelocationKind::Absolute
                }
            );
            let target = match reloc.target() {
                object::RelocationTarget::Symbol(id) => {
                    file.symbol_by_index(id).unwrap().section_index().unwrap()
                }
                object::RelocationTarget::Section(id) => id,
                other => panic!("invalid section reference {other:?}"),
            };
            let dest = file.section_by_index(target).unwrap();
            assert_eq!(dest.name().unwrap(), ".debug_abbrev");
            markers.push(dest.data().unwrap()[0]);
            let raw: [u8; 4] = section.data().unwrap().try_into().unwrap();
            let implicit = if file.is_little_endian() {
                u32::from_le_bytes(raw)
            } else {
                u32::from_be_bytes(raw)
            };
            assert_eq!(reloc.addend() + i64::from(implicit), 7);
        }
        assert_eq!(
            markers,
            [0x19, 0x27],
            "each CU must refer to its own section: {target:?}"
        );
    }
}

#[test]
fn invalid_debug_references_are_rejected_before_mutating_the_object() {
    let config = TargetConfig::new(
        object::BinaryFormat::Elf,
        object::Architecture::I386,
        object::Endianness::Little,
    )
    .unwrap();
    let mut writer = ObjectWriter::new(&config).unwrap();
    writer.add_function("probe", &function(&config, 3)).unwrap();
    let before = writer.write_to_vec().unwrap();
    for reloc in [
        DebugRelocation::address(0, 4, "missing", 0),
        DebugRelocation::section_offset(0, 4, ".absent", 0),
        DebugRelocation::address(usize::MAX, 4, "probe", 0),
        DebugRelocation::address(0, 4, "probe", -1),
        DebugRelocation::address(0, 4, "probe", 1i64 << 32),
    ] {
        assert!(
            writer
                .add_dwarf(&[DebugSection {
                    name: ".debug_info".into(),
                    data: vec![0; 4],
                    relocations: vec![reloc]
                }])
                .is_err()
        );
        assert_eq!(writer.write_to_vec().unwrap(), before);
    }
    for (data, relocs) in [
        (vec![1; 4], vec![DebugRelocation::address(0, 4, "probe", 0)]),
        (
            vec![0; 8],
            vec![
                DebugRelocation::address(0, 4, "probe", 0),
                DebugRelocation::address(3, 4, "probe", 0),
            ],
        ),
    ] {
        assert!(
            writer
                .add_dwarf(&[DebugSection {
                    name: ".debug_info".into(),
                    data,
                    relocations: relocs
                }])
                .is_err()
        );
        assert_eq!(writer.write_to_vec().unwrap(), before);
    }
}

#[test]
fn macho_debug_section_names_and_references_use_dwarf_segment() {
    for target in [
        (
            object::BinaryFormat::MachO,
            object::Architecture::X86_64,
            object::Endianness::Little,
        ),
        (
            object::BinaryFormat::MachO,
            object::Architecture::Aarch64,
            object::Endianness::Little,
        ),
    ] {
        let config = TargetConfig::new(target.0, target.1, target.2).unwrap();
        let mut writer = ObjectWriter::new(&config).unwrap();
        writer
            .add_dwarf(&[
                DebugSection {
                    name: ".debug_info".into(),
                    data: vec![0; 4],
                    relocations: vec![DebugRelocation::section_offset(0, 4, ".debug_abbrev", 0)],
                },
                DebugSection {
                    name: ".debug_abbrev".into(),
                    data: vec![0],
                    relocations: vec![],
                },
            ])
            .unwrap();
        let bytes = writer.write_to_vec().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let section = file.section_by_name("__debug_info").unwrap();
        assert_eq!(section.segment_name().unwrap(), Some("__DWARF"));
        let (_, reloc) = section.relocations().next().unwrap();
        assert_eq!(reloc.size(), 32);
        assert_eq!(reloc.kind(), object::RelocationKind::Absolute);
    }
}

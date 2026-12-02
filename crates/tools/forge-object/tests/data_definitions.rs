use forge_codegen::CompiledFunction;
#[path = "common/target.rs"]
mod target_fixture;
use forge_object::{ObjectWriter, TargetConfig};
use object::{Object, ObjectSection, ObjectSymbol};

fn pointer(bits: u32, name: &str, addend: i64) -> forge_ir::DataExpression {
    use forge_ir::{DataBinaryOp, DataExpression, DataExpressionKind};
    DataExpression {
        bits,
        kind: DataExpressionKind::Binary {
            op: DataBinaryOp::Add,
            lhs: Box::new(DataExpression {
                bits,
                kind: DataExpressionKind::Symbol {
                    name: name.into(),
                    addr_space: 0,
                },
            }),
            rhs: Box::new(DataExpression::integer(bits, addend)),
        },
    }
}

#[test]
fn readonly_pointers_use_target_relocations_and_permissions() {
    for (target, width, expected) in [
        (
            (
                object::BinaryFormat::Coff,
                object::Architecture::I386,
                object::Endianness::Little,
            ),
            4,
            object::RelocationFlags::Coff {
                typ: object::pe::IMAGE_REL_I386_DIR32,
            },
        ),
        (
            (
                object::BinaryFormat::Coff,
                object::Architecture::X86_64,
                object::Endianness::Little,
            ),
            8,
            object::RelocationFlags::Coff {
                typ: object::pe::IMAGE_REL_AMD64_ADDR64,
            },
        ),
        (
            (
                object::BinaryFormat::Coff,
                object::Architecture::Aarch64,
                object::Endianness::Little,
            ),
            8,
            object::RelocationFlags::Coff {
                typ: object::pe::IMAGE_REL_ARM64_ADDR64,
            },
        ),
        (
            (
                object::BinaryFormat::Elf,
                object::Architecture::I386,
                object::Endianness::Little,
            ),
            4,
            object::RelocationFlags::Elf {
                r_type: object::elf::R_386_32,
            },
        ),
        (
            (
                object::BinaryFormat::Elf,
                object::Architecture::Arm,
                object::Endianness::Little,
            ),
            4,
            object::RelocationFlags::Elf {
                r_type: object::elf::R_ARM_ABS32,
            },
        ),
        (
            (
                object::BinaryFormat::Elf,
                object::Architecture::Arm,
                object::Endianness::Big,
            ),
            4,
            object::RelocationFlags::Elf {
                r_type: object::elf::R_ARM_ABS32,
            },
        ),
        (
            (
                object::BinaryFormat::Elf,
                object::Architecture::Riscv32,
                object::Endianness::Little,
            ),
            4,
            object::RelocationFlags::Elf {
                r_type: object::elf::R_RISCV_32,
            },
        ),
        (
            (
                object::BinaryFormat::Elf,
                object::Architecture::Aarch64,
                object::Endianness::Little,
            ),
            8,
            object::RelocationFlags::Elf {
                r_type: object::elf::R_AARCH64_ABS64,
            },
        ),
    ] {
        for addend in [-7i64, 0, 13] {
            let config = TargetConfig::new(target.0, target.1, target.2).unwrap();
            let mut writer = ObjectWriter::new(&config).unwrap();
            writer
                .add_rodata_with_relocs(
                    "pointer",
                    &vec![0xFF; width],
                    &[forge_ir::DataRelocation {
                        offset: 0,
                        value: pointer(width as u32 * 8, "target", addend),
                    }],
                    width as u64,
                )
                .unwrap();
            // 先引用后定义：只能有一个符号，不能留下同名 UNDEF。
            writer.add_rodata("target", &[73; 32], 1).unwrap();
            let bytes = writer.write_to_vec().unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            let symbol = file
                .symbols()
                .find(|s| {
                    s.name()
                        .is_ok_and(|name| name.trim_start_matches('_') == "pointer")
                })
                .unwrap();
            let section = file
                .section_by_index(symbol.section_index().unwrap())
                .unwrap();
            if target.0 == object::BinaryFormat::Elf {
                // ELF 在装载时先允许修正指针；链接器以段名收集 GNU_RELRO，
                // 装载器随后撤销写权限。对象读取器只按标志分类，不保留写入器的语义枚举。
                assert_eq!(section.name().unwrap(), ".data.rel.ro");
                assert_eq!(section.kind(), object::SectionKind::Data);
                assert_eq!(
                    section.flags(),
                    object::SectionFlags::Elf {
                        sh_type: object::elf::SHT_PROGBITS,
                        sh_flags: object::elf::SHF_ALLOC | object::elf::SHF_WRITE,
                    }
                );
                let constants = file.section_by_name(".rodata").unwrap();
                assert_eq!(constants.kind(), object::SectionKind::ReadOnlyData);
                assert_eq!(
                    constants.flags(),
                    object::SectionFlags::Elf {
                        sh_type: object::elf::SHT_PROGBITS,
                        sh_flags: object::elf::SHF_ALLOC,
                    }
                );
            } else {
                assert_eq!(section.name().unwrap(), ".rdata");
                assert_eq!(section.kind(), object::SectionKind::ReadOnlyData);
                assert_eq!(
                    section.flags(),
                    object::SectionFlags::Coff {
                        characteristics: object::pe::IMAGE_SCN_CNT_INITIALIZED_DATA
                            | object::pe::IMAGE_SCN_MEM_READ
                            | if width == 4 {
                                object::pe::IMAGE_SCN_ALIGN_4BYTES
                            } else {
                                object::pe::IMAGE_SCN_ALIGN_8BYTES
                            },
                    }
                );
            }
            let relocs: Vec<_> = section.relocations().collect();
            assert_eq!(relocs.len(), 1);
            let (offset, reloc) = &relocs[0];
            assert_eq!(*offset, symbol.address());
            assert_eq!(reloc.flags(), expected, "{target:?}");
            let encoded = &section.data().unwrap()[*offset as usize..*offset as usize + width];
            let implicit = match (width, file.is_little_endian()) {
                (4, true) => i64::from(i32::from_le_bytes(encoded.try_into().unwrap())),
                (4, false) => i64::from(i32::from_be_bytes(encoded.try_into().unwrap())),
                (_, true) => i64::from_le_bytes(encoded.try_into().unwrap()),
                (_, false) => i64::from_be_bytes(encoded.try_into().unwrap()),
            };
            assert_eq!(reloc.addend() + implicit, addend, "{target:?}");
            let targets: Vec<_> = file
                .symbols()
                .filter(|s| {
                    s.name()
                        .is_ok_and(|name| name.trim_start_matches('_') == "target")
                })
                .collect();
            assert_eq!(targets.len(), 1);
            assert!(targets[0].is_definition());
        }
    }
}

fn define(
    writer: &mut ObjectWriter<'_>,
    target: &TargetConfig,
    name: &str,
    kind: u8,
) -> Result<(), forge_ir::IrError> {
    match kind {
        0 => writer.add_data(name, &[1; 8], 8),
        1 => writer.add_rodata(name, &[2; 8], 8),
        _ => writer.add_function(
            name,
            &CompiledFunction {
                target: target_fixture::target(target),
                alignment: 1,
                code: vec![0xC3],
                relocations: vec![],
                code_size: 1,
                line_entries: vec![],
                cfi: None,
                stack_objects: Vec::new(),
            },
        ),
    }
}

#[test]
fn definitions_are_unique_and_invalid_requests_do_not_change_bytes() {
    let config = TargetConfig::new(
        object::BinaryFormat::Coff,
        object::Architecture::X86_64,
        object::Endianness::Little,
    )
    .unwrap();
    for first in 0..3 {
        for second in 0..3 {
            let mut writer = ObjectWriter::new(&config).unwrap();
            define(&mut writer, &config, "same", first).unwrap();
            let before = writer.write_to_vec().unwrap();
            assert!(
                define(&mut writer, &config, "same", second)
                    .unwrap_err()
                    .to_string()
                    .contains("duplicate")
            );
            assert_eq!(writer.write_to_vec().unwrap(), before);
            for (offset, width) in [(1, 8), (usize::MAX, 4), (0, 0), (0, 3), (0, 16)] {
                assert!(
                    writer
                        .add_rodata_with_relocs(
                            "bad",
                            &[0; 8],
                            &[forge_ir::DataRelocation {
                                offset: offset as u64,
                                value: pointer(width * 8, "new_import", 0),
                            }],
                            8
                        )
                        .is_err()
                );
                assert_eq!(writer.write_to_vec().unwrap(), before);
            }
        }
    }
}

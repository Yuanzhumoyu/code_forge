//! 独立对象解析验证局部标签与 addend；覆盖 32 位、64 位和大端 ELF。
use forge_codegen::{CompiledFunction, RelocKind, Relocation, SymbolRef};
#[path = "common/target.rs"]
mod target_fixture;
use forge_object::{ObjectWriter, TargetConfig};
use object::{Object, ObjectSection, ObjectSymbol};

#[test]
fn runtime_identity_exports_as_an_unresolved_symbol_without_process_addresses() {
    for (arch, width, endian) in [
        (object::Architecture::I386, 4, object::Endianness::Little),
        (object::Architecture::X86_64, 8, object::Endianness::Little),
        (object::Architecture::Arm, 4, object::Endianness::Big),
    ] {
        let config = TargetConfig::new(object::BinaryFormat::Elf, arch, endian).unwrap();
        let function = CompiledFunction {
            target: target_fixture::target(&config),
            alignment: 1,
            code: vec![0; width],
            code_size: width,
            relocations: vec![Relocation {
                offset: 0,
                kind: RelocKind::absolute(width as u32),
                endian: if endian == object::Endianness::Little {
                    forge_ir::Endianness::Little
                } else {
                    forge_ir::Endianness::Big
                },
                reloc: Default::default(),
                symbol: SymbolRef::Runtime("external_runtime".into()),
                addend: 0,
            }],
            line_entries: vec![],
            cfi: None,
            stack_objects: vec![],
        };
        let mut writer = ObjectWriter::new(&config).unwrap();
        writer.add_function("entry", &function).unwrap();
        let bytes = writer.write_to_vec().unwrap();
        let object = object::read::File::parse(bytes.as_slice()).unwrap();
        let runtime = object
            .symbols()
            .find(|s| s.name().ok() == Some("external_runtime"))
            .unwrap();
        assert!(runtime.is_undefined());
        assert!(
            object
                .section_by_name(".text")
                .unwrap()
                .relocations()
                .any(|(_, r)| r.target() == object::RelocationTarget::Symbol(runtime.index()))
        );
    }
}

#[test]
fn local_code_offsets_use_local_section_anchors() {
    for (target, width) in [
        (
            (
                object::BinaryFormat::Coff,
                object::Architecture::I386,
                object::Endianness::Little,
            ),
            4usize,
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
    ] {
        for addend in [-3, 0, 257] {
            let config = TargetConfig::new(target.0, target.1, target.2).unwrap();
            let mut writer = ObjectWriter::new(&config).unwrap();
            let prefix = CompiledFunction {
                target: target_fixture::target(&config),
                alignment: 1,
                code: vec![0; 5],
                code_size: 5,
                relocations: vec![],
                line_entries: vec![],
                cfi: None,
                stack_objects: vec![],
            };
            writer.add_function("prefix", &prefix).unwrap();
            let mut function = CompiledFunction {
                target: target_fixture::target(&config),
                alignment: 1,
                code: vec![0xff; width + 3],
                code_size: width + 3,
                relocations: vec![Relocation {
                    endian: if target.2 == object::Endianness::Little {
                        forge_ir::Endianness::Little
                    } else {
                        forge_ir::Endianness::Big
                    },
                    offset: 0,
                    kind: RelocKind::absolute(width as u32),
                    reloc: Default::default(),
                    symbol: SymbolRef::CodeOffset((width + 3) as u64),
                    addend,
                }],
                line_entries: vec![],
                cfi: None,
                stack_objects: vec![],
            };
            // 先验证非法标签不会提前发布函数定义，随后可以用同名合法产物重试。
            function.relocations[0].symbol = SymbolRef::CodeOffset(u64::MAX);
            assert!(writer.add_function("local", &function).is_err());
            function.relocations[0].symbol = SymbolRef::CodeOffset((width + 3) as u64);
            writer.add_function("local", &function).unwrap();
            let bytes = writer.write_to_vec().unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            let symbol = file
                .symbols()
                .find(|s| s.name().is_ok_and(|s| s.trim_start_matches('_') == "local"))
                .unwrap();
            let section = file
                .section_by_index(symbol.section_index().unwrap())
                .unwrap();
            let (offset, reloc) = section.relocations().next().unwrap();
            assert_eq!(offset, symbol.address());
            let field = &section.data().unwrap()[offset as usize..offset as usize + width];
            let implicit = match (width, file.is_little_endian()) {
                (4, true) => i64::from(i32::from_le_bytes(field.try_into().unwrap())),
                (4, false) => i64::from(i32::from_be_bytes(field.try_into().unwrap())),
                (_, true) => i64::from_le_bytes(field.try_into().unwrap()),
                (_, false) => i64::from_be_bytes(field.try_into().unwrap()),
            };
            assert_eq!(
                reloc.addend() + implicit,
                symbol.address() as i64 + width as i64 + 3 + addend,
                "{target:?}"
            );
            let object::RelocationTarget::Symbol(id) = reloc.target() else {
                panic!("section anchor")
            };
            let anchor = file.symbol_by_index(id).unwrap();
            assert!(anchor.is_local());
            assert_eq!(anchor.kind(), object::SymbolKind::Section);
            assert_eq!(anchor.section_index(), symbol.section_index());
        }
    }
}

#[test]
fn named_and_generic_relative_records_share_one_addend_equation() {
    use forge_abi_model::{LinkFormat, LinkReloc, LinkRelocTable};
    for (target, format, rtype) in [
        (
            (
                object::BinaryFormat::Coff,
                object::Architecture::I386,
                object::Endianness::Little,
            ),
            LinkFormat::Coff,
            u32::from(object::pe::IMAGE_REL_I386_REL32.0),
        ),
        (
            (
                object::BinaryFormat::Coff,
                object::Architecture::X86_64,
                object::Endianness::Little,
            ),
            LinkFormat::Coff,
            u32::from(object::pe::IMAGE_REL_AMD64_REL32.0),
        ),
        (
            (
                object::BinaryFormat::Elf,
                object::Architecture::I386,
                object::Endianness::Little,
            ),
            LinkFormat::Elf,
            object::elf::R_386_PC32.0,
        ),
        (
            (
                object::BinaryFormat::Elf,
                object::Architecture::X86_64,
                object::Endianness::Little,
            ),
            LinkFormat::Elf,
            object::elf::R_X86_64_PC32.0,
        ),
    ] {
        for named in [false, true] {
            for addend in [-7, 0, 257] {
                let config = TargetConfig::new(target.0, target.1, target.2).unwrap();
                let table = LinkRelocTable::new(vec![LinkReloc {
                    format,
                    name: "relative".into(),
                    encoding: forge_abi_model::LinkEncoding::Native {
                        rtype,
                        clear_bits: vec![forge_abi_model::LinkBitRange {
                            start: 0,
                            width: 32,
                        }],
                    },
                }]);
                let mut writer = ObjectWriter::new(&config).unwrap().with_link_table(table);
                let function = CompiledFunction {
                    target: target_fixture::target(&config),
                    alignment: 1,
                    code: vec![0xff; 4],
                    code_size: 4,
                    relocations: vec![Relocation {
                        endian: if target.2 == object::Endianness::Little {
                            forge_ir::Endianness::Little
                        } else {
                            forge_ir::Endianness::Big
                        },
                        offset: 0,
                        kind: RelocKind::relative(4, -4),
                        reloc: if named {
                            "relative".into()
                        } else {
                            Default::default()
                        },
                        symbol: SymbolRef::named("external"),
                        addend,
                    }],
                    line_entries: vec![],
                    cfi: None,
                    stack_objects: vec![],
                };
                writer.add_function("caller", &function).unwrap();
                let bytes = writer.write_to_vec().unwrap();
                let file = object::File::parse(bytes.as_slice()).unwrap();
                let section = file.section_by_name(".text").unwrap();
                let (_, reloc) = section.relocations().next().unwrap();
                let implicit = i64::from(i32::from_le_bytes(
                    section.data().unwrap()[..4].try_into().unwrap(),
                ));
                assert_eq!(
                    reloc.addend() + implicit,
                    addend - 4,
                    "{target:?} named={named}"
                );
            }
        }
    }
}

#[test]
fn native_instruction_masks_use_field_endianness_in_both_object_orders() {
    use forge_abi_model::{LinkEncoding, LinkFormat, LinkReloc, LinkRelocTable};
    use forge_object::{ObjectFunction, ObjectInput, ObjectLayout};
    // AArch64 ELF 使用显式 addend；这里只检查文件字节和重定位记录，不链接或执行。
    for endian in [object::Endianness::Little, object::Endianness::Big] {
        let target = TargetConfig::new(
            object::BinaryFormat::Elf,
            object::Architecture::Aarch64,
            endian,
        )
        .unwrap();
        let data_endian = if endian == object::Endianness::Little {
            forge_ir::Endianness::Little
        } else {
            forge_ir::Endianness::Big
        };
        let field_endian = if data_endian == forge_ir::Endianness::Little {
            forge_ir::Endianness::Big
        } else {
            forge_ir::Endianness::Little
        };
        let word = 0x97ff_ffffu32;
        let code = if field_endian == forge_ir::Endianness::Little {
            word.to_le_bytes()
        } else {
            word.to_be_bytes()
        };
        let function = CompiledFunction {
            target: target_fixture::target(&target),
            alignment: 4,
            code: code.to_vec(),
            code_size: 4,
            relocations: vec![Relocation {
                offset: 0,
                kind: RelocKind::relative(4, 0),
                endian: field_endian,
                reloc: "call".into(),
                symbol: SymbolRef::named("callee"),
                addend: 0,
            }],
            line_entries: vec![],
            cfi: None,
            stack_objects: vec![],
        };
        let link = LinkRelocTable::new(vec![LinkReloc {
            format: LinkFormat::Elf,
            name: "call".into(),
            encoding: LinkEncoding::Native {
                rtype: object::elf::R_AARCH64_CALL26.0,
                clear_bits: vec![forge_abi_model::LinkBitRange {
                    start: 0,
                    width: 26,
                }],
            },
        }]);
        let symbol = Default::default();
        let input = ObjectInput {
            comdats: &[],
            endianness: data_endian,
            functions: vec![ObjectFunction {
                name: "caller",
                body: Some(&function),
                symbol: &symbol,
            }],
            data: vec![],
        };
        let bytes = ObjectLayout::new(&target, &input, &link)
            .unwrap()
            .finish(&[])
            .unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(file.endianness(), endian);
        let section = file.section_by_name(".text").unwrap();
        let expected = if field_endian == forge_ir::Endianness::Little {
            0x9400_0000u32.to_le_bytes()
        } else {
            0x9400_0000u32.to_be_bytes()
        };
        assert_eq!(section.data().unwrap(), expected);
        assert_eq!(section.relocations().count(), 1);
        assert_eq!(function.code, code);
    }
}

#[test]
fn generic_opposite_endian_relocation_rejects_before_definition() {
    for (arch, width, endian) in [
        (object::Architecture::I386, 4, object::Endianness::Little),
        (object::Architecture::X86_64, 8, object::Endianness::Little),
        (object::Architecture::Arm, 4, object::Endianness::Big),
    ] {
        let target = TargetConfig::new(object::BinaryFormat::Elf, arch, endian).unwrap();
        let correct = if endian == object::Endianness::Little {
            forge_ir::Endianness::Little
        } else {
            forge_ir::Endianness::Big
        };
        let mut function = CompiledFunction {
            target: target_fixture::target(&target),
            alignment: 1,
            code: vec![0; width],
            code_size: width,
            relocations: vec![Relocation {
                offset: 0,
                kind: RelocKind::absolute(width as u32),
                endian: if correct == forge_ir::Endianness::Little {
                    forge_ir::Endianness::Big
                } else {
                    forge_ir::Endianness::Little
                },
                reloc: Default::default(),
                symbol: SymbolRef::named("target"),
                addend: 3,
            }],
            line_entries: vec![],
            cfi: None,
            stack_objects: vec![],
        };
        let mut writer = ObjectWriter::new(&target).unwrap();
        let error = writer.add_function("value", &function).unwrap_err();
        assert!(error.to_string().contains("endianness differs"), "{error}");
        function.relocations[0].endian = correct;
        writer.add_function("value", &function).unwrap();
        assert!(writer.write_to_vec().is_ok());
    }
}

#[test]
fn native_implicit_addend_cannot_overwrite_an_opposite_endian_field() {
    use forge_abi_model::{LinkEncoding, LinkFormat, LinkReloc, LinkRelocTable};
    use forge_object::{ObjectFunction, ObjectInput, ObjectLayout};
    let target = TargetConfig::new(
        object::BinaryFormat::Elf,
        object::Architecture::Arm,
        object::Endianness::Big,
    )
    .unwrap();
    let function = CompiledFunction {
        target: target_fixture::target(&target),
        alignment: 1,
        code: vec![0; 4],
        code_size: 4,
        relocations: vec![Relocation {
            offset: 0,
            kind: RelocKind::absolute(4),
            endian: forge_ir::Endianness::Little,
            reloc: "address".into(),
            symbol: SymbolRef::named("callee"),
            addend: 0x1234,
        }],
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    };
    let link = LinkRelocTable::new(vec![LinkReloc {
        format: LinkFormat::Elf,
        name: "address".into(),
        encoding: LinkEncoding::Native {
            rtype: object::elf::R_ARM_ABS32.0,
            clear_bits: vec![forge_abi_model::LinkBitRange {
                start: 0,
                width: 32,
            }],
        },
    }]);
    let symbol = Default::default();
    let input = ObjectInput {
        comdats: &[],
        endianness: forge_ir::Endianness::Big,
        functions: vec![ObjectFunction {
            name: "caller",
            body: Some(&function),
            symbol: &symbol,
        }],
        data: vec![],
    };
    let error = ObjectLayout::new(&target, &input, &link)
        .unwrap()
        .finish(&[])
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("opposite-endian implicit addend"),
        "{error}"
    );
    assert_eq!(function.code, [0; 4]);
}

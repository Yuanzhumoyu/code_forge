//! 公共对象事务直接消费前端产物；这些夹具不构造 CompileSession 或 JIT 签名。
use forge_codegen::{CompiledFunction, DataAccess, RelocKind, Relocation, SymbolRef};
#[path = "common/target.rs"]
mod target_fixture;
use forge_ir::ir::symbol::{Linkage, SymbolInfo};
use forge_ir::{DataExpression, DataExpressionKind, DataRelocation, Endianness};
use forge_object::target::{Architecture, BinaryFormat};
use forge_object::{
    DebugRelocation, DebugSection, LinkRelocTable, ObjectData, ObjectFunction, ObjectInitializer,
    ObjectInput, ObjectLayout, TargetConfig,
};
use object::{Object, ObjectSection, ObjectSymbol};

fn code(target: &TargetConfig, bytes: &[u8], alignment: u32) -> CompiledFunction {
    CompiledFunction {
        target: target_fixture::target(target),
        alignment,
        code: bytes.into(),
        code_size: bytes.len(),
        relocations: Vec::new(),
        line_entries: Vec::new(),
        cfi: None,
        stack_objects: Vec::new(),
    }
}

#[test]
fn frame_events_are_owned_by_the_object_transaction() {
    fn input<'a>(body: &'a CompiledFunction, symbol: &'a SymbolInfo) -> ObjectInput<'a> {
        ObjectInput {
            endianness: body.target.endian(),
            functions: vec![ObjectFunction {
                name: "f",
                body: Some(body),
                symbol,
            }],
            data: vec![],
            comdats: &[],
        }
    }
    for (arch, object_endian, endian) in [
        (
            Architecture::Riscv32,
            object::Endianness::Little,
            Endianness::Little,
        ),
        (
            Architecture::PowerPc,
            object::Endianness::Big,
            Endianness::Big,
        ),
        (
            Architecture::Riscv64,
            object::Endianness::Little,
            Endianness::Little,
        ),
        (
            Architecture::PowerPc64,
            object::Endianness::Big,
            Endianness::Big,
        ),
    ] {
        // 这里只校验真实对象字节，帧声明不是所选架构上可执行的机器码证明。
        let target = TargetConfig::new(BinaryFormat::Elf, arch, object_endian).unwrap();
        let mut body = code(&target, &[0; 8], 4);
        let width = (body.target.pointer_bits() / 8) as u16;
        body.cfi = Some(forge_codegen::FunctionCfi {
            entry: forge_codegen::CfiEntry {
                stack_register: 807,
                frame_register: None,
                return_register: 900,
                cfa_offset: 0,
                return_offset: None,
                return_bytes: width,
            },
            rows: vec![(
                4,
                vec![forge_codegen::CfiOp::DefCfa {
                    register: 807,
                    offset: -3,
                }],
            )],
        });
        let symbol = SymbolInfo::default();
        assert_eq!(body.target.endian(), endian);
        let link = LinkRelocTable::default();
        let bytes = ObjectLayout::new(&target, &input(&body, &symbol), &link)
            .unwrap()
            .finish(&[])
            .unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let section = file.section_by_name(".debug_frame").unwrap();
        assert_eq!(section.relocations().count(), 2);
        let data = section.data().unwrap();
        assert_eq!(data[8], 4, "CIE版本独立于变量DWARF版本");
        assert_eq!(data[10], width as u8);
        let frame = DebugSection {
            name: ".debug_frame".into(),
            data: vec![],
            relocations: vec![],
        };
        assert!(
            ObjectLayout::new(&target, &input(&body, &symbol), &link)
                .unwrap()
                .finish(&[frame])
                .is_err()
        );
        body.cfi.as_mut().unwrap().rows[0].0 = 9;
        assert!(ObjectLayout::new(&target, &input(&body, &symbol), &link).is_err());
        body.cfi.as_mut().unwrap().rows = vec![(4, vec![forge_codegen::CfiOp::RestoreState])];
        assert!(ObjectLayout::new(&target, &input(&body, &symbol), &link).is_err());
    }
}

#[test]
fn wrong_function_target_is_rejected_before_defining_its_name() {
    let target = TargetConfig::new(
        BinaryFormat::Elf,
        Architecture::PowerPc,
        object::Endianness::Big,
    )
    .unwrap();
    let mut writer = forge_object::ObjectWriter::new(&target).unwrap();
    let other = TargetConfig::new(
        BinaryFormat::Elf,
        Architecture::Arm,
        object::Endianness::Big,
    )
    .unwrap();
    let mut body = code(&other, &[0; 4], 4);
    assert!(
        writer
            .add_function("entry", &body)
            .unwrap_err()
            .to_string()
            .contains("matching captured object target")
    );
    body.target = target_fixture::target(&target);
    writer.add_function("entry", &body).unwrap();
    assert!(writer.write_to_vec().is_ok());
}

#[test]
fn missing_format_flags_and_platform_contracts_cannot_be_relabelled() {
    use forge_object::target::{FileFlags, MachOBuildVersion};
    use std::sync::Arc;
    let elf = TargetConfig::new(
        BinaryFormat::Elf,
        Architecture::I386,
        object::Endianness::Little,
    )
    .unwrap();
    let coff = TargetConfig::new(
        BinaryFormat::Coff,
        Architecture::I386,
        object::Endianness::Little,
    )
    .unwrap();
    let flags = TargetConfig::with_attributes(
        BinaryFormat::Elf,
        Architecture::I386,
        None,
        object::Endianness::Little,
        FileFlags::Elf {
            os_abi: object::elf::OsAbi(3),
            abi_version: 1,
            e_flags: object::elf::FileFlags(0),
        },
    )
    .unwrap();
    let macho = TargetConfig::new(
        BinaryFormat::MachO,
        Architecture::I386,
        object::Endianness::Little,
    )
    .unwrap();
    let mut attributes = macho.macho_attributes().unwrap();
    attributes.build_version = Some(MachOBuildVersion {
        platform: object::macho::Platform(0x1234),
        minos: object::macho::Version(0x000d_0207),
        sdk: object::macho::Version(0),
    });
    let platform = macho.clone().with_macho_attributes(attributes).unwrap();
    for (expected, supplied) in [
        (&elf, Some(&coff)),
        (&elf, Some(&flags)),
        (&macho, Some(&platform)),
        (&elf, None),
    ] {
        let mut body = code(expected, &[0; 4], 4);
        body.target = Arc::new(
            (*body.target)
                .clone()
                .with_object_target(supplied.map(|t| Arc::new(t.clone())))
                .unwrap(),
        );
        let mut writer = forge_object::ObjectWriter::new(expected).unwrap();
        assert!(writer.add_function("entry", &body).is_err());
        // 失败不占用名字；只有恢复编译时契约后，同一事务才可继续。
        body.target = target_fixture::target(expected);
        writer.add_function("entry", &body).unwrap();
        let bytes = writer.write_to_vec().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(file.symbols().filter(|s| s.is_definition()).count(), 1);
    }
}

fn data<'a>(name: &'a str, size: u64, symbol: &'a SymbolInfo) -> ObjectData<'a> {
    ObjectData {
        name,
        addr_space: 0,
        size,
        allocation_size: size,
        alignment: 1,
        access: DataAccess::ReadOnly,
        initializer: ObjectInitializer::Zero,
        symbol,
        relocations: &[],
        is_ifunc: false,
    }
}

#[test]
fn frontend_neutral_input_preserves_narrow_and_big_endian_storage() {
    for (arch, bits, endian) in [
        (Architecture::Msp430, 16, Endianness::Little),
        (Architecture::I386, 32, Endianness::Little),
        (Architecture::PowerPc, 32, Endianness::Big),
    ] {
        let target = TargetConfig::new(
            BinaryFormat::Elf,
            arch,
            match endian {
                Endianness::Little => object::Endianness::Little,
                Endianness::Big => object::Endianness::Big,
            },
        )
        .unwrap();
        let local = SymbolInfo {
            linkage: Linkage::Private,
            ..Default::default()
        };
        let external = SymbolInfo::default();
        let width = u64::from(bits / 8);
        let relocations = [DataRelocation {
            offset: 0,
            value: DataExpression {
                bits,
                kind: DataExpressionKind::Symbol {
                    name: "later".into(),
                    addr_space: 0,
                },
            },
        }];
        let initial = [0x19, 0x37];
        let input = ObjectInput {
            comdats: &[],
            endianness: endian,
            functions: vec![ObjectFunction {
                name: "unused_import",
                body: None,
                symbol: &external,
            }],
            data: vec![
                ObjectData {
                    alignment: width,
                    relocations: &relocations,
                    ..data("pointer", width, &local)
                },
                ObjectData {
                    allocation_size: 8,
                    alignment: 4,
                    initializer: ObjectInitializer::Bytes(&initial),
                    ..data("later", 2, &local)
                },
                ObjectData {
                    initializer: ObjectInitializer::Declaration,
                    ..data("unused_data", width, &external)
                },
            ],
        };
        let bytes = ObjectLayout::new(&target, &input, &LinkRelocTable::default())
            .unwrap()
            .finish(&[])
            .unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(file.architecture(), arch);
        assert_eq!(file.is_little_endian(), endian == Endianness::Little);
        let section = file.section_by_name(".rodata").unwrap();
        let later = file.symbols().find(|s| s.name() == Ok("later")).unwrap();
        assert!(later.is_local());
        assert_eq!(later.size(), 8);
        let offset = later.address() as usize;
        assert_eq!(
            &section.data().unwrap()[offset..offset + 8],
            &[0x19, 0x37, 0, 0, 0, 0, 0, 0]
        );
        // 无引用的 later 留在普通只读段；pointer 使用重定位后只读的标准段。
        let pointer_section = file.section_by_name(".data.rel.ro").unwrap();
        assert_eq!(section.relocations().count(), 0);
        let (_, relocation) = pointer_section.relocations().next().unwrap();
        let object::RelocationTarget::Symbol(id) = relocation.target() else {
            panic!("symbol required")
        };
        assert_eq!(file.symbol_by_index(id).unwrap().name().unwrap(), "later");
        for (name, kind) in [
            ("unused_import", object::SymbolKind::Text),
            ("unused_data", object::SymbolKind::Data),
        ] {
            let symbol = file.symbols().find(|s| s.name() == Ok(name)).unwrap();
            assert!(symbol.is_undefined());
            assert_eq!(symbol.kind(), kind);
        }
    }
}

#[test]
fn layout_drives_debug_ranges_and_late_failure_leaves_input_reusable() {
    let target = TargetConfig::new(
        BinaryFormat::Elf,
        Architecture::I386,
        object::Endianness::Little,
    )
    .unwrap();
    let symbol = SymbolInfo::default();
    let first = code(&target, &[0xc3], 1);
    let last = code(&target, &[0xc3], 32);
    let input = ObjectInput {
        comdats: &[],
        endianness: Endianness::Little,
        functions: vec![
            ObjectFunction {
                name: "first",
                body: Some(&first),
                symbol: &symbol,
            },
            ObjectFunction {
                name: "last",
                body: Some(&last),
                symbol: &symbol,
            },
        ],
        data: vec![],
    };
    let link = LinkRelocTable::default();
    let layout = ObjectLayout::new(&target, &input, &link).unwrap();
    assert_eq!(layout.text_span_from("first").unwrap(), 33);
    assert_eq!(layout.text_span_from("last").unwrap(), 1);
    assert!(layout.text_span_from("absent").is_err());
    let mut debug = DebugSection {
        name: ".debug_info".into(),
        data: vec![0; 4],
        relocations: vec![DebugRelocation::address(0, 4, "absent", 0)],
    };
    assert!(layout.finish(&[debug.clone()]).is_err());
    debug.relocations[0] = DebugRelocation::address(0, 4, "first", 33);
    let encode = || {
        ObjectLayout::new(&target, &input, &link)
            .unwrap()
            .finish(&[debug.clone()])
            .unwrap()
    };
    let bytes = encode();
    assert_eq!(bytes, encode());
    let file = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(file.section_by_name(".text").unwrap().align(), 32);
    let (_, reloc) = file
        .section_by_name(".debug_info")
        .unwrap()
        .relocations()
        .next()
        .unwrap();
    assert_eq!(reloc.size(), 32);
    assert_eq!(first.code, [0xc3]);
    assert_eq!(last.code, [0xc3]);
}

#[test]
fn relocation_failure_after_layout_cannot_publish_partial_object() {
    use forge_abi_model::{LinkEncoding, LinkFormat, LinkReloc};
    let target = TargetConfig::new(
        BinaryFormat::Coff,
        Architecture::I386,
        object::Endianness::Little,
    )
    .unwrap();
    let mut function = code(&target, &[0; 4], 4);
    function.relocations.push(Relocation {
        endian: forge_ir::Endianness::Little,
        offset: 0,
        kind: RelocKind::absolute(4),
        reloc: "address".into(),
        symbol: SymbolRef::named("later"),
        addend: 0,
    });
    let symbol = SymbolInfo::default();
    let input = ObjectInput {
        comdats: &[],
        endianness: Endianness::Little,
        functions: vec![ObjectFunction {
            name: "first",
            body: Some(&function),
            symbol: &symbol,
        }],
        data: vec![data("later", 4, &symbol)],
    };
    let table = |encoding| {
        LinkRelocTable::new(vec![LinkReloc {
            format: LinkFormat::Coff,
            name: "address".into(),
            encoding,
        }])
    };
    let bad = table(LinkEncoding::Native {
        rtype: u32::MAX,
        clear_bits: vec![],
    });
    let layout = ObjectLayout::new(&target, &input, &bad).unwrap();
    assert_eq!(layout.text_span_from("first").unwrap(), 4);
    assert!(layout.finish(&[]).unwrap_err().to_string().contains("u16"));
    let good = table(LinkEncoding::Integer {});
    let bytes = ObjectLayout::new(&target, &input, &good)
        .unwrap()
        .finish(&[])
        .unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(
        file.section_by_name(".text").unwrap().relocations().count(),
        1
    );
    assert_eq!(function.code, [0; 4]);
}

#[test]
fn object_identity_and_layout_errors_are_rejected_before_finish() {
    let target = TargetConfig::new(
        BinaryFormat::Elf,
        Architecture::I386,
        object::Endianness::Little,
    )
    .unwrap();
    let symbol = SymbolInfo::default();
    let mut function = code(&target, &[0xc3], 0);
    let link = LinkRelocTable::default();
    for alignment in [0, 13] {
        function.alignment = alignment;
        let input = ObjectInput {
            comdats: &[],
            endianness: Endianness::Little,
            functions: vec![ObjectFunction {
                name: "f",
                body: Some(&function),
                symbol: &symbol,
            }],
            data: vec![],
        };
        assert!(ObjectLayout::new(&target, &input, &link).is_err());
    }
    let mut input = ObjectInput {
        comdats: &[],
        endianness: Endianness::Little,
        functions: vec![ObjectFunction {
            name: "same",
            body: None,
            symbol: &symbol,
        }],
        data: vec![data("same", 4, &symbol)],
    };
    assert!(ObjectLayout::new(&target, &input, &link).is_err());
    input.functions.clear();
    input.endianness = Endianness::Big;
    assert!(ObjectLayout::new(&target, &input, &link).is_err());
    input.endianness = Endianness::Little;
    input.data[0].allocation_size = 3;
    assert!(ObjectLayout::new(&target, &input, &link).is_err());
    input.data[0].allocation_size = 4;
    input.data[0].addr_space = 7;
    assert!(ObjectLayout::new(&target, &input, &link).is_err());
}

#[test]
fn invalid_unused_link_rules_do_not_publish_a_function() {
    use forge_abi_model::{LinkBitRange, LinkEncoding, LinkFormat, LinkReloc};
    let target = TargetConfig::new(
        BinaryFormat::Elf,
        Architecture::I386,
        object::Endianness::Little,
    )
    .unwrap();
    let function = code(&target, &[0xc3], 1);
    let symbol = SymbolInfo::default();
    let input = ObjectInput {
        comdats: &[],
        endianness: Endianness::Little,
        functions: vec![ObjectFunction {
            name: "f",
            body: Some(&function),
            symbol: &symbol,
        }],
        data: vec![],
    };
    let entry = LinkReloc {
        format: LinkFormat::Coff,
        name: "unused".into(),
        encoding: LinkEncoding::Integer {},
    };
    let duplicate = LinkRelocTable::new(vec![entry.clone(), entry.clone()]);
    let invalid = LinkRelocTable::new(vec![LinkReloc {
        encoding: LinkEncoding::Native {
            rtype: 1,
            clear_bits: vec![LinkBitRange { start: 0, width: 0 }],
        },
        ..entry
    }]);
    for table in [&duplicate, &invalid] {
        // 即使当前函数没有重定位、当前格式不使用该项，也不能接受坏契约。
        assert!(ObjectLayout::new(&target, &input, table).is_err());
        let mut writer = forge_object::ObjectWriter::new(&target)
            .unwrap()
            .with_link_table(table.clone());
        assert!(writer.add_function("f", &function).is_err());
        let bytes = writer.write_to_vec().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert!(!file.symbols().any(|symbol| symbol.name().unwrap() == "f"));
    }
}

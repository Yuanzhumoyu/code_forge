//! 逐项对象写入在目标编码器的晚期错误后仍可复用；夹具字节不执行。
use forge_abi_model::{LinkEncoding, LinkFormat, LinkReloc, LinkRelocTable};
use forge_codegen::{CompiledFunction, RelocKind, Relocation, SymbolRef};
use forge_object::{DebugRelocation, DebugSection, ObjectWriter, TargetConfig};
use object::{Architecture, BinaryFormat, Endianness, Object, ObjectSection, ObjectSymbol};

#[path = "common/target.rs"]
mod target_fixture;

fn function(target: &TargetConfig, size: usize) -> CompiledFunction {
    CompiledFunction {
        target: target_fixture::target(target),
        alignment: 8,
        code: vec![0xa5; size],
        code_size: size,
        relocations: vec![],
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    }
}

fn reference(offset: usize, kind: RelocKind, name: &str, addend: i64) -> Relocation {
    Relocation {
        offset,
        kind,
        endian: forge_ir::Endianness::Little,
        reloc: Default::default(),
        symbol: SymbolRef::named(name),
        addend,
    }
}

#[test]
fn late_code_errors_preserve_bytes_symbols_and_definition_retries() {
    for (format, arch, endian, kind, encoding, message) in [
        (
            BinaryFormat::Elf,
            Architecture::PowerPc,
            Endianness::Big,
            RelocKind::relative(4, 0),
            None,
            "unimplemented",
        ),
        (
            BinaryFormat::Coff,
            Architecture::I386,
            Endianness::Little,
            RelocKind::absolute(4),
            Some(LinkEncoding::Native {
                rtype: u32::from(u16::MAX) + 1,
                clear_bits: vec![],
            }),
            "u16",
        ),
        (
            BinaryFormat::MachO,
            Architecture::X86_64,
            Endianness::Little,
            RelocKind::absolute(4),
            Some(LinkEncoding::Native {
                rtype: 16,
                clear_bits: vec![],
            }),
            "four-bit",
        ),
        (
            BinaryFormat::Elf,
            Architecture::I386,
            Endianness::Little,
            RelocKind::relative(4, 1),
            None,
            "addend overflow",
        ),
    ] {
        let target = TargetConfig::new(format, arch, endian).unwrap();
        let mut writer = ObjectWriter::new(&target).unwrap();
        if let Some(encoding) = encoding {
            writer = writer.with_link_table(LinkRelocTable::new(vec![LinkReloc {
                format: match format {
                    BinaryFormat::Coff => LinkFormat::Coff,
                    BinaryFormat::MachO => LinkFormat::MachO,
                    _ => unreachable!(),
                },
                name: "late".into(),
                encoding,
            }]));
        }
        let ir_endian = if endian == Endianness::Little {
            forge_ir::Endianness::Little
        } else {
            forge_ir::Endianness::Big
        };
        let mut first = function(&target, 5);
        let mut forward = reference(0, RelocKind::absolute(4), "retry", 0);
        forward.endian = ir_endian;
        first.relocations.push(forward);
        writer.add_function("first", &first).unwrap();
        writer.add_data("sentinel", &[1, 2, 3], 4).unwrap();
        let before = writer.write_to_vec().unwrap();
        let mut bad = function(&target, 8);
        bad.relocations
            .push(reference(0, RelocKind::absolute(4), "ghost_first", 0));
        let mut late = reference(4, kind, "ghost_late", i64::MAX);
        if message != "addend overflow" {
            late.addend = 0;
        }
        if format != BinaryFormat::Elf {
            late.reloc = "late".into();
        }
        bad.relocations.push(late);
        for relocation in &mut bad.relocations {
            relocation.endian = ir_endian;
        }
        let error = writer.add_function("retry", &bad).unwrap_err();
        assert!(
            error.to_string().contains(message),
            "{format:?}/{arch:?}: {error}"
        );
        assert_eq!(
            writer.write_to_vec().unwrap(),
            before,
            "{format:?}/{arch:?}"
        );
        assert_eq!(bad.code, [0xa5; 8]);
        writer.add_function("retry", &function(&target, 8)).unwrap();
        let bytes = writer.write_to_vec().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let retry = file
            .symbols()
            .filter(|s| s.name().is_ok_and(|n| n.trim_start_matches('_') == "retry"))
            .collect::<Vec<_>>();
        assert_eq!(retry.len(), 1);
        assert!(retry[0].is_definition());
        assert_eq!(retry[0].address(), 8);
        assert!(
            !file
                .symbols()
                .any(|s| s.name().is_ok_and(|n| n.contains("ghost")))
        );
        assert_eq!(
            file.section_by_name(".text").unwrap().relocations().count(),
            1
        );
    }
}

#[test]
fn local_code_addend_includes_existing_aligned_storage_before_commit() {
    let target =
        TargetConfig::new(BinaryFormat::Elf, Architecture::I386, Endianness::Little).unwrap();
    let mut writer = ObjectWriter::new(&target).unwrap();
    writer
        .add_function("prefix", &function(&target, 5))
        .unwrap();
    let before = writer.write_to_vec().unwrap();
    let mut bad = function(&target, 4);
    let mut local = reference(0, RelocKind::absolute(4), "unused", i64::MAX - 4);
    local.symbol = SymbolRef::CodeOffset(0);
    bad.relocations.push(local);
    let error = writer.add_function("retry", &bad).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("local code relocation addend overflow"),
        "{error}"
    );
    assert_eq!(writer.write_to_vec().unwrap(), before);
    bad.relocations[0].addend = 0;
    writer.add_function("retry", &bad).unwrap();
    let bytes = writer.write_to_vec().unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(
        &file.section_by_name(".text").unwrap().data().unwrap()[8..],
        &8u32.to_le_bytes()
    );
}

#[test]
fn opposite_endian_encoder_failure_preserves_existing_object() {
    let target = TargetConfig::new(BinaryFormat::Elf, Architecture::Arm, Endianness::Big).unwrap();
    let mut writer = ObjectWriter::new(&target)
        .unwrap()
        .with_link_table(LinkRelocTable::new(vec![LinkReloc {
            format: LinkFormat::Elf,
            name: "address".into(),
            encoding: LinkEncoding::Native {
                rtype: object::elf::R_ARM_ABS32.0,
                clear_bits: vec![forge_abi_model::LinkBitRange {
                    start: 0,
                    width: 32,
                }],
            },
        }]));
    writer
        .add_function("prefix", &function(&target, 5))
        .unwrap();
    let before = writer.write_to_vec().unwrap();
    let mut bad = function(&target, 4);
    let mut relocation = reference(0, RelocKind::absolute(4), "ghost", 0x1234);
    relocation.reloc = "address".into();
    bad.relocations.push(relocation);
    let error = writer.add_function("retry", &bad).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("opposite-endian implicit addend"),
        "{error}"
    );
    assert_eq!(writer.write_to_vec().unwrap(), before);
    bad.relocations[0].endian = forge_ir::Endianness::Big;
    writer.add_function("retry", &bad).unwrap();
    assert!(writer.write_to_vec().is_ok());
}

#[test]
fn late_debug_encoding_failure_preserves_the_whole_batch() {
    for (format, arch) in [
        (BinaryFormat::Elf, Architecture::I386),
        (BinaryFormat::Coff, Architecture::I386),
        (BinaryFormat::MachO, Architecture::X86_64),
    ] {
        let target = TargetConfig::new(format, arch, Endianness::Little).unwrap();
        let mut writer = ObjectWriter::new(&target).unwrap();
        writer.add_function("probe", &function(&target, 5)).unwrap();
        let before = writer.write_to_vec().unwrap();
        let mut batch = [
            DebugSection {
                name: ".debug_first".into(),
                data: vec![0; 4],
                relocations: vec![DebugRelocation::address(0, 4, "probe", 17)],
            },
            DebugSection {
                name: ".debug_late".into(),
                data: vec![0; 2],
                relocations: vec![DebugRelocation::address(0, 2, "probe", 17)],
            },
        ];
        assert!(writer.add_dwarf(&batch).is_err(), "{format:?}/{arch:?}");
        assert_eq!(
            writer.write_to_vec().unwrap(),
            before,
            "{format:?}/{arch:?}"
        );
        batch[1].data.resize(4, 0);
        batch[1].relocations[0].width = 4;
        writer.add_dwarf(&batch).unwrap();
        let bytes = writer.write_to_vec().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        for name in [".debug_first", ".debug_late"] {
            let name = if format == BinaryFormat::MachO {
                name.replacen('.', "__", 1)
            } else {
                name.into()
            };
            let section = file.section_by_name(&name).unwrap();
            assert_eq!(section.data().unwrap(), 17u32.to_le_bytes());
            assert_eq!(section.relocations().count(), 1);
            assert_eq!(
                file.sections()
                    .filter(|s| s.name().ok() == Some(name.as_str()))
                    .count(),
                1
            );
        }
    }
}

//! 大零对象不分配载荷，尺寸载体、对齐、权限与有重定位的零占位分别验证。
use forge_codegen::DataAccess;
use forge_ir::ir::symbol::{Linkage, SymbolInfo};
use forge_object::target::{Architecture, BinaryFormat, Endianness};
use forge_object::{
    LinkRelocTable, ObjectData, ObjectInitializer, ObjectInput, ObjectLayout, ObjectWriter,
    TargetConfig, compose_objects,
};
use object::{Object, ObjectSection, ObjectSymbol};

fn zero<'a>(name: &'a str, size: u64, alignment: u64, symbol: &'a SymbolInfo) -> ObjectData<'a> {
    ObjectData {
        name,
        size,
        allocation_size: size,
        alignment,
        symbol,
        access: DataAccess::ReadWrite,
        initializer: ObjectInitializer::Zero,
        relocations: &[],
        addr_space: 0,
        is_ifunc: false,
    }
}

#[test]
fn large_zero_definitions_keep_target_spans_in_small_objects() {
    for (format, arch, endian, size) in [
        (
            BinaryFormat::Elf,
            Architecture::Msp430,
            Endianness::Little,
            4096,
        ),
        (
            BinaryFormat::Elf,
            Architecture::I386,
            Endianness::Little,
            1 << 28,
        ),
        (
            BinaryFormat::Elf,
            Architecture::PowerPc,
            Endianness::Big,
            1 << 28,
        ),
        (
            BinaryFormat::Elf,
            Architecture::X86_64,
            Endianness::Little,
            1 << 40,
        ),
        (
            BinaryFormat::Coff,
            Architecture::I386,
            Endianness::Little,
            1 << 28,
        ),
        (
            BinaryFormat::Coff,
            Architecture::X86_64,
            Endianness::Little,
            1 << 28,
        ),
        (
            BinaryFormat::MachO,
            Architecture::X86_64,
            Endianness::Little,
            1 << 40,
        ),
    ] {
        let target = TargetConfig::new(format, arch, endian).unwrap();
        let symbol = SymbolInfo {
            linkage: Linkage::Private,
            ..Default::default()
        };
        let input = ObjectInput {
            comdats: &[],
            endianness: if endian == Endianness::Little {
                forge_ir::Endianness::Little
            } else {
                forge_ir::Endianness::Big
            },
            functions: vec![],
            data: vec![
                zero("prefix", 3, 1, &symbol),
                ObjectData {
                    allocation_size: size + 16,
                    ..zero("large", size, 64, &symbol)
                },
                zero("tail", 1, 128, &symbol),
            ],
        };
        let bytes = ObjectLayout::new(&target, &input, &LinkRelocTable::default())
            .unwrap()
            .finish(&[])
            .unwrap();
        assert!(
            bytes.len() < 8192,
            "{format:?}/{arch:?} must not allocate BSS payload"
        );
        let check = |bytes: &[u8]| {
            let file = object::File::parse(bytes).unwrap();
            let find = |name| {
                file.symbols()
                    .find(|s| s.name().is_ok_and(|s| s.trim_start_matches('_') == name))
                    .unwrap()
            };
            let large = find("large");
            let section = file
                .section_by_index(large.section_index().unwrap())
                .unwrap();
            assert_eq!(section.kind(), object::SectionKind::UninitializedData);
            assert_eq!(large.address() - section.address(), 64);
            assert!(large.is_local());
            assert!(section.data().unwrap().is_empty());
            assert_eq!(section.align(), 128);
            assert_eq!(section.size(), size + 129);
            assert_eq!(find("tail").address() - section.address(), size + 128);
            if format == BinaryFormat::Elf {
                assert_eq!(large.size(), size + 16);
            }
        };
        check(&bytes);
        if format != BinaryFormat::MachO {
            let composed = compose_objects(&target, &[&bytes]).unwrap();
            assert!(composed.len() < 8192);
            check(&composed);
        }
    }
}

#[test]
fn bss_encoder_capacity_and_accumulated_alignment_are_checked_without_mutation() {
    for (format, arch) in [
        (BinaryFormat::Coff, Architecture::X86_64),
        (BinaryFormat::Elf, Architecture::I386),
    ] {
        let target = TargetConfig::new(format, arch, Endianness::Little).unwrap();
        let mut writer = ObjectWriter::new(&target).unwrap();
        let before = writer.write_to_vec().unwrap();
        assert!(writer.add_bss("too_large", 1 << 32, 1).is_err());
        assert_eq!(writer.write_to_vec().unwrap(), before);
        // 两个单独可表示的对象，合并及对齐后的段也可能超出 32 位格式载体。
        writer
            .add_bss("prefix", u64::from(u32::MAX) - 1, 1)
            .unwrap();
        let before = writer.write_to_vec().unwrap();
        assert!(writer.add_bss("tail", 1, 4).is_err());
        assert_eq!(writer.write_to_vec().unwrap(), before);
        writer.add_bss("tail", 1, 1).unwrap();
        assert!(writer.write_to_vec().unwrap().len() < 8192);
    }
    let target =
        TargetConfig::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little).unwrap();
    let mut writer = ObjectWriter::new(&target).unwrap();
    writer.add_bss("prefix", u64::MAX - 3, 1).unwrap();
    let before = writer.write_to_vec().unwrap();
    assert!(writer.add_bss("overflow", 1, 8).is_err());
    assert_eq!(writer.write_to_vec().unwrap(), before);
    assert!(writer.add_bss("prefix", 1, 1).is_err());
    assert!(writer.add_bss("invalid_alignment", 1, 0).is_err());
}

#[test]
fn readonly_zero_and_relocation_placeholders_keep_initialized_storage() {
    let target =
        TargetConfig::new(BinaryFormat::Elf, Architecture::I386, Endianness::Little).unwrap();
    let symbol = SymbolInfo::default();
    let reloc = [forge_ir::DataRelocation {
        offset: 0,
        value: forge_ir::DataExpression {
            bits: 32,
            kind: forge_ir::DataExpressionKind::Symbol {
                name: "bss".into(),
                addr_space: 0,
            },
        },
    }];
    let constant = [forge_ir::DataRelocation {
        offset: 0,
        value: forge_ir::DataExpression::integer(32, 73),
    }];
    let input = ObjectInput {
        comdats: &[],
        endianness: forge_ir::Endianness::Little,
        functions: vec![],
        data: vec![
            ObjectData {
                relocations: &reloc,
                ..zero("pointer", 4, 4, &symbol)
            },
            ObjectData {
                relocations: &constant,
                ..zero("constant", 4, 4, &symbol)
            },
            ObjectData {
                access: DataAccess::ReadOnly,
                ..zero("readonly", 16, 4, &symbol)
            },
            ObjectData {
                initializer: ObjectInitializer::Bytes(&[0; 3]),
                allocation_size: 16,
                ..zero("bss", 3, 16, &symbol)
            },
        ],
    };
    let debug = forge_object::DebugSection {
        name: ".debug_info".into(),
        data: vec![0; 4],
        relocations: vec![forge_object::DebugRelocation::address(0, 4, "bss", 0)],
    };
    let bytes = ObjectLayout::new(&target, &input, &LinkRelocTable::default())
        .unwrap()
        .finish(&[debug])
        .unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let data = file.section_by_name(".data").unwrap();
    assert_eq!(data.relocations().count(), 1);
    assert_eq!(&data.data().unwrap()[4..8], &73u32.to_le_bytes());
    let ro = file.section_by_name(".rodata").unwrap();
    assert_eq!(ro.kind(), object::SectionKind::ReadOnlyData);
    assert_eq!(ro.data().unwrap(), &[0; 16]);
    let bss = file.section_by_name(".bss").unwrap();
    assert_eq!(bss.size(), 16);
    let (_, reloc) = data.relocations().next().unwrap();
    let object::RelocationTarget::Symbol(id) = reloc.target() else {
        panic!("symbol")
    };
    assert_eq!(
        file.symbol_by_index(id).unwrap().section_index(),
        Some(bss.index())
    );
    assert_eq!(
        file.section_by_name(".debug_info")
            .unwrap()
            .relocations()
            .count(),
        1
    );
}

#[test]
fn parsed_module_zero_globals_share_the_sparse_output_path() {
    let ir = forge_ir_llvm_parser::parse_module(
        r#"
        target datalayout = "e-p:32:32-i24:32"
        @zero = private global i24 0
        @ro = constant i24 0
        @ptr = global ptr @zero
    "#,
    )
    .unwrap();
    let target =
        TargetConfig::new(BinaryFormat::Elf, Architecture::I386, Endianness::Little).unwrap();
    let module = forge_codegen::CompileSession::new(forge_codegen::x86::TargetMachine::new())
        .with_options(
            forge_codegen::CompileOptions::off()
                .with_object_target(Some(std::sync::Arc::new(target))),
        )
        .compile_module(&ir)
        .unwrap();
    let bytes = forge_object::write_module(&module, &[]).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(file.section_by_name(".bss").unwrap().size(), 4);
    assert_eq!(
        file.section_by_name(".data").unwrap().relocations().count(),
        1
    );
    assert_eq!(
        file.section_by_name(".rodata").unwrap().data().unwrap(),
        &[0; 4]
    );
}

#[test]
fn macho_checks_the_combined_virtual_span_before_serialization() {
    let target = TargetConfig::new(
        BinaryFormat::MachO,
        Architecture::X86_64,
        Endianness::Little,
    )
    .unwrap();
    let mut writer = ObjectWriter::new(&target).unwrap();
    writer.add_data("initialized", &[1], 1).unwrap();
    writer.add_bss("huge", u64::MAX, 1).unwrap();
    // 每个段本身都能编码，但 Mach-O 的统一虚拟地址空间装不下两者。
    // 错误必须由我们的受检加法报告，不能触发 object 内部的算术 panic。
    assert!(
        writer
            .write_to_vec()
            .unwrap_err()
            .to_string()
            .contains("storage span overflow")
    );
}

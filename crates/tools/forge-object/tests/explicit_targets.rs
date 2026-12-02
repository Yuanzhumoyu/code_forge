//! 对象头与目标重定位的真实编码验证，不以模型覆盖代替原生执行证据。
use forge_object::target::{Architecture, BinaryFormat, Endianness, FileFlags, SubArchitecture};
use forge_object::{ObjectWriter, TargetConfig, compose_objects};
use object::{Object, ObjectSection, ObjectSymbol};

#[test]
fn encoder_supported_targets_need_no_forge_architecture_registration() {
    // 包含原先白名单外的 MCU、大端目标及 64 位 ISA 的 32 位地址模型。
    for (arch, endian, elf64) in [
        (Architecture::Msp430, Endianness::Little, false),
        (Architecture::Avr, Endianness::Little, false),
        (Architecture::PowerPc, Endianness::Big, false),
        (Architecture::S390x, Endianness::Big, true),
        (Architecture::X86_64_X32, Endianness::Little, false),
        (Architecture::Aarch64_Ilp32, Endianness::Little, false),
        (Architecture::X86_64, Endianness::Little, true),
    ] {
        let config = TargetConfig::new(BinaryFormat::Elf, arch, endian).unwrap();
        let mut writer = ObjectWriter::new(&config).unwrap();
        writer.add_data("payload", &[1, 3, 5], 1).unwrap();
        let bytes = writer.write_to_vec().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(file.architecture(), arch);
        assert_eq!(file.endianness(), endian);
        assert_eq!(file.is_64(), elf64);
        assert_eq!(TargetConfig::from_object(&bytes).unwrap(), config);
        let combined = compose_objects(&config, &[&bytes]).unwrap();
        let file = object::File::parse(combined.as_slice()).unwrap();
        assert_eq!(file.architecture(), arch);
        let symbol = file.symbols().find(|s| s.name() == Ok("payload")).unwrap();
        assert_eq!(
            file.section_by_index(symbol.section_index().unwrap())
                .unwrap()
                .data()
                .unwrap(),
            &[1, 3, 5]
        );
    }
}

#[test]
fn mcu_relocations_keep_sixteen_bit_fields() {
    let config =
        TargetConfig::new(BinaryFormat::Elf, Architecture::Msp430, Endianness::Little).unwrap();
    let mut writer = ObjectWriter::new(&config).unwrap();
    writer
        .add_rodata_with_relocs(
            "pointer",
            &[0; 2],
            &[forge_ir::DataRelocation {
                offset: 0,
                value: forge_ir::DataExpression {
                    bits: 16,
                    kind: forge_ir::DataExpressionKind::Binary {
                        op: forge_ir::DataBinaryOp::Add,
                        lhs: Box::new(forge_ir::DataExpression {
                            bits: 16,
                            kind: forge_ir::DataExpressionKind::Symbol {
                                name: "target".into(),
                                addr_space: 0,
                            },
                        }),
                        rhs: Box::new(forge_ir::DataExpression::integer(16, 7)),
                    },
                },
            }],
            2,
        )
        .unwrap();
    let bytes = writer.write_to_vec().unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let section = file.section_by_name(".data.rel.ro").unwrap();
    let (_, reloc) = section.relocations().next().unwrap();
    assert_eq!(
        reloc.flags(),
        object::RelocationFlags::Elf {
            r_type: object::elf::R_MSP430_16_BYTE
        }
    );
    assert_eq!(section.data().unwrap().len(), 2);
    assert_eq!(reloc.addend(), 7);
}

#[test]
fn composition_checks_explicit_flags_even_for_one_input() {
    let flags = FileFlags::Elf {
        os_abi: object::elf::ELFOSABI_FREEBSD,
        abi_version: 0,
        e_flags: object::elf::FileFlags(0),
    };
    let config = TargetConfig::with_attributes(
        BinaryFormat::Elf,
        Architecture::I386,
        None,
        Endianness::Little,
        flags,
    )
    .unwrap();
    let mut writer = ObjectWriter::new(&config).unwrap();
    writer.add_data("data", &[1], 1).unwrap();
    let bytes = writer.write_to_vec().unwrap();
    assert_eq!(TargetConfig::from_object(&bytes).unwrap(), config);
    let default =
        TargetConfig::new(BinaryFormat::Elf, Architecture::I386, Endianness::Little).unwrap();
    assert!(compose_objects(&default, &[&bytes]).is_err());
    let combined = compose_objects(&config, &[&bytes]).unwrap();
    assert_eq!(
        object::File::parse(combined.as_slice()).unwrap().flags(),
        flags
    );
}

#[test]
fn subarchitecture_is_part_of_target_identity() {
    let config = TargetConfig::with_attributes(
        BinaryFormat::Coff,
        Architecture::Aarch64,
        Some(SubArchitecture::Arm64EC),
        Endianness::Little,
        FileFlags::None,
    )
    .unwrap();
    let bytes = ObjectWriter::new(&config).unwrap().write_to_vec().unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(file.sub_architecture(), Some(SubArchitecture::Arm64EC));
    let base = TargetConfig::new(
        BinaryFormat::Coff,
        Architecture::Aarch64,
        Endianness::Little,
    )
    .unwrap();
    assert!(compose_objects(&base, &[&bytes]).is_err());
    assert!(compose_objects(&config, &[&bytes]).is_ok());
}

#[test]
fn unsupported_or_lossy_targets_fail_at_construction() {
    for (format, arch, endian) in [
        (BinaryFormat::Elf, Architecture::Unknown, Endianness::Little),
        (BinaryFormat::Wasm, Architecture::Wasm32, Endianness::Little),
        (BinaryFormat::Pe, Architecture::X86_64, Endianness::Little),
        (BinaryFormat::Coff, Architecture::Msp430, Endianness::Little),
        // COFF writer ignores endianness; the target boundary must detect the loss.
        (BinaryFormat::Coff, Architecture::I386, Endianness::Big),
    ] {
        assert!(
            TargetConfig::new(format, arch, endian).is_err(),
            "{format:?}/{arch:?}"
        );
    }
    assert!(
        TargetConfig::with_attributes(
            BinaryFormat::Elf,
            Architecture::I386,
            Some(SubArchitecture::Arm64EC),
            Endianness::Little,
            FileFlags::None
        )
        .is_err()
    );
    assert!(TargetConfig::from_object(b"not an object").is_err());
}

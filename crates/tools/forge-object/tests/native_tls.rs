//! 独立解析原生 TLS 对象，核对初始化内容、稀疏跨度、标志和声明种类。
use forge_codegen::DataAccess;
use forge_ir::ir::symbol::{Linkage, SymbolInfo, TlsModel, Visibility};
use forge_ir::{DataExpression, DataExpressionKind, DataRelocation};
use forge_object::target::{Architecture, BinaryFormat, Endianness};
use forge_object::{
    LinkRelocTable, ObjectData, ObjectInitializer, ObjectInput, ObjectLayout, TargetConfig,
    compose_objects,
};
use object::{Object, ObjectSection, ObjectSymbol, SectionKind, SymbolKind};

fn data<'a>(name: &'a str, size: u64, symbol: &'a SymbolInfo) -> ObjectData<'a> {
    ObjectData {
        name,
        size,
        allocation_size: size,
        alignment: 1,
        access: DataAccess::ReadWrite,
        initializer: ObjectInitializer::Zero,
        symbol,
        relocations: &[],
        addr_space: 0,
        is_ifunc: false,
    }
}

fn encode(target: &TargetConfig, data: Vec<ObjectData<'_>>) -> Result<Vec<u8>, forge_ir::IrError> {
    ObjectLayout::new(
        target,
        &ObjectInput {
            comdats: &[],
            endianness: match target.endianness() {
                Endianness::Little => forge_ir::Endianness::Little,
                Endianness::Big => forge_ir::Endianness::Big,
            },
            functions: vec![],
            data,
        },
        &LinkRelocTable::default(),
    )?
    .finish(&[])
}

#[test]
fn elf_tls_storage_keeps_target_layout_and_identity_for_all_access_models() {
    for (arch, endian, sparse_size) in [
        (Architecture::Msp430, Endianness::Little, 4096),
        (Architecture::I386, Endianness::Little, 1 << 28),
        (Architecture::PowerPc, Endianness::Big, 1 << 28),
        (Architecture::X86_64, Endianness::Little, 1 << 40),
    ] {
        let target = TargetConfig::new(BinaryFormat::Elf, arch, endian).unwrap();
        for model in [
            TlsModel::GeneralDynamic,
            TlsModel::LocalDynamic,
            TlsModel::InitialExec,
            TlsModel::LocalExec,
        ] {
            let local = SymbolInfo {
                linkage: Linkage::Private,
                tls_model: Some(model),
                ..Default::default()
            };
            let external = SymbolInfo {
                tls_model: Some(model),
                visibility: Visibility::Hidden,
                ..Default::default()
            };
            let bytes = encode(
                &target,
                vec![
                    ObjectData {
                        initializer: ObjectInitializer::Bytes(&[0x91, 0x23, 0x45]),
                        access: DataAccess::ReadOnly,
                        allocation_size: 17,
                        alignment: 64,
                        ..data("initialized", 3, &local)
                    },
                    ObjectData {
                        alignment: 128,
                        ..data("zero", sparse_size, &local)
                    },
                    ObjectData {
                        initializer: ObjectInitializer::Declaration,
                        ..data("external", 8, &external)
                    },
                ],
            )
            .unwrap();
            assert!(bytes.len() < 8192, "TLS BSS 不分配宿主零缓冲区");
            for bytes in [&bytes, &compose_objects(&target, &[&bytes]).unwrap()] {
                let file = object::File::parse(bytes.as_slice()).unwrap();
                let find = |name| file.symbols().find(|s| s.name() == Ok(name)).unwrap();
                let initialized = find("initialized");
                let zero = find("zero");
                let external = find("external");
                for symbol in [&initialized, &zero, &external] {
                    assert_eq!(symbol.kind(), SymbolKind::Tls);
                }
                assert!(initialized.is_local() && zero.is_local());
                assert!(external.is_undefined());
                assert!(
                    matches!(external.flags(), object::SymbolFlags::Elf { st_other, .. }
                    if st_other.visibility() == object::elf::STV_HIDDEN)
                );
                let tdata = file
                    .section_by_index(initialized.section_index().unwrap())
                    .unwrap();
                assert_eq!(tdata.kind(), SectionKind::Tls);
                assert_eq!(tdata.align(), 64);
                assert_eq!(initialized.size(), 17);
                assert_eq!(&tdata.data().unwrap()[..3], &[0x91, 0x23, 0x45]);
                assert!(tdata.data().unwrap()[3..].iter().all(|&b| b == 0));
                let tbss = file
                    .section_by_index(zero.section_index().unwrap())
                    .unwrap();
                assert_eq!(tbss.kind(), SectionKind::UninitializedTls);
                assert_eq!(tbss.align(), 128);
                assert_eq!(tbss.size(), sparse_size);
                assert!(tbss.data().unwrap().is_empty());
                assert_eq!(zero.size(), sparse_size);
            }
        }
    }
}

#[test]
fn zero_tls_pointer_slots_keep_initialization_relocations() {
    let target =
        TargetConfig::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little).unwrap();
    let tls = SymbolInfo {
        tls_model: Some(TlsModel::GeneralDynamic),
        ..Default::default()
    };
    let ordinary = SymbolInfo::default();
    let relocations = [DataRelocation {
        offset: 0,
        value: DataExpression {
            bits: 64,
            kind: DataExpressionKind::Symbol {
                name: "marker".into(),
                addr_space: 0,
            },
        },
    }];
    let bytes = encode(
        &target,
        vec![
            ObjectData {
                alignment: 8,
                relocations: &relocations,
                ..data("pointer", 8, &tls)
            },
            ObjectData {
                initializer: ObjectInitializer::Bytes(&[7]),
                ..data("marker", 1, &ordinary)
            },
        ],
    )
    .unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let pointer = file.symbols().find(|s| s.name() == Ok("pointer")).unwrap();
    let section = file
        .section_by_index(pointer.section_index().unwrap())
        .unwrap();
    assert_eq!(section.kind(), SectionKind::Tls);
    assert_eq!(section.relocations().count(), 1);
    let (_, relocation) = section.relocations().next().unwrap();
    let object::RelocationTarget::Symbol(index) = relocation.target() else {
        panic!("符号重定位")
    };
    assert_eq!(file.symbol_by_index(index).unwrap().name(), Ok("marker"));
}

#[test]
fn unsupported_tls_formats_and_overflow_fail_without_truncating() {
    let tls = SymbolInfo {
        tls_model: Some(TlsModel::GeneralDynamic),
        ..Default::default()
    };
    for format in [BinaryFormat::Coff, BinaryFormat::MachO] {
        let target = TargetConfig::new(format, Architecture::X86_64, Endianness::Little).unwrap();
        assert!(encode(&target, vec![data("tls", 8, &tls)]).is_err());
    }
    let target =
        TargetConfig::new(BinaryFormat::Elf, Architecture::I386, Endianness::Little).unwrap();
    assert!(encode(&target, vec![data("too_large", 1 << 40, &tls)]).is_err());
}

#[test]
fn system_linker_fixture_keeps_tls_initializers_and_composed_objects() {
    // 此夹具仅由 Forge 写数据对象。地址计算由独立调用者验证，不能归入后端能力。
    let export = std::env::var_os("FORGE_NATIVE_TLS_OBJECT_OUTPUT").map(std::path::PathBuf::from);
    for (name, arch) in [
        ("x86_64", Architecture::X86_64),
        ("aarch64", Architecture::Aarch64),
    ] {
        let target = TargetConfig::new(BinaryFormat::Elf, arch, Endianness::Little).unwrap();
        let tls = SymbolInfo {
            tls_model: Some(TlsModel::GeneralDynamic),
            ..Default::default()
        };
        let ordinary = SymbolInfo::default();
        let pointer = [DataRelocation {
            offset: 0,
            value: DataExpression {
                bits: 64,
                kind: DataExpressionKind::Symbol {
                    name: "forge_tls_marker".into(),
                    addr_space: 0,
                },
            },
        }];
        let bytes = encode(
            &target,
            vec![
                ObjectData {
                    initializer: ObjectInitializer::Bytes(&[0x91, 0x23, 0x45]),
                    allocation_size: 17,
                    alignment: 64,
                    ..data("forge_tls_initialized", 3, &tls)
                },
                ObjectData {
                    alignment: 65536,
                    ..data("forge_tls_zero", 32, &tls)
                },
                ObjectData {
                    alignment: 8,
                    relocations: &pointer,
                    ..data("forge_tls_pointer", 8, &tls)
                },
                // 零大小源对象仍有独立地址；对象层接收前端给出的一个字节跨度。
                data("forge_tls_zst", 1, &tls),
                ObjectData {
                    initializer: ObjectInitializer::Bytes(&[7]),
                    ..data("forge_tls_marker", 1, &ordinary)
                },
            ],
        )
        .unwrap();
        let composed = compose_objects(&target, &[&bytes]).unwrap();
        for object in [&bytes, &composed] {
            let file = object::File::parse(object.as_slice()).unwrap();
            assert_eq!(
                file.symbols()
                    .filter(|s| s.kind() == SymbolKind::Tls)
                    .count(),
                4
            );
            assert_eq!(
                file.sections()
                    .find(|s| s.kind() == SectionKind::UninitializedTls)
                    .unwrap()
                    .align(),
                65536
            );
        }
        if let Some(directory) = &export {
            std::fs::create_dir_all(directory).unwrap();
            std::fs::write(directory.join(format!("{name}.o")), bytes).unwrap();
            std::fs::write(directory.join(format!("{name}-composed.o")), composed).unwrap();
        }
    }
}

//! 独立解析 TLS 代码记录和符号；这里只验收对象协议，不执行夹具填充字节。
use forge_abi_model::{LinkEncoding, LinkFormat, LinkReloc, LinkRelocTable};
use forge_codegen::{CompiledFunction, DataAccess, RelocKind, Relocation, SymbolRef};
use forge_ir::{
    Endianness, TlsRelocationKind as T,
    ir::symbol::{SymbolInfo, TlsModel},
};
use forge_object::{
    ObjectData, ObjectFunction, ObjectInitializer, ObjectInput, ObjectLayout, TargetConfig,
};
use object::{Object, ObjectSection, ObjectSymbol};

#[path = "common/target.rs"]
mod target_fixture;

fn function(target: &TargetConfig, kind: RelocKind, semantic: &str) -> CompiledFunction {
    CompiledFunction {
        target: target_fixture::target(target),
        alignment: 1,
        code: vec![0xa5; 4],
        code_size: 4,
        relocations: vec![Relocation {
            offset: 0,
            kind,
            endian: Endianness::Little,
            reloc: semantic.into(),
            symbol: SymbolRef::named("state"),
            addend: 17,
        }],
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    }
}

fn encode(
    target: &TargetConfig,
    function: &CompiledFunction,
    symbol: &SymbolInfo,
    mapping: Option<LinkEncoding>,
    declaration: bool,
) -> Result<Vec<u8>, forge_ir::IrError> {
    let function_symbol = SymbolInfo::default();
    let table = LinkRelocTable::new(
        mapping
            .into_iter()
            .map(|encoding| LinkReloc {
                format: LinkFormat::Elf,
                name: "tls_position".into(),
                encoding,
            })
            .collect(),
    );
    ObjectLayout::new(
        target,
        &ObjectInput {
            comdats: &[],
            endianness: Endianness::Little,
            functions: vec![ObjectFunction {
                name: "entry",
                body: Some(function),
                symbol: &function_symbol,
            }],
            data: vec![ObjectData {
                name: "state",
                addr_space: 0,
                size: 4,
                allocation_size: 4,
                alignment: 4,
                access: DataAccess::ReadWrite,
                initializer: if declaration {
                    ObjectInitializer::Declaration
                } else {
                    ObjectInitializer::Zero
                },
                symbol,
                relocations: &[],
                is_ifunc: false,
            }],
        },
        &table,
    )?
    .finish(&[])
}

#[test]
fn native_elf_records_preserve_tls_symbol_type_kind_and_pc_adjustment() {
    let target = TargetConfig::new(
        object::BinaryFormat::Elf,
        object::Architecture::X86_64,
        object::Endianness::Little,
    )
    .unwrap();
    let symbol = SymbolInfo {
        tls_model: Some(TlsModel::GeneralDynamic),
        ..Default::default()
    };
    // 类型号直接来自 ELF x86-64 ABI；内容、模型和 PC 基准是独立的契约字段。
    for (kind, rtype, relative) in [
        (T::ThreadOffset, 23, false),
        (T::ModuleOffset, 21, false),
        (T::GotThreadOffset, 22, true),
        (T::GotDynamicIndex, 19, true),
        (T::GotModuleIndex, 20, true),
        (T::GotDescriptor, 34, true),
        (T::DescriptorCall, 35, false),
    ] {
        let adjustment = if relative { -4 } else { 0 };
        let function = function(
            &target,
            RelocKind::Tls {
                width: 4,
                kind,
                relative,
                adjustment,
            },
            "tls_position",
        );
        for declaration in [false, true] {
            let bytes = encode(
                &target,
                &function,
                &symbol,
                Some(LinkEncoding::Native {
                    rtype,
                    clear_bits: vec![],
                }),
                declaration,
            )
            .unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            let state = file.symbols().find(|s| s.name() == Ok("state")).unwrap();
            assert_eq!(state.kind(), object::SymbolKind::Tls);
            assert_eq!(state.is_undefined(), declaration);
            let text = file.section_by_name(".text").unwrap();
            let records: Vec<_> = text.relocations().collect();
            assert_eq!(records.len(), 1);
            let (offset, relocation) = &records[0];
            assert_eq!(*offset, 0);
            assert_eq!(
                relocation.flags(),
                object::RelocationFlags::Elf {
                    r_type: object::elf::RelocationType(rtype)
                }
            );
            assert_eq!(
                relocation.target(),
                object::RelocationTarget::Symbol(state.index())
            );
            assert_eq!(relocation.addend(), 17 + i64::from(adjustment));
        }
    }
}

#[test]
fn tls_code_rejects_ordinary_symbols_formats_and_missing_native_mappings() {
    let target = TargetConfig::new(
        object::BinaryFormat::Elf,
        object::Architecture::X86_64,
        object::Endianness::Little,
    )
    .unwrap();
    let tls = SymbolInfo {
        tls_model: Some(TlsModel::LocalExec),
        ..Default::default()
    };
    let kind = RelocKind::Tls {
        width: 4,
        kind: T::ThreadOffset,
        relative: false,
        adjustment: 0,
    };
    let body = function(&target, kind, "tls_position");
    let native = Some(LinkEncoding::Native {
        rtype: 23,
        clear_bits: vec![],
    });
    let ordinary = SymbolInfo::default();
    assert!(
        encode(&target, &body, &ordinary, native.clone(), false)
            .unwrap_err()
            .to_string()
            .contains("declared TLS symbol")
    );
    assert!(
        encode(&target, &body, &tls, None, false)
            .unwrap_err()
            .to_string()
            .contains("missing")
    );
    assert!(
        encode(&target, &body, &tls, Some(LinkEncoding::Integer {}), false)
            .unwrap_err()
            .to_string()
            .contains("native relocation mapping")
    );
    let ordinary_body = function(&target, RelocKind::absolute(4), "tls_position");
    assert!(
        encode(&target, &ordinary_body, &tls, native, false)
            .unwrap_err()
            .to_string()
            .contains("ordinary code relocation")
    );
    for format in [object::BinaryFormat::Coff, object::BinaryFormat::MachO] {
        let target = TargetConfig::new(
            format,
            object::Architecture::X86_64,
            object::Endianness::Little,
        )
        .unwrap();
        let body = function(&target, kind, "tls_position");
        assert!(encode(&target, &body, &tls, None, false).is_err());
    }
}

#[test]
fn runtime_tls_identity_declares_storage_kind_without_retyping_existing_data() {
    let target = TargetConfig::new(
        object::BinaryFormat::Elf,
        object::Architecture::X86_64,
        object::Endianness::Little,
    )
    .unwrap();
    let kind = RelocKind::Tls {
        width: 4,
        kind: T::GotModuleIndex,
        relative: true,
        adjustment: -4,
    };
    let native = Some(LinkEncoding::Native {
        rtype: 20,
        clear_bits: vec![],
    });
    let ordinary = SymbolInfo::default();
    let mut body = function(&target, kind, "tls_position");
    // 名字是任意目标声明，测试不依赖 GNU 专用拼写；TLS 种类来自位置契约。
    body.relocations[0].symbol = SymbolRef::Runtime("runtime_module_identity".into());
    let bytes = encode(&target, &body, &ordinary, native.clone(), false).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let symbol = file
        .symbols()
        .find(|s| s.name() == Ok("runtime_module_identity"))
        .unwrap();
    assert!(symbol.is_undefined());
    assert_eq!(symbol.kind(), object::SymbolKind::Tls);
    let relocation = file
        .section_by_name(".text")
        .unwrap()
        .relocations()
        .next()
        .unwrap()
        .1;
    assert_eq!(
        relocation.target(),
        object::RelocationTarget::Symbol(symbol.index())
    );
    // 已声明的普通数据身份不能因运行时引用被升级，否则会绕过原符号验证。
    body.relocations[0].symbol = SymbolRef::Runtime("state".into());
    assert!(
        encode(&target, &body, &ordinary, native.clone(), false)
            .unwrap_err()
            .to_string()
            .contains("declared TLS symbol")
    );
    body.relocations[0].symbol = SymbolRef::named("runtime_module_identity");
    assert!(
        encode(&target, &body, &ordinary, native, false)
            .unwrap_err()
            .to_string()
            .contains("declared TLS symbol")
    );
}

//! DWARF 的跨对象地址引用保留正式声明，定义仍由另一对象独立拥有。
use forge_abi_model::LinkRelocTable;
use forge_codegen::DataAccess;
use forge_ir::Endianness;
use forge_ir::ir::symbol::SymbolInfo;
use forge_object::{
    DebugRelocation, DebugSection, ObjectData, ObjectInitializer, ObjectInput, ObjectLayout,
    TargetConfig,
};
use object::{Architecture, BinaryFormat, Object, ObjectSection, ObjectSymbol};

#[test]
fn debug_only_external_data_keeps_one_declared_symbol_in_each_format() {
    for (format, architecture, endian, width) in [
        (
            BinaryFormat::Coff,
            Architecture::I386,
            object::Endianness::Little,
            4,
        ),
        (
            BinaryFormat::Coff,
            Architecture::X86_64,
            object::Endianness::Little,
            8,
        ),
        (
            BinaryFormat::Elf,
            Architecture::Riscv32,
            object::Endianness::Little,
            4,
        ),
        (
            BinaryFormat::Elf,
            Architecture::Aarch64,
            object::Endianness::Big,
            8,
        ),
        (
            BinaryFormat::MachO,
            Architecture::X86_64,
            object::Endianness::Little,
            8,
        ),
    ] {
        let target = TargetConfig::new(format, architecture, endian).unwrap();
        let symbol = SymbolInfo::default();
        let input = ObjectInput {
            endianness: if endian == object::Endianness::Little {
                Endianness::Little
            } else {
                Endianness::Big
            },
            functions: vec![],
            comdats: &[],
            data: vec![ObjectData {
                name: "shared_data",
                addr_space: 0,
                size: 26,
                allocation_size: 26,
                alignment: 1,
                access: DataAccess::ReadOnly,
                initializer: ObjectInitializer::Declaration,
                symbol: &symbol,
                relocations: &[],
                is_ifunc: false,
            }],
        };
        let section = DebugSection {
            name: ".debug_info".into(),
            data: vec![0; width],
            relocations: vec![DebugRelocation::address(0, width as u8, "shared_data", 17)],
        };
        let bytes = ObjectLayout::new(&target, &input, &LinkRelocTable::default())
            .unwrap()
            .finish(&[section])
            .unwrap();
        let object = object::File::parse(bytes.as_slice()).unwrap();
        let expected_name = if format == BinaryFormat::MachO
            || (format == BinaryFormat::Coff && architecture == Architecture::I386)
        {
            "_shared_data"
        } else {
            "shared_data"
        };
        let symbols: Vec<_> = object
            .symbols()
            .filter(|symbol| symbol.name() == Ok(expected_name))
            .collect();
        assert_eq!(
            symbols.len(),
            1,
            "{format:?}/{architecture:?}: {:?}",
            object
                .symbols()
                .map(|symbol| symbol.name())
                .collect::<Vec<_>>()
        );
        assert!(symbols[0].is_undefined());
        let name = if format == BinaryFormat::MachO {
            "__debug_info"
        } else {
            ".debug_info"
        };
        let section = object.section_by_name(name).unwrap();
        let relocations: Vec<_> = section.relocations().collect();
        assert_eq!(relocations.len(), 1);
        let object::RelocationTarget::Symbol(index) = relocations[0].1.target() else {
            panic!("地址须保留符号身份")
        };
        assert_eq!(
            object.symbol_by_index(index).unwrap().name().unwrap(),
            expected_name
        );
        // 未显式登记的名字仍失败；调试地址不能绕过声明所有权。
        let missing = DebugSection {
            name: ".debug_info".into(),
            data: vec![0; width],
            relocations: vec![DebugRelocation::address(0, width as u8, "missing", 0)],
        };
        assert!(
            ObjectLayout::new(&target, &input, &LinkRelocTable::default())
                .unwrap()
                .finish(&[missing])
                .is_err()
        );
    }
}

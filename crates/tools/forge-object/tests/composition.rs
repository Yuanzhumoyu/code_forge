//! 合成回归检查独立解析后的段、符号身份与 addend；原始组成对象始终保持不变。
use forge_object::{TargetConfig, compose_objects};
use object::write::{Object as Writer, Relocation, Symbol, SymbolSection};
use object::{
    Architecture, BinaryFormat, Endianness, RelocationEncoding, RelocationFlags, RelocationKind,
    SectionKind, SymbolFlags, SymbolKind, SymbolScope,
};
use object::{Object, ObjectComdat, ObjectSection, ObjectSymbol};

fn pair(format: BinaryFormat) -> (Vec<u8>, Vec<u8>) {
    let mut caller = Writer::new(format, Architecture::X86_64, Endianness::Little);
    let code = caller.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
    caller.append_section_data(code, &[0xe8, 7, 0, 0, 0, 0xc3], 16);
    let callee = caller.add_symbol(Symbol {
        name: b"callee".to_vec(),
        value: 0,
        size: 0,
        kind: SymbolKind::Text,
        scope: SymbolScope::Unknown,
        weak: false,
        section: SymbolSection::Undefined,
        flags: SymbolFlags::None,
    });
    caller
        .add_relocation(
            code,
            Relocation {
                offset: 1,
                symbol: callee,
                addend: -4,
                flags: RelocationFlags::Generic {
                    kind: RelocationKind::Relative,
                    encoding: RelocationEncoding::Generic,
                    size: 32,
                },
            },
        )
        .unwrap();
    caller.add_symbol(Symbol {
        name: b"local".to_vec(),
        value: 5,
        size: 1,
        kind: SymbolKind::Text,
        scope: SymbolScope::Compilation,
        weak: false,
        section: SymbolSection::Section(code),
        flags: SymbolFlags::None,
    });
    let mut callee_obj = Writer::new(format, Architecture::X86_64, Endianness::Little);
    let text = callee_obj.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
    callee_obj.append_section_data(text, &[0xc3], 32);
    callee_obj.add_symbol(Symbol {
        name: b"callee".to_vec(),
        value: 0,
        size: 1,
        kind: SymbolKind::Text,
        scope: SymbolScope::Linkage,
        weak: false,
        section: SymbolSection::Section(text),
        flags: SymbolFlags::None,
    });
    callee_obj.add_symbol(Symbol {
        name: b"local".to_vec(),
        value: 0,
        size: 1,
        kind: SymbolKind::Text,
        scope: SymbolScope::Compilation,
        weak: false,
        section: SymbolSection::Section(text),
        flags: SymbolFlags::None,
    });
    let bss = callee_obj.add_section(Vec::new(), b".bss".to_vec(), SectionKind::UninitializedData);
    callee_obj.append_section_bss(bss, 8192, 4096);
    (caller.write().unwrap(), callee_obj.write().unwrap())
}

#[test]
fn preserves_sections_local_scope_and_relocation_identity() {
    for (format, target) in [
        (
            BinaryFormat::Coff,
            (
                object::BinaryFormat::Coff,
                object::Architecture::X86_64,
                object::Endianness::Little,
            ),
        ),
        (
            BinaryFormat::Elf,
            (
                object::BinaryFormat::Elf,
                object::Architecture::X86_64,
                object::Endianness::Little,
            ),
        ),
    ] {
        let config = TargetConfig::new(target.0, target.1, target.2).unwrap();
        let (caller, callee) = pair(format);
        for inputs in [
            [caller.as_slice(), callee.as_slice()],
            [callee.as_slice(), caller.as_slice()],
        ] {
            let bytes = compose_objects(&config, &inputs).unwrap();
            assert_eq!(bytes, compose_objects(&config, &inputs).unwrap());
            let out = object::File::parse(bytes.as_slice()).unwrap();
            let defs: Vec<_> = out
                .symbols()
                .filter(|s| s.name().unwrap() == "callee")
                .collect();
            assert_eq!(defs.len(), 1);
            assert!(!defs[0].is_undefined());
            assert_eq!(
                out.symbols()
                    .filter(|s| s.name().unwrap() == "local")
                    .count(),
                2
            );
            let code = out
                .sections()
                .find(|s| s.data().unwrap().first() == Some(&0xe8))
                .unwrap();
            let (offset, reloc) = code.relocations().next().unwrap();
            assert_eq!(offset, 1);
            assert_eq!(
                reloc.target(),
                object::RelocationTarget::Symbol(defs[0].index())
            );
            assert_eq!(reloc.addend(), -4);
            assert_eq!(&code.data().unwrap()[1..5], &[7, 0, 0, 0]);
            let data = out.section_by_name(".bss").unwrap();
            assert_eq!((data.size(), data.align()), (8192, 4096));
            assert_eq!(data.data().unwrap(), &[]);
        }
    }
}

#[test]
fn rejects_duplicate_and_mixed_target_without_output() {
    let config = TargetConfig::new(
        object::BinaryFormat::Coff,
        object::Architecture::X86_64,
        object::Endianness::Little,
    )
    .unwrap();
    let (caller, callee) = pair(BinaryFormat::Coff);
    let before = callee.clone();
    assert!(
        compose_objects(&config, &[&callee, &callee])
            .unwrap_err()
            .to_string()
            .contains("duplicate definition")
    );
    assert_eq!(callee, before);
    let (_, elf) = pair(BinaryFormat::Elf);
    assert!(compose_objects(&config, &[&caller, &elf]).is_err());
    assert!(compose_objects(&config, &[b"not an object"]).is_err());
    assert!(compose_objects(&config, &[]).is_err());
}

#[test]
fn comdat_association_survives_section_renumbering() {
    for (format, target) in [
        (
            BinaryFormat::Coff,
            (
                object::BinaryFormat::Coff,
                object::Architecture::X86_64,
                object::Endianness::Little,
            ),
        ),
        (
            BinaryFormat::Elf,
            (
                object::BinaryFormat::Elf,
                object::Architecture::X86_64,
                object::Endianness::Little,
            ),
        ),
    ] {
        let config = TargetConfig::new(target.0, target.1, target.2).unwrap();
        let mut obj = Writer::new(format, Architecture::X86_64, Endianness::Little);
        let code = obj.add_section(Vec::new(), b".text$group".to_vec(), SectionKind::Text);
        obj.append_section_data(code, &[0xc3], 16);
        let data = obj.add_section(Vec::new(), b".data$group".to_vec(), SectionKind::Data);
        obj.append_section_data(data, &[7; 8], 8);
        obj.section_symbol(code);
        obj.section_symbol(data);
        let symbol = obj.add_symbol(Symbol {
            name: b"group_entry".to_vec(),
            value: 0,
            size: 1,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(code),
            flags: SymbolFlags::None,
        });
        obj.add_comdat(object::write::Comdat {
            kind: object::ComdatKind::Any,
            symbol,
            sections: vec![code, data],
        });
        let group = obj.write().unwrap();
        let (prefix, _) = pair(format);
        let composed = compose_objects(&config, &[&prefix, &group]).unwrap();
        let file = object::File::parse(composed.as_slice()).unwrap();
        let groups: Vec<_> = file.comdats().collect();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].kind(), object::ComdatKind::Any);
        assert_eq!(
            file.symbol_by_index(groups[0].symbol())
                .unwrap()
                .name()
                .unwrap(),
            "group_entry"
        );
        let names: Vec<_> = groups[0]
            .sections()
            .map(|s| file.section_by_index(s).unwrap().name().unwrap())
            .collect();
        assert_eq!(names, [".text$group", ".data$group"]);
    }
}

#[test]
fn rejects_relocations_that_extend_past_the_section() {
    let config = TargetConfig::new(
        object::BinaryFormat::Coff,
        object::Architecture::X86_64,
        object::Endianness::Little,
    )
    .unwrap();
    let mut obj = Writer::new(BinaryFormat::Coff, Architecture::X86_64, Endianness::Little);
    let code = obj.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
    obj.append_section_data(code, &[0; 4], 1);
    let target = obj.add_symbol(Symbol {
        name: b"extern_data".to_vec(),
        value: 0,
        size: 0,
        kind: SymbolKind::Data,
        scope: SymbolScope::Linkage,
        weak: false,
        section: SymbolSection::Undefined,
        flags: SymbolFlags::None,
    });
    obj.add_relocation(
        code,
        Relocation {
            offset: 3,
            symbol: target,
            addend: 0,
            flags: RelocationFlags::Generic {
                kind: RelocationKind::Absolute,
                encoding: RelocationEncoding::Generic,
                size: 64,
            },
        },
    )
    .unwrap();
    assert!(
        compose_objects(&config, &[&obj.write().unwrap()])
            .unwrap_err()
            .to_string()
            .contains("relocation offset")
    );
}

#[test]
fn elf_preserves_link_order_flags_and_merge_entry_size() {
    let config = TargetConfig::new(
        object::BinaryFormat::Elf,
        object::Architecture::X86_64,
        object::Endianness::Little,
    )
    .unwrap();
    let mut obj = Writer::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
    let data = obj.add_section(Vec::new(), b".ordered".to_vec(), SectionKind::ReadOnlyData);
    obj.append_section_data(data, &[0; 8], 8);
    obj.section_mut(data).flags = object::SectionFlags::Elf {
        sh_type: object::elf::SHT_PROGBITS,
        sh_flags: object::elf::SHF_ALLOC | object::elf::SHF_LINK_ORDER,
    };
    let bytes = obj.write().unwrap();
    let composed = compose_objects(&config, &[&bytes]).unwrap();
    let input = object::File::parse(bytes.as_slice()).unwrap();
    let output = object::File::parse(composed.as_slice()).unwrap();
    assert_eq!(
        input.section_by_name(".ordered").unwrap().flags(),
        output.section_by_name(".ordered").unwrap().flags()
    );

    // 固定元素的合并粒度不是字符串长度，也不能被普通 writer 的默认0抹除。
    obj.section_mut(data).flags = object::SectionFlags::Elf {
        sh_type: object::elf::SHT_PROGBITS,
        sh_flags: object::elf::SHF_ALLOC | object::elf::SHF_MERGE,
    };
    let mut bytes = obj.write().unwrap();
    let table = u64::from_le_bytes(bytes[40..48].try_into().unwrap()) as usize;
    let first_section = table + 64;
    bytes[first_section + 56..first_section + 64].copy_from_slice(&8u64.to_le_bytes());
    let composed = compose_objects(&config, &[&bytes]).unwrap();
    let object::File::Elf64(file) = object::File::parse(composed.as_slice()).unwrap() else {
        unreachable!()
    };
    use object::read::elf::SectionHeader;
    let ordered = file.section_by_name(".ordered").unwrap();
    assert_eq!(
        file.elf_section_table()
            .section(ordered.index())
            .unwrap()
            .sh_entsize(file.endian()),
        8
    );
}

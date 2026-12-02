//! 用目标对象的独立读取结果检查组生存期、数据内容和重定位归属；
//! 32 位与大端样本验证对象格式通用性，不宣称相应 ISA 已完成后端执行验收。

use forge_object::{TargetConfig, compose_objects};
use object::write::{Comdat, Object as Writer, Relocation, Symbol, SymbolSection};
use object::{
    Architecture, BinaryFormat, ComdatKind, Endianness, Object, ObjectComdat, ObjectSection,
    ObjectSymbol, RelocationEncoding, RelocationFlags, RelocationKind, SectionKind, SymbolFlags,
    SymbolKind, SymbolScope,
};

fn symbol(name: &[u8], section: SymbolSection, weak: bool) -> Symbol {
    Symbol {
        name: name.to_vec(),
        value: 0,
        size: 0,
        kind: SymbolKind::Data,
        scope: SymbolScope::Dynamic,
        weak,
        section,
        flags: SymbolFlags::None,
    }
}

fn targets() -> impl Iterator<Item = (BinaryFormat, Architecture, Endianness)> {
    [
        (BinaryFormat::Coff, Architecture::I386, Endianness::Little),
        (BinaryFormat::Coff, Architecture::X86_64, Endianness::Little),
        (BinaryFormat::Elf, Architecture::I386, Endianness::Little),
        (BinaryFormat::Elf, Architecture::X86_64, Endianness::Little),
        (BinaryFormat::Elf, Architecture::PowerPc64, Endianness::Big),
    ]
    .into_iter()
}

fn group(
    target: (BinaryFormat, Architecture, Endianness),
    kind: ComdatKind,
    marker: u8,
    size: usize,
    outside_local_reference: bool,
) -> Vec<u8> {
    let (format, arch, endian) = target;
    let mut out = Writer::new(format, arch, endian);
    out.mangling = object::write::Mangling::None;
    // 特意先创建关联段：选择 Largest 时不能拿成员迭代器的第一个段作为主段。
    let data = out.add_section(vec![], b".data$associated".to_vec(), SectionKind::Data);
    let code = out.add_section(vec![], b".text$selected".to_vec(), SectionKind::Text);
    let width = usize::from(arch.address_size().unwrap().bytes());
    out.append_section_data(data, &vec![0; width], width as u64);
    out.append_section_data(code, &vec![marker; size], 1);
    out.section_symbol(data);
    out.section_symbol(code);
    let selected = out.add_symbol(symbol(b"selected", SymbolSection::Section(code), false));
    let mut local = symbol(b"local", SymbolSection::Section(code), false);
    local.scope = SymbolScope::Compilation;
    let local = out.add_symbol(local);
    out.add_relocation(
        data,
        Relocation {
            offset: 0,
            symbol: local,
            addend: 0,
            flags: RelocationFlags::Generic {
                kind: RelocationKind::Absolute,
                encoding: RelocationEncoding::Generic,
                size: (width * 8) as u8,
            },
        },
    )
    .unwrap();
    out.add_comdat(Comdat {
        kind,
        symbol: selected,
        sections: vec![code, data],
    });
    if outside_local_reference {
        let other = out.add_section(vec![], b".data$outside".to_vec(), SectionKind::Data);
        out.append_section_data(other, &vec![0; width], width as u64);
        out.add_relocation(
            other,
            Relocation {
                offset: 0,
                symbol: local,
                addend: 0,
                flags: RelocationFlags::Generic {
                    kind: RelocationKind::Absolute,
                    encoding: RelocationEncoding::Generic,
                    size: (width * 8) as u8,
                },
            },
        )
        .unwrap();
    }
    out.write().unwrap()
}

fn selected_marker(bytes: &[u8]) -> u8 {
    let file = object::File::parse(bytes).unwrap();
    let selected = file
        .symbols()
        .find(|s| s.name() == Ok("selected"))
        .unwrap_or_else(|| {
            panic!(
                "missing selected in {:?}: {:?}",
                file.format(),
                file.symbols()
                    .map(|s| (
                        s.index(),
                        s.name().map(str::to_owned),
                        s.section(),
                        s.flags()
                    ))
                    .collect::<Vec<_>>()
            )
        });
    file.section_by_index(selected.section_index().unwrap())
        .unwrap()
        .data()
        .unwrap()[0]
}

#[test]
fn any_group_discards_all_losing_sections_and_keeps_winner_relocations() {
    for target in targets() {
        let a = group(target, ComdatKind::Any, 17, 6, false);
        let b = group(target, ComdatKind::Any, 29, 6, false);
        let config = TargetConfig::from_object(&a).unwrap();
        for (inputs, expected) in [
            ([a.as_slice(), b.as_slice()], 17),
            ([b.as_slice(), a.as_slice()], 29),
        ] {
            let bytes = compose_objects(&config, &inputs).unwrap();
            assert_eq!(selected_marker(&bytes), expected);
            let file = object::File::parse(bytes.as_slice()).unwrap();
            assert_eq!(file.comdats().count(), 1);
            assert_eq!(
                file.sections()
                    .filter(|s| s.name() == Ok(".text$selected"))
                    .count(),
                1
            );
            assert_eq!(
                file.sections()
                    .filter(|s| s.name() == Ok(".data$associated"))
                    .count(),
                1
            );
            let local = file.symbols().find(|s| s.name() == Ok("local")).unwrap();
            assert_eq!(
                file.symbols().filter(|s| s.name() == Ok("local")).count(),
                1
            );
            let data = file.section_by_name(".data$associated").unwrap();
            let (_, reloc) = data.relocations().next().unwrap();
            assert_eq!(
                reloc.target(),
                object::RelocationTarget::Symbol(local.index())
            );
            assert_eq!(
                file.section_by_index(local.section_index().unwrap())
                    .unwrap()
                    .data()
                    .unwrap()[0],
                expected
            );
            assert_eq!(bytes, compose_objects(&config, &inputs).unwrap());
        }
    }
}

#[test]
fn largest_uses_leader_size_and_removes_the_old_associated_data() {
    for arch in [Architecture::I386, Architecture::X86_64] {
        let target = (BinaryFormat::Coff, arch, Endianness::Little);
        let small = group(target, ComdatKind::Largest, 17, 6, false);
        let large = group(target, ComdatKind::Largest, 29, 13, false);
        let config = TargetConfig::from_object(&small).unwrap();
        for inputs in [
            [small.as_slice(), large.as_slice()],
            [large.as_slice(), small.as_slice()],
        ] {
            let bytes = compose_objects(&config, &inputs).unwrap();
            assert_eq!(selected_marker(&bytes), 29);
            let file = object::File::parse(bytes.as_slice()).unwrap();
            assert_eq!(file.section_by_name(".text$selected").unwrap().size(), 13);
            assert_eq!(
                file.sections()
                    .filter(|s| s.name() == Ok(".data$associated"))
                    .count(),
                1
            );
            assert_eq!(file.comdats().next().unwrap().kind(), ComdatKind::Largest);
        }
        let any = group(target, ComdatKind::Any, 31, 6, false);
        for inputs in [
            [any.as_slice(), large.as_slice()],
            [large.as_slice(), any.as_slice()],
        ] {
            let bytes = compose_objects(&config, &inputs).unwrap();
            assert_eq!(selected_marker(&bytes), 29);
            assert_eq!(
                object::File::parse(bytes.as_slice())
                    .unwrap()
                    .comdats()
                    .next()
                    .unwrap()
                    .kind(),
                ComdatKind::Largest
            );
        }
    }
}

#[test]
fn comdat_constraints_reject_mismatches_without_changing_inputs() {
    let target = (BinaryFormat::Coff, Architecture::I386, Endianness::Little);
    for (kind, right_marker, right_size, message) in [
        (ComdatKind::NoDuplicates, 17, 6, "duplicate COMDAT"),
        (ComdatKind::SameSize, 17, 7, "size mismatch"),
        (ComdatKind::ExactMatch, 29, 6, "contents mismatch"),
        (ComdatKind::Newest, 17, 6, "unsupported COMDAT"),
    ] {
        let a = group(target, kind, 17, 6, false);
        let b = group(target, kind, right_marker, right_size, false);
        let original = (a.clone(), b.clone());
        let config = TargetConfig::from_object(&a).unwrap();
        assert!(
            compose_objects(&config, &[&a, &b])
                .unwrap_err()
                .to_string()
                .contains(message)
        );
        assert_eq!((a, b), original);
    }
    for kind in [ComdatKind::SameSize, ComdatKind::ExactMatch] {
        let a = group(target, kind, 17, 6, false);
        let config = TargetConfig::from_object(&a).unwrap();
        assert_eq!(
            selected_marker(&compose_objects(&config, &[&a, &a]).unwrap()),
            17
        );
    }
}

#[test]
fn surviving_reference_to_a_discarded_local_symbol_is_rejected() {
    for target in targets() {
        let a = group(target, ComdatKind::Any, 17, 6, false);
        let b = group(target, ComdatKind::Any, 29, 6, true);
        let config = TargetConfig::from_object(&a).unwrap();
        // 丢弃段内部的引用也会被丢弃；普通存活段的 local 引用没有跨输入身份，
        // 必须报错，不能按同名符号或同偏移绑定到第一个输入。
        assert!(
            compose_objects(&config, &[&a, &b])
                .unwrap_err()
                .to_string()
                .contains("missing relocation symbol")
        );
        assert_eq!(
            selected_marker(&compose_objects(&config, &[&b, &a]).unwrap()),
            29
        );
    }
}

fn elf_definition(
    arch: Architecture,
    endian: Endianness,
    weak: bool,
    common: Option<(u64, u64)>,
    marker: u8,
) -> Vec<u8> {
    let mut out = Writer::new(BinaryFormat::Elf, arch, endian);
    let mut s = if common.is_some() {
        symbol(b"selected", SymbolSection::Common, weak)
    } else {
        let data = out.add_section(vec![], b".data".to_vec(), SectionKind::Data);
        out.append_section_data(data, &[marker; 8], 1);
        symbol(b"selected", SymbolSection::Section(data), weak)
    };
    if let Some((size, align)) = common {
        s.size = size;
        s.value = align;
    }
    out.add_symbol(s);
    out.write().unwrap()
}

#[test]
fn elf_weak_and_common_selection_preserves_target_binding_size_and_alignment() {
    for (arch, endian) in [
        (Architecture::I386, Endianness::Little),
        (Architecture::X86_64, Endianness::Little),
        (Architecture::PowerPc64, Endianness::Big),
    ] {
        let weak = elf_definition(arch, endian, true, None, 17);
        let strong = elf_definition(arch, endian, false, None, 29);
        let config = TargetConfig::from_object(&weak).unwrap();
        for inputs in [
            [weak.as_slice(), strong.as_slice()],
            [strong.as_slice(), weak.as_slice()],
        ] {
            let bytes = compose_objects(&config, &inputs).unwrap();
            assert_eq!(selected_marker(&bytes), 29);
            assert!(
                !object::File::parse(bytes.as_slice())
                    .unwrap()
                    .symbols()
                    .find(|s| s.name() == Ok("selected"))
                    .unwrap()
                    .is_weak()
            );
        }
        let duplicate = elf_definition(arch, endian, true, None, 31);
        assert_eq!(
            selected_marker(&compose_objects(&config, &[&weak, &duplicate]).unwrap()),
            17
        );
        assert!(
            compose_objects(&config, &[&strong, &strong])
                .unwrap_err()
                .to_string()
                .contains("duplicate definition")
        );
        let a = elf_definition(arch, endian, false, Some((32, 4)), 0);
        let b = elf_definition(arch, endian, false, Some((8, 16)), 0);
        let weak_common = elf_definition(arch, endian, true, Some((64, 32)), 0);
        for inputs in [
            [weak_common.as_slice(), b.as_slice()],
            [b.as_slice(), weak_common.as_slice()],
        ] {
            let bytes = compose_objects(&config, &inputs).unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            let s = file.symbols().find(|s| s.name() == Ok("selected")).unwrap();
            assert!(!s.is_weak());
            assert_eq!(s.size(), 64);
        }
        for inputs in [[a.as_slice(), b.as_slice()], [b.as_slice(), a.as_slice()]] {
            let bytes = compose_objects(&config, &inputs).unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            let s = file.symbols().find(|s| s.name() == Ok("selected")).unwrap();
            assert!(s.is_common());
            assert_eq!(s.size(), 32);
            // common 的 address 接口按约定返回0；直接读取 st_value 的目标对齐。
            match &file {
                object::File::Elf32(f) => assert_eq!(common_alignment(f, s.index()), 16),
                object::File::Elf64(f) => assert_eq!(common_alignment(f, s.index()), 16),
                _ => panic!("ELF required"),
            }
        }
        for input in [&weak, &strong] {
            for inputs in [
                [a.as_slice(), input.as_slice()],
                [input.as_slice(), a.as_slice()],
            ] {
                let bytes = compose_objects(&config, &inputs).unwrap();
                let file = object::File::parse(bytes.as_slice()).unwrap();
                assert_eq!(
                    file.symbols()
                        .find(|s| s.name() == Ok("selected"))
                        .unwrap()
                        .is_common(),
                    input == &weak
                );
            }
        }
    }
}

fn common_alignment<Elf: object::read::elf::FileHeader>(
    file: &object::read::elf::ElfFile<'_, Elf>,
    index: object::SymbolIndex,
) -> u64 {
    use object::read::elf::Sym;
    file.elf_symbol_table()
        .symbol(index)
        .unwrap()
        .st_value(file.endian())
        .into()
}

fn coff_aliases(aliases: &[(&[u8], u32, object::pe::WeakExternSearch)], value: u32) -> Vec<u8> {
    use object::{pe, write::coff as raw};
    let mut bytes = Vec::new();
    let mut out = raw::Writer::new(&mut bytes);
    let mut names = Vec::new();
    for &(name, _, _) in aliases {
        names.push(out.add_name(name));
        out.reserve_symbol_index();
        out.reserve_aux_weak_external();
    }
    let constant = out.add_name(b"fallback");
    out.reserve_symbol_index();
    out.reserve_file_header();
    out.reserve_section_headers(0);
    out.reserve_symtab_strtab().unwrap();
    out.write_file_header(raw::FileHeader {
        machine: pe::IMAGE_FILE_MACHINE_I386,
        time_date_stamp: 0,
        characteristics: pe::FileFlags(0),
    })
    .unwrap();
    for (index, &(_, target, search)) in aliases.iter().enumerate() {
        out.write_symbol(raw::Symbol {
            name: names[index],
            value: 0,
            section_number: pe::IMAGE_SYM_UNDEFINED,
            typ: pe::SymbolType(0),
            storage_class: pe::IMAGE_SYM_CLASS_WEAK_EXTERNAL,
            number_of_aux_symbols: 1,
        });
        out.write_aux_weak_external(raw::AuxSymbolWeak {
            weak_default_sym_index: target,
            weak_search_type: search,
        });
    }
    out.write_symbol(raw::Symbol {
        name: constant,
        value,
        section_number: pe::IMAGE_SYM_ABSOLUTE,
        typ: pe::SymbolType(0),
        storage_class: pe::IMAGE_SYM_CLASS_EXTERNAL,
        number_of_aux_symbols: 0,
    });
    out.write_strtab();
    bytes
}

#[test]
fn coff_alias_chain_preserves_fallback_indices_and_search_strategies() {
    use object::{endian::LittleEndian as LE, pe};
    let input = coff_aliases(
        &[
            (b"selected", 2, pe::IMAGE_WEAK_EXTERN_SEARCH_ALIAS),
            (b"middle", 4, pe::IMAGE_WEAK_EXTERN_SEARCH_NOLIBRARY),
        ],
        17,
    );
    let config = TargetConfig::from_object(&input).unwrap();
    let mut bytes = compose_objects(&config, &[&input]).unwrap();
    // 组合两次仍保留同一真实回退链；不能生成 .weak.<name> 的替代默认身份。
    for _ in 0..2 {
        let object::File::Coff(file) = object::File::parse(bytes.as_slice()).unwrap() else {
            panic!("COFF")
        };
        assert_eq!(file.symbols().count(), 3);
        for (name, fallback, expected_search) in [
            ("selected", "middle", pe::IMAGE_WEAK_EXTERN_SEARCH_ALIAS),
            ("middle", "fallback", pe::IMAGE_WEAK_EXTERN_SEARCH_NOLIBRARY),
        ] {
            let s = file.symbols().find(|s| s.name() == Ok(name)).unwrap();
            assert!(s.is_weak());
            let aux = file
                .coff_symbol_table()
                .aux_weak_external(s.index())
                .unwrap();
            assert_eq!(aux.weak_search_type.get(LE), expected_search);
            let target = file
                .symbol_by_index(object::SymbolIndex(
                    aux.weak_default_sym_index.get(LE) as usize
                ))
                .unwrap();
            assert_eq!(target.name().unwrap(), fallback);
        }
        let s = file.symbols().find(|s| s.name() == Ok("fallback")).unwrap();
        use object::read::coff::Symbol;
        assert_eq!(
            file.coff_symbol_table().symbol(s.index()).unwrap().value(),
            17
        );
        bytes = compose_objects(&config, &[&bytes]).unwrap();
    }
}

#[test]
fn coff_alias_validation_rejects_cycles_aux_indices_and_unknown_search() {
    use object::pe;
    for (aliases, message) in [
        (
            vec![(
                b"selected".as_slice(),
                0,
                pe::IMAGE_WEAK_EXTERN_SEARCH_ALIAS,
            )],
            "cyclic COFF",
        ),
        (
            vec![
                (
                    b"selected".as_slice(),
                    2,
                    pe::IMAGE_WEAK_EXTERN_SEARCH_ALIAS,
                ),
                (b"middle".as_slice(), 0, pe::IMAGE_WEAK_EXTERN_SEARCH_ALIAS),
            ],
            "cyclic COFF",
        ),
        (
            vec![(
                b"selected".as_slice(),
                1,
                pe::IMAGE_WEAK_EXTERN_SEARCH_ALIAS,
            )],
            "missing weak fallback",
        ),
        (
            vec![(
                b"selected".as_slice(),
                99,
                pe::IMAGE_WEAK_EXTERN_SEARCH_ALIAS,
            )],
            "missing weak fallback",
        ),
        (
            vec![(b"selected".as_slice(), 2, pe::WeakExternSearch(99))],
            "unsupported COFF weak search",
        ),
    ] {
        let input = coff_aliases(&aliases, 17);
        let config = TargetConfig::from_object(&input).unwrap();
        assert!(
            compose_objects(&config, &[&input])
                .unwrap_err()
                .to_string()
                .contains(message)
        );
    }
    // 同名弱源带不同策略不是“任选定义”，必须保留每个输入的查找契约并拒绝冲突。
    let a = coff_aliases(&[(b"selected", 2, pe::IMAGE_WEAK_EXTERN_SEARCH_ALIAS)], 17);
    let b = coff_aliases(
        &[(b"selected", 2, pe::IMAGE_WEAK_EXTERN_SEARCH_LIBRARY)],
        17,
    );
    // 使用不同的回退符号拼写，避免重复强定义先于别名检查终结事务。
    let mut b = b;
    let start = b.windows(8).position(|w| w == b"fallback").unwrap();
    b[start..start + 8].copy_from_slice(b"otherone");
    let config = TargetConfig::from_object(&a).unwrap();
    assert!(
        compose_objects(&config, &[&a, &b])
            .unwrap_err()
            .to_string()
            .contains("conflicting COFF weak aliases")
    );
}

#[test]
fn coff_nested_association_keeps_original_parent_and_follows_group_selection() {
    use object::{endian::LittleEndian as LE, pe};
    let target = (BinaryFormat::Coff, Architecture::X86_64, Endianness::Little);
    let input = group(target, ComdatKind::Any, 17, 6, false);
    // 由原生辅助记录构造一条二级关联关系：第二个 data 段原先附属主段，
    // 此处改为附属第一 data 段，生产出口必须保留这个父索引。
    let mut out = Writer::new(BinaryFormat::Coff, Architecture::X86_64, Endianness::Little);
    out.mangling = object::write::Mangling::None;
    let code = out.add_section(vec![], b".text$selected".to_vec(), SectionKind::Text);
    let data = out.add_section(vec![], b".data$parent".to_vec(), SectionKind::Data);
    let child = out.add_section(vec![], b".data$child".to_vec(), SectionKind::Data);
    for s in [code, data, child] {
        out.append_section_data(s, &[29; 6], 1);
        out.section_symbol(s);
    }
    let leader = out.add_symbol(symbol(b"selected", SymbolSection::Section(code), false));
    out.add_comdat(Comdat {
        kind: ComdatKind::Any,
        symbol: leader,
        sections: vec![code, data, child],
    });
    let mut nested = out.write().unwrap();
    let object::File::Coff(f) = object::File::parse(nested.as_slice()).unwrap() else {
        panic!("COFF")
    };
    let child_symbol = f
        .symbols()
        .find(|s| s.name() == Ok(".data$child"))
        .unwrap()
        .index();
    let parent = f.section_by_name(".data$parent").unwrap().index();
    let table = f.coff_header().pointer_to_symbol_table.get(LE) as usize;
    let aux = table + (child_symbol.0 + 1) * std::mem::size_of::<pe::ImageSymbol>();
    nested[aux + 12..aux + 14].copy_from_slice(&(parent.0 as u16).to_le_bytes());
    let config = TargetConfig::from_object(&nested).unwrap();
    let bytes = compose_objects(&config, &[&nested, &input]).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(selected_marker(&bytes), 29);
    let parent = file.section_by_name(".data$parent").unwrap().index();
    let child = file
        .symbols()
        .find(|s| s.name() == Ok(".data$child"))
        .unwrap();
    assert!(
        matches!(child.flags(), SymbolFlags::CoffSection { associative_section: Some(p), .. } if p == parent)
    );
    let discarded = compose_objects(&config, &[&input, &nested]).unwrap();
    let file = object::File::parse(discarded.as_slice()).unwrap();
    assert!(file.section_by_name(".data$child").is_none());
    assert!(file.section_by_name(".data$parent").is_none());
    assert_eq!(file.comdats().next().unwrap().sections().count(), 2);
}

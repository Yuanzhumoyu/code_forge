//! 重建表的属性依靠ELF头、链接关系和扩展索引表身份，不依赖标准段名或宿主布局。
//! 四种ELF类别、共享名字表和被引用的可选表都通过真实输入／输出索引核对。

use forge_object::{TargetConfig, compose_objects};
use object::read::elf::{AttributesSection, FileHeader, SectionHeader};
use object::write::{Object as Writer, Symbol, SymbolSection, elf::AttributesWriter};
use object::{Architecture, BinaryFormat, Endian, Endianness, Object, ObjectSection, ObjectSymbol};
use object::{SectionKind, SymbolKind, SymbolScope, elf};

#[derive(Clone, Copy, PartialEq, Eq)]
enum OptionalTable {
    Absent,
    Attribute,
    Header,
}

fn locations<Elf: FileHeader>(file: &object::read::elf::ElfFile<'_, Elf>) -> [u32; 3] {
    [
        file.elf_symbol_table().section().0 as u32,
        file.elf_symbol_table().string_section().0 as u32,
        file.elf_header()
            .shstrndx(file.endian(), file.data())
            .unwrap(),
    ]
}

fn fixture(architecture: Architecture, endian: Endianness, optional: OptionalTable) -> Vec<u8> {
    let mut out = Writer::new(BinaryFormat::Elf, architecture, endian);
    let data = out.add_section(Vec::new(), b".data".to_vec(), SectionKind::Data);
    out.append_section_data(data, &[1, 2, 3, 4], 4);
    out.add_symbol(Symbol {
        name: b".data".to_vec(),
        value: 0,
        size: 4,
        kind: SymbolKind::Data,
        scope: SymbolScope::Compilation,
        weak: false,
        section: SymbolSection::Section(data),
        flags: object::SymbolFlags::None,
    });
    if optional != OptionalTable::Absent {
        let indices = out.add_section(Vec::new(), b".indices".to_vec(), SectionKind::Other);
        out.section_mut(indices).flags = object::SectionFlags::Elf {
            sh_type: elf::SHT_SYMTAB_SHNDX,
            sh_flags: elf::SectionFlags(0),
        };
        out.append_section_data(indices, &[0; 8], 4);
    }
    let attributes = out.add_section(Vec::new(), b".gnu.attributes".to_vec(), SectionKind::Other);
    out.section_mut(attributes).flags = object::SectionFlags::Elf {
        sh_type: elf::SHT_GNU_ATTRIBUTES,
        sh_flags: elf::SectionFlags(0),
    };
    // 这些等长字符串进入名字表，稍后用于合法重命名表段，证明身份不从拼写产生。
    for name in [b".tableA".as_slice(), b".tableB", b".tableC"] {
        let id = out.add_section(Vec::new(), name.to_vec(), SectionKind::Data);
        out.append_section_data(id, &[], 1);
    }
    let initial = out.write().unwrap();
    let (indices, extended) = match object::File::parse(initial.as_slice()).unwrap() {
        object::File::Elf32(file) => (
            locations(&file),
            file.section_by_name(".indices").map(|s| s.index().0 as u32),
        ),
        object::File::Elf64(file) => (
            locations(&file),
            file.section_by_name(".indices").map(|s| s.index().0 as u32),
        ),
        _ => unreachable!(),
    };
    let mut writer = AttributesWriter::new(endian);
    writer.start_subsection(b"gnu");
    for (index, body) in indices
        .into_iter()
        .zip([vec![4, 1], vec![4, 2], vec![4, 3]])
    {
        writer.start_subsubsection(elf::Tag_Section);
        writer.write_subsubsection_index(index);
        writer.write_subsubsection_index(0);
        writer.write_subsubsection_attributes(&body);
        writer.end_subsubsection();
    }
    if optional == OptionalTable::Attribute {
        writer.start_subsubsection(elf::Tag_Section);
        writer.write_subsubsection_index(extended.unwrap());
        writer.write_subsubsection_index(0);
        writer.write_subsubsection_attributes(&[4, 4]);
        writer.end_subsubsection();
    }
    writer.end_subsection();
    out.append_section_data(attributes, &writer.data(), 1);
    let bytes = out.write().unwrap();
    if optional == OptionalTable::Absent {
        return bytes;
    }
    match object::File::parse(bytes.as_slice()).unwrap() {
        object::File::Elf32(file) => attach_extended_table(&file, &bytes, optional),
        object::File::Elf64(file) => attach_extended_table(&file, &bytes, optional),
        _ => unreachable!(),
    }
}

fn attach_extended_table<Elf: FileHeader>(
    file: &object::read::elf::ElfFile<'_, Elf>,
    bytes: &[u8],
    optional: OptionalTable,
) -> Vec<u8> {
    let mut result = bytes.to_vec();
    let endian = file.endianness();
    let shoff = file.elf_header().e_shoff(file.endian()).into() as usize;
    let stride = file.elf_header().e_shentsize(file.endian()) as usize;
    let link_offset = if file.is_64() { 40 } else { 24 };
    let extended = file.section_by_name(".indices").unwrap();
    let header = shoff + extended.index().0 * stride;
    result[header + link_offset..header + link_offset + 4]
        .copy_from_slice(&endian.write_u32(locations(file)[0]));
    let entry = header + if file.is_64() { 56 } else { 36 };
    let size = if file.is_64() {
        endian.write_u64(4).to_vec()
    } else {
        endian.write_u32(4).to_vec()
    };
    result[entry..entry + size.len()].copy_from_slice(&size);
    let data = file.section_by_name(".data").unwrap().index();
    let symbols = file
        .elf_section_table()
        .section(file.elf_symbol_table().section())
        .unwrap();
    assert_eq!(file.elf_symbol_table().symbols().len(), 2);
    let symbol = symbols.sh_offset(file.endian()).into() as usize
        + symbols.sh_entsize(file.endian()).into() as usize;
    // 输入符号确实消费扩展表；输出低编号必须重编码，不能复制输入的SHN_XINDEX和旧索引。
    let section = symbol + if file.is_64() { 6 } else { 14 };
    result[section..section + 2].copy_from_slice(&endian.write_u16(elf::SHN_XINDEX.0));
    let extended_data = extended.file_range().unwrap().0 as usize + 4;
    result[extended_data..extended_data + 4].copy_from_slice(&endian.write_u32(data.0 as u32));
    if optional == OptionalTable::Header {
        // 头字段独立要求可选表存在，属性集合本身不引用扩展表。
        let header = shoff + data.0 * stride;
        let flags = elf::SHF_LINK_ORDER.0 | elf::SHF_INFO_LINK.0;
        let flags = if file.is_64() {
            endian.write_u64(flags).to_vec()
        } else {
            endian.write_u32(flags as u32).to_vec()
        };
        result[header + 8..header + 8 + flags.len()].copy_from_slice(&flags);
        for offset in [link_offset, link_offset + 4] {
            result[header + offset..header + offset + 4]
                .copy_from_slice(&endian.write_u32(extended.index().0 as u32));
        }
    }
    result
}

fn records<Elf: FileHeader>(
    file: &object::read::elf::ElfFile<'_, Elf>,
) -> Vec<(Vec<u32>, Vec<u8>)> {
    let section = file.section_by_name(".gnu.attributes").unwrap();
    let attributes = AttributesSection::<Elf>::new(file.endian(), section.data().unwrap()).unwrap();
    attributes
        .subsections()
        .unwrap()
        .flat_map(|vendor| {
            vendor
                .unwrap()
                .subsubsections()
                .map(|record| {
                    let record = record.unwrap();
                    assert_eq!(record.tag(), elf::Tag_Section);
                    (
                        record.indices().map(Result::unwrap).collect(),
                        record.attributes_data().to_vec(),
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn check(bytes: &[u8], shared: bool) {
    match object::File::parse(bytes).unwrap() {
        object::File::Elf32(file) => check_file(&file, shared),
        object::File::Elf64(file) => check_file(&file, shared),
        _ => unreachable!(),
    }
}

fn check_file<Elf: FileHeader>(file: &object::read::elf::ElfFile<'_, Elf>, shared: bool) {
    let [symbols, symbol_names, section_names] = locations(file);
    let records = records(file);
    assert_eq!(records.len(), 3);
    assert_eq!(records[0], (vec![symbols], vec![4, 1]));
    let names = if shared {
        vec![symbol_names, section_names]
    } else {
        vec![symbol_names]
    };
    assert_eq!(records[1], (names.clone(), vec![4, 2]));
    assert_eq!(
        records[2],
        (if shared { names } else { vec![section_names] }, vec![4, 3])
    );
}

fn rename<Elf: FileHeader>(file: &object::read::elf::ElfFile<'_, Elf>, bytes: &[u8]) -> Vec<u8> {
    let mut result = bytes.to_vec();
    let shoff = file.elf_header().e_shoff(file.endian()).into() as usize;
    let stride = file.elf_header().e_shentsize(file.endian()) as usize;
    let names = [".tableA", ".tableB", ".tableC"].map(|name| {
        file.elf_section_table()
            .enumerate()
            .find(|(_, section)| {
                file.elf_section_table()
                    .section_name(file.endian(), section)
                    .unwrap()
                    == name.as_bytes()
            })
            .unwrap()
            .1
            .sh_name(file.endian())
    });
    for (index, name) in locations(file).into_iter().zip(names) {
        let offset = shoff + index as usize * stride;
        result[offset..offset + 4].copy_from_slice(&file.endianness().write_u32(name));
    }
    result
}

#[test]
fn rebuilt_tables_keep_roles_after_renaming_for_all_classes_and_endianness() {
    for (architecture, endian) in [
        (Architecture::I386, Endianness::Little),
        (Architecture::X86_64, Endianness::Little),
        (Architecture::PowerPc, Endianness::Big),
        (Architecture::PowerPc64, Endianness::Big),
    ] {
        let input = fixture(architecture, endian, OptionalTable::Absent);
        let input = match object::File::parse(input.as_slice()).unwrap() {
            object::File::Elf32(file) => rename(&file, &input),
            object::File::Elf64(file) => rename(&file, &input),
            _ => unreachable!(),
        };
        let output =
            compose_objects(&TargetConfig::from_object(&input).unwrap(), &[&input]).unwrap();
        check(&output, false);
    }
}

fn share_names<Elf: FileHeader>(
    file: &object::read::elf::ElfFile<'_, Elf>,
    bytes: &[u8],
) -> Vec<u8> {
    let endian = file.endianness();
    let [symbols, _, section_names] = locations(file);
    let table = file.elf_section_table();
    let data = file.section_by_name(".data").unwrap().index();
    let data_name = table.section(data).unwrap().sh_name(file.endian());
    let shoff = file.elf_header().e_shoff(file.endian()).into() as usize;
    let stride = file.elf_header().e_shentsize(file.endian()) as usize;
    let sym = table
        .section(object::SectionIndex(symbols as usize))
        .unwrap();
    let symbol_offset = sym.sh_offset(file.endian()).into() as usize
        + sym.sh_entsize(file.endian()).into() as usize;
    let mut result = bytes.to_vec();
    // 独立输入的符号名字来自合法的共享名字表，st_name改用既有段名偏移。
    result[symbol_offset..symbol_offset + 4].copy_from_slice(&endian.write_u32(data_name));
    let link = shoff + symbols as usize * stride + if file.is_64() { 40 } else { 24 };
    result[link..link + 4].copy_from_slice(&endian.write_u32(section_names));
    let attribute = file
        .section_by_name(".gnu.attributes")
        .unwrap()
        .file_range()
        .unwrap()
        .0 as usize;
    // 第一个记录9字节；第二个记录的单字节索引从外层1+8+9+5处开始。
    result[attribute + 1 + 8 + 9 + 5] = u8::try_from(section_names).unwrap();
    result
}

#[test]
fn shared_input_name_table_expands_to_both_output_roles() {
    for (architecture, endian) in [
        (Architecture::I386, Endianness::Little),
        (Architecture::PowerPc64, Endianness::Big),
    ] {
        let input = fixture(architecture, endian, OptionalTable::Absent);
        let input = match object::File::parse(input.as_slice()).unwrap() {
            object::File::Elf32(file) => share_names(&file, &input),
            object::File::Elf64(file) => share_names(&file, &input),
            _ => unreachable!(),
        };
        let output =
            compose_objects(&TargetConfig::from_object(&input).unwrap(), &[&input]).unwrap();
        check(&output, true);
    }
}

fn check_extended<Elf: FileHeader>(
    file: &object::read::elf::ElfFile<'_, Elf>,
    optional: OptionalTable,
) {
    let symbols = file.elf_symbol_table();
    let extended = symbols.shndx_section();
    assert_ne!(extended.0, 0);
    let header = file.elf_section_table().section(extended).unwrap();
    assert_eq!(header.sh_type(file.endian()), elf::SHT_SYMTAB_SHNDX);
    assert_eq!(header.link(file.endian()), symbols.section());
    assert_eq!(header.sh_entsize(file.endian()).into(), 4);
    let data = file.section_by_index(extended).unwrap().data().unwrap();
    assert_eq!(data, vec![0; symbols.symbols().len() * 4]);
    let data_section = file.section_by_name(".data").unwrap().index();
    assert_eq!(
        file.symbols().next().unwrap().section_index(),
        Some(data_section)
    );
    let records = records(file);
    if optional == OptionalTable::Attribute {
        assert_eq!(records.len(), 4);
        assert_eq!(records[3], (vec![extended.0 as u32], vec![4, 4]));
    } else {
        assert_eq!(records.len(), 3);
        let header = file.elf_section_table().section(data_section).unwrap();
        assert_eq!(header.link(file.endian()), extended);
        assert_eq!(header.info_link(file.endian()), extended);
    }
}

fn verify_optional_table(optional: OptionalTable) {
    for (architecture, endian) in [
        (Architecture::I386, Endianness::Little),
        (Architecture::X86_64, Endianness::Little),
        (Architecture::PowerPc, Endianness::Big),
        (Architecture::PowerPc64, Endianness::Big),
    ] {
        let input = fixture(architecture, endian, optional);
        let output =
            compose_objects(&TargetConfig::from_object(&input).unwrap(), &[&input]).unwrap();
        match object::File::parse(output.as_slice()).unwrap() {
            object::File::Elf32(file) => check_extended(&file, optional),
            object::File::Elf64(file) => check_extended(&file, optional),
            _ => unreachable!(),
        }
    }
}

#[test]
fn attribute_reference_keeps_optional_extended_table_at_low_indices() {
    verify_optional_table(OptionalTable::Attribute);
}

#[test]
fn header_references_keep_optional_extended_table_at_low_indices() {
    verify_optional_table(OptionalTable::Header);
}

fn invalid_reference<Elf: FileHeader>(
    file: &object::read::elf::ElfFile<'_, Elf>,
    bytes: &[u8],
    header: bool,
) -> Vec<u8> {
    let mut result = bytes.to_vec();
    if header {
        let section = file.section_by_name(".data").unwrap().index();
        let shoff = file.elf_header().e_shoff(file.endian()).into() as usize;
        let stride = file.elf_header().e_shentsize(file.endian()) as usize;
        let offset = shoff + section.0 * stride;
        let flags = if file.is_64() {
            file.endianness().write_u64(elf::SHF_LINK_ORDER.0).to_vec()
        } else {
            file.endianness()
                .write_u32(elf::SHF_LINK_ORDER.0 as u32)
                .to_vec()
        };
        result[offset + 8..offset + 8 + flags.len()].copy_from_slice(&flags);
        let link = offset + if file.is_64() { 40 } else { 24 };
        result[link..link + 4].copy_from_slice(&file.endianness().write_u32(locations(file)[2]));
    } else {
        // 共享表接管名字职责后，旧strtab仍是有效输入段，但没有输出角色。
        let names = file.section_by_name(".strtab").unwrap().index().0;
        let attribute = file
            .section_by_name(".gnu.attributes")
            .unwrap()
            .file_range()
            .unwrap()
            .0 as usize;
        result[attribute + 1 + 8 + 9 + 5] = u8::try_from(names).unwrap();
    }
    result
}

fn verify_rejected_reference(header: bool) {
    for (architecture, endian) in [
        (Architecture::I386, Endianness::Little),
        (Architecture::PowerPc64, Endianness::Big),
    ] {
        let bytes = fixture(architecture, endian, OptionalTable::Absent);
        let shared = match object::File::parse(bytes.as_slice()).unwrap() {
            object::File::Elf32(file) => share_names(&file, &bytes),
            object::File::Elf64(file) => share_names(&file, &bytes),
            _ => unreachable!(),
        };
        let input = match object::File::parse(shared.as_slice()).unwrap() {
            object::File::Elf32(file) => invalid_reference(&file, &shared, header),
            object::File::Elf64(file) => invalid_reference(&file, &shared, header),
            _ => unreachable!(),
        };
        let original = input.clone();
        let error =
            compose_objects(&TargetConfig::from_object(&input).unwrap(), &[&input]).unwrap_err();
        assert!(error.to_string().contains(if header {
            "ambiguous ELF header table identity"
        } else {
            "attributes reference unowned ELF metadata"
        }));
        assert_eq!(input, original);
    }
}

#[test]
fn attribute_reference_to_unowned_metadata_is_rejected_without_input_changes() {
    verify_rejected_reference(false);
}

#[test]
fn single_header_reference_to_shared_table_is_rejected_without_input_changes() {
    verify_rejected_reference(true);
}

#[test]
fn independent_llvm_tools_accept_rebuilt_optional_table() {
    use forge_test_model::tools::llvm as tool;
    use std::path::Path;
    use std::process::Command;
    let directory =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/tmp/elf-metadata-attributes");
    std::fs::create_dir_all(&directory).unwrap();
    for (architecture, endian, name) in [
        (Architecture::I386, Endianness::Little, "elf32le"),
        (Architecture::X86_64, Endianness::Little, "elf64le"),
        (Architecture::PowerPc, Endianness::Big, "elf32be"),
        (Architecture::PowerPc64, Endianness::Big, "elf64be"),
    ] {
        let input = fixture(architecture, endian, OptionalTable::Attribute);
        let output =
            compose_objects(&TargetConfig::from_object(&input).unwrap(), &[&input]).unwrap();
        let filename = format!("{name}.o");
        std::fs::write(directory.join(&filename), output).unwrap();
        // 独立读取器和部分链接器检查真实扩展表，不能只由同一个生产解析器自证。
        for (program, args) in [
            (
                "llvm-readobj",
                vec![
                    "--sections".to_owned(),
                    "--symbols".into(),
                    filename.clone(),
                ],
            ),
            (
                "ld.lld",
                vec![
                    "-r".to_owned(),
                    filename,
                    "-o".into(),
                    format!("{name}-relinked.o"),
                ],
            ),
        ] {
            let output = Command::new(tool(program))
                .current_dir(&directory)
                .args(&args)
                .output()
                .expect("独立LLVM工具");
            std::fs::write(
                directory.join(format!("{name}-{program}.stdout")),
                &output.stdout,
            )
            .unwrap();
            std::fs::write(
                directory.join(format!("{name}-{program}.stderr")),
                &output.stderr,
            )
            .unwrap();
            assert!(
                output.status.success(),
                "{name} {program}: {}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

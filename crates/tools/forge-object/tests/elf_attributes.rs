//! 属性索引按原定义生存期重映射；位宽、端序和ULEB增长均用实际ELF对象验证。
//! 公开作用域由Arm Addenda32 2025Q1定义，私有厂商内部数据不套用公开语法。

use forge_object::{TargetConfig, compose_objects};
use object::read::elf::{AttributesSection, FileHeader};
use object::write::{Comdat, Object as Writer, Symbol, SymbolSection, elf::AttributesWriter};
use object::{Architecture, BinaryFormat, Endianness, SectionKind, SymbolKind, SymbolScope, elf};
use object::{Endian, Object, ObjectSection, ObjectSymbol};

fn fixture(
    architecture: Architecture,
    endian: Endianness,
    name: &str,
    padding: usize,
    weak: bool,
    grouped: bool,
) -> Vec<u8> {
    let mut out = Writer::new(BinaryFormat::Elf, architecture, endian);
    let text = out.add_section(
        Vec::new(),
        format!(".text.{name}").into_bytes(),
        SectionKind::Text,
    );
    out.append_section_data(text, &[0; 8], 4);
    let local = out.add_symbol(Symbol {
        name: format!("{name}.local").into_bytes(),
        value: 0,
        size: 4,
        kind: SymbolKind::Text,
        scope: SymbolScope::Compilation,
        weak: false,
        section: SymbolSection::Section(text),
        flags: object::SymbolFlags::None,
    });
    out.add_symbol(Symbol {
        name: if grouped || weak || name == "strong" {
            b"selected".to_vec()
        } else {
            format!("{name}.public").into_bytes()
        },
        value: 4,
        size: 4,
        kind: SymbolKind::Text,
        scope: SymbolScope::Dynamic,
        weak,
        section: SymbolSection::Section(text),
        flags: object::SymbolFlags::None,
    });
    if grouped {
        out.add_comdat(Comdat {
            kind: object::ComdatKind::Any,
            symbol: local,
            sections: vec![text],
        });
        // 组签名只决定去重身份，两个输入的私有定义名字保持各自来源。
        out.symbol_mut(local).name = b"group-key".to_vec();
    }
    for index in 0..padding {
        let section = out.add_section(
            Vec::new(),
            format!(".pad.{name}.{index}").into_bytes(),
            SectionKind::Data,
        );
        out.append_section_data(section, &[index as u8], 1);
        out.add_symbol(Symbol {
            name: format!("{name}.padding.{index}").into_bytes(),
            value: 0,
            size: 1,
            kind: SymbolKind::Data,
            scope: SymbolScope::Compilation,
            weak: false,
            section: SymbolSection::Section(section),
            flags: object::SymbolFlags::None,
        });
    }
    let attribute = out.add_section(
        Vec::new(),
        format!(".gnu.attributes.{name}").into_bytes(),
        SectionKind::Other,
    );
    out.section_mut(attribute).flags = object::SectionFlags::Elf {
        sh_type: elf::SHT_GNU_ATTRIBUTES,
        sh_flags: elf::SectionFlags(0),
    };
    // 先让独立上游生产者确定输入编号，再写属性；段和符号目录本身不变。
    let initial = out.write().unwrap();
    let parsed = object::File::parse(initial.as_slice()).unwrap();
    let text_index = parsed
        .section_by_name(&format!(".text.{name}"))
        .unwrap()
        .index()
        .0 as u32;
    let local_name = if grouped {
        "group-key".to_owned()
    } else {
        format!("{name}.local")
    };
    let local_index = parsed
        .symbols()
        .find(|symbol| symbol.name() == Ok(&local_name))
        .unwrap()
        .index()
        .0 as u32;
    let public_index = parsed
        .symbols()
        .find(|symbol| !symbol.is_local() && symbol.is_definition())
        .unwrap()
        .index()
        .0 as u32;
    let mut writer = AttributesWriter::new(endian);
    writer.start_subsection(b"gnu");
    for (tag, indices, body) in [
        (elf::Tag_File, Vec::new(), vec![4, 1]),
        (elf::Tag_Section, vec![text_index], vec![4, 2]),
        (elf::Tag_Symbol, vec![local_index], vec![4, 3]),
        (elf::Tag_Symbol, vec![public_index], vec![4, 4]),
    ] {
        writer.start_subsubsection(tag);
        if tag != elf::Tag_File {
            for index in indices {
                writer.write_subsubsection_index(index);
            }
            writer.write_subsubsection_index(0);
        }
        writer.write_subsubsection_attributes(&body);
        writer.end_subsubsection();
    }
    writer.end_subsection();
    out.append_section_data(attribute, &writer.data(), 1);
    out.write().unwrap()
}

#[derive(Debug, PartialEq, Eq)]
struct Record {
    container: String,
    tag: u8,
    targets: Vec<String>,
    bytes: Vec<u8>,
    index_bytes: usize,
}

fn read<Elf: FileHeader>(file: &object::read::elf::ElfFile<'_, Elf>) -> Vec<Record> {
    let mut records = Vec::new();
    for section in file.sections() {
        if !section.name().unwrap().starts_with(".gnu.attributes.") {
            continue;
        }
        let attributes =
            AttributesSection::<Elf>::new(file.endian(), section.data().unwrap()).unwrap();
        for vendor in attributes.subsections().unwrap() {
            let vendor = vendor.unwrap();
            if vendor.vendor() != b"gnu" {
                continue;
            }
            for item in vendor.subsubsections() {
                let item = item.unwrap();
                let targets = item
                    .indices()
                    .map(|index| {
                        let index = index.unwrap() as usize;
                        match item.tag() {
                            elf::Tag_Section => file
                                .section_by_index(object::SectionIndex(index))
                                .unwrap()
                                .name()
                                .unwrap()
                                .to_owned(),
                            elf::Tag_Symbol => file
                                .symbol_by_index(object::SymbolIndex(index))
                                .unwrap()
                                .name()
                                .unwrap()
                                .to_owned(),
                            _ => unreachable!(),
                        }
                    })
                    .collect();
                records.push(Record {
                    container: section.name().unwrap().to_owned(),
                    tag: item.tag().0,
                    targets,
                    bytes: item.attributes_data().to_vec(),
                    index_bytes: item.indices_data().len(),
                });
            }
        }
    }
    records
}

fn records(bytes: &[u8]) -> Vec<Record> {
    match object::File::parse(bytes).unwrap() {
        object::File::Elf32(file) => read(&file),
        object::File::Elf64(file) => read(&file),
        _ => unreachable!(),
    }
}

#[test]
fn indices_follow_source_names_across_classes_endianness_and_uleb_growth() {
    for (architecture, endian) in [
        (Architecture::I386, Endianness::Little),
        (Architecture::X86_64, Endianness::Little),
        (Architecture::PowerPc, Endianness::Big),
        (Architecture::PowerPc64, Endianness::Big),
    ] {
        let first = fixture(architecture, endian, "first", 130, false, false);
        let second = fixture(architecture, endian, "second", 0, false, false);
        let output = compose_objects(
            &TargetConfig::from_object(&first).unwrap(),
            &[&first, &second],
        )
        .unwrap();
        let actual = records(&output);
        let expected = records(&first)
            .into_iter()
            .chain(records(&second))
            .collect::<Vec<_>>();
        assert_eq!(
            actual
                .iter()
                .map(|r| (r.tag, &r.targets, &r.bytes))
                .collect::<Vec<_>>(),
            expected
                .iter()
                .map(|r| (r.tag, &r.targets, &r.bytes))
                .collect::<Vec<_>>()
        );
        // 第二个输入原本用一个字节编号；新段和局部符号均跨过127，长度字段也必须增长。
        assert!(actual[5].index_bytes > expected[5].index_bytes);
        assert!(actual[6].index_bytes > expected[6].index_bytes);
        assert_eq!(
            output,
            compose_objects(
                &TargetConfig::from_object(&first).unwrap(),
                &[&first, &second]
            )
            .unwrap()
        );
    }
}

#[test]
fn overridden_weak_definition_attributes_do_not_move_to_strong_definition() {
    let weak = fixture(
        Architecture::X86_64,
        Endianness::Little,
        "weak",
        0,
        true,
        false,
    );
    let strong = fixture(
        Architecture::X86_64,
        Endianness::Little,
        "strong",
        0,
        false,
        false,
    );
    for inputs in [
        [weak.as_slice(), strong.as_slice()],
        [strong.as_slice(), weak.as_slice()],
    ] {
        let result = compose_objects(&TargetConfig::from_object(&weak).unwrap(), &inputs).unwrap();
        let records = records(&result);
        assert_eq!(
            records
                .iter()
                .filter(|record| record.targets == ["selected"])
                .count(),
            1
        );
        assert!(
            records
                .iter()
                .filter(|record| record.targets == ["selected"])
                .all(|record| record.container == ".gnu.attributes.strong")
        );
        assert!(
            records
                .iter()
                .any(|record| record.targets == ["weak.local"])
        );
        assert!(
            records
                .iter()
                .any(|record| record.targets == ["strong.local"])
        );
    }
}

#[test]
fn losing_comdat_scope_drops_with_definition_and_keeps_file_attributes() {
    let first = fixture(
        Architecture::X86_64,
        Endianness::Little,
        "first",
        0,
        false,
        true,
    );
    let second = fixture(
        Architecture::X86_64,
        Endianness::Little,
        "second",
        0,
        false,
        true,
    );
    let result = compose_objects(
        &TargetConfig::from_object(&first).unwrap(),
        &[&first, &second],
    )
    .unwrap();
    let records = records(&result);
    assert_eq!(
        records
            .iter()
            .filter(|record| record.tag == elf::Tag_File.0)
            .count(),
        2
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record.tag == elf::Tag_Section.0)
            .count(),
        1
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record.tag == elf::Tag_Symbol.0)
            .count(),
        2
    );
    assert!(
        records
            .iter()
            .any(|record| record.targets == [".text.first"])
    );
}

#[test]
fn malformed_scope_indices_are_rejected_without_modifying_inputs() {
    let input = fixture(
        Architecture::X86_64,
        Endianness::Little,
        "valid",
        0,
        false,
        false,
    );
    let parsed = object::File::parse(input.as_slice()).unwrap();
    let section = parsed.section_by_name(".gnu.attributes.valid").unwrap();
    let offset = section.file_range().unwrap().0 as usize;
    // gnu外层9字节、文件记录7字节、段记录头5字节；索引从该位置开始。
    let index = offset + 1 + 4 + 4 + 7 + 5;
    for encoded in [0x7f, 0x80] {
        let mut corrupt = input.clone();
        corrupt[index] = encoded;
        let saved = corrupt.clone();
        assert!(compose_objects(&TargetConfig::from_object(&input).unwrap(), &[&corrupt]).is_err());
        assert_eq!(corrupt, saved);
    }
}

fn attribute_object(endian: Endianness, data: &[u8]) -> Vec<u8> {
    let mut out = Writer::new(BinaryFormat::Elf, Architecture::PowerPc, endian);
    out.add_symbol(Symbol {
        name: b"undefined".to_vec(),
        value: 0,
        size: 0,
        kind: SymbolKind::Data,
        scope: SymbolScope::Dynamic,
        weak: false,
        section: SymbolSection::Undefined,
        flags: object::SymbolFlags::None,
    });
    let section = out.add_section(
        Vec::new(),
        b".gnu.attributes.blob".to_vec(),
        SectionKind::Other,
    );
    out.section_mut(section).flags = object::SectionFlags::Elf {
        sh_type: elf::SHT_GNU_ATTRIBUTES,
        sh_flags: elf::SectionFlags(0),
    };
    out.append_section_data(section, data, 1);
    out.write().unwrap()
}

#[test]
fn private_vendor_bytes_remain_private_for_both_byte_orders() {
    for endian in [Endianness::Little, Endianness::Big] {
        // 私有数据不是公开的 tag/length 容器，包含零和非法公开标签仍须原样保留。
        let vendor = b"private-vendor\0";
        let private = [0xff, 0, 0x80, 0, 1, 2, 3];
        let mut attributes = vec![b'A'];
        attributes.extend_from_slice(&endian.write_u32((4 + vendor.len() + private.len()) as u32));
        attributes.extend_from_slice(vendor);
        attributes.extend_from_slice(&private);
        let input = attribute_object(endian, &attributes);
        let result =
            compose_objects(&TargetConfig::from_object(&input).unwrap(), &[&input]).unwrap();
        let parsed = object::File::parse(result.as_slice()).unwrap();
        assert_eq!(
            parsed
                .section_by_name(".gnu.attributes.blob")
                .unwrap()
                .data()
                .unwrap(),
            attributes
        );
    }
}

#[test]
fn malformed_container_and_undefined_symbol_scopes_are_rejected() {
    let endian = Endianness::Big;
    let mut writer = AttributesWriter::new(endian);
    writer.start_subsection(b"gnu");
    writer.start_subsubsection(elf::Tag_Symbol);
    writer.write_subsubsection_index(1);
    writer.write_subsubsection_index(0);
    writer.write_subsubsection_attributes(&[4, 1]);
    writer.end_subsubsection();
    writer.end_subsection();
    let attributes = writer.data();
    let input = attribute_object(endian, &attributes);
    assert!(
        compose_objects(&TargetConfig::from_object(&input).unwrap(), &[&input])
            .unwrap_err()
            .to_string()
            .contains("defined ELF symbol")
    );
    for (offset, byte) in [(0, b'B'), (1, 0xff), (9, 4), (10, 0xff)] {
        let mut corrupt = attributes.clone();
        corrupt[offset] = byte;
        let input = attribute_object(endian, &corrupt);
        assert!(compose_objects(&TargetConfig::from_object(&input).unwrap(), &[&input]).is_err());
    }
}

#[test]
fn independent_llvm_tools_accept_reencoded_attributes_and_partial_link() {
    use forge_test_model::tools::llvm as tool;
    use std::path::Path;
    use std::process::Command;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/tmp/elf-attributes");
    std::fs::create_dir_all(&dir).unwrap();
    for (architecture, endian, name) in [
        (Architecture::I386, Endianness::Little, "elf32le"),
        (Architecture::X86_64, Endianness::Little, "elf64le"),
        (Architecture::PowerPc, Endianness::Big, "elf32be"),
        (Architecture::PowerPc64, Endianness::Big, "elf64be"),
    ] {
        let input = fixture(architecture, endian, "producer", 130, false, false);
        let result =
            compose_objects(&TargetConfig::from_object(&input).unwrap(), &[&input]).unwrap();
        let file = format!("{name}.o");
        std::fs::write(dir.join(&file), &result).unwrap();
        for (program, args) in [
            (
                "llvm-readobj",
                vec![
                    "--file-headers".to_owned(),
                    "--sections".into(),
                    "--symbols".into(),
                    "--arch-specific".into(),
                    file.clone(),
                ],
            ),
            (
                "ld.lld",
                vec![
                    "-r".to_owned(),
                    file,
                    "-o".into(),
                    format!("{name}-relinked.o"),
                ],
            ),
        ] {
            let output = Command::new(tool(program))
                .current_dir(&dir)
                .args(&args)
                .output()
                .expect("独立LLVM工具");
            std::fs::write(dir.join(format!("{name}-{program}.stdout")), &output.stdout).unwrap();
            std::fs::write(dir.join(format!("{name}-{program}.stderr")), &output.stderr).unwrap();
            assert!(
                output.status.success(),
                "{name} {program}: {}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

#[test]
fn public_processor_containers_keep_scoped_indices_for_arm_and_riscv() {
    for (architecture, endian, vendor) in [
        (Architecture::Arm, Endianness::Little, b"aeabi".as_slice()),
        (Architecture::Arm, Endianness::Big, b"aeabi".as_slice()),
        (
            Architecture::Riscv32,
            Endianness::Little,
            b"riscv".as_slice(),
        ),
        (
            Architecture::Riscv64,
            Endianness::Little,
            b"riscv".as_slice(),
        ),
    ] {
        let mut out = Writer::new(BinaryFormat::Elf, architecture, endian);
        let data = out.add_section(Vec::new(), b".data".to_vec(), SectionKind::Data);
        out.append_section_data(data, &[1, 2, 3, 4], 4);
        out.add_symbol(Symbol {
            name: b"value".to_vec(),
            value: 0,
            size: 4,
            kind: SymbolKind::Data,
            scope: SymbolScope::Compilation,
            weak: false,
            section: SymbolSection::Section(data),
            flags: object::SymbolFlags::None,
        });
        let attribute = out.add_section(
            Vec::new(),
            b".gnu.attributes.processor".to_vec(),
            SectionKind::Other,
        );
        // Arm与RISC-V公开格式复用这个类型号；名字不是格式识别或架构选择的依据。
        out.section_mut(attribute).flags = object::SectionFlags::Elf {
            sh_type: elf::SHT_ARM_ATTRIBUTES,
            sh_flags: elf::SectionFlags(0),
        };
        let mut writer = AttributesWriter::new(endian);
        writer.start_subsection(vendor);
        for tag in [elf::Tag_Section, elf::Tag_Symbol] {
            writer.start_subsubsection(tag);
            writer.write_subsubsection_index(1);
            writer.write_subsubsection_index(0);
            writer.write_subsubsection_attributes(&[4, 1]);
            writer.end_subsubsection();
        }
        writer.end_subsection();
        let expected = writer.data();
        out.append_section_data(attribute, &expected, 1);
        let input = out.write().unwrap();
        let result =
            compose_objects(&TargetConfig::from_object(&input).unwrap(), &[&input]).unwrap();
        let parsed = object::File::parse(result.as_slice()).unwrap();
        assert_eq!(
            parsed
                .section_by_name(".gnu.attributes.processor")
                .unwrap()
                .data()
                .unwrap(),
            expected
        );
        assert_eq!(
            parsed.section_by_name(".data").unwrap().data().unwrap(),
            [1, 2, 3, 4]
        );
    }
}

fn common_object(size: u64, tentative: bool) -> Vec<u8> {
    let mut out = Writer::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
    let storage = if tentative {
        SymbolSection::Common
    } else {
        let section = out.add_section(Vec::new(), b".data".to_vec(), SectionKind::Data);
        out.append_section_data(section, &vec![0; size as usize], 8);
        SymbolSection::Section(section)
    };
    out.add_symbol(Symbol {
        name: b"selected".to_vec(),
        value: if tentative { 8 } else { 0 },
        size,
        kind: SymbolKind::Data,
        scope: SymbolScope::Dynamic,
        weak: false,
        section: storage,
        flags: object::SymbolFlags::None,
    });
    let section = out.add_section(
        Vec::new(),
        if tentative {
            b".gnu.attributes.common".to_vec()
        } else {
            b".gnu.attributes.strong".to_vec()
        },
        SectionKind::Other,
    );
    out.section_mut(section).flags = object::SectionFlags::Elf {
        sh_type: elf::SHT_GNU_ATTRIBUTES,
        sh_flags: elf::SectionFlags(0),
    };
    let mut writer = AttributesWriter::new(Endianness::Little);
    writer.start_subsection(b"gnu");
    writer.start_subsubsection(elf::Tag_Symbol);
    writer.write_subsubsection_index(1);
    writer.write_subsubsection_index(0);
    writer.write_subsubsection_attributes(&[4, size as u8]);
    writer.end_subsubsection();
    writer.end_subsection();
    out.append_section_data(section, &writer.data(), 1);
    out.write().unwrap()
}

#[test]
fn common_constraints_share_the_merged_identity_until_a_real_definition_replaces_them() {
    let first = common_object(4, true);
    let second = common_object(16, true);
    let strong = common_object(16, false);
    let config = TargetConfig::from_object(&first).unwrap();
    // common是共同贡献布局约束的暂定定义，不能丢掉后输入的约束来源。
    let result = compose_objects(&config, &[&first, &second]).unwrap();
    let attributes = records(&result);
    assert_eq!(
        attributes
            .iter()
            .map(|record| record.bytes.clone())
            .collect::<Vec<_>>(),
        [vec![4, 4], vec![4, 16]]
    );
    assert!(
        attributes
            .iter()
            .all(|record| record.targets == ["selected"])
    );
    let parsed = object::File::parse(result.as_slice()).unwrap();
    assert_eq!(
        parsed
            .symbols()
            .find(|symbol| symbol.name() == Ok("selected"))
            .unwrap()
            .size(),
        16
    );
    for inputs in [
        [first.as_slice(), second.as_slice(), strong.as_slice()],
        [strong.as_slice(), first.as_slice(), second.as_slice()],
    ] {
        let result = compose_objects(&config, &inputs).unwrap();
        assert!(
            records(&result)
                .iter()
                .filter(|record| record.targets == ["selected"])
                .all(|record| record.container == ".gnu.attributes.strong")
        );
    }
}

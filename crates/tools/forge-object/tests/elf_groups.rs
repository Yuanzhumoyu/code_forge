//! 独立 LLVM 定义者与 LLD 部分链接结果验证 ELF 组表；不以 COMDAT 迭代器
//! 代替原始 SHT_GROUP 读取，否则会漏掉 flags=0 的非去重组。

use std::path::{Path, PathBuf};
use std::process::Command;

use forge_object::{TargetConfig, compose_objects};
use forge_test_model::tools::llvm as tool;
use object::read::elf::{FileHeader, SectionHeader};
use object::{Object, ObjectSection};

fn run(dir: &Path, command: &mut Command) {
    let output = command
        .current_dir(dir)
        .output()
        .expect("LLVM tools required");
    assert!(
        output.status.success(),
        "{command:?}\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[derive(Debug, PartialEq, Eq)]
struct Group {
    flags: u32,
    members: Vec<(String, u32)>,
}

fn read_groups<Elf: FileHeader>(
    file: &object::read::elf::ElfFile<'_, Elf>,
    data: &[u8],
) -> Vec<Group> {
    let endian = file.endian();
    file.elf_section_table()
        .enumerate()
        .filter_map(|(_, header)| {
            let (flags, indices) = header.group(endian, data).unwrap()?;
            let mut members: Vec<_> = indices
                .iter()
                .map(|index| {
                    let section = file
                        .section_by_index(object::SectionIndex(index.get(endian) as usize))
                        .unwrap();
                    let object::SectionFlags::Elf { sh_type, sh_flags } = section.flags() else {
                        unreachable!()
                    };
                    assert!(
                        sh_flags.contains(object::elf::SHF_GROUP),
                        "group member {} lacks SHF_GROUP",
                        section.name().unwrap()
                    );
                    (section.name().unwrap().to_owned(), sh_type.0)
                })
                .collect();
            members.sort();
            Some(Group {
                flags: flags.0,
                members,
            })
        })
        .collect()
}

fn groups(bytes: &[u8]) -> Vec<Group> {
    match object::File::parse(bytes).unwrap() {
        object::File::Elf32(file) => read_groups(&file, bytes),
        object::File::Elf64(file) => read_groups(&file, bytes),
        _ => panic!("ELF required"),
    }
}

// 从最终映像读取四个数据符号，既检查保留链，也检查显式空根。
// 不使用宿主 usize 作客体指针，不把 NOBITS 的零初始化当成文件内容。
fn check_local_roots(image: &[u8]) {
    use object::ObjectSymbol;
    let file = object::File::parse(image).unwrap();
    let width: u64 = if file.is_64() { 8 } else { 4 };
    let read = |name: &str, size: u64| {
        let mut symbols = file.symbols().filter(|s| s.name().ok() == Some(name));
        let symbol = symbols.next().unwrap();
        assert!(symbols.next().is_none(), "duplicate {name}");
        assert_eq!(symbol.size(), size);
        let address = symbol.address();
        let section = file
            .section_by_index(symbol.section_index().unwrap())
            .unwrap();
        let offset = address.checked_sub(section.address()).unwrap();
        assert!(offset.checked_add(size).unwrap() <= section.size());
        let value = if section.kind() == object::SectionKind::UninitializedData {
            0
        } else {
            let bytes = section.data_range(address, size).unwrap().unwrap();
            if file.is_little_endian() {
                bytes
                    .iter()
                    .rev()
                    .fold(0u64, |v, b| (v << 8) | u64::from(*b))
            } else {
                bytes.iter().fold(0u64, |v, b| (v << 8) | u64::from(*b))
            }
        };
        (address, value)
    };
    let (_, winner) = read("outside17", width);
    let (_, loser) = read("outside29", width);
    let (reference, pointer) = read("reference", width);
    let (payload, value) = read("payload", 4);
    assert_ne!(reference, 0);
    assert_ne!(payload, 0);
    assert_eq!((winner, pointer, value, loser), (reference, payload, 17, 0));
}

fn check_two_local_groups(dir: &Path, triple: &str, a: &[u8], b: &[u8]) {
    let config = TargetConfig::from_object(a).unwrap();
    // 两个输入的普通数据根都存活。无论哪组落选，对其局部定义的引用都不能按名字重绑定。
    for inputs in [[a, b], [b, a]] {
        let error = compose_objects(&config, &inputs).unwrap_err().to_string();
        assert!(
            error.contains("missing relocation symbol")
                || error.contains("missing relocation section"),
            "{triple}: {error}"
        );
    }
    // 只去掉第二个公共根到局部定义的边；同一个组仍含内部重定位，整组丢弃应当成功。
    let old = std::fs::read_to_string(dir.join(format!("{triple}-29.ll"))).unwrap();
    let edge = "@outside29 = global ptr @reference";
    assert_eq!(old.matches(edge).count(), 1);
    let ir = format!("{triple}-null29.ll");
    let object = format!("{triple}-null29.o");
    std::fs::write(
        dir.join(&ir),
        old.replace(edge, "@outside29 = global ptr null"),
    )
    .unwrap();
    run(
        dir,
        Command::new(tool("clang")).args([
            "-target",
            triple,
            "-fno-addrsig",
            "-x",
            "ir",
            "-c",
            &ir,
            "-o",
            &object,
        ]),
    );
    let no_edge = std::fs::read(dir.join(&object)).unwrap();
    let fresh = compose_objects(&config, &[a, &no_edge]).unwrap();
    let combined = format!("{triple}-null29-forge.o");
    std::fs::write(dir.join(&combined), fresh).unwrap();
    // 直接链接原始对象和链接 Forge 组合产物必须满足相同指针链，而非相同绝对地址。
    for (mode, inputs) in [
        ("direct", vec![format!("{triple}-17.o"), object]),
        ("composed", vec![combined]),
    ] {
        let image = format!("{triple}-null29-{mode}.elf");
        run(
            dir,
            Command::new(tool("ld.lld"))
                .args(["--fatal-warnings", "--no-undefined", "-e", "outside17"])
                .args(inputs)
                .args(["-o", &image]),
        );
        check_local_roots(&std::fs::read(dir.join(image)).unwrap());
    }
}

fn check(rule: &str, public: bool) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/tmp/elf-group-oracle")
        .join(format!("{}-{rule}-{public}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 宽度和端序由 LLVM 目标生成：同一算法覆盖 REL、RELA 及大端组表。
    for triple in [
        "i686-unknown-linux-gnu",
        "x86_64-unknown-linux-gnu",
        "armeb-unknown-linux-gnueabi",
        "aarch64_be-unknown-linux-gnu",
    ] {
        for marker in [17, 29] {
            let name = format!("{triple}-{marker}");
            let linkage = if public { "weak" } else { "internal" };
            let ir = format!(
                "target triple = \"{triple}\"\n$key = comdat {rule}\n@payload = {linkage} global i32 {marker}, comdat($key)\n@reference = {linkage} global ptr @payload, comdat($key)\n@outside{marker} = global ptr @reference\n"
            );
            std::fs::write(dir.join(format!("{name}.ll")), ir).unwrap();
            run(
                &dir,
                Command::new(tool("clang")).args([
                    "-target",
                    triple,
                    "-fno-addrsig",
                    "-x",
                    "ir",
                    "-c",
                    &format!("{name}.ll"),
                    "-o",
                    &format!("{name}.o"),
                ]),
            );
        }
        let a_name = format!("{triple}-17.o");
        let b_name = format!("{triple}-29.o");
        let a = std::fs::read(dir.join(&a_name)).unwrap();
        let b = std::fs::read(dir.join(&b_name)).unwrap();
        let input_groups = groups(&a);
        assert_eq!(input_groups.len(), 1);
        assert_eq!(input_groups[0].flags, u32::from(rule == "any"));
        assert!(
            input_groups[0].members.iter().any(|(_, typ)| [
                object::elf::SHT_REL.0,
                object::elf::SHT_RELA.0
            ]
            .contains(typ))
        );
        check_invalid_groups(&a);
        // ANY 的输家局部引用不能由公共名字重绑定；单输入验证去重组完整发射。
        // flags=0 的两组均须存活，且两个公共 outside 指针保留各自局部引用。
        let two_inputs = rule != "any" || public;
        if !two_inputs {
            check_two_local_groups(&dir, triple, &a, &b);
        }
        let inputs = if two_inputs {
            vec![a.as_slice(), b.as_slice()]
        } else {
            vec![a.as_slice()]
        };
        let result = compose_objects(&TargetConfig::from_object(&a).unwrap(), &inputs).unwrap();
        std::fs::write(dir.join(format!("{triple}-forge.o")), &result).unwrap();
        let mut linker = Command::new(tool("ld.lld"));
        linker.args(["-r", &a_name]);
        if two_inputs {
            linker.arg(&b_name);
        }
        linker.args(["-o", &format!("{triple}-llvm.o")]);
        run(&dir, &mut linker);
        let oracle = std::fs::read(dir.join(format!("{triple}-llvm.o"))).unwrap();
        assert_eq!(
            groups(&result),
            groups(&oracle),
            "{triple}: group membership must match LLD"
        );
        assert_eq!(
            groups(&result).len(),
            if rule == "any" { 1 } else { inputs.len() }
        );
        run(
            &dir,
            Command::new(tool("ld.lld")).args([
                "-r",
                &format!("{triple}-forge.o"),
                "-o",
                &format!("{triple}-relinked.o"),
            ]),
        );
        assert_eq!(
            result,
            compose_objects(&TargetConfig::from_object(&a).unwrap(), &inputs).unwrap()
        );
    }
}

fn group_location<Elf: FileHeader>(file: &object::read::elf::ElfFile<'_, Elf>) -> (usize, usize) {
    file.elf_section_table()
        .enumerate()
        .find_map(|(index, section)| {
            (section.sh_type(file.endian()) == object::elf::SHT_GROUP)
                .then(|| (index.0, section.sh_offset(file.endian()).into() as usize))
        })
        .unwrap()
}

fn check_invalid_groups(input: &[u8]) {
    use object::Endian;
    let config = TargetConfig::from_object(input).unwrap();
    let (index, offset) = match object::File::parse(input).unwrap() {
        object::File::Elf32(file) => group_location(&file),
        object::File::Elf64(file) => group_location(&file),
        _ => unreachable!(),
    };
    let mut bad_flags = input.to_vec();
    bad_flags[offset..offset + 4].copy_from_slice(&config.endianness().write_u32(2));
    assert!(
        compose_objects(&config, &[&bad_flags])
            .unwrap_err()
            .to_string()
            .contains("group flags")
    );
    let mut bad_member = input.to_vec();
    // 组不能把自己列为成员；索引错误必须在复制符号或发射任何字节之前诊断。
    bad_member[offset + 4..offset + 8]
        .copy_from_slice(&config.endianness().write_u32(index as u32));
    assert!(
        compose_objects(&config, &[&bad_member])
            .unwrap_err()
            .to_string()
            .contains("group member")
    );
}

#[test]
fn llvm_nodeduplicate_groups_keep_relocation_members_and_both_local_definitions() {
    check("nodeduplicate", false);
}

#[test]
fn llvm_comdat_groups_keep_relocation_members() {
    check("any", false);
}

#[test]
fn llvm_duplicate_comdats_discard_group_and_relocation_sections_as_a_unit() {
    check("any", true);
}

fn header_input(is_64: bool, endian: object::Endianness) -> Vec<u8> {
    use object::{elf, write::elf as raw};
    let mut bytes = Vec::new();
    let mut writer = raw::Writer::new(endian, is_64, &mut bytes);
    writer.reserve_file_header();
    let text = writer.reserve_section_index();
    writer.reserve_section_index();
    writer.reserve_section_index();
    writer.reserve_section_index();
    let names = [b".target".as_slice(), b".info", b".ordered"].map(|s| writer.add_section_name(s));
    let offsets = [4, 8, 8].map(|size| writer.reserve(size, 4));
    let relocation_name = writer.add_section_name(if is_64 {
        b".rela.target"
    } else {
        b".rel.target"
    });
    let relocation_offset = writer.reserve_relocations(1, is_64);
    writer.reserve_null_symbol_index();
    writer.reserve_symbol_index(None);
    let file_name = writer.add_string(b"source.c");
    let symtab = writer.reserve_symtab_section_index();
    writer.reserve_symtab();
    writer.reserve_strtab_section_index();
    writer.reserve_strtab().unwrap();
    writer.reserve_shstrtab_section_index();
    writer.reserve_shstrtab().unwrap();
    writer.reserve_section_headers();
    writer
        .write_file_header(&raw::FileHeader {
            e_type: elf::ET_REL,
            e_machine: if is_64 { elf::EM_X86_64 } else { elf::EM_386 },
            ..Default::default()
        })
        .unwrap();
    for size in [4, 8, 8] {
        writer.write_align(4);
        writer.write(&vec![17; size]);
    }
    writer.write_align_relocation();
    writer.write_relocation(
        is_64,
        &raw::Rel {
            r_offset: 0,
            r_sym: 0,
            r_type: elf::RelocationType(0),
            r_addend: 0,
        },
    );
    writer.write_null_symbol();
    writer.write_symbol(&raw::Sym {
        section: None,
        st_name: writer.string_offset(Some(file_name)),
        st_info: elf::SymbolInfo::new(elf::STB_LOCAL, elf::STT_FILE),
        st_other: elf::SymbolOther(0),
        st_shndx: elf::SHN_ABS,
        st_value: 0,
        st_size: 0,
    });
    writer.write_strtab();
    writer.write_shstrtab();
    writer.write_null_section_header();
    for (index, name) in names.into_iter().enumerate() {
        writer.write_section_header(&raw::SectionHeader {
            sh_name: writer.section_name_offset(Some(name)),
            sh_type: elf::SHT_PROGBITS,
            sh_flags: match index {
                1 => elf::SHF_INFO_LINK,
                2 => elf::SHF_LINK_ORDER | elf::SHF_MERGE,
                _ => elf::SectionFlags(0),
            },
            sh_link: if index == 2 { text.0 } else { 0 },
            sh_info: if index == 1 { text.0 } else { 0 },
            sh_offset: offsets[index],
            sh_size: if index == 0 { 4 } else { 8 },
            sh_addralign: 4,
            sh_entsize: if index == 2 { 4 } else { 0 },
            ..Default::default()
        });
    }
    writer.write_relocation_section_header(
        relocation_name,
        text,
        symtab,
        relocation_offset,
        1,
        is_64,
    );
    writer.write_symtab_section_header(2);
    writer.write_strtab_section_header();
    writer.write_shstrtab_section_header();
    bytes
}

fn check_headers<Elf: FileHeader>(file: &object::read::elf::ElfFile<'_, Elf>) {
    use object::read::elf::Sym;
    let files: Vec<_> = file
        .elf_symbol_table()
        .symbols()
        .iter()
        .filter(|s| s.st_type() == object::elf::STT_FILE)
        .collect();
    assert_eq!(files.len(), 2);
    assert!(
        files
            .iter()
            .all(|s| s.st_shndx(file.endian()) == object::elf::SHN_ABS)
    );
    for section in file.sections() {
        for (_, relocation) in section.relocations() {
            assert_eq!(relocation.target(), object::RelocationTarget::Absolute);
        }
    }
    let sections: Vec<_> = file
        .elf_section_table()
        .enumerate()
        .filter(|(_, s)| s.sh_type(file.endian()) == object::elf::SHT_PROGBITS)
        .collect();
    assert_eq!(sections.len(), 6);
    // 两个输入的同名段具有不同身份；第二份的 link/info 必须指向第二份目标段。
    for triple in sections.as_chunks::<3>().0 {
        assert_eq!(triple[1].1.sh_info(file.endian()) as usize, triple[0].0.0);
        assert_eq!(triple[2].1.sh_link(file.endian()) as usize, triple[0].0.0);
        assert_eq!(triple[2].1.sh_entsize(file.endian()).into(), 4u64);
    }
}

#[test]
fn section_link_info_and_merge_width_follow_each_input_after_renumbering() {
    for is_64 in [false, true] {
        for endian in [object::Endianness::Little, object::Endianness::Big] {
            // 原始编码器只构造容器，字节不作为对应 ISA 的可执行代码。
            let input = header_input(is_64, endian);
            let config = TargetConfig::from_object(&input).unwrap();
            let output = compose_objects(&config, &[&input, &input]).unwrap();
            match object::File::parse(output.as_slice()).unwrap() {
                object::File::Elf32(file) => check_headers(&file),
                object::File::Elf64(file) => check_headers(&file),
                _ => unreachable!(),
            }
            assert_eq!(input, header_input(is_64, endian));
        }
    }
}

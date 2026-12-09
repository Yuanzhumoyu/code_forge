//! 源组目录经公共对象事务发射，再用独立读取器和链接器检查整组选择。
//! 跨位宽样本只证明对象契约；实际执行另由本机 DLL 调用者验证。

use forge_codegen::{CompileOptions, CompileSession, CompiledFunction, DataAccess, x86};
use forge_ir::ir::symbol::{Comdat, ComdatId, ComdatKind, Linkage, SymbolInfo, TlsModel};
use forge_ir::{DataExpression, DataExpressionKind, DataRelocation};
use forge_object::{
    LinkRelocTable, ObjectData, ObjectFunction, ObjectInitializer, ObjectInput, ObjectLayout,
    TargetConfig, compose_objects, write_module,
};
use forge_test_model::tools::llvm as llvm_tool;
use object::{
    Architecture, BinaryFormat, Endianness, Object, ObjectComdat, ObjectSection, ObjectSymbol,
    SectionKind,
};

#[path = "common/target.rs"]
mod target_fixture;

fn targets() -> impl Iterator<Item = TargetConfig> {
    [
        (BinaryFormat::Coff, Architecture::I386, Endianness::Little),
        (BinaryFormat::Coff, Architecture::X86_64, Endianness::Little),
        (BinaryFormat::Elf, Architecture::I386, Endianness::Little),
        (BinaryFormat::Elf, Architecture::X86_64, Endianness::Little),
        (BinaryFormat::Elf, Architecture::PowerPc, Endianness::Big),
        (BinaryFormat::Elf, Architecture::PowerPc64, Endianness::Big),
    ]
    .into_iter()
    .map(|(format, arch, endian)| TargetConfig::new(format, arch, endian).unwrap())
}

fn endian(target: &TargetConfig) -> forge_ir::Endianness {
    match target.endianness() {
        Endianness::Little => forge_ir::Endianness::Little,
        Endianness::Big => forge_ir::Endianness::Big,
    }
}

fn code(target: &TargetConfig, marker: u8) -> CompiledFunction {
    CompiledFunction {
        target: target_fixture::target(target),
        alignment: 1,
        code: vec![0xb8, marker, 0, 0, 0, 0xc3],
        code_size: 6,
        relocations: vec![],
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    }
}

fn data<'a>(name: &'a str, size: u64, symbol: &'a SymbolInfo) -> ObjectData<'a> {
    ObjectData {
        name,
        addr_space: 0,
        size,
        allocation_size: size,
        alignment: 1,
        access: DataAccess::ReadWrite,
        initializer: ObjectInitializer::Zero,
        symbol,
        relocations: &[],
        is_ifunc: false,
    }
}

fn group(
    target: &TargetConfig,
    kind: ComdatKind,
    marker: u8,
    key_size: usize,
    outside: &str,
) -> Vec<u8> {
    group_with_linkage(target, kind, marker, key_size, outside, Linkage::External)
}

fn group_with_linkage(
    target: &TargetConfig,
    kind: ComdatKind,
    marker: u8,
    key_size: usize,
    outside: &str,
    linkage: Linkage,
) -> Vec<u8> {
    let groups = [Comdat {
        name: "key".into(),
        kind,
    }];
    let member = SymbolInfo {
        linkage,
        comdat: Some(ComdatId(0)),
        ..Default::default()
    };
    let public = SymbolInfo::default();
    let body = code(target, marker);
    let width = target.architecture().address_size().unwrap().bytes();
    let pointer = vec![0; usize::from(width)];
    let key = vec![marker; key_size];
    let relocations = [DataRelocation {
        offset: 0,
        value: DataExpression {
            bits: u32::from(width) * 8,
            kind: DataExpressionKind::Symbol {
                name: "key".into(),
                addr_space: 0,
            },
        },
    }];
    let mut key_data = data("key", key.len() as u64, &member);
    key_data.initializer = ObjectInitializer::Bytes(&key);
    let mut reference = data("reference", u64::from(width), &member);
    reference.initializer = ObjectInitializer::Bytes(&pointer);
    reference.access = DataAccess::ReadOnly;
    reference.relocations = &relocations;
    reference.alignment = u64::from(width);
    let input = ObjectInput {
        comdats: &groups,
        endianness: endian(target),
        functions: vec![ObjectFunction {
            name: "member",
            body: Some(&body),
            symbol: &member,
        }],
        data: vec![
            key_data,
            reference,
            data("zero", 37, &member),
            data(outside, 3, &public),
        ],
    };
    let bytes = ObjectLayout::new(target, &input, &LinkRelocTable::default())
        .unwrap()
        .finish(&[])
        .unwrap();
    // 发射不得把源规则、字段占位或产物改写为选中对象的状态。
    assert_eq!(groups[0].kind, kind);
    assert_eq!(pointer, vec![0; usize::from(width)]);
    assert_eq!(body.code[1], marker);
    bytes
}

fn bytes_for<'a>(file: &object::File<'a>, name: &str) -> &'a [u8] {
    let symbol = file
        .symbols()
        .find(|s| s.name().is_ok_and(|n| n.trim_start_matches('_') == name))
        .unwrap();
    file.section_by_index(symbol.section_index().unwrap())
        .unwrap()
        .data()
        .unwrap()
}

#[test]
fn source_group_keeps_function_data_relocation_and_sparse_bss_together() {
    for target in targets() {
        let bytes = group(&target, ComdatKind::Any, 17, 4, "outside");
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let groups: Vec<_> = file.comdats().collect();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].kind(), object::ComdatKind::Any);
        let sections: std::collections::HashSet<_> = groups[0].sections().collect();
        assert_eq!(
            sections.len(),
            if target.format() == BinaryFormat::Elf {
                5
            } else {
                4
            }
        );
        for name in ["member", "key", "reference", "zero"] {
            let symbol = file
                .symbols()
                .find(|s| s.name().is_ok_and(|n| n.trim_start_matches('_') == name))
                .unwrap();
            assert!(
                sections.contains(&symbol.section_index().unwrap()),
                "{name}"
            );
            if let object::SectionFlags::Elf { sh_flags, .. } = file
                .section_by_index(symbol.section_index().unwrap())
                .unwrap()
                .flags()
            {
                assert!(sh_flags.contains(object::elf::SHF_GROUP), "{name}");
            }
        }
        let outside = file
            .symbols()
            .find(|s| {
                s.name()
                    .is_ok_and(|n| n.trim_start_matches('_') == "outside")
            })
            .unwrap();
        assert!(!sections.contains(&outside.section_index().unwrap()));
        let zero = file
            .symbols()
            .find(|s| s.name().is_ok_and(|n| n.trim_start_matches('_') == "zero"))
            .unwrap();
        let zero = file
            .section_by_index(zero.section_index().unwrap())
            .unwrap();
        assert_eq!(zero.kind(), SectionKind::UninitializedData);
        assert_eq!(zero.size(), 37);
        assert!(zero.data().unwrap().is_empty());
        let reference = file
            .symbols()
            .find(|s| {
                s.name()
                    .is_ok_and(|n| n.trim_start_matches('_') == "reference")
            })
            .unwrap();
        let reference = file
            .section_by_index(reference.section_index().unwrap())
            .unwrap();
        assert_eq!(reference.relocations().count(), 1);
        assert_eq!(
            reference.size(),
            u64::from(target.architecture().address_size().unwrap().bytes())
        );
    }
}

#[test]
fn any_selects_one_complete_group_and_retains_both_ordinary_definitions() {
    for target in targets() {
        let a = group(&target, ComdatKind::Any, 17, 4, "outside_a");
        let b = group(&target, ComdatKind::Any, 29, 4, "outside_b");
        for (inputs, expected) in [([&a, &b], 17), ([&b, &a], 29)] {
            let bytes = compose_objects(&target, &[inputs[0], inputs[1]]).unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            assert_eq!(bytes_for(&file, "key"), &[expected; 4]);
            assert_eq!(bytes_for(&file, "member"), &[0xb8, expected, 0, 0, 0, 0xc3]);
            assert_eq!(
                file.sections()
                    .map(|s| s.relocations().count())
                    .sum::<usize>(),
                1
            );
            for name in ["outside_a", "outside_b"] {
                assert!(file.symbols().any(|s| {
                    s.name().is_ok_and(|n| n.trim_start_matches('_') == name) && s.is_definition()
                }));
            }
        }
    }
}

#[test]
fn all_coff_source_rules_survive_and_largest_uses_the_data_key() {
    for target in targets().filter(|t| t.format() == BinaryFormat::Coff) {
        for (kind, native) in [
            (ComdatKind::Any, object::ComdatKind::Any),
            (ComdatKind::ExactMatch, object::ComdatKind::ExactMatch),
            (ComdatKind::Largest, object::ComdatKind::Largest),
            (ComdatKind::NoDeduplicate, object::ComdatKind::NoDuplicates),
            (ComdatKind::SameSize, object::ComdatKind::SameSize),
        ] {
            let bytes = group(&target, kind, 17, 4, "outside");
            let file = object::File::parse(bytes.as_slice()).unwrap();
            let group = file.comdats().next().unwrap();
            assert_eq!(group.kind(), native);
            assert_eq!(
                file.symbol_by_index(group.symbol())
                    .unwrap()
                    .name()
                    .unwrap()
                    .trim_start_matches('_'),
                "key"
            );
        }
        let a = group(&target, ComdatKind::Largest, 17, 4, "outside_a");
        let b = group(&target, ComdatKind::Largest, 29, 12, "outside_b");
        for inputs in [[&a, &b], [&b, &a]] {
            let bytes = compose_objects(&target, &[inputs[0], inputs[1]]).unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            assert_eq!(bytes_for(&file, "key"), &[29; 12]);
            // 两个函数长度相同；唯有数据 key 决定选择，函数必须跟随数据胜者。
            assert_eq!(bytes_for(&file, "member"), &[0xb8, 29, 0, 0, 0, 0xc3]);
        }
    }
}

#[test]
fn invalid_group_ids_declarations_and_coff_keys_are_rejected() {
    let target =
        TargetConfig::new(BinaryFormat::Coff, Architecture::I386, Endianness::Little).unwrap();
    let groups = [Comdat {
        name: "key".into(),
        kind: ComdatKind::Any,
    }];
    for (id, name, linkage, declaration) in [
        (1, "key", Linkage::External, false),
        (0, "member", Linkage::External, false),
        (0, "key", Linkage::Internal, false),
        (0, "key", Linkage::External, true),
    ] {
        let info = SymbolInfo {
            comdat: Some(ComdatId(id)),
            linkage,
            ..Default::default()
        };
        let mut value = data(name, 4, &info);
        if declaration {
            value.initializer = ObjectInitializer::Declaration;
        }
        let input = ObjectInput {
            comdats: &groups,
            endianness: endian(&target),
            functions: vec![],
            data: vec![value],
        };
        assert!(ObjectLayout::new(&target, &input, &LinkRelocTable::default()).is_err());
    }
}

fn raw_elf_groups<Elf: object::read::elf::FileHeader>(
    file: &object::read::elf::ElfFile<'_, Elf>,
) -> Vec<(u32, Vec<object::SectionIndex>)> {
    use object::read::elf::SectionHeader;
    file.elf_section_table()
        .enumerate()
        .filter_map(|(_, header)| {
            let (flags, members) = header.group(file.endian(), file.data()).unwrap()?;
            Some((
                flags.0,
                members
                    .iter()
                    .map(|s| object::SectionIndex(s.get(file.endian()) as usize))
                    .collect(),
            ))
        })
        .collect()
}

fn elf_groups(bytes: &[u8]) -> Vec<(u32, Vec<object::SectionIndex>)> {
    match object::File::parse(bytes).unwrap() {
        object::File::Elf32(file) => raw_elf_groups(&file),
        object::File::Elf64(file) => raw_elf_groups(&file),
        _ => unreachable!(),
    }
}

#[test]
fn source_elf_nodeduplicate_retains_private_data_and_relocation_groups_in_both_inputs() {
    for target in targets().filter(|t| t.format() == BinaryFormat::Elf) {
        let a = group_with_linkage(
            &target,
            ComdatKind::NoDeduplicate,
            17,
            4,
            "outside_a",
            Linkage::Internal,
        );
        let b = group_with_linkage(
            &target,
            ComdatKind::NoDeduplicate,
            29,
            4,
            "outside_b",
            Linkage::Internal,
        );
        for bytes in [&a, &b] {
            let groups = elf_groups(bytes);
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].0, 0);
            assert_eq!(groups[0].1.len(), 5);
            let file = object::File::parse(bytes.as_slice()).unwrap();
            assert_eq!(file.comdats().count(), 0);
            for &member in &groups[0].1 {
                let object::SectionFlags::Elf { sh_flags, .. } =
                    file.section_by_index(member).unwrap().flags()
                else {
                    unreachable!()
                };
                assert!(sh_flags.contains(object::elf::SHF_GROUP));
            }
        }
        for inputs in [[a.as_slice(), b.as_slice()], [b.as_slice(), a.as_slice()]] {
            let joined = compose_objects(&target, &inputs).unwrap();
            assert_eq!(elf_groups(&joined).len(), 2);
            let file = object::File::parse(joined.as_slice()).unwrap();
            let mut markers: Vec<_> = file
                .symbols()
                .filter(|s| s.name() == Ok("key") && s.section_index().is_some())
                .map(|s| {
                    assert!(s.is_local());
                    file.section_by_index(s.section_index().unwrap())
                        .unwrap()
                        .data()
                        .unwrap()[0]
                })
                .collect();
            markers.sort();
            assert_eq!(markers, [17, 29]);
        }
        // 独立LLD直接消费两份源对象；不能先经Forge组成对象后再当独立源出口验收。
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../../target/tmp/source-elf-nodeduplicate/{}-{:?}",
            std::process::id(),
            target.architecture()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.o"), &a).unwrap();
        std::fs::write(dir.join("b.o"), &b).unwrap();
        let linked = std::process::Command::new(llvm_tool("ld.lld"))
            .current_dir(&dir)
            .args(["-r", "a.o", "b.o", "-o", "joined.o"])
            .output()
            .unwrap();
        std::fs::write(dir.join("link.log"), &linked.stderr).unwrap();
        assert!(
            linked.status.success(),
            "{}",
            String::from_utf8_lossy(&linked.stderr)
        );
        let joined = std::fs::read(dir.join("joined.o")).unwrap();
        assert_eq!(elf_groups(&joined).len(), 2);
        let file = object::File::parse(joined.as_slice()).unwrap();
        assert_eq!(
            file.symbols()
                .filter(|s| s.name() == Ok("key") && s.section_index().is_some())
                .count(),
            2
        );
        assert_eq!(
            a,
            group_with_linkage(
                &target,
                ComdatKind::NoDeduplicate,
                17,
                4,
                "outside_a",
                Linkage::Internal
            )
        );
    }
}

#[test]
fn source_coff_nodeduplicate_accepts_private_key_without_deduplicating_local_instances() {
    for target in targets().filter(|t| t.format() == BinaryFormat::Coff) {
        let a = group_with_linkage(
            &target,
            ComdatKind::NoDeduplicate,
            17,
            4,
            "outside_a",
            Linkage::Internal,
        );
        let b = group_with_linkage(
            &target,
            ComdatKind::NoDeduplicate,
            29,
            4,
            "outside_b",
            Linkage::Internal,
        );
        let joined = compose_objects(&target, &[&a, &b]).unwrap();
        let file = object::File::parse(joined.as_slice()).unwrap();
        assert_eq!(file.comdats().count(), 2);
        assert!(
            file.comdats()
                .all(|g| g.kind() == object::ComdatKind::NoDuplicates)
        );
        assert_eq!(
            file.symbols()
                .filter(
                    |s| s.name().is_ok_and(|n| n.trim_start_matches('_') == "key")
                        && s.section_index().is_some()
                )
                .count(),
            2
        );
    }
}

#[test]
fn implicit_odr_group_cannot_satisfy_a_dangling_source_id() {
    let target =
        TargetConfig::new(BinaryFormat::Coff, Architecture::X86_64, Endianness::Little).unwrap();
    let odr = SymbolInfo {
        linkage: Linkage::WeakODR,
        ..Default::default()
    };
    let dangling = SymbolInfo {
        comdat: Some(ComdatId(0)),
        ..Default::default()
    };
    let body = code(&target, 17);
    let input = ObjectInput {
        comdats: &[],
        endianness: endian(&target),
        functions: vec![ObjectFunction {
            name: "automatic",
            body: Some(&body),
            symbol: &odr,
        }],
        data: vec![data("dangling", 4, &dangling)],
    };
    assert!(ObjectLayout::new(&target, &input, &LinkRelocTable::default()).is_err());
}

#[test]
fn elf_signature_can_be_separate_and_tls_members_keep_native_identity() {
    for target in targets().filter(|t| t.format() == BinaryFormat::Elf) {
        let groups = [Comdat {
            name: "signature".into(),
            kind: ComdatKind::Any,
        }];
        let tls = SymbolInfo {
            comdat: Some(ComdatId(0)),
            tls_model: Some(TlsModel::LocalExec),
            ..Default::default()
        };
        let input = ObjectInput {
            comdats: &groups,
            endianness: endian(&target),
            functions: vec![],
            data: vec![data("tls_member", 13, &tls)],
        };
        let bytes = ObjectLayout::new(&target, &input, &LinkRelocTable::default())
            .unwrap()
            .finish(&[])
            .unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let group = file.comdats().next().unwrap();
        let signature = file.symbol_by_index(group.symbol()).unwrap();
        assert_eq!(signature.name(), Ok("signature"));
        assert!(signature.is_local() && signature.is_undefined());
        let member = file
            .symbols()
            .find(|s| s.name() == Ok("tls_member"))
            .unwrap();
        assert_eq!(member.kind(), object::SymbolKind::Tls);
        assert_eq!(
            file.section_by_index(member.section_index().unwrap())
                .unwrap()
                .kind(),
            SectionKind::UninitializedTls
        );
        // 独立链接器读取两个同名签名的 ELF 输入；LOCAL/UNDEF 签名只决定
        // 组身份，不应成为无法解析的普通外部导入，也不能把 TLS 改成普通 BSS。
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../../target/tmp/source-comdat-elf/{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("input.o"), &bytes).unwrap();
        let output = std::process::Command::new(llvm_tool("ld.lld"))
            .current_dir(&dir)
            .args(["-r", "input.o", "input.o", "-o", "joined.o"])
            .output()
            .unwrap();
        std::fs::write(
            dir.join("link.log"),
            format!(
                "status={}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            ),
        )
        .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let joined = std::fs::read(dir.join("joined.o")).unwrap();
        let joined = object::File::parse(joined.as_slice()).unwrap();
        assert_eq!(
            joined
                .symbols()
                .filter(|s| s.name() == Ok("tls_member")
                        // object::is_definition 不包含 STT_TLS，使用实际段归属核对。
                        && s.section_index().is_some()
                    && s.kind() == object::SymbolKind::Tls)
                .count(),
            1
        );
    }
}

#[test]
fn unsupported_source_rules_fail_without_substitution() {
    for format in [BinaryFormat::Elf, BinaryFormat::MachO] {
        let target = TargetConfig::new(format, Architecture::X86_64, Endianness::Little).unwrap();
        for kind in [
            ComdatKind::Any,
            ComdatKind::ExactMatch,
            ComdatKind::Largest,
            ComdatKind::NoDeduplicate,
            ComdatKind::SameSize,
        ] {
            if format == BinaryFormat::Elf
                && matches!(kind, ComdatKind::Any | ComdatKind::NoDeduplicate)
            {
                continue;
            }
            let groups = [Comdat {
                name: "key".into(),
                kind,
            }];
            let info = SymbolInfo {
                comdat: Some(ComdatId(0)),
                ..Default::default()
            };
            let input = ObjectInput {
                comdats: &groups,
                endianness: endian(&target),
                functions: vec![],
                data: vec![data("key", 4, &info)],
            };
            assert!(ObjectLayout::new(&target, &input, &LinkRelocTable::default()).is_err());
        }
    }
}

#[test]
fn independent_clang_rejects_all_macho_group_rules_for_actual_members() {
    use std::process::Command;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/tmp/source-comdat")
        .join(format!("{}-{nonce}-macho-boundary", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let clang = llvm_tool("clang");
    for (architecture, triple) in [
        (Architecture::X86_64, "x86_64-apple-macosx11.0.0"),
        (Architecture::Aarch64, "arm64-apple-macosx11.0.0"),
    ] {
        let target =
            TargetConfig::new(BinaryFormat::MachO, architecture, Endianness::Little).unwrap();
        for (kind, rule) in [
            (ComdatKind::Any, "any"),
            (ComdatKind::ExactMatch, "exactmatch"),
            (ComdatKind::Largest, "largest"),
            (ComdatKind::NoDeduplicate, "nodeduplicate"),
            (ComdatKind::SameSize, "samesize"),
        ] {
            let groups = [Comdat {
                name: "key".into(),
                kind,
            }];
            let member = SymbolInfo {
                comdat: Some(ComdatId(0)),
                ..Default::default()
            };
            for function in [false, true] {
                let body = if function {
                    "define i32 @member() comdat($key) { ret i32 7 }"
                } else {
                    "@member = global i32 7, comdat($key)"
                };
                let name = format!("{architecture:?}-{rule}-{function}");
                let source = format!("$key = comdat {rule}\n{body}\n");
                std::fs::write(directory.join(format!("{name}.ll")), &source).unwrap();
                let output = Command::new(&clang)
                    .args([
                        "-target",
                        triple,
                        "-x",
                        "ir",
                        "-c",
                        &format!("{name}.ll"),
                        "-o",
                        &format!("{name}.o"),
                    ])
                    .current_dir(&directory)
                    .output()
                    .unwrap();
                let diagnostic = String::from_utf8_lossy(&output.stderr);
                std::fs::write(
                    directory.join(format!("{name}.log")),
                    format!(
                        "status: {}\nstdout:\n{}\nstderr:\n{diagnostic}",
                        output.status,
                        String::from_utf8_lossy(&output.stdout),
                    ),
                )
                .unwrap();
                assert!(
                    !output.status.success()
                        && diagnostic.contains("MachO doesn't support COMDATs"),
                    "{name}: {diagnostic}"
                );
                let compiled = code(&target, 7);
                let input = ObjectInput {
                    comdats: &groups,
                    endianness: endian(&target),
                    functions: if function {
                        vec![ObjectFunction {
                            name: "member",
                            body: Some(&compiled),
                            symbol: &member,
                        }]
                    } else {
                        vec![]
                    },
                    data: if function {
                        vec![]
                    } else {
                        vec![data("member", 4, &member)]
                    },
                };
                assert!(ObjectLayout::new(&target, &input, &LinkRelocTable::default()).is_err());
            }
            // 没有成员的源目录无需发射对象组；LLVM也允许未使用的声明。
            let source = format!("$key = comdat {rule}\n@outside = global i32 7\n");
            let name = format!("{architecture:?}-{rule}-unused");
            std::fs::write(directory.join(format!("{name}.ll")), &source).unwrap();
            let output = Command::new(&clang)
                .args([
                    "-target",
                    triple,
                    "-x",
                    "ir",
                    "-c",
                    &format!("{name}.ll"),
                    "-o",
                    &format!("{name}.o"),
                ])
                .current_dir(&directory)
                .output()
                .unwrap();
            std::fs::write(
                directory.join(format!("{name}.log")),
                format!(
                    "status: {}\n{}\n{}",
                    output.status,
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                ),
            )
            .unwrap();
            assert!(
                output.status.success(),
                "{name}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let outside = SymbolInfo::default();
            let input = ObjectInput {
                comdats: &groups,
                endianness: endian(&target),
                functions: vec![],
                data: vec![data("outside", 4, &outside)],
            };
            ObjectLayout::new(&target, &input, &LinkRelocTable::default())
                .unwrap()
                .finish(&[])
                .unwrap();
        }
    }
}

#[test]
fn compiled_module_owns_source_directory_after_ir_is_dropped() {
    let target =
        TargetConfig::new(BinaryFormat::Coff, Architecture::X86_64, Endianness::Little).unwrap();
    let compiled = {
        let source = "$key = comdat largest\n@key = global i32 17, comdat($key)\ndefine i32 @member() comdat $key { entry: ret i32 29 }";
        let mut module = forge_ir_llvm_parser::parse_module(source).unwrap();
        module
            .iter_functions_mut()
            .for_each(|f| f.calling_convention = forge_ir::CallConvId::named("win64"));
        CompileSession::new(x86::TargetMachine::new())
            .with_options(
                CompileOptions::off().with_object_target(Some(std::sync::Arc::new(target))),
            )
            .compile_module(&module)
            .unwrap()
    };
    let bytes = write_module(&compiled, &[]).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(
        file.comdats().next().unwrap().kind(),
        object::ComdatKind::Largest
    );
    let parts = compiled.into_parts();
    assert_eq!(parts.comdats[0].kind, ComdatKind::Largest);
    assert_eq!(parts.functions[0].symbol.comdat, Some(ComdatId(0)));
    assert!(parts.globals[0].symbol.comdat.is_some());
}

#[test]
fn weak_coff_data_uses_fallback_or_dedup_group_according_to_linkage() {
    for target in targets().filter(|t| t.format() == BinaryFormat::Coff) {
        for linkage in [
            Linkage::WeakAny,
            Linkage::WeakODR,
            Linkage::LinkOnceAny,
            Linkage::LinkOnceODR,
        ] {
            let info = SymbolInfo {
                linkage,
                ..Default::default()
            };
            let input = ObjectInput {
                comdats: &[],
                endianness: endian(&target),
                functions: vec![],
                data: vec![data("weak_data", 13, &info)],
            };
            let bytes = ObjectLayout::new(&target, &input, &LinkRelocTable::default())
                .unwrap()
                .finish(&[])
                .unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            let symbol = file
                .symbols()
                .find(|s| {
                    s.name()
                        .is_ok_and(|n| n.trim_start_matches('_') == "weak_data")
                })
                .unwrap();
            assert_eq!(symbol.is_weak(), linkage == Linkage::WeakAny);
            assert_eq!(
                file.comdats().count(),
                usize::from(linkage != Linkage::WeakAny)
            );
        }
    }
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
fn independent_llvm_group_and_native_caller_agree_on_data_led_selection() {
    use std::path::Path;
    use std::process::Command;
    let target =
        TargetConfig::new(BinaryFormat::Coff, Architecture::X86_64, Endianness::Little).unwrap();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../../target/tmp/source-comdat/{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let directory = directory.canonicalize().unwrap();
    let clang = llvm_tool("clang");
    // LLVM 定义者由自己的 IR 生成，不能用同一 writer 生成两侧对象后称为独立对照。
    std::fs::write(
        directory.join("llvm.ll"),
        r#"
        target triple = "x86_64-pc-windows-msvc"
        $key = comdat largest
        @key = global { ptr, ptr, ptr, [3 x i32] } { ptr @member, ptr @zero, ptr @reference, [3 x i32] [i32 29, i32 29, i32 29] }, comdat($key)
        @reference = private constant ptr @key, comdat($key)
        @zero = private global [37 x i8] zeroinitializer, comdat($key)
        define private i32 @member() comdat($key) { ret i32 29 }
    "#,
    )
    .unwrap();
    let run = |command: &mut Command, log: &str| {
        let output = command.current_dir(&directory).output().unwrap();
        std::fs::write(
            directory.join(log),
            format!(
                "status={}\nstdout:\n{}\nstderr:\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        )
        .unwrap();
        assert!(
            output.status.success(),
            "{log}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(
        Command::new(clang).args(["-x", "ir", "-c", "llvm.ll", "-o", "llvm.obj"]),
        "llvm.log",
    );
    // 两份对象只有 key 参与公共名字解析，私有成员通过 key 内的目标指针访问。
    // MSVC/LLD 对两份纯 LLVM 对象的同名公共关联成员也会报重复定义，
    // 故另存纯 LLVM 失败证据；此处以常见的单公共 key / 私有实现模式实际链接。
    let mut source = forge_ir_llvm_parser::parse_module(r#"
        target datalayout = "e-p:64:64"
        $key = comdat largest
        @key = global { ptr, ptr, ptr, i32 } { ptr @member, ptr @zero, ptr @reference, i32 17 }, comdat($key)
        @reference = private constant ptr @key, comdat($key)
        @zero = private global [37 x i8] zeroinitializer, comdat($key)
        @outside = global [3 x i8] zeroinitializer
        define private i32 @member() comdat $key { entry: ret i32 17 }
    "#).unwrap();
    source
        .iter_functions_mut()
        .for_each(|f| f.calling_convention = forge_ir::CallConvId::named("win64"));
    let compiled = CompileSession::new(x86::TargetMachine::new())
        .with_options(
            CompileOptions::off().with_object_target(Some(std::sync::Arc::new(target.clone()))),
        )
        .compile_module(&source)
        .unwrap();
    let a = write_module(&compiled, &[]).unwrap();
    let b = std::fs::read(directory.join("llvm.obj")).unwrap();
    std::fs::write(directory.join("forge.obj"), &a).unwrap();
    std::fs::write(
        directory.join("caller.rs"),
        r#"
        #[repr(C)] struct Key {
            member: unsafe extern "C" fn() -> u32,
            zero: *const u8,
            reference: *const *const Key,
            marker: [u32; 3],
        }
        unsafe extern "C" {
            static key: Key;
            static outside: [u8; 3];
        }
        fn main() {
            // 定义者和调用者分别编译；仅在所有输入已独立链接后访问静态符号。
            unsafe {
                assert_eq!((key.member)(), 29);
                assert_eq!(key.marker, [29; 3]);
                assert_eq!(*key.reference, &raw const key);
                assert_eq!(std::slice::from_raw_parts(key.zero, 37), [0; 37]);
                assert_eq!(outside, [0; 3]);
            }
        }
    "#,
    )
    .unwrap();
    for (order, inputs) in [[&a, &b], [&b, &a]].into_iter().enumerate() {
        let composed = compose_objects(&target, &[inputs[0], inputs[1]]).unwrap();
        std::fs::write(directory.join("composed.obj"), composed).unwrap();
        for (mode, files) in [
            ("separate", vec!["forge.obj", "llvm.obj"]),
            ("composed", vec!["composed.obj"]),
        ] {
            // 每个链接场景保留独立可执行文件，避免覆盖刚执行过的 Windows 映像；
            // 两种输入顺序及两种组合方式的执行产物也可分别复核。
            let executable = format!("caller-{order}-{mode}.exe");
            let mut command =
                Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
            // MSVC 用 /DEBUG:NONE 关闭调试输出；/PDB:NONE 会把 NONE 当作文件名。
            command.args([
                "caller.rs",
                "--edition=2024",
                "-Cpanic=abort",
                "-Clink-arg=/DEBUG:NONE",
                "-o",
                &executable,
            ]);
            for file in files {
                command.arg(format!("-Clink-arg={file}"));
            }
            run(&mut command, &format!("{order}-{mode}-link.log"));
            // 四次实际执行同时检查关联函数、重定位指针、零数据和无关强定义。
            run(
                &mut Command::new(directory.join(&executable)),
                &format!("{order}-{mode}-execute.log"),
            );
        }
    }
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
fn native_weak_data_survives_composition_and_accepts_later_strong_definition() {
    use std::process::Command;
    let target =
        TargetConfig::new(BinaryFormat::Coff, Architecture::X86_64, Endianness::Little).unwrap();
    let info = SymbolInfo {
        linkage: Linkage::WeakAny,
        ..Default::default()
    };
    let initial = 17u32.to_le_bytes();
    let mut value = data("weak_data", 4, &info);
    value.initializer = ObjectInitializer::Bytes(&initial);
    let input = ObjectInput {
        comdats: &[],
        endianness: endian(&target),
        functions: vec![],
        data: vec![value],
    };
    let weak = ObjectLayout::new(&target, &input, &LinkRelocTable::default())
        .unwrap()
        .finish(&[])
        .unwrap();
    let composed = compose_objects(&target, &[&weak]).unwrap();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../../target/tmp/weak-data/{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let directory = directory.canonicalize().unwrap();
    std::fs::write(directory.join("weak.obj"), weak).unwrap();
    std::fs::write(directory.join("composed.obj"), composed).unwrap();
    std::fs::write(
        directory.join("caller.rs"),
        r#"
        #[cfg(strong)]
        #[unsafe(no_mangle)] pub static weak_data: u32 = 29;
        unsafe extern "C" { #[link_name = "weak_data"] static imported: u32; }
        fn main() {
            // 用真实导入重定位读取胜者，避免编译器把本文件强初值折叠为测试结果。
            let actual = unsafe { std::ptr::read_volatile(&raw const imported) };
            assert_eq!(actual, if cfg!(strong) { 29 } else { 17 });
        }
    "#,
    )
    .unwrap();
    for file in ["weak.obj", "composed.obj"] {
        for strong in [false, true] {
            let mut command =
                Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
            command
                .current_dir(&directory)
                .args([
                    "caller.rs",
                    "--edition=2024",
                    "-Cpanic=abort",
                    "-Clink-arg=/DEBUG:NONE",
                    "-o",
                    "caller.exe",
                ])
                .arg(format!("-Clink-arg={file}"));
            if strong {
                command.args(["--cfg", "strong"]);
            }
            let output = command.output().unwrap();
            let label = format!("{file}-{strong}");
            std::fs::write(
                directory.join(format!("{label}-link.log")),
                format!(
                    "status={}\n{}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr)
                ),
            )
            .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let output = Command::new(directory.join("caller.exe")).output().unwrap();
            std::fs::write(
                directory.join(format!("{label}-execute.log")),
                format!(
                    "status={}\n{}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr)
                ),
            )
            .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

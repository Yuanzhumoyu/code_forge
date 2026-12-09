//! 检查真实对象标志与独立链接器的导出结果，避免只比较共用映射的两条 API。
use forge_codegen::{CompiledFunction, DataAccess};
#[path = "common/target.rs"]
mod target_fixture;
use forge_ir::ir::symbol::{Linkage, SymbolInfo, Visibility};
use forge_object::target::{Architecture, BinaryFormat, Endianness};
use forge_object::{
    LinkRelocTable, ObjectData, ObjectFunction, ObjectInitializer, ObjectInput, ObjectLayout,
    ObjectWriter, TargetConfig, compose_objects,
};
use object::{
    Object, ObjectComdat, ObjectSection, ObjectSymbol, SymbolFlags, SymbolKind, SymbolScope,
};

fn function(target: &TargetConfig) -> CompiledFunction {
    // 对象标志测试只把字节当作内容；实际链接测试限于此 x86 RET 的目标。
    CompiledFunction {
        target: target_fixture::target(target),
        alignment: 1,
        code: vec![0xc3],
        code_size: 1,
        relocations: vec![],
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    }
}

fn fixture(target: &TargetConfig, protected: bool) -> Vec<u8> {
    let public = SymbolInfo::default();
    let hidden = SymbolInfo {
        visibility: Visibility::Hidden,
        ..Default::default()
    };
    let protected_info = SymbolInfo {
        visibility: Visibility::Protected,
        ..Default::default()
    };
    let local = SymbolInfo {
        linkage: Linkage::Internal,
        ..Default::default()
    };
    let dso_local = SymbolInfo {
        dso_local: true,
        ..Default::default()
    };
    let mut attrs = vec![
        ("public", &public),
        ("hidden", &hidden),
        ("local", &local),
        ("dso_local", &dso_local),
    ];
    if protected {
        attrs.push(("protected", &protected_info));
    }
    let names: Vec<_> = attrs
        .iter()
        .map(|(name, _)| format!("{name}_data"))
        .collect();
    let body = function(target);
    let input = ObjectInput {
        comdats: &[],
        endianness: if target.endianness() == Endianness::Little {
            forge_ir::Endianness::Little
        } else {
            forge_ir::Endianness::Big
        },
        functions: attrs
            .iter()
            .map(|(name, symbol)| ObjectFunction {
                name,
                body: Some(&body),
                symbol,
            })
            .collect(),
        data: attrs
            .iter()
            .zip(&names)
            .map(|((_, symbol), name)| ObjectData {
                name,
                addr_space: 0,
                size: 4,
                allocation_size: 4,
                alignment: 4,
                access: DataAccess::ReadWrite,
                initializer: ObjectInitializer::Zero,
                symbol,
                relocations: &[],
                is_ifunc: false,
            })
            .collect(),
    };
    ObjectLayout::new(target, &input, &LinkRelocTable::default())
        .unwrap()
        .finish(&[])
        .unwrap()
}

#[test]
fn elf_visibility_and_binding_are_independent_of_architecture_and_width() {
    for (arch, endian) in [
        (Architecture::Msp430, Endianness::Little),
        (Architecture::I386, Endianness::Little),
        (Architecture::PowerPc, Endianness::Big),
        (Architecture::X86_64, Endianness::Little),
    ] {
        let target = TargetConfig::new(BinaryFormat::Elf, arch, endian).unwrap();
        let bytes = fixture(&target, true);
        for bytes in [&bytes, &compose_objects(&target, &[&bytes]).unwrap()] {
            let file = object::File::parse(bytes.as_slice()).unwrap();
            for (name, expected, local) in [
                ("public", object::elf::STV_DEFAULT, false),
                ("hidden", object::elf::STV_HIDDEN, false),
                ("protected", object::elf::STV_PROTECTED, false),
                ("local", object::elf::STV_DEFAULT, true),
                ("dso_local", object::elf::STV_DEFAULT, false),
            ] {
                for suffix in ["", "_data"] {
                    let name = format!("{name}{suffix}");
                    let symbol = file
                        .symbols()
                        .find(|s| s.name() == Ok(name.as_str()))
                        .unwrap();
                    let SymbolFlags::Elf { st_info, st_other } = symbol.flags() else {
                        panic!("ELF flags required")
                    };
                    assert_eq!(st_other.visibility(), expected, "{arch:?} {name}");
                    assert_eq!(
                        st_info.st_bind(),
                        if local {
                            object::elf::STB_LOCAL
                        } else {
                            object::elf::STB_GLOBAL
                        }
                    );
                    assert_eq!(
                        st_info.st_type(),
                        if suffix.is_empty() {
                            object::elf::STT_FUNC
                        } else {
                            object::elf::STT_OBJECT
                        }
                    );
                }
            }
        }
        // 逐项 API 也必须提供真正默认可见的定义，不能只修公共事务包装。
        let mut writer = ObjectWriter::new(&target).unwrap();
        let body = function(&target);
        writer.add_function("direct", &body).unwrap();
        writer.add_data("direct_data", &[0; 4], 4).unwrap();
        let bytes = writer.write_to_vec().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        for name in ["direct", "direct_data"] {
            let s = file.symbols().find(|s| s.name() == Ok(name)).unwrap();
            assert_eq!(s.scope(), SymbolScope::Dynamic);
        }
    }
}

#[test]
fn macho_hidden_is_private_external_and_unsupported_visibility_is_rejected() {
    let target = TargetConfig::new(
        BinaryFormat::MachO,
        Architecture::X86_64,
        Endianness::Little,
    )
    .unwrap();
    let bytes = fixture(&target, false);
    let file = object::File::parse(bytes.as_slice()).unwrap();
    for (name, expected) in [
        ("public", SymbolScope::Dynamic),
        ("hidden", SymbolScope::Linkage),
        ("local", SymbolScope::Compilation),
        ("dso_local", SymbolScope::Dynamic),
    ] {
        for suffix in ["", "_data"] {
            let name = format!("_{name}{suffix}");
            assert_eq!(
                file.symbols()
                    .find(|s| s.name() == Ok(name.as_str()))
                    .unwrap()
                    .scope(),
                expected
            );
        }
    }
    for (format, visibility) in [
        (BinaryFormat::MachO, Visibility::Protected),
        (BinaryFormat::Coff, Visibility::Hidden),
        (BinaryFormat::Coff, Visibility::Protected),
    ] {
        let target = TargetConfig::new(format, Architecture::X86_64, Endianness::Little).unwrap();
        let body = function(&target);
        let info = SymbolInfo {
            visibility,
            ..Default::default()
        };
        let input = ObjectInput {
            comdats: &[],
            endianness: forge_ir::Endianness::Little,
            functions: vec![ObjectFunction {
                name: "f",
                body: Some(&body),
                symbol: &info,
            }],
            data: vec![],
        };
        assert!(ObjectLayout::new(&target, &input, &LinkRelocTable::default()).is_err());
    }
}

fn elf_symbol(
    visibility: object::elf::SymbolVisibility,
    kind: object::elf::SymbolType,
    weak: bool,
    definition: bool,
) -> Vec<u8> {
    use object::write::{Object as Writer, Symbol, SymbolSection};
    let mut writer = Writer::new(BinaryFormat::Elf, Architecture::I386, Endianness::Little);
    let section = if definition {
        let section = writer.add_section(vec![], b".data".to_vec(), object::SectionKind::Data);
        writer.append_section_data(section, &[0; 4], 4);
        SymbolSection::Section(section)
    } else {
        SymbolSection::Undefined
    };
    writer.add_symbol(Symbol {
        name: b"shared".to_vec(),
        value: 0,
        size: if definition { 4 } else { 0 },
        kind: SymbolKind::Data,
        scope: SymbolScope::Dynamic,
        weak,
        section,
        flags: SymbolFlags::Elf {
            st_info: object::elf::SymbolInfo::new(
                if weak {
                    object::elf::STB_WEAK
                } else {
                    object::elf::STB_GLOBAL
                },
                kind,
            ),
            st_other: visibility.into(),
        },
    });
    writer.write().unwrap()
}

fn weak_function_object(target: &TargetConfig, linkage: Linkage) -> Vec<u8> {
    let weak = linkage != Linkage::External;
    let symbol = SymbolInfo {
        linkage,
        ..Default::default()
    };
    let mut body = function(target);
    body.code = vec![0xb8, if weak { 17 } else { 29 }, 0, 0, 0, 0xc3];
    body.code_size = body.code.len();
    let layout = ObjectLayout::new(
        target,
        &ObjectInput {
            comdats: &[],
            endianness: forge_ir::Endianness::Little,
            functions: vec![ObjectFunction {
                name: "selected",
                body: Some(&body),
                symbol: &symbol,
            }],
            data: vec![],
        },
        &LinkRelocTable::default(),
    )
    .unwrap();
    assert_eq!(layout.text_span_from("selected").unwrap(), 6);
    layout.finish(&[]).unwrap()
}

#[test]
fn weak_definitions_use_native_binding_or_one_function_comdat() {
    for format in [BinaryFormat::Elf, BinaryFormat::Coff, BinaryFormat::MachO] {
        let target = TargetConfig::new(format, Architecture::X86_64, Endianness::Little).unwrap();
        let bytes = weak_function_object(&target, Linkage::WeakODR);
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let name = if format == BinaryFormat::MachO {
            "_selected"
        } else {
            "selected"
        };
        let symbol = file.symbols().find(|s| s.name() == Ok(name)).unwrap();
        if format == BinaryFormat::Coff {
            // COFF 定义的合并单位是 COMDAT 段；不能把它误写成带回退别名的弱导入。
            assert!(!symbol.is_weak());
            let groups: Vec<_> = file.comdats().collect();
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].kind(), object::ComdatKind::Any);
            assert_eq!(groups[0].symbol(), symbol.index());
            assert_eq!(
                groups[0].sections().collect::<Vec<_>>(),
                vec![symbol.section_index().unwrap()]
            );
        } else {
            assert!(symbol.is_weak());
        }
        assert_eq!(
            file.section_by_index(symbol.section_index().unwrap())
                .unwrap()
                .data()
                .unwrap(),
            &[0xb8, 17, 0, 0, 0, 0xc3]
        );
    }
}

#[test]
fn independent_linkers_choose_strong_definition_in_both_input_orders() {
    use std::process::Command;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../../target/tmp/weak-symbols/{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    use forge_test_model::tools::llvm as tool;
    for format in [BinaryFormat::Elf, BinaryFormat::Coff] {
        let target = TargetConfig::new(format, Architecture::X86_64, Endianness::Little).unwrap();
        // WeakAny 允许强定义覆盖；ODR/COMDAT 的契约是同定义合并，不能混为一谈。
        std::fs::write(
            dir.join("weak.o"),
            weak_function_object(&target, Linkage::WeakAny),
        )
        .unwrap();
        std::fs::write(
            dir.join("strong.o"),
            weak_function_object(&target, Linkage::External),
        )
        .unwrap();
        for inputs in [["weak.o", "strong.o"], ["strong.o", "weak.o"]] {
            for mode in 0..4 {
                // 比较分开的输入与主仓库组合出口，再由独立链接器按真实导出地址
                // 读取结果；弱覆盖不能只以 object read 的 weak 标记作为验收。
                let linker_inputs = if mode == 1 {
                    let a = std::fs::read(dir.join(inputs[0])).unwrap();
                    let b = std::fs::read(dir.join(inputs[1])).unwrap();
                    std::fs::write(
                        dir.join("composed.o"),
                        compose_objects(&target, &[&a, &b]).unwrap(),
                    )
                    .unwrap();
                    vec!["composed.o"]
                } else if mode >= 2 {
                    // 单独组合弱定义以后再提供强定义，验证回退边没有被提前
                    // 实化为强定义；没有覆盖者时也必须仍然回退到返回17的函数。
                    let weak = std::fs::read(dir.join("weak.o")).unwrap();
                    std::fs::write(
                        dir.join("composed-weak.o"),
                        compose_objects(&target, &[&weak]).unwrap(),
                    )
                    .unwrap();
                    if mode == 2 {
                        vec!["composed-weak.o", "strong.o"]
                    } else {
                        vec!["composed-weak.o"]
                    }
                } else {
                    inputs.to_vec()
                };
                let mut command = Command::new(tool(if format == BinaryFormat::Coff {
                    "lld-link"
                } else {
                    "ld.lld"
                }));
                command.current_dir(&dir);
                if format == BinaryFormat::Coff {
                    command.args([
                        "/dll",
                        "/noentry",
                        "/nodefaultlib",
                        "/debug:none",
                        "/manifest:no",
                        "/export:selected",
                        "/out:linked.dll",
                    ]);
                } else {
                    command.args(["-shared", "-o", "linked.so"]);
                }
                let output = command
                    .args(linker_inputs)
                    .output()
                    .expect("independent LLVM linker required");
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                let bytes = std::fs::read(dir.join(if format == BinaryFormat::Coff {
                    "linked.dll"
                } else {
                    "linked.so"
                }))
                .unwrap();
                let file = object::File::parse(bytes.as_slice()).unwrap();
                let address = if format == BinaryFormat::Coff {
                    let export = file
                        .exports()
                        .unwrap()
                        .map(Result::unwrap)
                        .find(|e| e.name() == object::NameOrOrdinal::Name(b"selected".as_slice()))
                        .unwrap();
                    let object::ExportTarget::Address { address } = export.target() else {
                        panic!("code export required");
                    };
                    address
                } else {
                    file.dynamic_symbols()
                        .find(|s| s.name() == Ok("selected"))
                        .unwrap()
                        .address()
                };
                // 强定义返回29；按导出地址读取真实机器码，验证胜者而非只验证链接成功。
                let code = file
                    .sections()
                    .find_map(|s| s.data_range(address, 6).unwrap())
                    .unwrap();
                assert_eq!(
                    code,
                    &[0xb8, if mode == 3 { 17 } else { 29 }, 0, 0, 0, 0xc3]
                );
            }
        }
        if format == BinaryFormat::Coff {
            // 调用者先于被调弱定义，两个对象又带同一 ODR 实例：前向身份、COMDAT
            // 顺序和重复合并必须同时成立，不能只验证一个没有重定位的弱函数。
            let mut caller = function(&target);
            caller.code = vec![0xe8, 0, 0, 0, 0, 0xc3];
            caller.code_size = caller.code.len();
            caller.relocations.push(forge_codegen::Relocation {
                endian: forge_ir::Endianness::Little,
                offset: 1,
                kind: forge_codegen::RelocKind::relative(4, -4),
                reloc: Default::default(),
                symbol: forge_codegen::SymbolRef::named("selected"),
                addend: 0,
            });
            let mut callee = function(&target);
            callee.code = vec![0xb8, 17, 0, 0, 0, 0xc3];
            callee.code_size = callee.code.len();
            let public = SymbolInfo::default();
            let odr = SymbolInfo {
                linkage: Linkage::WeakODR,
                ..Default::default()
            };
            let input = ObjectInput {
                comdats: &[],
                endianness: forge_ir::Endianness::Little,
                functions: vec![
                    ObjectFunction {
                        name: "caller",
                        body: Some(&caller),
                        symbol: &public,
                    },
                    ObjectFunction {
                        name: "selected",
                        body: Some(&callee),
                        symbol: &odr,
                    },
                ],
                data: vec![],
            };
            std::fs::write(
                dir.join("forward.o"),
                ObjectLayout::new(&target, &input, &LinkRelocTable::default())
                    .unwrap()
                    .finish(&[])
                    .unwrap(),
            )
            .unwrap();
            std::fs::write(
                dir.join("duplicate.o"),
                weak_function_object(&target, Linkage::WeakODR),
            )
            .unwrap();
            let forward = std::fs::read(dir.join("forward.o")).unwrap();
            let duplicate = std::fs::read(dir.join("duplicate.o")).unwrap();
            std::fs::write(
                dir.join("composed-forward.o"),
                compose_objects(&target, &[&forward, &duplicate]).unwrap(),
            )
            .unwrap();
            for inputs in [vec!["forward.o", "duplicate.o"], vec!["composed-forward.o"]] {
                let output = Command::new(tool("lld-link"))
                    .current_dir(&dir)
                    .args([
                        "/dll",
                        "/noentry",
                        "/nodefaultlib",
                        "/debug:none",
                        "/manifest:no",
                        "/export:caller",
                        "/out:forward.dll",
                    ])
                    .args(inputs)
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                let bytes = std::fs::read(dir.join("forward.dll")).unwrap();
                let file = object::File::parse(bytes.as_slice()).unwrap();
                let export = file
                    .exports()
                    .unwrap()
                    .map(Result::unwrap)
                    .find(|e| e.name() == object::NameOrOrdinal::Name(b"caller".as_slice()))
                    .unwrap();
                let object::ExportTarget::Address { address } = export.target() else {
                    panic!("code export required");
                };
                let read = |address| {
                    file.sections()
                        .find_map(|s| s.data_range(address, 6).unwrap())
                        .unwrap()
                };
                let code = read(address);
                let displacement = i32::from_le_bytes(code[1..5].try_into().unwrap());
                let destination = address
                    .checked_add(5)
                    .unwrap()
                    .checked_add_signed(i64::from(displacement))
                    .unwrap();
                assert_eq!(read(destination), &[0xb8, 17, 0, 0, 0, 0xc3]);
            }
        }
    }
}

#[test]
fn composition_merges_all_visibility_constraints_and_known_types_in_both_orders() {
    use object::elf::*;
    let target =
        TargetConfig::new(BinaryFormat::Elf, Architecture::I386, Endianness::Little).unwrap();
    for (a, b, expected) in [
        (STV_DEFAULT, STV_HIDDEN, STV_HIDDEN),
        (STV_PROTECTED, STV_DEFAULT, STV_PROTECTED),
        (STV_HIDDEN, STV_PROTECTED, STV_HIDDEN),
        (STV_HIDDEN, STV_INTERNAL, STV_INTERNAL),
    ] {
        let declaration = elf_symbol(a, STT_OBJECT, true, false);
        for definition in [false, true] {
            let other = elf_symbol(b, STT_NOTYPE, false, definition);
            for input in [
                [declaration.as_slice(), other.as_slice()],
                [other.as_slice(), declaration.as_slice()],
            ] {
                let bytes = compose_objects(&target, &input).unwrap();
                let file = object::File::parse(bytes.as_slice()).unwrap();
                let s = file.symbols().find(|s| s.name() == Ok("shared")).unwrap();
                let SymbolFlags::Elf { st_info, st_other } = s.flags() else {
                    panic!("ELF")
                };
                assert_eq!(st_info.st_bind(), STB_GLOBAL);
                assert_eq!(st_info.st_type(), STT_OBJECT);
                assert_eq!(st_other.visibility(), expected);
                assert_eq!(s.is_undefined(), !definition);
            }
        }
    }
    let a = elf_symbol(STV_DEFAULT, STT_OBJECT, false, false);
    let b = elf_symbol(STV_DEFAULT, STT_FUNC, false, true);
    for input in [[a.as_slice(), b.as_slice()], [b.as_slice(), a.as_slice()]] {
        assert!(
            compose_objects(&target, &input)
                .unwrap_err()
                .to_string()
                .contains("conflicting ELF symbol types")
        );
    }
}

#[test]
fn module_adapter_preserves_explicit_data_visibility() {
    let ir = forge_ir_llvm_parser::parse_module(
        r#"
        target datalayout = "e-p:32:32"
        @public = global i32 1
        @hidden = hidden global i32 2
        @protected = protected global i32 3
        @import = external hidden global i32
    "#,
    )
    .unwrap();
    let target =
        TargetConfig::new(BinaryFormat::Elf, Architecture::I386, Endianness::Little).unwrap();
    let module = forge_codegen::CompileSession::new(forge_codegen::x86::TargetMachine::new())
        .with_options(
            forge_codegen::CompileOptions::off()
                .with_object_target(Some(std::sync::Arc::new(target))),
        )
        .compile_module(&ir)
        .unwrap();
    let bytes = forge_object::write_module(&module, &[]).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    for (name, visibility) in [
        ("public", object::elf::STV_DEFAULT),
        ("hidden", object::elf::STV_HIDDEN),
        ("protected", object::elf::STV_PROTECTED),
        ("import", object::elf::STV_HIDDEN),
    ] {
        let s = file.symbols().find(|s| s.name() == Ok(name)).unwrap();
        let SymbolFlags::Elf { st_other, .. } = s.flags() else {
            panic!("ELF")
        };
        assert_eq!(st_other.visibility(), visibility);
    }
}

#[test]
#[cfg(windows)]
fn llvm_shared_link_exports_public_and_protected_but_not_hidden_symbols() {
    use std::process::Command;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/tmp/symbol-visibility");
    std::fs::create_dir_all(&root).unwrap();
    for (arch, triple, emulation) in [
        (Architecture::I386, "i386-unknown-linux-gnu", "elf_i386"),
        (
            Architecture::X86_64,
            "x86_64-unknown-linux-gnu",
            "elf_x86_64",
        ),
    ] {
        let dir = root.join(emulation);
        std::fs::create_dir_all(&dir).unwrap();
        let target = TargetConfig::new(BinaryFormat::Elf, arch, Endianness::Little).unwrap();
        let mut provider = fixture(&target, true);
        if arch == Architecture::X86_64 {
            // lea 返回函数自身代码地址。公开符号可抢占，但 CodeOffset 仍必须绑定本地；
            // 若误用公开符号作 PC32 目标，独立 ELF 共享链接器会拒绝该重定位。
            let mut writer = ObjectWriter::new(&target).unwrap();
            writer.add_function("padding", &function(&target)).unwrap();
            let mut body = function(&target);
            body.alignment = 16;
            body.code = vec![0x48, 0x8d, 0x05, 0, 0, 0, 0, 0xc3];
            body.code_size = body.code.len();
            body.relocations.push(forge_codegen::Relocation {
                endian: forge_ir::Endianness::Little,
                offset: 3,
                kind: forge_codegen::RelocKind::relative(4, -4),
                reloc: Default::default(),
                symbol: forge_codegen::SymbolRef::CodeOffset(0),
                addend: 0,
            });
            writer.add_function("self_address", &body).unwrap();
            provider =
                compose_objects(&target, &[&provider, &writer.write_to_vec().unwrap()]).unwrap();
        }
        std::fs::write(dir.join("provider.o"), provider).unwrap();
        let run = |cmd: &mut Command| {
            let output = cmd.current_dir(&dir).output().expect("LLVM tools required");
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run(Command::new("ld.lld.exe").args([
            "-m",
            emulation,
            "-shared",
            "provider.o",
            "-o",
            "libprovider.so",
        ]));
        let bytes = std::fs::read(dir.join("libprovider.so")).unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        for name in [
            "public",
            "protected",
            "dso_local",
            "public_data",
            "protected_data",
            "dso_local_data",
        ] {
            assert!(
                file.dynamic_symbols()
                    .any(|s| s.name() == Ok(name) && s.is_definition()),
                "missing export {name}"
            );
        }
        for name in ["hidden", "local", "hidden_data", "local_data"] {
            assert!(
                !file.dynamic_symbols().any(|s| s.name() == Ok(name)),
                "unexpected export {name}"
            );
        }
        std::fs::write(dir.join("caller.c"), "extern void public(void); extern int protected_data; int caller(void) { public(); return protected_data; }").unwrap();
        run(Command::new("clang").args([
            "-target", triple, "-fPIC", "-c", "caller.c", "-o", "caller.o",
        ]));
        run(Command::new("ld.lld.exe").args([
            "-m",
            emulation,
            "-shared",
            "--no-undefined",
            "caller.o",
            "libprovider.so",
            "-o",
            "libcaller.so",
        ]));
        // 强隐藏声明必须约束默认可见定义；比较 Forge 合成与独立 lld -r 的最终导出。
        let definition = elf_symbol(
            object::elf::STV_DEFAULT,
            object::elf::STT_OBJECT,
            false,
            true,
        );
        let declaration = elf_symbol(
            object::elf::STV_HIDDEN,
            object::elf::STT_OBJECT,
            false,
            false,
        );
        if arch == Architecture::I386 {
            std::fs::write(dir.join("definition.o"), &definition).unwrap();
            std::fs::write(dir.join("declaration.o"), &declaration).unwrap();
            std::fs::write(
                dir.join("merged.o"),
                compose_objects(&target, &[&definition, &declaration]).unwrap(),
            )
            .unwrap();
            run(Command::new("ld.lld.exe").args([
                "-m",
                emulation,
                "-r",
                "definition.o",
                "declaration.o",
                "-o",
                "llvm-merged.o",
            ]));
            for input in ["merged.o", "llvm-merged.o"] {
                run(Command::new("ld.lld.exe").args([
                    "-m",
                    emulation,
                    "-shared",
                    input,
                    "-o",
                    "hidden.so",
                ]));
                let bytes = std::fs::read(dir.join("hidden.so")).unwrap();
                let file = object::File::parse(bytes.as_slice()).unwrap();
                assert!(!file.dynamic_symbols().any(|s| s.name() == Ok("shared")));
            }
        }
    }
}

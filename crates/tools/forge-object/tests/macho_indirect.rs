//! LLVM 对象与独立目录读取验证原生间接引用，不把可执行文件的合成表当输入表证据。
use forge_object::{TargetConfig, compose_objects};
use object::read::macho::{MachHeader, MachOFile, Section as _};
use object::{Object, ObjectSection, ObjectSymbol, macho};

#[path = "macho_indirect/raw.rs"]
mod raw;
#[path = "macho_composition/tools.rs"]
// 本套件消费对象目录；共用工具中的最终映像辅助函数由其他链接套件使用。
#[allow(dead_code)]
mod tools;

#[derive(Debug, PartialEq, Eq, Clone)]
enum Referent {
    Name(String),
    Sentinel(u32),
}

fn describe<M: MachHeader>(file: &MachOFile<'_, M>) -> Vec<(String, u64, Vec<Referent>)> {
    let endian = file.endian();
    let commands = file.macho_load_commands().unwrap();
    let command = commands
        .map(Result::unwrap)
        .find(|c| c.cmd() == macho::LC_DYSYMTAB)
        .unwrap();
    let table = command
        .dysymtab()
        .unwrap()
        .unwrap()
        .indirect_symbols(endian, file.data())
        .unwrap();
    let symbols: Vec<_> = file.symbols().collect();
    file.sections()
        .filter_map(|section| {
            let header = section.macho_section();
            let typ = header.flags(endian).typ();
            let width = if typ == macho::S_SYMBOL_STUBS {
                u64::from(header.reserved2(endian))
            } else if matches!(
                typ,
                macho::S_NON_LAZY_SYMBOL_POINTERS
                    | macho::S_LAZY_SYMBOL_POINTERS
                    | macho::S_LAZY_DYLIB_SYMBOL_POINTERS
                    | macho::S_THREAD_LOCAL_VARIABLE_POINTERS
            ) {
                u64::from(file.architecture().address_size().unwrap().bytes())
            } else {
                return None;
            };
            let start = header.reserved1(endian) as usize;
            let count = (section.size() / width) as usize;
            let entries = table[start..start + count]
                .iter()
                .map(|entry| {
                    let value = entry.get(endian);
                    value.index().map_or(Referent::Sentinel(value.0), |i| {
                        Referent::Name(symbols[i as usize].name().unwrap().into())
                    })
                })
                .collect();
            Some((section.name().unwrap().into(), width, entries))
        })
        .collect()
}

fn directory(bytes: &[u8]) -> Vec<(String, u64, Vec<Referent>)> {
    match object::File::parse(bytes).unwrap() {
        object::File::MachO32(file) => describe(&file),
        object::File::MachO64(file) => describe(&file),
        _ => unreachable!(),
    }
}

fn pointer_value(file: &object::File<'_>, address: u64, width: u64) -> u64 {
    let data = tools::bytes_at(file, address, width as usize);
    let value = if width == 4 {
        u64::from(u32::from_le_bytes(data.try_into().unwrap()))
    } else {
        u64::from_le_bytes(data.try_into().unwrap())
    };
    let section = file
        .sections()
        .find(|s| s.address() <= address && address < s.address() + s.size())
        .unwrap();
    let relocation = section
        .relocations()
        .find(|(offset, _)| *offset == address - section.address());
    if let Some((_, relocation)) = relocation {
        assert_eq!(relocation.kind(), object::RelocationKind::Absolute);
        assert_eq!(u64::from(relocation.size()), width * 8);
        assert!(relocation.has_implicit_addend());
        // 外部形式可引用本地nlist：字段仍是addend，地址由符号表达式提供。
        // 段形式的隐式字段已含目标地址，不能再加一次段基址。
        if let object::RelocationTarget::Symbol(index) = relocation.target() {
            return value
                + file.symbol_by_index(index).unwrap().address()
                + u64::try_from(relocation.addend()).unwrap();
        }
    }
    value
}

#[test]
fn clang_pointer_and_stub_directory_names_survive_merging_and_second_composition() {
    for (triple, width, stub, leaf, platform) in [
        ("i386-apple-macosx11.0.0", 4, 5, "retl", "macos,11,0"),
        ("x86_64-apple-macosx11.0.0", 8, 6, "retq", "macos,11,0"),
        ("arm64-apple-macosx11.0.0", 8, 4, "ret", "macos,11,0"),
        ("arm64_32-apple-watchos7.0.0", 4, 4, "ret", "watchos,7,0"),
    ] {
        let root = tools::directory(&format!("indirect-{triple}"));
        let directive = if width == 4 { ".long" } else { ".quad" };
        let inputs: Vec<_> = ["a","b"].into_iter().map(|tag| {
            let source = format!(
                ".build_version {platform}\n.subsections_via_symbols\n.text\n.globl _keep_{tag}\n_keep_{tag}:\n{leaf}\n.globl _weak\n.weak_definition _weak\n_weak:\n{leaf}\nlocal_{tag}:\n{leaf}\nabs_{tag}=17\n.section __DATA,__nl_ptrs,non_lazy_symbol_pointers\n.globl _ptrs_{tag}\n_ptrs_{tag}:\n.indirect_symbol _external\n{directive} 0\n.indirect_symbol local_{tag}\n{directive} local_{tag}\n.indirect_symbol abs_{tag}\n{directive} 17\n.section __DATA,__la_ptrs,lazy_symbol_pointers\n.indirect_symbol _lazy\n{directive} 0\n.section __DATA,__tlv_ptrs,thread_local_variable_pointers\n.indirect_symbol _tls\n{directive} 0\n.section __TEXT,__stubs,symbol_stubs,pure_instructions,{stub}\n.indirect_symbol _external\n.space {stub},0x90\n"
            );
            let bytes = tools::assemble(&root,triple,tag,&source);
            tools::run(&root,"llvm-readobj",&["--macho-dysymtab","--macho-indirect-symbols",&format!("{tag}.o")],&format!("{tag}-indirect.log"));
            bytes
        }).collect();
        let target = TargetConfig::from_object(&inputs[0]).unwrap();
        for reversed in [false, true] {
            let pair = if reversed {
                [&inputs[1], &inputs[0]]
            } else {
                [&inputs[0], &inputs[1]]
            };
            let expected = [directory(pair[0]), directory(pair[1])].concat();
            let mut bytes = compose_objects(&target, &[pair[0], pair[1]]).unwrap();
            for generation in 0..2 {
                assert_eq!(directory(&bytes), expected);
                let file = object::File::parse(bytes.as_slice()).unwrap();
                for tag in ["a", "b"] {
                    let pointer = tools::address(&file, &format!("_ptrs_{tag}"));
                    let value = |start| pointer_value(&file, start, width);
                    assert_eq!(
                        value(pointer + width),
                        tools::address(&file, &format!("local_{tag}"))
                    );
                    assert_eq!(value(pointer + 2 * width), 17);
                }
                let name = format!("composed-{reversed}-{generation}.o");
                std::fs::write(root.join(&name), &bytes).unwrap();
                tools::run(
                    &root,
                    "llvm-readobj",
                    &["--macho-dysymtab", "--macho-indirect-symbols", &name],
                    &format!("{name}-directory.log"),
                );
                bytes = compose_objects(&target, &[&bytes]).unwrap();
            }
        }
    }
}

#[test]
fn upstream_llvm_indirect_symbol_fixture_keeps_exact_names_and_sentinels() {
    let root = tools::directory("indirect-upstream");
    let source = "_b:\n_c=0\n_e:\n_f=0\n.section __IMPORT,__jump_table,symbol_stubs,pure_instructions+self_modifying_code,5\n.indirect_symbol _a\n.space 5,0xf4\n.indirect_symbol _b\n.space 5,0xf4\n.indirect_symbol _c\n.space 5,0xf4\n.section __IMPORT,__pointers,non_lazy_symbol_pointers\n.indirect_symbol _d\n.long 0\n.indirect_symbol _e\n.long 0\n.indirect_symbol _f\n.long 0\n";
    // 原始MC样本的指令、名字和哨兵不变；声明现代平台以免Clang注入旧版本命令。
    let source = format!(".build_version macos,11,0\n{source}");
    let bytes = tools::assemble(&root, "i386-apple-macos11", "llvm", &source);
    let target = TargetConfig::from_object(&bytes).unwrap();
    let expected = directory(&bytes);
    assert_eq!(
        expected[0].2,
        vec![
            Referent::Name("_a".into()),
            Referent::Name("_b".into()),
            Referent::Name("_c".into())
        ]
    );
    assert_eq!(
        expected[1].2,
        vec![
            Referent::Name("_d".into()),
            Referent::Sentinel(0x8000_0000),
            Referent::Sentinel(0xc000_0000)
        ]
    );
    let output = compose_objects(&target, &[&bytes, &bytes]).unwrap();
    assert_eq!(directory(&output), [expected.clone(), expected].concat());
}

#[test]
fn indirect_local_references_preserve_exception_tables_of_replaced_functions() {
    for (arch, leaf) in [("x86_64", "retq"), ("arm64", "ret")] {
        let root = tools::directory(&format!("indirect-lsda-{arch}"));
        let inputs: Vec<_> = ["a", "b"].into_iter().map(|tag| {
            tools::assemble(&root, &format!("{arch}-apple-macos11"), tag, &format!(
                ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _weak\n.weak_definition _weak\n_weak:\n.cfi_startproc\n.cfi_personality 155,_personality\n.cfi_lsda 16,exception_{tag}\nnop\n{leaf}\n.cfi_endproc\n.section __TEXT,__gcc_except_tab\nexception_{tag}:\n.byte 255,255,1,0\n.section __TEXT,__stubs,symbol_stubs,pure_instructions,4\n.indirect_symbol exception_{tag}\n.space 4,0x90\n"
            ))
        }).collect();
        let target = TargetConfig::from_object(&inputs[0]).unwrap();
        for reversed in [false, true] {
            let pair = if reversed {
                [&inputs[1], &inputs[0]]
            } else {
                [&inputs[0], &inputs[1]]
            };
            let mut output = compose_objects(&target, &[pair[0], pair[1]]).unwrap();
            for _ in 0..2 {
                let file = object::File::parse(output.as_slice()).unwrap();
                // 输家函数的LSDA使用者已经消失，独立间接引用仍必须保留该私有表。
                for tag in ["a", "b"] {
                    let address = tools::address(&file, &format!("exception_{tag}"));
                    assert_eq!(tools::bytes_at(&file, address, 4), &[255, 255, 1, 0]);
                }
                let entries: Vec<_> = directory(&output)
                    .into_iter()
                    .flat_map(|(_, _, entries)| entries)
                    .collect();
                assert_eq!(entries.len(), 2);
                assert!(entries.contains(&Referent::Name("exception_a".into())));
                assert!(entries.contains(&Referent::Name("exception_b".into())));
                output = compose_objects(&target, &[&output]).unwrap();
            }
        }
    }
}

#[test]
fn weak_fixed_slots_compact_with_their_directory_without_subsection_flags() {
    for (triple, width, directive, platform) in [
        ("i386-apple-macos11", 4, ".long", "macos,11,0"),
        ("x86_64-apple-macos11", 8, ".quad", "macos,11,0"),
        ("arm64-apple-macos11", 8, ".quad", "macos,11,0"),
        ("arm64_32-apple-watchos7", 4, ".long", "watchos,7,0"),
    ] {
        let root = tools::directory(&format!("indirect-weak-{triple}"));
        let inputs: Vec<_> = ["a", "b"].into_iter().map(|tag| tools::assemble(
            &root, triple, tag, &format!(
                ".build_version {platform}\n.section __DATA,__la_ptrs,lazy_symbol_pointers\n.globl _weak_slot\n.weak_definition _weak_slot\n_weak_slot:\n.indirect_symbol _shared\n{directive} 0\n.globl _slot_{tag}\n_slot_{tag}:\n.indirect_symbol _import_{tag}\n{directive} 0\n"
            )
        )).collect();
        let target = TargetConfig::from_object(&inputs[0]).unwrap();
        for reversed in [false, true] {
            let pair = if reversed {
                [&inputs[1], &inputs[0]]
            } else {
                [&inputs[0], &inputs[1]]
            };
            let mut output = compose_objects(&target, &[pair[0], pair[1]]).unwrap();
            for _ in 0..2 {
                let sections = directory(&output);
                let entries: Vec<_> = sections
                    .iter()
                    .flat_map(|(_, _, entries)| entries.clone())
                    .collect();
                assert_eq!(entries.len(), 3);
                assert_eq!(
                    entries
                        .iter()
                        .filter(|e| **e == Referent::Name("_shared".into()))
                        .count(),
                    1
                );
                for tag in ["a", "b"] {
                    assert!(entries.contains(&Referent::Name(format!("_import_{tag}"))));
                }
                assert!(
                    sections
                        .iter()
                        .all(|(_, slot_width, _)| *slot_width == width)
                );
                let file = object::File::parse(output.as_slice()).unwrap();
                assert_eq!(
                    file.sections()
                        .filter(|s| s.name().unwrap() == "__la_ptrs")
                        .map(|s| s.size())
                        .sum::<u64>(),
                    3 * width
                );
                output = compose_objects(&target, &[&output]).unwrap();
            }
        }
    }
}

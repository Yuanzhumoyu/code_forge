//! LLVM 汇编、链接和展开解码共同验证异常表归属；局部表名不冒充导出根。
use forge_object::{TargetConfig, compose_objects};
use object::{Object, ObjectSection, ObjectSymbol};
#[path = "macho_composition/tools.rs"]
mod tools;
use tools::{address, assemble, bytes_at, directory, linked, run};
mod macho_lsda {
    pub mod raw;
}
#[path = "macho_unwind_validation/pointers.rs"]
mod unwind_raw;

fn source(arch: &str, tag: &str, compact: bool, shared: bool) -> String {
    let mut source = ".build_version macos,11,0\n.subsections_via_symbols\n.text\n".to_string();
    for function in [
        format!("_head_{tag}"),
        "_weak".into(),
        format!("_tail_{tag}"),
    ] {
        let table = if shared || function == "_weak" {
            format!("exception_weak_{tag}")
        } else {
            format!("exception_{}", &function[1..])
        };
        source.push_str(&format!(".globl {function}\n"));
        if function == "_weak" {
            source.push_str(".weak_definition _weak\n");
        }
        source.push_str(&format!(
            "{function}:\n.cfi_startproc\n.cfi_personality 155,_personality\n.cfi_lsda 16,{table}\n"
        ));
        source.push_str(if arch == "x86_64" {
            "nop\nretq\n"
        } else {
            "nop\nret\n"
        });
        source.push_str(".cfi_escape 0x16,0x06,0x01,0x30\n.cfi_endproc\n");
        source.push_str(&format!("{function}_end:\n"));
        if compact {
            source.push_str(&format!(
                ".section __LD,__compact_unwind,regular,debug\n.p2align 3\n.quad {function}\n.long {function}_end-{function}\n.long 0x41000000\n.quad _personality\n.quad {table}\n.text\n"
            ));
        }
    }
    source.push_str(".section __TEXT,__gcc_except_tab\n");
    for name in ["head", "weak", "tail"] {
        if shared && name != "weak" {
            continue;
        }
        source.push_str(&format!("exception_{name}_{tag}:\n.byte 255,255,1,0\n"));
    }
    source
}

fn caller(arch: &str) -> &'static str {
    if arch == "x86_64" {
        ".build_version macos,11,0\n.text\n.globl _caller\n_caller:\ncallq _weak\nretq\n.globl _personality\n_personality:\nretq\n"
    } else {
        ".build_version macos,11,0\n.text\n.globl _caller\n_caller:\nbl _weak\nret\n.globl _personality\n_personality:\nret\n"
    }
}

fn table_names(bytes: &[u8]) -> Vec<String> {
    object::File::parse(bytes)
        .unwrap()
        .symbols()
        .filter_map(|symbol| {
            symbol
                .name()
                .ok()
                .filter(|name| name.starts_with("exception_"))
                .map(str::to_string)
        })
        .collect()
}

#[test]
fn losing_private_lsda_is_removed_and_surviving_unwind_still_links() {
    for arch in ["x86_64", "arm64"] {
        for compact in [false, true] {
            let root = directory(&format!("lsda-{arch}-{compact}"));
            let triple = format!("{arch}-apple-macos11");
            let first = assemble(&root, &triple, "a", &source(arch, "a", compact, false));
            let second = assemble(&root, &triple, "b", &source(arch, "b", compact, false));
            assemble(&root, &triple, "caller", caller(arch));
            let target = TargetConfig::from_object(&first).unwrap();
            for order in [false, true] {
                let (inputs, loser) = if order {
                    ([second.as_slice(), first.as_slice()], "a")
                } else {
                    ([first.as_slice(), second.as_slice()], "b")
                };
                let mut output = compose_objects(&target, &inputs).unwrap();
                for generation in 0..2 {
                    let names = table_names(&output);
                    assert_eq!(names.len(), 5, "独占输家异常表必须随函数删除：{names:?}");
                    assert!(!names.contains(&format!("exception_weak_{loser}")));
                    let file = object::File::parse(output.as_slice()).unwrap();
                    assert_eq!(
                        file.sections()
                            .filter(|s| s.name().unwrap() == "__gcc_except_tab")
                            .map(|s| s.size())
                            .sum::<u64>(),
                        20
                    );
                    let name = format!("composed-{order}-{generation}.o");
                    std::fs::write(root.join(&name), &output).unwrap();
                    let image_name = format!("image-{order}-{generation}");
                    let image = linked(&root, arch, &image_name, &[&name, "caller.o"]);
                    run(
                        &root,
                        "llvm-objdump",
                        &["--dwarf=frames", &image_name],
                        &format!("{image_name}-frames.log"),
                    );
                    let file = object::File::parse(image.as_slice()).unwrap();
                    for name in names {
                        assert_eq!(bytes_at(&file, address(&file, &name), 4), &[255, 255, 1, 0]);
                    }
                    output = compose_objects(&target, &[&output]).unwrap();
                }
            }
        }
    }
}

#[test]
fn shared_and_directly_referenced_lsda_remain_live() {
    for arch in ["x86_64", "arm64"] {
        for shared in [false, true] {
            let root = directory(&format!("lsda-live-{arch}-{shared}"));
            let triple = format!("{arch}-apple-macos11");
            let first = assemble(&root, &triple, "a", &source(arch, "a", false, shared));
            let mut second_source = source(arch, "b", false, shared);
            if !shared {
                // 这是普通存活数据的直接引用，不能把它误当成输家函数的私有附属物。
                second_source.push_str(".data\n.globl _pin\n_pin:\n.quad exception_weak_b\n");
            }
            let second = assemble(&root, &triple, "b", &second_source);
            let target = TargetConfig::from_object(&first).unwrap();
            let mut output = compose_objects(&target, &[&first, &second]).unwrap();
            for _ in 0..2 {
                let names = table_names(&output);
                assert_eq!(names.len(), if shared { 2 } else { 6 });
                assert!(names.contains(&"exception_weak_b".to_string()));
                output = compose_objects(&target, &[&output]).unwrap();
            }
        }
    }
}

#[test]
fn implicit_lpstart_and_reverse_type_table_follow_target_width_and_endianness() {
    for endian in [object::Endianness::Little, object::Endianness::Big] {
        for is_64 in [false, true] {
            let first = macho_lsda::raw::fixture(endian, is_64, "a");
            let second = macho_lsda::raw::fixture(endian, is_64, "b");
            let target = TargetConfig::from_object(&first.bytes).unwrap();
            let mut output = compose_objects(&target, &[&first.bytes, &second.bytes]).unwrap();
            for _ in 0..2 {
                let file = object::File::parse(output.as_slice()).unwrap();
                let texts: Vec<_> = file
                    .sections()
                    .filter(|s| s.name().unwrap() == "__text")
                    .collect();
                let tables: Vec<_> = file
                    .sections()
                    .filter(|s| s.name().unwrap() == "__gcc_except_tab")
                    .collect();
                assert_eq!(texts.iter().map(|s| s.size()).collect::<Vec<_>>(), [48, 32]);
                assert_eq!(
                    tables.iter().map(|s| s.size()).collect::<Vec<_>>(),
                    [(3 * first.table_size) as u64, (2 * first.table_size) as u64]
                );
                for (index, owners) in [vec![0, 16, 32], vec![0, 16]].into_iter().enumerate() {
                    let fields: Vec<_> = (0..owners.len())
                        .flat_map(|i| {
                            [
                                (i * first.table_size + 1, first.width, false),
                                (i * first.table_size + first.type_field, first.width, false),
                            ]
                        })
                        .collect();
                    let observed = unwind_raw::pointer_values(&output, "__gcc_except_tab", &fields);
                    let expected: Vec<_> = owners
                        .into_iter()
                        .flat_map(|offset| {
                            [
                                texts[index].address() + offset,
                                texts[index].address() + offset + 3,
                            ]
                        })
                        .collect();
                    assert_eq!(observed[index], expected);
                    for i in 0..if index == 0 { 3 } else { 2 } {
                        assert_eq!(
                            &tables[index].data().unwrap()[i * first.table_size + first.width + 3
                                ..i * first.table_size + first.type_field],
                            &[1, 4, 0, 16, 4, 1, 1, 0]
                        );
                    }
                }
                output = compose_objects(&target, &[&output]).unwrap();
            }
        }
    }
}

#[test]
fn malformed_losing_lsda_action_and_type_directories_are_transactional_errors() {
    for endian in [object::Endianness::Little, object::Endianness::Big] {
        for is_64 in [false, true] {
            let first = macho_lsda::raw::fixture(endian, is_64, "a");
            let second = macho_lsda::raw::fixture(endian, is_64, "b");
            let target = TargetConfig::from_object(&first.bytes).unwrap();
            let start = second.table + second.table_size;
            for (offset, value) in [
                (start + second.width + 3, 255),
                (start + second.width + 4, 0x71),
                (start + second.type_field - 1, 0x7f),
                (start + second.type_field - 2, 127),
            ] {
                let mut bad = second.bytes.clone();
                bad[offset] = value;
                let before = bad.clone();
                assert!(
                    compose_objects(&target, &[&first.bytes, &bad]).is_err(),
                    "非法输家异常表不得跳过：{offset}"
                );
                assert_eq!(bad, before);
            }
        }
    }
}

#[test]
fn public_cross_input_and_no_dead_strip_roots_keep_private_dependencies() {
    let arch = "x86_64";
    let triple = "x86_64-apple-macos11";
    for mode in ["export", "symbol", "section", "cross", "unresolved"] {
        let root = directory(&format!("lsda-root-{mode}"));
        let first = assemble(&root, triple, "a", &source(arch, "a", false, false));
        let mut second = source(arch, "b", false, false);
        match mode {
            "export" => second.push_str(".globl exception_weak_b\n"),
            "symbol" => second.push_str(".no_dead_strip exception_weak_b\n"),
            "section" => {
                second = second.replace(
                    ".section __TEXT,__gcc_except_tab",
                    ".section __TEXT,__private_lsda,regular,no_dead_strip",
                )
            }
            "cross" => {
                second.push_str(".globl exception_weak_b\n.private_extern exception_weak_b\n")
            }
            "unresolved" => {
                second = second.replace(
                    ".cfi_lsda 16,exception_tail_b",
                    ".cfi_lsda 0,_outside_table",
                )
            }
            _ => unreachable!(),
        }
        let second = assemble(&root, triple, "b", &second);
        let target = TargetConfig::from_object(&first).unwrap();
        let outside = assemble(
            &root,
            triple,
            "outside",
            ".build_version macos,11,0\n.subsections_via_symbols\n.data\n.globl _reference\n_reference:\n.quad exception_weak_b\n",
        );
        let inputs = if mode == "cross" {
            vec![first.as_slice(), outside.as_slice(), second.as_slice()]
        } else {
            vec![first.as_slice(), second.as_slice()]
        };
        let mut output = compose_objects(&target, &inputs).unwrap();
        for _ in 0..2 {
            let names = table_names(&output);
            assert_eq!(
                names.len(),
                if mode == "unresolved" { 5 } else { 6 },
                "{mode}/{names:?}"
            );
            let file = object::File::parse(output.as_slice()).unwrap();
            if mode == "unresolved" {
                assert!(
                    file.symbols()
                        .any(|s| s.name().unwrap() == "_outside_table" && s.is_undefined())
                );
            }
            output = compose_objects(&target, &[&output]).unwrap();
        }
    }
}

#[test]
fn exception_table_cycles_need_a_live_root_and_live_support_is_a_reverse_edge() {
    for live in [false, true] {
        for support in [false, true] {
            let root = directory(&format!("lsda-cycle-{live}-{support}"));
            let triple = "x86_64-apple-macos11";
            let first_source = source("x86_64", "a", false, false)
                .replace("_tail_a", "_weak2")
                .replace("exception_weak2", "exception_tail_a")
                .replace(".globl _weak2", ".globl _weak2\n.weak_definition _weak2");
            let first = assemble(&root, triple, "a", &first_source);
            let mut second = source("x86_64", "b", false, false)
                .replace("_tail_b", "_weak2")
                .replace("exception_weak2", "exception_tail_b")
                .replace(".globl _weak2", ".globl _weak2\n.weak_definition _weak2");
            for (table, target) in [
                ("exception_weak_b", "exception_tail_b"),
                (
                    "exception_tail_b",
                    if support {
                        "exception_head_b"
                    } else {
                        "exception_weak_b"
                    },
                ),
            ] {
                // catch类型地址只是合法地址载体；测试不执行此人造personality。
                second = second.replace(
                    &format!("{table}:\n.byte 255,255,1,0"),
                    &format!("{table}:\n.byte 255,0,16,1,4,0,1,1,1,1,0\n.quad {target}"),
                );
            }
            // LLVM 的 .cfi_lsda 会重建默认异常段属性；自定义段验证属性契约而非名字特判。
            if support {
                second = second.replace(
                    ".section __TEXT,__gcc_except_tab",
                    ".section __TEXT,__private_lsda,regular,live_support",
                );
            }
            if live {
                second.push_str(".data\n.globl _root\n_root:\n.quad exception_weak_b\n");
            }
            let second = assemble(&root, triple, "b", &second);
            let target = TargetConfig::from_object(&first).unwrap();
            let mut output = compose_objects(&target, &[&first, &second]).unwrap();
            for _ in 0..2 {
                let names = table_names(&output);
                assert_eq!(
                    names.len(),
                    if live || support { 6 } else { 4 },
                    "{live}/{support}/{names:?}"
                );
                output = compose_objects(&target, &[&output]).unwrap();
            }
        }
    }
}

#[test]
fn clang_cpp_catches_and_exception_specs_preserve_real_lsda_records() {
    for arch in ["x86_64", "arm64"] {
        let root = directory(&format!("lsda-cpp-{arch}"));
        let triple = format!("{arch}-apple-macos11");
        let mut inputs = Vec::new();
        for tag in ["a", "b"] {
            // 不依赖SDK头文件；类型表、action链和personality完全由Clang C++前端生成。
            let source = format!(
                "extern void outside(); __attribute__((noinline)) inline int shared() {{ try {{ outside(); return 0; }} catch (int&) {{ return 1; }} catch (double&) {{ return 2; }} catch (...) {{ return 3; }} }} inline __attribute__((noinline)) int specification() throw(int, double) {{ outside(); return 4; }} extern \"C\" int use_{tag}() {{ return shared() + specification(); }}"
            );
            let name = format!("{tag}.cpp");
            std::fs::write(root.join(&name), source).unwrap();
            run(
                &root,
                "clang",
                &[
                    "-target",
                    &triple,
                    "-std=c++14",
                    "-O1",
                    "-fexceptions",
                    "-fcxx-exceptions",
                    "-c",
                    &name,
                    "-o",
                    &format!("{tag}.o"),
                ],
                &format!("{tag}-cpp.log"),
            );
            run(
                &root,
                "llvm-readobj",
                &[
                    "--sections",
                    "--symbols",
                    "--relocations",
                    &format!("{tag}.o"),
                ],
                &format!("{tag}-cpp-object.log"),
            );
            inputs.push(std::fs::read(root.join(format!("{tag}.o"))).unwrap());
        }
        let target = TargetConfig::from_object(&inputs[0]).unwrap();
        let original_size = object::File::parse(inputs[0].as_slice())
            .unwrap()
            .sections()
            .find(|s| s.name().unwrap() == "__gcc_except_tab")
            .unwrap()
            .size();
        assert!(original_size > 4);
        let mut output = compose_objects(&target, &[&inputs[0], &inputs[1]]).unwrap();
        for generation in 0..2 {
            let file = object::File::parse(output.as_slice()).unwrap();
            assert_eq!(
                file.sections()
                    .filter(|s| s.name().unwrap() == "__gcc_except_tab")
                    .map(|s| s.size())
                    .sum::<u64>(),
                original_size,
                "重复弱函数只保留自己的真实异常表"
            );
            assert!(file.symbols().any(|s| s.name().unwrap() == "__Z6sharedv"));
            assert!(file.symbols().any(|s| s.name().unwrap() == "_use_a"));
            assert!(file.symbols().any(|s| s.name().unwrap() == "_use_b"));
            let name = format!("composed-{generation}.o");
            std::fs::write(root.join(&name), &output).unwrap();
            run(
                &root,
                "llvm-objdump",
                &["--dwarf=frames", &name],
                &format!("{generation}-cpp-frames.log"),
            );
            output = compose_objects(&target, &[&output]).unwrap();
        }
    }
}

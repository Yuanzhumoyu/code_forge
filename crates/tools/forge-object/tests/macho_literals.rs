//! 独立LLVM验证literal记录身份与指针字节；符号边界不能代替字符串／定长记录边界。
use forge_object::{TargetConfig, compose_objects};
use object::{Object, ObjectSection};
#[path = "macho_composition/tools.rs"]
mod tools;
use tools::{address, assemble, bytes_at, directory, linked};
#[path = "macho_literals/formats.rs"]
mod formats;
#[path = "macho_literals/section_references.rs"]
mod section_references;

fn cstrings(tag: &str, high_alignment: bool) -> String {
    let align = if high_alignment { 4 } else { 0 };
    // 三份 foo 使 bar 位于原始 +12；去重后位于 +4，确实改变段内引用的跨记录偏移。
    format!(
        ".build_version macos,11,0\n.subsections_via_symbols\n.cstring\n.p2align {align}\n.globl _foo_{tag}\nL_.foo_{tag}:\n_foo_{tag}:\n.asciz \"foo\"\nlocal_foo_{tag}:\n.asciz \"foo\"\n.asciz \"foo\"\n_bar_{tag}:\n.ascii \"bar\"\n_baz_{tag}:\n.asciz \"baz\"\n_zero_{tag}:\n.asciz \"\"\n.section __DATA,__ptrs,literal_pointers\n.globl _ptrs_{tag}\n_ptrs_{tag}:\n.quad _foo_{tag}\n.quad local_foo_{tag}+1\n.quad _bar_{tag}\n.quad _baz_{tag}\n.quad _zero_{tag}\n.quad L_.foo_{tag}+12\n.quad _foo_{tag}+12\n"
    )
}

fn value(file: &object::File<'_>, pointer: u64) -> u64 {
    u64::from_le_bytes(bytes_at(file, pointer, 8).try_into().unwrap())
}

fn check_strings(bytes: &[u8]) {
    let image = object::File::parse(bytes).unwrap();
    for tag in ["a", "b"] {
        let ptrs = address(&image, &format!("_ptrs_{tag}"));
        let expected = [
            b"foo\0".as_slice(),
            b"oo\0",
            b"barbaz\0",
            b"baz\0",
            b"\0",
            b"barbaz\0",
        ];
        for (index, expected) in expected.into_iter().enumerate() {
            let target = value(&image, ptrs + (index * 8) as u64);
            assert_eq!(
                bytes_at(&image, target, expected.len()),
                expected,
                "{tag}/{index}"
            );
        }
        // 外部引用保持最终 S + A；即使结果越过记录，也不能改成段内引用。
        assert_eq!(
            value(&image, ptrs + 48),
            address(&image, &format!("_foo_{tag}")) + 12
        );
    }
}

#[test]
fn strings_deduplicate_bytes_and_keep_interior_and_cross_record_references() {
    for arch in ["x86_64", "arm64"] {
        let root = directory(&format!("literal-strings-{arch}"));
        let triple = format!("{arch}-apple-macos11");
        let mut first = assemble(&root, &triple, "a", &cstrings("a", false));
        let mut second = assemble(&root, &triple, "b", &cstrings("b", true));
        for (tag, bytes) in [("a", &mut first), ("b", &mut second)] {
            section_references::convert(bytes, &[format!("L_.foo_{tag}")]);
            std::fs::write(root.join(format!("{tag}.o")), bytes).unwrap();
        }
        let caller = if arch == "x86_64" { "retq" } else { "ret" };
        assemble(
            &root,
            &triple,
            "caller",
            &format!(".build_version macos,11,0\n.text\n.globl _caller\n_caller:\n{caller}\n"),
        );
        let target = TargetConfig::from_object(&first).unwrap();
        for order in [false, true] {
            let inputs = if order {
                [second.as_slice(), first.as_slice()]
            } else {
                [first.as_slice(), second.as_slice()]
            };
            let original = if order {
                ["b.o", "a.o", "caller.o"]
            } else {
                ["a.o", "b.o", "caller.o"]
            };
            // 独立链接未经 Forge 的输入，用相同字节断言验证参照本身。
            check_strings(&linked(
                &root,
                arch,
                &format!("original-{order}"),
                &original,
            ));
            let mut output = compose_objects(&target, &inputs).unwrap();
            for generation in 0..2 {
                let file = object::File::parse(output.as_slice()).unwrap();
                assert_eq!(
                    address(&file, "_foo_a"),
                    address(&file, "_foo_b"),
                    "同内容的literal必须共享地址"
                );
                assert_eq!(address(&file, "_foo_a") % 16, 0, "跨输入去重不能降低对齐");
                assert_eq!(address(&file, "_bar_a"), address(&file, "_bar_b"));
                assert_eq!(address(&file, "_baz_a"), address(&file, "_bar_a") + 3);
                let name = format!("composed-{order}-{generation}.o");
                std::fs::write(root.join(&name), &output).unwrap();
                let image_name = format!("image-{order}-{generation}");
                let image = linked(&root, arch, &image_name, &[&name, "caller.o"]);
                check_strings(&image);
                output = compose_objects(&target, &[&output]).unwrap();
            }
        }
    }
}

#[test]
fn fixed_literals_use_bits_and_record_width_instead_of_host_numeric_values() {
    for arch in ["x86_64", "arm64"] {
        let root = directory(&format!("literal-bits-{arch}"));
        let triple = format!("{arch}-apple-macos11");
        let mut inputs = Vec::new();
        for tag in ["a", "b"] {
            let mut source = ".build_version macos,11,0\n.subsections_via_symbols\n".to_string();
            for (width, typ) in [
                (4u64, "4byte_literals"),
                (8, "8byte_literals"),
                (16, "16byte_literals"),
            ] {
                source.push_str(&format!(".section __TEXT,__lit{width},{typ}\n.p2align {}\n.globl _bits{width}_{tag}\nL_.bits{width}_{tag}:\n_bits{width}_{tag}:\n",width.trailing_zeros()));
                source.push_str(&format!(
                    ".byte {}\n.byte {}\n",
                    vec!["128"; width as usize].join(","),
                    vec!["128"; width as usize].join(",")
                ));
                source.push_str(&format!(
                    "local{width}_{tag}:\n.byte {}\n",
                    vec!["0"; width as usize].join(",")
                ));
                source.push_str(&format!(".data\n.globl _ref{width}_{tag}\n_ref{width}_{tag}:\n.quad _bits{width}_{tag}+{}\n.quad L_.bits{width}_{tag}+{}\n.quad _bits{width}_{tag}+{}\n",width-1,2*width,2*width));
            }
            let mut bytes = assemble(&root, &triple, tag, &source);
            section_references::convert(
                &mut bytes,
                &[
                    format!("L_.bits4_{tag}"),
                    format!("L_.bits8_{tag}"),
                    format!("L_.bits16_{tag}"),
                ],
            );
            std::fs::write(root.join(format!("{tag}.o")), &bytes).unwrap();
            inputs.push(bytes);
        }
        let target = TargetConfig::from_object(&inputs[0]).unwrap();
        let caller = if arch == "x86_64" { "retq" } else { "ret" };
        assemble(
            &root,
            &triple,
            "caller",
            &format!(".build_version macos,11,0\n.text\n.globl _caller\n_caller:\n{caller}\n"),
        );
        let check = |bytes: &[u8]| {
            let image = object::File::parse(bytes).unwrap();
            for tag in ["a", "b"] {
                for width in [4, 8, 16] {
                    let reference = address(&image, &format!("_ref{width}_{tag}"));
                    assert_eq!(bytes_at(&image, value(&image, reference), 1), &[128]);
                    assert_eq!(
                        bytes_at(&image, value(&image, reference + 8), width),
                        vec![0; width]
                    );
                    assert_eq!(
                        value(&image, reference + 16),
                        address(&image, &format!("_bits{width}_{tag}")) + 2 * width as u64
                    );
                }
            }
        };
        check(&linked(
            &root,
            arch,
            "original",
            &["a.o", "b.o", "caller.o"],
        ));
        let mut output = compose_objects(&target, &[&inputs[0], &inputs[1]]).unwrap();
        for generation in 0..2 {
            let file = object::File::parse(output.as_slice()).unwrap();
            for width in [4, 8, 16] {
                assert_eq!(
                    address(&file, &format!("_bits{width}_a")),
                    address(&file, &format!("_bits{width}_b"))
                );
                assert_eq!(
                    file.sections()
                        .filter(|s| s.name().unwrap() == format!("__lit{width}"))
                        .map(|s| s.size())
                        .sum::<u64>(),
                    2 * width,
                    "三个同宽记录必须去重为两个"
                );
            }
            let name = format!("composed-{generation}.o");
            std::fs::write(root.join(&name), &output).unwrap();
            check(&linked(
                &root,
                arch,
                &format!("image-{generation}"),
                &[&name, "caller.o"],
            ));
            output = compose_objects(&target, &[&output]).unwrap();
        }
    }
}

#[test]
fn weak_literal_names_select_a_definition_without_discarding_local_contents() {
    for arch in ["x86_64", "arm64"] {
        for (strong_a, strong_b) in [(false, false), (true, false), (false, true)] {
            let root = directory(&format!("literal-weak-{arch}-{strong_a}-{strong_b}"));
            let triple = format!("{arch}-apple-macos11");
            let mut inputs = Vec::new();
            for (tag, strong, contents) in [("a", strong_a, "aaa"), ("b", strong_b, "bbb")] {
                let binding = if strong {
                    ""
                } else {
                    ".weak_definition _weak\n"
                };
                // 名字选择与 literal 内容选择不同；局部别名必须继续指向自身位模式。
                let source = format!(
                    ".build_version macos,11,0\n.cstring\n.globl _weak\n{binding}_weak:\nalias_{tag}:\n.asciz \"{contents}\"\n.data\n.globl _ptrs_{tag}\n_ptrs_{tag}:\n.quad _weak\n.quad alias_{tag}\n"
                );
                inputs.push(assemble(&root, &triple, tag, &source));
            }
            let leaf = if arch == "x86_64" { "retq" } else { "ret" };
            assemble(
                &root,
                &triple,
                "caller",
                &format!(".build_version macos,11,0\n.text\n.globl _caller\n_caller:\n{leaf}\n"),
            );
            let target = TargetConfig::from_object(&inputs[0]).unwrap();
            for reversed in [false, true] {
                let source_order = if reversed {
                    ["b.o", "a.o", "caller.o"]
                } else {
                    ["a.o", "b.o", "caller.o"]
                };
                let expected = if strong_a || (!strong_b && !reversed) {
                    b"aaa\0"
                } else {
                    b"bbb\0"
                };
                let check = |bytes: &[u8]| {
                    let file = object::File::parse(bytes).unwrap();
                    let weak = address(&file, "_weak");
                    assert_eq!(bytes_at(&file, weak, 4), expected);
                    for (tag, contents) in [("a", b"aaa\0"), ("b", b"bbb\0")] {
                        let reference = address(&file, &format!("_ptrs_{tag}"));
                        assert_eq!(value(&file, reference), weak);
                        assert_eq!(bytes_at(&file, value(&file, reference + 8), 4), contents);
                    }
                };
                check(&linked(
                    &root,
                    arch,
                    &format!("original-{reversed}"),
                    &source_order,
                ));
                let selected = if reversed {
                    [&inputs[1], &inputs[0]]
                } else {
                    [&inputs[0], &inputs[1]]
                };
                let mut output = compose_objects(&target, &[selected[0], selected[1]]).unwrap();
                for generation in 0..2 {
                    let name = format!("composed-{reversed}-{generation}.o");
                    std::fs::write(root.join(&name), &output).unwrap();
                    check(&linked(
                        &root,
                        arch,
                        &format!("image-{reversed}-{generation}"),
                        &[&name, "caller.o"],
                    ));
                    output = compose_objects(&target, &[&output]).unwrap();
                }
            }
        }
    }
}

//! 独立 LLVM 自动链接与数据范围对照；格式夹具另验证容器宽度、端序和失败事务。
use forge_object::{TargetConfig, compose_objects};
use object::Object;

#[path = "macho_metadata/raw.rs"]
mod raw;
#[path = "macho_composition/tools.rs"]
mod tools;

use tools::{address, assemble, bytes_at, directory, linked};

fn signatures(bytes: &[u8]) -> Vec<(u16, u16, Vec<u8>)> {
    let file = object::File::parse(bytes).unwrap();
    let mut ranges: Vec<_> = raw::ranges(bytes)
        .into_iter()
        .map(|(start, length, kind)| {
            let data = if file.kind() == object::ObjectKind::Relocatable {
                bytes_at(&file, u64::from(start), usize::from(length)).to_vec()
            } else {
                // 最终映像的 offset 才从 Mach header 起算，不能当作虚拟地址查段。
                bytes[start as usize..start as usize + usize::from(length)].to_vec()
            };
            (kind, length, data)
        })
        .collect();
    ranges.sort();
    ranges
}

fn source(tag: &str, aarch64: bool, strong: bool) -> String {
    let leaf = if aarch64 { "ret" } else { "retq" };
    let binding = if strong {
        ""
    } else {
        ".weak_definition _weak\n"
    };
    let marker = if tag == "first" {
        0x1122_3344
    } else {
        0x5566_7788
    };
    format!(
        ".build_version macos,11,0\n.subsections_via_symbols\n.linker_option \"-l{tag}\"\n.text\n.globl _keep_{tag}\n_keep_{tag}:\n{leaf}\n.data_region\n.long {marker}\n.end_data_region\n.p2align 4\n.globl _weak\n{binding}_weak:\n{leaf}\n.data_region jt32\n.long {marker}\n.end_data_region\n.p2align 4\n.globl _after_{tag}\n_after_{tag}:\n{leaf}\n.data_region jt8\n.byte 23, 29\n.end_data_region\n"
    )
}

#[test]
fn clang_options_load_real_archives_and_data_ranges_follow_native_atom_selection() {
    for (arch, triple, aarch64) in [
        ("x86_64", "x86_64-apple-macosx11.0.0", false),
        ("arm64", "arm64-apple-macosx11.0.0", true),
    ] {
        let root = directory(&format!("metadata-{arch}"));
        let leaf = if aarch64 { "ret" } else { "retq" };
        for tag in ["first", "second"] {
            assemble(
                &root,
                triple,
                &format!("provider-{tag}"),
                &format!(
                    ".build_version macos,11,0\n.text\n.globl _provided_{tag}\n_provided_{tag}:\n{leaf}\n"
                ),
            );
            tools::run(
                &root,
                "llvm-ar",
                &["rcs", &format!("lib{tag}.a"), &format!("provider-{tag}.o")],
                &format!("archive-{tag}.log"),
            );
        }
        let calls = if aarch64 {
            "bl _provided_first\nbl _provided_second\nret"
        } else {
            "callq _provided_first\ncallq _provided_second\nretq"
        };
        let caller = assemble(
            &root,
            triple,
            "caller",
            &format!(
                ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _caller\n_caller:\n{calls}\n"
            ),
        );
        for strong in [false, true] {
            let first = assemble(&root, triple, "first", &source("first", aarch64, strong));
            let second = assemble(&root, triple, "second", &source("second", aarch64, false));
            let target = TargetConfig::from_object(&first).unwrap();
            for reverse in [false, true] {
                let (inputs, names) = if reverse {
                    ([&second, &first], ["second.o", "first.o"])
                } else {
                    ([&first, &second], ["first.o", "second.o"])
                };
                let stem = format!("{strong}-{reverse}");
                let native = linked(
                    &root,
                    arch,
                    &format!("native-{stem}"),
                    &["-L.", names[0], names[1], "caller.o"],
                );
                let expected = signatures(&native);
                assert_eq!(expected.len(), 5, "只淘汰一份弱函数的数据范围");
                // 两个 archive 没有出现在链接命令中，只能由输入对象的链接选项加载。
                let native_file = object::File::parse(native.as_slice()).unwrap();
                for tag in ["first", "second"] {
                    assert_ne!(address(&native_file, &format!("_provided_{tag}")), 0);
                }
                let mut output =
                    compose_objects(&target, &[inputs[0], inputs[1], &caller]).unwrap();
                for generation in 0..2 {
                    assert_eq!(
                        raw::options(&output),
                        raw::options(inputs[0])
                            .into_iter()
                            .chain(raw::options(inputs[1]))
                            .collect::<Vec<_>>()
                    );
                    assert_eq!(signatures(&output), expected);
                    let object = format!("composed-{stem}-{generation}.o");
                    std::fs::write(root.join(&object), &output).unwrap();
                    let image = linked(
                        &root,
                        arch,
                        &format!("composed-{stem}-{generation}"),
                        &["-L.", &object],
                    );
                    assert_eq!(signatures(&image), expected);
                    let file = object::File::parse(image.as_slice()).unwrap();
                    for tag in ["first", "second"] {
                        assert_ne!(address(&file, &format!("_provided_{tag}")), 0);
                    }
                    output = compose_objects(&target, &[&output]).unwrap();
                }
            }
        }
    }
}

#[test]
fn a_range_crossing_a_symbol_atom_is_rejected_even_in_a_weak_loser() {
    let root = directory("metadata-cross-atom");
    let triple = "x86_64-apple-macosx11.0.0";
    let first = assemble(
        &root,
        triple,
        "winner",
        ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _weak\n_weak:\nretq\n",
    );
    let second = assemble(
        &root,
        triple,
        "loser",
        ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _weak\n.weak_definition _weak\n_weak:\n.data_region\n.byte 1,2\n.globl _after\n_after:\n.byte 3,4\n.end_data_region\nretq\n",
    );
    let target = TargetConfig::from_object(&first).unwrap();
    let before = second.clone();
    for inputs in [
        [first.as_slice(), second.as_slice()],
        [second.as_slice(), first.as_slice()],
    ] {
        let error = compose_objects(&target, &inputs).unwrap_err().to_string();
        assert!(
            error.contains("data-in-code range") && error.contains("atom boundary"),
            "{error}"
        );
        assert_eq!(second, before);
    }
}

#[test]
fn all_discarded_ranges_remove_the_table_but_keep_file_linker_options() {
    let root = directory("metadata-all-discarded");
    let triple = "x86_64-apple-macosx11.0.0";
    let winner = assemble(
        &root,
        triple,
        "winner",
        ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _weak\n_weak:\nretq\n",
    );
    let loser = assemble(
        &root,
        triple,
        "loser",
        ".build_version macos,11,0\n.subsections_via_symbols\n.linker_option \"-framework\",\"RequiredByInputFile\"\n.text\n.globl _weak\n.weak_definition _weak\n_weak:\nretq\n.data_region\n.long 17\n.end_data_region\n",
    );
    let target = TargetConfig::from_object(&winner).unwrap();
    for inputs in [
        [winner.as_slice(), loser.as_slice()],
        [loser.as_slice(), winner.as_slice()],
    ] {
        let mut output = compose_objects(&target, &inputs).unwrap();
        for _ in 0..2 {
            assert!(raw::ranges(&output).is_empty());
            assert_eq!(raw::options(&output), raw::options(&loser));
            output = compose_objects(&target, &[&output]).unwrap();
        }
    }
}

#[test]
fn clang_native_initializer_section_names_define_code_without_instruction_attributes() {
    for (arch, triple, leaf) in [
        ("x86_64", "x86_64-apple-macosx11.0.0", "retq"),
        ("arm64", "arm64-apple-macosx11.0.0", "ret"),
    ] {
        let root = directory(&format!("metadata-native-sections-{arch}"));
        let input = assemble(
            &root,
            triple,
            "input",
            &format!(
                ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _caller\n_caller:\n{leaf}\n.section __TEXT,__StaticInit,regular\n.globl _static_init\n_static_init:\n.data_region jt16\n.short 17,29\n.end_data_region\n.section __TEXT,__textcoal_nt,regular\n.globl _coalesced_init\n_coalesced_init:\n.data_region jt32\n.long 41,53\n.end_data_region\n"
            ),
        );
        let native = linked(&root, arch, "native", &["input.o"]);
        let expected = signatures(&native);
        assert_eq!(expected.len(), 2);
        let target = TargetConfig::from_object(&input).unwrap();
        let mut output = compose_objects(&target, &[&input]).unwrap();
        for generation in 0..2 {
            assert_eq!(signatures(&output), expected);
            let name = format!("composed-{generation}.o");
            std::fs::write(root.join(&name), &output).unwrap();
            let image = linked(&root, arch, &format!("image-{generation}"), &[&name]);
            assert_eq!(signatures(&image), expected);
            output = compose_objects(&target, &[&output]).unwrap();
        }
    }
}

//! 独立 LLVM 产生输入并完成链接；按最终符号地址核对字段，不使用组合实现作期望值。
use forge_object::{TargetConfig, compose_objects};
use object::{Object, ObjectSection, ObjectSymbol};

mod macho_composition {
    pub mod fixtures;
    pub mod tools;
}

use macho_composition::tools::{address, assemble, bytes_at, directory, linked, run};

#[test]
fn llvm_x86_64_local_fields_external_symbols_and_subtractors_link() {
    let root = directory("x64");
    let first = assemble(
        &root,
        "x86_64-apple-macosx",
        "first",
        macho_composition::fixtures::X64,
    );
    let second = assemble(
        &root,
        "x86_64-apple-macosx",
        "second",
        macho_composition::fixtures::X64_CALLEE,
    );
    let config = TargetConfig::from_object(&first).unwrap();
    for (iteration, inputs) in [
        [first.as_slice(), second.as_slice()],
        [second.as_slice(), first.as_slice()],
    ]
    .iter()
    .enumerate()
    {
        let composed = compose_objects(&config, inputs).unwrap();
        assert_eq!(composed, compose_objects(&config, inputs).unwrap());
        std::fs::write(root.join("composed.o"), &composed).unwrap();
        run(
            &root,
            "llvm-readobj",
            &["--sections", "--symbols", "--relocations", "composed.o"],
            &format!("composed-{iteration}.log"),
        );
        let object = object::File::parse(composed.as_slice()).unwrap();
        assert_eq!(
            object
                .symbols()
                .filter(|s| s.name().unwrap() == "_shared")
                .count(),
            1
        );
        let common = object
            .symbols()
            .find(|s| s.name().unwrap() == "_shared")
            .unwrap();
        assert!(common.is_common());
        assert_eq!(common.size(), 32);
        let object::SymbolFlags::MachO { n_desc, .. } = common.flags() else {
            unreachable!()
        };
        assert_eq!(n_desc.common_alignment(), 5);
        for (name, objects) in [
            (
                format!("original-{iteration}"),
                vec![
                    if iteration == 0 {
                        "first.o"
                    } else {
                        "second.o"
                    },
                    if iteration == 0 {
                        "second.o"
                    } else {
                        "first.o"
                    },
                ],
            ),
            (format!("composed-{iteration}"), vec!["composed.o"]),
        ] {
            let image = linked(&root, "x86_64", &name, &objects);
            let file = object::File::parse(image.as_slice()).unwrap();
            let caller = address(&file, "_caller");
            let callee = address(&file, "_callee");
            let payload = address(&file, "_payload");
            assert_eq!(
                i32::from_le_bytes(bytes_at(&file, caller + 1, 4).try_into().unwrap()) as i64,
                callee as i64 - caller as i64 - 5
            );
            assert_eq!(
                i32::from_le_bytes(bytes_at(&file, caller + 8, 4).try_into().unwrap()) as i64,
                payload as i64 - 5 - caller as i64 - 12
            );
            assert_eq!(
                i32::from_le_bytes(bytes_at(&file, caller + 14, 4).try_into().unwrap()) as i64,
                payload as i64 - 5 - caller as i64 - 22
            );
            assert_eq!(
                u64::from_le_bytes(bytes_at(&file, payload, 8).try_into().unwrap()),
                caller - 48 + 3
            );
            assert_eq!(
                u64::from_le_bytes(
                    bytes_at(&file, address(&file, "_external"), 8)
                        .try_into()
                        .unwrap()
                ),
                callee + 5
            );
            assert_eq!(
                i64::from_le_bytes(
                    bytes_at(&file, address(&file, "_difference"), 8)
                        .try_into()
                        .unwrap()
                ),
                payload as i64 - caller as i64 + 7
            );
        }
    }
}

#[test]
fn llvm_arm64_addend_page_branch_and_raw_local_symbols_link() {
    let root = directory("arm64");
    let first = assemble(
        &root,
        "arm64-apple-macosx",
        "first",
        macho_composition::fixtures::ARM64,
    );
    let second = assemble(
        &root,
        "arm64-apple-macosx",
        "second",
        macho_composition::fixtures::ARM64_CALLEE,
    );
    let config = TargetConfig::from_object(&first).unwrap();
    let original = object::File::parse(first.as_slice()).unwrap();
    let locals = original.symbols().filter(|s| s.is_local()).count();
    assert!(locals > 0, "LLVM 的 ltmp 段内符号必须参与测试");
    for (iteration, inputs) in [
        [first.as_slice(), second.as_slice()],
        [second.as_slice(), first.as_slice()],
    ]
    .iter()
    .enumerate()
    {
        let composed = compose_objects(&config, inputs).unwrap();
        std::fs::write(root.join("composed.o"), &composed).unwrap();
        let object = object::File::parse(composed.as_slice()).unwrap();
        assert!(object.symbols().filter(|s| s.is_local()).count() >= locals);
        let image = linked(
            &root,
            "arm64",
            &format!("composed-{iteration}"),
            &["composed.o"],
        );
        let file = object::File::parse(image.as_slice()).unwrap();
        let caller = address(&file, "_caller");
        let callee = address(&file, "_callee");
        let payload = address(&file, "_payload");
        let instruction =
            |offset| u32::from_le_bytes(bytes_at(&file, caller + offset, 4).try_into().unwrap());
        let branch = instruction(0);
        let displacement = (i64::from(branch & 0x03ff_ffff) << 38) >> 36;
        assert_eq!(caller as i64 + displacement, callee as i64 + 4);
        let page = instruction(4);
        let imm = ((page >> 29) & 3) | (((page >> 5) & 0x7ffff) << 2);
        let page_offset = (i64::from(imm) << 43) >> 31;
        assert_eq!(
            ((caller + 4) & !4095) as i64 + page_offset,
            ((payload + 8) & !4095) as i64
        );
        assert_eq!(
            (instruction(8) >> 10) & 0xfff,
            ((payload + 8) & 0xfff) as u32
        );
        assert_eq!(
            u64::from_le_bytes(bytes_at(&file, payload, 8).try_into().unwrap()),
            callee + 5
        );
        assert_eq!(
            i64::from_le_bytes(
                bytes_at(&file, address(&file, "_difference"), 8)
                    .try_into()
                    .unwrap()
            ),
            payload as i64 - caller as i64 + 7
        );
    }
}

#[test]
fn llvm_i386_scattered_records_rebase_in_both_input_orders() {
    let root = directory("i386");
    let first = assemble(
        &root,
        "i386-apple-macosx",
        "first",
        macho_composition::fixtures::I386,
    );
    let second = assemble(
        &root,
        "i386-apple-macosx",
        "second",
        macho_composition::fixtures::I386_CALLEE,
    );
    let config = TargetConfig::from_object(&first).unwrap();
    for (iteration, inputs) in [
        [first.as_slice(), second.as_slice()],
        [second.as_slice(), first.as_slice()],
    ]
    .iter()
    .enumerate()
    {
        let composed = compose_objects(&config, inputs).unwrap();
        std::fs::write(root.join("composed.o"), &composed).unwrap();
        run(
            &root,
            "llvm-readobj",
            &["--sections", "--symbols", "--relocations", "composed.o"],
            &format!("composed-{iteration}.log"),
        );
        let file = object::File::parse(composed.as_slice()).unwrap();
        let caller = address(&file, "_caller");
        let payload = address(&file, "_payload");
        assert_eq!(
            u32::from_le_bytes(bytes_at(&file, payload, 4).try_into().unwrap()) as u64,
            caller - 16 + 3
        );
        assert_eq!(
            i32::from_le_bytes(bytes_at(&file, payload + 4, 4).try_into().unwrap()) as i64,
            payload as i64 - caller as i64 + 16 + 7
        );
        let object::File::MachO32(file) = file else {
            unreachable!()
        };
        let records: Vec<_> = file
            .sections()
            .flat_map(|s| s.macho_relocations().unwrap().iter().copied())
            .collect();
        assert_eq!(records.len(), 3);
        assert!(
            records
                .iter()
                .all(|r| r.r_scattered(file.endian(), object::macho::CPU_TYPE_X86))
        );
    }
}

fn atom_source(arch: &str, tag: &str, value: u32, weak: bool, hidden: bool) -> String {
    let body = if arch == "x86_64" {
        format!("movl ${value}, %eax\ncallq private_{tag}\nretq\n")
    } else {
        format!("mov w0, #{value}\nbl private_{tag}\nret\n")
    };
    let leaf = if arch == "x86_64" { "retq\n" } else { "ret\n" };
    format!(
        ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _keep_{tag}\n_keep_{tag}:\n{leaf}\n.p2align 4\n.globl _weak\n{visibility}{binding}_weak:\nalias_{tag}:\n{body}\n.globl _after_{tag}\n_after_{tag}:\n{leaf}\nprivate_{tag}:\n{leaf}\n.data\n.globl _pointer_{tag}\n_pointer_{tag}:\n.quad alias_{tag}\n",
        visibility = if hidden {
            ".private_extern _weak\n"
        } else {
            ""
        },
        binding = if weak { ".weak_definition _weak\n" } else { "" }
    )
}

#[test]
fn llvm_weak_atoms_choose_complete_content_transplant_aliases_and_keep_adjacent_atoms() {
    for arch in ["x86_64", "arm64"] {
        let root = directory(&format!("weak-{arch}"));
        let triple = if arch == "arm64" {
            "arm64-apple-macosx"
        } else {
            "x86_64-apple-macosx"
        };
        let first = assemble(
            &root,
            triple,
            "first",
            &atom_source(arch, "a", 13, true, true),
        );
        let second = assemble(
            &root,
            triple,
            "second",
            &atom_source(arch, "b", 29, true, false),
        );
        let caller = assemble(
            &root,
            triple,
            "caller",
            &format!(
                ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _caller\n_caller:\n{}\n",
                if arch == "arm64" {
                    "bl _weak\nret"
                } else {
                    "callq _weak\nretq"
                }
            ),
        );
        let target = TargetConfig::from_object(&first).unwrap();
        for (iteration, pair) in [
            [first.as_slice(), second.as_slice()],
            [second.as_slice(), first.as_slice()],
        ]
        .iter()
        .enumerate()
        {
            let composed = compose_objects(&target, &[pair[0], pair[1], &caller]).unwrap();
            std::fs::write(root.join("composed.o"), &composed).unwrap();
            run(
                &root,
                "llvm-readobj",
                &["--sections", "--symbols", "--relocations", "composed.o"],
                &format!("selected-{iteration}.log"),
            );
            let object = object::File::parse(composed.as_slice()).unwrap();
            let weak = object
                .symbols()
                .find(|s| s.name().unwrap() == "_weak")
                .unwrap();
            assert!(weak.is_weak());
            let object::SymbolFlags::MachO { n_type, .. } = weak.flags() else {
                unreachable!()
            };
            assert!(
                !n_type.is_pext(),
                "默认可见弱定义不能被另一个hidden定义隐藏"
            );
            assert_eq!(
                object
                    .symbols()
                    .filter(|s| s.name().unwrap() == "_weak")
                    .count(),
                1
            );
            assert_eq!(address(&object, "alias_a"), weak.address());
            assert_eq!(address(&object, "alias_b"), weak.address());
            for tag in ["a", "b"] {
                address(&object, &format!("_keep_{tag}"));
                address(&object, &format!("_after_{tag}"));
            }
            let weak_bytes = bytes_at(
                &object,
                weak.address(),
                if arch == "arm64" { 12 } else { 11 },
            );
            let expected = if iteration == 0 { 13 } else { 29 };
            if arch == "arm64" {
                assert_eq!(
                    (u32::from_le_bytes(weak_bytes[..4].try_into().unwrap()) >> 5) & 0xffff,
                    expected
                );
            } else {
                assert_eq!(
                    u32::from_le_bytes(weak_bytes[1..5].try_into().unwrap()),
                    expected
                );
            }
            // 同名弱内容只能保留一份；公共/局部别名、邻接段和存活重定位同时验证。
            let original_objects = if iteration == 0 {
                vec!["first.o", "second.o", "caller.o"]
            } else {
                vec!["second.o", "first.o", "caller.o"]
            };
            for (name, objects) in [
                (format!("original-{iteration}"), original_objects),
                (format!("selected-{iteration}"), vec!["composed.o"]),
            ] {
                let image = linked(&root, arch, &name, &objects);
                let file = object::File::parse(image.as_slice()).unwrap();
                let weak = address(&file, "_weak");
                for tag in ["a", "b"] {
                    let pointer = address(&file, &format!("_pointer_{tag}"));
                    assert_eq!(
                        u64::from_le_bytes(bytes_at(&file, pointer, 8).try_into().unwrap()),
                        weak
                    );
                }
                let private = address(
                    &file,
                    if iteration == 0 {
                        "private_a"
                    } else {
                        "private_b"
                    },
                );
                if arch == "arm64" {
                    let instruction =
                        u32::from_le_bytes(bytes_at(&file, weak + 4, 4).try_into().unwrap());
                    let displacement = (i64::from(instruction & 0x03ff_ffff) << 38) >> 36;
                    assert_eq!((weak + 4) as i64 + displacement, private as i64);
                } else {
                    let displacement =
                        i32::from_le_bytes(bytes_at(&file, weak + 6, 4).try_into().unwrap());
                    assert_eq!((weak + 10) as i64 + i64::from(displacement), private as i64);
                }
            }
        }
    }
}

#[test]
fn llvm_strong_definition_overrides_weak_atom_in_both_orders() {
    let root = directory("strong-atom");
    let first = assemble(
        &root,
        "x86_64-apple-macosx",
        "first",
        &atom_source("x86_64", "a", 13, true, false),
    );
    let second = assemble(
        &root,
        "x86_64-apple-macosx",
        "second",
        &atom_source("x86_64", "b", 29, false, false),
    );
    let caller = assemble(
        &root,
        "x86_64-apple-macosx",
        "caller",
        ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _caller\n_caller:\ncallq _weak\nretq\n",
    );
    let target = TargetConfig::from_object(&first).unwrap();
    for (iteration, pair) in [
        [first.as_slice(), second.as_slice()],
        [second.as_slice(), first.as_slice()],
    ]
    .iter()
    .enumerate()
    {
        let output = compose_objects(&target, &[pair[0], pair[1], &caller]).unwrap();
        std::fs::write(root.join("composed.o"), &output).unwrap();
        let object = object::File::parse(output.as_slice()).unwrap();
        let weak = object
            .symbols()
            .find(|s| s.name().unwrap() == "_weak")
            .unwrap();
        assert!(!weak.is_weak());
        assert_eq!(
            u32::from_le_bytes(bytes_at(&object, weak.address() + 1, 4).try_into().unwrap()),
            29
        );
        assert_eq!(address(&object, "alias_a"), weak.address());
        let image = linked(
            &root,
            "x86_64",
            &format!("strong-{iteration}"),
            &["composed.o"],
        );
        let file = object::File::parse(image.as_slice()).unwrap();
        for tag in ["a", "b"] {
            assert_eq!(
                u64::from_le_bytes(
                    bytes_at(&file, address(&file, &format!("_pointer_{tag}")), 8)
                        .try_into()
                        .unwrap()
                ),
                address(&file, "_weak")
            );
        }
    }
}

#[test]
fn llvm_alt_entry_boundary_and_discarded_interior_symbols_are_explicit() {
    let root = directory("alt-entry");
    let source = ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _weak\n.weak_definition _weak\n_weak:\nalias:\n.byte 0x90\n.alt_entry inside\ninside:\nretq\n.globl _next\n_next:\nretq\n.data\n.globl _pointer\n_pointer:\n.quad alias\n";
    let first = assemble(&root, "x86_64-apple-macosx", "first", source);
    let second = assemble(
        &root,
        "x86_64-apple-macosx",
        "second",
        &source
            .replace("alias", "alias2")
            .replace("inside", "inside2")
            .replace("_next", "_next2")
            .replace("_pointer", "_pointer2"),
    );
    let target = TargetConfig::from_object(&first).unwrap();
    let output = compose_objects(&target, &[&first, &second]).unwrap();
    let file = object::File::parse(output.as_slice()).unwrap();
    assert_eq!(
        file.symbols()
            .filter(|s| s.name().unwrap() == "inside")
            .count(),
        1
    );
    assert_eq!(
        file.symbols()
            .filter(|s| s.name().unwrap() == "inside2")
            .count(),
        0
    );
    assert_eq!(bytes_at(&file, address(&file, "_weak"), 2), [0x90, 0xc3]);
    let referenced = assemble(
        &root,
        "x86_64-apple-macosx",
        "referenced",
        &source
            .replace("alias", "alias2")
            .replace("inside", "inside2")
            .replace("_next", "_next2")
            .replace("_pointer", "_pointer2")
            .replace(".quad alias2", ".quad inside2"),
    );
    assert!(
        compose_objects(&target, &[&first, &referenced])
            .unwrap_err()
            .to_string()
            .contains("discarded Mach-O relocation symbol")
    );
    let public = assemble(
        &root,
        "x86_64-apple-macosx",
        "public",
        &source
            .replace("alias", "alias2")
            .replace("inside", "inside2")
            .replace("_next", "_next2")
            .replace("_pointer", "_pointer2")
            .replace(".alt_entry inside2", ".globl inside2\n.alt_entry inside2"),
    );
    assert!(
        compose_objects(&target, &[&first, &public])
            .unwrap_err()
            .to_string()
            .contains("interior alias")
    );
}

#[test]
fn llvm_losing_atom_relocations_disappear_and_malformed_losing_pairs_still_fail() {
    let root = directory("loser-reference");
    let first = assemble(
        &root,
        "x86_64-apple-macosx",
        "first",
        ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _weak\n.weak_definition _weak\n_weak:\nretq\n.globl _caller\n_caller:\ncallq _weak\nretq\n",
    );
    let second = assemble(
        &root,
        "x86_64-apple-macosx",
        "second",
        ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _weak\n.weak_definition _weak\n_weak:\ncallq _missing_only_in_loser\nretq\n",
    );
    let target = TargetConfig::from_object(&first).unwrap();
    let output = compose_objects(&target, &[&first, &second]).unwrap();
    std::fs::write(root.join("composed.o"), &output).unwrap();
    let image = linked(&root, "x86_64", "selected", &["composed.o"]);
    let file = object::File::parse(image.as_slice()).unwrap();
    assert_eq!(bytes_at(&file, address(&file, "_weak"), 1), [0xc3]);
    let object::File::MachO64(input) = object::File::parse(second.as_slice()).unwrap() else {
        unreachable!()
    };
    use object::read::macho::Section as _;
    let section = input
        .sections()
        .find(|s| s.name().unwrap() == "__text")
        .unwrap();
    let relocation = section.macho_section().reloff(input.endian()) as usize;
    let mut bad = second.clone();
    let mut word = u32::from_le_bytes(bad[relocation + 4..relocation + 8].try_into().unwrap());
    word = (word & 0x0fff_ffff) | (5 << 28);
    bad[relocation + 4..relocation + 8].copy_from_slice(&word.to_le_bytes());
    assert!(
        compose_objects(&target, &[&first, &bad]).is_err(),
        "输家畸形记录仍需完整验证"
    );
}

#[test]
fn llvm_weak_initialized_data_and_zero_fill_keep_selected_size_alignment_and_content() {
    let root = directory("weak-data");
    let source = |tag: &str, value: u32, alignment: u32, size: u32| {
        format!(
            ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _caller_{tag}\n_caller_{tag}:\nretq\n.data\n.p2align {alignment}\n.globl _weak_data\n.weak_definition _weak_data\n_weak_data:\ndata_alias_{tag}:\n.long {value}\n.globl _next_{tag}\n_next_{tag}:\n.long 99\n.globl _data_pointer_{tag}\n_data_pointer_{tag}:\n.quad data_alias_{tag}\n.weak_definition _weak_zero\n.zerofill __DATA,__bss,_weak_zero,{size},{alignment}\n"
        )
    };
    let first = assemble(
        &root,
        "x86_64-apple-macosx",
        "first",
        &source("a", 11, 5, 64),
    );
    let second = assemble(
        &root,
        "x86_64-apple-macosx",
        "second",
        &source("b", 22, 6, 128),
    );
    let caller = assemble(
        &root,
        "x86_64-apple-macosx",
        "caller",
        ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _caller\n_caller:\nretq\n",
    );
    let target = TargetConfig::from_object(&first).unwrap();
    for (iteration, pair) in [
        [first.as_slice(), second.as_slice()],
        [second.as_slice(), first.as_slice()],
    ]
    .iter()
    .enumerate()
    {
        let output = compose_objects(&target, &[pair[0], pair[1], &caller]).unwrap();
        std::fs::write(root.join("composed.o"), &output).unwrap();
        let file = object::File::parse(output.as_slice()).unwrap();
        let data = address(&file, "_weak_data");
        assert_eq!(
            u32::from_le_bytes(bytes_at(&file, data, 4).try_into().unwrap()),
            if iteration == 0 { 11 } else { 22 }
        );
        assert_eq!(address(&file, "data_alias_a"), data);
        assert_eq!(address(&file, "data_alias_b"), data);
        let zero = file
            .symbols()
            .find(|s| s.name().unwrap() == "_weak_zero")
            .unwrap();
        let section = file
            .section_by_index(zero.section_index().unwrap())
            .unwrap();
        assert_eq!(section.size(), if iteration == 0 { 64 } else { 128 });
        assert_eq!(section.align(), if iteration == 0 { 32 } else { 64 });
        assert!(section.data().unwrap().is_empty());
        let image = linked(
            &root,
            "x86_64",
            &format!("data-{iteration}"),
            &["composed.o"],
        );
        let file = object::File::parse(image.as_slice()).unwrap();
        for tag in ["a", "b"] {
            assert_eq!(
                u64::from_le_bytes(
                    bytes_at(&file, address(&file, &format!("_data_pointer_{tag}")), 8)
                        .try_into()
                        .unwrap()
                ),
                address(&file, "_weak_data")
            );
        }
    }
}

fn section_minuend(bytes: &[u8], target: &str) -> Vec<u8> {
    use object::read::macho::Section as _;
    let object::File::MachO64(file) = object::File::parse(bytes).unwrap() else {
        unreachable!()
    };
    let symbol = file
        .symbols()
        .find(|s| s.name().unwrap() == target)
        .unwrap();
    let section = file
        .sections()
        .find(|s| s.name().unwrap() == "__data")
        .unwrap();
    let relocations = section.macho_relocations().unwrap();
    assert_eq!(relocations.len(), 2);
    let next = relocations[1].info(file.endian());
    assert_eq!(next.r_type.0, 0);
    assert!(next.r_extern);
    let relocation = section.macho_section().reloff(file.endian()) as usize + 8;
    let field = section.macho_section().offset(file.endian()) as usize + next.r_address as usize;
    let mut output = bytes.to_vec();
    // Mach-O UNSIGNED 可以按段编号引用。把同一 LLVM 表达式转换为这一合法编码，
    // 保持减数为符号身份，字段存被减数的原始绝对地址与加数，再由 LLD 独立验证。
    let flags = u32::from_le_bytes(output[relocation + 4..relocation + 8].try_into().unwrap());
    let ordinal = symbol.section_index().unwrap().0 as u32;
    output[relocation + 4..relocation + 8]
        .copy_from_slice(&((flags & !0x08ff_ffff) | ordinal).to_le_bytes());
    output[field..field + 8].copy_from_slice(&(symbol.address() + 7).to_le_bytes());
    output
}

#[test]
fn llvm_section_minuend_follows_surviving_atom_after_weak_content_is_removed() {
    for (arch, triple, leaf) in [
        ("x86_64", "x86_64-apple-macosx", "retq"),
        ("arm64", "arm64-apple-macosx", "ret"),
    ] {
        let root = directory(&format!("section-minuend-{arch}"));
        let source = |tag: &str| {
            format!(
                ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _keep_{tag}\n_keep_{tag}:\n{leaf}\n.p2align 4\n.globl _weak\n.weak_definition _weak\n_weak:\n{leaf}\n.globl _after_{tag}\n_after_{tag}:\n{leaf}\n.space 32\n.data\n.globl _difference_{tag}\n_difference_{tag}:\n.quad _after_{tag}-_keep_{tag}+7\n"
            )
        };
        let first = assemble(&root, triple, "first", &source("a"));
        let second = assemble(&root, triple, "second", &source("b"));
        let first = section_minuend(&first, "_after_a");
        let second = section_minuend(&second, "_after_b");
        std::fs::write(root.join("first.o"), &first).unwrap();
        std::fs::write(root.join("second.o"), &second).unwrap();
        let caller = assemble(
            &root,
            triple,
            "caller",
            &format!(
                ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _caller\n_caller:\n{leaf}\n"
            ),
        );
        let target = TargetConfig::from_object(&first).unwrap();
        for (iteration, pair) in [
            [first.as_slice(), second.as_slice()],
            [second.as_slice(), first.as_slice()],
        ]
        .iter()
        .enumerate()
        {
            let output = compose_objects(&target, &[pair[0], pair[1], &caller]).unwrap();
            std::fs::write(root.join("composed.o"), output).unwrap();
            let originals = if iteration == 0 {
                vec!["first.o", "second.o", "caller.o"]
            } else {
                vec!["second.o", "first.o", "caller.o"]
            };
            for (name, inputs) in [
                (format!("original-{iteration}"), originals),
                (format!("composed-{iteration}"), vec!["composed.o"]),
            ] {
                let image = linked(&root, arch, &name, &inputs);
                let file = object::File::parse(image.as_slice()).unwrap();
                for tag in ["a", "b"] {
                    let value = i64::from_le_bytes(
                        bytes_at(&file, address(&file, &format!("_difference_{tag}")), 8)
                            .try_into()
                            .unwrap(),
                    );
                    assert_eq!(
                        value,
                        address(&file, &format!("_after_{tag}")) as i64
                            - address(&file, &format!("_keep_{tag}")) as i64
                            + 7,
                        "{arch}/{name}/{tag}: 局部被减数必须跟随存活 atom",
                    );
                }
            }
        }
    }
}

#[test]
fn llvm_same_address_weak_aliases_share_a_transitive_strong_winner() {
    let root = directory("weak-alias-chain");
    let source = |tag: &str, value: u32, weak: bool| {
        let binding = if weak { ".weak_definition _weak\n" } else { "" };
        format!(
            ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _weak\n{binding}.globl _weak_alias\n.weak_definition _weak_alias\n_weak:\n_weak_alias:\nalias_{tag}:\nmovl ${value}, %eax\nretq\n.data\n.globl _pointer_{tag}\n_pointer_{tag}:\n.quad alias_{tag}\n"
        )
    };
    let objects = [
        assemble(
            &root,
            "x86_64-apple-macosx",
            "first",
            &source("a", 11, true),
        ),
        assemble(
            &root,
            "x86_64-apple-macosx",
            "second",
            &source("b", 22, true),
        ),
        assemble(
            &root,
            "x86_64-apple-macosx",
            "strong",
            &source("c", 33, false),
        ),
    ];
    let caller = assemble(
        &root,
        "x86_64-apple-macosx",
        "caller",
        ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _caller\n_caller:\ncallq _weak_alias\nretq\n",
    );
    let target = TargetConfig::from_object(&objects[0]).unwrap();
    // 多个公共弱别名共享一个 atom，强覆盖可以发生在替代链的任意阶段。
    for (iteration, order) in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ]
    .iter()
    .enumerate()
    {
        let inputs = [
            &objects[order[0]][..],
            &objects[order[1]][..],
            &objects[order[2]][..],
            &caller,
        ];
        let output = compose_objects(&target, &inputs).unwrap();
        std::fs::write(root.join("composed.o"), output).unwrap();
        // LLVM 21 的原始多弱别名强覆盖会触发 LLD 崩溃；独立链接合成对象，
        // 直接按汇编声明的强定义值和别名身份核对，工具失败仍使本测试失败。
        let image = linked(
            &root,
            "x86_64",
            &format!("composed-{iteration}"),
            &["composed.o"],
        );
        let file = object::File::parse(image.as_slice()).unwrap();
        let winner = address(&file, "_weak");
        assert_eq!(address(&file, "_weak_alias"), winner);
        assert_eq!(
            u32::from_le_bytes(bytes_at(&file, winner + 1, 4).try_into().unwrap()),
            33
        );
        for tag in ["a", "b", "c"] {
            assert_eq!(
                u64::from_le_bytes(
                    bytes_at(&file, address(&file, &format!("_pointer_{tag}")), 8)
                        .try_into()
                        .unwrap()
                ),
                winner
            );
        }
    }
}

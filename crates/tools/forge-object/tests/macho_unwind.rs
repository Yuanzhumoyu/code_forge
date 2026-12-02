//! 展开记录由独立 LLVM 生成、解码并链接；函数选择与 CIE/FDE 身份同时检查。
use forge_object::{TargetConfig, compose_objects};
use object::{Object, ObjectSection};
use std::collections::BTreeSet;
#[path = "macho_composition/tools.rs"]
mod tools;
use tools::{address, assemble, bytes_at, directory, linked, run};

fn source(arch: &str, tag: &str, weak: bool, compact: bool, exception: bool) -> String {
    let body = if arch == "x86_64" {
        "pushq %rbp\n.cfi_def_cfa_offset 16\n.cfi_offset %rbp,-16\nmovq %rsp,%rbp\n.cfi_def_cfa_register %rbp\nmovl $13,%eax\npopq %rbp\nretq"
    } else {
        "stp x29,x30,[sp,#-16]!\n.cfi_def_cfa_offset 16\n.cfi_offset w29,-16\n.cfi_offset w30,-8\nmov x29,sp\n.cfi_def_cfa_register w29\nmov w0,#13\nldp x29,x30,[sp],#16\nret"
    };
    let mut source = ".build_version macos,11,0\n.subsections_via_symbols\n.text\n".to_string();
    for name in [
        format!("_before_{tag}"),
        "_weak".into(),
        format!("_after_{tag}"),
    ] {
        source.push_str(&format!(".globl {name}\n"));
        if name == "_weak" && weak {
            source.push_str(".weak_definition _weak\n");
        }
        source.push_str(&format!("{name}:\n.cfi_startproc\n"));
        if exception {
            source.push_str(&format!(
                ".cfi_personality 155,_personality\n.cfi_lsda 16,exception_{tag}\n"
            ));
        }
        source.push_str(&format!("{body}\n"));
        // 非 compact 用例要求完整 DWARF 描述，防止链接器只保留压缩表示。
        if !compact {
            source.push_str(".cfi_escape 0x16,0x06,0x01,0x30\n");
        }
        source.push_str(&format!(".cfi_endproc\n{name}_end:\n"));
    }
    if arch == "x86_64" && compact {
        source.push_str(".section __LD,__compact_unwind,regular,debug\n.p2align 3\n");
        for name in [
            format!("_before_{tag}"),
            "_weak".into(),
            format!("_after_{tag}"),
        ] {
            let (encoding, personality, lsda) = if exception {
                ("0x41000000", "_personality", format!("exception_{tag}"))
            } else {
                ("0x01000000", "0", "0".into())
            };
            source.push_str(&format!(
                ".quad {name}\n.long {name}_end-{name}\n.long {encoding}\n.quad {personality}\n.quad {lsda}\n"
            ));
        }
    }
    if exception {
        source.push_str(&format!(
            ".section __TEXT,__gcc_except_tab\nexception_{tag}:\n.byte 255,255,1,0\n"
        ));
    }
    source
}

fn frame_count(file: &object::File<'_>) -> usize {
    file.sections()
        .filter(|s| s.name().unwrap() == "__eh_frame")
        .map(|s| {
            let data = s.data().unwrap();
            let mut offset = 0;
            let mut count = 0;
            while offset < data.len() {
                let length =
                    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
                if length == 0 {
                    break;
                }
                let id = u32::from_le_bytes(data[offset + 4..offset + 8].try_into().unwrap());
                count += usize::from(id != 0);
                offset += length + 4;
            }
            count
        })
        .sum()
}

#[test]
fn llvm_compact_and_eh_records_follow_weak_and_strong_function_selection() {
    verify(false);
}

#[test]
fn llvm_personality_and_lsda_addresses_survive_unwind_record_compaction() {
    verify(true);
}

fn verify(exception: bool) {
    for (arch, triple) in [
        ("x86_64", "x86_64-apple-macosx"),
        ("arm64", "arm64-apple-macosx"),
    ] {
        for compact in [false, true] {
            for strong in [false, true] {
                let root = directory(&format!("unwind-{arch}-{compact}-{strong}-{exception}"));
                let first = assemble(
                    &root,
                    triple,
                    "first",
                    &source(arch, "a", true, compact, exception),
                );
                let second = assemble(
                    &root,
                    triple,
                    "second",
                    &source(arch, "b", !strong, compact, exception),
                );
                let caller = assemble(
                    &root,
                    triple,
                    "caller",
                    &format!(
                        ".build_version macos,11,0\n.subsections_via_symbols\n.text\n.globl _caller\n_caller:\n{}\n",
                        if arch == "arm64" {
                            "bl _weak\nret\n.globl _personality\n_personality:\nret"
                        } else {
                            "callq _weak\nretq\n.globl _personality\n_personality:\nretq"
                        },
                    ),
                );
                let target = TargetConfig::from_object(&first).unwrap();
                for (order, pair) in [
                    [first.as_slice(), second.as_slice()],
                    [second.as_slice(), first.as_slice()],
                ]
                .iter()
                .enumerate()
                {
                    let output = compose_objects(&target, &[pair[0], pair[1], &caller]).unwrap();
                    let output = compose_objects(&target, &[&output]).unwrap();
                    std::fs::write(root.join("composed.o"), &output).unwrap();
                    let object = object::File::parse(output.as_slice()).unwrap();
                    assert_eq!(frame_count(&object), 5, "只有五个存活函数拥有 FDE");
                    let count: u64 = object
                        .sections()
                        .filter(|s| s.name().unwrap() == "__compact_unwind")
                        .map(|s| s.size() / 32)
                        .sum();
                    if compact {
                        assert_eq!(count, 5);
                    }
                    run(
                        &root,
                        "llvm-readobj",
                        &["--sections", "--symbols", "--relocations", "composed.o"],
                        &format!("composed-{order}-records.log"),
                    );
                    let originals = if order == 0 {
                        vec!["first.o", "second.o", "caller.o"]
                    } else {
                        vec!["second.o", "first.o", "caller.o"]
                    };
                    for (name, objects) in [
                        (format!("original-{order}"), originals),
                        (format!("composed-{order}"), vec!["composed.o"]),
                    ] {
                        let image = linked(&root, arch, &name, &objects);
                        let file = object::File::parse(image.as_slice()).unwrap();
                        for tag in ["a", "b"] {
                            assert!(
                                !bytes_at(&file, address(&file, &format!("_before_{tag}")), 1)
                                    .is_empty()
                            );
                            assert!(
                                !bytes_at(&file, address(&file, &format!("_after_{tag}")), 1)
                                    .is_empty()
                            );
                        }
                        run(
                            &root,
                            "llvm-objdump",
                            &["--macho", "--unwind-info", &name],
                            &format!("{name}-unwind.log"),
                        );
                        run(
                            &root,
                            "llvm-objdump",
                            &["--dwarf=frames", &name],
                            &format!("{name}-frames.log"),
                        );
                        let dump = std::fs::read_to_string(root.join(format!("{name}-frames.log")))
                            .unwrap();
                        if name.starts_with("composed-") {
                            verify_frames(&file, &dump, arch, strong, order, compact, exception);
                        }
                        // 原始强覆盖顺序在 LLVM21 可能保留重复FDE；组合出口必须
                        // 先删除输家，独立解码再要求每个存活函数只有一个记录。
                        if !compact && name.starts_with("composed-") {
                            assert_eq!(
                                dump.matches(" FDE cie=").count(),
                                5,
                                "{arch}/{name}: {dump}"
                            );
                        }
                    }
                }
            }
        }
    }
}

fn verify_frames(
    file: &object::File<'_>,
    dump: &str,
    arch: &str,
    strong: bool,
    order: usize,
    compact: bool,
    exception: bool,
) {
    let expected: BTreeSet<_> = ["_before_a", "_after_a", "_weak", "_before_b", "_after_b"]
        .into_iter()
        .map(|symbol| address(file, symbol))
        .collect();
    let mut observed = BTreeSet::new();
    let mut current_function = None;
    for line in dump.lines() {
        if let Some((_, range)) = line.split_once(" FDE cie=") {
            let range = range.split_once("pc=").unwrap().1;
            let (start, end) = range.split_once("...").unwrap();
            let start = u64::from_str_radix(start, 16).unwrap();
            let end = u64::from_str_radix(end, 16).unwrap();
            assert!(expected.contains(&start), "未知展开函数 {start:x}");
            assert!(observed.insert(start), "重复展开函数 {start:x}");
            assert_eq!(end - start, if arch == "arm64" { 20 } else { 11 });
            current_function = Some(start);
        }
        if exception && let Some((_, value)) = line.split_once("LSDA Address:") {
            let value = u64::from_str_radix(value.trim(), 16).unwrap();
            let pc = current_function.unwrap();
            let weak_tag = if strong || order == 1 { "b" } else { "a" };
            let tag = if pc == address(file, "_weak") {
                weak_tag
            } else if pc == address(file, "_before_a") || pc == address(file, "_after_a") {
                "a"
            } else {
                "b"
            };
            assert_eq!(
                value,
                address(file, &format!("exception_{tag}")),
                "LSDA必须跟随定义来源"
            );
        }
        if exception && let Some((_, value)) = line.split_once("Personality Address:") {
            let slot = u64::from_str_radix(value.trim(), 16).unwrap();
            assert_eq!(
                u64::from_le_bytes(bytes_at(file, slot, 8).try_into().unwrap()),
                address(file, "_personality")
            );
        }
    }
    if !compact {
        assert_eq!(observed, expected);
    }
}

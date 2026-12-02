//! 独立 LLVM 对象提供真实别名、暂定 common 与弱数据；调试目录另按 nlist ABI 对照。
use super::*;

#[test]
fn weak_common_directories_are_selected_as_whole_groups_and_bad_losers_are_rejected() {
    for (arch, leaf) in [("x86_64", "retq"), ("arm64", "ret")] {
        let root = tools::directory(&format!("stab-common-{arch}"));
        let triple = format!("{arch}-apple-macos11");
        for local in [false, true] {
            let mut objects = Vec::new();
            let mut section = 0;
            for (tag, value) in [("first", 11), ("second", 22)] {
                let bytes = tools::assemble(
                    &root,
                    &triple,
                    tag,
                    &format!(
                        ".build_version macos,11,0\n.subsections_via_symbols\n.data\n.globl _block\n.weak_definition _block\n_block:\n.quad {value}\n.long 3\n.p2align 4\n.globl _tail_{tag}\n_tail_{tag}:\n.quad 5\n"
                    ),
                );
                let file = object::File::parse(bytes.as_slice()).unwrap();
                let block = file.symbol_by_name("_block").unwrap();
                section = block.section_index().unwrap().0 as u8;
                objects.push(raw::insert(
                    &bytes,
                    &[
                        entry("_block", 0xe2, 0, 0, 0),
                        entry(&format!("{tag}:V1"), 0x20, 0, 0, 0),
                        entry("tail:V1", 0x80, 0, 0, 8),
                        entry("tail", 0xfe, 0, 0, 4),
                        entry(&format!("ns::{tag}:t(0,1)=r(0,1);0;7;"), 0x80, 0, 0, 0),
                        if local {
                            entry("", 0xe8, section, 0, block.address())
                        } else {
                            entry("_block", 0xe4, section, 0, 0)
                        },
                    ],
                ));
            }
            let target = TargetConfig::from_object(&objects[0]).unwrap();
            let bad_base = std::fs::read(root.join("second.o")).unwrap();
            for bad in [
                vec![
                    entry("_block", 0xe2, 0, 0, 0),
                    entry("bad:V1", 0x20, 0, 0, 17),
                    entry("_block", 0xe4, section, 0, 0),
                ],
                vec![
                    entry("_block", 0xe2, 0, 0, 0),
                    entry("bad:V1", 0x80, 0, 0, 12),
                    entry("bad", 0xfe, 0, 0, 9),
                    entry("_block", 0xe4, section, 0, 0),
                ],
            ] {
                let bad = raw::insert(&bad_base, &bad);
                assert!(
                    compose_objects(&target, &[&objects[0], &bad])
                        .unwrap_err()
                        .to_string()
                        .contains("exceeds block")
                );
            }
            for reverse in [false, true] {
                let pair = if reverse {
                    [&objects[1], &objects[0]]
                } else {
                    [&objects[0], &objects[1]]
                };
                let output = compose_objects(&target, &[pair[0], pair[1]]).unwrap();
                let records = debug(&output);
                assert_eq!(
                    records.iter().filter(|record| record.typ == 0xe2).count(),
                    1
                );
                assert_eq!(
                    records
                        .iter()
                        .filter(|record| record.typ == if local { 0xe8 } else { 0xe4 })
                        .count(),
                    1
                );
                assert_eq!(
                    records
                        .iter()
                        .filter(|record| record.name.contains(":t("))
                        .count(),
                    2,
                    "类型声明独立于数据块的淘汰状态"
                );
                assert_eq!(
                    records
                        .iter()
                        .find(|record| record.typ == 0x20)
                        .unwrap()
                        .name,
                    if reverse { "second:V1" } else { "first:V1" }
                );
                let again = compose_objects(&target, &[&output]).unwrap();
                assert_eq!(debug(&again), records);
                std::fs::write(root.join("composed.o"), &again).unwrap();
                tools::assemble(
                    &root,
                    &triple,
                    "caller",
                    &format!(
                        ".build_version macos,11,0\n.text\n.globl _caller\n_caller:\n{leaf}\n"
                    ),
                );
                let image = tools::linked(
                    &root,
                    arch,
                    &format!("image-{local}-{reverse}"),
                    &["composed.o", "caller.o"],
                );
                let file = object::File::parse(image.as_slice()).unwrap();
                let value = u64::from_le_bytes(
                    tools::bytes_at(&file, tools::address(&file, "_block"), 8)
                        .try_into()
                        .unwrap(),
                );
                assert_eq!(value, if reverse { 22 } else { 11 });
            }
        }
    }
}

#[test]
fn common_and_global_debug_owners_resolve_aliases_after_partial_composition() {
    for (arch, leaf) in [("x86_64", "retq"), ("arm64", "ret")] {
        let root = tools::directory(&format!("stab-alias-{arch}"));
        let triple = format!("{arch}-apple-macos11");
        let aliases = tools::assemble(
            &root,
            &triple,
            "aliases",
            ".build_version macos,11,0\n.globl _alias\n_alias=_target\n",
        );
        let records = vec![
            entry("_alias", 0xe2, 0, 0, 0),
            entry("member:V1", 0x20, 0, 0, 4),
            entry("_alias", 0xe4, 0, 0, 0),
            entry("alias:G1", 0x20, 0, 0, 0),
        ];
        let aliases = raw::insert(&aliases, &records);
        let target = TargetConfig::from_object(&aliases).unwrap();
        let tentative = tools::assemble(
            &root,
            &triple,
            "tentative",
            ".build_version macos,11,0\n.comm _target,16,4\n",
        );
        let provider = tools::assemble(
            &root,
            &triple,
            "provider",
            &format!(
                ".build_version macos,11,0\n.text\n.globl _caller\n_caller:\n{leaf}\n.data\n.globl _target\n_target:\n.quad 7\n"
            ),
        );
        for common in [false, true] {
            let mut partial = if common {
                compose_objects(&target, &[&aliases, &tentative]).unwrap()
            } else {
                compose_objects(&target, &[&aliases]).unwrap()
            };
            for _ in 0..2 {
                assert_eq!(debug(&partial), records);
                // 输出的 N_INDR 与同名 N_UNDF 是一个绑定，不能被误判为调试名字歧义。
                partial = compose_objects(&target, &[&partial]).unwrap();
            }
            for reverse in [false, true] {
                let pair = if reverse {
                    [&provider, &partial]
                } else {
                    [&partial, &provider]
                };
                let full = compose_objects(&target, &[pair[0], pair[1]]).unwrap();
                assert_eq!(debug(&full), records);
                let again = compose_objects(&target, &[&full]).unwrap();
                assert_eq!(debug(&again), records);
                std::fs::write(root.join("composed.o"), &again).unwrap();
                let image = tools::linked(
                    &root,
                    arch,
                    &format!("image-{common}-{reverse}"),
                    &["composed.o"],
                );
                let file = object::File::parse(image.as_slice()).unwrap();
                assert_eq!(
                    tools::address(&file, "_alias"),
                    tools::address(&file, "_target")
                );
            }
        }
    }
}

#[test]
fn tentative_common_members_survive_size_merging_and_strong_definitions() {
    for (arch, leaf) in [("x86_64", "retq"), ("arm64", "ret")] {
        let root = tools::directory(&format!("stab-tentative-{arch}"));
        let triple = format!("{arch}-apple-macos11");
        let small = tools::assemble(
            &root,
            &triple,
            "small",
            ".build_version macos,11,0\n.comm _block,16,4\n",
        );
        let records = vec![
            entry("_block", 0xe2, 0, 0, 0),
            entry("value:V1", 0x20, 0, 0, 12),
            entry("value", 0xfe, 0, 0, 4),
            entry("_block", 0xe4, 0, 0, 0),
        ];
        let small = raw::insert(&small, &records);
        let large = tools::assemble(
            &root,
            &triple,
            "large",
            ".build_version macos,11,0\n.comm _block,32,5\n",
        );
        let provider = tools::assemble(
            &root,
            &triple,
            "provider",
            &format!(
                ".build_version macos,11,0\n.text\n.globl _caller\n_caller:\n{leaf}\n.data\n.globl _block\n_block:\n.space 32\n"
            ),
        );
        let target = TargetConfig::from_object(&small).unwrap();
        let short = tools::assemble(
            &root,
            &triple,
            "short",
            ".build_version macos,11,0\n.data\n.globl _block\n_block:\n.space 8\n",
        );
        for pair in [[&small, &short], [&short, &small]] {
            assert!(
                compose_objects(&target, &[pair[0], pair[1]])
                    .unwrap_err()
                    .to_string()
                    .contains("exceeds block"),
                "暂定 common 的目录也必须满足最终强定义的存储范围"
            );
        }
        let partial = compose_objects(&target, &[&small, &large]).unwrap();
        assert_eq!(debug(&partial), records);
        assert_eq!(
            object::File::parse(partial.as_slice())
                .unwrap()
                .symbol_by_name("_block")
                .unwrap()
                .size(),
            32
        );
        let full = compose_objects(&target, &[&partial, &provider]).unwrap();
        assert_eq!(debug(&full), records);
        assert_eq!(debug(&compose_objects(&target, &[&full]).unwrap()), records);
        std::fs::write(root.join("composed.o"), &full).unwrap();
        let image = tools::linked(&root, arch, "image", &["composed.o"]);
        assert_eq!(
            tools::bytes_at(
                &object::File::parse(image.as_slice()).unwrap(),
                tools::address(&object::File::parse(image.as_slice()).unwrap(), "_block"),
                32
            ),
            &[0; 32]
        );
    }
}

#[test]
fn cpp_qualified_names_use_single_colon_descriptors() {
    for (arch, leaf) in [("x86_64", "retq"), ("arm64", "ret")] {
        let root = tools::directory(&format!("stab-cpp-{arch}"));
        let triple = format!("{arch}-apple-macos11");
        let base = tools::assemble(
            &root,
            &triple,
            "base",
            &format!(
                ".build_version macos,11,0\n.text\n.globl _caller\n_caller:\n{leaf}\n.data\n.globl \"_ns::value\"\n\"_ns::value\":\n.quad 7\n"
            ),
        );
        let records = vec![
            entry("ns::value:G1", 0x20, 0, 0, 0),
            entry("ns::count:c=7;", 0x24, 0, 0, 19),
            entry("ns::Payload:t(0,1)=r(0,1);0;7;", 0x80, 0, 0, 0),
        ];
        let input = raw::insert(&base, &records);
        let target = TargetConfig::from_object(&input).unwrap();
        let output = compose_objects(&target, &[&input]).unwrap();
        assert_eq!(debug(&output), records);
        assert_eq!(
            debug(&compose_objects(&target, &[&output]).unwrap()),
            records
        );
    }
}

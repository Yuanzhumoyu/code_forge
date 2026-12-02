//! 独立Clang与LLD核对N_INDR名字、跨输入定义身份和最终调用／数据地址。
use forge_object::{TargetConfig, compose_objects};
use object::macho;
use object::read::macho::{MachHeader, MachOFile};

#[path = "macho_aliases/raw.rs"]
mod raw;
#[path = "macho_composition/tools.rs"]
mod tools;

fn names<M: MachHeader>(file: &MachOFile<'_, M>) -> Vec<(String, String)> {
    let endian = file.endian();
    let table = file.macho_symbol_table();
    table
        .iter()
        .filter_map(|raw| {
            let raw = object::write::macho::Nlist::from_raw(endian, raw);
            (raw.n_type.typ() == macho::N_INDR).then(|| {
                (
                    String::from_utf8(table.strings().get(raw.n_strx).unwrap().to_vec()).unwrap(),
                    String::from_utf8(
                        table
                            .strings()
                            .get(u32::try_from(raw.n_value).unwrap())
                            .unwrap()
                            .to_vec(),
                    )
                    .unwrap(),
                )
            })
        })
        .collect()
}

fn alias_names(bytes: &[u8]) -> Vec<(String, String)> {
    match object::File::parse(bytes).unwrap() {
        object::File::MachO32(file) => names(&file),
        object::File::MachO64(file) => names(&file),
        _ => unreachable!(),
    }
}

fn validate_image(bytes: &[u8], arch: &str) {
    let file = object::File::parse(bytes).unwrap();
    let alias = tools::address(&file, "_alias");
    assert_eq!(alias, tools::address(&file, "_target"));
    let pointer = tools::address(&file, "_pointer");
    assert_eq!(
        u64::from_le_bytes(tools::bytes_at(&file, pointer, 8).try_into().unwrap()),
        alias
    );
    let caller = tools::address(&file, "_caller");
    let branch = tools::bytes_at(&file, caller, if arch == "x86_64" { 5 } else { 4 });
    let target = if arch == "x86_64" {
        assert_eq!(branch[0], 0xe8);
        i128::from(caller) + 5 + i128::from(i32::from_le_bytes(branch[1..5].try_into().unwrap()))
    } else {
        let word = u32::from_le_bytes(branch.try_into().unwrap());
        assert_eq!(word >> 26, 0b100101);
        let delta = ((word << 6) as i32 >> 4) as i128;
        i128::from(caller) + delta
    };
    assert_eq!(target, i128::from(alias));
}

#[test]
fn unresolved_aliases_rebuild_strings_and_later_link_to_real_calls_and_pointers() {
    for (arch, leaf, call) in [("x86_64", "retq", "callq"), ("arm64", "ret", "bl")] {
        let root = tools::directory(&format!("aliases-{arch}"));
        let triple = format!("{arch}-apple-macos11");
        let prefix = ".build_version macos,11,0\n.subsections_via_symbols\n";
        let aliases = tools::assemble(
            &root,
            &triple,
            "aliases",
            &format!("{prefix}.globl _alias\n_alias=_target\n"),
        );
        let caller = tools::assemble(
            &root,
            &triple,
            "caller",
            &format!(
                "{prefix}.text\n.globl _caller\n_caller:\n{call} _alias\n{leaf}\n.data\n.globl _pointer\n_pointer:\n.quad _alias\n"
            ),
        );
        let provider = tools::assemble(
            &root,
            &triple,
            "provider",
            &format!("{prefix}.text\n.globl _target\n_target:\nnop\n{leaf}\n"),
        );
        let target = TargetConfig::from_object(&aliases).unwrap();
        // 原生输入先独立链接，确认oracle实际解析别名，而非只接受对象目录。
        validate_image(
            &tools::linked(
                &root,
                arch,
                "native",
                &["aliases.o", "caller.o", "provider.o"],
            ),
            arch,
        );
        for reversed in [false, true] {
            let pair = if reversed {
                [&caller, &aliases]
            } else {
                [&aliases, &caller]
            };
            let mut partial = compose_objects(&target, &[pair[0], pair[1]]).unwrap();
            for generation in 0..2 {
                assert_eq!(
                    alias_names(&partial),
                    vec![("_alias".into(), "_target".into())]
                );
                let name = format!("partial-{reversed}-{generation}.o");
                std::fs::write(root.join(&name), &partial).unwrap();
                validate_image(
                    &tools::linked(
                        &root,
                        arch,
                        &format!("late-{reversed}-{generation}"),
                        &[&name, "provider.o"],
                    ),
                    arch,
                );
                let mut known = compose_objects(&target, &[&partial, &provider]).unwrap();
                for round in 0..2 {
                    assert!(alias_names(&known).is_empty());
                    let file = object::File::parse(known.as_slice()).unwrap();
                    assert_eq!(
                        tools::address(&file, "_alias"),
                        tools::address(&file, "_target")
                    );
                    let name = format!("known-{reversed}-{generation}-{round}.o");
                    std::fs::write(root.join(&name), &known).unwrap();
                    validate_image(
                        &tools::linked(
                            &root,
                            arch,
                            &format!("known-{reversed}-{generation}-{round}"),
                            &[&name],
                        ),
                        arch,
                    );
                    known = compose_objects(&target, &[&known]).unwrap();
                }
                partial = compose_objects(&target, &[&partial]).unwrap();
            }
        }
    }
}

#[test]
fn alias_chains_and_weak_target_replacement_share_one_final_definition() {
    for (arch, leaf) in [("x86_64", "retq"), ("arm64", "ret")] {
        let root = tools::directory(&format!("alias-chain-{arch}"));
        let triple = format!("{arch}-apple-macos11");
        let prefix = ".build_version macos,11,0\n.subsections_via_symbols\n";
        let first = tools::assemble(
            &root,
            &triple,
            "first",
            &format!("{prefix}.globl _alias\n_alias=_target\n"),
        );
        let second = tools::assemble(
            &root,
            &triple,
            "second",
            &format!("{prefix}.globl _outer\n_outer=_alias\n"),
        );
        let weak = tools::assemble(
            &root,
            &triple,
            "weak",
            &format!(
                "{prefix}.text\n.globl _target\n.weak_definition _target\n_target:\nnop\n{leaf}\n"
            ),
        );
        let strong = tools::assemble(
            &root,
            &triple,
            "strong",
            &format!("{prefix}.text\n.globl _target\n_target:\n{leaf}\n"),
        );
        let target = TargetConfig::from_object(&first).unwrap();
        for inputs in [
            [&first, &second, &weak, &strong],
            [&strong, &weak, &second, &first],
        ] {
            let mut output = compose_objects(&target, &inputs.map(Vec::as_slice)).unwrap();
            for _ in 0..2 {
                assert!(alias_names(&output).is_empty());
                let file = object::File::parse(output.as_slice()).unwrap();
                let target = tools::address(&file, "_target");
                assert_eq!(tools::address(&file, "_alias"), target);
                assert_eq!(tools::address(&file, "_outer"), target);
                let width = if arch == "x86_64" { 1 } else { 4 };
                assert_eq!(
                    tools::bytes_at(&file, target, width),
                    if arch == "x86_64" {
                        &[0xc3][..]
                    } else {
                        &[0xc0, 0x03, 0x5f, 0xd6][..]
                    }
                );
                output = compose_objects(&TargetConfig::from_object(&output).unwrap(), &[&output])
                    .unwrap();
            }
        }
    }
}

#[test]
fn alias_duplicates_and_strong_definition_collisions_fail_in_both_input_orders() {
    let root = tools::directory("alias-duplicates");
    let prefix = ".build_version macos,11,0\n.subsections_via_symbols\n";
    let alias = tools::assemble(
        &root,
        "x86_64-apple-macos11",
        "alias",
        &format!("{prefix}.globl _alias\n_alias=_target\n"),
    );
    let direct = tools::assemble(
        &root,
        "x86_64-apple-macos11",
        "direct",
        &format!("{prefix}.text\n.globl _alias\n_alias: retq\n"),
    );
    let target = TargetConfig::from_object(&alias).unwrap();
    for other in [&alias, &direct] {
        let before = other.clone();
        for pair in [[&alias, other], [other, &alias]] {
            assert!(
                compose_objects(&target, &pair.map(Vec::as_slice))
                    .unwrap_err()
                    .to_string()
                    .contains("duplicate Mach-O definition")
            );
        }
        assert_eq!(other, &before);
    }
}

#[test]
fn deferred_alias_chains_link_after_either_input_order_and_second_composition() {
    for (arch, leaf) in [("x86_64", "retq"), ("arm64", "ret")] {
        let root = tools::directory(&format!("alias-deferred-{arch}"));
        let triple = format!("{arch}-apple-macos11");
        let prefix = ".build_version macos,11,0\n.subsections_via_symbols\n";
        let inner = tools::assemble(
            &root,
            &triple,
            "inner",
            &format!("{prefix}.globl _alias\n_alias=_target\n"),
        );
        let outer = tools::assemble(
            &root,
            &triple,
            "outer",
            &format!("{prefix}.globl _outer\n_outer=_alias\n"),
        );
        tools::assemble(
            &root,
            &triple,
            "provider",
            &format!(
                "{prefix}.text\n.globl _target\n_target:\n{leaf}\n.globl _caller\n_caller:\n{leaf}\n"
            ),
        );
        let target = TargetConfig::from_object(&inner).unwrap();
        for reversed in [false, true] {
            let pair = if reversed {
                [&outer, &inner]
            } else {
                [&inner, &outer]
            };
            let mut bytes = compose_objects(&target, &pair.map(Vec::as_slice)).unwrap();
            for generation in 0..2 {
                assert_eq!(
                    alias_names(&bytes),
                    vec![
                        ("_alias".into(), "_target".into()),
                        ("_outer".into(), "_alias".into())
                    ]
                );
                let name = format!("deferred-{reversed}-{generation}.o");
                std::fs::write(root.join(&name), &bytes).unwrap();
                let image = tools::linked(
                    &root,
                    arch,
                    &format!("deferred-{reversed}-{generation}"),
                    &[&name, "provider.o"],
                );
                let file = object::File::parse(image.as_slice()).unwrap();
                let address = tools::address(&file, "_target");
                assert_eq!(tools::address(&file, "_alias"), address);
                assert_eq!(tools::address(&file, "_outer"), address);
                bytes = compose_objects(&target, &[&bytes]).unwrap();
            }
        }
    }
}

fn nlist_flags<M: MachHeader>(file: &MachOFile<'_, M>, name: &str) -> (u8, u16) {
    let endian = file.endian();
    let table = file.macho_symbol_table();
    let raw = table
        .iter()
        .map(|raw| object::write::macho::Nlist::from_raw(endian, raw))
        .find(|raw| table.strings().get(raw.n_strx) == Ok(name.as_bytes()))
        .unwrap();
    (raw.n_type.0, raw.n_desc.0)
}

fn flags(bytes: &[u8], name: &str) -> (u8, u16) {
    match object::File::parse(bytes).unwrap() {
        object::File::MachO32(file) => nlist_flags(&file, name),
        object::File::MachO64(file) => nlist_flags(&file, name),
        _ => unreachable!(),
    }
}

#[test]
fn known_aliases_inherit_target_weakness_and_visibility_without_losing_reference_attributes() {
    for (arch, leaf) in [("x86_64", "retq"), ("arm64", "ret")] {
        let root = tools::directory(&format!("alias-flags-{arch}"));
        let triple = format!("{arch}-apple-macos11");
        let prefix = ".build_version macos,11,0\n.subsections_via_symbols\n";
        for hidden in [false, true] {
            let aliases = tools::assemble(
                &root,
                &triple,
                &format!("aliases-{hidden}"),
                &format!(
                    "{prefix}.globl _alias\n{}\n_alias=_target\n",
                    if hidden { ".private_extern _alias" } else { "" }
                ),
            );
            // 独立对象阻止MC把同文件的外层别名提前折叠到_target，才能验证真实链属性。
            let outer = tools::assemble(
                &root,
                &triple,
                "outer",
                &format!("{prefix}.globl _outer\n_outer=_alias\n"),
            );
            let provider = tools::assemble(
                &root,
                &triple,
                "provider",
                &format!(
                    "{prefix}.text\n.globl _target\n.weak_definition _target\n.no_dead_strip _target\n_target:\n{leaf}\n.globl _caller\n_caller:\n{leaf}\n"
                ),
            );
            let target = TargetConfig::from_object(&aliases).unwrap();
            let mut output = compose_objects(&target, &[&aliases, &outer, &provider]).unwrap();
            for _ in 0..2 {
                let (kind, description) = flags(&output, "_alias");
                assert_eq!(
                    kind & macho::N_PEXT.0,
                    if hidden { macho::N_PEXT.0 } else { 0 }
                );
                assert_ne!(description & macho::N_WEAK_DEF.0, 0);
                assert_ne!(description & macho::N_NO_DEAD_STRIP.0, 0);
                assert_eq!(flags(&output, "_target").1, description);
                let (outer, outer_description) = flags(&output, "_outer");
                assert_eq!(outer & macho::N_PEXT.0, kind & macho::N_PEXT.0);
                assert_eq!(outer_description, description);
                output = compose_objects(&target, &[&output]).unwrap();
            }
        }
    }
}

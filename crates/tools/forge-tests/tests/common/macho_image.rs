//! 这是可平移的 Mach-O 纯代码夹具，不是 dyld 实现，也不冒充原生 macOS。
use super::{Image, run};
use object::{Object, ObjectSection, ObjectSymbol};
use std::path::Path;

pub(super) fn link(directory: &Path, target: &forge_object::TargetConfig) -> (Image, usize) {
    use object::macho::*;
    assert_eq!(target.architecture(), object::Architecture::Aarch64);
    let platform = target.macho_attributes().unwrap().build_version.unwrap();
    assert_eq!(platform.platform, PLATFORM_MACOS);
    let minimum = platform.minos.to_string();
    let sdk = platform.sdk.to_string();
    // BL/B 在整段平移时位移不变。拒绝页相对、绝对地址、GOT 等需要额外装载约束的输入。
    for name in ["native.o", "forge.o"] {
        let raw = std::fs::read(directory.join(name)).unwrap();
        let file = object::File::parse(raw.as_slice()).unwrap();
        let text = file.section_by_name("__text").expect("缺少 Mach-O 指令段");
        for (_, relocation) in text.relocations() {
            assert!(
                matches!(
                    relocation.flags(),
                    object::RelocationFlags::MachO {
                        r_type: ARM64_RELOC_BRANCH26,
                        r_pcrel: true,
                        r_length: 2
                    }
                ),
                "不满足平移条件：{name} {relocation:?}"
            );
        }
    }
    std::fs::write(directory.join("order.txt"), "_entry\n").unwrap();
    run(
        directory,
        "ld64.lld",
        &[
            "-arch",
            "arm64",
            "-platform_version",
            "macos",
            &minimum,
            &sdk,
            "-order_file",
            "order.txt",
            "-no_fixup_chains",
            "-no_adhoc_codesign",
            "-e",
            "_entry",
            "native.o",
            "forge.o",
            "-o",
            "image.macho",
        ],
    );
    run(directory, "llvm-objdump", &["-dr", "image.macho"]);
    let raw = std::fs::read(directory.join("image.macho")).unwrap();
    let object::File::MachO64(file) = object::File::parse(raw.as_slice()).unwrap() else {
        panic!("非 Mach-O64 交付物")
    };
    assert_eq!(file.architecture(), target.architecture());
    assert_eq!(file.kind(), object::ObjectKind::Executable);
    let section = file.section_by_name("__text").unwrap();
    assert_eq!(section.segment_name().unwrap(), Some("__TEXT"));
    assert!(
        file.sections()
            .all(|s| s.index() == section.index() || s.size() == 0),
        "不能遗漏非空段"
    );
    let sym = |name: &str| {
        let symbol = file
            .symbols()
            .find(|sym| sym.name() == Ok(name))
            .expect(name);
        assert_eq!(symbol.section_index(), Some(section.index()));
        usize::try_from(symbol.address().checked_sub(section.address()).unwrap()).unwrap()
    };
    let mut commands = file.macho_load_commands().unwrap();
    let mut entry_offset = None;
    while let Some(command) = commands.next().unwrap() {
        assert_ne!(command.cmd(), LC_DYLD_CHAINED_FIXUPS);
        if let Some(info) = command.dyld_info().unwrap() {
            for size in [
                info.rebase_size,
                info.bind_size,
                info.weak_bind_size,
                info.lazy_bind_size,
            ] {
                assert_eq!(size.get(file.endian()), 0, "客体不提供 dyld 绑定或重定位");
            }
        }
        if let Some(entry) = command.entry_point().unwrap() {
            assert!(
                entry_offset
                    .replace(entry.entryoff.get(file.endian()))
                    .is_none()
            );
        }
    }
    let entry = sym("_entry");
    assert_eq!(entry, 0);
    assert_eq!(entry_offset, Some(section.file_range().unwrap().0));
    let alignment = u32::try_from(section.align()).unwrap();
    assert!(alignment.is_power_of_two());
    let bytes = section.data().unwrap().to_vec();
    std::fs::write(directory.join("image.bin"), &bytes).unwrap();
    (
        Image {
            bytes,
            entry,
            alignment,
            directory: directory.to_owned(),
        },
        sym("_forge"),
    )
}

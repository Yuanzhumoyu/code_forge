//! 独立 LLVM 链接器验证最终字段；填充字节只用于对象布局，不声明目标机器执行。
use forge_abi_model::{LinkEncoding, LinkFormat, LinkReloc, LinkRelocTable};
use forge_codegen::{CompiledFunction, RelocKind, Relocation, SymbolRef};
use forge_object::{ObjectWriter, TargetConfig};
use forge_test_model::tools::llvm as tool;
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use object::{Architecture, BinaryFormat, Endianness, Object, ObjectSection, ObjectSymbol};
use std::path::Path;
use std::process::Command;
#[path = "common/target.rs"]
mod target_fixture;

struct Target {
    name: &'static str,
    format: BinaryFormat,
    arch: Architecture,
    endian: Endianness,
    width: u32,
    linker: &'static str,
    args: &'static [&'static str],
    native: Option<(u32, u32)>,
}

const ELF: &[Target] = &[
    Target {
        name: "elf32-le",
        format: BinaryFormat::Elf,
        arch: Architecture::I386,
        endian: Endianness::Little,
        width: 4,
        linker: "ld.lld",
        args: &["-m", "elf_i386"],
        native: None,
    },
    Target {
        name: "elf64-le",
        format: BinaryFormat::Elf,
        arch: Architecture::X86_64,
        endian: Endianness::Little,
        width: 8,
        linker: "ld.lld",
        args: &["-m", "elf_x86_64"],
        native: None,
    },
    Target {
        name: "elf32-be",
        format: BinaryFormat::Elf,
        arch: Architecture::PowerPc,
        endian: Endianness::Big,
        width: 4,
        linker: "ld.lld",
        args: &["-m", "elf32ppc"],
        native: Some((object::elf::R_PPC_REL32.0, object::elf::R_PPC_ADDR32.0)),
    },
];

const COFF: &[Target] = &[
    Target {
        name: "coff32",
        format: BinaryFormat::Coff,
        arch: Architecture::I386,
        endian: Endianness::Little,
        width: 4,
        linker: "lld-link",
        args: &["/machine:x86", "/base:0x400000"],
        native: None,
    },
    Target {
        name: "coff64",
        format: BinaryFormat::Coff,
        arch: Architecture::X86_64,
        endian: Endianness::Little,
        width: 8,
        linker: "lld-link",
        args: &["/machine:x64", "/base:0x140000000"],
        native: None,
    },
];

const MACHO: &[Target] = &[Target {
    name: "macho64",
    format: BinaryFormat::MachO,
    arch: Architecture::X86_64,
    endian: Endianness::Little,
    width: 8,
    linker: "ld64.lld",
    args: &[
        "-arch",
        "x86_64",
        "-platform_version",
        "macos",
        "11.0",
        "11.0",
    ],
    native: None,
}];

fn run(directory: &Path, name: &str, args: &[&str], log: &str) {
    let output = Command::new(tool(name))
        .args(args)
        .current_dir(directory)
        .output()
        .unwrap_or_else(|error| panic!("independent object oracle requires {name}: {error}"));
    std::fs::write(
        directory.join(log),
        format!(
            "{name} {args:?}\nstatus: {}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        ),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn body(target: &TargetConfig, code: Vec<u8>) -> CompiledFunction {
    CompiledFunction {
        target: target_fixture::target(target),
        alignment: 16,
        code_size: code.len(),
        code,
        relocations: vec![],
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    }
}

fn fixture(target: &Target, addend: i64, named: bool) -> (Vec<u8>, Vec<u8>) {
    let config = TargetConfig::new(target.format, target.arch, target.endian).unwrap();
    let endian = if target.endian == Endianness::Little {
        forge_ir::Endianness::Little
    } else {
        forge_ir::Endianness::Big
    };
    let mut writer = ObjectWriter::new(&config).unwrap();
    if let Some((relative, absolute)) = target.native {
        // 此对象编码器没有通用 PowerPC REL32 映射；外部后端提供自己的格式数据。
        writer = writer.with_link_table(LinkRelocTable::new(
            [("relative", relative), ("absolute", absolute)]
                .into_iter()
                .map(|(name, rtype)| LinkReloc {
                    format: LinkFormat::Elf,
                    name: if named {
                        format!("external.{name}")
                    } else {
                        name.into()
                    },
                    encoding: LinkEncoding::Native {
                        rtype,
                        clear_bits: vec![forge_abi_model::LinkBitRange {
                            start: 0,
                            width: 32,
                        }],
                    },
                })
                .collect(),
        ));
    } else if named {
        writer = writer.with_link_table(LinkRelocTable::new(vec![LinkReloc {
            format: match target.format {
                BinaryFormat::Elf => LinkFormat::Elf,
                BinaryFormat::Coff => LinkFormat::Coff,
                BinaryFormat::MachO => LinkFormat::MachO,
                _ => unreachable!(),
            },
            name: "external.integer".into(),
            encoding: LinkEncoding::Integer {},
        }]));
    }
    writer
        .add_function("prefix", &body(&config, vec![0xa7; 13]))
        .unwrap();
    let mut caller = body(&config, vec![0xa5; 40]);
    caller.relocations = [
        (
            3,
            RelocKind::relative(4, -4),
            SymbolRef::named("destination"),
        ),
        (
            11,
            RelocKind::absolute(target.width),
            SymbolRef::named("payload"),
        ),
        (
            24,
            RelocKind::absolute(target.width),
            SymbolRef::CodeOffset(27),
        ),
    ]
    .into_iter()
    .map(|(offset, kind, symbol)| Relocation {
        offset,
        kind,
        endian,
        reloc: if target.native.is_some() {
            let name = if kind.is_relative() {
                "relative"
            } else {
                "absolute"
            };
            if named {
                format!("external.{name}").into()
            } else {
                name.into()
            }
        } else if named {
            "external.integer".into()
        } else {
            Default::default()
        },
        symbol,
        addend,
    })
    .collect();
    writer.add_function("caller", &caller).unwrap();
    writer
        .add_function("destination", &body(&config, vec![0xb7; 7]))
        .unwrap();
    writer.add_data("payload", &[0xc7; 32], 16).unwrap();
    (writer.write_to_vec().unwrap(), caller.code)
}

fn address(file: &object::File<'_>, name: &str) -> u64 {
    if let Some(symbol) = file.symbols().find(|symbol| {
        symbol.is_definition()
            && symbol
                .name()
                .is_ok_and(|s| s.trim_start_matches('_') == name)
    }) {
        return symbol.address();
    }
    // PE 链接映像通常不保留 COFF 符号表；独立导出表提供最终虚拟地址。
    for export in file.exports().unwrap() {
        let export = export.unwrap();
        if let object::NameOrOrdinal::Name(bytes) = export.name()
            && std::str::from_utf8(bytes).is_ok_and(|s| s.trim_start_matches('_') == name)
            && let object::ExportTarget::Address { address } = export.target()
        {
            return address;
        }
    }
    panic!("linked image has no symbol {name}");
}

fn check(target: &Target, addend: i64, named: bool, directory: &Path) {
    std::fs::create_dir(directory).unwrap();
    let (bytes, original) = fixture(target, addend, named);
    std::fs::write(directory.join("input.o"), bytes).unwrap();
    run(directory, target.linker, &["--version"], "identity.log");
    let mut args = target.args.to_vec();
    match target.format {
        BinaryFormat::Elf => args.extend([
            "--no-relax",
            "-Ttext=0x10000",
            "-Tdata=0x80000",
            "-e",
            "caller",
            "input.o",
            "-o",
            "image",
        ]),
        BinaryFormat::Coff => args.extend([
            "/entry:caller",
            "/subsystem:console",
            "/nodefaultlib",
            "/fixed",
            "/safeseh:no",
            "/export:caller",
            "/export:destination",
            "/export:payload,data",
            "/out:image",
            "input.o",
        ]),
        BinaryFormat::MachO => args.extend([
            "-e", "_caller", "-no_pie", "-no_uuid", "input.o", "-o", "image",
        ]),
        _ => unreachable!(),
    }
    run(directory, target.linker, &args, "link.log");
    let dump_args: &[&str] = if target.format == BinaryFormat::MachO {
        &["--macho", "--private-headers", "--full-contents", "image"]
    } else {
        &["--all-headers", "--full-contents", "image"]
    };
    run(directory, "llvm-objdump", dump_args, "image.log");
    let image = std::fs::read(directory.join("image")).unwrap();
    let file = object::File::parse(image.as_slice()).unwrap();
    assert_eq!(file.architecture(), target.arch);
    assert_eq!(file.endianness(), target.endian);
    let start = address(&file, "caller");
    let destination = address(&file, "destination");
    let payload = address(&file, "payload");
    let section = file
        .sections()
        .find(|section| section.address() <= start && start - section.address() < section.size())
        .unwrap();
    let offset = usize::try_from(start - section.address()).unwrap();
    let linked = &section.data().unwrap()[offset..offset + original.len()];
    for (offset, width, expected) in [
        (
            3,
            4,
            i128::from(destination) + i128::from(addend) - i128::from(start + 3) - 4,
        ),
        (11, target.width, i128::from(payload) + i128::from(addend)),
        (
            24,
            target.width,
            i128::from(start + 27) + i128::from(addend),
        ),
    ] {
        let encoded = if target.endian == Endianness::Little {
            expected.to_le_bytes()
        } else {
            expected.to_be_bytes()
        };
        let encoded = if target.endian == Endianness::Little {
            &encoded[..width as usize]
        } else {
            &encoded[16 - width as usize..]
        };
        assert_eq!(
            &linked[offset..offset + width as usize],
            encoded,
            "{}/addend={addend}/named={named}/field={offset}",
            target.name
        );
    }
    for (index, byte) in original.iter().enumerate() {
        if !(3..7).contains(&index)
            && !(11..11 + target.width as usize).contains(&index)
            && !(24..24 + target.width as usize).contains(&index)
        {
            assert_eq!(linked[index], *byte, "non-relocation byte {index}");
        }
    }
}

fn matrix(name: &str, targets: &[Target]) {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/tmp/object-linker-oracle")
        .join(format!("{}-{nonce}-{name}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut cases = Vec::new();
    for target in targets {
        for addend in [-7, 0, 19] {
            for named in [false, true] {
                let case = format!("{}/{addend}/{named}", target.name);
                check(target, addend, named, &root.join(case.replace('/', "-")));
                cases.push(CaseResult {
                    name: case,
                    outcome: Outcome::Compiled,
                });
            }
        }
    }
    eprintln!(
        "{}",
        MatrixReport::new(name, cases)
            .unwrap()
            .event_line()
            .unwrap()
    );
}

#[test]
fn elf_linker_fields_match_independent_address_math() {
    matrix("object_link_elf", ELF);
}

#[test]
fn coff_linker_fields_match_independent_address_math() {
    matrix("object_link_coff", COFF);
}

#[test]
fn macho_linker_fields_match_independent_address_math() {
    matrix("object_link_macho", MACHO);
}

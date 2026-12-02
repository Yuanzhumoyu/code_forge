//! 锚点记录必须引用源字段位置；LLVM 独立链接验证 ELF32/64 的真实配对语义。
use forge_abi_model::{LinkBitRange, LinkEncoding, LinkFormat, LinkReloc, LinkRelocTable};
use forge_codegen::{CompiledFunction, RelocKind, Relocation, SymbolRef};
use forge_object::{ObjectWriter, TargetConfig};
use object::{Architecture, BinaryFormat, Endianness, Object, ObjectSection, ObjectSymbol};
use std::path::Path;
use std::process::Command;
#[path = "common/target.rs"]
mod target_fixture;

fn table(distance: i64) -> LinkRelocTable {
    LinkRelocTable::new(vec![
        LinkReloc {
            format: LinkFormat::Elf,
            name: "lower".into(),
            encoding: LinkEncoding::Anchored {
                rtype: 24,
                clear_bits: vec![LinkBitRange {
                    start: 20,
                    width: 12,
                }],
                anchor: "upper".into(),
                offset: distance,
            },
        },
        LinkReloc {
            format: LinkFormat::Elf,
            name: "upper".into(),
            encoding: LinkEncoding::Native {
                rtype: 23,
                clear_bits: vec![LinkBitRange {
                    start: 12,
                    width: 20,
                }],
            },
        },
    ])
}

fn body(config: &TargetConfig, code: Vec<u8>) -> CompiledFunction {
    CompiledFunction {
        target: target_fixture::target(config),
        alignment: 16,
        code_size: code.len(),
        code,
        relocations: vec![],
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    }
}

fn pair(config: &TargetConfig, addend: i64, endian: forge_ir::Endianness) -> CompiledFunction {
    let code = [0xffff_f517u32, 0xfff5_0513, 0x0000_8067]
        .into_iter()
        .flat_map(|word| {
            if endian == forge_ir::Endianness::Little {
                word.to_le_bytes()
            } else {
                word.to_be_bytes()
            }
        })
        .collect();
    let mut function = body(config, code);
    // 故意先放低位记录；记录顺序与指令偏移不是同一个概念。
    function.relocations = [(4, "lower", 4), (0, "upper", 0)]
        .into_iter()
        .map(|(offset, name, adjustment)| Relocation {
            offset,
            kind: RelocKind::relative(4, adjustment),
            endian,
            reloc: name.into(),
            symbol: SymbolRef::named("payload"),
            addend,
        })
        .collect();
    function
}

fn fixture(config: &TargetConfig, addend: i64, endian: forge_ir::Endianness) -> Vec<u8> {
    let mut writer = ObjectWriter::new(config)
        .unwrap()
        .with_link_table(table(-4));
    writer
        .add_function("prefix", &body(config, vec![0; 16]))
        .unwrap();
    writer
        .add_function("entry", &pair(config, addend, endian))
        .unwrap();
    writer.add_rodata("payload", &[0; 8], 4).unwrap();
    writer.write_to_vec().unwrap()
}

#[test]
fn anchor_is_local_source_position_and_preserves_addend_and_field_endian() {
    for arch in [Architecture::Riscv32, Architecture::Riscv64] {
        let config = TargetConfig::new(BinaryFormat::Elf, arch, Endianness::Little).unwrap();
        for endian in [forge_ir::Endianness::Little, forge_ir::Endianness::Big] {
            let bytes = fixture(&config, -2049, endian);
            let file = object::File::parse(bytes.as_slice()).unwrap();
            let text = file.section_by_name(".text").unwrap();
            let records: Vec<_> = text.relocations().collect();
            assert_eq!(records.len(), 2);
            let low = records.iter().find(|(offset, _)| *offset == 20).unwrap();
            assert_eq!(
                low.1.flags(),
                object::RelocationFlags::Elf {
                    r_type: object::elf::R_RISCV_PCREL_LO12_I
                }
            );
            assert_eq!(low.1.addend(), 0);
            let object::RelocationTarget::Symbol(index) = low.1.target() else {
                panic!("anchor must be a symbol");
            };
            let symbol = file.symbol_by_index(index).unwrap();
            assert!(symbol.is_local());
            assert_eq!(symbol.section_index(), Some(text.index()));
            assert_eq!(symbol.address(), 16);
            let high = records.iter().find(|(offset, _)| *offset == 16).unwrap();
            assert_eq!(high.1.addend(), -2049);
            let object::RelocationTarget::Symbol(index) = high.1.target() else {
                panic!("source must retain target");
            };
            assert_eq!(
                file.symbol_by_index(index).unwrap().name().unwrap(),
                "payload"
            );
            let decode = |bytes: &[u8]| {
                if endian == forge_ir::Endianness::Little {
                    u32::from_le_bytes(bytes.try_into().unwrap())
                } else {
                    u32::from_be_bytes(bytes.try_into().unwrap())
                }
            };
            let code = text.data().unwrap();
            assert_eq!(decode(&code[16..20]), 0x0000_0517);
            assert_eq!(decode(&code[20..24]), 0x0005_0513);
            assert_eq!(decode(&code[24..28]), 0x0000_8067);
        }
    }
}

#[test]
fn invalid_pairing_is_rejected_before_publishing_any_function_bytes() {
    let config =
        TargetConfig::new(BinaryFormat::Elf, Architecture::Riscv32, Endianness::Little).unwrap();
    for failure in 0..9 {
        let mut function = pair(&config, 7, forge_ir::Endianness::Little);
        match failure {
            0 => {
                function.relocations.pop();
            }
            1 => function.relocations[1].reloc = "lower".into(),
            2 => function.relocations[1].offset = 1,
            3 => function.relocations[1].symbol = SymbolRef::named("other"),
            4 => function.relocations[1].endian = forge_ir::Endianness::Big,
            5 => function.relocations[0].addend += 1,
            6 => function.relocations[0].kind = RelocKind::relative(4, 0),
            7 => function.relocations[1].kind = RelocKind::absolute(4),
            8 => function.relocations.push(function.relocations[1].clone()),
            _ => unreachable!(),
        }
        let mut writer = ObjectWriter::new(&config)
            .unwrap()
            .with_link_table(table(-4));
        assert!(
            writer.add_function("entry", &function).is_err(),
            "case {failure}"
        );
        // 验证失败后同名能直接重试，字节和符号均没有提前发布。
        writer
            .add_function("entry", &body(&config, vec![0x13, 0, 0, 0]))
            .unwrap();
        let bytes = writer.write_to_vec().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(
            file.section_by_name(".text").unwrap().data().unwrap(),
            [0x13, 0, 0, 0]
        );
        assert_eq!(
            file.symbols().filter(|s| s.name() == Ok("entry")).count(),
            1
        );
    }
    // 向前锚点和不同字段位置由声明表达，不维护 ISA 名称或固定四字节分支。
    let mut function = pair(&config, 7, forge_ir::Endianness::Little);
    function.relocations[0].offset = 0;
    function.relocations[0].kind = RelocKind::relative(4, -4);
    function.relocations[1].offset = 4;
    let mut writer = ObjectWriter::new(&config)
        .unwrap()
        .with_link_table(table(4));
    writer.add_function("forward", &function).unwrap();
}

fn run(directory: &Path, tool: &str, args: &[&str], name: &str) {
    let output = Command::new(forge_test_model::tools::llvm(tool))
        .args(args)
        .current_dir(directory)
        .output()
        .unwrap();
    std::fs::write(
        directory.join(name),
        format!(
            "{tool} {args:?}\n{}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn elf32_and_elf64_anchor_linking_matches_llvm_assembly() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/tmp/object-anchor-oracle")
        .join(format!("{}-{nonce}", std::process::id()));
    for (arch, triple) in [
        (Architecture::Riscv32, "riscv32-unknown-linux-gnu"),
        (Architecture::Riscv64, "riscv64-unknown-linux-gnu"),
    ] {
        for addend in [-8193, -2049, -1, 0, 2048, 4097] {
            let directory = root.join(format!("{triple}-{addend}"));
            std::fs::create_dir_all(&directory).unwrap();
            let config = TargetConfig::new(BinaryFormat::Elf, arch, Endianness::Little).unwrap();
            std::fs::write(
                directory.join("forge.o"),
                fixture(&config, addend, forge_ir::Endianness::Little),
            )
            .unwrap();
            std::fs::write(directory.join("llvm.s"), format!(".option norvc\n.option norelax\n.text\n.zero 16\n.globl entry\nentry:\n.Lanchor:\nauipc a0, %pcrel_hi(payload + {addend})\naddi a0, a0, %pcrel_lo(.Lanchor)\nret\n.section .rodata\n.globl payload\npayload: .zero 8\n")).unwrap();
            std::fs::write(directory.join("layout.ld"), "ENTRY(entry) SECTIONS { . = 0x10000; .text : { *(.text) } . = 0x12800; .rodata : { *(.rodata) } }").unwrap();
            run(
                &directory,
                "clang",
                &["-target", triple, "-c", "llvm.s", "-o", "llvm.o"],
                "compile.log",
            );
            for source in ["forge", "llvm"] {
                run(
                    &directory,
                    "ld.lld",
                    &[
                        "--no-relax",
                        "-T",
                        "layout.ld",
                        &format!("{source}.o"),
                        "-o",
                        &format!("{source}.elf"),
                    ],
                    &format!("{source}-link.log"),
                );
            }
            let read = |name: &str| {
                let bytes = std::fs::read(directory.join(name)).unwrap();
                object::File::parse(bytes.as_slice())
                    .unwrap()
                    .section_by_name(".text")
                    .unwrap()
                    .data()
                    .unwrap()
                    .to_vec()
            };
            let linked = read("forge.elf");
            assert_eq!(linked, read("llvm.elf"), "{triple}/{addend}");
            // 同时直接核对地址数学，避免两个对象碰巧引用同一错误位置。
            let delta = 0x12800i64 + addend - 0x10010;
            let upper = ((delta + 0x800) >> 12) as u32 & 0xfffff;
            let lower = delta as u32 & 0xfff;
            assert_eq!(
                u32::from_le_bytes(linked[16..20].try_into().unwrap()),
                0x517 | upper << 12
            );
            assert_eq!(
                u32::from_le_bytes(linked[20..24].try_into().unwrap()),
                0x50513 | lower << 20
            );
        }
    }
    eprintln!(
        "LLVM anchor oracle: 12 linked ELF32/ELF64 cases; {}",
        root.display()
    );
}

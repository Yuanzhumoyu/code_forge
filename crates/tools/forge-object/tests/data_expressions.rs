//! 以对象 reader、IR 求值器和独立链接器验证结构化初值，不依赖源文本重解析。
use forge_ir::util::big::Big;
use forge_ir::{
    DataBinaryOp as Op, DataExpression as Expr, DataExpressionKind as Kind, DataRelocation,
};
use forge_object::target::{Architecture, BinaryFormat, Endianness};
use forge_object::{ObjectWriter, TargetConfig};
use object::{Object, ObjectSection, ObjectSymbol};

fn symbol(bits: u32, name: &str) -> Expr {
    Expr {
        bits,
        kind: Kind::Symbol {
            name: name.into(),
            addr_space: 0,
        },
    }
}
fn binary(op: Op, lhs: Expr, rhs: Expr) -> Expr {
    assert_eq!(lhs.bits, rhs.bits);
    Expr {
        bits: lhs.bits,
        kind: Kind::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        },
    }
}
fn resize(bits: u32, value: Expr, signed: bool) -> Expr {
    Expr {
        bits,
        kind: Kind::Resize {
            value: Box::new(value),
            signed,
        },
    }
}
fn config(format: BinaryFormat, arch: Architecture, endian: Endianness) -> TargetConfig {
    TargetConfig::new(format, arch, endian).unwrap()
}

#[test]
fn arbitrary_width_constants_and_symbol_cancellation_preserve_bit_patterns() {
    for endian in [Endianness::Little, Endianness::Big] {
        let target = config(BinaryFormat::Elf, Architecture::PowerPc, endian);
        let expr = binary(
            Op::Add,
            binary(Op::Sub, symbol(257, "unneeded"), symbol(257, "unneeded")),
            binary(Op::UDiv, Expr::integer(257, 4), Expr::integer(257, 0)),
        );
        let mut writer = ObjectWriter::new(&target).unwrap();
        writer
            .add_data_with_relocs(
                "value",
                &[0xA7; 35],
                &[DataRelocation {
                    offset: 1,
                    value: expr,
                }],
                1,
            )
            .unwrap();
        let bytes = writer.write_to_vec().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let section = file.section_by_name(".data").unwrap();
        assert_eq!(section.relocations().count(), 0);
        assert!(file.symbols().all(|s| s.name() != Ok("unneeded")));
        let data = section.data().unwrap();
        assert_eq!((data[0], data[34]), (0xA7, 0xA7));
        let mut field = vec![0xff; 33];
        field[32] = 1;
        if endian == Endianness::Big {
            field.reverse();
        }
        assert_eq!(&data[1..34], field);
    }
}

#[test]
fn relative_data_uses_the_field_address_not_the_definition_start() {
    for (format, arch, endian) in [
        (BinaryFormat::Coff, Architecture::I386, Endianness::Little),
        (BinaryFormat::Coff, Architecture::X86_64, Endianness::Little),
        (BinaryFormat::Elf, Architecture::I386, Endianness::Little),
        (BinaryFormat::Elf, Architecture::S390x, Endianness::Big),
    ] {
        let target = config(format, arch, endian);
        let expr = binary(
            Op::Add,
            binary(Op::Sub, symbol(32, "external"), symbol(32, "table")),
            Expr::integer(32, -9),
        );
        let mut writer = ObjectWriter::new(&target).unwrap();
        writer.add_data("prefix", &[0x55; 13], 1).unwrap();
        writer
            .add_data_with_relocs(
                "table",
                &[0xA7; 11],
                &[DataRelocation {
                    offset: 3,
                    value: expr.clone(),
                }],
                4,
            )
            .unwrap();
        let bytes = writer.write_to_vec().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let table = file
            .symbols()
            .find(|s| s.name().is_ok_and(|n| n.trim_start_matches('_') == "table"))
            .unwrap();
        let section = file
            .section_by_index(table.section_index().unwrap())
            .unwrap();
        let (offset, reloc) = section.relocations().next().unwrap();
        assert_eq!(offset, table.address() + 3);
        assert_eq!(reloc.kind(), object::RelocationKind::Relative);
        let field: [u8; 4] = section.data().unwrap()[offset as usize..offset as usize + 4]
            .try_into()
            .unwrap();
        let implicit = if endian == Endianness::Little {
            i32::from_le_bytes(field)
        } else {
            i32::from_be_bytes(field)
        };
        let base = 0x2000 + table.address();
        let actual = 0x5000i64 - (base as i64 + 3) + reloc.addend() + i64::from(implicit);
        let expected = expr
            .evaluate(&|name, _| Ok(Big::from(if name == "table" { base } else { 0x5000 })))
            .unwrap();
        assert_eq!(Big::from(actual).truncate_to_bits(32), expected);
        assert_eq!(section.data().unwrap()[offset as usize - 1], 0xA7);
        assert_eq!(section.data().unwrap()[offset as usize + 4], 0xA7);
    }
}

#[test]
fn rejects_nonrepresentable_expressions_before_mutating_symbols_or_bytes() {
    let target = config(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
    let mut writer = ObjectWriter::new(&target).unwrap();
    writer.add_data("prefix", &[7], 1).unwrap();
    let before = writer.write_to_vec().unwrap();
    for expr in [
        resize(
            64,
            binary(Op::Add, symbol(8, "external"), Expr::integer(8, 1)),
            false,
        ),
        resize(64, symbol(32, "external"), true),
        binary(Op::Mul, symbol(64, "external"), symbol(64, "another")),
        binary(Op::Sub, symbol(64, "external"), symbol(64, "another")),
        symbol(24, "external"),
        Expr {
            bits: 64,
            kind: Kind::Unsupported("pointer authentication".into()),
        },
        Expr {
            bits: 64,
            kind: Kind::Symbol {
                name: "external".into(),
                addr_space: 1,
            },
        },
    ] {
        assert!(
            writer
                .add_data_with_relocs(
                    "bad",
                    &[0; 8],
                    &[DataRelocation {
                        offset: 0,
                        value: expr
                    }],
                    8
                )
                .is_err()
        );
        assert_eq!(writer.write_to_vec().unwrap(), before);
    }
    let overlap = [
        DataRelocation {
            offset: 0,
            value: symbol(32, "a"),
        },
        DataRelocation {
            offset: 2,
            value: symbol(32, "b"),
        },
    ];
    assert!(
        writer
            .add_data_with_relocs("bad", &[0; 8], &overlap, 1)
            .is_err()
    );
    assert_eq!(writer.write_to_vec().unwrap(), before);
    writer.add_data("bad", &[9], 1).unwrap();
}

#[test]
fn parsed_globals_keep_gep_addends_private_scope_and_allocation_padding() {
    for (endian_text, endian, arch) in [
        ("e", Endianness::Little, Architecture::I386),
        ("E", Endianness::Big, Architecture::PowerPc),
    ] {
        let module = forge_ir_llvm_parser::parse_module(&format!(
            r#"
            target datalayout = "{endian_text}-p:32:32-i24:32"
            @value = private global i24 9
            @table = constant [2 x ptr] [ptr @value, ptr getelementptr (i24, ptr @value, i32 3)]
        "#
        ))
        .unwrap();
        // 本用例只编译全局，不生成或执行 x86 指令；布局完全来自源模块。
        let compiled = forge_codegen::CompileSession::new(forge_codegen::x86::TargetMachine::new())
            .compile_module(&module)
            .unwrap();
        let mut writer = ObjectWriter::new(&config(BinaryFormat::Elf, arch, endian)).unwrap();
        let opposite = if endian == Endianness::Little {
            Endianness::Big
        } else {
            Endianness::Little
        };
        let mut wrong =
            ObjectWriter::new(&config(BinaryFormat::Elf, Architecture::PowerPc, opposite)).unwrap();
        let before = wrong.write_to_vec().unwrap();
        assert!(wrong.add_global(&compiled.globals()[0]).is_err());
        assert_eq!(wrong.write_to_vec().unwrap(), before);
        for global in compiled.globals() {
            writer.add_global(global).unwrap();
        }
        let bytes = writer.write_to_vec().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let value = file.symbols().find(|s| s.name() == Ok("value")).unwrap();
        assert!(value.is_local());
        assert_eq!(value.size(), 4);
        let table = file.section_by_name(".data.rel.ro").unwrap();
        let relocs: Vec<_> = table.relocations().collect();
        assert_eq!(relocs.len(), 2);
        let raw: [u8; 4] = table.data().unwrap()[4..8].try_into().unwrap();
        let implicit = if endian == Endianness::Little {
            i32::from_le_bytes(raw)
        } else {
            i32::from_be_bytes(raw)
        };
        assert_eq!(relocs[1].1.addend() + i64::from(implicit), 12);
    }
}

#[test]
fn macho_symbol_difference_uses_paired_relocations() {
    let mut writer = ObjectWriter::new(&config(
        BinaryFormat::MachO,
        Architecture::X86_64,
        Endianness::Little,
    ))
    .unwrap();
    writer
        .add_rodata_with_relocs(
            "delta",
            &[0; 8],
            &[DataRelocation {
                offset: 0,
                value: binary(
                    Op::Add,
                    binary(Op::Sub, symbol(64, "end"), symbol(64, "start")),
                    Expr::integer(64, 17),
                ),
            }],
            8,
        )
        .unwrap();
    let bytes = writer.write_to_vec().unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let symbol = file.symbols().find(|s| s.name() == Ok("_delta")).unwrap();
    let section = file
        .section_by_index(symbol.section_index().unwrap())
        .unwrap();
    let relocs: Vec<_> = section.relocations().collect();
    // 统一 reader 将 Mach-O 的两个原始记录还原为一个带 subtractor 的关系。
    assert_eq!(relocs.len(), 1);
    let subtractor = relocs[0].1.subtractor().expect("paired subtractor");
    assert_eq!(
        file.symbol_by_index(subtractor).unwrap().name().unwrap(),
        "_start"
    );
    let object::RelocationTarget::Symbol(target) = relocs[0].1.target() else {
        panic!("symbol target")
    };
    assert_eq!(
        file.symbol_by_index(target).unwrap().name().unwrap(),
        "_end"
    );
    assert_eq!(
        i64::from_le_bytes(section.data().unwrap().try_into().unwrap()),
        17
    );
}

#[test]
fn truncating_wide_symbol_arithmetic_keeps_only_the_final_addend_bits() {
    let target = config(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
    let mut writer = ObjectWriter::new(&target).unwrap();
    let huge = (Big::U_ONE << 200) + Big::from(23);
    let expr = resize(
        64,
        binary(Op::Add, symbol(256, "external"), Expr::integer(256, huge)),
        false,
    );
    writer
        .add_data_with_relocs(
            "pointer",
            &[0; 8],
            &[DataRelocation {
                offset: 0,
                value: expr,
            }],
            8,
        )
        .unwrap();
    let bytes = writer.write_to_vec().unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let (_, reloc) = file
        .section_by_name(".data")
        .unwrap()
        .relocations()
        .next()
        .unwrap();
    assert_eq!(reloc.addend(), 23);
    assert_eq!(reloc.size(), 64);
}

#[test]
fn imports_and_later_definitions_share_the_encoders_global_prefix() {
    for (format, arch) in [
        (BinaryFormat::Coff, Architecture::I386),
        (BinaryFormat::MachO, Architecture::X86_64),
    ] {
        let bits = if arch == Architecture::I386 { 32 } else { 64 };
        let mut writer = ObjectWriter::new(&config(format, arch, Endianness::Little)).unwrap();
        writer
            .add_rodata_with_relocs(
                "pointer",
                &vec![0; bits as usize / 8],
                &[DataRelocation {
                    offset: 0,
                    value: symbol(bits, "later"),
                }],
                1,
            )
            .unwrap();
        writer.add_data("later", &[9], 1).unwrap();
        let bytes = writer.write_to_vec().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let definitions: Vec<_> = file
            .symbols()
            .filter(|s| s.name() == Ok("_later"))
            .collect();
        assert_eq!(definitions.len(), 1);
        assert!(definitions[0].is_definition());
        assert!(file.symbols().all(|s| s.name() != Ok("later")));
    }
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
fn llvm_caller_reads_linked_absolute_and_relative_initializers() {
    use std::process::Command;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/tmp/object-expressions");
    std::fs::create_dir_all(&dir).unwrap();
    let mut writer = ObjectWriter::new(&config(
        BinaryFormat::Coff,
        Architecture::X86_64,
        Endianness::Little,
    ))
    .unwrap();
    writer
        .add_rodata_with_relocs(
            "pointer",
            &[0; 8],
            &[DataRelocation {
                offset: 0,
                value: binary(Op::Add, symbol(64, "values"), Expr::integer(64, 4)),
            }],
            8,
        )
        .unwrap();
    writer
        .add_rodata_with_relocs(
            "delta",
            &[0; 8],
            &[DataRelocation {
                offset: 4,
                value: binary(Op::Sub, symbol(32, "values"), symbol(32, "delta")),
            }],
            4,
        )
        .unwrap();
    writer
        .add_rodata("values", &[11, 0, 0, 0, 29, 0, 0, 0], 4)
        .unwrap();
    let path = dir.join("data.obj");
    writer.write_to_file(&path).unwrap();
    let source = dir.join("caller.rs");
    std::fs::write(&source, r#"
        unsafe extern "C" {
            static pointer: *const u32;
            static delta: [u32; 2];
            static values: [u32; 2];
        }
        fn main() { unsafe {
            assert_eq!(*pointer, 29);
            let base = core::ptr::addr_of!(delta) as usize;
            assert_eq!((base as isize + delta[1] as i32 as isize) as usize, core::ptr::addr_of!(values) as usize);
        }}
    "#).unwrap();
    let exe = dir.join("caller.exe");
    // 独立参照沿用验证任务选定的 LLVM rustc，避免 PATH 的工具链转发器
    // 另行选择版本或在受限环境重新初始化；普通 cargo test 仍可使用 PATH。
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let out = Command::new(rustc)
        .current_dir(&dir)
        // 子进程工作目录已经确定；避免把 canonicalize 的 Windows verbatim
        // 路径传给编译器和链接器，参照构建只使用同目录的文件名。
        .arg("caller.rs")
        .args(["--edition=2024", "-C", "panic=abort", "-C"])
        .arg("link-arg=data.obj")
        .arg("-o")
        .arg("caller.exe")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new(&exe).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

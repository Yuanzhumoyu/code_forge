//! 由目标容器宽度、端序及原始位模式生成输入，独立读取器验证输出符号与字节。
use forge_object::{TargetConfig, compose_objects};
use object::write::{Object as Writer, Relocation, Symbol, SymbolSection};
use object::{Architecture, BinaryFormat, Endianness, Object, ObjectSection, ObjectSymbol};
use object::{SectionKind, SymbolFlags, SymbolKind, SymbolScope, macho};

fn symbol(
    out: &mut Writer<'_>,
    name: &str,
    section: object::write::SectionId,
    value: u64,
    weak: bool,
    external: bool,
) {
    out.add_symbol(Symbol {
        name: name.trim_start_matches('_').as_bytes().to_vec(),
        value,
        size: 0,
        kind: SymbolKind::Data,
        scope: if external {
            SymbolScope::Dynamic
        } else {
            SymbolScope::Compilation
        },
        weak,
        section: SymbolSection::Section(section),
        flags: SymbolFlags::None,
    });
}

fn literal(
    architecture: Architecture,
    endian: Endianness,
    typ: macho::SectionType,
    data: &[u8],
    align: u64,
    tag: &str,
) -> Vec<u8> {
    let mut out = Writer::new(BinaryFormat::MachO, architecture, endian);
    let section = out.add_section(
        b"__TEXT".to_vec(),
        b"__literal".to_vec(),
        SectionKind::ReadOnlyData,
    );
    out.section_mut(section).flags = object::SectionFlags::MachO {
        flags: macho::SectionFlags(u32::from(typ.0)),
        reserved2: 0,
    };
    out.append_section_data(section, data, align);
    symbol(&mut out, &format!("_first_{tag}"), section, 0, false, true);
    symbol(&mut out, &format!("_inside_{tag}"), section, 1, false, true);
    out.write().unwrap()
}

fn address(file: &object::File<'_>, name: &str) -> u64 {
    file.symbols()
        .find(|s| s.name().unwrap() == name)
        .unwrap_or_else(|| {
            panic!(
                "missing {name}: {:?}",
                file.symbols()
                    .map(|s| s.name().unwrap())
                    .collect::<Vec<_>>()
            )
        })
        .address()
}

#[test]
fn native_records_preserve_width_endianness_alignment_and_interior_aliases() {
    for architecture in [Architecture::I386, Architecture::X86_64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for (typ, width) in [
                (macho::S_4BYTE_LITERALS, 4),
                (macho::S_8BYTE_LITERALS, 8),
                (macho::S_16BYTE_LITERALS, 16),
            ] {
                // 非规范浮点位模式照字节保留，不经过宿主数值或 NaN 归一化。
                let bits: Vec<_> = (0..width).map(|i| 0x80 + i as u8).collect();
                let data = [bits.clone(), bits.clone(), vec![0; width]].concat();
                let first = literal(architecture, endian, typ, &data, 1, "a");
                let second = literal(architecture, endian, typ, &data, 32, "b");
                let target = TargetConfig::from_object(&first).unwrap();
                for reversed in [false, true] {
                    let inputs = if reversed {
                        [&second, &first]
                    } else {
                        [&first, &second]
                    };
                    let mut bytes = compose_objects(&target, &[inputs[0], inputs[1]]).unwrap();
                    for _ in 0..2 {
                        let file = object::File::parse(bytes.as_slice()).unwrap();
                        assert_eq!(file.is_64(), architecture == Architecture::X86_64);
                        assert_eq!(file.endianness(), endian);
                        let first = address(&file, "_first_a");
                        assert_eq!(first, address(&file, "_first_b"));
                        assert_eq!(first % 32, 0);
                        for tag in ["a", "b"] {
                            assert_eq!(address(&file, &format!("_inside_{tag}")), first + 1);
                        }
                        let section = file.sections().find(|s| s.size() != 0).unwrap();
                        // 第三条记录原偏移 2*width 的更强对齐仍需保留，孔洞是必要填充。
                        assert_eq!(
                            section.data().unwrap(),
                            [bits.clone(), vec![0; 2 * width]].concat()
                        );
                        bytes = compose_objects(&target, &[&bytes]).unwrap();
                    }
                }
            }
        }
    }
}

#[test]
fn malformed_record_directories_are_rejected_before_output_and_in_both_orders() {
    for architecture in [Architecture::I386, Architecture::X86_64] {
        for endian in [Endianness::Little, Endianness::Big] {
            let good = literal(
                architecture,
                endian,
                macho::S_CSTRING_LITERALS,
                b"foo\0",
                1,
                "good",
            );
            let target = TargetConfig::from_object(&good).unwrap();
            for (typ, data, diagnostic) in [
                (
                    macho::S_CSTRING_LITERALS,
                    b"foo".as_slice(),
                    "NUL terminated",
                ),
                (macho::S_8BYTE_LITERALS, b"1234567".as_slice(), "incomplete"),
            ] {
                let bad = literal(architecture, endian, typ, data, 1, "bad");
                let snapshot = bad.clone();
                for inputs in [
                    [good.as_slice(), bad.as_slice()],
                    [bad.as_slice(), good.as_slice()],
                ] {
                    let failure = compose_objects(&target, &inputs).unwrap_err().to_string();
                    assert!(failure.contains(diagnostic), "{failure}");
                    assert_eq!(bad, snapshot);
                }
            }
        }
    }
}

#[test]
fn literal_relocation_fields_and_endpoint_symbols_cannot_be_deduplicated() {
    for endpoint in [false, true] {
        let mut out = Writer::new(
            BinaryFormat::MachO,
            Architecture::X86_64,
            Endianness::Little,
        );
        let section = out.add_section(
            b"__TEXT".to_vec(),
            b"__literal".to_vec(),
            SectionKind::ReadOnlyData,
        );
        out.section_mut(section).flags = object::SectionFlags::MachO {
            flags: macho::SectionFlags(u32::from(macho::S_8BYTE_LITERALS.0)),
            reserved2: 0,
        };
        out.append_section_data(section, &[0; 8], 8);
        let target_symbol = out.add_symbol(Symbol {
            name: b"_reference".to_vec(),
            value: if endpoint { 8 } else { 0 },
            size: 0,
            kind: SymbolKind::Data,
            scope: SymbolScope::Dynamic,
            weak: false,
            section: SymbolSection::Section(section),
            flags: SymbolFlags::None,
        });
        if !endpoint {
            out.add_relocation(
                section,
                Relocation {
                    offset: 0,
                    symbol: target_symbol,
                    addend: 0,
                    flags: object::RelocationFlags::MachO {
                        r_type: macho::X86_64_RELOC_UNSIGNED,
                        r_pcrel: false,
                        r_length: 3,
                    },
                },
            )
            .unwrap();
        }
        let bytes = out.write().unwrap();
        let target = TargetConfig::from_object(&bytes).unwrap();
        let failure = compose_objects(&target, &[&bytes]).unwrap_err().to_string();
        assert!(
            failure.contains(if endpoint {
                "outside its record"
            } else {
                "cannot contain relocations"
            }),
            "{failure}"
        );
    }
}

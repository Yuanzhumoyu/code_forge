//! 手写预期字节验证原生位段；不把对象记录的生成当作目标机器的执行证据。
use forge_abi_model::{LinkBitRange, LinkEncoding, LinkFormat, LinkReloc, LinkRelocTable};
use forge_codegen::{CompiledFunction, RelocKind, Relocation, SymbolRef};
use forge_object::{ObjectWriter, TargetConfig};
use object::{Architecture, BinaryFormat, Endianness, Object, ObjectSection, ObjectSymbol};
#[path = "common/target.rs"]
mod target_fixture;

fn table(ranges: Vec<LinkBitRange>) -> LinkRelocTable {
    // 独立外部后端的私有 ELF 类型号；检查类型号和字段原样交付，不冒充已知 ISA 指令。
    LinkRelocTable::new(vec![LinkReloc {
        format: LinkFormat::Elf,
        name: "external.wide".into(),
        encoding: LinkEncoding::Native {
            rtype: 0x7f,
            clear_bits: ranges,
        },
    }])
}

fn function(
    target: &TargetConfig,
    field_endian: forge_ir::Endianness,
    width: u32,
) -> CompiledFunction {
    CompiledFunction {
        target: target_fixture::target(target),
        alignment: 1,
        code: vec![0xff; width as usize + 2],
        code_size: width as usize + 2,
        relocations: vec![Relocation {
            offset: 1,
            kind: RelocKind::relative(width, -3),
            endian: field_endian,
            reloc: "external.wide".into(),
            symbol: SymbolRef::named("external"),
            addend: 10,
        }],
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    }
}

#[test]
fn native_fields_exceed_integer_record_width_and_preserve_unrelated_bits() {
    for arch in [Architecture::Aarch64, Architecture::PowerPc] {
        for endian in [Endianness::Little, Endianness::Big] {
            let target = TargetConfig::new(BinaryFormat::Elf, arch, endian).unwrap();
            for field_endian in [forge_ir::Endianness::Little, forge_ir::Endianness::Big] {
                // 覆盖窄字段、非 2 次幂、超过 64/128 位及超过 Generic 的 u8 位数载体。
                for width in [1, 3, 8, 17, 40] {
                    let high = width * 8 - 3;
                    let ranges = if width == 1 {
                        vec![
                            LinkBitRange { start: 1, width: 2 },
                            LinkBitRange {
                                start: high,
                                width: 2,
                            },
                        ]
                    } else {
                        vec![
                            LinkBitRange { start: 3, width: 7 },
                            LinkBitRange {
                                start: high,
                                width: 2,
                            },
                        ]
                    };
                    let mut writer = ObjectWriter::new(&target)
                        .unwrap()
                        .with_link_table(table(ranges));
                    let input = function(&target, field_endian, width);
                    writer.add_function("caller", &input).unwrap();
                    let bytes = writer.write_to_vec().unwrap();
                    let file = object::File::parse(bytes.as_slice()).unwrap();
                    let section = file.section_by_name(".text").unwrap();
                    // 预期按字节手写，不复用位段清除算法；字段前后各留一个哨兵。
                    let mut expected = vec![0xff; width as usize];
                    if width == 1 {
                        expected[0] = 0x99;
                    } else {
                        expected[0] = 0x07;
                        expected[1] = 0xfc;
                        expected[width as usize - 1] = 0x9f;
                    }
                    if field_endian == forge_ir::Endianness::Big {
                        expected.reverse();
                    }
                    expected.insert(0, 0xff);
                    expected.push(0xff);
                    assert_eq!(
                        section.data().unwrap(),
                        expected,
                        "{arch:?}/{endian:?}/{field_endian:?}/{width}"
                    );
                    let records = section.relocations().collect::<Vec<_>>();
                    assert_eq!(records.len(), 1);
                    assert_eq!(records[0].0, 1);
                    assert_eq!(records[0].1.addend(), 7);
                    assert_eq!(
                        records[0].1.flags(),
                        object::RelocationFlags::Elf {
                            r_type: object::elf::RelocationType(0x7f)
                        }
                    );
                    assert_eq!(input.code, vec![0xff; width as usize + 2]);
                }
            }
        }
    }
}

#[test]
fn invalid_native_ranges_do_not_publish_definitions() {
    let target =
        TargetConfig::new(BinaryFormat::Elf, Architecture::Aarch64, Endianness::Little).unwrap();
    for ranges in [
        vec![LinkBitRange { start: 0, width: 0 }],
        vec![LinkBitRange {
            start: u32::MAX,
            width: 1,
        }],
        vec![
            LinkBitRange { start: 4, width: 5 },
            LinkBitRange { start: 8, width: 1 },
        ],
        vec![
            LinkBitRange { start: 8, width: 1 },
            LinkBitRange { start: 0, width: 1 },
        ],
        // 第一段有效、后一段越界：不能先清第一段或发布 caller 再报错。
        vec![
            LinkBitRange { start: 0, width: 1 },
            LinkBitRange {
                start: 319,
                width: 2,
            },
        ],
    ] {
        let mut writer = ObjectWriter::new(&target)
            .unwrap()
            .with_link_table(table(ranges));
        let input = function(&target, forge_ir::Endianness::Little, 40);
        assert!(writer.add_function("caller", &input).is_err());
        let bytes = writer.write_to_vec().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert!(
            !file
                .symbols()
                .any(|symbol| symbol.name().ok() == Some("caller"))
        );
        assert!(
            file.section_by_name(".text")
                .unwrap()
                .data()
                .unwrap()
                .is_empty()
        );
        assert_eq!(input.code, vec![0xff; 42]);
    }
}

#[test]
fn generic_integer_width_cannot_wrap_while_native_width_is_format_specific() {
    let target =
        TargetConfig::new(BinaryFormat::Elf, Architecture::Aarch64, Endianness::Little).unwrap();
    let mut writer = ObjectWriter::new(&target).unwrap();
    let mut input = function(&target, forge_ir::Endianness::Little, 32);
    input.relocations[0].reloc = "".into();
    let error = writer.add_function("caller", &input).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("generic object relocation width"),
        "{error}"
    );
}

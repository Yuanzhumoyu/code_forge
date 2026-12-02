//! 测试独立求值器按原始 Mach-O 配对目录恢复地址。
use object::Endianness;
use object::{Object, ObjectSection, ObjectSymbol};

/// 独立按 Mach-O 原始记录求地址，不经过生产解析或通用迭代器丢弃 scattered PAIR。
pub fn pointer_values(bytes: &[u8], name: &str, fields: &[(usize, usize, bool)]) -> Vec<Vec<u64>> {
    match object::File::parse(bytes).unwrap() {
        object::File::MachO32(file) => pointers(&file, name, fields),
        object::File::MachO64(file) => pointers(&file, name, fields),
        _ => unreachable!(),
    }
}

fn pointers<'data, Mach: object::read::macho::MachHeader<Endian = Endianness>>(
    file: &object::read::macho::MachOFile<'data, Mach>,
    name: &str,
    fields: &[(usize, usize, bool)],
) -> Vec<Vec<u64>> {
    file.sections()
        .filter(|s| s.name().unwrap() == name && s.size() != 0)
        .map(|section| {
            let data = section.data().unwrap();
            let records = section.macho_relocations().unwrap();
            fields
                .iter()
                .filter(|&&(offset, width, _)| offset + width <= data.len())
                .map(|&(offset, width, pcrel)| {
                    let raw = &data[offset..offset + width];
                    let value = raw.iter().enumerate().fold(0u64, |value, (i, byte)| {
                        let index = if file.endian() == Endianness::Little {
                            i
                        } else {
                            width - 1 - i
                        };
                        value | (u64::from(*byte) << (8 * index))
                    });
                    let signed = (i128::from(value) << (128 - 8 * width)) >> (128 - 8 * width);
                    let relocation = records.iter().position(|r| {
                        if r.r_scattered(file.endian(), file.macho_header().cputype(file.endian()))
                        {
                            r.scattered_info(file.endian()).r_address as usize == offset
                        } else {
                            r.info(file.endian()).r_address as usize == offset
                        }
                    });
                    let mut value = if pcrel { signed } else { i128::from(value) };
                    if let Some(index) = relocation {
                        let raw = &records[index];
                        if !raw
                            .r_scattered(file.endian(), file.macho_header().cputype(file.endian()))
                        {
                            let r = raw.info(file.endian());
                            let address = |r: object::macho::RelocationInfo| {
                                if r.r_extern {
                                    i128::from(
                                        file.symbol_by_index(object::SymbolIndex(
                                            r.r_symbolnum as usize,
                                        ))
                                        .unwrap()
                                        .address(),
                                    )
                                } else {
                                    i128::from(
                                        file.section_by_index(object::SectionIndex(
                                            r.r_symbolnum as usize,
                                        ))
                                        .unwrap()
                                        .address(),
                                    )
                                }
                            };
                            if r.r_type.0 != 0 {
                                let add = records[index + 1].info(file.endian());
                                value = signed + address(add) - address(r);
                            } else if r.r_extern {
                                value += address(r);
                            }
                        }
                    }
                    u64::try_from(
                        value
                            + if pcrel {
                                i128::from(section.address()) + offset as i128
                            } else {
                                0
                            },
                    )
                    .unwrap()
                })
                .collect()
        })
        .collect()
}

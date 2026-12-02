//! 按 nlist ABI 独立插入 STAB，原有字符串和链接记录保持同一原始身份。
use object::{Endianness, Object};

#[path = "../macho_composition_validation/raw.rs"]
#[allow(dead_code)]
pub mod base;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub typ: u8,
    pub other: u8,
    pub desc: u16,
    pub value: u64,
}

pub fn entry(name: &str, typ: u8, other: u8, desc: u16, value: u64) -> Entry {
    Entry {
        name: name.into(),
        typ,
        other,
        desc,
        value,
    }
}

pub fn word(bytes: &[u8], offset: usize, endian: Endianness) -> u32 {
    let value = bytes[offset..offset + 4].try_into().unwrap();
    if endian == Endianness::Little {
        u32::from_le_bytes(value)
    } else {
        u32::from_be_bytes(value)
    }
}

fn command(bytes: &[u8], endian: Endianness, is_64: bool, kind: u32) -> Option<usize> {
    let mut offset = if is_64 { 32 } else { 28 };
    for _ in 0..word(bytes, 16, endian) {
        if word(bytes, offset, endian) == kind {
            return Some(offset);
        }
        offset += word(bytes, offset + 4, endian) as usize;
    }
    None
}

pub fn describe(bytes: &[u8]) -> Vec<Entry> {
    let file = object::File::parse(bytes).unwrap();
    let endian = file.endianness();
    let is_64 = file.is_64();
    let command = command(bytes, endian, is_64, 2).unwrap();
    let table = word(bytes, command + 8, endian) as usize;
    let strings = word(bytes, command + 16, endian) as usize;
    let stride = if is_64 { 16 } else { 12 };
    (0..word(bytes, command + 12, endian) as usize)
        .map(|index| {
            let offset = table + index * stride;
            let start = strings + word(bytes, offset, endian) as usize;
            let end = start + bytes[start..].iter().position(|&byte| byte == 0).unwrap();
            let desc = bytes[offset + 6..offset + 8].try_into().unwrap();
            let value = if is_64 {
                let value = bytes[offset + 8..offset + 16].try_into().unwrap();
                if endian == Endianness::Little {
                    u64::from_le_bytes(value)
                } else {
                    u64::from_be_bytes(value)
                }
            } else {
                u64::from(word(bytes, offset + 8, endian))
            };
            Entry {
                name: String::from_utf8(bytes[start..end].to_vec()).unwrap(),
                typ: bytes[offset + 4],
                other: bytes[offset + 5],
                desc: if endian == Endianness::Little {
                    u16::from_le_bytes(desc)
                } else {
                    u16::from_be_bytes(desc)
                },
                value,
            }
        })
        .collect()
}

pub fn insert(bytes: &[u8], entries: &[Entry]) -> Vec<u8> {
    let file = object::File::parse(bytes).unwrap();
    let endian = file.endianness();
    let is_64 = file.is_64();
    let symtab = command(bytes, endian, is_64, 2).unwrap();
    let dysymtab = command(bytes, endian, is_64, 11);
    let table = word(bytes, symtab + 8, endian) as usize;
    let strings = word(bytes, symtab + 16, endian) as usize;
    let old_size = word(bytes, symtab + 20, endian) as usize;
    assert_eq!(
        strings + old_size,
        bytes.len(),
        "夹具的字符串池应位于文件尾部"
    );
    let stride = if is_64 { 16 } else { 12 };
    let added = entries.len() * stride;
    let mut output = bytes.to_vec();
    // 只给真实外部引用加前缀长度；scattered值和段号不属于符号索引。
    let segment = if is_64 { 72 } else { 56 };
    let section_size = if is_64 { 80 } else { 68 };
    let width = if is_64 { 8 } else { 4 };
    let header = if is_64 { 32 } else { 28 };
    let sections = word(bytes, header + 32 + 4 * width, endian);
    for index in 0..sections as usize {
        let tail = header + segment + index * section_size + 32 + 2 * width;
        let relocations = word(bytes, tail + 8, endian) as usize;
        for index in 0..word(bytes, tail + 12, endian) as usize {
            let offset = relocations + index * 8;
            if word(bytes, offset, endian) & 0x8000_0000 != 0 {
                continue;
            }
            let raw = word(bytes, offset + 4, endian);
            let external = if endian == Endianness::Little {
                raw & (1 << 27) != 0
            } else {
                raw & (1 << 4) != 0
            };
            if external {
                let value = if endian == Endianness::Little {
                    raw + entries.len() as u32
                } else {
                    raw + ((entries.len() as u32) << 8)
                };
                base::word(&mut output, offset + 4, value, endian);
            }
        }
    }
    if let Some(command) = dysymtab {
        let indirect = word(bytes, command + 56, endian) as usize;
        for index in 0..word(bytes, command + 60, endian) as usize {
            let offset = indirect + index * 4;
            let value = word(bytes, offset, endian);
            if value & 0xc000_0000 == 0 {
                base::word(&mut output, offset, value + entries.len() as u32, endian);
            }
        }
        for offset in [12, 16, 24] {
            base::word(
                &mut output,
                command + offset,
                word(bytes, command + offset, endian) + entries.len() as u32,
                endian,
            );
        }
        if indirect >= table {
            base::word(&mut output, command + 56, (indirect + added) as u32, endian);
        }
    }
    output.splice(table..table, vec![0; added]);
    base::word(
        &mut output,
        symtab + 12,
        word(bytes, symtab + 12, endian) + entries.len() as u32,
        endian,
    );
    base::word(&mut output, symtab + 16, (strings + added) as u32, endian);
    let mut names = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let offset = table + index * stride;
        base::word(&mut output, offset, (old_size + names.len()) as u32, endian);
        output[offset + 4] = entry.typ;
        output[offset + 5] = entry.other;
        output[offset + 6..offset + 8].copy_from_slice(&if endian == Endianness::Little {
            entry.desc.to_le_bytes()
        } else {
            entry.desc.to_be_bytes()
        });
        if is_64 {
            output[offset + 8..offset + 16].copy_from_slice(&if endian == Endianness::Little {
                entry.value.to_le_bytes()
            } else {
                entry.value.to_be_bytes()
            });
        } else {
            base::word(
                &mut output,
                offset + 8,
                u32::try_from(entry.value).unwrap(),
                endian,
            );
        }
        names.extend_from_slice(entry.name.as_bytes());
        names.push(0);
    }
    base::word(
        &mut output,
        symtab + 20,
        (old_size + names.len()) as u32,
        endian,
    );
    output.extend_from_slice(&names);
    output
}

pub fn indirect_names(bytes: &[u8]) -> Vec<String> {
    let file = object::File::parse(bytes).unwrap();
    let endian = file.endianness();
    let command = command(bytes, endian, file.is_64(), 11).unwrap();
    let symbols = describe(bytes);
    let offset = word(bytes, command + 56, endian) as usize;
    (0..word(bytes, command + 60, endian) as usize)
        .map(|index| {
            symbols[word(bytes, offset + index * 4, endian) as usize]
                .name
                .clone()
        })
        .collect()
}

pub fn reference_first_stab_from_indirect(bytes: &mut [u8]) {
    let file = object::File::parse(bytes as &[u8]).unwrap();
    let endian = file.endianness();
    let command = command(bytes, endian, file.is_64(), 11).unwrap();
    let offset = word(bytes, command + 56, endian) as usize;
    // 此夹具在普通符号前插入 STAB，零索引明确指向调试记录而不是链接符号。
    base::word(bytes, offset, 0, endian);
}

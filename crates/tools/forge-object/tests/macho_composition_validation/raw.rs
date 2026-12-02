//! 按公开 Mach-O 头/段/nlist ABI 独立编码最小对象，不调用对象 writer。
use object::Endianness;

pub struct Fixture {
    pub bytes: Vec<u8>,
    pub data_section: usize,
    pub relocations: usize,
    pub symbols: usize,
}

pub fn word(bytes: &mut [u8], offset: usize, value: u32, endian: Endianness) {
    bytes[offset..offset + 4].copy_from_slice(&if endian == Endianness::Little {
        value.to_le_bytes()
    } else {
        value.to_be_bytes()
    });
}

fn address(bytes: &mut [u8], offset: usize, value: u64, endian: Endianness, is_64: bool) {
    if is_64 {
        bytes[offset..offset + 8].copy_from_slice(&if endian == Endianness::Little {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        });
    } else {
        word(bytes, offset, value as u32, endian);
    }
}

pub fn fixture(endian: Endianness, is_64: bool, subtractor: bool) -> Fixture {
    let header = if is_64 { 32 } else { 28 };
    let segment = if is_64 { 72 } else { 56 };
    let section_size = if is_64 { 80 } else { 68 };
    let nlist = if is_64 { 16 } else { 12 };
    let symtab_command = header + segment + 2 * section_size;
    let data = symtab_command + 24;
    let relocations = data + 24;
    let symbols = relocations + 16;
    let strings = symbols + 2 * nlist;
    let names = b"\0ltmp0\0payload\0";
    let mut bytes = vec![0; strings + names.len()];
    word(
        &mut bytes,
        0,
        if is_64 { 0xfeed_facf } else { 0xfeed_face },
        endian,
    );
    let cpu = if endian == Endianness::Big { 18 } else { 7 } | if is_64 { 0x0100_0000 } else { 0 };
    word(&mut bytes, 4, cpu, endian);
    word(
        &mut bytes,
        8,
        if endian == Endianness::Big { 0 } else { 3 },
        endian,
    );
    word(&mut bytes, 12, 1, endian);
    word(&mut bytes, 16, 2, endian);
    word(
        &mut bytes,
        20,
        (symtab_command + 24 - header) as u32,
        endian,
    );
    word(&mut bytes, header, if is_64 { 0x19 } else { 1 }, endian);
    word(
        &mut bytes,
        header + 4,
        (segment + 2 * section_size) as u32,
        endian,
    );
    let address_size = if is_64 { 8 } else { 4 };
    address(&mut bytes, header + 24 + address_size, 24, endian, is_64);
    address(
        &mut bytes,
        header + 24 + 2 * address_size,
        data as u64,
        endian,
        is_64,
    );
    address(
        &mut bytes,
        header + 24 + 3 * address_size,
        24,
        endian,
        is_64,
    );
    word(&mut bytes, header + 24 + 4 * address_size, 7, endian);
    word(&mut bytes, header + 28 + 4 * address_size, 7, endian);
    word(&mut bytes, header + 32 + 4 * address_size, 2, endian);
    for (i, (name, segment_name, start, size)) in [
        (b"__text".as_slice(), b"__TEXT".as_slice(), 0, 16),
        (b"__data".as_slice(), b"__DATA".as_slice(), 16, 8),
    ]
    .into_iter()
    .enumerate()
    {
        let offset = header + segment + i * section_size;
        bytes[offset..offset + name.len()].copy_from_slice(name);
        bytes[offset + 16..offset + 16 + segment_name.len()].copy_from_slice(segment_name);
        address(&mut bytes, offset + 32, start, endian, is_64);
        address(&mut bytes, offset + 32 + address_size, size, endian, is_64);
        let tail = offset + 32 + 2 * address_size;
        word(&mut bytes, tail, (data + start as usize) as u32, endian);
        if i == 1 {
            word(&mut bytes, tail + 8, relocations as u32, endian);
            word(
                &mut bytes,
                tail + 12,
                if subtractor { 2 } else { 1 },
                endian,
            );
        }
    }
    word(&mut bytes, symtab_command, 2, endian);
    word(&mut bytes, symtab_command + 4, 24, endian);
    word(&mut bytes, symtab_command + 8, symbols as u32, endian);
    word(&mut bytes, symtab_command + 12, 2, endian);
    word(&mut bytes, symtab_command + 16, strings as u32, endian);
    word(&mut bytes, symtab_command + 20, names.len() as u32, endian);
    word(
        &mut bytes,
        data + 16,
        if subtractor { 7 } else { 3 },
        endian,
    );
    let flags = if subtractor {
        (5 << 28) | (3 << 25) | (1 << 27)
    } else if endian == Endianness::Little {
        1 | (2 << 25)
    } else {
        (1 << 8) | (2 << 5)
    };
    word(&mut bytes, relocations + 4, flags, endian);
    if subtractor {
        word(
            &mut bytes,
            relocations + 12,
            (3 << 25) | (1 << 27) | 1,
            endian,
        );
    }
    for (index, name) in [1, 7].into_iter().enumerate() {
        let offset = symbols + index * nlist;
        word(&mut bytes, offset, name, endian);
        bytes[offset + 4] = 0xe;
        bytes[offset + 5] = index as u8 + 1;
        address(
            &mut bytes,
            offset + 8,
            if index == 0 { 0 } else { 16 },
            endian,
            is_64,
        );
    }
    bytes[strings..].copy_from_slice(names);
    Fixture {
        bytes,
        data_section: header + segment + section_size,
        relocations,
        symbols,
    }
}

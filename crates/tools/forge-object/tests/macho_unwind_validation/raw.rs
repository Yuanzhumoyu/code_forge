//! 以公开Mach-O字节目录构造展开输入，容器宽度和端序均由测试参数决定。
use object::Endianness;

pub struct Fixture {
    pub bytes: Vec<u8>,
    pub frame: usize,
    pub fde: usize,
}

/// 在原始 compact 目录中追加一个重叠字段，同时移动符号表和字符串表。
pub fn overlap_compact(input: &Fixture) -> Vec<u8> {
    let mut bytes = input.bytes.clone();
    let symtab = 32 + 72 + 2 * 80;
    let records = input.frame + 32;
    let symbols = records + 8;
    bytes.splice(symbols..symbols, [0; 8]);
    integer(
        &mut bytes,
        symtab + 8,
        4,
        (symbols + 8) as u64,
        Endianness::Little,
    );
    integer(
        &mut bytes,
        symtab + 16,
        4,
        (symbols + 8 + 16) as u64,
        Endianness::Little,
    );
    integer(&mut bytes, 32 + 72 + 80 + 60, 4, 2, Endianness::Little);
    integer(&mut bytes, symbols, 4, 4, Endianness::Little);
    integer(
        &mut bytes,
        symbols + 4,
        4,
        1 | (2 << 25),
        Endianness::Little,
    );
    bytes
}

/// 函数内部的普通局部标签保留地址身份；展开范围决定它不产生独立选择单元。
pub fn with_inner_symbol(input: &Fixture, endian: Endianness, is_64: bool) -> Vec<u8> {
    let width = if is_64 { 8 } else { 4 };
    let nlist = if is_64 { 16 } else { 12 };
    let symtab = if is_64 {
        32 + 72 + 2 * 80
    } else {
        28 + 56 + 2 * 68
    };
    let strings = input.bytes.len() - 16;
    let mut bytes = input.bytes.clone();
    bytes.splice(strings..strings, vec![0; nlist]);
    integer(&mut bytes, symtab + 12, 4, 4, endian);
    integer(&mut bytes, symtab + 16, 4, (strings + nlist) as u64, endian);
    integer(&mut bytes, symtab + 20, 4, 22, endian);
    integer(&mut bytes, strings, 4, 16, endian);
    bytes[strings + 4] = 0xe;
    bytes[strings + 5] = 1;
    integer(&mut bytes, strings + 8, width, 24, endian);
    bytes.extend_from_slice(b"inner\0");
    bytes
}

pub fn integer(bytes: &mut [u8], offset: usize, width: usize, value: u64, endian: Endianness) {
    let array = if endian == Endianness::Little {
        value.to_le_bytes()
    } else {
        value.to_be_bytes()
    };
    bytes[offset..offset + width].copy_from_slice(if endian == Endianness::Little {
        &array[..width]
    } else {
        &array[8 - width..]
    });
}

#[path = "pointers.rs"]
mod pointers;
pub use pointers::pointer_values;

pub fn fixture(endian: Endianness, is_64: bool, compact: bool) -> Fixture {
    let width = if is_64 { 8 } else { 4 };
    let mut unwind = if compact {
        vec![0; 3 * width + 8]
    } else {
        vec![0; 24 + 12 + 2 * width]
    };
    let fde = if compact { 0 } else { 24 };
    if compact {
        integer(&mut unwind, width, 4, 16, endian);
        integer(&mut unwind, width + 4, 4, 0x01000000, endian);
    } else {
        integer(&mut unwind, 0, 4, 20, endian);
        unwind[8..18].copy_from_slice(&[1, b'z', b'R', 0, 1, 0x78, 16, 1, 0x10, 0]);
        integer(&mut unwind, 24, 4, (8 + 2 * width) as u64, endian);
        integer(&mut unwind, 28, 4, 28, endian);
        // 初始地址为0，PC位于16+32，负位移按目标地址宽度保存补码。
        integer(&mut unwind, 32, width, (-48i64) as u64, endian);
        integer(&mut unwind, 32 + width, width, 16, endian);
    }
    container(endian, is_64, compact, unwind, fde, 16)
}

/// 自定义展开载荷仍通过同一份公开容器目录，测试不调用生产解析或重定位代码。
pub fn eh_fixture(endian: Endianness, is_64: bool, unwind: Vec<u8>, fde: usize) -> Fixture {
    container(endian, is_64, false, unwind, fde, 48)
}

fn container(
    endian: Endianness,
    is_64: bool,
    compact: bool,
    unwind: Vec<u8>,
    fde: usize,
    text_size: usize,
) -> Fixture {
    let header = if is_64 { 32 } else { 28 };
    let segment = if is_64 { 72 } else { 56 };
    let section = if is_64 { 80 } else { 68 };
    let width = if is_64 { 8 } else { 4 };
    let nlist = if is_64 { 16 } else { 12 };
    let symtab = header + segment + 2 * section;
    let data = symtab + 24;
    let frame = data + text_size;
    let relocations = frame + unwind.len();
    let symbols = relocations + if compact { 8 } else { 0 };
    let multiple = text_size > 16;
    let count = if multiple { 3 } else { 1 };
    let strings = symbols + count * nlist;
    let names: &[u8] = if multiple {
        b"\0weak\0keep\0head\0"
    } else {
        b"\0weak\0"
    };
    let mut bytes = vec![0; strings + names.len()];
    let word = |bytes: &mut [u8], offset, value| integer(bytes, offset, 4, value, endian);
    word(&mut bytes, 0, if is_64 { 0xfeedfacf } else { 0xfeedface });
    word(
        &mut bytes,
        4,
        (if endian == Endianness::Big { 18 } else { 7 }) | if is_64 { 0x01000000 } else { 0 },
    );
    word(&mut bytes, 8, if endian == Endianness::Big { 0 } else { 3 });
    word(&mut bytes, 12, 1);
    word(&mut bytes, 16, 2);
    word(&mut bytes, 20, (symtab + 24 - header) as u64);
    word(&mut bytes, 24, 0x2000);
    word(&mut bytes, header, if is_64 { 0x19 } else { 1 });
    word(&mut bytes, header + 4, (segment + 2 * section) as u64);
    for (slot, value) in [
        (1, text_size + unwind.len()),
        (2, data),
        (3, text_size + unwind.len()),
    ] {
        integer(
            &mut bytes,
            header + 24 + slot * width,
            width,
            value as u64,
            endian,
        );
    }
    word(&mut bytes, header + 24 + 4 * width, 7);
    word(&mut bytes, header + 28 + 4 * width, 7);
    word(&mut bytes, header + 32 + 4 * width, 2);
    for (index, (name, segment_name, size)) in [
        (b"__text".as_slice(), b"__TEXT".as_slice(), text_size),
        (
            if compact {
                b"__compact_unwind".as_slice()
            } else {
                b"__eh_frame".as_slice()
            },
            if compact {
                b"__LD".as_slice()
            } else {
                b"__TEXT".as_slice()
            },
            unwind.len(),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let base = header + segment + index * section;
        bytes[base..base + name.len()].copy_from_slice(name);
        bytes[base + 16..base + 16 + segment_name.len()].copy_from_slice(segment_name);
        integer(
            &mut bytes,
            base + 32,
            width,
            if index == 0 { 0 } else { text_size as u64 },
            endian,
        );
        integer(&mut bytes, base + 32 + width, width, size as u64, endian);
        word(
            &mut bytes,
            base + 32 + 2 * width,
            if index == 0 { data } else { frame } as u64,
        );
        if index == 1 && compact {
            word(&mut bytes, base + 40 + 2 * width, relocations as u64);
            word(&mut bytes, base + 44 + 2 * width, 1);
        }
    }
    word(&mut bytes, symtab, 2);
    word(&mut bytes, symtab + 4, 24);
    word(&mut bytes, symtab + 8, symbols as u64);
    word(&mut bytes, symtab + 12, count as u64);
    word(&mut bytes, symtab + 16, strings as u64);
    word(&mut bytes, symtab + 20, names.len() as u64);
    bytes[frame..relocations].copy_from_slice(&unwind);
    if compact {
        let length = if is_64 { 3 } else { 2 };
        word(
            &mut bytes,
            relocations + 4,
            if endian == Endianness::Little {
                1 | (length << 25)
            } else {
                (1 << 8) | (length << 5)
            },
        );
    }
    word(&mut bytes, symbols, 1);
    bytes[symbols + 4] = 0xf;
    bytes[symbols + 5] = 1;
    integer(&mut bytes, symbols + 6, 2, 0x80, endian);
    if multiple {
        integer(&mut bytes, symbols + 8, width, 16, endian);
        word(&mut bytes, symbols + nlist, 6);
        bytes[symbols + nlist + 4] = 0xf;
        bytes[symbols + nlist + 5] = 1;
        integer(&mut bytes, symbols + nlist + 8, width, 32, endian);
        word(&mut bytes, symbols + 2 * nlist, 11);
        bytes[symbols + 2 * nlist + 4] = 0xf;
        bytes[symbols + 2 * nlist + 5] = 1;
    }
    bytes[strings..].copy_from_slice(names);
    Fixture {
        bytes,
        frame,
        fde: frame + fde,
    }
}

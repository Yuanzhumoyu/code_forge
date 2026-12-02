//! 独立writer只生成原始目录；隐式字段在输出后按原始段地址填入，不调用生产重定位。
use object::write::{Object as Writer, Symbol, SymbolSection};
use object::{
    Architecture, BinaryFormat, Endianness, Object, ObjectSection, SectionKind, SymbolFlags,
    SymbolKind, SymbolScope,
};

pub struct Fixture {
    pub bytes: Vec<u8>,
    pub table: usize,
    pub table_size: usize,
    pub type_field: usize,
    pub width: usize,
}

pub fn integer(bytes: &mut [u8], offset: usize, width: usize, value: u64, endian: Endianness) {
    let data = if endian == Endianness::Little {
        value.to_le_bytes()
    } else {
        value.to_be_bytes()
    };
    bytes[offset..offset + width].copy_from_slice(if endian == Endianness::Little {
        &data[..width]
    } else {
        &data[8 - width..]
    });
}

pub fn fixture(endian: Endianness, is_64: bool, tag: &str) -> Fixture {
    let architecture = match (endian, is_64) {
        (Endianness::Little, false) => Architecture::I386,
        (Endianness::Little, true) => Architecture::X86_64,
        (Endianness::Big, false) => Architecture::PowerPc,
        (Endianness::Big, true) => Architecture::PowerPc64,
    };
    let width = if is_64 { 8 } else { 4 };
    let mut writer = Writer::new(BinaryFormat::MachO, architecture, endian);
    writer.flags = object::FileFlags::MachO {
        flags: object::macho::MH_SUBSECTIONS_VIA_SYMBOLS,
    };
    let text = writer.add_section(b"__TEXT".to_vec(), b"__text".to_vec(), SectionKind::Text);
    writer.append_section_data(text, &[0; 48], 1);
    let tables = writer.add_section(
        b"__TEXT".to_vec(),
        b"__gcc_except_tab".to_vec(),
        SectionKind::ReadOnlyData,
    );
    let mut table = vec![0];
    table.extend(vec![0; width]); // 显式LPStart，即使地址为0也不是omit。
    table.extend([0, 0, 1, 4, 0, 16, 4, 1, 1, 0]);
    let type_field = table.len();
    table.extend(vec![0; width]);
    table[width + 2] = (table.len() - (width + 3)) as u8;
    let table_size = table.len();
    writer.append_section_data(tables, &table.repeat(3), 1);
    let frames = writer.add_section(
        b"__LD".to_vec(),
        b"__compact_unwind".to_vec(),
        SectionKind::Other,
    );
    let record_size = 3 * width + 8;
    writer.append_section_data(frames, &vec![0; 3 * record_size], 1);
    for (index, name) in [format!("head_{tag}"), "weak".into(), format!("tail_{tag}")]
        .into_iter()
        .enumerate()
    {
        writer.add_symbol(Symbol {
            name: name.into_bytes(),
            value: (index * 16) as u64,
            size: 16,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: index == 1,
            section: SymbolSection::Section(text),
            flags: SymbolFlags::None,
        });
        writer.add_symbol(Symbol {
            name: format!("table_{index}_{tag}").into_bytes(),
            value: (index * table_size) as u64,
            size: table_size as u64,
            kind: SymbolKind::Data,
            scope: SymbolScope::Compilation,
            weak: false,
            section: SymbolSection::Section(tables),
            flags: SymbolFlags::None,
        });
    }
    let mut bytes = writer.write().unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let text_address = file
        .sections()
        .find(|s| s.name().unwrap() == "__text")
        .unwrap()
        .address();
    let tables = file
        .sections()
        .find(|s| s.name().unwrap() == "__gcc_except_tab")
        .unwrap();
    let table_address = tables.address();
    let table_file = tables.file_range().unwrap().0 as usize;
    let frames = file
        .sections()
        .find(|s| s.name().unwrap() == "__compact_unwind")
        .unwrap()
        .file_range()
        .unwrap()
        .0 as usize;
    for index in 0..3 {
        let base = frames + index * record_size;
        integer(
            &mut bytes,
            base,
            width,
            text_address + (index * 16) as u64,
            endian,
        );
        integer(&mut bytes, base + width, 4, 16, endian);
        integer(&mut bytes, base + width + 4, 4, 0x41000000, endian);
        integer(
            &mut bytes,
            base + 2 * width + 8,
            width,
            table_address + (index * table_size) as u64,
            endian,
        );
        integer(
            &mut bytes,
            table_file + index * table_size + 1,
            width,
            text_address + (index * 16) as u64,
            endian,
        );
        integer(
            &mut bytes,
            table_file + index * table_size + type_field,
            width,
            text_address + (index * 16 + 3) as u64,
            endian,
        );
    }
    Fixture {
        bytes,
        table: table_file,
        table_size,
        type_field,
        width,
    }
}

//! 按公开 Mach-O 位域构造段引用，避免依赖汇编器是否保留临时标签。
use object::read::macho::Section as _;
use object::{Object, ObjectSymbol};

pub fn convert(bytes: &mut [u8], names: &[String]) {
    let file = match object::File::parse(&*bytes).unwrap() {
        object::File::MachO64(file) => file,
        _ => panic!("此 LLVM 夹具要求小端 Mach-O64"),
    };
    let mut writes = Vec::new();
    for section in file.sections() {
        let raw = section.macho_section();
        for (index, relocation) in section.macho_relocations().unwrap().iter().enumerate() {
            let record = relocation.info(file.endian());
            if !record.r_extern {
                continue;
            }
            let symbol = file
                .symbol_by_index(object::SymbolIndex(record.r_symbolnum as usize))
                .unwrap();
            if !names.iter().any(|name| symbol.name().unwrap() == name) {
                continue;
            }
            assert_eq!(record.r_type.0, 0);
            assert_eq!(record.r_length, 3);
            assert!(!record.r_pcrel);
            let source = raw.offset(file.endian()) as usize + record.r_address as usize;
            let addend = u64::from_le_bytes(bytes[source..source + 8].try_into().unwrap());
            let section_index = symbol.section_index().unwrap().0 as u32;
            // 段引用的字段保存输入地址；索引是目标段序号，r_extern 位必须清零。
            let word = section_index | (3 << 25);
            writes.push((source, (symbol.address() + addend).to_le_bytes().to_vec()));
            writes.push((
                raw.reloff(file.endian()) as usize + index * 8 + 4,
                word.to_le_bytes().to_vec(),
            ));
        }
    }
    assert_eq!(
        writes.len(),
        names.len() * 2,
        "所有指定引用必须确实转换一次"
    );
    for (offset, data) in writes {
        bytes[offset..offset + data.len()].copy_from_slice(&data);
    }
}

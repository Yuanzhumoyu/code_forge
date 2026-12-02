use object::{Object, ObjectSection, ObjectSymbol, RelocationFlags, RelocationTarget, macho};

// 按符号所在节和地址分组，防止四个函数中的某一个误用本地数据，而总重定位数仍正确。
pub(super) fn inspect_pairs(bytes: &[u8]) {
    let file = object::File::parse(bytes).unwrap();
    let functions = [
        ("_local_address", "_LOCAL_WORD"),
        ("_external_address", "_FOREIGN_WORD"),
        ("_read_external", "_FOREIGN_WORD"),
        ("_write_local", "_LOCAL_WORD"),
    ];
    for (name, target) in functions {
        let symbol = file.symbol_by_name(name).unwrap();
        let index = symbol.section_index().unwrap();
        let section = file.section_by_index(index).unwrap();
        let start = symbol.address();
        let end = file
            .symbols()
            .filter(|s| {
                s.section_index() == Some(index)
                    && s.kind() == object::SymbolKind::Text
                    && s.address() > start
            })
            .map(|s| s.address())
            .min()
            .unwrap_or(section.address() + section.size());
        let mut rows = vec![];
        for (offset, reloc) in section
            .relocations()
            .filter(|(o, _)| (start..end).contains(&(section.address() + o)))
        {
            let RelocationTarget::Symbol(id) = reloc.target() else {
                panic!("{name}: 期望具体符号")
            };
            let data = file.symbol_by_index(id).unwrap();
            assert_eq!(data.name().unwrap(), target, "{name}: 地址方向");
            assert_eq!(data.is_undefined(), target == "_FOREIGN_WORD");
            let RelocationFlags::MachO {
                r_type,
                r_pcrel,
                r_length,
            } = reloc.flags()
            else {
                panic!("非 Mach-O 字段")
            };
            let at = usize::try_from(offset).unwrap();
            let w = u32::from_le_bytes(section.data().unwrap()[at..at + 4].try_into().unwrap());
            rows.push((offset, r_type, r_pcrel, r_length, w));
        }
        rows.sort_by_key(|r| r.0);
        assert_eq!(rows.len(), 2, "{name}");
        let (page, slot) = (rows[0], rows[1]);
        // 从公开 ARM64 Mach-O 编码和实际指令检查页基址、读取宽度和寄存器数据流。
        // 允许合法调度在两条指令之间插入无关操作，不固定任一物理寄存器号。
        assert_eq!((page.2, page.3, slot.2, slot.3), (true, 2, false, 2));
        assert_eq!(page.4 & !31, 0x9000_0000);
        match (page.1, slot.1) {
            (macho::ARM64_RELOC_GOT_LOAD_PAGE21, macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12) => {
                assert_eq!(slot.4 & !1023, 0xf940_0000, "GOT 槽必须按目标指针宽度读取");
            }
            (macho::ARM64_RELOC_PAGE21, macho::ARM64_RELOC_PAGEOFF12)
                if target == "_LOCAL_WORD" =>
            {
                // 单元内不可抢占的定义也允许直接访问：取地址用 ADD，写值可合入 STR。
                let op = slot.4 & !1023;
                assert!(op == 0x9100_0000 || (name == "_write_local" && op == 0xf900_0000));
            }
            other => panic!("{name}: 未按符号的链接属性选取页对：{other:?}"),
        }
        assert_eq!(page.4 & 31, (slot.4 >> 5) & 31);
    }
}

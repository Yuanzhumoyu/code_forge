//! GNU common 成员保存块内偏移；Darwin 的空名 ECOML 则用地址结束本地块。
//! 参考 GDB 14 STABS 手册 Common Blocks 及 Darwin stab.h，整组记录共享同一个数据所有者。
use super::super::*;

pub(super) struct Record {
    pub value: Value,
    pub group: usize,
    pub section: Option<usize>,
}

pub(super) fn read(
    symbol: &Symbol,
    symbols: &[Symbol],
    sections: &[Section],
    directory: &mut Directory,
    current: &mut Option<usize>,
) -> Result<Option<Record>, IrError> {
    let typ = kind(symbol);
    let raw = &symbol.raw;
    let mut value = Value::Literal;
    let mut section = None;
    let group = match typ {
        macho::N_BCOMM => {
            if current.is_some() {
                return Err(error("nested Mach-O STAB common block"));
            }
            if symbol.name.is_empty() || raw.n_sect != 0 || raw.n_value != 0 {
                return Err(error("invalid Mach-O STAB common start"));
            }
            let group = directory.commons.len();
            directory.commons.push(Common {
                start: directory.entries.len(),
                owner: names::symbol(symbols, &symbol.name)?.map(Owner::Symbol),
                local_address: None,
                end_section: None,
            });
            *current = Some(group);
            group
        }
        macho::N_ECOMM => {
            let group = current
                .take()
                .ok_or_else(|| error("orphan Mach-O STAB common end"))?;
            let common = &mut directory.commons[group];
            let name = &directory.entries[common.start].symbol.name;
            if raw.n_value != 0 || (!symbol.name.is_empty() && symbol.name != *name) {
                return Err(error("inconsistent Mach-O STAB common end"));
            }
            if common.owner.is_none() {
                return Err(error("Mach-O STAB common has no link symbol"));
            }
            if raw.n_sect != 0 {
                let ordinal = usize::from(raw.n_sect - 1);
                if ordinal >= sections.len() {
                    return Err(error("invalid Mach-O STAB common section"));
                }
                common.end_section = Some(ordinal);
                section = Some(ordinal);
            }
            group
        }
        macho::N_ECOML if symbol.name.is_empty() => {
            let group = current
                .take()
                .ok_or_else(|| error("orphan Mach-O STAB common end"))?;
            let local_address = address(sections, raw.n_value, Some(raw.n_sect), true)?;
            let common = &mut directory.commons[group];
            common.local_address = Some(local_address);
            common.owner.get_or_insert(Owner::Address(local_address));
            value = Value::Address(local_address);
            group
        }
        macho::N_GSYM | macho::N_LSYM | macho::N_ECOML
            if current.is_some() && !names::is_type(symbol) =>
        {
            let group = current.unwrap();
            if symbol.name.is_empty() || raw.n_sect != 0 {
                return Err(error("invalid Mach-O STAB common member"));
            }
            // 该值由数据块提供基址，不能按普通 GSYM 的零值或普通栈变量处理。
            value = Value::CommonMember;
            group
        }
        _ => return Ok(None),
    };
    Ok(Some(Record {
        value,
        group,
        section,
    }))
}

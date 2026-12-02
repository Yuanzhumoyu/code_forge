//! STAB 的地址、长度、寄存器／栈偏移和文件标记具有不同语义。
//! 参考 Apple ld64-951.9 的 parseStabs 与 SymbolTableAtom，调试目录独立于链接符号。

use forge_ir::IrError;
use object::macho;

use super::{Input, Section, Symbol, atoms, error, output::Layout, symbols::Groups};

mod names;
mod output;
mod parse;

#[derive(Clone, Copy)]
pub(super) struct Address {
    section: usize,
    offset: u64,
}

#[derive(Clone, Copy)]
enum Owner {
    Address(Address),
    Symbol(usize),
}

#[derive(Clone, Copy)]
enum Value {
    Literal,
    Address(Address),
    FunctionStart(usize),
    FunctionLength(usize),
    FunctionEnd(usize),
    CommonMember,
    UnitStart,
    UnitEnd(Option<Address>),
}

#[derive(Clone)]
struct Entry {
    symbol: Symbol,
    value: Value,
    owner: Option<Owner>,
    scope: Option<usize>,
    common: Option<usize>,
    unit: usize,
    // N_OSO 的 other 是 CPU subtype；不能按普通 n_sect 重排。
    section: Option<usize>,
}

#[derive(Clone)]
struct Scope {
    start: Address,
    end: Option<u64>,
    explicit: bool,
}

#[derive(Clone)]
struct Common {
    start: usize,
    owner: Option<Owner>,
    local_address: Option<Address>,
    end_section: Option<usize>,
}

#[derive(Clone, Default)]
pub(super) struct Directory {
    entries: Vec<Entry>,
    scopes: Vec<Scope>,
    commons: Vec<Common>,
}

pub(super) use output::append;
pub(super) use parse::read;

fn address(
    sections: &[Section],
    value: u64,
    ordinal: Option<u8>,
    endpoint: bool,
) -> Result<Address, IrError> {
    if let Some(ordinal) = ordinal {
        let section = ordinal
            .checked_sub(1)
            .map(usize::from)
            .filter(|&index| index < sections.len())
            .ok_or_else(|| error("invalid Mach-O STAB section"))?;
        let header = &sections[section].header;
        let offset = value
            .checked_sub(header.addr)
            .filter(|&offset| offset < header.size || (endpoint && offset == header.size))
            .ok_or_else(|| error("Mach-O STAB address lies outside its section"))?;
        return Ok(Address { section, offset });
    }
    // N_FUN 的非零 other 标记函数开始，不保证是实际段号；用对象地址定位。
    // 先找段内部，只有没有内部候选时才考虑一过尾地址，避免边界归属歧义。
    for include_end in [false, true] {
        if include_end && !endpoint {
            break;
        }
        let mut found = None;
        for (section, data) in sections.iter().enumerate() {
            let Some(offset) = value.checked_sub(data.header.addr) else {
                continue;
            };
            if offset < data.header.size || (include_end && offset == data.header.size) {
                if found.is_some() {
                    return Err(error("ambiguous Mach-O STAB address"));
                }
                found = Some(Address { section, offset });
            }
        }
        if let Some(found) = found {
            return Ok(found);
        }
    }
    Err(error("Mach-O STAB address has no section"))
}

fn constant(name: &[u8]) -> bool {
    !matches!(name.first(), Some(b'+' | b'-'))
        && names::descriptor(name).is_some_and(|(_, value)| value.starts_with(b"c="))
}

fn kind(symbol: &Symbol) -> macho::SymbolStab {
    macho::SymbolStab(symbol.raw.n_type.0)
}

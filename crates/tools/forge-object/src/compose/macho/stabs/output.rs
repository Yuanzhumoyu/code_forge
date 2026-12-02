//! 调试附属项只随原定义生存，不能把输家的行号／类型移植到获胜弱定义。

use super::*;
use std::collections::HashMap;

mod common;
mod owners;

#[derive(Clone, Copy)]
struct Position {
    section: u8,
    value: u64,
}

struct Function {
    start: Position,
    end: Position,
    original_end: u64,
}

fn position(
    input: usize,
    address: Address,
    endpoint: bool,
    layout: &Layout,
    atoms: &atoms::Plan,
) -> Result<Option<Position>, IrError> {
    // 一过尾地址属于前一段内容，不能在相邻 atom 起点处误选下一函数。
    let offset = if endpoint && address.offset != 0 {
        address.offset - 1
    } else {
        address.offset
    };
    if !atoms.original_live(input, address.section, offset)? {
        return Ok(None);
    }
    let Some((owner, section, offset)) = atoms.translate(input, address.section, offset)? else {
        return Ok(None);
    };
    let location = layout.sections[owner][section];
    Ok(Some(Position {
        section: location.ordinal,
        value: location.addr + offset + u64::from(endpoint && address.offset != 0),
    }))
}

fn function(
    input: usize,
    scope: &Scope,
    layout: &Layout,
    atoms: &atoms::Plan,
) -> Result<Option<Function>, IrError> {
    let id = atoms.locate(input, scope.start.section, scope.start.offset)?;
    let (_, atom_end) = atoms.bounds(id);
    let end = scope.end.unwrap_or(atom_end);
    if end < scope.start.offset {
        return Err(error("Mach-O STAB function has reversed range"));
    }
    // 所有原始范围均检查；即使函数稍后被淘汰，也不能掩盖坏长度和行号。
    let mut offset = scope.start.offset;
    while offset < end {
        let id = atoms.locate(input, scope.start.section, offset)?;
        let (_, limit) = atoms.bounds(id);
        if limit <= offset {
            return Err(error("Mach-O STAB function range has no content"));
        }
        offset = limit.min(end);
    }
    let Some(start) = position(input, scope.start, false, layout, atoms)? else {
        return Ok(None);
    };
    let mut offset = scope.start.offset;
    while offset < end {
        let id = atoms.locate(input, scope.start.section, offset)?;
        if !atoms.original_live(input, scope.start.section, offset)? {
            return Err(error("Mach-O STAB function crosses discarded content"));
        }
        offset = atoms.bounds(id).1.min(end);
    }
    let end_position = if end == scope.start.offset {
        start
    } else {
        position(
            input,
            Address {
                section: scope.start.section,
                offset: end,
            },
            true,
            layout,
            atoms,
        )?
        .ok_or_else(|| error("Mach-O STAB function end was discarded"))?
    };
    if end_position.section != start.section || end_position.value < start.value {
        return Err(error("Mach-O STAB function output range is inconsistent"));
    }
    Ok(Some(Function {
        start,
        end: end_position,
        original_end: end,
    }))
}

pub(in super::super) fn append(
    inputs: &[Input],
    layout: &Layout,
    atoms: &atoms::Plan,
    symbols: &mut Vec<Symbol>,
    maps: &mut [Vec<Option<u32>>],
    groups: &mut Groups,
) -> Result<(), IrError> {
    let mut output = Vec::new();
    let mut names = HashMap::<&[u8], usize>::new();
    for symbol in symbols
        .iter()
        .filter(|symbol| symbol.raw.n_type.typ() != macho::N_INDR)
    {
        *names.entry(&symbol.name).or_default() += 1;
    }
    let bindings = if inputs.iter().any(|file| !file.stabs.commons.is_empty()) {
        owners::bindings(inputs, layout, atoms, symbols, maps)?
    } else {
        owners::Bindings::new()
    };
    for (input, file) in inputs.iter().enumerate() {
        let directory = &file.stabs;
        let functions = directory
            .scopes
            .iter()
            .map(|scope| function(input, scope, layout, atoms))
            .collect::<Result<Vec<_>, _>>()?;
        let commons = directory
            .commons
            .iter()
            .map(|block| {
                let owner = block
                    .owner
                    .ok_or_else(|| error("Mach-O STAB common has no owner"))?;
                let data = owners::resolve(input, owner, inputs, layout, atoms)?;
                common::plan(input, block, data, inputs, &names, &bindings)
            })
            .collect::<Result<Vec<_>, _>>()?;
        // 外部别名可提供地址；同单元的地址优先，避免比较来自不同对象的原始基址。
        let mut representatives: HashMap<usize, ((bool, u64), Position)> = HashMap::new();
        let mut starts = Vec::new();
        for (index, entry) in directory.entries.iter().enumerate() {
            // 值的位置必须在原函数内，包括已经淘汰的函数；不能先过滤后校验。
            if let (Some(scope), Value::Address(address)) = (entry.scope, entry.value) {
                let original = &directory.scopes[scope];
                let end = original.end.unwrap_or(
                    atoms
                        .bounds(atoms.locate(
                            input,
                            original.start.section,
                            original.start.offset,
                        )?)
                        .1,
                );
                if matches!(
                    kind(&entry.symbol),
                    macho::N_LBRAC | macho::N_RBRAC | macho::N_SLINE
                ) && (address.section != original.start.section
                    || address.offset < original.start.offset
                    || address.offset > end)
                {
                    return Err(error("Mach-O STAB line/block exceeds function range"));
                }
            }
            let member_value = if let Value::CommonMember = entry.value {
                let group = entry.common.unwrap();
                Some(common::member(
                    &commons[group],
                    entry.symbol.raw.n_value,
                    layout,
                    atoms,
                )?)
            } else {
                None
            };
            if kind(&entry.symbol) == macho::N_LENG
                && let Some(group) = entry.common
            {
                let previous = &directory.entries[index - 1];
                if matches!(previous.value, Value::CommonMember) {
                    common::length(
                        &commons[group],
                        previous.symbol.raw.n_value,
                        entry.symbol.raw.n_value,
                    )?;
                }
            }
            if entry.scope.is_some_and(|scope| functions[scope].is_none()) {
                continue;
            }
            if entry.common.is_some_and(|group| !commons[group].live) {
                continue;
            }
            let owner = entry
                .owner
                .map(|owner| owners::resolve(input, owner, inputs, layout, atoms))
                .transpose()?;
            if let Some(data) = owner {
                if !data.live {
                    continue;
                }
                if kind(&entry.symbol) == macho::N_GSYM
                    && let Some(Owner::Symbol(index)) = entry.owner
                {
                    owners::unambiguous(&file.symbols[index].name, &names)?;
                }
            }
            let original = match entry.value {
                Value::FunctionStart(scope)
                | Value::FunctionLength(scope)
                | Value::FunctionEnd(scope) => Some((input, directory.scopes[scope].start)),
                Value::Address(address) => Some((input, address)),
                _ => owner
                    .or_else(|| entry.common.map(|group| commons[group]))
                    .and_then(|data| data.address.map(|address| (data.input, address))),
            };
            let mut mapped = owner
                .or_else(|| entry.common.map(|group| commons[group]))
                .and_then(|data| data.position);
            let mut symbol = entry.symbol.clone();
            if let Some(section) = entry.section {
                symbol.raw.n_sect = layout.sections[input][section].ordinal;
            }
            match entry.value {
                Value::Literal => {}
                Value::CommonMember => symbol.raw.n_value = member_value.unwrap(),
                Value::Address(address) => {
                    let endpoint = entry.scope.is_some_and(|scope| {
                        address.section == directory.scopes[scope].start.section
                            && functions[scope]
                                .as_ref()
                                .is_some_and(|function| address.offset == function.original_end)
                            && matches!(
                                kind(&symbol),
                                macho::N_LBRAC | macho::N_RBRAC | macho::N_SLINE
                            )
                    });
                    let Some(position) = position(input, address, endpoint, layout, atoms)? else {
                        continue;
                    };
                    symbol.raw.n_value = position.value;
                    symbol.raw.n_sect = position.section;
                    mapped = Some(position);
                }
                Value::FunctionStart(scope) => {
                    let function = functions[scope].as_ref().unwrap();
                    symbol.raw.n_value = function.start.value;
                    if kind(&symbol) != macho::N_FUN {
                        symbol.raw.n_sect = function.start.section;
                    }
                    mapped = Some(function.start);
                }
                Value::FunctionLength(scope) => {
                    let function = functions[scope].as_ref().unwrap();
                    symbol.raw.n_value = function.end.value - function.start.value;
                    mapped = Some(function.start);
                }
                Value::FunctionEnd(scope) => {
                    let function = functions[scope].as_ref().unwrap();
                    symbol.raw.n_value = function.start.value;
                    symbol.raw.n_sect = function.start.section;
                    mapped = Some(function.start);
                }
                Value::UnitStart => {
                    starts.push((output.len(), entry.unit));
                    symbol.raw.n_value = 0;
                    symbol.raw.n_sect = 0;
                }
                Value::UnitEnd(Some(address)) => {
                    // 文件结束地址是一过尾位置；必须归属前一个 atom，不能误移到相邻定义。
                    if let Some(position) = position(input, address, true, layout, atoms)? {
                        symbol.raw.n_value = position.value;
                        symbol.raw.n_sect = position.section;
                    } else {
                        // 末尾定义被淘汰后仍保留文件结束标记，避免产生未闭合的翻译单元。
                        symbol.raw.n_value = 0;
                        symbol.raw.n_sect = 1;
                    }
                }
                Value::UnitEnd(None) => {}
            }
            if let (Some((source, original)), Some(position)) = (original, mapped) {
                let object_address =
                    inputs[source].sections[original.section].header.addr + original.offset;
                let key = (source != input, object_address);
                let current = representatives.entry(entry.unit).or_insert((key, position));
                if key < current.0 {
                    *current = (key, position);
                }
            }
            output.push(symbol);
        }
        // SO 的代表地址依赖后续存活记录；仅在物化结束后补写标记，不重新运行所有权过滤。
        for (index, unit) in starts {
            if let Some((_, position)) = representatives.get(&unit) {
                output[index].raw.n_value = position.value;
                output[index].raw.n_sect = position.section;
            }
        }
    }
    let count = u32::try_from(output.len()).map_err(error)?;
    let locals = groups.locals;
    groups.locals = locals
        .checked_add(count)
        .ok_or_else(|| error("Mach-O STAB symbol count overflow"))?;
    for map in maps {
        for index in map.iter_mut().flatten() {
            if *index >= locals {
                *index = index
                    .checked_add(count)
                    .ok_or_else(|| error("Mach-O STAB symbol index overflow"))?;
            }
        }
    }
    // 与 ld64 同样将有序 STAB 放在普通局部符号之后，仍属于连续的 local 区间。
    symbols.splice(locals as usize..locals as usize, output);
    Ok(())
}

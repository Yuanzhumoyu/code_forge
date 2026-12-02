//! 完整读取作用域后才允许 atom 选择；输家的坏地址和未闭合目录同样报错。

use super::*;

mod common;

pub(in super::super) fn read(
    sections: &[Section],
    symbols: &[Symbol],
    records: Vec<Symbol>,
) -> Result<Directory, IrError> {
    let mut directory = Directory::default();
    let mut scope: Option<usize> = None;
    let mut blocks: Vec<(u64, u16)> = Vec::new();
    // include 可嵌套且类型编号依赖出现顺序；保留栈及原始记录，不按函数所有者删 header。
    let mut includes = Vec::new();
    let mut common = None;
    let mut unit = 0usize;
    let mut body = false;
    for symbol in records {
        let typ = kind(&symbol);
        let raw = &symbol.raw;
        let mut value = Value::Literal;
        let mut owner = None;
        let mut section = None;
        let mut context = scope;
        let mut group = None;
        let mut next_unit = false;
        if let Some(record) = common::read(&symbol, symbols, sections, &mut directory, &mut common)?
        {
            value = record.value;
            section = record.section;
            group = Some(record.group);
            context = None;
            body = true;
        } else {
            match typ {
                macho::N_BNSYM => {
                    if scope.is_some() || !blocks.is_empty() || common.is_some() {
                        return Err(error("nested Mach-O STAB function scope"));
                    }
                    let start = address(sections, raw.n_value, Some(raw.n_sect), true)?;
                    let index = directory.scopes.len();
                    directory.scopes.push(Scope {
                        start,
                        end: None,
                        explicit: true,
                    });
                    scope = Some(index);
                    context = scope;
                    value = Value::FunctionStart(index);
                    body = true;
                }
                macho::N_FUN if constant(&symbol.name) => {
                    if raw.n_sect != 0 {
                        return Err(error("invalid Mach-O STAB constant marker"));
                    }
                    context = None;
                }
                macho::N_FUN if !symbol.name.is_empty() => {
                    if raw.n_sect == 0 || !blocks.is_empty() || common.is_some() {
                        return Err(error("invalid Mach-O STAB function start"));
                    }
                    let start = address(sections, raw.n_value, None, true)?;
                    let index = if let Some(index) = scope {
                        let previous: &mut Scope = &mut directory.scopes[index];
                        if previous.explicit {
                            if previous.start.section != start.section
                                || previous.start.offset != start.offset
                            {
                                return Err(error("Mach-O STAB function differs from BNSYM"));
                            }
                            index
                        } else {
                            if previous.start.section == start.section
                                && start.offset >= previous.start.offset
                            {
                                previous.end.get_or_insert(start.offset);
                            }
                            let index = directory.scopes.len();
                            directory.scopes.push(Scope {
                                start,
                                end: None,
                                explicit: false,
                            });
                            index
                        }
                    } else {
                        let index = directory.scopes.len();
                        directory.scopes.push(Scope {
                            start,
                            end: None,
                            explicit: false,
                        });
                        index
                    };
                    scope = Some(index);
                    context = scope;
                    value = Value::FunctionStart(index);
                    body = true;
                }
                macho::N_FUN => {
                    let index = scope.ok_or_else(|| error("orphan Mach-O STAB function length"))?;
                    if raw.n_sect != 0 || !blocks.is_empty() || common.is_some() {
                        return Err(error("invalid Mach-O STAB function end"));
                    }
                    let function = &mut directory.scopes[index];
                    let end = function
                        .start
                        .offset
                        .checked_add(raw.n_value)
                        .filter(|&end| end <= sections[function.start.section].header.size)
                        .ok_or_else(|| error("Mach-O STAB function length exceeds section"))?;
                    if function.end.replace(end).is_some() {
                        return Err(error("duplicate Mach-O STAB function length"));
                    }
                    value = Value::FunctionLength(index);
                    if !function.explicit {
                        scope = None;
                    }
                }
                macho::N_ENSYM => {
                    let index = scope.ok_or_else(|| error("orphan Mach-O STAB ENSYM"))?;
                    let function = &mut directory.scopes[index];
                    if !function.explicit || !blocks.is_empty() || common.is_some() {
                        return Err(error("invalid Mach-O STAB ENSYM scope"));
                    }
                    let end = address(sections, raw.n_value, Some(raw.n_sect), true)?;
                    if end.section != function.start.section || end.offset < function.start.offset {
                        return Err(error("Mach-O STAB ENSYM differs from function"));
                    }
                    // ld64 输出 ENSYM 的函数起点；汇编输入也可使用传统的结束地址。
                    if end.offset != function.start.offset {
                        if function
                            .end
                            .is_some_and(|length_end| length_end != end.offset)
                        {
                            return Err(error("Mach-O STAB ENSYM and function length disagree"));
                        }
                        function.end = Some(end.offset);
                    }
                    value = Value::FunctionEnd(index);
                    scope = None;
                }
                macho::N_LBRAC | macho::N_RBRAC | macho::N_SLINE => {
                    let index = scope;
                    if typ != macho::N_SLINE && index.is_none() {
                        return Err(error("orphan Mach-O STAB lexical scope"));
                    }
                    let position = address(
                        sections,
                        raw.n_value,
                        (raw.n_sect != 0).then_some(raw.n_sect),
                        true,
                    )?;
                    if let Some(index) = index {
                        let start = directory.scopes[index].start;
                        if position.section != start.section || position.offset < start.offset {
                            return Err(error("Mach-O STAB line/block lies outside function"));
                        }
                    }
                    if typ == macho::N_LBRAC {
                        blocks.push((position.offset, raw.n_desc.0));
                    } else if typ == macho::N_RBRAC {
                        let (start, level) = blocks
                            .pop()
                            .ok_or_else(|| error("orphan Mach-O STAB right bracket"))?;
                        if raw.n_desc.0 != level || position.offset < start {
                            return Err(error("inconsistent Mach-O STAB lexical scope"));
                        }
                    }
                    value = Value::Address(position);
                    if scope.is_none() {
                        owner = Some(Owner::Address(position));
                    }
                }
                macho::N_STSYM | macho::N_LCSYM | macho::N_ENTRY => {
                    let position = address(sections, raw.n_value, Some(raw.n_sect), true)?;
                    value = Value::Address(position);
                    owner = Some(Owner::Address(position));
                    // 静态数据可位于另一 atom；其目录随该数据生存，不继承外层函数的淘汰状态。
                    context = None;
                    body = true;
                }
                macho::N_GSYM => {
                    if symbol.name.is_empty() || raw.n_value != 0 || raw.n_sect != 0 {
                        return Err(error("invalid Mach-O STAB global declaration"));
                    }
                    let name = names::global_name(&symbol.name);
                    let index = names::symbol(symbols, &name)?
                        .ok_or_else(|| error("Mach-O STAB global has no link symbol"))?;
                    owner = Some(Owner::Symbol(index));
                    context = None;
                    body = true;
                }
                macho::N_SO => {
                    if !includes.is_empty() || common.is_some() {
                        return Err(error("unclosed Mach-O STAB translation-unit scope"));
                    }
                    if let Some(index) = scope {
                        if directory.scopes[index].explicit || !blocks.is_empty() {
                            return Err(error("unclosed Mach-O STAB function scope"));
                        }
                        scope = None;
                    }
                    context = None;
                    if !symbol.name.is_empty() {
                        if body {
                            unit += 1;
                            body = false;
                        }
                        if raw.n_sect != 0 || raw.n_value != 0 {
                            address(
                                sections,
                                raw.n_value,
                                (raw.n_sect != 0).then_some(raw.n_sect),
                                true,
                            )?;
                        }
                        value = Value::UnitStart;
                    } else {
                        if raw.n_value != 0 || raw.n_sect > 1 {
                            let position = address(
                                sections,
                                raw.n_value,
                                (raw.n_sect != 0).then_some(raw.n_sect),
                                true,
                            )?;
                            value = Value::UnitEnd(Some(position));
                        } else {
                            // ld64 的空 SO 使用 other=1、value=0 表示文件结束；other 此处是标记。
                            value = Value::UnitEnd(None);
                        }
                        next_unit = true;
                    }
                }
                macho::N_BINCL => {
                    if symbol.name.is_empty() {
                        return Err(error("invalid Mach-O STAB include name"));
                    }
                    includes.push(directory.entries.len());
                    context = None;
                }
                macho::N_EINCL => {
                    includes
                        .pop()
                        .ok_or_else(|| error("orphan Mach-O STAB include end"))?;
                    context = None;
                }
                macho::N_SOL => {
                    if raw.n_value != 0 || raw.n_sect != 0 {
                        let position = address(
                            sections,
                            raw.n_value,
                            (raw.n_sect != 0).then_some(raw.n_sect),
                            true,
                        )?;
                        value = Value::Address(position);
                    }
                }
                macho::N_LENG => {
                    let previous = directory
                        .entries
                        .last()
                        .ok_or_else(|| error("orphan Mach-O STAB length"))?;
                    owner = previous.owner;
                    context = previous.scope;
                    group = previous.common;
                    if raw.n_sect != 0 {
                        section = previous.section;
                    }
                }
                macho::N_LSYM if names::is_type(&symbol) => {
                    // header 中的类型可被别的单元通过 EXCL 引用，与原函数／common 数据生存期无关。
                    context = None;
                }
                macho::N_SSYM => {
                    // 结构／联合成员的值是类型内部偏移，不能随某个实例或弱函数淘汰。
                    context = None;
                }
                macho::N_PC | macho::N_RSYM | macho::N_LSYM | macho::N_PSYM => {}
                macho::N_EXCL => {
                    if symbol.name.is_empty() {
                        return Err(error("invalid Mach-O STAB include name"));
                    }
                    context = None;
                }
                macho::N_FNAME
                | macho::N_OPT
                | macho::N_PARAMS
                | macho::N_VERSION
                | macho::N_OLEVEL
                | macho::N_OSO
                | macho::N_AST
                | macho::N_LIB => {
                    context = None;
                }
                _ => return Err(error("unsupported Mach-O STAB type")),
            }
        }
        // 栈偏移／寄存器仍是原始位模式。只有明确属于当前作用域的非零段号才重排。
        if matches!(value, Value::Literal) && typ != macho::N_OSO && section.is_none() {
            if let Some(index) = context {
                if raw.n_sect != 0 {
                    let current = directory.scopes[index].start.section;
                    if usize::from(raw.n_sect) != current + 1 {
                        return Err(error("Mach-O STAB metadata section differs from scope"));
                    }
                    section = Some(current);
                }
            } else if raw.n_sect != 0 {
                return Err(error("Mach-O STAB metadata has an unexpected section"));
            }
        }
        directory.entries.push(Entry {
            symbol,
            value,
            owner,
            scope: context,
            common: group,
            unit,
            section,
        });
        if next_unit {
            unit += 1;
            body = false;
        }
    }
    if scope.is_some_and(|index| directory.scopes[index].explicit)
        || !blocks.is_empty()
        || !includes.is_empty()
        || common.is_some()
    {
        return Err(error("unclosed Mach-O STAB scope"));
    }
    Ok(directory)
}

//! 原始 nlist 是唯一身份来源，不能用通用读取器对 ltmp 名称的启发式分类。

use std::collections::HashMap;

use forge_ir::IrError;
use object::macho;

use super::{Input, Symbol, aliases, atoms, error, output::Layout};

pub(super) struct Groups {
    pub locals: u32,
    pub defined: u32,
    pub undefined: u32,
}

type Plan = (Vec<Symbol>, Vec<Vec<Option<u32>>>, Groups);

pub(super) fn plan(
    inputs: &[Input],
    layout: &Layout,
    atoms: &atoms::Plan,
) -> Result<Plan, IrError> {
    let mut symbols: Vec<Symbol> = Vec::new();
    let mut globals = HashMap::<Vec<u8>, usize>::new();
    let mut maps = Vec::new();
    for (input, file) in inputs.iter().enumerate() {
        let mut map = Vec::new();
        for (index, symbol) in file.symbols.iter().enumerate() {
            let definition = aliases::definition(inputs, (input, index));
            let mut raw = definition.raw;
            let owner = definition.referent.0;
            if raw.n_type.typ() == macho::N_SECT {
                let index = usize::from(raw.n_sect - 1);
                let offset = raw.n_value - inputs[owner].sections[index].header.addr;
                let Some((owner, section, offset)) = atoms.translate(owner, index, offset)? else {
                    if raw.n_type.is_ext() {
                        return Err(error(
                            "public Mach-O interior alias lies in a discarded atom",
                        ));
                    }
                    map.push(None);
                    continue;
                };
                raw.n_value = layout.sections[owner][section].addr + offset;
                raw.n_sect = layout.sections[owner][section].ordinal;
            }
            let new = Symbol {
                name: symbol.name.clone(),
                alias: (raw.n_type.typ() == macho::N_INDR)
                    .then(|| symbol.alias.clone())
                    .flatten(),
                raw,
            };
            let new = if new.raw.n_type.typ() == macho::N_INDR && new.raw.n_type.is_ext() {
                // N_INDR是声明，原生relocation必须引用同名N_UNDF绑定记录。
                // 两者不可按外部名字合成一条，否则LLD会把AliasSymbol当Defined消费。
                symbols.push(new.clone());
                Symbol {
                    name: new.name,
                    alias: None,
                    raw: object::write::macho::Nlist {
                        n_strx: 0,
                        n_type: macho::N_EXT,
                        n_sect: 0,
                        n_desc: macho::SymbolDesc(0),
                        n_value: 0,
                    },
                }
            } else {
                new
            };
            let id = intern(&mut symbols, &mut globals, new)?;
            map.push(Some(u32::try_from(id).map_err(error)?));
        }
        maps.push(map);
    }
    // LC_DYSYMTAB 要求三个连续区间；仅排列目录，所有原始输入索引最后一次重映射。
    let mut order: Vec<_> = (0..symbols.len()).collect();
    // LLD按目录顺序创建别名；未知目标的链先交付内层声明，再交付外层声明。
    // 深度来自完整名字图，不递归排序，也不把多个层次扁平化丢掉中间可见性。
    order.sort_by_key(|&i| {
        (
            group(&symbols[i]),
            symbols[i].alias.as_ref().map_or(0, |a| a.depth),
        )
    });
    let mut indices = vec![0; symbols.len()];
    for (index, &id) in order.iter().enumerate() {
        indices[id] = u32::try_from(index).map_err(error)?;
    }
    let mut groups = Groups {
        locals: 0,
        defined: 0,
        undefined: 0,
    };
    for symbol in &symbols {
        match group(symbol) {
            0 => groups.locals += 1,
            1 => groups.defined += 1,
            _ => groups.undefined += 1,
        }
    }
    for map in &mut maps {
        for value in map.iter_mut().flatten() {
            *value = indices[*value as usize];
        }
    }
    let mut slots: Vec<_> = symbols.into_iter().map(Some).collect();
    let symbols = order
        .into_iter()
        .map(|id| slots[id].take().unwrap())
        .collect();
    Ok((symbols, maps, groups))
}

fn intern(
    symbols: &mut Vec<Symbol>,
    globals: &mut HashMap<Vec<u8>, usize>,
    new: Symbol,
) -> Result<usize, IrError> {
    let shared = new.raw.n_type.is_ext() && !new.name.is_empty();
    if let Some(&id) = globals.get(&new.name).filter(|_| shared) {
        merge(&mut symbols[id], new)?;
        Ok(id)
    } else {
        let id = symbols.len();
        if shared {
            globals.insert(new.name.clone(), id);
        }
        symbols.push(new);
        Ok(id)
    }
}

fn group(symbol: &Symbol) -> u8 {
    if !symbol.raw.n_type.is_ext() {
        0
    } else if matches!(symbol.raw.n_type.typ(), macho::N_UNDF | macho::N_INDR) {
        2
    } else {
        1
    }
}

fn merge(old: &mut Symbol, mut new: Symbol) -> Result<(), IrError> {
    let old_defined = old.raw.n_type.typ() != macho::N_UNDF;
    let new_defined = new.raw.n_type.typ() != macho::N_UNDF;
    if old_defined && new_defined {
        let weak = new.raw.n_desc.contains(macho::N_WEAK_DEF);
        let old_weak = old.raw.n_desc.contains(macho::N_WEAK_DEF);
        if old_weak && !weak {
            std::mem::swap(old, &mut new);
        } else if old_weak && weak {
            // LLD同级弱定义保留首个内容；任一默认可见定义都应保持可导出。
            if !new.raw.n_type.is_pext() {
                old.raw.n_type = macho::SymbolFlags(old.raw.n_type.0 & !macho::N_PEXT.0);
            }
            if !new.raw.n_desc.contains(macho::N_WEAK_REF) {
                old.raw.n_desc = macho::SymbolDesc(old.raw.n_desc.0 & !macho::N_WEAK_REF.0);
            }
        } else if !weak {
            return Err(error(format!(
                "duplicate Mach-O definition: {}",
                String::from_utf8_lossy(&old.name)
            )));
        }
        old.raw.n_desc |= macho::SymbolDesc(
            new.raw.n_desc.0 & (macho::N_NO_DEAD_STRIP.0 | macho::REFERENCED_DYNAMICALLY.0),
        );
        return Ok(());
    }
    let private = old.raw.n_type.is_pext() || new.raw.n_type.is_pext();
    if !old_defined && new_defined {
        std::mem::swap(old, &mut new);
    } else if !old_defined && !new_defined {
        let ignored = macho::N_WEAK_REF.0 | macho::N_NO_DEAD_STRIP.0 | 0x0f00;
        if old.raw.n_desc.0 & !ignored != new.raw.n_desc.0 & !ignored {
            return Err(error(
                "incompatible Mach-O undefined symbol reference attributes",
            ));
        }
        // common 的 n_value 是大小，n_desc 的四位指数是对齐，两者分别取最大。
        // 普通未定义引用不能擦掉已经观察到的暂定定义。
        let align = old
            .raw
            .n_desc
            .common_alignment()
            .max(new.raw.n_desc.common_alignment());
        old.raw.n_value = old.raw.n_value.max(new.raw.n_value);
        old.raw.n_desc = old.raw.n_desc.with_common_alignment(align);
        old.raw.n_desc |= macho::SymbolDesc(new.raw.n_desc.0 & macho::N_NO_DEAD_STRIP.0);
        if !new.raw.n_desc.contains(macho::N_WEAK_REF) {
            old.raw.n_desc = macho::SymbolDesc(old.raw.n_desc.0 & !macho::N_WEAK_REF.0);
        }
    }
    if private {
        old.raw.n_type |= macho::N_PEXT;
    }
    old.raw.n_desc |= macho::SymbolDesc(new.raw.n_desc.0 & macho::N_NO_DEAD_STRIP.0);
    Ok(())
}

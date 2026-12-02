//! N_INDR的载荷是名字，不是地址；已知目标共享原始定义身份，未知目标留给后续链接。
//! 名字图先完整校验，解析采用显式工作栈，别名链长度不消耗宿主调用栈。
use super::{Input, Symbol, error};
use forge_ir::IrError;
use object::{macho, write::macho::Nlist};
use std::collections::{HashMap, HashSet};

pub(super) type Id = (usize, usize);

#[derive(Clone)]
pub(super) struct Alias {
    pub target: Vec<u8>,
    pub resolved: Option<Id>,
    pub depth: usize,
    pub private: bool,
}

pub(super) struct Definition<'a> {
    pub name: &'a [u8],
    pub raw: Nlist,
    pub referent: Id,
}

pub(super) fn definition(inputs: &[Input], id: Id) -> Definition<'_> {
    let symbol = &inputs[id.0].symbols[id.1];
    let referent = symbol
        .alias
        .as_ref()
        .and_then(|alias| alias.resolved)
        .unwrap_or(id);
    let mut raw = inputs[referent.0].symbols[referent.1].raw.clone();
    if referent != id {
        // LLD aliasDefined继承目标的弱性和保活属性，别名只额外施加private_extern。
        // 不使用N_INDR声明的描述符伪造目标定义属性。
        raw.n_type |= macho::N_EXT;
        if symbol.alias.as_ref().is_some_and(|alias| alias.private) {
            raw.n_type |= macho::N_PEXT;
        }
    }
    Definition {
        name: &symbol.name,
        raw,
        referent,
    }
}

fn rank(symbol: &Symbol) -> u8 {
    if symbol.raw.n_type.typ() == macho::N_UNDF {
        u8::from(symbol.raw.n_value != 0)
    } else if symbol.raw.n_desc.contains(macho::N_WEAK_DEF) {
        2
    } else {
        3
    }
}

pub(super) fn resolve(inputs: &mut [Input]) -> Result<(), IrError> {
    let mut definitions = HashMap::<Vec<u8>, Id>::new();
    let mut aliases = HashMap::<Vec<u8>, Id>::new();
    let mut declarations = Vec::new();
    for (input, file) in inputs.iter().enumerate() {
        for (index, symbol) in file
            .symbols
            .iter()
            .enumerate()
            .filter(|(_, s)| s.raw.n_type.is_ext())
        {
            let id = (input, index);
            if symbol.alias.is_some() {
                aliases.entry(symbol.name.clone()).or_insert(id);
                declarations.push(id);
            } else {
                let old = definitions.get(&symbol.name).copied();
                if old.is_none_or(|old| rank(symbol) > rank(&inputs[old.0].symbols[old.1])) {
                    definitions.insert(symbol.name.clone(), id);
                }
            }
        }
    }
    let mut results = HashMap::<Id, (Option<Id>, usize, bool)>::new();
    for &start in &declarations {
        let mut path = Vec::new();
        let mut visiting = HashSet::new();
        let mut current = start;
        let (resolved, mut depth, mut private) = loop {
            if let Some(&resolved) = results.get(&current) {
                break resolved;
            }
            if !visiting.insert(current) {
                return Err(error("cyclic Mach-O symbol alias"));
            }
            path.push(current);
            let target = &inputs[current.0].symbols[current.1]
                .alias
                .as_ref()
                .unwrap()
                .target;
            if let Some(&id) = definitions.get(target)
                && inputs[id.0].symbols[id.1].raw.n_type.typ() != macho::N_UNDF
            {
                break (Some(id), 0, inputs[id.0].symbols[id.1].raw.n_type.is_pext());
            }
            if let Some(&next) = aliases.get(target) {
                current = next;
            } else {
                // 未定义或common目标没有地址；保留N_INDR名字供后续链接，不能变成另一common。
                break (None, 0, false);
            }
        };
        for id in path.into_iter().rev() {
            depth += 1;
            private |= inputs[id.0].symbols[id.1].raw.n_type.is_pext();
            results.insert(id, (resolved, depth, private));
        }
    }
    for id in declarations {
        let alias = inputs[id.0].symbols[id.1].alias.as_mut().unwrap();
        (alias.resolved, alias.depth, alias.private) = results[&id];
    }
    Ok(())
}

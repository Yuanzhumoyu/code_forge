//! 普通定义随自己的 atom 生存；已解析别名使用共享名字图中的真实 referent。
use super::*;
use crate::compose::macho::aliases;

#[derive(Clone, Copy)]
pub(super) struct Data {
    pub input: usize,
    pub address: Option<Address>,
    pub size: Option<u64>,
    pub live: bool,
    pub position: Option<Position>,
}

pub(super) type Bindings = HashMap<(usize, usize), Data>;

pub(super) fn bindings(
    inputs: &[Input],
    layout: &Layout,
    atoms: &atoms::Plan,
    symbols: &[Symbol],
    maps: &[Vec<Option<u32>>],
) -> Result<Bindings, IrError> {
    let mut definitions = HashMap::new();
    for (input, file) in inputs.iter().enumerate() {
        for (index, _) in file.symbols.iter().enumerate() {
            let Some(id) = maps[input][index] else {
                continue;
            };
            if aliases::definition(inputs, (input, index)).raw.n_type.typ() != macho::N_SECT {
                continue;
            }
            let data = resolve(input, Owner::Symbol(index), inputs, layout, atoms)?;
            if let Some(position) = data.position {
                let raw = &symbols[id as usize].raw;
                if raw.n_type.typ() == macho::N_SECT
                    && raw.n_sect == position.section
                    && raw.n_value == position.value
                {
                    definitions.insert(id, data);
                }
            }
        }
    }
    let mut result = Bindings::new();
    for (input, map) in maps.iter().enumerate() {
        for (index, id) in map.iter().enumerate() {
            let Some(id) = id else {
                continue;
            };
            if let Some(&data) = definitions.get(id) {
                result.insert((input, index), data);
            } else {
                let raw = &symbols[*id as usize].raw;
                if raw.n_type.typ() == macho::N_UNDF {
                    result.insert(
                        (input, index),
                        Data {
                            input,
                            address: None,
                            size: (raw.n_value != 0).then_some(raw.n_value),
                            live: true,
                            position: None,
                        },
                    );
                }
            }
        }
    }
    Ok(result)
}

pub(super) fn resolve(
    input: usize,
    owner: Owner,
    inputs: &[Input],
    layout: &Layout,
    atoms: &atoms::Plan,
) -> Result<Data, IrError> {
    let (input, address, size) = match owner {
        Owner::Address(address) => (input, Some(address), None),
        Owner::Symbol(index) => {
            let definition = aliases::definition(inputs, (input, index));
            let input = definition.referent.0;
            let raw = definition.raw;
            if raw.n_type.typ() == macho::N_SECT {
                let section = usize::from(raw.n_sect - 1);
                (
                    input,
                    Some(Address {
                        section,
                        offset: raw.n_value - inputs[input].sections[section].header.addr,
                    }),
                    None,
                )
            } else {
                // 暂定 common 的值是大小，绝对定义与未解析导入／别名没有段内地址。
                // 保留其名字身份，不能把 N_INDR 的字符串偏移误用作内存地址。
                (
                    input,
                    None,
                    (raw.n_type.typ() == macho::N_UNDF && raw.n_value != 0).then_some(raw.n_value),
                )
            }
        }
    };
    let (size, live, position) = if let Some(address) = address {
        let id = atoms.locate(input, address.section, address.offset)?;
        let size = atoms.bounds(id).1 - address.offset;
        let mapped = position(input, address, false, layout, atoms)?;
        (Some(size), mapped.is_some(), mapped)
    } else {
        (size, true, None)
    };
    Ok(Data {
        input,
        address,
        size,
        live,
        position,
    })
}

pub(super) fn unambiguous(name: &[u8], names: &HashMap<&[u8], usize>) -> Result<(), IrError> {
    // 输出中的关系记录 N_INDR 不参加计数；其同名 N_UNDF 绑定记录是唯一逻辑声明。
    if names.get(name).copied() != Some(1) {
        return Err(error("ambiguous Mach-O STAB global link symbol"));
    }
    Ok(())
}

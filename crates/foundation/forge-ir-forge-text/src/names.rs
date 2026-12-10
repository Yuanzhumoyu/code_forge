//! 值/块命名。

use crate::prelude::*;

/// 值/块命名：值 `%v<idx>`、块 `b<idx>`；入口块参数优先用签名里的名字。
pub(crate) fn build_names(
    func: &Function,
    store: &TypeStore,
    sig: &FunctionSignature,
) -> (SecondaryMap<Value, String>, SecondaryMap<Block, String>) {
    let mut values = SecondaryMap::new();
    let mut blocks = SecondaryMap::new();
    for &b in &func.layout.block_order {
        let name = func
            .block_names
            .get(b)
            .map(|s| store.lookup_str(*s).to_string())
            .unwrap_or_else(|| format!("b{}", b.index()));
        blocks.insert(b, name);
    }
    if let Some(&entry) = func.layout.block_order.first() {
        for (i, &v) in func.dfg.block_param_values(entry).iter().enumerate() {
            let name = sig
                .params
                .get(i)
                .map(|(_, n)| n.to_string())
                .unwrap_or_else(|| format!("arg{i}"));
            values.insert(v, name);
        }
    }
    for &b in &func.layout.block_order {
        for &v in func.dfg.block_param_values(b) {
            if values.get(v).is_none() {
                let name = func
                    .value_names
                    .get(v)
                    .map(|s| store.lookup_str(*s).to_string())
                    .unwrap_or_else(|| format!("v{}", v.index()));
                values.insert(v, name);
            }
        }
        for inst in func.dfg.block_inst_iter(b) {
            for &v in &inst.results {
                if values.get(v).is_none() {
                    let name = func
                        .value_names
                        .get(v)
                        .map(|s| store.lookup_str(*s).to_string())
                        .unwrap_or_else(|| format!("v{}", v.index()));
                    values.insert(v, name);
                }
            }
        }
    }
    (values, blocks)
}

pub(crate) fn value_name(values: &SecondaryMap<Value, String>, v: Value) -> String {
    values
        .get(v)
        .cloned()
        .unwrap_or_else(|| format!("v{}", v.index()))
}

pub(crate) fn block_label(blocks: &SecondaryMap<Block, String>, b: Block) -> String {
    blocks
        .get(b)
        .cloned()
        .unwrap_or_else(|| format!("b{}", b.index()))
}

pub(crate) fn block_name(blocks: &SecondaryMap<Block, String>, b: Block) -> String {
    format!("%{}", blocks.get(b).map(String::as_str).unwrap_or("b?"))
}

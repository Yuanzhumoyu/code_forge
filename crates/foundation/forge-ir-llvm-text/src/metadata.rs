//! metadata 附件、定义与引用文本。

use crate::quote::fmt_quoted;
use forge_ir::ir::dfg::Instruction;
use forge_ir::ir::function::Module;
use std::fmt;

/// 指令尾 metadata 附加：`..., !dbg !N`（LLVM 标准逗号分隔；命名节点输出 `!name`）。
pub(crate) fn fmt_inst_metadata(
    f: &mut fmt::Formatter<'_>,
    instruction: &Instruction,
    module: Option<&Module>,
) -> fmt::Result {
    for am in instruction.metadata() {
        write!(f, ", !{} {}", am.kind.name(), fmt_meta_ref(module, am.node))?;
    }
    Ok(())
}

/// 一组 metadata 附件的文本形态（`, !kind !N`）；供 Forge 打印器复用。
pub fn attached_metadata_text(
    list: &[forge_ir::ir::metadata::AttachedMetadata],
    module: Option<&Module>,
) -> String {
    let mut out = String::new();
    for am in list {
        out.push_str(&format!(
            ", !{} {}",
            am.kind.name(),
            fmt_meta_ref(module, am.node)
        ));
    }
    out
}

/// 指令尾 metadata 的文本形态；供 Forge 打印器复用。
pub fn inst_metadata_text(instruction: &Instruction, module: Option<&Module>) -> String {
    attached_metadata_text(instruction.metadata(), module)
}

/// 模块级 metadata 定义段（命名节点 + 被引用的数字节点），与 LLVM 打印器同源；
/// 供 Forge 打印器复用（Forge 方言的 metadata 语法就是 LLVM 语法）。
pub fn metadata_defs_text(module: &Module) -> String {
    let mut out = String::new();
    for (id, node) in module.metadata_store.iter() {
        for name in module.metadata_store.names_of(id) {
            out.push_str(&format!(
                "!{name} = {}\n",
                fmt_metadata_node(&module.metadata_store, node)
            ));
        }
    }
    let referenced = collect_referenced_metadata(module);
    for (id, node) in module.metadata_store.iter() {
        if !module.metadata_store.names_of(id).is_empty() {
            continue;
        }
        if matches!(node, forge_ir::ir::metadata::MetadataNode::Placeholder)
            && !referenced.contains(&id.0)
        {
            continue;
        }
        out.push_str(&format!(
            "!{} = {}\n",
            id.0,
            fmt_metadata_node(&module.metadata_store, node)
        ));
    }
    out
}

/// metadata 节点引用：命名节点输出 `!name`（name_of 反查），否则 `!N`。
pub(crate) fn fmt_meta_ref(
    module: Option<&Module>,
    id: forge_ir::ir::metadata::MetadataId,
) -> String {
    match module.and_then(|m| m.metadata_store.name_of(id)) {
        Some(name) => format!("!{name}"),
        None => format!("!{}", id.0),
    }
}

/// 收集所有**被引用**的 metadata 节点 id：节点内部引用（含 `Field` 嵌套）、
/// 命名节点内容、以及函数/全局/别名/指令上的挂载（`AttachedMetadata.node`）。
///
/// 用途见 `Display for Module` 里 metadata 段的注释：无人引用的空占位节点不打印。
pub(crate) fn collect_referenced_metadata(module: &Module) -> std::collections::HashSet<u32> {
    use forge_ir::ir::metadata::{MetadataNode, MetadataValue};
    use std::collections::HashSet;

    fn walk_val(v: &MetadataValue, out: &mut HashSet<u32>) {
        match v {
            MetadataValue::Node(id) => {
                out.insert(id.0);
            }
            MetadataValue::Field(_, inner) => walk_val(inner, out),
            _ => {}
        }
    }
    fn walk_node(node: &MetadataNode, out: &mut HashSet<u32>) {
        match node {
            MetadataNode::Leaf(v) => walk_val(v, out),
            MetadataNode::Tuple(vals) => {
                for v in vals {
                    walk_val(v, out);
                }
            }
            MetadataNode::Named { ops, .. } => {
                for v in ops {
                    walk_val(v, out);
                }
            }
            MetadataNode::Placeholder => {}
        }
    }

    let mut out: HashSet<u32> = HashSet::new();
    for (_, node) in module.metadata_store.iter() {
        walk_node(node, &mut out);
    }
    for func in module.iter_functions() {
        for m in func.metadata() {
            out.insert(m.node.0);
        }
        for (_, data) in func.dfg.insts() {
            for m in data.metadata() {
                out.insert(m.node.0);
            }
        }
    }
    for (_, g) in module.iter_globals() {
        for m in g.metadata() {
            out.insert(m.node.0);
        }
    }
    for a in module.iter_global_aliases() {
        for m in a.metadata() {
            out.insert(m.node.0);
        }
    }
    out
}

/// metadata 节点序列化：`!{...}` / `!named(...)`。
pub(crate) fn fmt_metadata_node(
    store: &forge_ir::ir::metadata::MetadataStore,
    node: &forge_ir::ir::metadata::MetadataNode,
) -> String {
    use forge_ir::ir::metadata::MetadataNode;
    match node {
        MetadataNode::Tuple(vals) => format!("!{{{}}}", fmt_metadata_vals(store, vals)),
        MetadataNode::Named {
            name,
            ops,
            distinct,
        } => {
            format!(
                "{}{}{}({})",
                if *distinct { "distinct " } else { "" },
                "!",
                name,
                fmt_metadata_vals(store, ops)
            )
        }
        MetadataNode::Leaf(v) => fmt_metadata_val(store, v),
        // 空洞占位（被引用时才会走到这里）：打印成空 tuple，reparse 得到 `!N = !{}`
        MetadataNode::Placeholder => "!{}".to_string(),
    }
}

fn fmt_metadata_vals(
    store: &forge_ir::ir::metadata::MetadataStore,
    vals: &smallvec::SmallVec<[forge_ir::ir::metadata::MetadataValue; 4]>,
) -> String {
    vals.iter()
        .map(|v| fmt_metadata_val(store, v))
        .collect::<Vec<_>>()
        .join(", ")
}

fn fmt_metadata_val(
    store: &forge_ir::ir::metadata::MetadataStore,
    v: &forge_ir::ir::metadata::MetadataValue,
) -> String {
    use forge_ir::ir::metadata::MetadataValue;
    match v {
        MetadataValue::String(s) => format!("\"{}\"", fmt_quoted(s)),
        MetadataValue::Uint(n) => n.to_string(),
        MetadataValue::Int(n) => n.to_string(),
        MetadataValue::IntBig(b) => b.to_string(),
        MetadataValue::Float(bits) => f64::from_bits(*bits).to_string(),
        MetadataValue::Null => "null".to_string(),
        // key:value 字段——还原 `key: value`（display roundtrip 与 DI 校验）
        MetadataValue::Field(k, inner) => {
            format!("{}: {}", k.as_str(), fmt_metadata_val(store, inner))
        }
        MetadataValue::Node(id) => {
            // 引用：命名节点输出 `!name`（name_of 反查），否则 `!N`；
            // node 是 Leaf 时内联（如 !{!DILocation(...)} 的引用保持 !N）
            match store.name_of(*id) {
                Some(name) => format!("!{name}"),
                None => format!("!{}", id.0),
            }
        }
    }
}

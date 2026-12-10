//! 模块级打印：头部、全局、类型定义。

use crate::prelude::*;

/// 整个模块 → Forge 文本。
pub(crate) fn render_module(module: &Module) -> String {
    let mut out = String::new();
    let layout = module.data_layout();
    let store = module.types.borrow();
    if let Some(triple) = &module.target_triple {
        let _ = writeln!(out, "target triple \"{triple}\"");
    }
    let _ = writeln!(out, "target layout \"{layout}\"");
    if let Some(source) = &module.source_filename {
        let _ = writeln!(out, "source \"{source}\"");
    }
    for asm in &module.module_asm {
        let _ = writeln!(out, "module_asm \"{asm}\"");
    }
    if !out.is_empty() {
        out.push('\n');
    }
    for (_, global) in module.iter_globals() {
        let ty = fmt_type(&store, global.ty);
        let kw = if global.is_constant {
            "constant"
        } else {
            "global"
        };
        let prefix = global_prefix(global);
        let _ = write!(out, "{prefix}{kw} @{}: {ty}", global.name);
        if let Some(init) = &global.init {
            let text = forge_ir_llvm_text::support::global_init::format(&store, global.ty, init);
            let prefix = format!("{ty} ");
            let value = text.strip_prefix(&prefix).unwrap_or(&text);
            let _ = write!(out, " = {value}");
        }
        if global.alignment != 0 {
            let _ = write!(out, ", align({})", global.alignment);
        }
        out.push_str(&forge_ir_llvm_text::support::attached_metadata_text(
            global.metadata(),
            Some(module),
        ));
        out.push('\n');
    }
    for (name, tid) in store.named_structs() {
        if let Some(forge_ir::ir::types::TypeEntry::Struct {
            fields, is_packed, ..
        }) = store.entry_opt(tid)
        {
            let inner = fields
                .iter()
                .map(|f| fmt_type(&store, f.ty))
                .collect::<Vec<_>>()
                .join(", ");
            if *is_packed {
                let _ = writeln!(out, "type %{name} = <{{{inner}}}>");
            } else {
                let _ = writeln!(out, "type %{name} = {{{inner}}}");
            }
        }
    }
    if !store.named_structs().is_empty() {
        out.push('\n');
    }
    for func in module.iter_functions() {
        out.push_str(&function_text(func, &store, Some(module)));
        out.push('\n');
    }
    out.push_str(&forge_ir_llvm_text::support::metadata_defs_text(module));
    out
}

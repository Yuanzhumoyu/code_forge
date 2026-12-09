//! Forge 文本方言的打印机（S1.1b，设计见 `docs/plans/forge-ir-text-syntax.md`）。
//!
//! **本轮只提供显式入口** [`print`]：默认 `Display` 仍输出 LLVM 文本。原因：
//! Forge 方言的解析器要到 S1.1c 才落地，现在切换 `Display` 会让"打印→解析→
//! 打印"的往返测试失去可解析文本。等解析器就绪后，`Display` 与解析器一起切换。
//!
//! 已覆盖：模块头（triple/layout/source/module_asm）、全局、函数/声明、
//! 块与块参数、常量、整数/浮点算术、位运算、比较、选择、转换、内存
//! （load/store/alloca/gep）、调用、copy/freeze，以及 ret/jmp/br/switch/
//! unreachable 终结符。其余构造待 S1.1c 前补齐。

use crate::entity::map::SecondaryMap;
use crate::ir::dfg::ValueDef;
use crate::ir::function::{Function, Module};
use crate::ir::immediate::Immediate;
use crate::ir::opcode::Opcode;
use crate::ir::types::{FunctionSignature, TypeStore};
use crate::{Block, ConstId, TermKind, TypeId, Value};
use std::fmt::Write as _;

/// 显式打印入口。
pub mod print {
    use super::*;

    /// 整个模块 → Forge 文本。
    pub fn module_to_string(module: &Module) -> String {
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
            let _ = write!(out, "{kw} @{}: {ty}", global.name);
            if let Some(init) = &global.init {
                let text = crate::text::display::global_init::format(&store, global.ty, init);
                let prefix = format!("{ty} ");
                let value = text.strip_prefix(&prefix).unwrap_or(&text);
                let _ = write!(out, " = {value}");
            }
            if global.alignment != 0 {
                let _ = write!(out, ", align({})", global.alignment);
            }
            out.push('\n');
        }
        for func in module.iter_functions() {
            out.push_str(&function_text(func, &store, Some(module)));
            out.push('\n');
        }
        out
    }

    /// 单个函数 → Forge 文本。
    pub fn function_to_string(func: &Function) -> String {
        let store = func.types.borrow();
        function_text(func, &store, None)
    }
}

fn fmt_type(store: &TypeStore, ty: TypeId) -> String {
    crate::text::display::fmt_llvm_type(store, ty)
}

/// 值/块命名：值 `%v<idx>`、块 `b<idx>`；入口块参数优先用签名里的名字。
fn build_names(
    func: &Function,
    sig: &FunctionSignature,
) -> (SecondaryMap<Value, String>, SecondaryMap<Block, String>) {
    let mut values = SecondaryMap::new();
    let mut blocks = SecondaryMap::new();
    for &b in &func.layout.block_order {
        blocks.insert(b, format!("b{}", b.index()));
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
                values.insert(v, format!("v{}", v.index()));
            }
        }
        for inst in func.dfg.block_inst_iter(b) {
            for &v in &inst.results {
                if values.get(v).is_none() {
                    values.insert(v, format!("v{}", v.index()));
                }
            }
        }
    }
    (values, blocks)
}

fn function_text(func: &Function, store: &TypeStore, module: Option<&Module>) -> String {
    let sig = store.get_signature(func.signature);
    let (values, blocks) = build_names(func, sig);
    let mut out = String::new();
    let is_decl = func.layout.block_order.is_empty();

    let ret = if sig.returns.len() == 1 {
        fmt_type(store, sig.returns[0])
    } else if sig.returns.is_empty() {
        "void".to_string()
    } else {
        let tys: Vec<String> = sig.returns.iter().map(|t| fmt_type(store, *t)).collect();
        format!("({})", tys.join(", "))
    };
    let params: Vec<String> = sig
        .params
        .iter()
        .enumerate()
        .map(|(i, (ty, name))| {
            let name = if name.as_str().is_empty() {
                format!("v{i}")
            } else {
                name.to_string()
            };
            format!("{} %{name}", fmt_type(store, *ty))
        })
        .collect();
    let kw = if is_decl { "decl" } else { "fn" };
    let _ = write!(out, "{kw} @{}({}) -> {ret}", func.name, params.join(", "));
    let conv = func.calling_convention.to_text();
    if !conv.is_empty() {
        let _ = write!(out, " cc({conv})");
    }
    if is_decl {
        out.push('\n');
        return out;
    }
    out.push_str(" {\n");

    let entry = func.layout.block_order.first().copied();
    for &b in &func.layout.block_order {
        let is_entry = Some(b) == entry;
        if is_entry {
            let _ = writeln!(out, "{}:", block_label(&blocks, b));
        } else {
            let ps: Vec<String> = func
                .dfg
                .block_param_values(b)
                .iter()
                .map(|v| {
                    let ty = func
                        .dfg
                        .value_type(*v)
                        .map(|t| fmt_type(store, t))
                        .unwrap_or_else(|| "void".to_string());
                    format!("{ty} %{}", value_name(&values, *v))
                })
                .collect();
            let _ = writeln!(out, "{}({}):", block_label(&blocks, b), ps.join(", "));
        }
        for inst in func.dfg.block_inst_iter(b) {
            let line = inst_text(func, store, module, inst, &values, &blocks);
            if !line.is_empty() {
                let _ = writeln!(out, "  {line}");
            }
        }
        if let Some(line) = term_text(func, store, module, b, &values, &blocks) {
            let _ = writeln!(out, "  {line}");
        }
    }
    out.push_str("}\n");
    out
}

fn value_name(values: &SecondaryMap<Value, String>, v: Value) -> String {
    values
        .get(v)
        .cloned()
        .unwrap_or_else(|| format!("v{}", v.index()))
}

fn block_label(blocks: &SecondaryMap<Block, String>, b: Block) -> String {
    blocks
        .get(b)
        .cloned()
        .unwrap_or_else(|| format!("b{}", b.index()))
}

fn block_name(blocks: &SecondaryMap<Block, String>, b: Block) -> String {
    format!("%{}", blocks.get(b).map(String::as_str).unwrap_or("b?"))
}

fn const_text(func: &Function, store: &TypeStore, cid: ConstId, ty: TypeId) -> Option<String> {
    let bv = func.constants.bits(cid)?;
    let ty_text = fmt_type(store, ty);
    if matches!(
        store.entry_opt(ty),
        Some(crate::ir::types::TypeEntry::Float { .. })
    ) {
        Some(format!("const {ty_text} 0x{:X}", bv.bits))
    } else {
        Some(format!("const {ty_text} {}", bv.bits as i128))
    }
}

/// 操作数：常量定义内联成 `const <ty> <v>`，其余写 `%名字`。
fn operand(
    func: &Function,
    store: &TypeStore,
    v: Value,
    values: &SecondaryMap<Value, String>,
) -> String {
    if let Some(data) = func.dfg.value_data_opt(v)
        && let ValueDef::Inst(inst, _) = data.def
    {
        let inst = func.dfg.inst_data(inst);
        if matches!(inst.opcode, Opcode::Iconst | Opcode::Fconst)
            && let Some(Immediate::Const(cid)) = inst.immediates.first()
            && let Some(text) = const_text(func, store, *cid, data.ty)
        {
            return text;
        }
    }
    format!("%{}", value_name(values, v))
}

fn inst_text(
    func: &Function,
    store: &TypeStore,
    module: Option<&Module>,
    inst: &crate::ir::dfg::Instruction,
    values: &SecondaryMap<Value, String>,
    blocks: &SecondaryMap<Block, String>,
) -> String {
    let mnemonic = inst.opcode.info().mnemonic;
    let ops = |list: &[Value]| -> Vec<String> {
        list.iter()
            .map(|v| operand(func, store, *v, values))
            .collect()
    };
    let results = |inst: &crate::ir::dfg::Instruction| -> String {
        match inst.results.as_slice() {
            [] => String::new(),
            [v] => format!("%{} = ", value_name(values, *v)),
            many => {
                let names: Vec<String> = many
                    .iter()
                    .map(|v| format!("%{}", value_name(values, *v)))
                    .collect();
                format!("({}) = ", names.join(", "))
            }
        }
    };
    match inst.opcode {
        Opcode::Iconst | Opcode::Fconst => {
            let Some(&ty) = inst
                .results
                .first()
                .and_then(|v| func.dfg.value_type(*v))
                .as_ref()
            else {
                return String::new();
            };
            let Some(Immediate::Const(cid)) = inst.immediates.first() else {
                return String::new();
            };
            match const_text(func, store, *cid, ty) {
                Some(text) => format!("{}{text}", results(inst)),
                None => String::new(),
            }
        }
        Opcode::Load | Opcode::Fload => {
            let ty = inst
                .results
                .first()
                .and_then(|v| func.dfg.value_type(*v))
                .map(|t| fmt_type(store, t))
                .unwrap_or_else(|| "i32".to_string());
            format!(
                "{}{mnemonic} {ty}, {}",
                results(inst),
                ops(&inst.operands).join(", ")
            )
        }
        Opcode::Store | Opcode::Fstore => {
            format!("{mnemonic} {}", ops(&inst.operands).join(", "))
        }
        Opcode::Alloca => {
            let ty = match inst.immediates.first() {
                Some(Immediate::Type(t)) => fmt_type(store, *t),
                _ => "i8".to_string(),
            };
            format!("{}alloca {ty}", results(inst))
        }
        Opcode::GetElementPtr => {
            let srcty = match inst.immediates.first() {
                Some(Immediate::Type(t)) => fmt_type(store, *t),
                _ => "i8".to_string(),
            };
            format!(
                "{}gep {srcty}, {}",
                results(inst),
                ops(&inst.operands).join(", ")
            )
        }
        Opcode::Icmp | Opcode::Fcmp => {
            let cond = inst
                .immediates
                .iter()
                .find_map(|i| i.as_int_cc().map(|c| c.mnemonic().to_string()))
                .or_else(|| {
                    inst.immediates
                        .iter()
                        .find_map(|i| i.as_float_cc().map(|c| c.mnemonic().to_string()))
                })
                .unwrap_or_else(|| "?".to_string());
            format!(
                "{}{mnemonic} {cond} {}",
                results(inst),
                ops(&inst.operands).join(", ")
            )
        }
        Opcode::Call => {
            let callee = match inst.immediates.first() {
                Some(Immediate::Func(fr)) => module
                    .map(|m| format!("@{}", m.get_function(*fr).name))
                    .unwrap_or_else(|| format!("@f{}", fr.index())),
                Some(Immediate::String(s)) => format!("@{}", s),
                _ => "@?".to_string(),
            };
            format!(
                "{}{mnemonic} {callee}({})",
                results(inst),
                ops(&inst.operands).join(", ")
            )
        }
        Opcode::Sextend
        | Opcode::Uextend
        | Opcode::Ireduce
        | Opcode::Fptrunc
        | Opcode::Fpext
        | Opcode::Fptosi
        | Opcode::Uitofp
        | Opcode::Sitofp
        | Opcode::Fptoui
        | Opcode::Ptrtoint
        | Opcode::Inttoptr
        | Opcode::Bitcast => {
            let to = inst
                .results
                .first()
                .and_then(|v| func.dfg.value_type(*v))
                .map(|t| fmt_type(store, t))
                .unwrap_or_else(|| "i8".to_string());
            format!(
                "{}{mnemonic} {} to {to}",
                results(inst),
                ops(&inst.operands).join(", ")
            )
        }
        _ => format!(
            "{}{mnemonic} {}",
            results(inst),
            ops(&inst.operands).join(", ")
        ),
    }
}

fn term_text(
    func: &Function,
    store: &TypeStore,
    _module: Option<&Module>,
    b: Block,
    values: &SecondaryMap<Value, String>,
    blocks: &SecondaryMap<Block, String>,
) -> Option<String> {
    let ops = |list: &[Value]| -> Vec<String> {
        list.iter()
            .map(|v| operand(func, store, *v, values))
            .collect()
    };
    let args = |list: &[Value]| -> String {
        if list.is_empty() {
            String::new()
        } else {
            format!("({})", ops(list).join(", "))
        }
    };
    match func.dfg.term_kind(b)? {
        TermKind::Return => {
            let vals = func.dfg.term_return_values(b).unwrap_or(&[]);
            if vals.is_empty() {
                Some("ret".to_string())
            } else {
                Some(format!("ret {}", ops(vals).join(", ")))
            }
        }
        TermKind::Jump => {
            let inst = func.dfg.inst_data(func.dfg.block_terminator(b)?);
            let target = match inst.immediates.first() {
                Some(Immediate::Block(t)) => *t,
                _ => return None,
            };
            Some(format!(
                "jmp {}{}",
                block_name(blocks, target),
                args(&inst.operands)
            ))
        }
        TermKind::Branch => {
            let (cond, then_b, then_args, else_b, else_args) = func.dfg.term_branch(b)?;
            Some(format!(
                "br {}, {}{}, {}{}",
                operand(func, store, cond, values),
                block_name(blocks, then_b),
                args(then_args),
                block_name(blocks, else_b),
                args(else_args)
            ))
        }
        TermKind::Switch => {
            let view = func.dfg.term_switch(b)?;
            let mut cases = String::new();
            for case in &view.cases {
                let _ = write!(
                    cases,
                    "{} => {}{}, ",
                    case.value,
                    block_name(blocks, case.target),
                    args(case.args)
                );
            }
            let default = format!(
                "default => {}{}",
                block_name(blocks, view.default_block),
                args(view.default_args)
            );
            Some(format!(
                "switch {} {{ {cases}{default} }}",
                operand(func, store, view.discriminant, values)
            ))
        }
        TermKind::Unreachable => Some("unreachable".to_string()),
        TermKind::Invoke => Some("invoke # TODO".to_string()),
        TermKind::AsmBr => Some("asm_br # TODO".to_string()),
        TermKind::Resume => Some("resume # TODO".to_string()),
    }
}

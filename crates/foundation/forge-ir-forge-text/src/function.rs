//! 函数体打印：函数头、块、指令与终结符。

use crate::prelude::*;

/// 单个函数 → Forge 文本（crate 内实现；对外入口是 `ForgePrint`）。
pub(crate) fn render_function(func: &Function) -> String {
    let store = func.types.borrow();
    function_text(func, &store, None)
}

pub(crate) fn function_text(func: &Function, store: &TypeStore, module: Option<&Module>) -> String {
    let sig = store.get_signature(func.signature);
    let (values, blocks) = build_names(func, store, sig);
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
            let attrs = func
                .param_attrs
                .get(i)
                .map(|pa| param_attrs_text(store, pa))
                .unwrap_or_default();
            let attrs = if attrs.is_empty() {
                String::new()
            } else {
                format!(" {attrs}")
            };
            format!("{} %{name}{attrs}", fmt_type(store, *ty))
        })
        .collect();
    let mut params = params;
    if sig.variadic {
        params.push("...".to_string());
    }
    let kw = if is_decl { "decl" } else { "fn" };
    let _ = write!(out, "{kw} @{}({}) -> {ret}", func.name, params.join(", "));
    let conv = func.calling_convention.to_text();
    if !conv.is_empty() {
        let _ = write!(out, " cc({conv})");
    }
    out.push_str(&function_attrs_text(func));
    if let Some(p) = func.personality {
        let name = module
            .map(|m| m.get_function(p).name.to_string())
            .unwrap_or_else(|| format!("f{}", p.index()));
        let _ = write!(out, " personality @{name}");
    }
    out.push_str(&forge_ir_llvm_text::support::attached_metadata_text(
        func.metadata(),
        module,
    ));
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
            let line = inst_text(func, store, module, inst, &values);
            if !line.is_empty() {
                let meta = forge_ir_llvm_text::support::inst_metadata_text(inst, module);
                let _ = writeln!(out, "  {line}{meta}");
            }
        }
        if let Some(line) = term_text(func, store, module, b, &values, &blocks) {
            let meta = func
                .dfg
                .block_terminator(b)
                .map(|inst| {
                    forge_ir_llvm_text::support::inst_metadata_text(
                        func.dfg.inst_data(inst),
                        module,
                    )
                })
                .unwrap_or_default();
            let _ = writeln!(out, "  {line}{meta}");
        }
    }
    out.push_str("}\n");
    out
}

pub(crate) fn inst_text(
    func: &Function,
    store: &TypeStore,
    module: Option<&Module>,
    inst: &forge_ir::ir::dfg::Instruction,
    values: &SecondaryMap<Value, String>,
) -> String {
    let mnemonic = inst.opcode.info().mnemonic;
    let ops = |list: &[Value]| -> Vec<String> {
        list.iter()
            .map(|v| operand(func, store, *v, values))
            .collect()
    };
    let results = |inst: &forge_ir::ir::dfg::Instruction| -> String {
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
        // 常量在操作数位置内联，不单独成行（与 LLVM 文本一致，避免往返翻倍）。
        Opcode::Iconst | Opcode::Fconst => String::new(),
        Opcode::Vconst => {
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
            let (elem, len) = match store.entry_opt(ty) {
                Some(forge_ir::ir::types::TypeEntry::Vector { elem, len }) => (*elem, *len),
                _ => return String::new(),
            };
            let bits = match store.entry_opt(elem) {
                Some(forge_ir::ir::types::TypeEntry::Float { fmt }) => u32::from(fmt.total_bits()),
                Some(forge_ir::ir::types::TypeEntry::Int { bits }) => *bits,
                _ => return String::new(),
            };
            let width = usize::try_from(bits.div_ceil(8)).unwrap_or(0);
            let Some(data) = func.constants.vector(*cid) else {
                return String::new();
            };
            let endian = func
                .constants
                .vector_endian(*cid)
                .unwrap_or(Endianness::Little);
            let mut lanes = Vec::new();
            for i in 0..len as usize {
                let start = i * width;
                let Some(chunk) = data.get(start..start + width) else {
                    return String::new();
                };
                let mut buf = [0u8; 16];
                buf[..width].copy_from_slice(chunk);
                let v = match endian {
                    Endianness::Little => u128::from_le_bytes(buf),
                    Endianness::Big => u128::from_be_bytes(buf),
                };
                lanes.push(format!("0x{v:X}"));
            }
            let big = if endian == Endianness::Big {
                " big"
            } else {
                ""
            };
            format!(
                "{}vconst {} [{}]{big}",
                results(inst),
                fmt_type(store, ty),
                lanes.join(", ")
            )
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
            format!(
                "{mnemonic} {}{}",
                ops(&inst.operands).join(", "),
                mem_flags_text(inst.mem_flags)
            )
        }
        Opcode::Alloca => {
            let ty = match inst.immediates.first() {
                Some(Immediate::Type(t)) => fmt_type(store, *t),
                _ => "i8".to_string(),
            };
            let mut tail = String::new();
            if let Some(Immediate::Uint(count)) = inst.immediates.get(1)
                && *count != 1
            {
                tail.push_str(&format!(", count {count}"));
            }
            if let Some(Immediate::Uint(align)) = inst.immediates.get(2)
                && *align != 0
            {
                tail.push_str(&format!(", align({align})"));
            }
            if let Some(Immediate::Uint(space)) = inst.immediates.get(3)
                && *space != 0
            {
                tail.push_str(&format!(", addrspace({space})"));
            }
            format!("{}alloca {ty}{tail}", results(inst))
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
            let tail = if inst.call.as_ref().is_some_and(|c| c.must_tail) {
                "musttail "
            } else if inst.flags.contains(forge_ir::InstFlags::TAIL_CALL) {
                "tail "
            } else {
                ""
            };
            let forward = if inst.call.as_ref().is_some_and(|c| c.forward_varargs) {
                ", ..."
            } else {
                ""
            };
            format!(
                "{}{tail}{mnemonic} {callee}({}{forward})",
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

pub(crate) fn term_text(
    func: &Function,
    store: &TypeStore,
    module: Option<&Module>,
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
        TermKind::Invoke => {
            let (callee, call_args, ret_ty, normal_b, normal_args, unwind_b, unwind_args) =
                func.dfg.term_invoke(b)?;
            let callee_name = module
                .map(|m| format!("@{}", m.get_function(callee).name))
                .unwrap_or_else(|| format!("@f{}", callee.index()));
            let inst = func.dfg.inst_data(func.dfg.block_terminator(b)?);
            let prefix = if inst.results.is_empty() {
                String::new()
            } else {
                let names: Vec<String> = inst
                    .results
                    .iter()
                    .map(|v| {
                        values
                            .get(*v)
                            .cloned()
                            .unwrap_or_else(|| format!("%v{}", v.index()))
                    })
                    .collect();
                format!("{} = ", names.join(", "))
            };
            Some(format!(
                "{prefix}invoke {callee_name}({}) -> {} to {}{} unwind {}{}",
                ops(call_args).join(", "),
                fmt_type(store, ret_ty),
                block_name(blocks, normal_b),
                args(normal_args),
                block_name(blocks, unwind_b),
                args(unwind_args)
            ))
        }
        TermKind::AsmBr => {
            let view = func.dfg.term_asm_br(b)?;
            let mut edges = Vec::with_capacity(view.edges.len());
            for (idx, edge) in view.edges.iter().enumerate() {
                if view.fallthrough && idx == 0 {
                    edges.push(format!(
                        "fallthrough => {}{}",
                        block_name(blocks, edge.target),
                        args(edge.args)
                    ));
                } else {
                    edges.push(format!(
                        "{:?} => {}{}",
                        store.lookup_str(edge.name),
                        block_name(blocks, edge.target),
                        args(edge.args)
                    ));
                }
            }
            Some(format!(
                "asm_br {:?}, {:?} ({}) [{}]",
                store.lookup_str(view.text),
                store.lookup_str(view.constraints),
                ops(view.inputs).join(", "),
                edges.join(", ")
            ))
        }
        TermKind::Resume => {
            if let Some(val) = func.dfg.term_resume_value(b) {
                Some(format!("resume {}", operand(func, store, val, values)))
            } else {
                Some("resume".to_string())
            }
        }
    }
}

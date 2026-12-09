//! 普通对象、函数和 TLS 取址共用符号占位，TLS 模型仍保留在独立语义视图中。
use forge_ir::{DataFlowGraph, Immediate, Instruction, IrError, Opcode, TlsAddress};
use forge_isa_runtime::{LowerCtx, SymbolRef};

/// 每条指令重新设定两个视图，不能沿用上一条对象地址或把 TLS 身份退化为命名地址。
pub(super) fn address_context(
    ctx: &mut LowerCtx,
    inst: &Instruction,
    dfg: &DataFlowGraph,
) -> Result<(), IrError> {
    ctx.current_tls = if inst.opcode == Opcode::TlsAddr {
        Some(
            TlsAddress::decode_inst(inst, dfg)
                .map_err(|detail| IrError::Semantic(detail.into()))?,
        )
    } else {
        None
    };
    ctx.current_address = if let Some(tls) = ctx.current_tls {
        Some(SymbolRef::Global(tls.global))
    } else if inst.opcode == Opcode::GlobalAddr {
        Some(match inst.immediates.first() {
            Some(Immediate::Global(g)) => SymbolRef::Global(*g),
            Some(Immediate::Func(f)) => SymbolRef::Function(*f),
            Some(Immediate::String(name)) => SymbolRef::Named(
                ctx.type_store
                    .as_ref()
                    .ok_or_else(|| IrError::Internal("missing address type store".into()))?
                    .strings
                    .lookup(*name)
                    .into(),
            ),
            _ => {
                return Err(IrError::Semantic(
                    "GlobalAddr requires a symbol reference".into(),
                ));
            }
        })
    } else {
        None
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tls_keeps_global_identity_and_context_resets_after_each_instruction() {
        let module = forge_ir_llvm_parser::parse_module(
            "@state = thread_local global i32 0\n\
             @ordinary = global i32 0\n\
             define ptr @address() { entry:\n\
             %t = tls_addr ptr @state, general_dynamic\n ret ptr %t\n }\n\
             define ptr @other() { entry: ret ptr @ordinary\n }",
        )
        .unwrap();
        let mut ctx = LowerCtx::new();
        let mut visited = 0;
        for function in module.iter_functions() {
            for (_, instruction) in function.dfg.insts() {
                visited += 1;
                address_context(&mut ctx, instruction, &function.dfg).unwrap();
                match instruction.opcode {
                    Opcode::TlsAddr => {
                        let tls = ctx.current_tls.unwrap();
                        assert_eq!(ctx.current_address, Some(SymbolRef::Global(tls.global)));
                        assert_eq!(tls.model, forge_ir::TlsModel::GeneralDynamic);
                    }
                    Opcode::GlobalAddr => {
                        assert!(ctx.current_tls.is_none());
                        assert!(matches!(ctx.current_address, Some(SymbolRef::Global(_))));
                    }
                    _ => {
                        assert!(ctx.current_tls.is_none());
                        assert!(ctx.current_address.is_none());
                    }
                }
            }
        }
        assert_eq!(visited, 4);
    }
}

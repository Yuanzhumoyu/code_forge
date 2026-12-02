//! 原始 IR 调用边界校验，必须在优化／合法化改写参数之前运行。
use crate::pipeline::signature::same_value;
use forge_ir::{Function, Immediate, IrError, ModuleSigs, Opcode, TypeId};
#[cfg(test)]
mod tests;

fn invalid(function: &Function, inst: forge_ir::Inst, detail: impl std::fmt::Display) -> IrError {
    IrError::Semantic(format!(
        "call contract in {} at {inst:?}: {detail}",
        function.name
    ))
}

/// 独立函数也能检查显式函数类型；有声明表时再比较实际调用和捕获的声明。
pub(crate) fn local(function: &Function) -> Result<(), IrError> {
    let store = function.types.borrow();
    for (_, block) in function.dfg.blocks() {
        for &id in &block.inst_order {
            let inst = function.dfg.inst_data(id);
            if !matches!(inst.opcode, Opcode::Call | Opcode::CallIndirect) {
                continue;
            }
            let call = inst
                .call
                .as_ref()
                .ok_or_else(|| invalid(function, id, "missing CallSite"))?;
            if inst
                .immediates
                .iter()
                .any(|im| matches!(im, Immediate::Int(_) | Immediate::Uint(_)))
            {
                return Err(invalid(
                    function,
                    id,
                    "legacy integer call metadata is not supported",
                ));
            }
            if call.forward_varargs || call.must_tail {
                return Err(invalid(
                    function,
                    id,
                    "musttail/forwarding unnamed varargs requires tail-call lowering",
                ));
            }
            let skip = usize::from(inst.opcode == Opcode::CallIndirect);
            let args = inst
                .operands
                .get(skip..)
                .ok_or_else(|| invalid(function, id, "missing indirect target"))?;
            match inst.opcode {
                Opcode::Call
                    if inst.immediates.len() != 1
                        || !matches!(inst.immediates[0], Immediate::Func(_)) =>
                {
                    return Err(invalid(
                        function,
                        id,
                        "expected one direct function reference",
                    ));
                }
                Opcode::CallIndirect => {
                    let target = function.dfg.value_type(inst.operands[0]);
                    if !target.is_some_and(|ty| {
                        matches!(
                            store.entry_opt(ty),
                            Some(forge_ir::TypeEntry::Pointer { .. })
                        )
                    }) || !inst.immediates.is_empty()
                    {
                        return Err(invalid(function, id, "indirect target must be a pointer"));
                    }
                }
                _ => {}
            }
            if inst.param_attrs.len() > args.len() {
                return Err(invalid(function, id, "too many parameter attributes"));
            }
            let returns = inst
                .results
                .iter()
                .map(|&v| {
                    function
                        .dfg
                        .value_type(v)
                        .ok_or_else(|| invalid(function, id, "untyped result"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let return_count = returns.iter().filter(|&&t| t != TypeId::VOID).count();
            if call.ret_attrs.len() > return_count {
                return Err(invalid(function, id, "too many return attributes"));
            }
            // 引擎目前只有一个返回属性槽。后续槽的 ABI 属性不能被静默丢弃。
            for (&ty, attrs) in returns
                .iter()
                .filter(|&&t| t != TypeId::VOID)
                .zip(&call.ret_attrs)
                .skip(1)
            {
                if !same_value((&store, ty, Some(attrs)), (&store, ty, None))? {
                    return Err(invalid(
                        function,
                        id,
                        "ABI attributes on additional returns are not supported",
                    ));
                }
            }
            if let Some(sig) = &call.signature {
                if args.len() < sig.params.len()
                    || (!sig.variadic && args.len() != sig.params.len())
                {
                    return Err(invalid(
                        function,
                        id,
                        "argument count does not match explicit function type",
                    ));
                }
                for (i, (&value, &expected)) in args.iter().zip(&sig.params).enumerate() {
                    let actual = function
                        .dfg
                        .value_type(value)
                        .ok_or_else(|| invalid(function, id, "untyped argument"))?;
                    if !same_value((&store, actual, None), (&store, expected, None))? {
                        return Err(invalid(
                            function,
                            id,
                            format!("argument {i} differs from explicit function type"),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn declarations(
    caller: &Function,
    signatures: &ModuleSigs,
    isa: &str,
    registry: &forge_abi::AbiRegistry,
) -> Result<(), IrError> {
    let resolve = |conv: &forge_ir::CallConvId| {
        let name = crate::pipeline::conv_registry::resolve(registry, conv)?;
        registry
            .resolve_conv(isa, &name)
            .map_err(|e| IrError::Semantic(e.to_string()))
    };
    {
        let source = caller.types.borrow();
        for (_, block) in caller.dfg.blocks() {
            for &id in &block.inst_order {
                let inst = caller.dfg.inst_data(id);
                if inst.opcode != Opcode::Call {
                    continue;
                }
                let [Immediate::Func(reference)] = inst.immediates.as_slice() else {
                    return Err(invalid(
                        caller,
                        id,
                        "expected one direct function reference",
                    ));
                };
                let callee = signatures
                    .get(reference.index() as usize)
                    .ok_or_else(|| invalid(caller, id, "function reference outside module"))?;
                let target = &callee.types;
                let declaration = &callee.signature;
                let call = inst.call.as_ref().expect("local validation");
                let convention = call
                    .convention
                    .as_ref()
                    .unwrap_or(&caller.calling_convention);
                if resolve(convention).map_err(|e| invalid(caller, id, e))?
                    != resolve(&callee.calling_convention).map_err(|e| invalid(caller, id, e))?
                {
                    return Err(invalid(
                        caller,
                        id,
                        format!(
                            "calling convention differs from declaration {}",
                            callee.name
                        ),
                    ));
                }
                if inst.operands.len() < declaration.params.len()
                    || (!declaration.variadic && inst.operands.len() != declaration.params.len())
                {
                    return Err(invalid(
                        caller,
                        id,
                        format!("argument count differs from declaration {}", callee.name),
                    ));
                }
                if let Some(sig) = &call.signature
                    && (sig.variadic != declaration.variadic
                        || sig.params.len() != declaration.params.len())
                {
                    return Err(invalid(
                        caller,
                        id,
                        "explicit fixed prefix differs from declaration",
                    ));
                }
                for (i, (&value, (expected, _))) in
                    inst.operands.iter().zip(&declaration.params).enumerate()
                {
                    let actual = caller
                        .dfg
                        .value_type(value)
                        .ok_or_else(|| invalid(caller, id, "untyped argument"))?;
                    if !same_value(
                        (&source, actual, inst.param_attrs.get(i)),
                        (target, *expected, callee.param_attrs.get(i)),
                    )? {
                        return Err(invalid(
                            caller,
                            id,
                            format!(
                                "argument {i} type/attributes differ from declaration {}",
                                callee.name
                            ),
                        ));
                    }
                }
                // 旧 builder/text 把 void 表示为一个 void SSA 结果；空返回与该表示等价。
                let actual: Vec<_> = inst
                    .results
                    .iter()
                    .map(|v| caller.dfg.value_type(*v).expect("local validation"))
                    .filter(|&ty| ty != TypeId::VOID)
                    .collect();
                let expected: Vec<_> = declaration
                    .returns
                    .iter()
                    .copied()
                    .filter(|&ty| ty != TypeId::VOID)
                    .collect();
                if actual.len() != expected.len() {
                    return Err(invalid(caller, id, "return count differs from declaration"));
                }
                for (i, (&a, &b)) in actual.iter().zip(&expected).enumerate() {
                    if !same_value(
                        (&source, a, call.ret_attrs.get(i)),
                        (target, b, callee.ret_attrs.get(i)),
                    )? {
                        return Err(invalid(
                            caller,
                            id,
                            format!(
                                "return {i} type/attributes differ from declaration {}",
                                callee.name
                            ),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

//! 指针对象与物理落点的契约。寄存器文件名称不决定能否承载地址，
//! 只核对真实视图、可写性和目标指针大小；搬运编码由后端能力负责。
use crate::{
    AbiError, AbiPlan, AbiRules, AbiTarget, Placement, PointerLoc, RegRef, RetLoc, Signature,
    TyKind,
};

pub(crate) fn register(target: &dyn AbiTarget, conv: &str, reg: &RegRef) -> Result<(), AbiError> {
    let pointer = target.pointer_layout();
    crate::stack::limit(conv, &pointer)?;
    // 钩子可修改 RegRef，不能把已存在的目录下标与另一个物理身份拼接。
    let valid = reg.index < target.reg_count()
        && reg.class == target.reg_class(reg.index)
        && reg.slot == target.reg_slot(reg.index)
        && !target.pinned(reg.index)
        && target
            .register_topology()
            .get(reg.preg())
            .is_some_and(|storage| pointer.size <= (storage.value.end - storage.value.start) / 8);
    if !valid {
        return Err(AbiError::Unsupported {
            conv: conv.into(),
            what: format!(
                "指针槽 `{}` 必须是目标声明的可写视图且足以容纳 {} 字节指针",
                reg.name, pointer.size
            ),
        });
    }
    Ok(())
}

/// 初始规划与钩子调整后共用同一校验；不能只在选择寄存器时检查一次。
pub(crate) fn validate(
    target: &dyn AbiTarget,
    plan: &AbiPlan,
    sig: &Signature,
    rules: &AbiRules,
) -> Result<(), AbiError> {
    let bad = |what: &str| AbiError::Unsupported {
        conv: plan.conv.clone(),
        what: what.into(),
    };
    if (matches!(plan.ret, RetLoc::Indirect { .. }) || sig.attrs.iter().any(|a| a.sret))
        && plan.hidden.sret.is_none()
    {
        return Err(bad("间接结果缺少隐藏指针落点"));
    }
    if let Some(input) = &plan.hidden.sret {
        if let Some(reg) = input.as_reg() {
            register(target, &plan.conv, reg)?;
        }
        let pointer = target.pointer_layout();
        let (pointer, attrs) = sig
            .attrs
            .iter()
            .enumerate()
            .find(|(_, attrs)| attrs.sret)
            .and_then(|(index, attrs)| sig.params.get(index).map(|(_, pointer)| (pointer, *attrs)))
            .unwrap_or((&pointer, Default::default()));
        if pointer.size != target.pointer_layout().size {
            return Err(bad("sret 指针对象大小与目标布局不一致"));
        }
        let rule = rules
            .hidden
            .sret_rule(pointer, &attrs)
            .ok_or_else(|| bad("计划的 sret 指针没有匹配的隐藏槽规则"))?;
        if rule.echo.is_some() && plan.hidden.sret_echo.is_none() {
            return Err(bad("计划丢失约定要求的 sret 回送"));
        }
        let topology = target.register_topology();
        if let Some(input) = input.as_reg() {
            let input = topology.get(input.preg()).expect("指针视图已验证");
            for other in plan
                .hidden
                .context
                .iter()
                .chain(plan.hidden.variadic.iter().map(|value| &value.reg))
            {
                let other = topology
                    .get(other.preg())
                    .ok_or_else(|| bad("隐藏输入视图未声明"))?;
                if input.write.intersects(other.value) || other.write.intersects(input.value) {
                    return Err(bad("sret 输入与其他隐藏输入视图冲突"));
                }
            }
            for arg in plan
                .args
                .iter()
                .filter(|arg| !arg.index.is_some_and(|index| sig.attr(index).sret))
            {
                for other in arg.place.reg_refs().chain(arg.place.indirect_ptr()) {
                    let other = topology
                        .get(other.preg())
                        .ok_or_else(|| bad("调用输入视图未声明"))?;
                    if input.write.intersects(other.value) || other.write.intersects(input.value) {
                        return Err(bad("sret 输入与用户参数视图冲突"));
                    }
                }
            }
        }
    }
    if let Some(output) = &plan.hidden.sret_echo {
        if plan.hidden.sret.is_none() {
            return Err(bad("sret 回送缺少输入指针"));
        }
        register(target, &plan.conv, output)?;
        let topology = target.register_topology();
        let output = topology.get(output.preg()).expect("指针视图已验证");
        for saved in &plan.callee_saved.regs {
            let saved = topology
                .get(saved.preg())
                .ok_or_else(|| bad("callee-saved 视图未声明"))?;
            if saved.write.intersects(output.value) || output.write.intersects(saved.value) {
                return Err(bad(
                    "sret 回送槽不能属于 callee-saved：尾声恢复会覆盖输出地址",
                ));
            }
        }
    }
    for arg in &plan.args {
        if let Placement::Indirect {
            pointer: PointerLoc::Reg(reg),
            ..
        } = &arg.place
        {
            register(target, &plan.conv, reg)?;
        }
        if arg
            .index
            .and_then(|i| sig.params.get(i))
            .is_some_and(|(_, ty)| matches!(ty.kind, TyKind::Ptr))
            && let Some(reg) = arg.place.as_reg()
        {
            register(target, &plan.conv, reg)?;
        }
        if arg.index.is_some_and(|i| sig.attr(i).sret) {
            let same = match (plan.hidden.sret.as_ref(), &arg.place) {
                (Some(PointerLoc::Reg(input)), Placement::Reg { reg, .. }) => {
                    register(target, &plan.conv, reg)?;
                    input.preg() == reg.preg()
                }
                (
                    Some(PointerLoc::Stack {
                        offset,
                        size,
                        align,
                    }),
                    Placement::Stack {
                        offset: arg_offset,
                        size: arg_size,
                        align: arg_align,
                    },
                ) => (offset, size, align) == (arg_offset, arg_size, arg_align),
                _ => false,
            };
            if !same {
                return Err(bad("sret 参数与隐藏指针落点不一致"));
            }
        }
    }
    if sig.rets.len() == 1
        && matches!(sig.rets[0].kind, TyKind::Ptr)
        && let Some(reg) = plan.ret.as_reg()
    {
        register(target, &plan.conv, reg)?;
    }
    if sig.rets.len() > 1 {
        for (ty, reg) in sig.rets.iter().zip(plan.ret.reg_refs()) {
            if matches!(ty.kind, TyKind::Ptr) {
                register(target, &plan.conv, reg)?;
            }
        }
    }
    Ok(())
}

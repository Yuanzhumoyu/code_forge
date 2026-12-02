//! 附加输入由规则与物理池位置推导；不选择指令，不识别 GPR/FPR 或特定 ABI。
use crate::{AbiBinding, AbiError, AbiPlan, AbiRules, AbiTarget, ArgumentCopy, RegRef, Signature};

fn error(conv: &str, why: &str) -> AbiError {
    AbiError::Unsupported {
        conv: conv.into(),
        what: format!("变参载体副本：{why}"),
    }
}

fn expected(
    target: &dyn AbiTarget,
    rules: &AbiRules,
    binding: &AbiBinding,
    sig: &Signature,
    plan: &AbiPlan,
) -> Result<Vec<Vec<ArgumentCopy>>, AbiError> {
    let mut result = vec![vec![]; plan.args.len()];
    if !sig.variadic {
        return Ok(result);
    }
    let topology = target.register_topology();
    let bad = |why| error(&rules.name, why);
    for rule in &rules.hidden.variadic_copies {
        let sources = binding.resolve_pool(&rule.from, target)?;
        let destinations = binding.resolve_pool(&rule.to, target)?;
        // 源池的顺序定义副本位置；同源重叠视图不能代表两个不同位置。
        let mut ranges = Vec::new();
        for reg in &sources {
            let range = topology
                .get(reg.preg())
                .ok_or_else(|| bad("源池缺少物理视图"))?
                .value;
            if ranges
                .iter()
                .any(|old: &forge_ir::RegRegion| old.intersects(range))
            {
                return Err(bad("源池有重叠视图，位置不唯一"));
            }
            ranges.push(range);
        }
        for (arg_index, arg) in plan.args.iter().enumerate() {
            let index = arg
                .index
                .filter(|i| *i < sig.params.len())
                .ok_or_else(|| bad("缺少原始参数索引"))?;
            let ty = &sig.params[index].1;
            if !rule.when.matches(ty) || (rule.unnamed && index < sig.fixed_count) {
                continue;
            }
            for (part, reg) in arg.place.reg_refs().enumerate() {
                let source = topology
                    .get(reg.preg())
                    .ok_or_else(|| bad("参数没有物理视图"))?
                    .value;
                let Some(position) = ranges.iter().position(|range| {
                    range.resource == source.resource
                        && range.start <= source.start
                        && range.end >= source.end
                }) else {
                    continue;
                };
                let bits = if arg.parts.is_empty() {
                    ty.size.checked_mul(8).ok_or_else(|| bad("参数位宽溢出"))?
                } else {
                    arg.parts
                        .get(part)
                        .ok_or_else(|| bad("缺少载体片段"))?
                        .carrier
                        .bits()
                };
                let reg = destinations
                    .get(position)
                    .ok_or_else(|| bad("目标池缺少对应位置"))?
                    .clone();
                let storage = topology
                    .get(reg.preg())
                    .ok_or_else(|| bad("目标没有物理视图"))?;
                if bits == 0
                    || target.pinned(reg.index)
                    || bits > storage.value.end - storage.value.start
                {
                    return Err(bad("目标不是容量足够的可写视图"));
                }
                result[arg_index].push(ArgumentCopy { part, reg });
            }
        }
    }
    let primary: Vec<&RegRef> = plan
        .args
        .iter()
        .flat_map(|arg| arg.place.reg_refs().chain(arg.place.indirect_ptr()))
        .chain(
            plan.hidden
                .sret
                .iter()
                .filter_map(crate::PointerLoc::as_reg),
        )
        .chain(plan.hidden.context.iter())
        .chain(plan.hidden.variadic.iter().map(|meta| &meta.reg))
        .collect();
    let mut occupied = primary;
    for copy in result.iter().flatten() {
        let storage = topology
            .get(copy.reg.preg())
            .ok_or_else(|| bad("副本没有物理视图"))?;
        for reg in &occupied {
            let other = topology
                .get(reg.preg())
                .ok_or_else(|| bad("输入没有物理视图"))?;
            // 并行输入的写范围也必须互不破坏；只看目录号会漏掉窄别名的宽写入。
            if storage.write.intersects(other.value) || other.write.intersects(storage.value) {
                return Err(bad("副本与其他调用输入冲突"));
            }
        }
        occupied.push(&copy.reg);
    }
    Ok(result)
}

pub(crate) fn assign(
    target: &dyn AbiTarget,
    rules: &AbiRules,
    binding: &AbiBinding,
    sig: &Signature,
    plan: &mut AbiPlan,
) -> Result<(), AbiError> {
    let copies = expected(target, rules, binding, sig, plan)?;
    for (arg, copies) in plan.args.iter_mut().zip(copies) {
        arg.copies = copies;
    }
    Ok(())
}

/// 钩子后的主落点仍须满足同一复制关系；不能只检查副本字段本身没变。
pub(crate) fn validate(
    target: &dyn AbiTarget,
    rules: &AbiRules,
    binding: &AbiBinding,
    sig: &Signature,
    plan: &AbiPlan,
) -> Result<(), AbiError> {
    let copies = expected(target, rules, binding, sig, plan)?;
    if plan
        .args
        .iter()
        .zip(copies)
        .any(|(arg, copies)| arg.copies != copies)
    {
        return Err(error(&rules.name, "计划不满足声明的复制关系"));
    }
    Ok(())
}

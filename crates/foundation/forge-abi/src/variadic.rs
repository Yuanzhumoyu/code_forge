//! 变参协议值由原始签名和最终物理落点计算；发射层不理解协议或寄存器编号。
use crate::rules::VariadicSource;
use crate::{AbiBinding, AbiError, AbiPlan, AbiRules, AbiTarget, RegRef, Signature};
use forge_abi_model::VariadicValue;

fn error(conv: &str, what: impl Into<String>) -> AbiError {
    AbiError::Unsupported {
        conv: conv.into(),
        what: what.into(),
    }
}

pub(crate) fn slots(
    target: &dyn AbiTarget,
    rules: &AbiRules,
    binding: &AbiBinding,
) -> Result<Vec<VariadicValue>, AbiError> {
    rules
        .hidden
        .variadic
        .iter()
        .map(|rule| {
            let pool = binding.resolve_pool(&rule.pool, target)?;
            let reg = pool.get(rule.slot as usize).cloned().ok_or_else(|| {
                error(
                    &rules.name,
                    format!("变参元信息池 {} 缺少槽 {}", rule.pool, rule.slot),
                )
            })?;
            Ok(VariadicValue {
                reg,
                carrier: rule.carrier,
                bytes: vec![],
            })
        })
        .collect()
}

/// 钩子可改变实参落点，统计必须随后重算；不能删除或伪造规则要求的附加输入。
pub(crate) fn finish(
    target: &dyn AbiTarget,
    rules: &AbiRules,
    binding: &AbiBinding,
    sig: &Signature,
    plan: &mut AbiPlan,
) -> Result<(), AbiError> {
    let expected = if sig.variadic {
        slots(target, rules, binding)?
    } else {
        vec![]
    };
    if plan.variadic != sig.variadic
        || expected.len() != plan.hidden.variadic.len()
        || expected
            .iter()
            .zip(&plan.hidden.variadic)
            .any(|(a, b)| a.reg != b.reg || a.carrier != b.carrier)
    {
        return Err(error(&rules.name, "变参元信息落点或位宽与规则不一致"));
    }
    let topology = target.register_topology();
    let inputs: Vec<&RegRef> = plan
        .args
        .iter()
        .flat_map(|arg| {
            arg.place
                .reg_refs()
                .chain(arg.place.indirect_ptr())
                .chain(arg.copies.iter().map(|copy| &copy.reg))
        })
        .chain(
            plan.hidden
                .sret
                .iter()
                .filter_map(crate::PointerLoc::as_reg),
        )
        .chain(plan.hidden.context.iter())
        .collect();
    for (index, (rule, meta)) in rules
        .hidden
        .variadic
        .iter()
        .zip(&mut plan.hidden.variadic)
        .enumerate()
    {
        let reg = &meta.reg;
        let storage = topology
            .get(reg.preg())
            .ok_or_else(|| error(&rules.name, "元信息寄存器没有存储声明"))?;
        let bits = meta.carrier.bits();
        if bits == 0
            || !bits.is_multiple_of(8)
            || reg.index >= target.reg_count()
            || target.pinned(reg.index)
            || target.reg_class(reg.index) != reg.class
            || target.reg_slot(reg.index) != reg.slot
            || bits > storage.value.end - storage.value.start
        {
            return Err(error(&rules.name, "元信息落点不是容量足够的可写物理视图"));
        }
        // 隐藏值和实参同时在调用边界存活。别名冲突按读写范围检查，不按目录下标。
        for other in inputs
            .iter()
            .copied()
            .chain(expected[..index].iter().map(|m| &m.reg))
        {
            let other = topology
                .get(other.preg())
                .ok_or_else(|| error(&rules.name, "调用输入没有存储声明"))?;
            if storage.write.intersects(other.value) || other.write.intersects(storage.value) {
                return Err(error(&rules.name, "元信息寄存器与其他调用输入冲突"));
            }
        }
        let bytes = match &rule.value {
            VariadicSource::Constant { bytes } => {
                // plan_fn 也可直接接受规则；不能只依赖注册表的语法入口校验。
                if bytes.is_empty() || bytes.len() as u64 > u64::from(bits / 8) {
                    return Err(error(&rules.name, "常量字节数超出载体或为空"));
                }
                bytes.clone()
            }
            VariadicSource::ArgumentCount { unnamed } => {
                let count = if *unnamed {
                    sig.params
                        .len()
                        .checked_sub(sig.fixed_count)
                        .ok_or_else(|| error(&rules.name, "固定前缀超过实参数量"))?
                } else {
                    sig.params.len()
                };
                count.to_le_bytes().to_vec()
            }
            VariadicSource::RegisterCount { pool } | VariadicSource::RegisterSpan { pool } => {
                let regs = binding.resolve_pool(pool, target)?;
                let mut seen = Vec::new();
                let mut count = 0usize;
                let mut span = 0usize;
                for (position, reg) in regs.iter().enumerate() {
                    let region = topology
                        .get(reg.preg())
                        .ok_or_else(|| error(&rules.name, "统计池没有存储声明"))?
                        .value;
                    // 同一池不能让重叠视图代表两个独立协议位置，否则数量与跨度有歧义。
                    if seen
                        .iter()
                        .any(|s: &forge_ir::RegRegion| s.intersects(region))
                    {
                        return Err(error(&rules.name, "元信息统计池含重叠物理视图"));
                    }
                    seen.push(region);
                    if inputs.iter().any(|r| {
                        topology
                            .get(r.preg())
                            .is_some_and(|s| s.value.intersects(region))
                    }) {
                        count += 1;
                        span = position + 1;
                    }
                }
                if matches!(rule.value, VariadicSource::RegisterCount { .. }) {
                    count.to_le_bytes().to_vec()
                } else {
                    span.to_le_bytes().to_vec()
                }
            }
        };
        let width = usize::try_from(bits / 8)
            .map_err(|_| error(&rules.name, "协议载体超出本机可表示长度"))?;
        if bytes.is_empty()
            || bytes
                .get(width..)
                .is_some_and(|tail| tail.iter().any(|b| *b != 0))
        {
            return Err(error(&rules.name, "变参元信息值超过声明位宽"));
        }
        meta.bytes = bytes;
        meta.bytes.resize(width, 0);
    }
    Ok(())
}

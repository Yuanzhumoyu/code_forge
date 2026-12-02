//! 对象映射由规则选择；物理落点只提供容量，不重新解释字段或载体类别。
use crate::rules::ObjectMapping;
use crate::{AbiError, AbiTarget, Carrier, RegRef, RegisterPart, TyKind, TyView};

/// 外部前端可以传入带填充的浮点对象；值格式必须有效且完整落在对象内。
/// 此处不枚举硬件格式，支持何种浮点运算由所选后端决定。
pub(crate) fn validate_formats(conv: &str, ty: &TyView) -> Result<(), AbiError> {
    let valid = match &ty.kind {
        TyKind::Float { format } => format
            .checked_total_bits()
            .is_some_and(|bits| u32::from(bits).div_ceil(8) <= ty.size),
        TyKind::Vector {
            elem: crate::Elem::Float { format },
            lanes,
        } => format.checked_total_bits().is_some_and(|bits| {
            *lanes > 0
                && u32::from(bits)
                    .div_ceil(8)
                    .checked_mul(*lanes)
                    .is_some_and(|size| size <= ty.size)
        }),
        TyKind::Aggregate { fields } => {
            for field in fields {
                validate_formats(conv, &field.ty)?;
            }
            true
        }
        _ => true,
    };
    if valid {
        Ok(())
    } else {
        Err(AbiError::Unsupported {
            conv: conv.into(),
            what: "浮点格式无效或对象不能容纳完整值".into(),
        })
    }
}

/// 浮点对象可以包含存储填充；字段搬运只读写格式本身占用的字节。
fn value_bytes(ty: &TyView) -> u32 {
    match ty.kind {
        TyKind::Float { format } => Carrier::Float { format }.bits().div_ceil(8),
        _ => ty.size,
    }
}

/// 字段和整对象向量的表示在分配前即可确定，后续更换寄存器不能改变它。
pub(crate) fn classify(
    conv: &str,
    ty: &TyView,
    mapping: ObjectMapping,
) -> Result<Option<Vec<RegisterPart>>, AbiError> {
    let bad = |why: &str| AbiError::Unsupported {
        conv: conv.into(),
        what: format!("对象映射 {mapping:?}：{why}"),
    };
    let bits = |size: u32| {
        size.checked_mul(8)
            .filter(|b| *b != 0)
            .ok_or_else(|| bad("对象位宽无效或溢出"))
    };
    match mapping {
        ObjectMapping::Chunks => Ok(None),
        ObjectMapping::Fields => {
            if !ty.is_aggregate() {
                return Err(bad("fields 要求聚合对象"));
            }
            RegisterPart::from_fields(ty)
                .map(Some)
                .ok_or_else(|| bad("缺少有效字段布局或载体宽度"))
        }
        ObjectMapping::Vector => Ok(Some(vec![RegisterPart {
            offset: 0,
            size: ty.size,
            carrier: Carrier::Vector {
                bits: bits(ty.size)?,
            },
        }])),
    }
}

pub(crate) fn action_parts(
    target: &dyn AbiTarget,
    conv: &str,
    ty: &TyView,
    regs: &[&RegRef],
    classified: Option<&[RegisterPart]>,
) -> Result<Vec<RegisterPart>, AbiError> {
    if regs.is_empty() {
        return Ok(vec![]);
    }
    if let Some(parts) = classified {
        if parts.len() != regs.len() {
            return Err(AbiError::Unsupported {
                conv: conv.into(),
                what: "对象映射与寄存器槽数不一致".into(),
            });
        }
        validate_parts(target, conv, parts, parts, regs)?;
        return Ok(parts.to_vec());
    }
    let parts = parts(target, conv, ty, regs)?;
    if parts.is_empty() {
        validate_scalar(conv, ty, regs)?;
    }
    validate_parts(target, conv, &parts, &parts, regs)?;
    Ok(parts)
}

/// byval 改变前端取值方式，不改变 ABI 分类。单槽标量也需要完整对象片段，
/// 以便入口恢复副本、调用装载原对象；载体来自源类型，绝不从寄存器文件反推。
pub(crate) fn argument_parts(
    target: &dyn AbiTarget,
    conv: &str,
    ty: &TyView,
    regs: &[&RegRef],
    classified: Option<&[RegisterPart]>,
    byval: bool,
) -> Result<Vec<RegisterPart>, AbiError> {
    let mut parts = action_parts(target, conv, ty, regs, classified)?;
    if byval && !regs.is_empty() && parts.is_empty() {
        if ty.is_aggregate() {
            return Err(AbiError::Unsupported {
                conv: conv.into(),
                what: "byval 聚合缺少对象映射".into(),
            });
        }
        parts.push(
            RegisterPart::from_leaf(0, ty).ok_or_else(|| AbiError::Unsupported {
                conv: conv.into(),
                what: "byval 对象位宽无效或溢出".into(),
            })?,
        );
        validate_parts(target, conv, &parts, &parts, regs)?;
    }
    Ok(parts)
}

/// 空片段表表示保留源标量；它仍必须完整容纳于单个物理视图。
pub(crate) fn validate_scalar(conv: &str, ty: &TyView, regs: &[&RegRef]) -> Result<(), AbiError> {
    let bits = match ty.kind {
        TyKind::Float { format } => u64::from(Carrier::Float { format }.bits()),
        _ => u64::from(ty.size) * 8,
    };
    if !regs.is_empty()
        && !ty.is_aggregate()
        && (regs.len() != 1 || bits > u64::from(regs[0].class.bits()))
    {
        return Err(AbiError::Unsupported {
            conv: conv.into(),
            what: "标量对象与寄存器容量不一致".into(),
        });
    }
    Ok(())
}

fn parts(
    target: &dyn AbiTarget,
    conv: &str,
    ty: &TyView,
    regs: &[&RegRef],
) -> Result<Vec<RegisterPart>, AbiError> {
    if regs.is_empty() {
        return Ok(Vec::new());
    }
    if matches!(ty.kind, crate::TyKind::Ptr) && regs.len() == 1 {
        // 单个地址保持指针类型；不能因落入浮点／向量／掩码文件就改成向量载体。
        crate::pointers::register(target, conv, regs[0])?;
        if ty.size != target.pointer_layout().size {
            return Err(AbiError::Unsupported {
                conv: conv.into(),
                what: "指针对象大小与目标布局不一致".into(),
            });
        }
        return Ok(Vec::new());
    }
    if ty.is_int_like() || ty.is_float() {
        // 宽整数的对象映射也属于 ABI 计划。四个物化方向共用这些片段，
        // 不得由入口/返回按计算肢数另猜寄存器顺序。片段总是按内存地址排列。
        if regs.len() == 1 {
            let reg = regs[0];
            let bytes = u32::from(reg.class.bits()) / 8;
            if value_bytes(ty) <= bytes {
                return Ok(Vec::new()); // 完整标量保留源类型；跨槽值按对象位模式分段。
            }
        }
        return chunk_parts(conv, ty, regs);
    }
    if !ty.is_aggregate() {
        return Ok(Vec::new());
    }
    chunk_parts(conv, ty, regs)
}

/// 按寄存器容量描述完整对象，末段只含实际对象字节；短尾的高地址填充不属于对象。
pub(crate) fn chunk_parts(
    conv: &str,
    ty: &TyView,
    regs: &[&RegRef],
) -> Result<Vec<RegisterPart>, AbiError> {
    let bad = |why: &str| AbiError::Unsupported {
        conv: conv.into(),
        what: format!("对象分段载体：{why}（对象 {} 字节）", ty.size),
    };
    let mut offset = 0;
    // 浮点尾部存储填充不属于格式位模式；跨槽搬运同样不能读取填充。
    let object_bytes = value_bytes(ty);
    let mut result = Vec::with_capacity(regs.len());
    for reg in regs {
        // 对象按完整字节拆分，载体按精确位数保留；15 位寄存器只能装一个字节，
        // 不能把存储该寄存器所需的两字节内存当成两字节的值容量。
        let bits = u32::from(reg.class.bits());
        let bytes = bits / 8;
        if bytes == 0 || offset >= object_bytes {
            return Err(bad("寄存器容量无效或多余"));
        }
        let size = bytes.min(object_bytes - offset);
        result.push(RegisterPart {
            offset,
            size,
            carrier: Carrier::Integer { bits },
        });
        offset += size;
    }
    if offset != object_bytes {
        return Err(bad("寄存器不能覆盖完整对象"));
    }
    Ok(result)
}

/// hooks 可以调整物理寄存器，但不能留下与新落点不一致的片段。
pub(crate) fn validate_parts(
    target: &dyn AbiTarget,
    conv: &str,
    expected: &[RegisterPart],
    actual: &[RegisterPart],
    regs: &[&RegRef],
) -> Result<(), AbiError> {
    // 原分类结果才是对象映射的权威；同一 XMM 可以装一个 f64 或两个 f32，
    // 不能从最终寄存器数量反推字段数。hook 只能换容得下载体的物理寄存器。
    // Carrier 表示 IR 值，不是物理文件约束；跨文件编码由后端搬运能力检查。
    if actual != expected
        // 即使保留单槽标量（空片段表），钩子也不能拼接不存在的物理身份。
        || regs.iter().any(|reg| {
            reg.index >= target.reg_count()
                || reg.class != target.reg_class(reg.index)
                || reg.slot != target.reg_slot(reg.index)
                || target.pinned(reg.index)
                || target.register_topology().get(reg.preg()).is_none()
        })
        || (!actual.is_empty()
            && (actual.len() != regs.len()
                || actual.iter().zip(regs).any(|(part, reg)| {
                    target
                            .register_topology()
                            .get(reg.preg())
                            .is_none_or(|storage| {
                                part.carrier.bits() > storage.value.end - storage.value.start
                            })
                })))
    {
        return Err(AbiError::Unsupported {
            conv: conv.into(),
            what: "调整后的 ABI 落点与聚合载体不一致".into(),
        });
    }
    Ok(())
}

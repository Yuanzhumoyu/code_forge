//! 参数区与副本区共用的有界字节分配；检查先于游标更新，失败不产生部分布局。
use crate::{AbiError, TyKind, TyView};

pub(crate) fn error(conv: &str, what: impl Into<String>) -> AbiError {
    AbiError::StackLayout {
        conv: conv.into(),
        what: what.into(),
    }
}

/// 当前下游帧偏移是 i32；更宽目标也不能让该表示静默回绕。
/// 窄目标还受地址空间约束，不能用宿主 usize 的范围替代目标指针。
pub(crate) fn limit(conv: &str, pointer: &TyView) -> Result<u32, AbiError> {
    if !matches!(pointer.kind, TyKind::Ptr) || pointer.size == 0 || !pointer.align.is_power_of_two()
    {
        return Err(error(conv, "无效的目标指针布局"));
    }
    Ok(if pointer.size < 4 {
        (1u32 << (pointer.size * 8)) - 1
    } else {
        i32::MAX as u32
    })
}

pub(crate) struct StackAlloc<'a> {
    conv: &'a str,
    limit: u32,
    slot: u32,
    pub(crate) variadic_rule: Option<crate::plan::VariadicStackRule>,
    pub(crate) max: u32,
}

impl<'a> StackAlloc<'a> {
    pub(crate) fn new(conv: &'a str, start: u32, limit: u32, slot: u32) -> Result<Self, AbiError> {
        if start > limit {
            return Err(error(conv, format!("区域起点 {start} 超出上限 {limit}")));
        }
        Ok(Self {
            conv,
            limit,
            slot,
            max: start,
            variadic_rule: None,
        })
    }

    /// 切换到未命名区，按其单位补齐命名尾部；尚未提供任何未命名值的定义侧也要执行。
    pub(crate) fn begin_variadic(&mut self, slot: u32) -> Result<u32, AbiError> {
        let start = self.reserve(0, 1, slot)?;
        self.slot = slot;
        Ok(start)
    }

    pub(crate) fn alloc(&mut self, size: u32, align: u32) -> Result<u32, AbiError> {
        if let Some(r) = self.variadic_rule {
            // 游标已指向下一个槽：只按 va_arg 声明对齐，再把实际宽度向上取整。
            let a = r.align.resolve(align);
            if !r.align.is_valid() || !a.is_power_of_two() || r.unit == 0 {
                return Err(error(self.conv, "无效的变参槽或对齐"));
            }
            let start = self
                .max
                .checked_next_multiple_of(a)
                .ok_or_else(|| error(self.conv, "变参起点溢出"))?;
            let end = size
                .checked_next_multiple_of(r.unit)
                .and_then(|n| start.checked_add(n))
                .filter(|n| *n <= self.limit)
                .ok_or_else(|| error(self.conv, "变参载体超出地址空间"))?;
            self.max = end;
            Ok(start)
        } else {
            self.reserve(size, align, self.slot)
        }
    }

    /// 起点同时满足对象对齐和槽单位；两者不必相等，也不假定都是二的幂。
    fn reserve(&mut self, size: u32, align: u32, slot: u32) -> Result<u32, AbiError> {
        if align == 0 || slot == 0 {
            return Err(error(self.conv, "对象对齐与槽单位必须非零"));
        }
        let mut a = align;
        let mut b = slot;
        while b != 0 {
            let rem = a % b;
            a = b;
            b = rem;
        }
        let step = (align / a).checked_mul(slot);
        let range = step.and_then(|step| {
            let start = self.max.checked_next_multiple_of(step)?;
            let extent = size.checked_next_multiple_of(slot)?;
            Some((start, start.checked_add(extent)?))
        });
        let Some((start, end)) = range.filter(|(_, end)| *end <= self.limit) else {
            return Err(error(
                self.conv,
                format!(
                    "起点 {}、大小 {size}、对齐 {align}、槽 {slot} 超出上限 {}",
                    self.max, self.limit
                ),
            ));
        };
        self.max = end;
        Ok(start)
    }
}

/// 同一计划可在大小端投影：保证值不能高于 SP、预留地址或任一载荷地址的对齐。
/// 三者的最低有效位取交集上界；非二次幂的槽宽不是对齐值。
pub(crate) fn carrier_alignment(
    slot: &crate::plan::VariadicStackSlot,
    base: i32,
    sp_align: u32,
) -> Option<u32> {
    if !sp_align.is_power_of_two() || slot.bytes == 0 || slot.unit == 0 {
        return None;
    }
    let start = u32::try_from(slot.frame.checked_sub(base)?).ok()?;
    let bias = slot
        .placement
        .payload_offset(true, slot.unit.max(slot.bytes), slot.bytes)?;
    let coordinates = sp_align | start | start.checked_add(bias)?;
    Some(coordinates & coordinates.wrapping_neg())
}

/// 从调用点坐标转换到被调方帧坐标，检查区域末尾，避免后续逐字段偏移才溢出。
pub(crate) fn frame_offset(
    conv: &str,
    rules: &crate::AbiRules,
    offset: u32,
    end: u32,
) -> Result<i32, AbiError> {
    let base = rules
        .stack
        .first_offset_slots
        .checked_mul(rules.stack.slot_bytes);
    let position = base.and_then(|base| {
        i32::try_from(base.checked_add(end)?).ok()?;
        i32::try_from(base.checked_add(offset)?).ok()
    });
    position.ok_or_else(|| error(conv, "被调方帧基址与参数区之和超出 i32 偏移范围"))
}

/// 引擎与钩子调整之后共用的出口校验，防止消费者拿到表面类型正确的坏布局。
/// 此处检查计划中的区域；局部变量、保存寄存器和最终帧填充仍由帧构建器负责。
/// 相对偏移可整除对象对齐，不等于运行时 SP 已满足该对齐。
pub(crate) fn validate(
    plan: &crate::AbiPlan,
    sig: &crate::Signature,
    target: &dyn crate::AbiTarget,
    rules: &crate::AbiRules,
) -> Result<(), AbiError> {
    use crate::{Placement, PointerLoc, RetLoc};
    let pointer = &target.pointer_layout();
    let conv = &plan.conv;
    let bound = limit(conv, pointer)?;
    let stack = &plan.stack;
    if stack.named_slot_bytes != rules.stack.named_slot()
        || stack.named_scalar_placement != rules.stack.named_scalar_placement
        || stack.caller_copy_min_align != rules.stack.caller_copy_min_align
        || !stack.caller_copy_min_align.is_power_of_two()
        || stack.caller_copy_min_align > bound
        || stack.slot_bytes != rules.stack.slot_bytes
        || !stack.align.is_power_of_two()
        || stack.align > bound
        || stack.shadow_bytes > stack.arg_area_bytes
        || stack.first_arg_offset < 0
    {
        return Err(error(conv, "栈基准、槽单位、对齐或 shadow 范围无效"));
    }
    let total = stack.arg_area_bytes.checked_add(stack.byval_area_bytes);
    if total.is_none_or(|n| n > bound) || plan.callee_pop_bytes > bound {
        return Err(error(conv, "参数区与副本区总量超出目标地址或帧范围"));
    }
    if u32::try_from(stack.first_arg_offset)
        .ok()
        .and_then(|n| n.checked_add(stack.arg_area_bytes))
        .is_none_or(|n| n > bound)
    {
        return Err(error(conv, "参数区末尾超出目标地址或被调方帧坐标"));
    }
    let mut ranges = Vec::new();
    let mut copies = Vec::new();
    let region = |offset: u32, size: u32, align: u32, area: u32| -> Result<(u32, u32), AbiError> {
        let end = offset.checked_add(size);
        if align == 0
            || align > bound
            || !offset.is_multiple_of(align)
            || end.is_none_or(|end| end > area)
        {
            return Err(error(
                conv,
                format!(
                    "区域内对象 offset={offset} size={size} align={align} 不满足对齐或超出 area={area}"
                ),
            ));
        }
        Ok((offset, end.unwrap()))
    };
    // 钩子调整后的计划仍须从声明的 SP 保证与实参槽重算，不信任 Placement.align。
    let guaranteed_at = |offset| {
        let entry = plan.va_area.as_ref()?.stack_slot(offset)?;
        carrier_alignment(
            entry,
            stack.first_arg_offset,
            rules.stack_align.min(stack.align),
        )
    };
    let pointer_minimum = |offset, unnamed| -> Result<u32, AbiError> {
        if !unnamed {
            return Ok(pointer.align);
        }
        guaranteed_at(offset)
            .map(|a| a.min(pointer.align))
            .ok_or_else(|| error(conv, "缺少地址载体的对齐依据"))
    };
    let mut named_end = stack.shadow_bytes;
    let mut first_unnamed = None::<u32>;
    let mut stack_range = |offset: i32, size: u32, align: u32, unnamed: bool| {
        let start = u32::try_from(i64::from(offset) - i64::from(stack.first_arg_offset))
            .map_err(|_| error(conv, "参数在调用点 SP 之前"))?;
        if start < stack.shadow_bytes {
            return Err(error(conv, "参数覆盖 shadow 区"));
        }
        let slot = if unnamed {
            let entry = plan
                .va_area
                .as_ref()
                .and_then(|va| va.stack_slot(offset))
                .ok_or_else(|| error(conv, "未命名参数缺少实际栈载体"))?;
            if entry.bytes != size || entry.unit == 0 {
                return Err(error(conv, "变参载体宽度或步长不符"));
            }
            if !align.is_power_of_two() || guaranteed_at(offset).is_none_or(|a| align > a) {
                return Err(error(conv, "声明的变参栈载体对齐高于实际载荷地址保证"));
            }
            entry.unit
        } else {
            rules.stack.named_slot()
        };
        if !unnamed && !start.is_multiple_of(slot) {
            return Err(error(conv, "栈参数起点与所属区域的槽单位不一致"));
        }
        region(start, size, align, stack.arg_area_bytes)?;
        let end = size
            .checked_next_multiple_of(slot)
            .and_then(|n| start.checked_add(n))
            .filter(|end| *end <= stack.arg_area_bytes)
            .ok_or_else(|| error(conv, "栈参数的完整槽超出所属区域"))?;
        if unnamed {
            first_unnamed = Some(first_unnamed.map_or(start, |old| old.min(start)));
        } else {
            named_end = named_end.max(end);
        }
        Ok((start, end))
    };
    let mut checked_operands = 0usize;
    for arg in &plan.args {
        let index = arg
            .index
            .ok_or_else(|| error(conv, "参数缺少原始类型索引"))?;
        let ty = sig
            .params
            .get(index)
            .map(|p| &p.1)
            .ok_or_else(|| error(conv, "参数类型索引越界"))?;
        let attrs = sig.attr(index);
        let unnamed = sig.variadic && index >= sig.fixed_count;
        if unnamed {
            let va = plan
                .va_area
                .as_ref()
                .ok_or_else(|| error(conv, "缺少变参区"))?;
            let access = va.arg_rules.access(ty).map_err(|msg| error(conv, msg))?;
            if !attrs.sret
                && let Some(indirect) = access.indirect(u64::from(ty.size))
            {
                // 地址占用哪个物理槽，与这个地址是否指向调用方副本，是两件不同的事。
                // 线性内联不能接受任何间接载体；声明间接时仍必须保留副本的位置。
                let compatible = match &arg.place {
                    Placement::Indirect { copy_offset, .. } => indirect && copy_offset.is_some(),
                    _ => !indirect,
                };
                if !compatible {
                    return Err(error(conv, "变参声明与实际对象或地址载体不一致"));
                }
            }
            if let Some(entry) = access.stack_rule(stack.slot_bytes).bind(&arg.place, ty) {
                if va.stack_operands.get(checked_operands) != Some(&entry) {
                    return Err(error(conv, "载体与原始实参及传递方式不符"));
                }
                checked_operands += 1;
            }
        }
        // 不把另一个可被钩子修改的字段当作原始对象大小的证明。
        if arg.size != ty.size {
            return Err(error(conv, "参数计划大小与原始类型不一致"));
        }
        match &arg.place {
            Placement::RegStack {
                split,
                offset,
                size,
                align,
                ..
            } => {
                if *split == 0
                    || split.checked_add(*size) != Some(ty.size)
                    || *align < attrs.align.unwrap_or(1)
                {
                    return Err(error(conv, "分槽参数的对象覆盖或声明对齐无效"));
                }
                let mut covered = 0u32;
                for part in &arg.parts {
                    if part.offset != covered || part.size == 0 {
                        return Err(error(conv, "分槽参数寄存器前缀不是连续对象字节"));
                    }
                    covered = covered
                        .checked_add(part.size)
                        .ok_or_else(|| error(conv, "分槽参数前缀大小溢出"))?;
                }
                if covered != *split {
                    return Err(error(conv, "分槽参数前缀与栈尾边界不一致"));
                }
                ranges.push(stack_range(*offset, *size, *align, unnamed)?);
            }
            Placement::Stack {
                offset,
                size,
                align,
            }
            | Placement::StackByVal {
                offset,
                size,
                align,
            } => {
                // sret 声明的对象对齐属于结果缓冲；地址载体使用实际指针对齐。
                let declared_align = if attrs.sret {
                    pointer_minimum(*offset, unnamed)?
                } else {
                    attrs.align.unwrap_or(1)
                };
                if *size != ty.size.max(1) || *align < declared_align {
                    return Err(error(conv, "参数栈大小或声明对齐与签名不一致"));
                }
                ranges.push(stack_range(*offset, *size, *align, unnamed)?);
            }
            Placement::Indirect {
                pointer: loc,
                copy_offset,
            } => {
                if let PointerLoc::Stack {
                    offset,
                    size,
                    align,
                } = loc
                {
                    // 指针规则可提高栈对齐；对象副本的过对齐不传递给地址本身。
                    if *size != pointer.size
                        || *align < pointer_minimum(*offset, unnamed)?
                        || !align.is_power_of_two()
                    {
                        return Err(error(conv, "间接指针栈布局与目标指针不一致"));
                    }
                    ranges.push(stack_range(*offset, *size, *align, unnamed)?);
                }
                if let Some(offset) = copy_offset {
                    let size = ty.size;
                    let align = crate::plan::caller_copy_alignment(
                        stack.caller_copy_min_align,
                        ty.align,
                        attrs.align.unwrap_or(1),
                    );
                    copies.push(region(*offset, size, align, stack.byval_area_bytes)?);
                }
            }
            _ => {}
        }
    }
    if plan.va_area.as_ref().is_some_and(|va| {
        va.stack_operands.len() != checked_operands
            || va
                .stack_operands
                .windows(2)
                .any(|w| w[0].frame >= w[1].frame)
    }) {
        return Err(error(conv, "多余或无序的变参栈载体"));
    }
    if let Some(PointerLoc::Stack {
        offset,
        size,
        align,
    }) = &plan.hidden.sret
    {
        let unnamed = sig.variadic
            && sig
                .attrs
                .iter()
                .enumerate()
                .any(|(i, a)| a.sret && i >= sig.fixed_count);
        if *size != pointer.size
            || *align < pointer_minimum(*offset, unnamed)?
            || !align.is_power_of_two()
        {
            return Err(error(conv, "隐藏结果地址的栈布局与目标指针不一致"));
        }
        // 显式 sret 是同一个输入，已由其原始参数位置登记；隐式地址另占范围。
        if !sig.attrs.iter().any(|attrs| attrs.sret) {
            ranges.push(stack_range(*offset, *size, *align, false)?);
        }
    }
    for mut spans in [ranges, copies] {
        spans.retain(|(start, end)| start != end);
        spans.sort_unstable();
        if spans.windows(2).any(|p| p[0].1 > p[1].0) {
            return Err(error(conv, "独立参数或对象副本的字节范围重叠"));
        }
    }
    if let RetLoc::Indirect { size, align } = plan.ret
        && (size > bound || align == 0 || align > bound)
    {
        return Err(error(conv, "间接返回对象超出目标范围或对齐无效"));
    }
    if plan.va_area.is_some() != sig.variadic {
        return Err(error(conv, "变参区域与源签名不一致"));
    }
    if let Some(va) = &plan.va_area {
        let start = va.start.stack_bytes;
        if named_end.checked_next_multiple_of(stack.slot_bytes) != Some(start)
            || first_unnamed.is_some_and(|offset| offset < start)
            || start > stack.arg_area_bytes
        {
            return Err(error(conv, "变参起点与命名参数栈区的完整边界不一致"));
        }
        validate_va(conv, va, bound)?;
        if let Some(save) = &va.save {
            let topology = target.register_topology();
            for slot in &save.slots {
                let reg = &slot.reg;
                // 保存区读取的是实际物理视图；文件名不决定其可保存的字节数。
                // 最终是否有精确宽度的存储指令仍由后端模板选择验证。
                if reg.index >= target.reg_count()
                    || target.reg_class(reg.index) != reg.class
                    || target.reg_slot(reg.index) != reg.slot
                    || topology.get(reg.preg()).is_none_or(|storage| {
                        slot.size > (storage.value.end - storage.value.start) / 8
                    })
                {
                    return Err(error(conv, "变参保存槽不是容量足够的物理视图"));
                }
            }
        }
        if let Some(save) = &va.save
            && let Some(offset) = save.frame_offset
        {
            // home 必须完整且恰好覆盖 shadow，才与后续栈参数构成单一线性区。
            if offset != stack.first_arg_offset
                || save.size != stack.shadow_bytes
                || va.save_contiguous
                || va.arg_rules.int.base.is_some()
                || va.arg_rules.float.base.is_some()
                || va.arg_rules.int.overflow.is_some()
                || va.arg_rules.float.overflow.is_some()
                || va.arg_rules.int.cursor != va.arg_rules.float.cursor
                || va.fields[va.arg_rules.int.cursor].size != pointer.size
                || va.arg_rules.int.step != stack.slot_bytes
                || va.arg_rules.float.step != stack.slot_bytes
                || save.slots.iter().any(|s| s.size != stack.slot_bytes)
            {
                return Err(error(conv, "home 保存区必须覆盖 shadow 并使用单一地址游标"));
            }
        }
    }
    Ok(())
}

/// 字段与保存槽都是实际内存范围；钩子不能绕过引擎的 checked 分配。
fn validate_va(conv: &str, va: &crate::VaArea, bound: u32) -> Result<(), AbiError> {
    let check_area = |size: u32, align: u32| {
        if size > bound || !align.is_power_of_two() || align > bound {
            Err(error(conv, "变参区域大小或对齐超出目标范围"))
        } else {
            Ok(())
        }
    };
    check_area(va.size, va.align)?;
    let check_ranges = |area: u32, spans: Vec<(u32, u32)>| {
        let mut ranges = Vec::with_capacity(spans.len());
        for (offset, size) in spans {
            let end = offset.checked_add(size).filter(|end| *end <= area);
            let Some(end) = end.filter(|_| size != 0) else {
                return Err(error(conv, "变参字段或保存槽为空或超出所属区域"));
            };
            ranges.push((offset, end));
        }
        ranges.sort_unstable();
        if ranges.windows(2).any(|p| p[0].1 > p[1].0) {
            return Err(error(conv, "变参字段或保存槽重叠"));
        }
        Ok(())
    };
    check_ranges(
        va.size,
        va.fields.iter().map(|f| (f.offset, f.size)).collect(),
    )?;
    if let Some(save) = &va.save {
        check_area(save.size, save.align)?;
        check_ranges(
            save.size,
            save.slots.iter().map(|s| (s.offset, s.size)).collect(),
        )?;
    }
    if let Some(
        crate::plan::VaAggregateArgRule::Homogeneous { vector_bytes, .. }
        | crate::plan::VaAggregateArgRule::LinearWithInlineHomogeneous { vector_bytes, .. },
    ) = &va.arg_rules.aggregate
        && !crate::TyView::valid_vector_widths(vector_bytes)
    {
        return Err(error(conv, "同质向量成员宽度无效"));
    }
    if matches!(
        va.arg_rules.aggregate,
        Some(crate::plan::VaAggregateArgRule::LinearWithInlineHomogeneous { max_members: 0, .. })
    ) {
        return Err(error(conv, "线性同质对象取参的成员上限必须非零"));
    }
    for rule in [&va.arg_rules.int, &va.arg_rules.float].into_iter().chain(
        va.arg_rules.aggregate.as_ref().and_then(|a| match a {
            crate::plan::VaAggregateArgRule::Linear { rule }
            | crate::plan::VaAggregateArgRule::LinearWithInlineHomogeneous { rule, .. } => {
                Some(rule)
            }
            crate::plan::VaAggregateArgRule::Eightbyte
            | crate::plan::VaAggregateArgRule::Homogeneous { .. } => None,
        }),
    ) {
        if [Some(rule.cursor), rule.base, rule.overflow]
            .into_iter()
            .flatten()
            .any(|i| i >= va.fields.len())
            || rule.step == 0
            || rule.step > bound
            || rule.overflow_step == 0
            || rule.overflow_step > bound
            || rule.cursor_origin > bound
        {
            return Err(error(conv, "变参游标字段索引或步长超出范围"));
        }
    }
    if matches!(
        va.arg_rules.aggregate,
        Some(
            crate::plan::VaAggregateArgRule::Eightbyte
                | crate::plan::VaAggregateArgRule::Homogeneous { .. }
        )
    ) {
        let int = va.arg_rules.int;
        let float = va.arg_rules.float;
        let homogeneous = matches!(
            va.arg_rules.aggregate,
            Some(crate::plan::VaAggregateArgRule::Homogeneous { .. })
        );
        if let Some(crate::plan::VaAggregateArgRule::Homogeneous {
            max_members,
            indirect_above,
            ..
        }) = va.arg_rules.aggregate
            && (max_members == 0
                || indirect_above == 0
                || (int.cursor_counts_down && !int.signed_limit)
                || (float.cursor_counts_down && !float.signed_limit))
        {
            return Err(error(
                conv,
                "同质对象取参阈值必须非零，顶端负游标需要有符号比较",
            ));
        }
        if va.save.is_none()
            || int.base.is_none()
            || float.base.is_none()
            || int.cursor == float.cursor
            || int.overflow.is_none()
            || int.overflow != float.overflow
            || int.overflow_step != float.overflow_step
            || (!homogeneous && (int.step < 8 || float.step < 16))
        {
            return Err(error(
                conv,
                if homogeneous {
                    "同质对象取参需要独立游标、完整保存槽及共享溢出指针"
                } else {
                    "eightbyte 取参需要独立游标、完整保存槽及共享溢出指针"
                },
            ));
        }
        for r in [int, float] {
            if r.base == Some(int.cursor)
                || r.base == Some(float.cursor)
                || r.overflow == Some(int.cursor)
                || r.overflow == Some(float.cursor)
                || r.base == r.overflow
            {
                return Err(error(
                    conv,
                    if homogeneous {
                        "同质对象游标、基址和溢出指针角色冲突"
                    } else {
                        "eightbyte 游标、基址和溢出指针角色冲突"
                    },
                ));
            }
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests;

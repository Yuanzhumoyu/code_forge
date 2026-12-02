//! 所有帧搬运共用物理视图选择。类别名称不代表存储身份，编码号也不能跨视图复用。
use super::*;

pub(super) fn helpers(model: &IsaModel, infos: &[InstInfo]) -> Result<TokenStream, String> {
    let mut entries = Vec::new();
    let mut guards = Vec::new();
    let mut costs = Vec::new();
    for (id, template) in model.spill.values().enumerate() {
        let class = template.class;
        let width = template.bytes.unwrap_or(class.bytes());
        let align = template.align.unwrap_or(1);
        if width == 0 || width > class.bytes() {
            return Err("spill template requires a positive width within its carrier".into());
        }
        if align == 0 {
            return Err("spill template alignment must be positive".into());
        }
        let from_sp = template.offset_base.as_deref() == Some("sp");
        let mut contexts = Vec::new();
        let mut cost_contexts = Vec::new();
        for force_sp in [false, true] {
            let base_override = if force_sp {
                model.machine_frame().map(|f| f.sp.as_str())
            } else {
                None
            };
            let load =
                super::template::Transfer::parse(infos, model, template, true, base_override)?
                    .accepts(infos, model)?;
            let store =
                super::template::Transfer::parse(infos, model, template, false, base_override)?
                    .accepts(infos, model)?;
            contexts.push(quote! { #force_sp => (#load) && (#store) });
            for is_load in [false, true] {
                let cost = super::template::Transfer::parse(
                    infos,
                    model,
                    template,
                    is_load,
                    base_override,
                )?
                .cost(infos, model)?;
                cost_contexts.push(quote! { (#force_sp, #is_load) => { #cost } });
            }
        }
        guards.push(quote! { #id => match force_sp { #(#contexts,)* } });
        costs.push(quote! { #id => match (force_sp, load) { #(#cost_contexts,)* } });
        entries.push((
            width,
            id,
            quote! { (#class, #width, #align, #from_sp, #id) },
        ));
    }
    // 最小足够搬运优先；相同宽度保持声明表顺序，选择只发生在相同物理资源内。
    entries.sort_by_key(|(width, id, _)| (*width, *id));
    let rows: Vec<_> = entries.into_iter().map(|(_, _, row)| row).collect();
    let push_pop = super::saved::push_pop(infos)?;
    let load = dispatch(infos, model, true)?;
    let store = dispatch(infos, model, false)?;
    let stack = model.machine_frame().map(|f| f.sp.as_str());
    let stack_load = dispatch_base(infos, model, true, stack)?;
    let stack_store = dispatch_base(infos, model, false, stack)?;
    Ok(quote! {
        #push_pop
        fn __frame_topology() -> &'static forge_ir::RegTopology {
            static TOPOLOGY: std::sync::OnceLock<forge_ir::RegTopology> = std::sync::OnceLock::new();
            TOPOLOGY.get_or_init(||
                <RegInfo as crate::machine::reg_info::TargetRegInfo>::register_topology(&RegInfo))
        }

        fn __frame_candidates(
            reg: forge_ir::PReg, width: u16, capacity: u16, force_sp: bool,
        ) -> Result<Vec<(usize, crate::machine::frame::SpillLayout, bool)>, crate::IrError> {
            let topology = __frame_topology();
            let mut candidates = Vec::new();
            let mut chosen_width = None;
            // reg 标识物理资源与起点，width 是这次搬运的要求。ABI 参数池可能
            // 采用窄视图，变参区却保存其完整宽视图；必须查询目标真实声明的
            // 同源视图，不能以池的类别宽度限制它，也不能凭空扩大物理存储。
            if width != 0 && topology.get(reg).is_some() {
                for &(class, bytes, align, from_sp, id) in
                    &[#(#rows),*] as &[(forge_ir::RegClass, u16, u32, bool, usize)]
                {
                    if bytes >= width && bytes <= capacity && topology.view_as(reg, class).is_some()
                        && match id { #(#guards,)* _ => false }
                    {
                        if chosen_width.is_some_and(|w| w != bytes) { break; }
                        chosen_width = Some(bytes);
                        candidates.push((id, crate::machine::frame::SpillLayout { size: u32::from(bytes), align }, force_sp || from_sp));
                    }
                }
            }
            if candidates.is_empty() {
                return Err(crate::IrError::capability("SPEC_FRAME_OP_MISSING",
                    format!("frame transfer: no physical template for {reg:?}, width={width}, capacity={capacity}")));
            }
            Ok(candidates)
        }

        fn __frame_layout(reg: forge_ir::PReg, width: u16, capacity: u16, force_sp: bool)
            -> Result<crate::machine::frame::SpillLayout, crate::IrError> {
            let candidates = __frame_candidates(reg, width, capacity, force_sp)?;
            let mut layout = candidates[0].1;
            for &(_, next, _) in &candidates[1..] { layout = layout.merge(next)?; }
            Ok(layout)
        }

        fn __frame_emit(
            reg: forge_ir::PReg, width: u16, capacity: u16,
            address: crate::machine::frame::FrameAddress, force_sp: bool, load: bool,
            sink: &mut crate::CodeSink,
        ) -> Result<(crate::machine::frame::SpillLayout, bool, i64), crate::IrError> {
            let candidates = __frame_candidates(reg, width, capacity, force_sp)?;
            let mut ranked = Vec::new();
            // 同一最小搬运宽度的全部模板共享布局。先按地址指令数排序，
            // 同成本保留声明顺序；避免为了比较而展开大量永远不会执行的加法。
            for (__template, layout, from_sp) in candidates {
                let Some(__off) = (if from_sp { address.sp } else { address.fp }) else { continue; };
                let cost: Option<u64> = match __template { #(#costs,)* _ => None };
                if let Some(cost) = cost { ranked.push((cost, __template, layout, from_sp, __off)); }
            }
            ranked.sort_by_key(|&(cost, id, _, _, _)| (cost, id));
            let mut last_error = None;
            for (_, __template, layout, from_sp, __off) in ranked {
                let __preg = reg;
                let encoded = (|| -> Result<Vec<u8>, crate::IrError> {
                    // 候选试编码只读取请求能力，失败不能修改 sink；下一候选可继续匹配。
                    let __sink = &*sink;
                    match (force_sp, load) {
                        (false, true) => { #load }
                        (false, false) => { #store }
                        (true, true) => { #stack_load }
                        (true, false) => { #stack_store }
                    }
                })();
                match encoded {
                    Ok(bytes) => {
                        sink.put_bytes(&bytes);
                        return Ok((layout, from_sp, __off));
                    }
                    Err(error) => last_error = Some(error),
                }
            }
            if let Some(error) = last_error { return Err(error); }
            Err(crate::IrError::capability(
                "SPEC_FRAME_OP_MISSING", format!("frame transfer: no encodable address for {reg:?}: {address:?}")))
        }

        fn __spill_layout(class: forge_ir::RegClass) -> Result<Option<crate::machine::frame::SpillLayout>, crate::IrError> {
            let mut layout: Option<crate::machine::frame::SpillLayout> = None;
            let inventory = <RegInfo as crate::machine::reg_info::TargetRegInfo>::register_classes(&RegInfo);
            let allocated = inventory.iter().find(|c| c.reg_class == class);
            let scratch = <RegInfo as crate::machine::reg_info::TargetRegInfo>::scratch_regs(&RegInfo);
            // 对所有可搬运落点取公共布局，包含保留但可用于 ABI 的入口源。
            // 无状态或特殊保留寄存器不能使整个类失效；可分配位置与 spill scratch
            // 则必须全部可搬运。ABI 若显式指定不可搬运的源，由实际搬运查询拒绝。
            for (reg, _) in __frame_topology().views().into_iter().filter(|(r, _)| r.class == class) {
                let Ok(next) = __frame_layout(reg, class.bytes(), u16::MAX, false) else {
                    if allocated.is_some_and(|c| c.allocatable.contains(&reg.num))
                        || scratch.iter().any(|&s| __frame_topology().view_as(s, class) == Some(reg)) {
                        return Ok(None);
                    }
                    continue;
                };
                layout = Some(match layout { Some(old) => old.merge(next)?, None => next });
            }
            Ok(layout)
        }

        fn __frame_encoding(reg: forge_ir::PReg, class: forge_ir::RegClass) -> Result<u32, crate::IrError> {
            let topology = __frame_topology();
            topology.get(reg).and_then(|_| topology.view_as(reg, class)).map(|r| r.num).ok_or_else(||
                crate::IrError::capability("SPEC_FRAME_OP_MISSING",
                    format!("frame transfer: no {class:?} encoding view of {reg:?}")))
        }
    })
}

/// 选中的模板 ID 同时决定指令和 SP/FP 坐标，避免独立推导出不同结果。
pub(super) fn dispatch(
    infos: &[InstInfo],
    model: &IsaModel,
    load: bool,
) -> Result<TokenStream, String> {
    dispatch_base(infos, model, load, None)
}

/// FP 尚未建立或正在恢复时，使用 SP 场景选出的模板；布局必须使用同一场景。
pub(super) fn dispatch_base(
    infos: &[InstInfo],
    model: &IsaModel,
    load: bool,
    base_override: Option<&str>,
) -> Result<TokenStream, String> {
    let mut arms = Vec::new();
    for (id, t) in model.spill.values().enumerate() {
        let body = super::template::Transfer::parse(infos, model, t, load, base_override)?
            .emit(infos, model)?;
        arms.push(quote! { #id => { #body } });
    }
    Ok(quote! { match __template { #(#arms,)* _ => unreachable!("validated frame template") } })
}

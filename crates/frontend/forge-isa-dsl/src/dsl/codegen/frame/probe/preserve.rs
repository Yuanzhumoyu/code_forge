//! 临时保存使用与普通帧相同的物理模板，但限制为无额外寄存器写入的 SP 直达。
use super::*;

fn adjust(
    infos: &[InstInfo],
    model: &IsaModel,
    frame: &AbiFrame,
    load: bool,
) -> Result<TokenStream, String> {
    let missing = quote! { return Err(crate::IrError::Emit("stack probe preservation requires SP adjustment".into())); };
    let Ok(name) = role_name(
        infos,
        if load {
            Role::FrameFree
        } else {
            Role::FrameAlloc
        },
    ) else {
        return Ok(missing);
    };
    let info = inst_info_by_name(infos, &name).unwrap();
    if info.inst.effect.iter().any(|e| *e != Effect::Pure)
        || info
            .inst
            .implicit_regs
            .as_ref()
            .is_some_and(|r| !r.is_empty())
    {
        return Ok(missing);
    }
    let (class, index) = register_alloc::named(model, &frame.sp)?;
    let mut fields = Vec::new();
    let (mut reads, mut writes, mut range) = (0, 0, None);
    for (_, field, slot, role) in &info.operands {
        let value = match slot.kind {
            OperandKind::Reg if register_encoding::accepts(model, slot, class, index)? => {
                reads += usize::from(*role != OperandRole::Out);
                writes += usize::from(*role != OperandRole::In);
                quote! { Reg::from_index(#index, #class) }
            }
            OperandKind::Imm if *role == OperandRole::In && range.is_none() && slot.unit() == 1 => {
                range = slot.imm_range();
                quote! { __chunk }
            }
            _ => return Ok(missing),
        };
        fields.push(quote! { #field: #value });
    }
    let Some((lo, hi)) = range else {
        return Ok(missing);
    };
    if reads != 1 || writes != 1 || lo > 0 || hi < 0 {
        return Ok(missing);
    }
    let negative = !load && frame.alloc_neg;
    if (negative && lo == 0) || (!negative && hi == 0) {
        return Ok(missing);
    }
    let sign = if !load && !frame.alloc_neg {
        -1i64
    } else {
        1i64
    };
    let vn = &info.vn;
    Ok(quote! {
        let mut __remaining = if #negative { -i64::from(__preservation.depth) } else { i64::from(__preservation.depth) };
        while __remaining != 0 {
            let __chunk = __remaining.clamp(#lo, #hi);
            let __bytes = __encode_for_sink(&Inst::#vn { #(#fields),* }, __sink).map_err(crate::IrError::Emit)?;
            __sink.put_bytes(&__bytes);
            __sink.cfi_event(crate::machine::cfi::CfiEvent::AdjustSp(#sign * __chunk))?;
            __remaining -= __chunk;
        }
    })
}

pub(super) fn generate(
    infos: &[InstInfo],
    model: &IsaModel,
    frame: &AbiFrame,
) -> Result<(TokenStream, TokenStream, TokenStream), String> {
    let mut candidates = Vec::new();
    let mut layouts = Vec::new();
    for template in model.spill.values() {
        let width = template.bytes.unwrap_or(template.class.bytes());
        let align = template.align.unwrap_or(1);
        let load =
            super::super::template::Transfer::parse(infos, model, template, true, Some(&frame.sp))?
                .probe(infos, model, true)?;
        let store = super::super::template::Transfer::parse(
            infos,
            model,
            template,
            false,
            Some(&frame.sp),
        )?
        .probe(infos, model, false)?;
        let (Some((accept_load, load)), Some((accept_store, store))) = (load, store) else {
            continue;
        };
        layouts.push(quote! {
            if __preg.class.bytes() == #width && #accept_load && #accept_store {
                __layouts.push((__preg, crate::machine::frame::SpillLayout { size: u32::from(#width), align: #align }));
            }
        });
        candidates.push(quote! {
            if __preg.class.bytes() == #width {
                let __load = (|| -> Result<Vec<u8>, crate::IrError> { #load })();
                let __store = (|| -> Result<Vec<u8>, crate::IrError> { #store })();
                if let (Ok(load), Ok(store)) = (__load, __store) {
                    result.push((crate::machine::frame::SpillLayout { size: u32::from(#width), align: #align }, load, store));
                }
            }
        });
    }
    let allocate = adjust(infos, model, frame, false)?;
    let free = adjust(infos, model, frame, true)?;
    let cfi_accepts = if let Some(unwind) = &frame.unwind {
        let views = unwind
            .registers
            .values()
            .flat_map(|group| group.columns.keys())
            .map(|name| cfi::named(model, name))
            .collect::<Result<Vec<_>, _>>()?;
        quote! { [#(#views),*].iter().any(|r| __topology.require(*r).value == __storage.value) }
    } else {
        quote! { true }
    };
    let prepare = quote! {
        let __transfers = |__preg: forge_ir::PReg, __off: i64| {
            let topology = __topology;
            let mut result: Vec<(crate::machine::frame::SpillLayout, Vec<u8>, Vec<u8>)> = Vec::new();
            #(#candidates)*
            result
        };
        let mut __layouts = Vec::new();
        for (__preg, __storage) in __topology.views() {
            // 保存动作也必须能描述展开状态；窄视图缺列时继续尝试有映射的完整宽视图。
            if !(#cfi_accepts) { continue; }
            let topology = __topology;
            #(#layouts)*
        }
        let mut __preserve_bytes = Vec::new();
        let __preservation = crate::machine::probe::ProbePreservation::plan(
            __topology, &__live, &__writes, crate::machine::probe::ProbeStack {
                reg: __stack, entry: __entry,
                call: crate::machine::stack::StackBase::congruent(__call_align, __call_residue)?,
                budget: __probe_budget,
            }, __layouts, |plan| {
                __preserve_bytes.clear();
                for slot in plan.saved.slots() {
                    let offset = i64::from(plan.depth - slot.depth);
                    let (_, load, store) = __transfers(slot.reg, offset).into_iter().find(|(layout, _, _)|
                        __entry.require_alignment(-i64::from(slot.depth), layout.align).is_ok())
                        .ok_or_else(|| crate::IrError::Emit("probe save address is not directly encodable".into()))?;
                    __preserve_bytes.push((slot.reg, offset, load, store));
                }
                Ok(())
            })?;
        // 临时区已占据这部分深度；helper 从下降后的 SP 探测剩余区域。
        let __probe_depth = __total_depth.checked_sub(__preservation.depth)
            .ok_or_else(|| crate::IrError::Emit("probe temporary area exceeds total depth".into()))?;
    };
    let save = quote! {
        if __preservation.depth != 0 {
            __sink.cfi_event(crate::machine::cfi::CfiEvent::RememberState)?;
            #allocate
            for (reg, offset, _, store) in &__preserve_bytes {
                __sink.put_bytes(store);
                __sink.cfi_event(crate::machine::cfi::CfiEvent::Save { reg: *reg, from_fp: false, offset: *offset })?;
            }
        }
    };
    let restore = quote! {
        if __preservation.depth != 0 {
            for (reg, _, load, _) in __preserve_bytes.iter().rev() {
                __sink.put_bytes(load);
                __sink.cfi_event(crate::machine::cfi::CfiEvent::Restore(*reg))?;
            }
            #free
            __sink.cfi_event(crate::machine::cfi::CfiEvent::RestoreState)?;
        }
    };
    Ok((prepare, save, restore))
}

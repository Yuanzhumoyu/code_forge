//! 固定保存区与 ABI 保存区共用物理槽模型；这里只描述 FP 建立前后的时序。
use super::*;

pub(super) fn declaration(model: &IsaModel, infos: &[InstInfo]) -> Result<TokenStream, String> {
    let mut regs = Vec::new();
    if let (Ok(push), Ok(pop)) = (role_name(infos, Role::Push), role_name(infos, Role::Pop)) {
        let class = |name: &str| -> Result<RegClass, String> {
            let info = infos
                .iter()
                .find(|i| i.inst.name == name)
                .ok_or("missing push/pop")?;
            if info.operands.len() != 1 || info.operands[0].2.kind != OperandKind::Reg {
                return Err(format!("{name}: push/pop requires exactly one register"));
            }
            info.operands[0]
                .2
                .class
                .ok_or_else(|| format!("{name}: push/pop requires a register class"))
        };
        if class(&push)? != class(&pop)? {
            return Err("push/pop must preserve the same register class".into());
        }
    }
    if let Some(frame) = model.machine_frame() {
        let topology = crate::dsl::register_alloc::topology(model)?;
        let storage =
            |name: &str| crate::dsl::register_alloc::named_storage(model, &topology, name);
        let stack = storage(&frame.sp)?;
        let scratch = frame.address_scratch.as_deref().map(storage).transpose()?;
        let saved = frame
            .saved
            .iter()
            .map(|name| storage(name))
            .collect::<Result<Vec<_>, _>>()?;
        if !frame.saved.is_empty() {
            for role in [Role::FrameAlloc, Role::FrameFree] {
                role_name(infos, role)
                    .map_err(|_| "fixed saves require frame_alloc and frame_free")?;
            }
        }
        for (index, (name, view)) in frame.saved.iter().zip(&saved).enumerate() {
            // 恢复动作也是写入：名字不同、类别不同或编码号不同都不能掩盖别名冲突。
            if view.conflicts(stack) || scratch.is_some_and(|s| view.conflicts(s)) {
                return Err("fixed saved register conflicts with SP/address scratch".into());
            }
            if saved[..index]
                .iter()
                .any(|previous| view.conflicts(previous))
            {
                return Err("frame.saved contains conflicting physical views".into());
            }
            regs.push(cfi::named(model, name)?);
        }
        if !frame.saved.is_empty()
            && role_name(infos, Role::FrameSet).is_err()
            && frame.fp.is_some()
        {
            return Err("fixed frame saves with FP require frame_set".into());
        }
        // frame_set 会改写 FP，调用会改写 link。保存义务是完整写入范围，
        // 不是名字或窄视图的值宽；清零高位的写入也必须有入口快照。
        // 多个互不干扰的片段可以共同覆盖义务，但片段间不能留下空洞。
        if role_name(infos, Role::FrameSet).is_ok() {
            for name in frame
                .fp
                .iter()
                .map(String::as_str)
                .chain(model.machine_link_reg())
            {
                let required = storage(name)?;
                let mut regions: Vec<_> = saved
                    .iter()
                    .filter(|s| s.resource == required.resource)
                    .map(|s| (s.start, s.end))
                    .collect();
                regions.sort_unstable();
                let mut covered = required.write[0];
                for (start, end) in regions {
                    if start > covered {
                        break;
                    }
                    covered = covered.max(end);
                }
                if covered < required.write[1] {
                    return Err(format!("frame.saved must preserve {name} before frame_set"));
                }
            }
        }
    }
    Ok(quote! {
        fn fixed_saved_registers(&self) -> Vec<forge_ir::PReg> { vec![#(#regs),*] }
    })
}

/// 分配前的槽表是发射的必需输入；直接调用后端也不能静默漏掉固定保存义务。
pub(super) fn guard() -> TokenStream {
    quote! {
        let __fixed = <FrameLowering as crate::machine::frame::TargetFrameLowering>::fixed_saved_registers(&FrameLowering);
        if !__fixed.iter().copied().eq(__rm.fixed_saved_registers.slots().iter().map(|s| s.reg)) {
            return Err(crate::IrError::capability("SPEC_FRAME_OP_MISSING", "fixed save layout is missing or inconsistent"));
        }
    }
}

pub(super) fn sequence(
    infos: &[InstInfo],
    model: &IsaModel,
    frame: &AbiFrame,
    outside: bool,
    load: bool,
    slots: TokenStream,
) -> Result<TokenStream, String> {
    let prefix_adjust = if outside {
        let amount = if !load && frame.alloc_neg {
            quote! { -i64::from(__area.prefix()) }
        } else {
            quote! { i64::from(__area.prefix()) }
        };
        sp_adjust_stmt(infos, model, frame, if load { Role::FrameFree } else { Role::FrameAlloc },
            &amount, false, false)?.unwrap_or_else(|| quote! {
                return Err(crate::IrError::capability("SPEC_FRAME_OP_MISSING", "frame prefix needs SP adjustment"));
            })
    } else {
        quote! {}
    };
    let before = if outside && !load {
        quote! { if __area.prefix() != 0 { #prefix_adjust } }
    } else {
        quote! {}
    };
    let after = if outside && load {
        quote! { if __area.prefix() != 0 { #prefix_adjust } }
    } else {
        quote! {}
    };
    let event = cfi::event(if load {
        quote! { Restore(__preg) }
    } else {
        quote! { Save { reg: __preg, from_fp: false, offset: __off } }
    });
    let iter = if load {
        quote! { __slots.iter().enumerate().rev() }
    } else {
        quote! { __slots.iter().enumerate() }
    };
    let mut body = quote! {
        __frame_emit(__preg, __preg.class.bytes(), __preg.class.bytes(),
            crate::machine::frame::FrameAddress::from_sp(__off), true, #load, __sink)?;
    };
    if outside {
        let amount = if !load && frame.alloc_neg {
            quote! { -__save_bytes }
        } else {
            quote! { __save_bytes }
        };
        let adjust = sp_adjust_stmt(
            infos,
            model,
            frame,
            if load {
                Role::FrameFree
            } else {
                Role::FrameAlloc
            },
            &amount,
            false,
            false,
        )?
        .unwrap_or_else(|| {
            quote! {
                return Err(crate::IrError::capability("SPEC_FRAME_OP_MISSING",
                    "saved registers need frame_alloc/frame_free"));
            }
        });
        body = if load {
            quote! { #body #event #adjust }
        } else {
            quote! { #adjust #body #event }
        };
        // push/pop 是可选的完整槽实现；宽度或对齐不合时使用同一槽的显式访存。
        if let (Ok(push), Ok(pop)) = (role_name(infos, Role::Push), role_name(infos, Role::Pop)) {
            let name = if load { &pop } else { &push };
            let info = infos
                .iter()
                .find(|i| &i.inst.name == name)
                .ok_or("missing push/pop")?;
            let (_, fid, slot, _) = info.operands.first().ok_or("push/pop needs a register")?;
            let class = slot.class.ok_or("push/pop needs a register class")?;
            let vn = &info.vn;
            let sign = match frame.stack_growth {
                crate::dsl::model::StackGrowth::Down => {
                    if load {
                        1i64
                    } else {
                        -1i64
                    }
                }
                crate::dsl::model::StackGrowth::Up => {
                    if load {
                        -1i64
                    } else {
                        1i64
                    }
                }
            };
            let sp_event = cfi::event(quote! { AdjustSp(#sign * __save_bytes) });
            body = quote! {
                if __preg.class == #class && __frame_push_pop(__preg)
                    && __save_bytes == i64::from(__preg.class.bytes()) {
                    let __bytes = __encode_for_sink(&Inst::#vn { #fid: Reg::from_index(__preg.num, __preg.class) }, __sink)
                        .map_err(crate::IrError::Emit)?;
                    __sink.put_bytes(&__bytes);
                    #sp_event #event
                } else { #body }
            };
        }
    } else {
        body = quote! { #body #event };
    }
    let offset = if outside {
        quote! { 0i64 }
    } else if frame.stack_growth == crate::dsl::model::StackGrowth::Up {
        quote! { i64::from(__slot.depth) - i64::from(__frame_size) }
    } else {
        quote! { i64::from(__frame_size) - i64::from(__slot.depth) }
    };
    Ok(quote! {
        {
            let __area = #slots;
            let __slots = __area.slots();
            #before
            for (__index, __slot) in #iter {
                let __preg = __slot.reg;
                let __previous = if __index == 0 { __area.prefix() } else { __slots[__index - 1].depth };
                let __save_bytes = i64::from(__slot.depth - __previous);
                let __off = #offset;
                #body
            }
            #after
        }
    })
}

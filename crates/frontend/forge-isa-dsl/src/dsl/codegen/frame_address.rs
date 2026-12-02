//! 帧地址物化：普通 lowering 与保存/恢复、spill、变参保存区共用目标声明。
//!
//! 地址宽度来自 machine.addr；宿主 i64 只承载帧坐标，不是目标运算宽度。
//! 只改专用地址寄存器，不移动 SP，也不占用仍装着 spill 值的暂存寄存器。
use super::super::model::*;
use super::InstInfo;
use super::register_encoding;
use proc_macro2::TokenStream;
use quote::quote;

pub(super) fn validate(model: &IsaModel, infos: &[InstInfo]) -> Result<(), String> {
    let Some(frame) = model.machine_frame() else {
        return Ok(());
    };
    let (scratch, add) = match (&frame.address_scratch, &frame.address_add) {
        (None, None) if frame.address_sub.is_none() => return Ok(()),
        (Some(s), Some(a)) => (s, a),
        _ => return Err("[machine.frame]: address_scratch 与 address_add 必须成对声明".into()),
    };
    let machine = model.machine.as_ref().expect("frame belongs to machine");
    let addr = model.addr_class()?;
    if crate::dsl::register_alloc::named(model, scratch)?.0 != addr {
        return Err(format!(
            "[machine.frame].address_scratch: {scratch} 不属于地址类 {addr:?}"
        ));
    }
    let topology = crate::dsl::register_alloc::topology(model)?;
    let storage = |name: &str| crate::dsl::register_alloc::named_storage(model, &topology, name);
    let address = storage(scratch)?;
    // fixed 允许用别名声明，但保留范围必须覆盖地址写入的全部位；只保留低位
    // 不能阻止分配器把高位视图分给活值。冲突使用真实资源，不使用类别或编码号。
    let reserved = machine
        .fixed
        .iter()
        .map(|n| storage(n))
        .collect::<Result<Vec<_>, _>>()?;
    let independent = machine
        .scratch
        .iter()
        .chain(std::iter::once(&frame.sp))
        .chain(frame.fp.iter())
        .chain(machine.link.iter())
        .chain(frame.saved.iter())
        .map(|n| storage(n))
        .collect::<Result<Vec<_>, _>>()?;
    if !reserved.iter().any(|s| {
        s.resource == address.resource
            && s.write[0] <= address.write[0]
            && s.write[1] >= address.write[1]
    }) || independent.iter().any(|s| address.conflicts(s))
    {
        return Err("[machine.frame].address_scratch: 必须是独立的 fixed 寄存器，不能与 scratch/sp/fp/link 重合".into());
    }
    for (name, subtract) in
        std::iter::once((add, false)).chain(frame.address_sub.iter().map(|name| (name, true)))
    {
        let info = infos
            .iter()
            .find(|i| &i.inst.name == name)
            .ok_or_else(|| format!("[machine.frame]: 未知地址运算指令 {name}"))?;
        let mut inputs = 0;
        let mut outputs = 0;
        let mut immediates = 0;
        for (_, _, slot, role) in &info.operands {
            match (slot.kind, role) {
                (OperandKind::Reg, OperandRole::In) if slot.class == Some(addr) => inputs += 1,
                (OperandKind::Reg, OperandRole::Out) if slot.class == Some(addr) => outputs += 1,
                (OperandKind::Imm, OperandRole::In)
                    if slot.unit() == 1
                        && slot.imm_range().is_some_and(|(lo, hi)| {
                            hi > 0
                                && if subtract {
                                    lo == 0
                                } else {
                                    lo < 0 || (lo == 0 && frame.address_sub.is_some())
                                }
                        }) =>
                {
                    immediates += 1
                }
                _ => {
                    return Err(format!(
                        "[machine.frame]: {name} 需要地址类 out/in 与可覆盖正负坐标的字节立即数"
                    ));
                }
            }
        }
        if (inputs, outputs, immediates) != (1, 1, 1)
            || info.inst.effect.iter().any(|e| *e != Effect::Pure)
            || info
                .inst
                .implicit_regs
                .as_ref()
                .is_some_and(|r| !r.is_empty())
        {
            return Err(format!(
                "[machine.frame]: {name} 地址运算不能有隐式寄存器或副作用"
            ));
        }
    }
    if frame.address_sub.as_ref() == Some(add) {
        return Err("[machine.frame]: 加法与减法必须是独立语义指令".into());
    }
    Ok(())
}

/// 两种目标运算交付同一个有符号坐标范围，不把立即数字段位宽当作地址位宽。
pub(super) fn arithmetic_range(model: &IsaModel, infos: &[InstInfo]) -> Result<(i64, i64), String> {
    let frame = model.machine_frame().ok_or("missing frame")?;
    let range = |name: &str| {
        infos
            .iter()
            .find(|i| i.inst.name == name)
            .and_then(|i| {
                i.operands
                    .iter()
                    .find(|(_, _, s, _)| s.kind == OperandKind::Imm)
            })
            .and_then(|(_, _, s, _)| s.imm_range())
            .ok_or_else(|| format!("missing address immediate range: {name}"))
    };
    let (lo, hi) = range(frame.address_add.as_deref().ok_or("missing address add")?)?;
    Ok((
        if let Some(sub) = &frame.address_sub {
            -range(sub)?.1
        } else {
            lo
        },
        hi,
    ))
}

/// 负坐标由减法的正立即数表达；其余目标可以直接编码有符号加法。
fn arithmetic_inst(
    model: &IsaModel,
    infos: &[InstInfo],
    dst: TokenStream,
    src: TokenStream,
    delta: TokenStream,
) -> TokenStream {
    let frame = model.machine_frame().expect("validated frame");
    let make = |name: &str, immediate: TokenStream| {
        let info = infos
            .iter()
            .find(|i| i.inst.name == name)
            .expect("validated address instruction");
        let (_, input, _, _) = info
            .operands
            .iter()
            .find(|(_, _, s, r)| s.kind == OperandKind::Reg && *r == OperandRole::In)
            .unwrap();
        let (_, output, _, _) = info
            .operands
            .iter()
            .find(|(_, _, s, r)| s.kind == OperandKind::Reg && *r == OperandRole::Out)
            .unwrap();
        let (_, imm, _, _) = info
            .operands
            .iter()
            .find(|(_, _, s, _)| s.kind == OperandKind::Imm)
            .unwrap();
        let vn = &info.vn;
        quote! { Inst::#vn { #output: #dst, #input: #src, #imm: #immediate } }
    };
    let add = make(frame.address_add.as_deref().unwrap(), delta.clone());
    if let Some(sub) = &frame.address_sub {
        let subtract = make(sub, quote! { -(#delta) });
        quote! { if #delta < 0 { #subtract } else { #add } }
    } else {
        add
    }
}

/// 地址可达性不依赖某个 ISA 的 SP 编号。直达与物化分别验证，
/// 后者还须允许 scratch 回读，保证多条加法不会执行到中途才失败。
pub(super) struct Access {
    pub direct: bool,
    pub materialize: bool,
}

pub(super) fn access(
    model: &IsaModel,
    infos: &[InstInfo],
    base_slot: &OperandSlot,
    displacement: &OperandSlot,
    base: (RegClass, u32),
) -> Result<Access, String> {
    let accepts =
        |slot: &OperandSlot, (class, index)| register_encoding::accepts(model, slot, class, index);
    let direct = accepts(base_slot, base)?;
    let mut materialize = false;
    if let Some(frame) = model.machine_frame()
        && let (Some(scratch), Some(add)) = (&frame.address_scratch, &frame.address_add)
    {
        let scratch = crate::dsl::register_alloc::named(model, scratch)?;
        let mut inputs = true;
        for name in std::iter::once(add).chain(frame.address_sub.iter()) {
            let info = infos
                .iter()
                .find(|i| &i.inst.name == name)
                .ok_or("unknown frame address_add")?;
            for (_, _, slot, role) in &info.operands {
                if slot.kind == OperandKind::Reg {
                    inputs &= accepts(slot, scratch)?;
                    if *role == OperandRole::In {
                        inputs &= accepts(slot, base)?;
                    }
                }
            }
        }
        materialize = inputs
            && accepts(base_slot, scratch)?
            && displacement
                .imm_range()
                .is_some_and(|(lo, hi)| lo <= 0 && hi >= 0);
    }
    Ok(Access {
        direct,
        materialize,
    })
}

/// 普通模板里的 address_add 按立即数范围拆分。此时尚未分配寄存器，
/// 每个中间地址用目标地址类的虚拟寄存器，交给正常活跃区间和 spill 处理；
/// 不占用帧发射阶段的固定 scratch，也不假定地址等于宿主或值 GPR 宽度。
pub(super) fn lower_add(
    model: &IsaModel,
    infos: &[InstInfo],
    info: &InstInfo,
    bindings: &[(String, TokenStream, TokenStream)],
) -> Option<TokenStream> {
    let add = model.machine_frame()?.address_add.as_ref()?;
    if &info.inst.name != add {
        return None;
    }
    // MachineInst 的字段域只包含 Reg；立即数即使排在前面也不占寄存器序号。
    let mut regs = info
        .operands
        .iter()
        .filter(|(_, _, s, _)| s.kind == OperandKind::Reg)
        .enumerate();
    let (dst_index, (_, dst, dst_slot, _)) = regs
        .clone()
        .find(|(_, (_, _, _, role))| *role == OperandRole::Out)?;
    let (src_index, (_, src, _, _)) = regs.find(|(_, (_, _, _, role))| *role == OperandRole::In)?;
    let (_, imm, _, _) = info
        .operands
        .iter()
        .find(|(_, _, s, _)| s.kind == OperandKind::Imm)?;
    let lookup = |field: &syn::Ident| {
        bindings
            .iter()
            .find(|(name, _, _)| name == &field.to_string())
            .expect("validated address_add binding")
    };
    let (_, dst_ctor, dst_xreg) = lookup(dst);
    let (_, src_ctor, src_xreg) = lookup(src);
    let (_, immediate, _) = lookup(imm);
    let as_optional = |x: &TokenStream| {
        if x.to_string() == "0u32" {
            quote! { None }
        } else {
            quote! { Some(#x) }
        }
    };
    let dst_xreg = as_optional(dst_xreg);
    let src_xreg = as_optional(src_xreg);
    let (lo, hi) = arithmetic_range(model, infos).expect("validated address arithmetic");
    let bits = dst_slot.class.expect("validated address class").bits();
    let instruction = arithmetic_inst(
        model,
        infos,
        quote! { __dest_reg },
        quote! { __source_reg },
        quote! { __chunk },
    );
    let indices = if let Some(sub) = &model.machine_frame()?.address_sub {
        let sub = infos
            .iter()
            .find(|i| &i.inst.name == sub)
            .expect("validated address subtraction");
        let position = |role| {
            sub.operands
                .iter()
                .filter(|(_, _, s, _)| s.kind == OperandKind::Reg)
                .position(|(_, _, _, r)| *r == role)
                .unwrap()
        };
        let sub_src = position(OperandRole::In);
        let sub_dst = position(OperandRole::Out);
        quote! { if __chunk < 0 { (#sub_src, #sub_dst) } else { (#src_index, #dst_index) } }
    } else {
        quote! { (#src_index, #dst_index) }
    };
    let mut mappings = [
        (
            src_index,
            quote! {
                if let Some(__xreg) = __source_xreg {
                    __pack.map_reg_field(__xreg, __idx, __src_field as u8, false);
                }
            },
        ),
        (
            dst_index,
            quote! {
                if let Some(__xreg) = __dest_xreg {
                    __pack.map_reg_field(__xreg, __idx, __dst_field as u8, true);
                }
            },
        ),
    ];
    mappings.sort_by_key(|(index, _)| *index);
    let mappings = mappings.into_iter().map(|(_, tokens)| tokens);
    Some(quote! {
        {
            let __addr_class = forge_ir::RegClass::GPR(#bits);
            let mut __remaining: i64 = #immediate;
            let mut __source_reg = #src_ctor;
            let mut __source_xreg: Option<forge_ir::XReg> = #src_xreg;
            loop {
                let __chunk = __remaining.clamp(#lo, #hi);
                let __last = __chunk == __remaining;
                let __dest_reg = if __last { #dst_ctor } else { Reg::from_index(0, __addr_class) };
                let __dest_xreg: Option<forge_ir::XReg> = if __last { #dst_xreg } else { Some(ctx.alloc_xreg(__addr_class)) };
                let __idx = __pack.push_inst(#instruction);
                let (__src_field, __dst_field) = #indices;
                #(#mappings)*
                if __last { break; }
                __remaining -= __chunk;
                __source_reg = __dest_reg;
                __source_xreg = __dest_xreg;
            }
        }
    })
}

/// 生成 __frame_base / __frame_off；基址可编码且偏移满足范围／单位才直达，
/// 否则在能力允许时以独立寄存器算出完整地址，再用零偏移访存。
pub(super) fn prepare(
    model: &IsaModel,
    infos: &[InstInfo],
    slot: &OperandSlot,
    base: &TokenStream,
    off: &TokenStream,
    access: Access,
) -> Result<TokenStream, String> {
    let (lo, hi) = slot
        .imm_range()
        .ok_or("frame address: missing displacement range")?;
    let unit = slot.unit();
    let accepted_base = access.direct;
    let direct = quote! {
        let __frame_base = #base;
        let __frame_off = #off;
        if !#accepted_base || !(#lo..=#hi).contains(&__frame_off) || __frame_off % #unit != 0 {
            return Err(crate::IrError::capability("SPEC_FRAME_OP_MISSING", "frame address is not encodable"));
        }
    };
    if !access.materialize {
        return Ok(direct);
    }
    let Some(frame) = model.machine_frame() else {
        return Ok(direct);
    };
    let Some(scratch) = &frame.address_scratch else {
        return Ok(direct);
    };
    let (add_lo, add_hi) = arithmetic_range(model, infos)?;
    let (class, index) = crate::dsl::register_alloc::named(model, scratch)?;
    let instruction = arithmetic_inst(
        model,
        infos,
        quote! { Reg::from_index(#index, #class) },
        quote! { __frame_base },
        quote! { __chunk },
    );
    Ok(quote! {
        let mut __frame_base = #base;
        let mut __frame_off: i64 = #off;
        if !#accepted_base || !(#lo..=#hi).contains(&__frame_off) || __frame_off % #unit != 0 {
            let mut __remaining = __frame_off;
            // 基址不被访存槽接受时，零位移也必须执行一次地址复制。
            loop {
                let __chunk = __remaining.clamp(#add_lo, #add_hi);
                let __bytes = __encode_for_sink(&(#instruction), __sink).map_err(crate::IrError::Emit)?;
                __frame_prefix.extend_from_slice(&__bytes);
                __frame_base = Reg::from_index(#index, #class);
                __remaining -= __chunk;
                if __remaining == 0 { break; }
            }
            __frame_off = 0;
        }
    })
}

/// fixed 只禁止普通分配；自定义 ABI 仍可能把该物理寄存器绑定到入口/返回。
/// 在发射序言的第一条指令之前拒绝冲突，不能等保存动作覆盖实参后才发现。
pub(super) fn plan_guard(model: &IsaModel) -> Result<TokenStream, String> {
    let Some(scratch) = model
        .machine_frame()
        .and_then(|f| f.address_scratch.as_ref())
    else {
        return Ok(quote! {});
    };
    let (class, index) = crate::dsl::register_alloc::named(model, scratch)?;
    Ok(quote! {
        let __topology = __frame_topology();
        let __address_scratch = forge_ir::PReg::new(#index, #class);
        let __check_address_scratch = |r: forge_ir::PReg| -> Result<(), crate::IrError> {
            if __topology.get(r).is_none() {
                return Err(crate::IrError::Semantic(format!("undeclared frame ABI register {r:?}")));
            }
            if __topology.conflicts(__address_scratch, r) {
                return Err(crate::IrError::Semantic(
                    "frame address scratch conflicts with ABI registers".into()));
            }
            Ok(())
        };
        for __slot in __rm.saved_registers.slots().iter()
            .chain(__rm.fixed_saved_registers.slots()) {
            __check_address_scratch(__slot.reg)?;
        }
        if let Some(__plan) = &__rm.call_layout {
            let __regs = __plan.args.iter().flat_map(|a| {
                a.place.reg_refs().chain(a.place.indirect_ptr()).chain(a.copies.iter().map(|copy| &copy.reg))
            }).chain(__plan.ret.reg_refs())
              .chain(__plan.callee_saved.regs.iter())
              .chain(__plan.hidden.sret.iter().filter_map(|location| location.as_reg()))
              .chain(__plan.hidden.sret_echo.iter())
              .chain(__plan.hidden.context.iter())
              .chain(__plan.hidden.variadic.iter().map(|meta| &meta.reg))
              .chain(__plan.va_area.iter().flat_map(|a| a.save.iter())
                  .flat_map(|s| s.slots.iter().map(|s| &s.reg)));
            for __reg in __regs { __check_address_scratch(__reg.preg())?; }
        }
    })
}

//! 栈探测在正常入口保存之前执行。内联程序与辅助调用共用物理保存计划；
//! 指令模板决定实际写入，物理区间同时覆盖别名和窄写清零高位。
use super::*;
use crate::dsl::{codegen::register_encoding, register_alloc};
use register_alloc::Storage;
use std::collections::{BTreeMap, BTreeSet};
mod preserve;

/// 已初始化位段及其来源：1 = 深度，2 = 符号，4 = 入口 SP。写入先杀死 write 区间，
/// 再定义 value 区间，不能把被清零的高位当成仍含旧地址。
#[derive(Default)]
struct Values(Vec<(u32, u32, u32, u8)>);

impl Values {
    fn read(&self, view: &Storage) -> Result<u8, String> {
        let mut pieces: Vec<_> = self.0.iter().filter(|p| p.0 == view.resource).collect();
        pieces.sort_by_key(|p| p.1);
        let mut end = view.start;
        let mut origins = 0;
        for &&(_, start, limit, source) in &pieces {
            if limit <= end || start >= view.end {
                continue;
            }
            if start > end {
                break;
            }
            end = end.max(limit);
            origins |= source;
        }
        if end < view.end {
            return Err("stack_probe reads a register not initialized by setup".into());
        }
        Ok(origins)
    }

    fn write(&mut self, view: &Storage, value: Option<u8>) {
        let mut next = Vec::new();
        for &(resource, start, end, source) in &self.0 {
            if resource != view.resource || end <= view.write[0] || start >= view.write[1] {
                next.push((resource, start, end, source));
            } else {
                if start < view.write[0] {
                    next.push((resource, start, view.write[0], source));
                }
                if end > view.write[1] {
                    next.push((resource, view.write[1], end, source));
                }
            }
        }
        if let Some(source) = value {
            next.push((view.resource, view.start, view.end, source));
        }
        self.0 = next;
    }
}

struct Sequence<'a> {
    model: &'a IsaModel,
    topology: Vec<Storage>,
    values: Values,
    writes: BTreeSet<(RegClass, u32)>,
    labels: BTreeMap<String, syn::Ident>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Setup,
    Call,
    Inline,
}

impl Sequence<'_> {
    fn instruction(
        &mut self,
        infos: &[InstInfo],
        text: &str,
        phase: Phase,
    ) -> Result<TokenStream, String> {
        let call = phase == Phase::Call;
        let inline = phase == Phase::Inline;
        let (name, args) = text
            .trim()
            .split_once(char::is_whitespace)
            .unwrap_or((text.trim(), ""));
        let info = inst_info_by_name(infos, name)
            .ok_or_else(|| format!("stack_probe references unknown instruction {name}"))?;
        let args: Vec<_> = if args.trim().is_empty() {
            vec![]
        } else {
            args.split(',').map(str::trim).collect()
        };
        if args.len() != info.operands.len() {
            return Err(format!(
                "stack_probe {name}: operand count must match instruction"
            ));
        }
        if if inline {
            info.inst.effect.iter().any(|e| {
                !matches!(
                    e,
                    Effect::Pure | Effect::Move | Effect::Read | Effect::Branch | Effect::Jump
                )
            })
        } else if call {
            !info.inst.effect.contains(&Effect::Call)
                || info.inst.effect.iter().any(|e| *e != Effect::Call)
        } else {
            info.inst
                .effect
                .iter()
                .any(|e| !matches!(e, Effect::Pure | Effect::Move))
        } {
            return Err(
                "stack_probe requires pure setup instructions and a Call instruction".into(),
            );
        }
        let mut fields = Vec::new();
        let mut outputs = Vec::new();
        let mut origins = 0;
        let mut relocation = None;
        // 模板按汇编文本顺序绑定；编码槽编号可由 #0/#1 重排，不能直接 zip。
        let order = super::super::asm::parse_template(&info.inst.asm)?
            .into_iter()
            .filter_map(|segment| match segment {
                super::super::asm::Seg::Op { idx } => Some(idx),
                _ => None,
            })
            .collect::<Vec<_>>();
        if order.len() != args.len() {
            return Err("stack_probe template operand order disagrees with assembly".into());
        }
        for (arg, index) in args.iter().zip(order) {
            let (_, field, slot, role) = &info.operands[index];
            let value = match slot.kind {
                OperandKind::Reg => {
                    let view = register_alloc::named_storage(self.model, &self.topology, arg)?;
                    let (class, index) = (view.class, view.slot);
                    if !register_encoding::accepts(self.model, slot, class, index)? {
                        return Err(format!(
                            "stack_probe {name}: operand rejects register {arg}"
                        ));
                    }
                    if *role != OperandRole::Out {
                        origins |= self.values.read(view)?;
                    }
                    if *role != OperandRole::In {
                        outputs.push((class, index));
                    }
                    quote! { Reg::from_index(#index, #class) }
                }
                OperandKind::Imm if *role == OperandRole::In => {
                    if *arg == "{symbol}" && phase == Phase::Setup {
                        if self
                            .model
                            .machine_frame()
                            .unwrap()
                            .stack_probe
                            .as_ref()
                            .unwrap()
                            .call
                            .is_none()
                        {
                            return Err(
                                "stack_probe inline setup cannot reference a helper symbol".into(),
                            );
                        }
                        if relocation.is_some() {
                            return Err(
                                "stack_probe instruction has multiple symbol operands".into()
                            );
                        }
                        let symbol = super::super::relocation::symbol_field(info, self.model)?
                            .ok_or("stack_probe symbol requires an explicit operand relocation")?;
                        if !symbol.absolute || symbol.field != *field {
                            return Err("stack_probe symbol requires an absolute relocation on its immediate".into());
                        }
                        relocation = Some(symbol);
                        origins |= 2;
                        quote! { 0 }
                    } else {
                        let dynamic = arg.contains("{size}");
                        if dynamic && call {
                            return Err("stack_probe size must be materialized by setup".into());
                        }
                        let expr = if dynamic {
                            origins |= 1;
                            let parsed =
                                syn::parse_str::<syn::Expr>(&arg.replace("{size}", "value"))
                                    .map_err(|e| {
                                        format!("stack_probe invalid size expression: {e}")
                                    })?;
                            let expression = super::super::relocation::expression(&parsed)?;
                            quote! { { let value = i128::from(__probe_depth); #expression } }
                        } else {
                            let n = super::super::integration::parse_i64_lit(arg)
                                .map_err(|_| format!("stack_probe invalid immediate {arg}"))?;
                            if slot
                                .imm_range()
                                .is_none_or(|(lo, hi)| !(lo..=hi).contains(&n))
                                || n % slot.unit() != 0
                            {
                                return Err(
                                    "stack_probe literal immediate outside operand range".into()
                                );
                            }
                            quote! { i128::from(#n) }
                        };
                        let (lo, hi) = slot
                            .imm_range()
                            .ok_or("stack_probe immediate needs a range")?;
                        let unit = slot.unit();
                        quote! {{
                            let __value = i64::try_from(#expr).map_err(|_| crate::IrError::Emit("stack probe immediate overflow".into()))?;
                            if !(#lo..=#hi).contains(&__value) || __value % #unit != 0 {
                                return Err(crate::IrError::Emit("stack probe immediate outside operand range".into()));
                            }
                            __value
                        }}
                    }
                }
                OperandKind::Mem if inline && *role == OperandRole::In => {
                    let base = arg
                        .strip_prefix('[')
                        .and_then(|s| s.strip_suffix(']'))
                        .ok_or("stack_probe inline memory requires [base]")?;
                    let view = register_alloc::named_storage(self.model, &self.topology, base)?;
                    if view.class != self.model.addr_class()? {
                        return Err(
                            "stack_probe inline memory base must use the address class".into()
                        );
                    }
                    self.values.read(view)?;
                    let (class, index) = (view.class, view.slot);
                    quote! { MemRef { base: Some(Reg::from_index(#index, #class)), disp: 0, index: None, scale: 1 } }
                }
                OperandKind::Label if inline && *role == OperandRole::In => {
                    if !info
                        .inst
                        .effect
                        .iter()
                        .any(|e| matches!(e, Effect::Branch | Effect::Jump))
                    {
                        return Err("stack_probe inline labels require a branch or jump".into());
                    }
                    let label = self
                        .labels
                        .get(*arg)
                        .ok_or_else(|| format!("stack_probe inline undefined label {arg}"))?;
                    quote! { #label.id() as i64 }
                }
                OperandKind::Cond if inline && *role == OperandRole::In => {
                    let (enumeration, variant) = arg
                        .split_once("::")
                        .ok_or("stack_probe inline condition requires a named condition enum")?;
                    let expected = match slot.cond_bank {
                        CondBank::Int => "IntCC",
                        CondBank::Float => "FloatCC",
                        CondBank::Flag => "FlagCC",
                    };
                    if enumeration != expected {
                        return Err(
                            "stack_probe inline condition disagrees with the operand bank".into(),
                        );
                    }
                    let variant = syn::parse_str::<syn::Ident>(variant)
                        .map_err(|_| "stack_probe inline invalid condition name")?;
                    if enumeration == "FlagCC" {
                        quote! { FlagCC::#variant }
                    } else {
                        let enumeration = format_ident!("{enumeration}");
                        quote! { forge_ir::#enumeration::#variant }
                    }
                }
                _ => return Err(format!("stack_probe {name}: unsupported operand {arg}")),
            };
            fields.push(quote! { #field: #value });
        }
        if call && origins & 2 == 0 {
            return Err("stack_probe call target does not depend on symbol".into());
        }
        // 隐式写不能缺席，例如链接寄存器。这里先使其旧值失效，再登记显式输出。
        for name in info.inst.implicit_regs.iter().flatten() {
            let view = register_alloc::named_storage(self.model, &self.topology, name)?;
            self.writes.insert((view.class, view.slot));
            if !inline {
                self.values.write(view, None);
            }
        }
        for (class, index) in outputs {
            let view = self
                .topology
                .iter()
                .find(|v| (v.class, v.slot) == (class, index))
                .unwrap();
            self.writes.insert((class, index));
            // 内联分支可能绕过本条写入；所有读取只承认 setup 和入口 SP 的初始化。
            if !inline {
                self.values.write(view, Some(origins));
            }
        }
        let vn = &info.vn;
        if inline {
            return Ok(quote! {
                crate::machine::encoder::TargetEncoder::encode(
                    &Encoder, &Inst::#vn { #(#fields),* }, __rm, __sink,
                ).map_err(|error| crate::IrError::Emit(error.to_string()))?;
            });
        }
        let reloc = relocation.map(|r| {
            let (fixed, width, kind, semantic, addend) = (r.fixed, r.width, r.kind, r.name, r.addend);
            let symbol = &self.model.machine_frame().unwrap().stack_probe.as_ref().unwrap().call.as_ref().unwrap().symbol;
            quote! {
                let __field_off = if #fixed { 0 } else {
                    __bytes.len().checked_sub(#width as usize)
                        .ok_or_else(|| crate::IrError::Emit("relocation field exceeds instruction".into()))?
                };
                __sink.add_reloc_ex(__site + __field_off, #kind, Some(#semantic), crate::SymbolRef::Runtime(#symbol.into()), #addend);
            }
        });
        Ok(quote! {{
            let __site = __sink.offset();
            let __bytes = __encode_for_sink(&Inst::#vn { #(#fields),* }, __sink).map_err(crate::IrError::Emit)?;
            __sink.put_bytes(&__bytes);
            #reloc
        }})
    }
}

pub(super) fn generate(
    infos: &[InstInfo],
    model: &IsaModel,
    frame: &AbiFrame,
) -> Result<Option<TokenStream>, String> {
    let Some(probe) = &frame.stack_probe else {
        return Ok(None);
    };
    if probe.threshold == 0 || probe.inline.is_empty() == probe.call.is_none() {
        return Err(
            "stack_probe requires a positive threshold and exactly one of inline or call".into(),
        );
    }
    if let Some(call) = &probe.call
        && (call.symbol.trim().is_empty()
            || call.stack_align == 0
            || call.stack_residue >= call.stack_align)
    {
        return Err(
            "stack_probe requires a symbol, positive threshold and valid stack congruence".into(),
        );
    }
    let mut sequence = Sequence {
        model,
        topology: register_alloc::topology(model)?,
        values: Values::default(),
        writes: BTreeSet::new(),
        labels: BTreeMap::new(),
    };
    if probe.call.is_none() {
        let sp = register_alloc::named_storage(model, &sequence.topology, &frame.sp)?;
        sequence.values.write(sp, Some(4));
    }
    let setup = probe
        .setup
        .iter()
        .map(|s| sequence.instruction(infos, s, Phase::Setup))
        .collect::<Result<Vec<_>, _>>()?;
    let body = if let Some(call) = &probe.call {
        let instruction = sequence.instruction(infos, &call.instruction, Phase::Call)?;
        // 辅助函数在调用指令写完输出后才读取参数；链接写入不能覆盖大小。
        let mut input_origins = 0;
        for name in &call.inputs {
            input_origins |= sequence.values.read(register_alloc::named_storage(
                model,
                &sequence.topology,
                name,
            )?)?;
        }
        if input_origins & 1 == 0 {
            return Err("stack_probe helper inputs must depend on size".into());
        }
        for name in &call.clobbers {
            sequence.writes.insert(register_alloc::named(model, name)?);
        }
        instruction
    } else {
        let mut bindings = Vec::new();
        for text in &probe.inline {
            if let Some(name) = text.trim().strip_suffix(':') {
                if name.is_empty()
                    || !name.bytes().enumerate().all(|(i, b)| {
                        b == b'_' || b.is_ascii_alphabetic() || i > 0 && b.is_ascii_digit()
                    })
                {
                    return Err("stack_probe inline invalid label".into());
                }
                let label = format_ident!("__probe_label_{}", sequence.labels.len());
                if sequence.labels.insert(name.into(), label.clone()).is_some() {
                    return Err("stack_probe inline duplicate label".into());
                }
                bindings.push(quote! { let #label = __sink.new_label(); });
            }
        }
        let mut body = Vec::new();
        for text in &probe.inline {
            if let Some(name) = text.trim().strip_suffix(':') {
                let label = &sequence.labels[name];
                body.push(quote! { __sink.bind_label(#label); });
            } else {
                body.push(sequence.instruction(infos, text, Phase::Inline)?);
            }
        }
        quote! { #(#bindings)* #(#body)* }
    };
    let protected = std::iter::once(frame.sp.as_str())
        .chain(frame.fp.as_deref())
        .chain(model.machine_link_reg())
        .chain(frame.saved.iter().map(String::as_str))
        .map(|n| register_alloc::named_storage(model, &sequence.topology, n))
        .collect::<Result<Vec<_>, _>>()?;
    let mut writes = Vec::new();
    for &(class, index) in &sequence.writes {
        let view = sequence
            .topology
            .iter()
            .find(|v| (v.class, v.slot) == (class, index))
            .unwrap();
        if protected[..1].iter().any(|p| {
            view.resource == p.resource && view.write[0] < p.end && p.start < view.write[1]
        }) {
            return Err("stack_probe writes SP before preservation".into());
        }
        writes.push(quote! { forge_ir::PReg::new(#index, #class) });
    }
    let (threshold, align, residue, push) = (
        probe.threshold,
        probe.call.as_ref().map_or(1, |call| call.stack_align),
        probe.call.as_ref().map_or(0, |call| call.stack_residue),
        if probe.call.is_some() {
            frame.call_push_bytes
        } else {
            0
        },
    );
    let outside = frame.layout == LayoutMode::FpOutside;
    let call_push = frame.call_push_bytes;
    let live = protected
        .iter()
        .skip(1)
        .map(|v| {
            let (class, index) = (v.class, v.slot);
            quote! { forge_ir::PReg::new(#index, #class) }
        })
        .collect::<Vec<_>>();
    let stack = cfi::named(model, &frame.sp)?;
    let (prepare, save, restore) = preserve::generate(infos, model, frame)?;
    let depth_max = u32::MAX >> u32::BITS.saturating_sub(u32::from(model.addr_class()?.bits()));
    Ok(Some(quote! {
        // 探测基准是尚未执行任何序言动作的 SP；外置槽及其前缀也会下降 SP。
        let __total_depth = if #outside {
            // 外置 ABI 保存区以约定整张表（`callee_saved_bytes`）为准；分配后实际
            // 保存子集可能更小，序言用等量 SP 调整补足差额——探测必须按真实深度。
            let __external = u32::try_from(__rm.callee_saved_bytes)
                .map_err(|_| crate::IrError::Emit(
                    "stack probe external saves exceed address range".into()))?
                .max(__rm.saved_registers.depth());
            __frame_size.checked_add(__rm.fixed_saved_registers.depth())
                .and_then(|n| n.checked_add(__external))
                .ok_or_else(|| crate::IrError::Emit("stack probe depth overflow".into()))?
        } else { __frame_size };
        if __total_depth > #depth_max {
            return Err(crate::IrError::Emit("stack probe depth exceeds target address range".into()));
        }
        if __total_depth > #threshold {
            let __topology = __frame_topology();
            let __writes = [#(#writes),*];
            let mut __live = vec![#(#live),*];
            let __check = |r: forge_ir::PReg| -> Result<(), crate::IrError> {
                let __value = __topology.get(r).ok_or_else(|| crate::IrError::Semantic(format!("undeclared probe ABI register {r:?}")))?;
                let _ = __value;
                Ok(())
            };
            for __slot in __rm.saved_registers.slots().iter().chain(__rm.fixed_saved_registers.slots()) { __check(__slot.reg)?; __live.push(__slot.reg); }
            if let Some(__plan) = &__rm.call_layout {
                // ret/sret_echo 是退出值，尚未活跃；不能用返回寄存器名单误拒绝正常探测。
                let __regs = __plan.args.iter().flat_map(|a| a.place.reg_refs().chain(a.place.indirect_ptr()).chain(a.copies.iter().map(|copy| &copy.reg)))
                    .chain(__plan.callee_saved.regs.iter()).chain(__plan.hidden.sret.iter().filter_map(|location| location.as_reg()))
                    .chain(__plan.hidden.context.iter()).chain(__plan.hidden.variadic.iter().map(|meta| &meta.reg))
                    .chain(__plan.va_area.iter().flat_map(|a| a.save.iter()).flat_map(|s| s.slots.iter().map(|s| &s.reg)));
                for __reg in __regs { __check(__reg.preg())?; __live.push(__reg.preg()); }
            }
            let __entry = crate::machine::stack::StackBase::aligned(__rm.call_layout.as_ref().map_or(1, |p| p.stack.align))?.subtract(#call_push);
            // 调用指令自己的压栈也发生在 helper 开始探测之前。
            let (__call_align, __call_residue) = (#align, #residue);
            let __probe_budget = #threshold.checked_sub(#push)
                .ok_or_else(|| crate::IrError::Emit("probe call exceeds unprobed budget".into()))?;
            let __stack = #stack;
            #prepare
            #save
            #(#setup)*
            #body
            #restore
        }
    }))
}

//! 入口只消费 ABI 物理落点与分配结果；类别名称不构成搬运能力门槛。
use super::*;

pub(super) fn generate(infos: &[InstInfo]) -> Result<TokenStream, String> {
    let indirect = indirect(infos)?;
    Ok(quote! {
        // 栈对象及拆分参数须先在 IR 物化；序言不得按类别或参数序号猜来源。
        let __layout_ok = __rm.call_layout.as_ref().is_some_and(|plan|
            __rm.param_vregs.iter().enumerate().all(|(i, _)|
                plan.arg(i as u32).is_some_and(|arg|
                    arg.place.as_reg().is_some() || arg.place.indirect_ptr().is_some())));
        if !__layout_ok && !__rm.param_vregs.is_empty() {
            return Err(crate::IrError::capability(
                "ABI_PLAN_UNAVAILABLE",
                "ISA-DSL move_args: 入口必须先按原始 ABI 计划物化为寄存器参数",
            ));
        }
        let __topology = __frame_topology();
        // 保存阶段只保护尚未消费的入口源。所有寄存器目的在保存完成后才初始化，
        // 可暂借为搬运中间值；比较物理写入区间，不按类内编号推断别名。
        let mut __protected = Vec::new();
        let mut __temporaries = <RegInfo as crate::machine::reg_info::TargetRegInfo>::scratch_regs(&RegInfo);
        if let Some(plan) = __rm.call_layout.as_ref() {
            // 隐式输入在函数体中才捕获；不能因为不在普通参数数组中就允许覆盖。
            // sret_echo 是输出义务，不属于入口活值。
            for source in plan.hidden.sret.iter().filter_map(|location| location.as_reg()).chain(plan.hidden.context.iter())
                .chain(plan.hidden.variadic.iter().map(|meta| &meta.reg)) {
                let storage = __topology.get(source.preg()).ok_or_else(||
                    crate::IrError::Unsupported(format!("undeclared hidden entry source {:?}", source.preg())))?;
                __protected.push(storage.value);
            }
        }
        for (i, &value) in __rm.param_vregs.iter().enumerate() {
            if let Some(arg) = __rm.call_layout.as_ref().and_then(|p| p.arg(i as u32)) {
                if let Some(source) = arg.place.as_reg().or_else(|| arg.place.indirect_ptr()) {
                    let storage = __topology.get(source.preg()).ok_or_else(||
                        crate::IrError::Unsupported(format!("undeclared entry source {:?}", source.preg())))?;
                    if !__rm.is_spilled(value) {
                        __protected.push(storage.value);
                    }
                }
            }
            if !__rm.is_spilled(value) {
                if let Some(dest) = __rm.preg(value) {
                    __topology.get(dest).ok_or_else(||
                        crate::IrError::Unsupported(format!("undeclared entry destination {dest:?}")))?;
                    // home 仍未写入，且属于本函数的分配资源；序言已履行其保存义务。
                    // 它若同时覆盖某个源，下面的 __live 检查仍会阻止借用。
                    if !__temporaries.contains(&dest) { __temporaries.push(dest); }
                }
            }
        }
        // 先初始化全部权威溢出槽，之后才写寄存器目的。即使最终分配表仍保留
        // reload 后的寄存器，入口也必须写槽；否则后续读到的是未初始化内存。
        // 待保存参数的源仅在其权威槽写好之前保持活跃。先能直接保存的参数会
        // 释放资源，供跨文件保存使用；固定保护全部入口源会造成假性的 scratch 耗尽。
        let mut __pending: Vec<_> = __rm.param_vregs.iter().copied().enumerate()
            .filter(|(_, value)| __rm.is_spilled(*value)).collect();
        while !__pending.is_empty() {
          let mut __progress = false;
          let mut __failure = None;
          let mut __at = 0;
          while __at < __pending.len() {
            let (__i, __pv) = __pending[__at];
            let mut __live = __protected.clone();
            for (i, _) in &__pending {
                if let Some(source) = __rm.call_layout.as_ref().and_then(|p| p.arg(*i as u32))
                    .and_then(|arg| arg.place.as_reg()) {
                    let storage = __topology.get(source.preg()).ok_or_else(||
                        crate::IrError::Unsupported("undeclared pending entry source".into()))?;
                    __live.push(storage.value);
                }
            }
            let __arg = __rm.call_layout.as_ref().and_then(|p| p.arg(__i as u32))
                .expect("validated entry plan");
            let __source = __arg.place.as_reg().ok_or_else(||
                crate::IrError::Unsupported("indirect spilled entry must be materialized in IR".into()))?.preg();
            let __slot = __rm.spill_slot(__pv);
            let __address = __rm.frame_info.spill_address_with_growth(
                __slot.offset,
                __frame_size,
                __rm.callee_saved_bytes,
                <FrameLowering as crate::machine::frame::TargetFrameLowering>::stack_growth(&FrameLowering),
            )?;
            let __class = __pv.class();
            let __value_bytes = __rm.param_bytes.get(__i).copied().filter(|bytes| *bytes != 0)
                .ok_or_else(|| crate::IrError::Unsupported("entry spill value width missing".into()))?;
            let __bits = __value_bytes.checked_mul(8).ok_or_else(||
                crate::IrError::Unsupported("entry spill value width out of range".into()))?;
            // 私有槽的存储表示与后续 Reload 保持相同池宽；仅跨寄存器复制按
            // 对象位数请求。大端目标尤其不能窄写槽首部后再用宽加载读取。
            let __width = __class.bytes();
            let __capacity = u16::try_from(__slot.size).unwrap_or(u16::MAX);
            let __layout = __spill_layout(__class)?.ok_or_else(||
                crate::IrError::Unsupported(format!("no entry spill layout for {__class:?}")))?;
            let __store = |reg, sink: &mut crate::CodeSink| -> Result<(), crate::IrError> {
                // 写槽使用值类的存储契约；只有后端声明同源别名时才可直接保存。
                // 独立文件虽能写内存，其较宽模板在大端下可能使用不同字节位置，
                // 因此必须先搬到值类可见的 scratch，再按重载的同一表示写槽。
                let reg = __topology.get(reg).and_then(|_| __topology.view_as(reg, __class))
                    .ok_or_else(|| crate::IrError::Unsupported(format!("no {__class:?} entry spill view for {reg:?}")))?;
                // 源端能力可以不同于分配池；必须以现有槽为上界，且满足布局对齐。
                let (layout, _, _) = __frame_emit(
                    reg, __width, __capacity, __address, false, false, sink)?;
                if __layout.align % layout.align != 0 {
                    return Err(crate::IrError::Unsupported("entry spill alignment mismatch".into()));
                }
                Ok(())
            };
            let __direct = __sink.transaction(|sink| __store(__source, sink));
            if __direct.is_ok() {
                __pending.remove(__at);
                __progress = true;
                continue;
            }
            let mut __last_error = __direct.unwrap_err();
            let mut __stored = false;
            for &__scratch in &__temporaries {
                let Some(storage) = __topology.get(__scratch) else { continue; };
                if __live.iter().any(|&live| storage.write.intersects(live)) { continue; }
                let result = __sink.transaction(|sink| {
                    let inst = <Inst as crate::machine::inst::MachineInst>::make_reg_move(
                        crate::machine::inst::MoveOperand::Physical(__scratch),
                        crate::machine::inst::MoveOperand::Physical(__source),
                        __bits, sink.target_features(),
                    )?;
                    let bytes = __encode_for_sink(&inst, sink).map_err(crate::IrError::Emit)?;
                    sink.put_bytes(&bytes);
                    __store(__scratch, sink)
                });
                match result {
                    Ok(()) => { __stored = true; break; }
                    Err(error) => __last_error = error,
                }
            }
            if __stored {
                __pending.remove(__at);
                __progress = true;
            } else {
                __failure = Some(__last_error);
                __at += 1;
            }
          }
          if !__progress {
              return Err(__failure.expect("pending entry spills must report a failure"));
          }
        }
        for (__i, &__pv) in __rm.param_vregs.iter().enumerate() {
            if __rm.is_spilled(__pv) { continue; }
            let Some(__dest) = __rm.preg(__pv) else { continue; };
            let __arg = __rm.call_layout.as_ref().and_then(|p| p.arg(__i as u32))
                .expect("validated entry plan");
            if let Some(__source) = __arg.place.as_reg() {
                // 对象宽度与虚拟池、物理视图是独立事实；例如 f32 可分配在 FPR64
                // 池中。IR 给出的字节数必须可表示成搬运位数，不能截断或借用池宽。
                let __bits = __rm.param_bytes.get(__i).copied()
                    .and_then(|bytes| bytes.checked_mul(8)).filter(|bits| *bits != 0)
                    .ok_or_else(|| crate::IrError::Unsupported("entry value width missing or out of range".into()))?;
                // 满宽同物理寄存器零拷贝直留原位：避免对已原地分配的形参发射冗余自拷贝。
                if __dest == __source.preg() && __bits == __dest.class.bits() {
                    continue;
                }
                let inst = <Inst as crate::machine::inst::MachineInst>::make_reg_move(
                    crate::machine::inst::MoveOperand::Physical(__dest),
                    crate::machine::inst::MoveOperand::Physical(__source.preg()),
                    __bits, __sink.target_features(),
                )?;
                let bytes = __encode_for_sink(&inst, __sink).map_err(crate::IrError::Emit)?;
                __sink.put_bytes(&bytes);
            } else if let Some(__source) = __arg.place.indirect_ptr() {
                let __source = __source.preg();
                let __bits = __rm.param_bytes.get(__i).copied().unwrap_or(0) as u32 * 8;
                let __bytes = (|| -> Result<Vec<u8>, crate::IrError> { #indirect })()?;
                __sink.put_bytes(&__bytes);
            }
        }
    })
}

/// 间接读对象只选择精确宽度。寄存器与地址分别映射真实别名视图，试编码
/// 失败继续下一候选；存在某类加载不代表另一独立文件也可以使用它。
fn indirect(infos: &[InstInfo]) -> Result<TokenStream, String> {
    let moves = MoveTable::collect(infos)?;
    let mut attempts = Vec::new();
    let mut descriptions = Vec::new();
    for arm in moves.load_candidates() {
        let info = infos
            .iter()
            .find(|i| i.vn == arm.vn)
            .expect("load instruction");
        let dest = &info
            .operands
            .iter()
            .find(|(_, f, _, _)| *f == arm.dst)
            .expect("load destination")
            .2;
        let classes = dest.classes().expect("load register classes");
        let accepts = super::super::register_encoding::accepts_expr(dest, quote! { __reg });
        let instruction = arm.construct(&quote! { __reg }, &quote! { __mem });
        let width = u32::from(arm.width);
        let requires = &arm.requires;
        descriptions.push(format!(
            "{}: {} bits requires {:?}",
            arm.inst, width, requires
        ));
        attempts.push(quote! {
            if __bits == #width #(&& __sink.target_features().contains(#requires))* {
                for __reg in __machine_views(__dest, &[#(#classes),*], true) {
                    if !(#accepts) { continue; }
                    for __base in __machine_views(__source, &[__ADDR_CLASS], false) {
                        let __mem = MemRef { base: Some(__base), disp: 0, index: None, scale: 1 };
                        match __encode_for_sink(&#instruction, __sink) {
                            Ok(bytes) => return Ok(bytes),
                            Err(error) => __last_error = Some(error),
                        }
                    }
                }
            }
        });
    }
    let candidates = descriptions.join("; ");
    Ok(quote! {
        let mut __last_error: Option<String> = None;
        #(#attempts)*
        Err(crate::IrError::capability("SPEC_MOVE_TABLE_GAP", format!(
            "间接收参没有可编码的精确宽度加载：{} 位，候选 {}，编码错误 {:?}",
            __bits, #candidates, __last_error)))
    })
}

//! MIR 断言调用 rustc 的 panic lang item，由运行时构造 PanicInfo。
//! 消息、参数次序和 caller location 属于 Rust 语义，不属于某个 ISA 或宿主 ABI。
use super::*;
use rustc_attr_ir::lang_items::LangItem;

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    pub(super) fn lower_assert(
        &mut self,
        cond: &Operand<'tcx>,
        expected: bool,
        message: &mir::AssertMessage<'tcx>,
        target: mir::BasicBlock,
        info: mir::SourceInfo,
    ) -> Result<(), ForgeError> {
        let success = self.blocks[&target];
        // 跨 crate 内联可能保留继承来的可选溢出检查，是否执行仍由当前会话决定。
        // 除零和有符号 MIN/-1 等非可选断言不能因此被省略。
        let disabled = !self.tcx.sess.overflow_checks() && message.is_optional_overflow_check();
        let known = match cond {
            Operand::Constant(c) => c
                .const_
                .try_eval_bool(self.tcx, ty::TypingEnv::fully_monomorphized()),
            _ => None,
        };
        if disabled || known == Some(expected) {
            self.builder.jump(success, &[]);
            return Ok(());
        }
        let condition = self.lower_operand(cond)?;
        let failure = self.builder.create_block();
        if expected {
            self.builder.branch(condition, success, &[], failure, &[]);
        } else {
            self.builder.branch(condition, failure, &[], success, &[]);
        }
        self.builder.switch_to_block(failure);
        let (item, operands): (_, Vec<&Operand<'tcx>>) = match message {
            mir::AssertKind::BoundsCheck { len, index } => {
                (LangItem::PanicBoundsCheck, vec![index, len])
            }
            mir::AssertKind::MisalignedPointerDereference { required, found } => (
                LangItem::PanicMisalignedPointerDereference,
                vec![required, found],
            ),
            mir::AssertKind::InvalidEnumConstruction(source) => {
                (LangItem::PanicInvalidEnumConstruction, vec![source])
            }
            // rustc 是静态消息及其 lang item 的唯一来源，包括新增 coroutine 断言。
            _ => (message.panic_function(), vec![]),
        };
        let id = self.tcx.lang_items().get(item).ok_or_else(|| {
            ForgeError::Message(format!("assert requires panic lang item {item:?}"))
        })?;
        let instance = Instance::mono(self.tcx, id);
        let boundary = crate::abi::params::definition(
            self.tcx,
            self.compilation,
            &instance,
            self.builder.type_ctx(),
        )?;
        let mut logical = Vec::with_capacity(operands.len() + 1);
        for operand in operands {
            let ty = operand.ty(&self.body.local_decls, self.tcx);
            let addr = self.operand_temp(ty)?;
            self.store_operand(addr, operand)?;
            logical.push(params::Argument::sized(addr));
        }
        self.append_caller_location(&instance, info, &mut logical)?;
        let call = self.prepare_call(&boundary, &logical, None)?;
        if !call.returns.is_empty() {
            return Err(ForgeError::Message(
                "panic lang item must not return a value".into(),
            ));
        }
        let symbol = symbol_name_for_instance(self.tcx, &instance, self.compilation.traces());
        self.referenced.push((symbol.clone(), instance));
        let function = FuncRef::new(self.func_refs.intern(&symbol));
        self.builder
            .call_with_site(function, &call.args, &call.returns, &call.attrs, call.site);
        self.builder.unreachable();
        Ok(())
    }
}

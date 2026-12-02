//! TLS 地址按 rustc 的定义者协议和目标运行时选择，普通全局地址不能替代线程实例。
use super::*;
use rustc_hir::def_id::DefId;

fn unavailable(message: impl Into<String>) -> ForgeError {
    code_forge::ir::ir::tls::unsupported(message).into()
}

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    pub(crate) fn tls_static_addr(&mut self, def_id: DefId) -> Result<Value, ForgeError> {
        // 外部 Rust 静态的 shim 由定义者生成，LLVM 与 Cranelift 都消费同一入口。
        // 不得在消费端重命名模板或创建另一份 TLS，否则会破坏跨编译器共享身份。
        if !def_id.is_local() && self.tcx.needs_thread_local_shim(def_id) {
            return self.external_tls_addr(def_id);
        }
        if self.tcx.sess.target.is_like_windows {
            return self.dynamic_tls_addr(def_id);
        }
        self.native_tls_addr(def_id)
    }

    fn native_tls_addr(&mut self, def_id: DefId) -> Result<Value, ForgeError> {
        // 取址和数据定义共享真实符号与模型；线程实例由系统链接器及加载器拥有。
        // 此处只表达语义，具体寄存器、指针宽度和对象格式由目标谱验证并选择。
        let symbol = crate::global_data::static_symbol(self.tcx, def_id, self.compilation.traces());
        let global = GlobalId::new(self.func_refs.intern_static(def_id, &symbol));
        let model = crate::global_data::native_tls_model(self.tcx)?;
        Ok(self.builder.tls_addr(global, model))
    }

    fn external_tls_addr(&mut self, def_id: DefId) -> Result<Value, ForgeError> {
        let instance = Instance {
            def: ty::InstanceKind::Shim(ty::ShimKind::ThreadLocal(def_id)),
            args: ty::GenericArgs::empty(),
        };
        // 参数、返回载体、属性和调用约定均从 FnAbi 投影，不假定系统寄存器或指针宽度。
        let boundary = crate::abi::params::definition(
            self.tcx,
            self.compilation,
            &instance,
            self.builder.type_ctx(),
        )?;
        let call = self.prepare_call(&boundary, &[], None)?;
        if call.returns.len() != 1 || !self.builder.type_ctx().is_ptr(call.returns[0]) {
            return Err(ForgeError::Message(
                "thread-local shim must return one pointer".into(),
            ));
        }
        let symbol = symbol_name_for_instance(self.tcx, &instance, self.compilation.traces());
        let function = FuncRef::new(self.func_refs.intern(&symbol));
        // 此入口是外部定义，不进入本 crate 的按需实例编译队列。
        Ok(self
            .builder
            .call_with_site(function, &call.args, &call.returns, &call.attrs, call.site)[0])
    }

    fn dynamic_tls_addr(&mut self, def_id: DefId) -> Result<Value, ForgeError> {
        let ty = self.tcx.type_of(def_id).skip_binder();
        let layout = self
            .tcx
            .layout_of(ty::PseudoCanonicalInput {
                typing_env: ty::TypingEnv::fully_monomorphized(),
                value: ty,
            })
            .map_err(|e| {
                unavailable(format!(
                    "取不到线程局部静态 `{}` 的布局：{e:?}",
                    crate::trace::def_path(self.tcx, def_id)
                ))
            })?;
        let symbol = crate::global_data::static_symbol(self.tcx, def_id, self.compilation.traces());
        let init = self
            .func_refs
            .intern_global_named(&crate::tls_runtime::tls_init_sym(&symbol));
        let init_addr = self.builder.global_addr(GlobalId::new(init));
        let size_ty = self.usize_ty();
        let size = self.builder.const_int(layout.size.bytes(), size_ty);
        let align = self.builder.const_int(layout.align.bytes(), size_ty);
        let function = FuncRef::new(self.func_refs.intern(crate::tls_runtime::TLS_RUNTIME));
        Ok(self
            .builder
            .call(function, &[init_addr, size, align], &[TypeId::PTR])[0])
    }
}

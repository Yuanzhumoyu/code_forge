//! 析构也是函数边界：保留 DST metadata，按 rustc 的虚表协议选择可选析构入口。
use super::*;

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    pub(super) fn lower_drop(
        &mut self,
        place: &mir::Place<'tcx>,
        target: mir::BasicBlock,
        info: mir::SourceInfo,
    ) -> Result<(), ForgeError> {
        let ty = place.ty(&self.body.local_decls, self.tcx).ty;
        let mut instance = Instance::resolve_drop_glue(self.tcx, ty);
        let successor = self.blocks[&target];
        if matches!(
            instance.def,
            ty::InstanceKind::Shim(ty::ShimKind::DropGlue(_, None))
        ) {
            self.builder.jump(successor, &[]);
            return Ok(());
        }

        let (data, metadata) = self.project_place(place)?;
        let (pointer_ty, indirect) = if matches!(ty.kind(), ty::TyKind::Dynamic(..)) {
            // 虚析构的 FnAbi 接受擦除后的薄指针；metadata 只用来取入口，不能
            // 再作为第二个参数。槽索引来自 rustc，不复制虚表布局或猜物理寄存器。
            let index = ty::COMMON_VTABLE_ENTRIES_DROPINPLACE;
            instance.def = ty::InstanceKind::Virtual(instance.def_id(), index);
            let table =
                metadata.ok_or_else(|| ForgeError::Message("dynamic drop lacks vtable".into()))?;
            let slot = self.byte_offset(
                table,
                index as u64 * self.tcx.data_layout.pointer_size().bytes(),
            );
            let function = self.builder.load(slot, TypeId::PTR);
            // 无析构类型的虚表项合法地为空。检查先于调用，不能制造空函数替身。
            let size_ty = self.usize_ty();
            let address = self.builder.ptrtoint(function, size_ty);
            let zero = self.builder.const_int(0, size_ty);
            let present = self.builder.icmp(IntCC::Ne, address, zero);
            let invoke = self.builder.create_block();
            self.builder.branch(present, invoke, &[], successor, &[]);
            self.builder.switch_to_block(invoke);
            (
                Ty::new_mut_ptr(self.tcx, self.tcx.types.unit),
                Some(function),
            )
        } else {
            (Ty::new_mut_ptr(self.tcx, ty), None)
        };
        let boundary = crate::abi::params::definition(
            self.tcx,
            self.compilation,
            &instance,
            self.builder.type_ctx(),
        )?;
        let pointer = self.operand_temp(pointer_ty)?;
        if pointer::pointer_layout(self.tcx, pointer_ty, self.builder.type_ctx())?.is_some() {
            // 切片和含 DST 尾字段的结构体仍传完整指针；offset 与 metadata 类型
            // 来自目标 ScalarPair 布局，不以两个机器字或宿主 usize 布局代替。
            let metadata = metadata
                .ok_or_else(|| ForgeError::Message("unsized drop lacks pointer metadata".into()))?;
            self.store_pointer(pointer, pointer_ty, data, metadata)?;
        } else {
            self.builder.store(data, pointer);
        }
        let mut logical = vec![params::Argument::sized(pointer)];
        self.append_caller_location(&instance, info, &mut logical)?;
        let call = self.prepare_call(&boundary, &logical, None)?;
        if !call.returns.is_empty() {
            return Err(ForgeError::Message("drop glue must return unit".into()));
        }
        if let Some(function) = indirect {
            self.builder.call_indirect_with_site(
                function,
                &call.args,
                &call.returns,
                &call.attrs,
                call.site,
            );
        } else {
            let symbol = symbol_name_for_instance(self.tcx, &instance, self.compilation.traces());
            self.referenced.push((symbol.clone(), instance));
            let function = FuncRef::new(self.func_refs.intern(&symbol));
            self.builder.call_with_site(
                function,
                &call.args,
                &call.returns,
                &call.attrs,
                call.site,
            );
        }
        self.builder.jump(successor, &[]);
        Ok(())
    }
}

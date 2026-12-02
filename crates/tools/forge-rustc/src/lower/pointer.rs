//! 指针值的内存布局与 MIR 投影共用：地址和 metadata 一起传递，禁止用对象大小猜胖指针。
use super::*;

/// 内存中的第二分量来自 rustc ScalarPair；len 是目标 usize，虚表是 PTR。
#[derive(Clone, Copy)]
pub(crate) struct PointerLayout {
    pub metadata_offset: u64,
    pub metadata_ty: TypeId,
}

impl PointerLayout {
    pub(super) fn load(self, b: &mut FunctionBuilder, size_ty: TypeId, base: Value) -> Value {
        let addr = offset_pointer(b, size_ty, base, self.metadata_offset);
        b.load(addr, self.metadata_ty)
    }

    fn store(
        self,
        b: &mut FunctionBuilder,
        size_ty: TypeId,
        base: Value,
        data: Value,
        metadata: Value,
    ) {
        b.store(data, base);
        let addr = offset_pointer(b, size_ty, base, self.metadata_offset);
        b.store(metadata, addr);
    }
}

pub(super) fn offset_pointer(
    b: &mut FunctionBuilder,
    size_ty: TypeId,
    base: Value,
    offset: u64,
) -> Value {
    if offset == 0 {
        return base;
    }
    let offset = b.const_int(i128::from(offset), size_ty);
    b.gep(base, &[offset], TypeId::I8)
}

pub(crate) fn pointer_layout<'tcx>(
    tcx: TyCtxt<'tcx>,
    mut ty: Ty<'tcx>,
    types: &TypeContext,
) -> Result<Option<PointerLayout>, ForgeError> {
    // 非空 pattern 只收窄有效值集合，不改变底层指针的对象表示。
    while let ty::TyKind::Pat(base, _) = ty.kind() {
        ty = *base;
    }
    if !matches!(ty.kind(), ty::TyKind::Ref(..) | ty::TyKind::RawPtr(..)) {
        return Ok(None);
    }
    let l = tcx
        .layout_of(ty::PseudoCanonicalInput {
            typing_env: ty::TypingEnv::fully_monomorphized(),
            value: ty,
        })
        .map_err(|e| ForgeError::Message(format!("pointer layout for {ty}: {e}")))?;
    let rustc_abi::BackendRepr::ScalarPair { b, b_offset, .. } = l.backend_repr else {
        return Ok(None);
    };
    let metadata_ty = match b.primitive() {
        // metadata 与普通值、FnAbi 共用投影，保留完整宽度和地址空间。
        p @ (rustc_abi::Primitive::Pointer(_) | rustc_abi::Primitive::Int(..)) => {
            crate::types::primitive(types, p)?
        }
        _ => {
            return Err(ForgeError::Message(format!(
                "unsupported pointer metadata for {ty}"
            )));
        }
    };
    Ok(Some(PointerLayout {
        metadata_offset: b_offset.bytes(),
        metadata_ty,
    }))
}

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    /// CoerceUnsized 是字段布局变换；包装层的非零字段按自己的源/目标偏移处理。
    /// 不能把 Box、Rc 或用户包装当薄指针复制，也不能假定虚表紧跟第一个字段。
    pub(super) fn coerce_unsized_place(
        &mut self,
        source: &mir::Place<'tcx>,
        target: &mir::Place<'tcx>,
    ) -> Result<(), ForgeError> {
        let src_ty = source.ty(&self.body.local_decls, self.tcx).ty;
        let dst_ty = target.ty(&self.body.local_decls, self.tcx).ty;
        if src_ty == dst_ty {
            let src = self.place_addr(source);
            let dst = self.place_addr(target);
            self.copy_bytes(dst, src, u64::from(layout_bytes(self.tcx, src_ty)))?;
            return Ok(());
        }
        if let (ty::TyKind::Adt(a, _), ty::TyKind::Adt(b, _)) = (src_ty.kind(), dst_ty.kind())
            && a == b
        {
            let src_layout = self.type_layout(src_ty)?;
            let dst_layout = self.type_layout(dst_ty)?;
            let cx = crate::abi::MonoLayoutCx(self.tcx);
            for index in 0..a.non_enum_variant().fields.len() {
                let src = src_layout.field(&cx, index).ty;
                let dst = dst_layout.field(&cx, index).ty;
                if layout_bytes(self.tcx, dst) == 0 {
                    continue;
                }
                let source = source.project_deeper(
                    &[mir::ProjectionElem::Field(FieldIdx::from_usize(index), src)],
                    self.tcx,
                );
                let target = target.project_deeper(
                    &[mir::ProjectionElem::Field(FieldIdx::from_usize(index), dst)],
                    self.tcx,
                );
                self.coerce_unsized_place(&source, &target)?;
            }
            return Ok(());
        }
        let cast = Rvalue::Cast(
            mir::CastKind::PointerCoercion(
                ty::adjustment::PointerCoercion::Unsize,
                mir::CoercionSource::Implicit,
            ),
            Operand::Copy(*source),
            dst_ty,
        );
        if self.assign_pointer(target, &cast)? {
            return Ok(());
        }
        Err(ForgeError::Message(format!(
            "unsupported unsize field: {src_ty} -> {dst_ty}"
        )))
    }

    /// 动态大小和对齐随 pointee 解释 metadata；缺少元数据不能回落到静态 size=0。
    pub(crate) fn dynamic_layout(
        &mut self,
        ty: Ty<'tcx>,
        metadata: Option<Value>,
    ) -> Result<(Value, Value), ForgeError> {
        let layout = self
            .tcx
            .layout_of(ty::PseudoCanonicalInput {
                typing_env: ty::TypingEnv::fully_monomorphized(),
                value: ty,
            })
            .map_err(|e| ForgeError::Message(format!("dynamic layout for {ty}: {e}")))?;
        if ty.is_sized(self.tcx, ty::TypingEnv::fully_monomorphized()) {
            return Ok((
                self.usize_const(layout.size.bytes()),
                self.usize_const(layout.align.bytes()),
            ));
        }
        let meta = metadata
            .ok_or_else(|| ForgeError::Message(format!("missing dynamic layout metadata: {ty}")))?;
        match ty.kind() {
            ty::TyKind::Slice(elem) => {
                let stride = self.usize_const(u64::from(layout_bytes(self.tcx, *elem)));
                let size = self.builder.imul(meta, stride);
                let align =
                    self.usize_const(u64::from(crate::layout::layout_align(self.tcx, *elem)));
                Ok((size, align))
            }
            ty::TyKind::Str => Ok((meta, self.usize_const(1))),
            ty::TyKind::Dynamic(..) => {
                let pointer_bytes = self.tcx.data_layout.pointer_size().bytes();
                let size_addr = self.byte_offset(meta, pointer_bytes);
                let align_addr = self.byte_offset(meta, pointer_bytes * 2);
                let size = self.builder.load(size_addr, self.usize_ty());
                let align = self.builder.load(align_addr, self.usize_ty());
                Ok((size, align))
            }
            ty::TyKind::Adt(..) | ty::TyKind::Tuple(..) => {
                let last = layout.fields.count() - 1;
                let tail = self.field_ty(ty, last);
                let (tail_size, tail_align) = self.dynamic_layout(tail, Some(meta))?;
                let tail_align = self.cap_packed_align(ty, tail_align);
                let prefix_align = self.usize_const(layout.align.bytes());
                let greater = self.builder.icmp(IntCC::Ugt, prefix_align, tail_align);
                let align = self.builder.select(greater, prefix_align, tail_align);
                // tail_size 已为尾字段对齐的倍数；最终按 max(prefix, tail) 向上取整。
                let prefix = self.usize_const(layout.fields.offset(last).bytes());
                let size = self.builder.iadd(prefix, tail_size);
                Ok((self.align_size(size, align), align))
            }
            _ => Err(ForgeError::Message(format!(
                "dynamic layout of unsized aggregate is not implemented: {ty}"
            ))),
        }
    }

    pub(crate) fn cap_packed_align(&mut self, ty: Ty<'tcx>, align: Value) -> Value {
        if let ty::TyKind::Adt(def, _) = ty.kind()
            && let Some(pack) = def.repr().pack
        {
            let pack = self.usize_const(pack.bytes());
            let smaller = self.builder.icmp(IntCC::Ult, align, pack);
            self.builder.select(smaller, align, pack)
        } else {
            align
        }
    }

    pub(crate) fn align_size(&mut self, size: Value, align: Value) -> Value {
        let one = self.usize_const(1);
        let mask = self.builder.isub(align, one);
        let size = self.builder.iadd(size, mask);
        // 对齐是二的幂；(size + align - 1) & -align 使用目标宽度补码算术。
        let zero = self.usize_const(0);
        let mask = self.builder.isub(zero, align);
        self.builder.band(size, mask)
    }

    pub(crate) fn usize_ty(&self) -> TypeId {
        self.builder
            .int_type(self.tcx.data_layout.pointer_size().bits() as u32)
    }

    pub(crate) fn usize_const(&mut self, value: u64) -> Value {
        self.builder.const_int(i128::from(value), self.usize_ty())
    }

    /// GEP 的偏移单位是字节，索引宽度来自目标；不借用 I64 算术模拟地址。
    pub(crate) fn byte_offset(&mut self, base: Value, offset: u64) -> Value {
        let size_ty = self.usize_ty();
        offset_pointer(&mut self.builder, size_ty, base, offset)
    }

    pub(crate) fn load_pointer(
        &mut self,
        base: Value,
        ty: Ty<'tcx>,
    ) -> Result<(Value, Option<Value>), ForgeError> {
        let data = self.builder.load(base, TypeId::PTR);
        let metadata = if let Some(layout) = pointer_layout(self.tcx, ty, self.builder.type_ctx())?
        {
            let size_ty = self.usize_ty();
            Some(layout.load(&mut self.builder, size_ty, base))
        } else {
            None
        };
        Ok((data, metadata))
    }

    pub(crate) fn store_pointer(
        &mut self,
        base: Value,
        ty: Ty<'tcx>,
        data: Value,
        metadata: Value,
    ) -> Result<(), ForgeError> {
        let layout = pointer_layout(self.tcx, ty, self.builder.type_ctx())?
            .ok_or_else(|| ForgeError::Message(format!("expected wide pointer: {ty}")))?;
        let size_ty = self.usize_ty();
        layout.store(&mut self.builder, size_ty, base, data, metadata);
        Ok(())
    }

    /// 指针常量的 Ptr 是一个值，Indirect 则是存放这个值的 allocation；二者不能混用。
    pub(crate) fn pointer_operand(
        &mut self,
        op: &Operand<'tcx>,
    ) -> Result<(Value, Option<Value>), ForgeError> {
        let ty = op.ty(&self.body.local_decls, self.tcx);
        match op {
            Operand::Copy(p) | Operand::Move(p) => {
                let addr = self.place_addr(p);
                self.load_pointer(addr, ty)
            }
            Operand::Constant(c) => {
                let value = c
                    .const_
                    .eval(self.tcx, ty::TypingEnv::fully_monomorphized(), c.span)
                    .map_err(|e| {
                        ForgeError::Message(format!("pointer constant evaluation: {e:?}"))
                    })?;
                match value {
                    mir::ConstValue::Slice { alloc_id, meta } => {
                        let data = self.const_data_addr(alloc_id)?.ok_or_else(|| {
                            ForgeError::Message("slice data is not addressable".into())
                        })?;
                        let metadata = self.usize_const(meta);
                        Ok((data, Some(metadata)))
                    }
                    mir::ConstValue::Scalar(value) => Ok((self.scalar_pointer(value)?, None)),
                    mir::ConstValue::Indirect { alloc_id, offset } => {
                        let base = self.const_data_addr(alloc_id)?.ok_or_else(|| {
                            ForgeError::Message("indirect pointer is not addressable".into())
                        })?;
                        let addr = self.byte_offset(base, offset.bytes());
                        self.load_pointer(addr, ty)
                    }
                    _ => Err(ForgeError::Message(format!(
                        "unsupported pointer constant: {value:?}"
                    ))),
                }
            }
            _ => Err(ForgeError::Message(format!(
                "unsupported pointer operand: {op:?}"
            ))),
        }
    }

    /// 单一胖指针赋值入口：借用、复制、常量、unsize 与保持表示的 cast。
    /// 必须在标量 rvalue 降级前执行，防止只存地址而漏掉 metadata。
    pub(crate) fn assign_pointer(
        &mut self,
        dst: &mir::Place<'tcx>,
        value: &Rvalue<'tcx>,
    ) -> Result<bool, ForgeError> {
        let ty = dst.ty(&self.body.local_decls, self.tcx).ty;
        if pointer_layout(self.tcx, ty, self.builder.type_ctx())?.is_none() {
            return Ok(false);
        }
        let (data, metadata) = match value {
            Rvalue::Ref(_, _, p) | Rvalue::RawPtr(_, p) => self.project_place(p)?,
            Rvalue::Use(op, _) => self.pointer_operand(op)?,
            Rvalue::Aggregate(kind, fields) if matches!(**kind, mir::AggregateKind::RawPtr(..)) => {
                let data = self.lower_operand(&fields[FieldIdx::new(0)])?;
                let metadata = self.lower_operand(&fields[FieldIdx::new(1)])?;
                (data, Some(metadata))
            }
            Rvalue::Cast(kind, op, _) => {
                let source_ty = op.ty(&self.body.local_decls, self.tcx);
                // NonNull<[T]> 等透明包装也可 transmute 成裸胖指针；按目的布局
                // 重解释完整存储，不能要求源语法类型本身必须是 Ref/RawPtr。
                let (data, old) = if matches!(
                    kind,
                    mir::CastKind::Transmute | mir::CastKind::BoxDerefTransmute
                ) && let Operand::Copy(p) | Operand::Move(p) = op
                    && layout_bytes(self.tcx, source_ty) == layout_bytes(self.tcx, ty)
                {
                    let addr = self.place_addr(p);
                    self.load_pointer(addr, ty)?
                } else {
                    self.pointer_operand(op)?
                };
                let metadata = if matches!(
                    kind,
                    mir::CastKind::PointerCoercion(ty::adjustment::PointerCoercion::Unsize, _)
                ) {
                    let source = self.pointee_ty(source_ty);
                    let target = self.pointee_ty(ty);
                    let (source, target) = self.tcx.struct_lockstep_tails_for_codegen(
                        source,
                        target,
                        ty::TypingEnv::fully_monomorphized(),
                    );
                    match (source.kind(), target.kind()) {
                        (ty::TyKind::Array(_, n), ty::TyKind::Slice(_)) => {
                            let n = n.try_to_target_usize(self.tcx).ok_or_else(|| {
                                ForgeError::Message("unsize array length is not concrete".into())
                            })?;
                            Some(self.usize_const(n))
                        }
                        (ty::TyKind::Dynamic(a, _), ty::TyKind::Dynamic(b, _)) => {
                            let old = old.ok_or_else(|| {
                                ForgeError::Message("trait upcast requires source metadata".into())
                            })?;
                            if a.principal_def_id() == b.principal_def_id()
                                || b.principal_def_id().is_none()
                            {
                                Some(old)
                            } else if let Some(slot) =
                                self.tcx.supertrait_vtable_slot((source, target))
                            {
                                let addr = self.byte_offset(
                                    old,
                                    slot as u64 * self.tcx.data_layout.pointer_size().bytes(),
                                );
                                Some(self.builder.load(addr, TypeId::PTR))
                            } else {
                                Some(old)
                            }
                        }
                        (_, ty::TyKind::Dynamic(..)) => {
                            let g = self.gen_vtable(source, target)?;
                            Some(self.builder.global_addr(GlobalId::new(g)))
                        }
                        _ => {
                            return Err(ForgeError::Message(format!(
                                "unsupported pointer unsize: {source} -> {target}"
                            )));
                        }
                    }
                } else {
                    old
                };
                (data, metadata)
            }
            _ => return Ok(false),
        };
        let metadata = metadata
            .ok_or_else(|| ForgeError::Message(format!("missing metadata for {ty}: {value:?}")))?;
        let base = self.place_addr(dst);
        self.store_pointer(base, ty, data, metadata)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests;

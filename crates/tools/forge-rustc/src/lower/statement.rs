//! Statement lowering（含 terminator 分发）。
use super::*;

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    /// 单态化后 MIR 仍可保留泛型错误分支。构造不可居住类型／变体或读取其
    /// 判别值意味着到达 UB；在语句边界终止，不继续写结果或发射终结符。
    pub(super) fn statement_is_uninhabited(
        &self,
        stmt: &mir::Statement<'tcx>,
    ) -> Result<bool, ForgeError> {
        let (place, variant) = match &stmt.kind {
            StatementKind::Assign((place, value)) => {
                if let Rvalue::Discriminant(source) = value
                    && self
                        .type_layout(source.ty(&self.body.local_decls, self.tcx).ty)?
                        .is_uninhabited()
                {
                    // 不能只检查 Variants::Empty：含 ! 字段的 Single 也不可居住。
                    // LLVM 返回 poison；Forge 使用已有显式不可达控制流表达此边界。
                    return Ok(true);
                }
                let variant = match value {
                    Rvalue::Aggregate(kind, _) => match **kind {
                        mir::AggregateKind::Adt(_, variant, _, _, _) => Some(variant),
                        _ => None,
                    },
                    _ => None,
                };
                (place, variant)
            }
            StatementKind::SetDiscriminant {
                place,
                variant_index,
            } => (place.as_ref(), Some(*variant_index)),
            _ => return Ok(false),
        };
        let layout = self.type_layout(place.ty(&self.body.local_decls, self.tcx).ty)?;
        Ok(layout.is_uninhabited()
            || variant.is_some_and(|variant| layout.is_variant_uninhabited(variant)))
    }

    pub(crate) fn const_data_addr(
        &mut self,
        alloc_id: rustc_middle::mir::interpret::AllocId,
    ) -> Result<Option<Value>, ForgeError> {
        use rustc_middle::mir::interpret::GlobalAlloc;
        if let GlobalAlloc::Static(def_id) = self.tcx.global_alloc(alloc_id)
            && self.tcx.is_thread_local_static(def_id)
        {
            // provenance 和 MIR 显式引用共用 TLS 入口，保留定义者的线程身份。
            return Ok(Some(self.tls_static_addr(def_id)?));
        }
        Ok(self
            .intern_const_data(alloc_id)
            .map(|g| self.builder.global_addr(GlobalId::new(g))))
    }

    pub(crate) fn intern_const_data(
        &mut self,
        alloc_id: rustc_middle::mir::interpret::AllocId,
    ) -> Option<u32> {
        let g = match self.tcx.global_alloc(alloc_id) {
            rustc_middle::mir::interpret::GlobalAlloc::Memory(_)
            | rustc_middle::mir::interpret::GlobalAlloc::VTable(..) => {
                self.func_refs.intern_data(alloc_id)
            }
            rustc_middle::mir::interpret::GlobalAlloc::Static(def_id) => {
                let sym =
                    crate::global_data::static_symbol(self.tcx, def_id, self.compilation.traces());
                self.func_refs.intern_static(def_id, &sym)
            }
            _ => return None,
        };
        Some(g)
    }
    pub(crate) fn lower_statement(
        &mut self,
        stmt: &rustc_middle::mir::Statement<'tcx>,
    ) -> Result<(), ForgeError> {
        match &stmt.kind {
            StatementKind::Assign((place, rvalue)) => {
                if crate::trace::trace_enabled("STMT", self.compilation.traces()) {
                    eprintln!("[forge] stmt: {:?} = {:?}", place, rvalue);
                }
                if let Rvalue::Cast(
                    mir::CastKind::PointerCoercion(ty::adjustment::PointerCoercion::Unsize, _),
                    operand,
                    _,
                ) = rvalue
                    && matches!(
                        place.ty(&self.body.local_decls, self.tcx).ty.kind(),
                        ty::TyKind::Adt(..)
                    )
                {
                    let (Operand::Copy(source) | Operand::Move(source)) = operand else {
                        return Err(ForgeError::Message(
                            "aggregate unsize requires a place".into(),
                        ));
                    };
                    return self.coerce_unsized_place(source, place);
                }
                if self.assign_pointer(place, rvalue)? {
                    return Ok(());
                }
                if let Rvalue::Use(op, _) = rvalue {
                    // 裸局部的标量常量用类型化 store。`store_constant` 为处理
                    // packed/非原生宽度会逐字节写；这里的目标是 rustc 布局对齐
                    // 的局部槽，逐字节写会让 alloca 变成"i8 store + 宽 load"的
                    // 混合访问，mem2reg 无法提升（循环归纳变量常驻栈槽）。
                    if place.projection.is_empty() && matches!(op, Operand::Constant(_)) {
                        let place_ty = place.ty(&self.body.local_decls, self.tcx).ty;
                        if self.register_scalar_ty(place_ty)?.is_some() {
                            let value = self.lower_operand(op)?;
                            self.store_place(place, value);
                            return Ok(());
                        }
                    }
                    let dst = self.place_addr(place);
                    return self.store_operand(dst, op);
                }
                match rvalue {
                    Rvalue::Aggregate(kind, fields) => {
                        // 枚举 variant 构造：按目标布局写 tag 和有效 payload 字段。
                        if let mir::AggregateKind::Adt(_def, variant_idx, _, _, _) = **kind {
                            let ty = place.ty(&self.body.local_decls, self.tcx).ty;
                            if let ty::TyKind::Adt(enum_def, _) = ty.kind()
                                && enum_def.is_enum()
                            {
                                let base = self.place_addr(place);
                                for (i, field) in fields.iter().enumerate() {
                                    let offset =
                                        self.place_field_offset(ty, Some(variant_idx), i)?;
                                    let addr = self.byte_offset(base, offset);
                                    self.store_operand(addr, field)?;
                                }
                                self.write_discriminant(place, base, ty, variant_idx)?;
                                return Ok(());
                            }
                        }
                        // 结构体/元组/数组构造：逐字段写目标 place
                        let base = self.place_addr(place);
                        let ty = place.ty(&self.body.local_decls, self.tcx).ty;
                        for (i, f) in fields.iter().enumerate() {
                            let off = self.field_offset(ty, i)?;
                            if crate::trace::trace_enabled("AGG", self.compilation.traces()) {
                                let bt = self.builder.value_type(base);
                                eprintln!("[forge] agg {ty} i={i} off={off} base_ty={bt:?}");
                            }
                            let faddr = self.byte_offset(base, off);
                            let f_ty = f.ty(&self.body.local_decls, self.tcx);
                            let f_sz = layout_bytes(self.tcx, f_ty);
                            // **ZST 字段没有内存表示**（v27 M6-116 补漏）：`Iter` 的
                            // `_marker: PhantomData` 是 0 字节；写它会越过槽尾写到
                            // `fp-16`（= 被调方 x29 保存槽）⇒ 调用者 fp 变 0 ⇒ 下一条
                            // fp 相对 store 直接 Data Abort。枚举分支已跳过，这里同样跳过。
                            if f_sz == 0 {
                                continue;
                            }
                            if crate::trace::trace_enabled("AGG", self.compilation.traces()) {
                                eprintln!(
                                    "[forge] agg field ty={ty} i={i} f_ty={f_ty} f_sz={f_sz} kind={:?}",
                                    f_ty.kind()
                                );
                            }
                            self.store_operand(faddr, f)?;
                        }
                    }
                    Rvalue::Repeat(op, len) => {
                        // 重复的是完整元素表示（可含嵌套聚合和重定位），不是一个寄存器。
                        let base = self.place_addr(place);
                        let ty = place.ty(&self.body.local_decls, self.tcx).ty;
                        let elem_size = layout_bytes(self.tcx, self.elem_ty(ty));
                        if elem_size == 0 {
                            return Ok(());
                        }
                        let len = len.try_to_target_usize(self.tcx).ok_or_else(|| {
                            ForgeError::Message("array repeat length is not a target usize".into())
                        })?;
                        for k in 0..len {
                            let addr = self.byte_offset(base, k * u64::from(elem_size));
                            self.store_operand(addr, op)?;
                        }
                    }
                    _ => {
                        if let Rvalue::Cast(mir::CastKind::Transmute, op, to_ty) = rvalue {
                            let dst = self.place_addr(place);
                            self.transmute_operand(dst, op, *to_ty)?;
                        } else {
                            // checked 算术（AddWithOverflow 等）：结果是 (value, bool)
                            // 二元组——用 forge-ir overflow API 拆写两个实际字段。
                            if let Rvalue::BinaryOp(bin_op, (op1, op2)) = rvalue
                                && matches!(
                                    *bin_op,
                                    mir::BinOp::AddWithOverflow
                                        | mir::BinOp::SubWithOverflow
                                        | mir::BinOp::MulWithOverflow
                                )
                            {
                                let place_ty = place.ty(&self.body.local_decls, self.tcx).ty;
                                let lhs = self.lower_operand(op1)?;
                                let rhs = self.lower_operand(op2)?;
                                let signed = op1.ty(&self.body.local_decls, self.tcx).is_signed();
                                let (value, flag) =
                                    self.lower_checked_op(*bin_op, lhs, rhs, signed)?;
                                let base = self.place_addr(place);
                                // 两个字段都按 rustc 偏移存储；bool 的物理存储宽度固定为一字节，
                                // 与整数运算位宽或整个 tuple 的大小无关。
                                let value_addr =
                                    self.byte_offset(base, self.field_offset(place_ty, 0)?);
                                self.store_ty(
                                    value,
                                    value_addr,
                                    map_type(
                                        self.field_ty(place_ty, 0),
                                        self.tcx,
                                        self.builder.type_ctx(),
                                    )?,
                                );
                                let flag_addr =
                                    self.byte_offset(base, self.field_offset(place_ty, 1)?);
                                self.store_ty(flag, flag_addr, TypeId::BOOL);
                                return Ok(());
                            }
                            let val = self.lower_rvalue(rvalue)?;
                            self.store_place(place, val);
                        }
                    }
                }
            }
            StatementKind::SetDiscriminant {
                place,
                variant_index,
            } => {
                let ty = place.ty(&self.body.local_decls, self.tcx).ty;
                let addr = self.place_addr(place);
                self.write_discriminant(place, addr, ty, *variant_index)?;
            }
            StatementKind::StorageLive(_) | StatementKind::StorageDead(_) => {}
            // rustc 把 intrinsics::copy_nonoverlapping 在 monomorphize 后展开
            // 成 MIR 专用语句 `Intrinsic(NonDivergingIntrinsic::CopyNonOverlapping
            // { src, dst, count })`（wrapper 的 bb3）——此前未处理落入 `_ => {}`
            // 忽略 → 复制不执行（buf[4] 恒 0）。与调用形态共用目标布局驱动的复制。
            StatementKind::Intrinsic(
                rustc_middle::mir::NonDivergingIntrinsic::CopyNonOverlapping(
                    rustc_middle::mir::CopyNonOverlapping { src, dst, count },
                ),
            ) => {
                if crate::trace::trace_enabled("STMT", self.compilation.traces()) {
                    eprintln!(
                        "[forge] stmt intrinsic CopyNonOverlapping src={src:?} dst={dst:?} count={count:?}"
                    );
                }
                let src_v = self.lower_operand(src)?;
                let dst_v = self.lower_operand(dst)?;
                let count_v = self.lower_operand(count)?;
                let count_const = self.const_operand_u64(count);
                // 元素大小/对齐从 src 操作数的类型取（pointee）
                let src_ty = src.ty(&self.body.local_decls, self.tcx);
                let elem = self.pointee_ty(src_ty);
                let cur = self.builder.current_block();
                self.lower_copy(src_v, dst_v, count_v, count_const, elem, cur, false)?;
            }
            StatementKind::Intrinsic(kind) => {
                if crate::trace::trace_enabled("STMT", self.compilation.traces()) {
                    eprintln!("[forge] stmt intrinsic (unhandled): {kind:?}");
                }
            }
            _ => {
                if crate::trace::trace_enabled("STMT", self.compilation.traces()) {
                    eprintln!("[forge] stmt unhandled kind: {:?}", stmt.kind);
                }
            }
        }
        Ok(())
    }
}

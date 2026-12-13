//! Place 地址计算、load/store 与聚合拷贝。
use super::*;

/// 已解析的 place（P4.2）：地址 + 类型 + codegen 类型，load/store 统一经此。
pub(crate) struct CPlace<'tcx> {
    pub(crate) addr: Value,
    pub(crate) ty: Ty<'tcx>,
    pub(crate) codegen_ty: TypeId,
}

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    /// 对象复制保留精确范围与重叠语义，不按对象大小展开 load/store。
    /// 对齐由字节运行时处理；不足目标 usize 表示范围的长度必须拒绝。
    pub(crate) fn copy_bytes(
        &mut self,
        dst: Value,
        src: Value,
        size: u64,
    ) -> Result<(), ForgeError> {
        if size == 0 {
            return Ok(());
        }
        let bytes = self.memory_extent(size)?;
        self.copy_memory(dst, src, bytes, true)
    }

    /// 已知对端类型对齐（≥`align`）的字节复制：小尺寸按对齐展开成宽整数
    /// 访存（与 `emit_small_copy` 相同），否则退回通用 memmove 调用。
    /// 调用方凭 rustc 类型布局保证对齐（对齐不足的类型不会来到这里）。
    pub(crate) fn copy_bytes_aligned(
        &mut self,
        dst: Value,
        src: Value,
        size: u64,
        align: u64,
    ) -> Result<(), ForgeError> {
        if size == 0 {
            return Ok(());
        }
        if self.emit_small_copy(src, dst, size, align) {
            return Ok(());
        }
        self.copy_bytes(dst, src, size)
    }

    /// 小聚合的标量叶复制：按 rustc 布局把结构体/元组/数组拆成原生标量叶，逐叶
    /// 以该叶类型 load/store（先全读后全写）。这样聚合搬运与字段访问使用同一
    /// 内存类型视图；纯按 8 字节整数分块复制会让指针字段槽出现 PTR/I64 混合
    /// 访问，阻断 mem2reg 提升。叶数超过 8、含无法用单寄存器表示的类型或布局
    /// 不是确定的 struct/tuple/array 时返回 `false`，调用方退回字节复制。
    pub(crate) fn copy_scalar_leaves(
        &mut self,
        dst: Value,
        src: Value,
        ty: Ty<'tcx>,
    ) -> Result<bool, ForgeError> {
        let size = layout_bytes(self.tcx, ty);
        if size == 0 || size > 64 {
            return Ok(false);
        }
        let mut leaves: Vec<(u64, Ty<'tcx>)> = Vec::new();
        if !self.collect_scalar_leaves(ty, 0, 0, &mut leaves)? {
            return Ok(false);
        }
        if leaves.is_empty() || leaves.len() > 8 {
            return Ok(false);
        }
        let mut loaded = Vec::with_capacity(leaves.len());
        for &(offset, leaf_ty) in &leaves {
            let codegen_ty = self.scalar_leaf_codegen_ty(leaf_ty)?;
            let from = if offset == 0 {
                src
            } else {
                self.byte_offset(src, offset)
            };
            let value = self.load_repr(from, codegen_ty, leaf_ty);
            loaded.push((offset, value, codegen_ty, leaf_ty));
        }
        for (offset, value, codegen_ty, leaf_ty) in loaded {
            let to = if offset == 0 {
                dst
            } else {
                self.byte_offset(dst, offset)
            };
            self.store_repr(value, to, codegen_ty, leaf_ty);
        }
        Ok(true)
    }

    fn scalar_leaf_codegen_ty(&self, ty: Ty<'tcx>) -> Result<TypeId, ForgeError> {
        let mut codegen_ty = map_type(ty, self.tcx, self.builder.type_ctx())?;
        if codegen_ty == TypeId::PTR
            && let Some(t) = self.scalar_agg_int_ty(ty)
        {
            codegen_ty = t;
        }
        Ok(codegen_ty)
    }

    fn collect_scalar_leaves(
        &self,
        ty: Ty<'tcx>,
        offset: u64,
        depth: u32,
        leaves: &mut Vec<(u64, Ty<'tcx>)>,
    ) -> Result<bool, ForgeError> {
        if depth > 4 || leaves.len() > 8 {
            return Ok(false);
        }
        let layout = self.type_layout(ty)?;
        let size = layout.layout.size().bytes();
        if size == 0 {
            return Ok(true);
        }
        if matches!(
            layout.layout.backend_repr,
            rustc_abi::BackendRepr::Scalar(_)
        ) {
            let supported = match layout.layout.backend_repr {
                rustc_abi::BackendRepr::Scalar(scalar) => match scalar.primitive() {
                    rustc_abi::Primitive::Int(..) => matches!(size, 1 | 2 | 4 | 8),
                    rustc_abi::Primitive::Float(_) => matches!(size, 4 | 8),
                    rustc_abi::Primitive::Pointer(_) => {
                        layout.layout.size == self.tcx.data_layout.pointer_size()
                    }
                },
                _ => false,
            };
            if !supported {
                return Ok(false);
            }
            leaves.push((offset, ty));
            return Ok(true);
        }
        // ScalarPair / Memory：只拆字段布局确定的 struct/tuple/array；
        // 枚举（可能带 niche）与联合保守退回字节复制。
        let count = match ty.kind() {
            ty::TyKind::Tuple(tys) => tys.len(),
            ty::TyKind::Array(_, _) => layout.fields.count(),
            ty::TyKind::Adt(def, _) if def.is_struct() && !def.is_union() => {
                def.non_enum_variant().fields.len()
            }
            _ => return Ok(false),
        };
        if count == 0 || count > 8 {
            return Ok(false);
        }
        for i in 0..count {
            let field = self.field_ty(ty, i);
            let Some(next_offset) = offset.checked_add(layout.fields.offset(i).bytes()) else {
                return Ok(false);
            };
            if !self.collect_scalar_leaves(field, next_offset, depth + 1, leaves)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// 访存转发后源可能已经是 bool/u8，不能无条件发 ireduce；地址用显式 ptrtoint。
    pub(super) fn pair_integer_value(&mut self, value: Value, target: TypeId) -> Value {
        let source = self
            .builder
            .value_type(value)
            .expect("pair scalar has a type");
        if source == target {
            value
        } else if self.builder.type_ctx().is_ptr(source) {
            self.builder.ptrtoint(value, target)
        } else if self.builder.type_ctx().scalar_bits(source)
            < self.builder.type_ctx().scalar_bits(target)
        {
            self.builder.uextend(value, target)
        } else {
            self.builder.ireduce(value, target)
        }
    }
    pub(crate) fn load_local(&mut self, local: mir::Local) -> Value {
        let slot = &self.locals[&local];
        let addr = slot.addr;
        let abi_ty = slot.ty;
        let memory_ty = self
            .scalar_agg_int_ty(self.body.local_decls[local].ty)
            .unwrap_or(abi_ty);
        let value = self.load_repr(addr, memory_ty, self.body.local_decls[local].ty);
        if abi_ty == TypeId::PTR && memory_ty != abi_ty {
            // 旧 Direct 聚合 ABI 仍以 PTR 为载体；先精确读取对象，再恢复边界载体。
            self.builder.inttoptr(value, TypeId::PTR)
        } else {
            value
        }
    }
    fn unaligned_integer_repr(&self, ty: Ty<'tcx>) -> Option<(u64, Endianness)> {
        self.scalar_agg_int_ty(ty)?;
        let layout = self
            .tcx
            .layout_of(ty::PseudoCanonicalInput {
                typing_env: ty::TypingEnv::fully_monomorphized(),
                value: ty,
            })
            .ok()?;
        (layout.align.bytes() < layout.size.bytes()).then(|| {
            let endian = match self.tcx.data_layout.endian {
                rustc_abi::Endian::Little => Endianness::Little,
                rustc_abi::Endian::Big => Endianness::Big,
            };
            (layout.size.bytes(), endian)
        })
    }

    fn load_repr(&mut self, addr: Value, ir: TypeId, ty: Ty<'tcx>) -> Value {
        if let Some((size, endian)) = self.unaligned_integer_repr(ty) {
            let size_ty = self.usize_ty();
            super::storage::load_integer(&mut self.builder, size_ty, addr, ir, size, endian)
        } else {
            self.load_ty(addr, ir)
        }
    }

    pub(super) fn store_repr(&mut self, value: Value, addr: Value, ir: TypeId, ty: Ty<'tcx>) {
        if let Some((size, endian)) = self.unaligned_integer_repr(ty) {
            let value = self.pair_integer_value(value, ir);
            let size_ty = self.usize_ty();
            super::storage::store_integer(&mut self.builder, size_ty, addr, value, size, endian);
        } else {
            self.store_ty(value, addr, ir);
        }
    }
    pub(crate) fn place_addr(&mut self, place: &mir::Place<'tcx>) -> Value {
        self.project_place(place)
            .unwrap_or_else(|e| self.tcx.dcx().fatal(format!("code-forge: {e}")))
            .0
    }

    /// 投影期间 metadata 属于当前 unsized place；Deref 取得它，Field/Subslice
    /// 保留或调整它，Index 产生 sized 元素后清除。min_length 仅是前置条件，不能当长度。
    pub(crate) fn project_place(
        &mut self,
        place: &mir::Place<'tcx>,
    ) -> Result<(Value, Option<Value>), ForgeError> {
        let slot = &self.locals[&place.local];
        if crate::trace::trace_enabled("PLACE", self.compilation.traces()) {
            eprintln!(
                "[forge] place local={} addr={:?} proj={}",
                place.local.index(),
                slot.addr,
                place.projection.len()
            );
        }
        if crate::trace::trace_enabled("LOAD", self.compilation.traces()) {
            eprintln!(
                "[forge] place_addr local={} slot_addr={:?} proj_len={}",
                place.local.index(),
                slot.addr,
                place.projection.len()
            );
        }
        let mut addr = slot.addr;
        let indirect_layout = slot.indirect_layout;
        let mut place_ty = mir::PlaceTy::from_ty(self.body.local_decls[place.local].ty);
        let mut metadata = if let Some(layout) = indirect_layout {
            let size_ty = self.usize_ty();
            let metadata = layout.load(&mut self.builder, size_ty, addr);
            addr = self.builder.load(addr, TypeId::PTR);
            Some(metadata)
        } else {
            None
        };
        for proj in place.projection.iter() {
            let ty = place_ty.ty;
            match proj {
                mir::ProjectionElem::Field(idx, field_ty) => {
                    if crate::trace::trace_enabled("FIELD", self.compilation.traces()) {
                        eprintln!("[forge] place Field ty={ty} idx={}", idx.index());
                    }
                    let off = self.place_field_offset(ty, place_ty.variant_index, idx.index())?;
                    if !field_ty.is_sized(self.tcx, ty::TypingEnv::fully_monomorphized()) {
                        let (_, align) = self.dynamic_layout(field_ty, metadata)?;
                        let align = self.cap_packed_align(ty, align);
                        let off = self.usize_const(off);
                        let off = self.align_size(off, align);
                        addr = self.builder.gep(addr, &[off], TypeId::I8);
                    } else {
                        addr = self.byte_offset(addr, off);
                    }
                }
                mir::ProjectionElem::Deref => {
                    (addr, metadata) = self.load_pointer(addr, ty)?;
                }
                mir::ProjectionElem::Index(idx_local) => {
                    let idx_v = self.load_local(idx_local);
                    let elem_size = layout_bytes(self.tcx, self.elem_ty(ty));
                    let es_v = self.usize_const(u64::from(elem_size));
                    let scaled = self.builder.imul(idx_v, es_v);
                    addr = self.builder.gep(addr, &[scaled], TypeId::I8);
                    metadata = None;
                }
                // **`ConstantIndex`：常量下标的数组元素**（`a[1 of 2]`）。
                // 此前落到 `_ =>` 的"保持当前地址"⇒ **静默读成 offset 0**！
                // 实测（v27 M6）：`buf[1]` 在 `-O` 下读到 `buf[0]` 的值——rustc 的
                // **优化 MIR** 用 `ConstantIndex`、未优化 MIR 用 `Index(_const)`，
                // 所以只有 `-O` 才暴露。`from_end` 时下标从末尾倒数：
                // `len - offset`；offset=1 表示最后一个元素。
                mir::ProjectionElem::ConstantIndex {
                    offset, from_end, ..
                } => {
                    let idx = if from_end {
                        let len = metadata.ok_or_else(|| {
                            ForgeError::Message(format!("slice index lacks length: {place:?}"))
                        })?;
                        let offset = self.usize_const(offset);
                        self.builder.isub(len, offset)
                    } else {
                        self.usize_const(offset)
                    };
                    let elem_ty = self.elem_ty(ty);
                    let elem_size = layout_bytes(self.tcx, elem_ty);
                    let stride = self.usize_const(u64::from(elem_size));
                    let offset = self.builder.imul(idx, stride);
                    addr = self.builder.gep(addr, &[offset], TypeId::I8);
                    metadata = None;
                }
                mir::ProjectionElem::Subslice { from, to, from_end } => {
                    let elem_ty = self.elem_ty(ty);
                    let elem_size = layout_bytes(self.tcx, elem_ty);
                    addr = self.byte_offset(addr, from * u64::from(elem_size));
                    if matches!(ty.kind(), ty::TyKind::Slice(_)) {
                        let end = if from_end {
                            let len = metadata.ok_or_else(|| {
                                ForgeError::Message(format!("subslice lacks length: {place:?}"))
                            })?;
                            let to = self.usize_const(to);
                            self.builder.isub(len, to)
                        } else {
                            self.usize_const(to)
                        };
                        let from = self.usize_const(from);
                        metadata = Some(self.builder.isub(end, from));
                    }
                }
                _ => {
                    // 其余投影（OpaqueCast 等）：保持当前地址。
                }
            }
            place_ty = place_ty.projection_ty(self.tcx, proj);
            if place_ty
                .ty
                .is_sized(self.tcx, ty::TypingEnv::fully_monomorphized())
            {
                metadata = None;
            }
        }
        Ok((addr, metadata))
    }

    /// 解析 place 为统一表示（P4.2）：地址 + 类型 + codegen 类型。
    /// load/store 统一经此入口，消除散落的 `place_addr` + `place.ty` 重复获取。
    /// 小聚合（≤8B、按**标量** ABI 传、不是 ScalarPair/by-mem）的整数宽度。
    ///
    /// rustc 对这类值（`MaybeUninit<[u8;4]>`、`[u8;8]`、小结构体）在 LLVM 里就是
    /// 一个整数寄存器值；`map_type` 却把聚合兜底成 `PTR` ⇒ `load_place` 会读 8 字节、
    /// `store_place` 写 8 字节（4 字节对象越界 + 4 对齐地址上的 `ldr/str x` 对齐异常；
    /// 实测 `core::ptr::swap_nonoverlapping`/`slice::sort` 崩在这）。这里给出按
    /// **尺寸**映射的整数类型，让 load/store 宽度与对象一致。
    pub(crate) fn scalar_agg_int_ty(&self, ty: Ty<'tcx>) -> Option<TypeId> {
        // 原生标量已由 map_type 精确表示；尤其 bool 的 SSA 类型必须仍为 i1。
        if !matches!(
            ty.kind(),
            ty::TyKind::Adt(..) | ty::TyKind::Tuple(..) | ty::TyKind::Array(..)
        ) {
            return None;
        }
        // 单指针聚合必须保留 PTR 与目标指针布局；整数或字节聚合才返回位图类型。
        // 是否使用单载体由上面的 ABI 分类判定，不能从 ScalarPair 布局直接推断。
        let layout = self
            .tcx
            .layout_of(ty::PseudoCanonicalInput {
                typing_env: ty::TypingEnv::fully_monomorphized(),
                value: ty,
            })
            .ok()?;
        let int_by_size = match layout.layout.size().bytes() {
            1 => TypeId::I8,
            2 => TypeId::I16,
            4 => TypeId::I32,
            8 => TypeId::I64,
            _ => return None,
        };
        match layout.layout.backend_repr {
            // 指针（`Option<&T>` 等）保持 PTR；只有整数标量才用整数宽度。
            rustc_abi::BackendRepr::Scalar(s) => match s.primitive() {
                rustc_abi::Primitive::Int(..) => Some(int_by_size),
                _ => None,
            },
            // 布局是 ScalarPair 不等于 ABI 使用两个寄存器：Win64 的 Option<u8>
            // 只有两字节，可能按单个整数传递；内存表示仍只占这两字节。
            rustc_abi::BackendRepr::ScalarPair { .. } => Some(int_by_size),
            // 单寄存器聚合可以低对齐；load/store_repr 负责逐字节访问。
            rustc_abi::BackendRepr::Memory { .. } => Some(int_by_size),
            _ => None,
        }
    }

    /// 若 `ty` 由单个机器标量寄存器承载（整数/浮点/bool；不含指针、向量与
    /// 聚合），返回它的 codegen 类型。调用方可据此直接 load/store，而不是
    /// 逐字节复制或逐字节写常量——后者会让 alloca 出现"i8 store + 宽 load"
    /// 的混合访问，mem2reg 无法提升（循环归纳变量因此常驻栈槽）。
    pub(crate) fn register_scalar_ty(
        &mut self,
        ty: Ty<'tcx>,
    ) -> Result<Option<TypeId>, ForgeError> {
        let mut codegen_ty = map_type(ty, self.tcx, self.builder.type_ctx())?;
        if codegen_ty == TypeId::PTR
            && let Some(scalar) = self.scalar_agg_int_ty(ty)
        {
            codegen_ty = scalar;
        }
        let bits = self.builder.type_ctx().scalar_bits(codegen_ty);
        let scalar = !codegen_ty.is_ptr()
            && !codegen_ty.is_vector()
            && (codegen_ty == TypeId::BOOL
                || (codegen_ty.is_int() && matches!(bits, Some(8 | 16 | 32 | 64)))
                || (codegen_ty.is_float() && matches!(bits, Some(32 | 64))));
        Ok(scalar.then_some(codegen_ty))
    }

    /// 单寄存器整数/指针载体（含指针语义的聚合，如 `MaybeUninit<*mut T>`）：
    /// 可直接 load/store，不经过复制运行时。浮点/向量/多字聚合返回 None。
    pub(crate) fn int_ptr_scalar_ty(&mut self, ty: Ty<'tcx>) -> Result<Option<TypeId>, ForgeError> {
        let layout = self.type_layout(ty)?;
        let rustc_abi::BackendRepr::Scalar(scalar) = layout.layout.backend_repr else {
            return Ok(None);
        };
        match scalar.primitive() {
            rustc_abi::Primitive::Int(..) => self.register_scalar_ty(ty),
            rustc_abi::Primitive::Pointer(_)
                if layout.layout.size == self.tcx.data_layout.pointer_size() =>
            {
                Ok(Some(TypeId::PTR))
            }
            _ => Ok(None),
        }
    }

    fn place(&mut self, place: &mir::Place<'tcx>) -> Result<CPlace<'tcx>, ForgeError> {
        let ty = place.ty(&self.body.local_decls, self.tcx).ty;
        let mut codegen_ty = map_type(ty, self.tcx, self.builder.type_ctx())?;
        if codegen_ty == TypeId::PTR
            && let Some(t) = self.scalar_agg_int_ty(ty)
        {
            codegen_ty = t;
        }
        Ok(CPlace {
            addr: self.place_addr(place),
            ty,
            codegen_ty,
        })
    }

    pub(crate) fn load_place(&mut self, place: &mir::Place<'tcx>) -> Result<Value, ForgeError> {
        // unit/never（VOID）local：无存储，返回常量 0（避免读占位槽产生垃圾）。
        if place.ty(&self.body.local_decls, self.tcx).ty.is_unit()
            || place.ty(&self.body.local_decls, self.tcx).ty.is_never()
        {
            return Ok(self.builder.const_int(0, TypeId::I64));
        }
        if crate::trace::trace_enabled("LOAD", self.compilation.traces()) {
            eprintln!(
                "[forge] load_place local={} proj={:?} ty={} codegen_ty={:?}",
                place.local.index(),
                place.projection,
                place.ty(&self.body.local_decls, self.tcx).ty,
                self.locals.get(&place.local).map(|s| s.ty),
            );
        }
        let cp = self.place(place)?;
        Ok(self.load_repr(cp.addr, cp.codegen_ty, cp.ty))
    }
    pub(crate) fn store_place(&mut self, place: &mir::Place<'tcx>, val: Value) {
        // unit/never（VOID）local：无存储，no-op（避免写占位槽）。
        if place.ty(&self.body.local_decls, self.tcx).ty.is_unit()
            || place.ty(&self.body.local_decls, self.tcx).ty.is_never()
        {
            return;
        }
        if crate::trace::trace_enabled("STORE", self.compilation.traces()) {
            eprintln!(
                "[forge] store_place local={} proj={:?} val={val:?}",
                place.local.index(),
                place.projection,
            );
        }
        // 无法投影类型时停止编译；猜成 I32 会覆盖相邻对象，且掩盖真正的缺口。
        let cp = self
            .place(place)
            .unwrap_or_else(|e| self.tcx.dcx().fatal(format!("code-forge: {e}")));
        if crate::trace::trace_enabled("STORE", self.compilation.traces()) {
            eprintln!("[forge]   -> addr={:?}", cp.addr);
        }
        self.store_repr(val, cp.addr, cp.codegen_ty, cp.ty);
    }
}

//! 常量以 rustc 的值表示物化：整数按目标端序，地址保留 provenance，Indirect 复用数据图。
use super::*;
use rustc_middle::mir::interpret::{GlobalAlloc, Scalar};

#[cfg(test)]
mod tests;

/// TypeId 的 provenance 标记值身份而非地址；槽内偏移就是目标宽度的哈希分段。
/// Scalar 和 allocation 两种 rustc 常量表示采用相同的去 provenance 规则。
pub(super) fn scalar_bits(tcx: TyCtxt<'_>, scalar: Scalar) -> Option<rustc_middle::ty::ScalarInt> {
    match scalar {
        Scalar::Int(value) => Some(value),
        Scalar::Ptr(ptr, _)
            if matches!(
                tcx.global_alloc(ptr.provenance.alloc_id()),
                GlobalAlloc::TypeId { .. }
            ) =>
        {
            rustc_middle::ty::ScalarInt::try_from_uint(
                ptr.prov_and_relative_offset().1.bytes(),
                tcx.data_layout.pointer_size(),
            )
        }
        _ => None,
    }
}

/// 只写值本身的字节，既不依赖宿主端序，也不扩大最后一次写入。
/// 字节写入允许 packed 字段和原生整数不足 64 位的目标。
fn store_integer_bytes(
    builder: &mut FunctionBuilder,
    size_ty: TypeId,
    dst: Value,
    bits: u128,
    size: u64,
    endian: rustc_abi::Endian,
) {
    for offset in 0..size {
        let byte = match endian {
            rustc_abi::Endian::Little => offset,
            rustc_abi::Endian::Big => size - offset - 1,
        };
        let value = builder.const_int(((bits >> (byte * 8)) & 255) as u8, TypeId::I8);
        let addr = super::pointer::offset_pointer(builder, size_ty, dst, offset);
        builder.store(value, addr);
    }
}

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    /// 每个物化点拥有独立的槽；槽长和对齐来自目标布局，不能把同一调用的
    /// 多个实参放进一个 scratch。此处只预留静态帧空间，不在循环中动态分配。
    pub(crate) fn operand_temp(&mut self, ty: Ty<'tcx>) -> Result<Value, ForgeError> {
        let layout = self
            .tcx
            .layout_of(ty::PseudoCanonicalInput {
                typing_env: ty::TypingEnv::fully_monomorphized(),
                value: ty,
            })
            .map_err(|e| ForgeError::Message(format!("temporary layout for {ty}: {e:?}")))?;
        if self.naked {
            return Err(ForgeError::Message(
                "naked function cannot materialize a temporary".into(),
            ));
        }
        super::storage::allocate_object(
            &mut self.builder,
            layout.size.bytes(),
            layout.align.bytes(),
        )
    }

    pub(crate) fn eval_constant(
        &self,
        ct: mir::Const<'tcx>,
    ) -> Result<mir::ConstValue, ForgeError> {
        if crate::trace::trace_enabled("CONST", self.compilation.traces()) {
            eprintln!("[forge] materialize constant ty={}", ct.ty());
        }
        ct.eval(
            self.tcx,
            ty::TypingEnv::fully_monomorphized(),
            rustc_span::DUMMY_SP,
        )
        .map_err(|e| ForgeError::Message(format!("constant evaluation for {}: {e:?}", ct.ty())))
    }

    pub(crate) fn scalar_pointer(&mut self, scalar: Scalar) -> Result<Value, ForgeError> {
        match scalar {
            Scalar::Ptr(ptr, _) => {
                let id = ptr.provenance.alloc_id();
                if matches!(self.tcx.global_alloc(id), GlobalAlloc::TypeId { .. }) {
                    let bits = self.usize_const(ptr.prov_and_relative_offset().1.bytes());
                    return Ok(self.builder.inttoptr(bits, TypeId::PTR));
                }
                let base = if let GlobalAlloc::Function { instance } = self.tcx.global_alloc(id) {
                    self.fn_addr_value(&instance)
                } else {
                    self.const_data_addr(id)?.ok_or_else(|| {
                        ForgeError::Message("constant pointer allocation is not addressable".into())
                    })?
                };
                Ok(self.byte_offset(base, ptr.prov_and_relative_offset().1.bytes()))
            }
            Scalar::Int(value) => {
                let bits = self.usize_const(value.to_bits(value.size()) as u64);
                Ok(self.builder.inttoptr(bits, TypeId::PTR))
            }
        }
    }

    pub(crate) fn store_constant(
        &mut self,
        dst: Value,
        ct: mir::Const<'tcx>,
    ) -> Result<(), ForgeError> {
        let size = layout_bytes(self.tcx, ct.ty());
        match self.eval_constant(ct)? {
            mir::ConstValue::ZeroSized => {}
            mir::ConstValue::Scalar(scalar) => {
                if let Some(value) = scalar_bits(self.tcx, scalar) {
                    let size_ty = self.usize_ty();
                    store_integer_bytes(
                        &mut self.builder,
                        size_ty,
                        dst,
                        value.to_bits(value.size()),
                        value.size().bytes(),
                        self.tcx.data_layout.endian,
                    );
                } else {
                    // Option<&T> 等 niche/透明包装也可以是 Ptr；真实地址保留重定位。
                    let value = self.scalar_pointer(scalar)?;
                    self.builder.store(value, dst);
                }
            }
            mir::ConstValue::Slice { alloc_id, meta } => {
                let data = self.const_data_addr(alloc_id)?.ok_or_else(|| {
                    ForgeError::Message("constant slice allocation is not addressable".into())
                })?;
                let metadata = self.usize_const(meta);
                self.store_pointer(dst, ct.ty(), data, metadata)?;
            }
            mir::ConstValue::Indirect { alloc_id, offset } => {
                // 复制已重定位的 allocation，而非提取原始字节；其中的函数、数据和
                // vtable 指针由 DataGraph 解析。offset 是值在 allocation 中的位置。
                let base = self.const_data_addr(alloc_id)?.ok_or_else(|| {
                    ForgeError::Message("indirect constant allocation is not addressable".into())
                })?;
                let src = self.byte_offset(base, offset.bytes());
                self.copy_bytes(dst, src, u64::from(size))?;
            }
        }
        Ok(())
    }

    /// 赋值、聚合字段和调用实参共用完整表示，避免按大小阈值猜测是否是标量。
    pub(crate) fn store_operand(
        &mut self,
        dst: Value,
        op: &Operand<'tcx>,
    ) -> Result<(), ForgeError> {
        let ty = op.ty(&self.body.local_decls, self.tcx);
        let size = layout_bytes(self.tcx, ty);
        if size == 0 {
            return Ok(());
        }
        match op {
            Operand::Copy(place) | Operand::Move(place) => {
                // 标量寄存器表示直接用 load/store。逐字节运行时（memmove）会把
                // 每次原生整数/浮点移动变成一次跨模块调用——实测朴素计数循环
                // 每轮因此有多次 `memmove(dst, src, N)`，是运行时间差距的主因。
                // 类型来自 rustc 布局（原生标量 / 小整数聚合），不是按大小猜测；
                // 指针、胖指针、大聚合与向量仍走字节复制。
                let mut codegen_ty = map_type(ty, self.tcx, self.builder.type_ctx())?;
                if codegen_ty.is_ptr()
                    && let Some(scalar) = self.scalar_agg_int_ty(ty)
                {
                    codegen_ty = scalar;
                }
                let bits = self.builder.type_ctx().scalar_bits(codegen_ty);
                let register_scalar = !codegen_ty.is_ptr()
                    && !codegen_ty.is_vector()
                    && (codegen_ty == TypeId::BOOL
                        || (codegen_ty.is_int() && matches!(bits, Some(8 | 16 | 32 | 64)))
                        || (codegen_ty.is_float() && matches!(bits, Some(32 | 64))));
                if register_scalar {
                    let value = self.load_place(place)?;
                    self.store_repr(value, dst, codegen_ty, ty);
                } else {
                    let src = self.place_addr(place);
                    self.copy_bytes(dst, src, u64::from(size))?;
                }
            }
            Operand::Constant(ct) => self.store_constant(dst, ct.const_)?,
            Operand::RuntimeChecks(_) => {
                let value = self.lower_operand(op)?;
                self.store_ty(value, dst, map_type(ty, self.tcx, self.builder.type_ctx())?);
            }
        }
        Ok(())
    }
}

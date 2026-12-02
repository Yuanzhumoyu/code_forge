//! 内存复制与比较共用目标 C 运行时边界，保留精确范围和目标整数类型。
use super::*;

impl<'tcx, 'f> LowerCtxt<'tcx, 'f> {
    /// 静态字节长度只按目标 usize 检查，不能先缩窄为宿主或固定 32 位整数。
    pub(super) fn memory_extent(&mut self, bytes: u64) -> Result<Value, ForgeError> {
        let size_ty = self.usize_ty();
        let bits = self
            .builder
            .type_ctx()
            .scalar_bits(size_ty)
            .ok_or_else(|| {
                ForgeError::Message("memory extent requires an integer target usize".into())
            })?;
        if bits < u64::BITS && bytes >= (1u64 << bits) {
            return Err(ForgeError::Message(
                "memory extent exceeds target usize".into(),
            ));
        }
        Ok(self.builder.const_int(bytes as i64, size_ty))
    }

    /// 复制完整对象只生成一个目标 C 调用，IR 规模不随字节数增长。
    /// 长度使用目标 usize；地址、调用约定和参数计划不能沿用宿主 ABI。
    /// 有重叠时由 memmove 保证先读取原值，字节运行时同时适用于低对齐和大端对象。
    pub(super) fn copy_memory(
        &mut self,
        dst: Value,
        src: Value,
        bytes: Value,
        may_overlap: bool,
    ) -> Result<(), ForgeError> {
        let size_ty = self.usize_ty();
        if self.builder.value_type(bytes) != Some(size_ty) {
            return Err(ForgeError::Message(
                "memory copy length must use target usize".into(),
            ));
        }
        let dst = self.ptr_operand(dst);
        let src = self.ptr_operand(src);
        let name = if may_overlap { "memmove" } else { "memcpy" };
        let function = FuncRef::new(self.func_refs.intern(name));
        let site = CallSite {
            convention: Some(crate::abi::convention(
                self.tcx,
                self.compilation,
                rustc_abi::CanonAbi::C,
            )?),
            signature: Some(CallSignature {
                params: vec![TypeId::PTR, TypeId::PTR, size_ty],
                variadic: false,
            }),
            ..Default::default()
        };
        self.builder
            .call_with_site(function, &[dst, src, bytes], &[TypeId::PTR], &[], site);
        Ok(())
    }

    pub(super) fn compare_memory(
        &mut self,
        left: Value,
        right: Value,
        bytes: Value,
    ) -> Result<Value, ForgeError> {
        let size_ty = self.usize_ty();
        if self.builder.value_type(bytes) != Some(size_ty) {
            return Err(ForgeError::Message(
                "memory comparison length must use target usize".into(),
            ));
        }
        let int_ty = crate::runtime_layout::c_int_type(self.tcx.sess.target.c_int_width)?;
        let left = self.ptr_operand(left);
        let right = self.ptr_operand(right);
        let function = FuncRef::new(self.func_refs.intern("memcmp"));
        let site = CallSite {
            convention: Some(crate::abi::convention(
                self.tcx,
                self.compilation,
                rustc_abi::CanonAbi::C,
            )?),
            signature: Some(CallSignature {
                params: vec![TypeId::PTR, TypeId::PTR, size_ty],
                variadic: false,
            }),
            ..Default::default()
        };
        Ok(self
            .builder
            .call_with_site(function, &[left, right, bytes], &[int_ty], &[], site)[0])
    }
}

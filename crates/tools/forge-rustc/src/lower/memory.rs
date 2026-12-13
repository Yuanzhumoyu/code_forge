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

    /// 操作数为编译期非负整数常量时返回其值（目标 usize 以内）。
    pub(super) fn const_operand_u64(&self, op: &Operand<'tcx>) -> Option<u64> {
        let Operand::Constant(c) = op else {
            return None;
        };
        let scalar = c.const_.try_to_scalar_int().or_else(|| {
            c.const_
                .try_eval_scalar_int(self.tcx, ty::TypingEnv::fully_monomorphized())
        })?;
        u64::try_from(scalar.to_bits(scalar.size())).ok()
    }

    /// 小尺寸常量复制：按元素对齐展开成宽整数访存（≤64 字节）。
    /// `align` 是 `T` 的对齐要求（`ptr::copy*::<T>` 的调用契约）。
    /// 先读完所有块再写，部分重叠时仍是 memmove 语义；整数在同端序目标上
    /// 读写保持字节不变。返回 `false` 表示不适用（走通用 memcpy 调用）。
    pub(super) fn emit_small_copy(
        &mut self,
        src: Value,
        dst: Value,
        total: u64,
        align: u64,
    ) -> bool {
        if !(1..=64).contains(&total) || align == 0 {
            return false;
        }
        let src = self.ptr_operand(src);
        let dst = self.ptr_operand(dst);
        let mut loaded: Vec<(u64, Value, TypeId)> = Vec::new();
        for (offset, chunk) in small_copy_chunks(total, align) {
            let ty = match chunk {
                8 => TypeId::I64,
                4 => TypeId::I32,
                2 => TypeId::I16,
                _ => TypeId::I8,
            };
            let from = if offset == 0 {
                src
            } else {
                self.byte_offset(src, offset)
            };
            let value = self.builder.load(from, ty);
            loaded.push((offset, value, ty));
        }
        for (offset, value, _) in loaded {
            let to = if offset == 0 {
                dst
            } else {
                self.byte_offset(dst, offset)
            };
            self.builder.store(value, to);
        }
        true
    }

    /// 小尺寸常量交换：与复制一样按元素对齐展开（先全读后全写）。
    pub(super) fn emit_small_swap(&mut self, a: Value, b: Value, total: u64, align: u64) -> bool {
        if !(1..=64).contains(&total) || align == 0 {
            return false;
        }
        let a = self.ptr_operand(a);
        let b = self.ptr_operand(b);
        let mut left: Vec<(u64, Value)> = Vec::new();
        let mut right: Vec<(u64, Value)> = Vec::new();
        for (offset, chunk) in small_copy_chunks(total, align) {
            let ty = match chunk {
                8 => TypeId::I64,
                4 => TypeId::I32,
                2 => TypeId::I16,
                _ => TypeId::I8,
            };
            let at_a = if offset == 0 {
                a
            } else {
                self.byte_offset(a, offset)
            };
            let at_b = if offset == 0 {
                b
            } else {
                self.byte_offset(b, offset)
            };
            left.push((offset, self.builder.load(at_a, ty)));
            right.push((offset, self.builder.load(at_b, ty)));
        }
        for ((offset, va), (_, vb)) in left.into_iter().zip(right) {
            let at_a = if offset == 0 {
                a
            } else {
                self.byte_offset(a, offset)
            };
            let at_b = if offset == 0 {
                b
            } else {
                self.byte_offset(b, offset)
            };
            self.builder.store(vb, at_a);
            self.builder.store(va, at_b);
        }
        true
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

/// 把 `total` 字节切成满足 `align` 的降序块（8/4/2/1）：每块的偏移是块大小的整数倍。
fn small_copy_chunks(total: u64, align: u64) -> Vec<(u64, u64)> {
    let mut chunks = Vec::new();
    let mut offset = 0u64;
    while offset < total {
        let remaining = total - offset;
        let chunk = [8u64, 4, 2, 1]
            .into_iter()
            .find(|&c| c <= remaining && c <= align && offset.is_multiple_of(c))
            .unwrap_or(1);
        chunks.push((offset, chunk));
        offset += chunk;
    }
    chunks
}

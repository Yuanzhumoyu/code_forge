//! 常量按显式片段提取；公共层不选择 ISA 的拼装顺序或猜测向量元素类型。
use super::LowerCtx;
use forge_ir::{ConstId, Endianness, IrError};

impl LowerCtx {
    /// 提取连续对象字节，返回可放入 DSL 立即数的位模式。
    /// 片段上限来自当前表达式的 u64 容器；向量总宽度和起始偏移不受该上限限制。
    pub fn vector_constant_fragment(&self, offset: usize, bytes: usize) -> Result<u64, IrError> {
        let bad = || IrError::Internal("向量常量片段缺少数据或超出已声明范围".into());
        if !(1..=8).contains(&bytes) {
            return Err(bad());
        }
        let pool = self.constant_pool.as_ref().ok_or_else(bad)?;
        let id = ConstId::from_raw(self.current_const_index);
        let data = pool.vector(id).ok_or_else(bad)?;
        let end = offset.checked_add(bytes).ok_or_else(bad)?;
        let fragment = data.get(offset..end).ok_or_else(bad)?;
        let little = pool.vector_endian(id).ok_or_else(bad)? == Endianness::Little;
        let mut value = 0u64;
        for (i, byte) in fragment.iter().enumerate() {
            let shift = if little { i } else { bytes - 1 - i } * 8;
            value |= u64::from(*byte) << shift;
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forge_ir::ConstantPool;

    #[test]
    fn arbitrary_offsets_widths_and_endian_use_exact_bytes() {
        let data: Vec<u8> = (0..8192).map(|i| (i * 7 + 3) as u8).collect();
        for endian in [Endianness::Little, Endianness::Big] {
            let mut pool = ConstantPool::new();
            let id = pool.intern_vector(&data, endian);
            let mut ctx = LowerCtx::new();
            ctx.current_const_index = id.raw();
            ctx.constant_pool = Some(pool);
            for offset in [0, 1, 7, 8, 16, 63, 64, 4096, 8184] {
                for bytes in 1..=8 {
                    let mut buffer = [0u8; 8];
                    let want = if endian == Endianness::Little {
                        buffer[..bytes].copy_from_slice(&data[offset..offset + bytes]);
                        u64::from_le_bytes(buffer)
                    } else {
                        buffer[8 - bytes..].copy_from_slice(&data[offset..offset + bytes]);
                        u64::from_be_bytes(buffer)
                    };
                    assert_eq!(ctx.vector_constant_fragment(offset, bytes).unwrap(), want);
                }
            }
            for (offset, bytes) in [(0, 0), (0, 9), (8192, 1), (8191, 2), (usize::MAX, 2)] {
                let error = ctx.vector_constant_fragment(offset, bytes).unwrap_err();
                assert!(matches!(error, IrError::Internal(_)), "{error}");
                assert_eq!(error.gap_id(), None);
            }
            ctx.current_const_index = ctx.constant_pool.as_mut().unwrap().intern_int(0, 8).raw();
            let error = ctx.vector_constant_fragment(0, 1).unwrap_err();
            assert!(matches!(error, IrError::Internal(_)), "{error}");
            assert_eq!(error.gap_id(), None);
        }
        let error = LowerCtx::new().vector_constant_fragment(0, 1).unwrap_err();
        assert!(matches!(error, IrError::Internal(_)), "{error}");
        assert_eq!(error.gap_id(), None);
    }
}

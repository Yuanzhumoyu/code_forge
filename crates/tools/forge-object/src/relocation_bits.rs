//! 对象原生记录的逻辑位段。字段端序独立于对象头，循环不经过固定宽度整数。
use forge_abi_model::{LinkBitRange, LinkEncoding};
use forge_ir::{Endianness, IrError};

pub(crate) fn validate(encoding: &LinkEncoding, width: u32) -> Result<(), IrError> {
    encoding.validate()?;
    if let LinkEncoding::Native { clear_bits, .. } | LinkEncoding::Anchored { clear_bits, .. } =
        encoding
    {
        for range in clear_bits {
            if u64::from(range.start) + u64::from(range.width) > u64::from(width) * 8 {
                return Err(IrError::Emit(
                    "object relocation bit range exceeds field width".into(),
                ));
            }
        }
    }
    Ok(())
}

/// 调用前已经验证全部位段，不能清到一半才因后一段越界而报错。
pub(crate) fn clear(field: &mut [u8], ranges: &[LinkBitRange], endian: Endianness) {
    for range in ranges {
        let end = range.start + range.width;
        let mut bit = range.start;
        while bit < end {
            let within = bit % 8;
            let count = (end - bit).min(8 - within);
            let mask = (u8::MAX >> (8 - count)) << within;
            let logical_byte = (bit / 8) as usize;
            let index = match endian {
                Endianness::Little => logical_byte,
                Endianness::Big => field.len() - 1 - logical_byte,
            };
            field[index] &= !mask;
            bit += count;
        }
    }
}

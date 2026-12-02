//! DWARF 地址宽度、端序及寄存器编号来自目标，不能由运行编译器的宿主推导。
use super::types::{ByteOrder, ExpressionEncoding};
use code_forge::ir::Endianness;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug)]
pub(crate) struct DwarfTarget {
    pub address_size: u8,
    pub endian: Endianness,
    pub frame_register: Option<u32>,
}

impl DwarfTarget {
    pub fn new(pointer_bits: u32, endian: Endianness) -> Result<Self, String> {
        if pointer_bits == 0 || pointer_bits > 64 || !pointer_bits.is_multiple_of(8) {
            return Err(format!(
                "DWARF address width exceeds the byte-addressed value carrier: {pointer_bits}"
            ));
        }
        let address_size = (pointer_bits / 8) as u8;
        Ok(Self {
            address_size,
            endian,
            frame_register: None,
        })
    }
    pub fn u16(self, n: u16) -> [u8; 2] {
        match self.endian {
            Endianness::Little => n.to_le_bytes(),
            Endianness::Big => n.to_be_bytes(),
        }
    }
    pub fn expression(self) -> ExpressionEncoding {
        ExpressionEncoding {
            address_bytes: self.address_size,
            byte_order: match self.endian {
                Endianness::Little => ByteOrder::Little,
                Endianness::Big => ByteOrder::Big,
            },
            has_frame_base: self.frame_register.is_some(),
        }
    }
    pub fn u32(self, n: u32) -> [u8; 4] {
        match self.endian {
            Endianness::Little => n.to_le_bytes(),
            Endianness::Big => n.to_be_bytes(),
        }
    }
    pub fn u64(self, n: u64) -> [u8; 8] {
        match self.endian {
            Endianness::Little => n.to_le_bytes(),
            Endianness::Big => n.to_be_bytes(),
        }
    }
    pub fn address(self, buf: &mut Vec<u8>, n: u64) {
        // 编码目标地址或地址范围；可重定位地址传零，函数内偏移单独保存在引用中。
        // 溢出说明生成产物超出目标地址空间，不能静默截断。
        assert!(self.address_size == 8 || n < (1u64 << (self.address_size * 8)));
        let bytes = self.u64(n);
        match self.endian {
            Endianness::Little => buf.extend_from_slice(&bytes[..self.address_size as usize]),
            Endianness::Big => buf.extend_from_slice(&bytes[8 - self.address_size as usize..]),
        }
    }
}

/// LLVM 地址空间与 DWARF 地址类别分别属于目标契约。
/// 写入器要求每个公开的非默认地址空间都有显式映射。
pub(crate) struct DwarfAddressSpaces {
    pub default: u32,
    pub classes: HashMap<u32, u64>,
}

#[cfg(test)]
pub(super) const TEST_TARGET: DwarfTarget = DwarfTarget {
    address_size: 8,
    endian: Endianness::Little,
    frame_register: Some(6),
};

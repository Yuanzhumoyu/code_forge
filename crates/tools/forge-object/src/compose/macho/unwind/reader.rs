//! 仅解释展开记录的目录与地址载体；CFI 指令和目标寄存器编号原样交付。
use super::super::error;
use forge_ir::IrError;
use object::Endianness;

pub(super) struct Reader<'a> {
    pub data: &'a [u8],
    pub offset: usize,
    pub end: usize,
    pub endian: Endianness,
    pub address_size: usize,
}

impl Reader<'_> {
    pub fn integer(&mut self, width: usize) -> Result<u64, IrError> {
        let end = self
            .offset
            .checked_add(width)
            .ok_or_else(|| error("unwind field overflow"))?;
        let bytes = self
            .data
            .get(self.offset..end)
            .filter(|_| end <= self.end)
            .ok_or_else(|| error("truncated Mach-O unwind field"))?;
        let mut value = 0;
        for (index, &byte) in bytes.iter().enumerate() {
            let shift = if self.endian == Endianness::Little {
                index
            } else {
                width - index - 1
            };
            value |= u64::from(byte) << (shift * 8);
        }
        self.offset = end;
        Ok(value)
    }

    pub fn byte(&mut self) -> Result<u8, IrError> {
        Ok(self.integer(1)? as u8)
    }

    pub fn leb(&mut self) -> Result<u64, IrError> {
        let mut value = 0;
        for shift in (0..70).step_by(7) {
            let byte = self.byte()?;
            if shift == 63 && byte & 0x7e != 0 {
                return Err(error("unwind LEB128 overflow"));
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(error("unterminated unwind LEB128"))
    }

    pub fn skip_signed_leb(&mut self) -> Result<(), IrError> {
        self.signed_leb().map(|_| ())
    }

    pub fn signed_leb(&mut self) -> Result<i64, IrError> {
        let mut value = 0i128;
        for index in 0..10 {
            let byte = self.byte()?;
            if index == 9 && !matches!(byte & 0x7f, 0 | 0x7f) {
                return Err(error("unwind signed LEB128 overflow"));
            }
            value |= i128::from(byte & 0x7f) << (7 * index);
            if byte & 0x80 == 0 {
                if byte & 0x40 != 0 {
                    value |= !0i128 << (7 * (index + 1));
                }
                return i64::try_from(value).map_err(|_| error("unwind signed LEB128 overflow"));
            }
        }
        Err(error("unterminated unwind signed LEB128"))
    }

    pub fn string(&mut self) -> Result<Vec<u8>, IrError> {
        let mut bytes = Vec::new();
        loop {
            let byte = self.byte()?;
            if byte == 0 {
                return Ok(bytes);
            }
            bytes.push(byte);
        }
    }

    pub fn augmentation_end(&mut self) -> Result<usize, IrError> {
        let length = usize::try_from(self.leb()?).map_err(error)?;
        self.offset
            .checked_add(length)
            .filter(|&end| end <= self.end)
            .ok_or_else(|| error("truncated unwind augmentation"))
    }

    pub fn encoding(&mut self) -> Result<Encoding, IrError> {
        Encoding::new(self.byte()?, self.address_size)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Encoding {
    pub width: usize,
    pub signed: bool,
    pub pcrel: bool,
}

impl Encoding {
    pub fn new(value: u8, address_size: usize) -> Result<Self, IrError> {
        // 间接位表示目标是指针槽，组合阶段只重定位槽地址，不读取宿主内存。
        let width = match value & 0xf {
            0 => address_size,
            2 | 10 => 2,
            3 | 11 => 4,
            4 | 12 => 8,
            _ => return Err(error("unsupported variable-width unwind pointer encoding")),
        };
        if !matches!(value & 0x70, 0 | 0x10) {
            return Err(error("unsupported unwind relative base encoding"));
        }
        Ok(Self {
            width,
            signed: value & 0xf >= 8,
            pcrel: value & 0x70 == 0x10,
        })
    }

    pub fn value(self, reader: &mut Reader<'_>) -> Result<i128, IrError> {
        let value = i128::from(reader.integer(self.width)?);
        // Darwin 的 pcrel|absptr 也以地址宽度保存负位移，必须按补码解释。
        Ok(if self.signed || self.pcrel {
            (value << (128 - self.width * 8)) >> (128 - self.width * 8)
        } else {
            value
        })
    }
}

pub(super) fn put(data: &mut [u8], offset: usize, width: usize, value: i128, endian: Endianness) {
    let bytes = if endian == Endianness::Little {
        value.to_le_bytes()
    } else {
        value.to_be_bytes()
    };
    data[offset..offset + width].copy_from_slice(if endian == Endianness::Little {
        &bytes[..width]
    } else {
        &bytes[16 - width..]
    });
}

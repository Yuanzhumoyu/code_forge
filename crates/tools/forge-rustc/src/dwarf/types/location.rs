//! 原对象地址与 metadata 取值位置都从同一实际存储对象解析。
//! 不定长类型的动态属性必须按变量实例展开，不能按类型展示名全局复用。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ByteOrder {
    Little,
    Big,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExpressionEncoding {
    pub address_bytes: u8,
    pub byte_order: ByteOrder,
    pub has_frame_base: bool,
}

impl ExpressionEncoding {
    fn bits(self) -> Result<u32, String> {
        let bits = u32::from(self.address_bytes) * u8::BITS;
        if bits == 0 || bits > u64::BITS {
            return Err("DWARF expression address exceeds its value carrier".into());
        }
        Ok(bits)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageLocation {
    Object(u32),
    Frame { offset: i64, align: u64 },
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScalarSlot {
    pub offset: u64,
    pub bytes: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectAddress {
    Direct { offset: u64 },
    Indirect(ScalarSlot),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DebugLocation {
    pub storage: StorageLocation,
    pub storage_bytes: u64,
    pub object: ObjectAddress,
    pub metadata: Option<ScalarSlot>,
}

impl DebugLocation {
    /// 回查表由单个函数提供；相同对象编号不会跨函数解析。
    pub fn resolve(&mut self, slots: &std::collections::HashMap<u32, (i64, u64)>) {
        if let StorageLocation::Object(id) = self.storage {
            self.storage = slots
                .get(&id)
                .map_or(StorageLocation::Unavailable, |&(offset, align)| {
                    StorageLocation::Frame { offset, align }
                });
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if let StorageLocation::Frame { align, .. } = self.storage {
            if !align.is_power_of_two() {
                return Err("debug storage alignment is invalid".into());
            }
        }
        let range = |slot: ScalarSlot| -> Result<(u64, u64), String> {
            let end = slot
                .offset
                .checked_add(u64::from(slot.bytes))
                .filter(|end| *end <= self.storage_bytes);
            if slot.bytes == 0 || end.is_none() {
                return Err("debug scalar slot exceeds its actual storage".into());
            }
            Ok((slot.offset, end.expect("validated storage end")))
        };
        let data = match self.object {
            ObjectAddress::Indirect(slot) => Some(range(slot)?),
            ObjectAddress::Direct { offset } => {
                if offset > self.storage_bytes {
                    return Err("debug object offset exceeds storage".into());
                }
                None
            }
        };
        if let Some(slot) = self.metadata {
            let meta = range(slot)?;
            if data.is_some_and(|data| data.0 < meta.1 && meta.0 < data.1) {
                return Err("debug data and metadata slots overlap".into());
            }
        }
        Ok(())
    }

    pub(crate) fn frame_expression(
        &self,
        encoding: ExpressionEncoding,
    ) -> Result<Option<Vec<u8>>, String> {
        encoding.bits()?;
        self.validate()?;
        let StorageLocation::Frame { offset, align } = self.storage else {
            return Ok(None);
        };
        if !encoding.has_frame_base {
            return Ok(None);
        }
        let mut result = vec![0x91]; // DW_OP_fbreg
        sleb(&mut result, offset);
        if align > 1 {
            constant(&mut result, align - 1);
            result.push(0x22); // DW_OP_plus
            // 无符号掩码在 CU 地址宽度内，不把 u64 对齐截成宿主 i64。
            let bits = encoding.bits()?;
            let max = u64::MAX >> (u64::BITS - bits);
            if align > max {
                return Err("debug storage alignment exceeds address width".into());
            }
            constant(&mut result, max & !(align - 1));
            result.push(0x1a); // DW_OP_and
        }
        Ok(Some(result))
    }
}

fn uleb(bytes: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        bytes.push(byte | if value == 0 { 0 } else { 0x80 });
        if value == 0 {
            return;
        }
    }
}

fn sleb(bytes: &mut Vec<u8>, mut value: i64) {
    loop {
        let byte = (value as u8) & 0x7f;
        value >>= 7;
        let last = (value == 0 && byte & 0x40 == 0) || (value == -1 && byte & 0x40 != 0);
        bytes.push(byte | if last { 0 } else { 0x80 });
        if last {
            return;
        }
    }
}

fn constant(bytes: &mut Vec<u8>, value: u64) {
    bytes.push(0x10); // DW_OP_constu
    uleb(bytes, value);
}

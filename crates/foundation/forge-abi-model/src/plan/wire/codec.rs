//! 帧大小与解码分配分别计费；短帧内的大计数不能诱发不受限的 Vec 分配。

/// 单次计划编解码预算；这是传输资源策略，与目标地址宽度无关。
#[derive(Clone, Copy, Debug)]
pub struct PlanCodecLimits {
    pub max_frame_bytes: usize,
    /// 解码累计申请的容器有效容量（不含分配器自身开销和固定栈对象）。
    /// 按接收进程的元素大小计费，发送方不能用自己的指针大小低估该预算。
    pub max_allocation_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanCodecError {
    Version,
    Truncated,
    Trailing,
    Tag,
    Value,
    Utf8,
    IntegerRange,
    FrameLimit,
    AllocationLimit,
}
impl std::fmt::Display for PlanCodecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Version => "ABI plan format version mismatch",
            Self::Truncated => "truncated ABI plan",
            Self::Trailing => "trailing ABI plan bytes",
            Self::Tag => "unknown ABI plan tag",
            Self::Value => "invalid ABI plan value",
            Self::Utf8 => "invalid ABI plan UTF-8",
            Self::IntegerRange => "ABI plan integer out of range",
            Self::FrameLimit => "ABI plan frame budget exceeded",
            Self::AllocationLimit => "ABI plan allocation budget exceeded",
        })
    }
}
impl std::error::Error for PlanCodecError {}

pub(super) trait Wire: Sized {
    const MIN: usize;
    fn write(&self, out: &mut Encode) -> Result<(), PlanCodecError>;
    fn read(input: &mut Decode<'_>) -> Result<Self, PlanCodecError>;
}

pub(super) struct Encode {
    bytes: Vec<u8>,
    limit: usize,
}
impl Encode {
    pub fn new(limits: PlanCodecLimits) -> Self {
        Self {
            bytes: vec![],
            limit: limits.max_frame_bytes,
        }
    }
    pub fn bytes(&mut self, bytes: &[u8]) -> Result<(), PlanCodecError> {
        let end = self
            .bytes
            .len()
            .checked_add(bytes.len())
            .ok_or(PlanCodecError::FrameLimit)?;
        if end > self.limit {
            return Err(PlanCodecError::FrameLimit);
        }
        // 几何扩容避免逐字段重新分配；请求的有效容量仍不超过帧预算。
        if end > self.bytes.capacity() {
            let capacity = self
                .bytes
                .capacity()
                .saturating_mul(2)
                .max(end)
                .min(self.limit);
            self.bytes
                .try_reserve_exact(capacity - self.bytes.len())
                .map_err(|_| PlanCodecError::AllocationLimit)?;
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
    pub fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

pub(super) struct Decode<'a> {
    bytes: &'a [u8],
    remaining_allocation: usize,
}
impl<'a> Decode<'a> {
    pub fn new(bytes: &'a [u8], limits: PlanCodecLimits) -> Result<Self, PlanCodecError> {
        if bytes.len() > limits.max_frame_bytes {
            return Err(PlanCodecError::FrameLimit);
        }
        Ok(Self {
            bytes,
            remaining_allocation: limits.max_allocation_bytes,
        })
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], PlanCodecError> {
        let value = self.bytes.get(..n).ok_or(PlanCodecError::Truncated)?;
        self.bytes = &self.bytes[n..];
        Ok(value)
    }
    fn allocate(&mut self, bytes: usize) -> Result<(), PlanCodecError> {
        self.remaining_allocation = self
            .remaining_allocation
            .checked_sub(bytes)
            .ok_or(PlanCodecError::AllocationLimit)?;
        Ok(())
    }
    pub fn finish(self) -> Result<(), PlanCodecError> {
        if self.bytes.is_empty() {
            Ok(())
        } else {
            Err(PlanCodecError::Trailing)
        }
    }
}

macro_rules! integer {
    ($($ty:ty),* $(,)?) => { $(
        impl Wire for $ty {
            const MIN: usize = std::mem::size_of::<Self>();
            fn write(&self, out: &mut Encode) -> Result<(), PlanCodecError> {
                out.bytes(&self.to_le_bytes())
            }
            fn read(input: &mut Decode<'_>) -> Result<Self, PlanCodecError> {
                let mut bytes = [0; <Self as Wire>::MIN];
                bytes.copy_from_slice(input.take(<Self as Wire>::MIN)?);
                Ok(Self::from_le_bytes(bytes))
            }
        }
    )* };
}
integer!(u8, u16, u32, u64, i32);

// usize 只用于本进程索引；线格式固定 u64，窄宿主显式拒绝不能表示的索引。
impl Wire for usize {
    const MIN: usize = 8;
    fn write(&self, out: &mut Encode) -> Result<(), PlanCodecError> {
        u64::try_from(*self)
            .map_err(|_| PlanCodecError::IntegerRange)?
            .write(out)
    }
    fn read(input: &mut Decode<'_>) -> Result<Self, PlanCodecError> {
        Self::try_from(u64::read(input)?).map_err(|_| PlanCodecError::IntegerRange)
    }
}
impl Wire for bool {
    const MIN: usize = 1;
    fn write(&self, out: &mut Encode) -> Result<(), PlanCodecError> {
        u8::from(*self).write(out)
    }
    fn read(input: &mut Decode<'_>) -> Result<Self, PlanCodecError> {
        match u8::read(input)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(PlanCodecError::Tag),
        }
    }
}
impl<T: Wire> Wire for Option<T> {
    const MIN: usize = 1;
    fn write(&self, out: &mut Encode) -> Result<(), PlanCodecError> {
        self.is_some().write(out)?;
        if let Some(value) = self {
            value.write(out)?;
        }
        Ok(())
    }
    fn read(input: &mut Decode<'_>) -> Result<Self, PlanCodecError> {
        if bool::read(input)? {
            Ok(Some(T::read(input)?))
        } else {
            Ok(None)
        }
    }
}
impl<T: Wire> Wire for Vec<T> {
    const MIN: usize = 4;
    fn write(&self, out: &mut Encode) -> Result<(), PlanCodecError> {
        u32::try_from(self.len())
            .map_err(|_| PlanCodecError::IntegerRange)?
            .write(out)?;
        for value in self {
            value.write(out)?;
        }
        Ok(())
    }
    fn read(input: &mut Decode<'_>) -> Result<Self, PlanCodecError> {
        let count = usize::try_from(u32::read(input)?).map_err(|_| PlanCodecError::IntegerRange)?;
        if count > input.bytes.len() / T::MIN.max(1) {
            return Err(PlanCodecError::Truncated);
        }
        input.allocate(
            count
                .checked_mul(std::mem::size_of::<T>())
                .ok_or(PlanCodecError::AllocationLimit)?,
        )?;
        let mut values = Vec::new();
        values
            .try_reserve_exact(count)
            .map_err(|_| PlanCodecError::AllocationLimit)?;
        for _ in 0..count {
            values.push(T::read(input)?);
        }
        Ok(values)
    }
}
impl Wire for String {
    const MIN: usize = 4;
    fn write(&self, out: &mut Encode) -> Result<(), PlanCodecError> {
        u32::try_from(self.len())
            .map_err(|_| PlanCodecError::IntegerRange)?
            .write(out)?;
        out.bytes(self.as_bytes())
    }
    fn read(input: &mut Decode<'_>) -> Result<Self, PlanCodecError> {
        Self::from_utf8(Vec::<u8>::read(input)?).map_err(|_| PlanCodecError::Utf8)
    }
}

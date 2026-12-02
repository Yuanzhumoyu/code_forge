//! 静态栈对象的规范描述。对齐是分配要求，不是 load/store 的可选提示。
use crate::{Immediate, TypeId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllocaInfo {
    pub element: TypeId,
    pub count: u64,
    /// 0 表示使用目标元素类型的自然对齐；正值必须为二的幂。
    pub align: u32,
    pub address_space: u32,
}

impl AllocaInfo {
    /// 唯一形态为 [Type, count, align, address_space]；旧的缺字段形态直接拒绝。
    pub fn decode(immediates: &[Immediate]) -> Result<Self, &'static str> {
        let [
            Immediate::Type(element),
            Immediate::Uint(count),
            Immediate::Uint(align),
            Immediate::Uint(space),
        ] = immediates
        else {
            return Err("alloca requires element type, count, alignment and address space");
        };
        let align = u32::try_from(*align).map_err(|_| "alloca alignment exceeds u32")?;
        if align != 0 && !align.is_power_of_two() {
            return Err("alloca alignment must be zero or a power of two");
        }
        let address_space =
            u32::try_from(*space).map_err(|_| "alloca address space exceeds u32")?;
        Ok(Self {
            element: *element,
            count: *count,
            align,
            address_space,
        })
    }

    pub fn immediates(self) -> [Immediate; 4] {
        [
            Immediate::Type(self.element),
            Immediate::Uint(self.count),
            Immediate::Uint(u64::from(self.align)),
            Immediate::Uint(u64::from(self.address_space)),
        ]
    }
}

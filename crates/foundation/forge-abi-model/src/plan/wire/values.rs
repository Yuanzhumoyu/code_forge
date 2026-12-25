//! 标签只表示模型变体，不编码后端名称。所有宽度均来自字段，独立保留。
use super::*;
use forge_ir::RegClass;

// 模式同时服务编码和解码；显式标签固定线格式，不依赖 Rust enum 的布局或序号。
macro_rules! variants {
    ($ty:ty { $($tag:literal => $owner:ident :: $variant:ident $( { $($field:ident : $ft:ty),* $(,)? } )?),* $(,)? }) => {
        impl Wire for $ty {
            const MIN: usize = 1;
            fn write(&self, out: &mut Encode) -> Result<(), PlanCodecError> {
                match self {
                    $($owner::$variant $( { $($field),* } )? => {
                        let tag: u8 = $tag;
                        tag.write(out)?;
                        $($($field.write(out)?;)*)?
                    }),*
                }
                Ok(())
            }
            fn read(input: &mut Decode<'_>) -> Result<Self, PlanCodecError> {
                match u8::read(input)? {
                    $($tag => Ok($owner::$variant $( { $($field: <$ft as Wire>::read(input)?),* } )?),)*
                    _ => Err(PlanCodecError::Tag),
                }
            }
        }
    };
}
variants!(Placement {
    0 => Placement::Reg { reg: RegRef, ext: Extension, purpose: Purpose },
    1 => Placement::RegPair { lo: RegRef, hi: RegRef },
    2 => Placement::RegGroup { regs: Vec<RegRef> },
    3 => Placement::RegStack { regs: Vec<RegRef>, split: u32, offset: i32, size: u32, align: u32 },
    4 => Placement::Stack { offset: i32, size: u32, align: u32 },
    5 => Placement::StackByVal { offset: i32, size: u32, align: u32 },
    6 => Placement::Indirect { pointer: PointerLoc, copy_offset: Option<u32> },
    7 => Placement::Ignore,
});
variants!(RetLoc {
    0 => RetLoc::Reg { reg: RegRef },
    1 => RetLoc::RegPair { lo: RegRef, hi: RegRef },
    2 => RetLoc::RegGroup { regs: Vec<RegRef> },
    3 => RetLoc::Indirect { size: u32, align: u32 },
    4 => RetLoc::Void,
});
variants!(VaArgPassing {
    0 => VaArgPassing::Inline,
    1 => VaArgPassing::Indirect,
    2 => VaArgPassing::IndirectAbove { bytes: u32 },
    3 => VaArgPassing::IndirectNonWord { max_bytes: u32 },
});
variants!(VaArgAlign {
    0 => VaArgAlign::Slot,
    1 => VaArgAlign::Natural,
    2 => VaArgAlign::Capped { max: u32 },
});
variants!(SlotPlacement {
    0 => SlotPlacement::Start,
    1 => SlotPlacement::LeastSignificant,
});
variants!(VaAggregateArgRule {
    0 => VaAggregateArgRule::Linear { rule: VaArgRule },
    1 => VaAggregateArgRule::Eightbyte,
    2 => VaAggregateArgRule::Homogeneous { max_members: u32, vector_bytes: Vec<u32>, placement: SlotPlacement, indirect_above: u32 },
    3 => VaAggregateArgRule::LinearWithInlineHomogeneous { max_members: u32, vector_bytes: Vec<u32>, rule: VaArgRule },
});
variants!(Carrier {
    0 => Carrier::Integer { bits: u32 },
    1 => Carrier::Float { format: forge_ir::ir::types::FloatFmt },
    2 => Carrier::Vector { bits: u32 },
});

impl Wire for PointerLoc {
    const MIN: usize = 1;
    fn write(&self, out: &mut Encode) -> Result<(), PlanCodecError> {
        match self {
            Self::Reg(reg) => {
                0u8.write(out)?;
                reg.write(out)
            }
            Self::Stack {
                offset,
                size,
                align,
            } => {
                1u8.write(out)?;
                offset.write(out)?;
                size.write(out)?;
                align.write(out)
            }
        }
    }
    fn read(input: &mut Decode<'_>) -> Result<Self, PlanCodecError> {
        match u8::read(input)? {
            0 => Ok(Self::Reg(RegRef::read(input)?)),
            1 => Ok(Self::Stack {
                offset: i32::read(input)?,
                size: u32::read(input)?,
                align: u32::read(input)?,
            }),
            _ => Err(PlanCodecError::Tag),
        }
    }
}
impl Wire for RegClass {
    const MIN: usize = 3;
    fn write(&self, out: &mut Encode) -> Result<(), PlanCodecError> {
        let (tag, bits) = match self {
            Self::GPR(bits) => (0u8, bits),
            Self::FPR(bits) => (1, bits),
            Self::VEC(bits) => (2, bits),
            Self::KReg(bits) => (3, bits),
            Self::Custom { id, bits } => {
                4u8.write(out)?;
                bits.write(out)?;
                return id.write(out);
            }
        };
        tag.write(out)?;
        bits.write(out)
    }
    fn read(input: &mut Decode<'_>) -> Result<Self, PlanCodecError> {
        let tag = u8::read(input)?;
        let bits = u16::read(input)?;
        match tag {
            0 => Ok(Self::GPR(bits)),
            1 => Ok(Self::FPR(bits)),
            2 => Ok(Self::VEC(bits)),
            3 => Ok(Self::KReg(bits)),
            4 => Ok(Self::Custom {
                id: u16::read(input)?,
                bits,
            }),
            _ => Err(PlanCodecError::Tag),
        }
    }
}
impl Wire for forge_ir::ir::types::FloatFmt {
    const MIN: usize = 3;
    fn write(&self, out: &mut Encode) -> Result<(), PlanCodecError> {
        let Self {
            exp_bits,
            mant_bits,
        } = self;
        if self.checked_total_bits().is_none() {
            return Err(PlanCodecError::Value);
        }
        exp_bits.write(out)?;
        mant_bits.write(out)
    }
    fn read(input: &mut Decode<'_>) -> Result<Self, PlanCodecError> {
        let format = Self {
            exp_bits: u8::read(input)?,
            mant_bits: u16::read(input)?,
        };
        if format.checked_total_bits().is_none() {
            return Err(PlanCodecError::Value);
        }
        Ok(format)
    }
}
impl Wire for crate::AbiRevision {
    const MIN: usize = 4;
    fn write(&self, out: &mut Encode) -> Result<(), PlanCodecError> {
        let bytes = self.as_str().as_bytes();
        u32::try_from(bytes.len())
            .map_err(|_| PlanCodecError::IntegerRange)?
            .write(out)?;
        out.bytes(bytes)
    }
    fn read(input: &mut Decode<'_>) -> Result<Self, PlanCodecError> {
        Self::new(String::read(input)?).map_err(|_| PlanCodecError::Value)
    }
}

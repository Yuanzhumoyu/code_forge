//! 同一目标动态布局表达式供类型校验和 DWARF 属性编码消费。
//! 所有中间值检查实际表达容量，metadata 缺失或溢出都不是零值。

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutExpr {
    Constant(u64),
    Metadata,
    Read {
        base: Box<Self>,
        offset: u64,
        bytes: u8,
    },
    Add(Box<Self>, Box<Self>),
    Mul(Box<Self>, Box<Self>),
    Min(Box<Self>, Box<Self>),
    Max(Box<Self>, Box<Self>),
    AlignUp(Box<Self>, Box<Self>),
}

pub struct ValueInputs<'a> {
    pub metadata: Option<u64>,
    pub value_bits: u32,
    /// 读取器负责实例地址所属内存；返回值已按目标端序解释。
    pub read: &'a mut dyn FnMut(u64, u8) -> Result<u64, String>,
}

impl LayoutExpr {
    pub fn evaluate(&self, values: &mut ValueInputs<'_>) -> Result<u64, String> {
        if values.value_bits == 0 || values.value_bits > u64::BITS {
            return Err("debug value width exceeds its expression carrier".into());
        }
        let max = u64::MAX >> (u64::BITS - values.value_bits);
        // 显式工作栈避免类型递归深度变成宿主栈深度。
        let mut work = vec![(self, false)];
        let mut stack = Vec::<u64>::new();
        while let Some((expr, exit)) = work.pop() {
            if !exit {
                work.push((expr, true));
                match expr {
                    Self::Read { base, .. } => work.push((base, false)),
                    Self::Add(a, b)
                    | Self::Mul(a, b)
                    | Self::Min(a, b)
                    | Self::Max(a, b)
                    | Self::AlignUp(a, b) => {
                        work.push((b, false));
                        work.push((a, false));
                    }
                    _ => {}
                }
                continue;
            }
            let value = match expr {
                Self::Constant(value) => *value,
                Self::Metadata => values
                    .metadata
                    .ok_or("dynamic debug value lacks metadata")?,
                Self::Read { offset, bytes, .. } => {
                    if *bytes == 0 || u32::from(*bytes) * u8::BITS > values.value_bits {
                        return Err("debug read width exceeds the expression carrier".into());
                    }
                    let base = stack.pop().ok_or("debug expression lacks read base")?;
                    let address = base
                        .checked_add(*offset)
                        .filter(|value| *value <= max)
                        .ok_or("debug metadata address overflows")?;
                    let value = (values.read)(address, *bytes)?;
                    let read_max = u64::MAX >> (u64::BITS - u32::from(*bytes) * u8::BITS);
                    if value > read_max {
                        return Err("debug reader exceeds requested width".into());
                    }
                    value
                }
                _ => {
                    let b = stack.pop().ok_or("debug expression lacks second operand")?;
                    let a = stack.pop().ok_or("debug expression lacks first operand")?;
                    match expr {
                        Self::Add(..) => a.checked_add(b).ok_or("debug size addition overflows")?,
                        Self::Mul(..) => a
                            .checked_mul(b)
                            .ok_or("debug size multiplication overflows")?,
                        Self::Min(..) => a.min(b),
                        Self::Max(..) => a.max(b),
                        Self::AlignUp(..) => {
                            if !b.is_power_of_two() {
                                return Err("debug alignment is invalid".into());
                            }
                            a.checked_add(b - 1)
                                .map(|sum| sum & !(b - 1))
                                .ok_or("debug aligned size overflows")?
                        }
                        _ => return Err("debug expression operand mismatch".into()),
                    }
                }
            };
            if value > max {
                return Err("debug expression exceeds target value width".into());
            }
            stack.push(value);
        }
        if stack.len() != 1 {
            return Err("debug expression has an invalid result stack".into());
        }
        Ok(stack[0])
    }
}

//! 链接期数据表达式：每个节点保留位宽，算术不经过宿主 usize/i64。
//! 名称在所属模块作用域解析；这里不持有地址，也不依赖文本解析器或具体后端。
use crate::util::big::Big;
use crate::{Endianness, ImmStr, IrError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataRelocation {
    /// 目标对象内的字节偏移；向量按访问大小、数组按分配步长定位。
    pub offset: u64,
    pub value: DataExpression,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataExpression {
    pub bits: u32,
    pub kind: DataExpressionKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataExpressionKind {
    Integer(Big),
    Symbol {
        name: ImmStr,
        addr_space: u32,
    },
    Resize {
        value: Box<DataExpression>,
        signed: bool,
    },
    Binary {
        op: DataBinaryOp,
        lhs: Box<DataExpression>,
        rhs: Box<DataExpression>,
    },
    /// 未实现的语义保留原因；任何执行出口必须拒绝，不能使用初值中的零占位。
    Unsupported(ImmStr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DataBinaryOp {
    Add,
    Sub,
    Mul,
    And,
    Or,
    Xor,
    Shl,
    LShr,
    AShr,
    UDiv,
    SDiv,
    URem,
    SRem,
}

impl DataExpression {
    pub fn integer(bits: u32, value: impl Into<Big>) -> Self {
        Self {
            bits,
            kind: DataExpressionKind::Integer(value.into()),
        }
    }

    /// 在任何地址解析或求值前校验结构。递归深度是资源边界，与目标架构无关。
    pub fn validate(&self) -> Result<(), IrError> {
        self.validate_at(0, true)
    }

    /// 存储／传输允许携带未实现语义，但不能携带畸形树。执行前另用 validate。
    pub fn validate_structure(&self) -> Result<(), IrError> {
        self.validate_at(0, false)
    }

    fn validate_at(&self, depth: usize, executable: bool) -> Result<(), IrError> {
        if depth >= 256 || self.bits == 0 {
            return Err(error("invalid data expression depth or zero width"));
        }
        match &self.kind {
            DataExpressionKind::Integer(value) if value.is_float() => {
                Err(error("data expression needs integer bits"))
            }
            DataExpressionKind::Integer(_) => Ok(()),
            DataExpressionKind::Symbol { name, .. } if name.is_empty() => {
                Err(error("empty data symbol"))
            }
            DataExpressionKind::Symbol { .. } => Ok(()),
            DataExpressionKind::Resize { value, .. } => value.validate_at(depth + 1, executable),
            DataExpressionKind::Binary { lhs, rhs, .. } => {
                if lhs.bits != self.bits || rhs.bits != self.bits {
                    return Err(error("data binary expression width mismatch"));
                }
                lhs.validate_at(depth + 1, executable)?;
                rhs.validate_at(depth + 1, executable)
            }
            DataExpressionKind::Unsupported(reason) => {
                if executable {
                    Err(IrError::capability("ABI_DATA_EXPRESSION_PROVIDER", reason))
                } else {
                    Ok(())
                }
            }
        }
    }

    /// resolver 返回数学地址；地址必须符合该节点的指针宽度，禁止静默截断。
    pub fn evaluate(
        &self,
        resolve: &impl Fn(&str, u32) -> Result<Big, IrError>,
    ) -> Result<Big, IrError> {
        self.validate()?;
        self.eval(resolve)
    }

    fn eval(&self, resolve: &impl Fn(&str, u32) -> Result<Big, IrError>) -> Result<Big, IrError> {
        let result = match &self.kind {
            DataExpressionKind::Integer(value) => value.clone(),
            DataExpressionKind::Symbol { name, addr_space } => {
                let address = resolve(name, *addr_space)?;
                if address.is_float()
                    || address.is_neg()
                    || address.cmp(&address.truncate_to_bits(self.bits))
                        != std::cmp::Ordering::Equal
                {
                    return Err(error("data symbol address exceeds target pointer width"));
                }
                address
            }
            DataExpressionKind::Resize { value, signed } => {
                let bits = value.eval(resolve)?;
                if *signed {
                    bits.truncate_to_bits_signed(value.bits)
                } else {
                    bits
                }
            }
            DataExpressionKind::Binary { op, lhs, rhs } => {
                let lhs = lhs.eval(resolve)?;
                let rhs = rhs.eval(resolve)?;
                match op {
                    DataBinaryOp::Add => lhs + rhs,
                    DataBinaryOp::Sub => lhs - rhs,
                    DataBinaryOp::Mul => lhs * rhs,
                    DataBinaryOp::And => lhs & rhs,
                    DataBinaryOp::Or => lhs | rhs,
                    DataBinaryOp::Xor => lhs ^ rhs,
                    DataBinaryOp::UDiv
                    | DataBinaryOp::SDiv
                    | DataBinaryOp::URem
                    | DataBinaryOp::SRem => {
                        // 与 IR 的全定义整数语义一致：零除商全一，余数为原值；
                        // MIN/-1 在任意精度求值后按节点位宽回绕。
                        let rem = matches!(op, DataBinaryOp::URem | DataBinaryOp::SRem);
                        if rhs.is_zero() {
                            if rem { lhs } else { Big::from(-1) }
                        } else {
                            let (lhs, rhs) =
                                if matches!(op, DataBinaryOp::SDiv | DataBinaryOp::SRem) {
                                    (
                                        lhs.truncate_to_bits_signed(self.bits),
                                        rhs.truncate_to_bits_signed(self.bits),
                                    )
                                } else {
                                    (lhs, rhs)
                                };
                            if rem {
                                lhs.srem(&rhs)?
                            } else {
                                lhs.sdiv(&rhs)?
                            }
                        }
                    }
                    DataBinaryOp::Shl | DataBinaryOp::LShr | DataBinaryOp::AShr => {
                        // 先比较完整无符号计数；超宽计数饱和到值位宽，不能
                        // 先转宿主整数后把高位截掉，或沿用硬件的模位宽行为。
                        let shift = rhs
                            .try_to_u64()
                            .unwrap_or(u64::MAX)
                            .min(u64::from(self.bits));
                        let shift = usize::try_from(shift)
                            .map_err(|_| error("shift exceeds host capacity"))?;
                        match op {
                            DataBinaryOp::Shl => lhs << shift,
                            DataBinaryOp::LShr => lhs >> shift,
                            _ => lhs.truncate_to_bits_signed(self.bits) >> shift,
                        }
                    }
                }
            }
            DataExpressionKind::Unsupported(reason) => {
                return Err(IrError::capability("ABI_DATA_EXPRESSION_PROVIDER", reason));
            }
        };
        Ok(result.truncate_to_bits(self.bits))
    }
}

impl DataRelocation {
    /// 不查询任何符号即可检查字段范围和重叠。按偏移排序，避免大型指针表的平方扫描。
    pub fn validate_all(relocations: &[Self], size: u64) -> Result<(), IrError> {
        let mut ranges = Vec::with_capacity(relocations.len());
        for relocation in relocations {
            relocation.value.validate()?;
            let end = relocation
                .offset
                .checked_add(u64::from(relocation.value.bits.div_ceil(8)))
                .filter(|&end| end <= size)
                .ok_or_else(|| error("data relocation exceeds object"))?;
            ranges.push((relocation.offset, end));
        }
        ranges.sort_unstable();
        if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
            return Err(error("overlapping data relocations"));
        }
        Ok(())
    }

    /// 只在全部表达式成功求值后写入。端序作用于每个字段，不反转整个聚合对象。
    pub fn apply_all(
        relocations: &[Self],
        bytes: &mut [u8],
        endian: Endianness,
        resolve: impl Fn(&str, u32) -> Result<Big, IrError>,
    ) -> Result<(), IrError> {
        Self::validate_all(relocations, bytes.len() as u64)?;
        let mut fields = Vec::new();
        for relocation in relocations {
            let start = usize::try_from(relocation.offset)
                .map_err(|_| error("data relocation offset exceeds host capacity"))?;
            let size = usize::try_from(relocation.value.bits.div_ceil(8))
                .map_err(|_| error("data field exceeds host capacity"))?;
            let end = start
                .checked_add(size)
                .filter(|&end| end <= bytes.len())
                .ok_or_else(|| error("data relocation exceeds object"))?;
            debug_assert!(end <= bytes.len());
            let Big::Unsigned(value) = relocation.value.evaluate(&resolve)? else {
                unreachable!()
            };
            let raw = value.to_le_bytes();
            let mut data = vec![0; size];
            let n = size.min(raw.len());
            data[..n].copy_from_slice(&raw[..n]);
            if endian == Endianness::Big {
                data.reverse();
            }
            fields.push((start, data));
        }
        for (start, data) in fields {
            bytes[start..start + data.len()].copy_from_slice(&data);
        }
        Ok(())
    }
}

fn error(message: &str) -> IrError {
    IrError::Semantic(message.into())
}

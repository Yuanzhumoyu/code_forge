//! Compile-time constant value type shared across optimization passes.
//!
//! `ConstValue` represents a value known at compile time, used by:
//! - `scalar::const_fold` — constant folding
//! - `scalar::sccp` — sparse conditional constant propagation
//! - `ipa::func_specialize` — function specialization

use forge_ir::Big;
use forge_ir::TypeId;
use forge_ir::{ConstId, ConstantPool, Opcode};

/// A compile-time known value.
///
/// Preserves type information for correct truncation, extension, and bit-width
/// handling. For example `Int(0xFF, I8)` and `Int(0xFF, I32)` are different constants.
#[derive(Clone, Debug, PartialEq)]
pub enum ConstValue {
    /// Integer value (arbitrary precision) + type.
    Int(Big, TypeId),
    /// Floating-point value (arbitrary precision) + type.
    Float(Big, TypeId),
    /// Boolean value (result of integer comparison).
    Bool(bool),
}

impl ConstValue {
    /// 从 IR 常量读取带类型的数值。浮点 Bits 是 IEEE 位模式，不能调用
    /// as_big 把它解释成整数；无法表示的 NaN 保守留在原 IR 中。
    pub(crate) fn decode(
        pool: &ConstantPool,
        id: ConstId,
        opcode: Opcode,
        ty: TypeId,
    ) -> Option<Self> {
        match opcode {
            Opcode::Iconst => Some(Self::Int(pool.as_big(id)?, ty)),
            Opcode::Fconst => {
                let fmt = ty.try_float_format()?;
                let bits = pool.bits(id)?;
                if bits.width != fmt.total_bits() {
                    return None;
                }
                Some(Self::Float(Big::from_float_bits(bits.bits, fmt)?, ty))
            }
            _ => None,
        }
    }

    /// 每条浮点指令结束即形成一次目标精度舍入边界；已知值表、SCCP lattice
    /// 和 GVN 必须传播此值，而不是尚未舍入的高精度中间结果。
    pub(crate) fn rounded(self) -> Option<Self> {
        match self {
            Self::Float(value, ty) => {
                let fmt = ty.try_float_format()?;
                let bits = value.to_float_bits(fmt)?;
                Some(Self::Float(Big::from_float_bits(bits, fmt)?, ty))
            }
            other => Some(other),
        }
    }

    /// 所有 pass 共用常量写回契约：浮点写 Bits 并使用 Fconst，整数／布尔
    /// 写 Iconst。类型仍由原 SSA 结果决定，不从第一个输入的类型反推。
    pub(crate) fn encode(&self, pool: &mut ConstantPool) -> Option<(Opcode, ConstId)> {
        Some(match self {
            Self::Int(value, ty) => (Opcode::Iconst, encode_int(value, *ty, pool)),
            Self::Float(value, ty) => {
                let fmt = ty.try_float_format()?;
                (
                    Opcode::Fconst,
                    pool.intern_float(value.to_float_bits(fmt)?, fmt.total_bits() as u16),
                )
            }
            Self::Bool(value) => (
                Opcode::Iconst,
                pool.intern_big(Big::from_i64(i64::from(*value))),
            ),
        })
    }

    /// [`Self::encode`] 的按值版本：调用方已经把 `ConstValue` 从 lattice 里
    /// 移出、不再需要它时，避免再多克隆一次 `Big`（SCCP 写回路径）。
    pub(crate) fn into_encode(self, pool: &mut ConstantPool) -> Option<(Opcode, ConstId)> {
        Some(match self {
            Self::Int(value, ty) => (Opcode::Iconst, encode_int(&value, ty, pool)),
            Self::Float(value, ty) => {
                let fmt = ty.try_float_format()?;
                (
                    Opcode::Fconst,
                    pool.intern_float(value.to_float_bits(fmt)?, fmt.total_bits() as u16),
                )
            }
            Self::Bool(value) => (
                Opcode::Iconst,
                pool.intern_big(Big::from_i64(i64::from(value))),
            ),
        })
    }

    /// If this value is an integer, return its value and type.
    pub fn as_int(&self) -> Option<(&Big, TypeId)> {
        match self {
            ConstValue::Int(v, t) => Some((v, *t)),
            _ => None,
        }
    }

    /// If this value is a boolean, return it.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            ConstValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// If this value is a float, return its value and type.
    pub fn as_float(&self) -> Option<(&Big, TypeId)> {
        match self {
            ConstValue::Float(v, t) => Some((v, *t)),
            _ => None,
        }
    }

    /// Convert to boolean (for branch condition evaluation).
    /// Integer 0 = false, non-zero = true.
    pub fn to_bool(&self) -> Option<bool> {
        match self {
            ConstValue::Bool(b) => Some(*b),
            ConstValue::Int(v, _) => Some(!v.is_zero()),
            ConstValue::Float(v, _) => Some(!v.is_zero()),
        }
    }
}

/// 整数常量统一写成 `Bits`（与 lowering 的 `const_int` 同形）。
///
/// 折叠产物此前走 `intern_big`（`ConstEntry::Big`），而合法化等下游读者只看
/// `ConstantPool::bits`（`ConstEntry::Bits`）——折叠出来的移位计数/算术常量
/// 因此被判成"运行期未知"，触发逐位展开。超出内建位宽的任意精度值仍用 `Big`。
fn encode_int(value: &Big, ty: TypeId, pool: &mut ConstantPool) -> ConstId {
    match ty.builtin_scalar_bits() {
        Some(width) if (1..=128).contains(&width) => {
            pool.intern_int(value.trunc_to_u128() as i128, width)
        }
        _ => pool.intern_big(value.clone()),
    }
}

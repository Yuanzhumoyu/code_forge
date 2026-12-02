//! 将 IR 的逐节点模整数表达式归约为对象链接器可表达的仿射形式。
//! 常量求值复用 IR；符号项只在模宽语义不丢失时合并，不能跨窄化后扩宽。

use forge_ir::util::big::Big;
use forge_ir::{DataBinaryOp, DataExpression, DataExpressionKind, ImmStr, IrError};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Symbol {
    pub name: ImmStr,
    pub addr_space: u32,
    pub bits: u32,
}

pub(crate) struct Affine {
    pub constant: Big,
    pub symbols: BTreeMap<Symbol, Big>,
}

impl Affine {
    fn integer(value: Big) -> Self {
        Self {
            constant: value,
            symbols: BTreeMap::new(),
        }
    }

    fn scale(mut self, value: Big, bits: u32) -> Self {
        self.constant = (self.constant * value.clone()).truncate_to_bits(bits);
        for coefficient in self.symbols.values_mut() {
            *coefficient = (coefficient.clone() * value.clone()).truncate_to_bits(bits);
        }
        self.symbols.retain(|_, v| !v.is_zero());
        self
    }

    fn add(mut self, rhs: Self, bits: u32) -> Self {
        self.constant = (self.constant + rhs.constant).truncate_to_bits(bits);
        for (symbol, coefficient) in rhs.symbols {
            let old = self.symbols.entry(symbol).or_insert(Big::U_ZERO);
            *old = (old.clone() + coefficient).truncate_to_bits(bits);
        }
        self.symbols.retain(|_, v| !v.is_zero());
        self
    }
}

fn unsupported() -> IrError {
    IrError::Unsupported("data expression is not representable by an object relocation".into())
}

fn has_symbol(expr: &DataExpression) -> bool {
    match &expr.kind {
        DataExpressionKind::Symbol { .. } => true,
        DataExpressionKind::Resize { value, .. } => has_symbol(value),
        DataExpressionKind::Binary { lhs, rhs, .. } => has_symbol(lhs) || has_symbol(rhs),
        _ => false,
    }
}

pub(crate) fn lower(expr: &DataExpression) -> Result<Affine, IrError> {
    expr.validate()?;
    lower_at(expr, expr.bits)
}

fn lower_at(expr: &DataExpression, bits: u32) -> Result<Affine, IrError> {
    if !has_symbol(expr) {
        return Ok(Affine::integer(
            expr.evaluate(&|_, _| unreachable!())?
                .truncate_to_bits(bits),
        ));
    }
    // 比最终字段更宽的中间结果可以直接在字段宽度内求模；更窄的算术则会
    // 提前回绕，例如 zext(add i8 S, 1) 不等于 add i16 S, 1。
    if expr.bits < bits {
        return Err(unsupported());
    }
    match &expr.kind {
        DataExpressionKind::Symbol { name, addr_space } => Ok(Affine {
            constant: Big::U_ZERO,
            symbols: [(
                Symbol {
                    name: name.clone(),
                    addr_space: *addr_space,
                    bits: expr.bits,
                },
                Big::U_ONE,
            )]
            .into(),
        }),
        DataExpressionKind::Resize { value, .. } => {
            if value.bits >= bits {
                return lower_at(value, bits);
            }
            // 扩宽裸符号也需要证明链接地址符合较窄指针的范围；宽字段的
            // 链接器溢出检查无法证明这一点。未建立范围契约前拒绝扩宽。
            Err(unsupported())
        }
        DataExpressionKind::Binary { op, lhs, rhs } => {
            let lhs = lower_at(lhs, bits)?;
            let rhs = lower_at(rhs, bits)?;
            match op {
                DataBinaryOp::Add => Ok(lhs.add(rhs, bits)),
                DataBinaryOp::Sub => Ok(lhs.add(rhs.scale(Big::S_NEG_ONE, bits), bits)),
                DataBinaryOp::Mul if rhs.symbols.is_empty() => Ok(lhs.scale(rhs.constant, bits)),
                DataBinaryOp::Mul if lhs.symbols.is_empty() => Ok(rhs.scale(lhs.constant, bits)),
                _ => Err(unsupported()),
            }
        }
        _ => Err(unsupported()),
    }
}

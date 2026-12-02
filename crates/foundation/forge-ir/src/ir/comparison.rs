//! 比较的值类型与承载寄存器宽度无关：每个标量或向量 lane 产生一个 i1。
//! 形状只描述逻辑结果，不规定向量掩码的内存打包或目标 SIMD 编码。
use crate::{IrError, Opcode, TypeContext, TypeEntry, TypeId, TypeStore};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComparisonShape {
    Scalar,
    Vector(u32),
    ScalableVector(u32),
}

impl ComparisonShape {
    pub fn of(types: &TypeStore, ty: TypeId) -> (Self, TypeId) {
        match types.entry_opt(ty) {
            Some(TypeEntry::Vector { elem, len }) => (Self::Vector(*len), *elem),
            Some(TypeEntry::ScalableVector { elem, min_len }) => {
                (Self::ScalableVector(*min_len), *elem)
            }
            _ => (Self::Scalar, ty),
        }
    }

    fn intern_predicate(self, types: &mut TypeStore) -> TypeId {
        match self {
            Self::Scalar => TypeId::BOOL,
            Self::Vector(len) => types.vector_ty(TypeId::BOOL, len),
            Self::ScalableVector(len) => types.scalable_vector_ty(TypeId::BOOL, len),
        }
    }
}

/// 构造边界使用同一形状规则；标量只读类型表，向量才驻留新的谓词类型。
pub fn result_type(
    ctx: &TypeContext,
    opcode: Opcode,
    lhs: TypeId,
    rhs: TypeId,
) -> Result<TypeId, IrError> {
    let types = ctx.borrow();
    if !matches!(opcode, Opcode::Icmp | Opcode::Fcmp)
        || !types.contains_type(lhs)
        || !types.contains_type(rhs)
    {
        return Err(IrError::Semantic(
            "comparison operand type is unknown".into(),
        ));
    }
    let (shape, _) = ComparisonShape::of(&types, lhs);
    let violations = super::type_rules::check_shape(opcode, &[Some(lhs), Some(rhs)], None, &*types);
    if !violations.is_empty() {
        return Err(IrError::Semantic(format!(
            "invalid comparison types: {violations:?}"
        )));
    }
    drop(types);
    Ok(match shape {
        ComparisonShape::Scalar => TypeId::BOOL,
        _ => shape.intern_predicate(&mut ctx.borrow_mut()),
    })
}

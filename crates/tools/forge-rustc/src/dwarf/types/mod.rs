//! 调试类型形状与变量实例分离。类型编号只在所属图内解释；
//! 动态布局引用实例 metadata，不能用类型名或静态前缀大小替代。

mod expression;
pub use expression::{LayoutExpr, ValueInputs};
pub(super) mod location;
pub use location::{
    ByteOrder, DebugLocation, ExpressionEncoding, ObjectAddress, ScalarSlot, StorageLocation,
};
#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectLayout {
    pub size: LayoutExpr,
    pub align: LayoutExpr,
}

impl ObjectLayout {
    pub fn fixed(size: u64, align: u64) -> Self {
        Self {
            size: LayoutExpr::Constant(size),
            align: LayoutExpr::Constant(align),
        }
    }

    /// 动态尾成员的放置遵从目标给定的前缀偏移、前缀对齐和 packed 上限。
    /// packed 约束改变成员对齐，但不改变尾成员自身的类型形状。
    pub fn with_tail(
        prefix_size: u64,
        prefix_align: u64,
        tail: &Self,
        packed_align: Option<u64>,
    ) -> Self {
        let field_align = if let Some(cap) = packed_align {
            LayoutExpr::Min(
                Box::new(tail.align.clone()),
                Box::new(LayoutExpr::Constant(cap)),
            )
        } else {
            tail.align.clone()
        };
        let align = LayoutExpr::Max(
            Box::new(LayoutExpr::Constant(prefix_align)),
            Box::new(field_align.clone()),
        );
        let tail_start = LayoutExpr::AlignUp(
            Box::new(LayoutExpr::Constant(prefix_size)),
            Box::new(field_align),
        );
        Self {
            size: LayoutExpr::AlignUp(
                Box::new(LayoutExpr::Add(
                    Box::new(tail_start),
                    Box::new(tail.size.clone()),
                )),
                Box::new(align.clone()),
            ),
            align,
        }
    }
}

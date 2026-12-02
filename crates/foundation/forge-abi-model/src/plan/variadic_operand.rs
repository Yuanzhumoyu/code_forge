//! 未命名参数的实际载体。从原始类型选读法，从最终传递形态选字节位置；
//! 中途被降为普通栈指针后，仍可用同一预留位置找到规划结果。
use super::*;
use crate::ty::{TyKind, TyView};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VariadicStackSlot {
    pub frame: i32,
    pub bytes: u32,
    pub unit: u32,
    pub placement: SlotPlacement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VariadicStackRule {
    pub unit: u32,
    pub align: VaArgAlign,
    pub placement: SlotPlacement,
}

/// 从同一声明选择读写方式：分类聚合并不是一个线性游标，未声明读取也不猜。
#[derive(Clone, Copy)]
pub enum VariadicAccess {
    Linear(VaArgRule),
    Classified(VaArgRule),
    NoRead,
}
impl VaArgRules {
    pub fn access(&self, ty: &TyView) -> Result<VariadicAccess, &'static str> {
        use VariadicAccess::{Classified, Linear, NoRead};
        let selected = match &ty.kind {
            TyKind::Aggregate { .. } => match &self.aggregate {
                Some(VaAggregateArgRule::Linear { rule }) => Linear(*rule),
                Some(VaAggregateArgRule::LinearWithInlineHomogeneous {
                    max_members,
                    vector_bytes,
                    rule,
                }) => {
                    if *max_members == 0 {
                        return Err("线性同质对象的成员上限必须非零");
                    }
                    let mut r = *rule;
                    if ty
                        .homogeneous_abi_members(*max_members, vector_bytes)
                        .is_some()
                    {
                        r.passing = VaArgPassing::Inline;
                    }
                    Linear(r)
                }
                Some(VaAggregateArgRule::Eightbyte) => Classified(self.int),
                Some(VaAggregateArgRule::Homogeneous {
                    max_members,
                    vector_bytes,
                    indirect_above,
                    ..
                }) => {
                    if *max_members == 0 || *indirect_above == 0 {
                        return Err("同质对象成员上限和间接阈值必须非零");
                    }
                    if ty
                        .homogeneous_abi_members(*max_members, vector_bytes)
                        .is_some()
                    {
                        Classified(self.int)
                    } else {
                        Linear(VaArgRule {
                            passing: VaArgPassing::IndirectAbove {
                                bytes: *indirect_above,
                            },
                            ..self.int
                        })
                    }
                }
                None => NoRead,
            },
            TyKind::Float { .. } => Linear(self.float),
            TyKind::Vector { .. } => NoRead,
            _ => Linear(self.int),
        };
        Ok(selected)
    }
}
impl VariadicAccess {
    /// 调用签名已经类型化；读取 f32 的默认提升由读取现场先决定对象宽度。
    pub fn indirect(self, object_bytes: u64) -> Option<bool> {
        match self {
            Self::Linear(rule) => Some(rule.passing.is_indirect(object_bytes)),
            _ => None,
        }
    }
    pub fn stack_rule(self, fallback: u32) -> VariadicStackRule {
        let (rule, classified_object) = match self {
            Self::Linear(rule) => (rule, false),
            Self::Classified(rule) => (rule, true),
            Self::NoRead => {
                return VariadicStackRule {
                    unit: fallback,
                    align: VaArgAlign::Natural,
                    placement: SlotPlacement::Start,
                };
            }
        };
        let (unit, placement) = if rule.overflow.is_some() {
            (rule.overflow_step, rule.overflow_placement)
        } else {
            (rule.step, rule.slot_placement)
        };
        VariadicStackRule {
            unit,
            placement,
            align: if classified_object {
                VaArgAlign::Natural
            } else {
                rule.align
            },
        }
    }
}
impl VariadicStackRule {
    pub fn bind(self, place: &Placement, ty: &TyView) -> Option<VariadicStackSlot> {
        let (frame, bytes, scalar) = match place {
            Placement::Stack { offset, size, .. } => {
                (*offset, *size, !matches!(ty.kind, TyKind::Aggregate { .. }))
            }
            Placement::Indirect {
                pointer: PointerLoc::Stack { offset, size, .. },
                ..
            } => (*offset, *size, true),
            Placement::RegStack { offset, size, .. }
            | Placement::StackByVal { offset, size, .. } => (*offset, *size, false),
            _ => return None,
        };
        Some(VariadicStackSlot {
            frame,
            bytes,
            unit: self.unit,
            placement: if scalar {
                self.placement
            } else {
                SlotPlacement::Start
            },
        })
    }
}
impl VaArea {
    pub fn stack_slot(&self, frame: i32) -> Option<&VariadicStackSlot> {
        let i = self
            .stack_operands
            .binary_search_by_key(&frame, |s| s.frame)
            .ok()?;
        self.stack_operands.get(i)
    }
}

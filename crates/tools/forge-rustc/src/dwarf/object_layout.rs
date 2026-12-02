//! 所有类型事实来自 owned collection；只沿按值动态尾依赖生成布局。
//! metadata 地址空间保持独立，不把 trait 尾对象大小当包装对象完整大小。

use super::collection::{Shape, TypeCollection, TypeId};
#[cfg(test)]
use super::types::ValueInputs;
use super::types::{LayoutExpr, ObjectLayout};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeSlot {
    pub offset: u64,
    pub bytes: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeLayoutContract {
    pub metadata_address_space: u32,
    pub size: RuntimeSlot,
    pub align: RuntimeSlot,
}

impl RuntimeLayoutContract {
    pub(crate) fn validate(self) -> Result<(), String> {
        let end = |slot: RuntimeSlot| -> Result<u64, String> {
            if slot.bytes == 0 || u32::from(slot.bytes) * u8::BITS > u64::BITS {
                return Err("runtime debug slot exceeds its expression carrier".into());
            }
            slot.offset
                .checked_add(u64::from(slot.bytes))
                .ok_or_else(|| "runtime debug slot end overflows".into())
        };
        let size_end = end(self.size)?;
        let align_end = end(self.align)?;
        if self.size.offset < align_end && self.align.offset < size_end {
            return Err("runtime debug size and alignment slots overlap".into());
        }
        Ok(())
    }

    fn read(self, slot: RuntimeSlot) -> LayoutExpr {
        LayoutExpr::Read {
            base: Box::new(LayoutExpr::Metadata),
            offset: slot.offset,
            bytes: slot.bytes,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberLayout {
    pub ty: TypeId,
    pub offset: LayoutExpr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectLayoutPlan {
    layout: ObjectLayout,
    runtime_contract: Option<RuntimeLayoutContract>,
    pub members: Vec<MemberLayout>,
    /// None 表示 metadata 是长度或本类型无需 metadata，不执行虚表内存读取。
    pub runtime_metadata_address_space: Option<u32>,
}

impl ObjectLayoutPlan {
    /// 布局独立于读取机制；表达式生成器把运行时契约的地址空间
    /// 传递给每次实际读取。
    pub fn layout(&self) -> &ObjectLayout {
        &self.layout
    }

    /// 独立求值器把 metadata 所属地址空间交给读取者，实际读宽来自契约。
    #[cfg(test)]
    pub fn evaluate(
        &self,
        metadata: Option<u64>,
        value_bits: u32,
        read: &mut dyn FnMut(u32, u64, u8) -> Result<u64, String>,
    ) -> Result<(u64, u64, Vec<u64>), String> {
        let space = self.runtime_metadata_address_space;
        let mut callback = |address, bytes| {
            let value = read(
                space.ok_or("debug layout read lacks its metadata address space")?,
                address,
                bytes,
            )?;
            if let Some(contract) = self.runtime_contract
                && metadata.and_then(|base| base.checked_add(contract.align.offset))
                    == Some(address)
                && bytes == contract.align.bytes
                && !value.is_power_of_two()
            {
                return Err("runtime tail alignment is invalid before packed capping".into());
            }
            Ok(value)
        };
        let mut inputs = ValueInputs {
            metadata,
            value_bits,
            read: &mut callback,
        };
        let size = self.layout.size.evaluate(&mut inputs)?;
        let align = self.layout.align.evaluate(&mut inputs)?;
        if !align.is_power_of_two() {
            return Err("runtime object alignment is invalid".into());
        }
        let offsets = self
            .members
            .iter()
            .map(|member| member.offset.evaluate(&mut inputs))
            .collect::<Result<Vec<_>, _>>()?;
        Ok((size, align, offsets))
    }
}

/// 同一动态尾链使用同一 metadata；独立指针参照不在这里递归求值。
/// 因而嵌套独立胖指针不会意外套用外层 metadata，其参照实例需独立计划。
pub fn object_layout_plan(
    collection: &TypeCollection,
    root: TypeId,
    runtime: Option<RuntimeLayoutContract>,
) -> Result<ObjectLayoutPlan, String> {
    collection.validate()?;
    let mut plans = HashMap::<TypeId, ObjectLayoutPlan>::new();
    let mut work = vec![(root, false)];
    while let Some((id, finish)) = work.pop() {
        if plans.contains_key(&id) {
            continue;
        }
        let node = collection.get(id)?;
        if !finish && !node.layout.sized {
            work.push((id, true));
            match &node.shape {
                Shape::Aggregate {
                    fields,
                    tail_field: Some(tail),
                    ..
                } => work.push((fields[*tail].ty, false)),
                Shape::Pattern { base } => work.push((*base, false)),
                _ => {}
            }
            continue;
        }
        let plan = if node.layout.sized {
            let fields = match &node.shape {
                Shape::Aggregate { fields, .. } => fields.as_slice(),
                _ => &[],
            };
            ObjectLayoutPlan {
                layout: ObjectLayout::fixed(node.layout.bytes, node.layout.align),
                members: fields
                    .iter()
                    .map(|field| MemberLayout {
                        ty: field.ty,
                        offset: LayoutExpr::Constant(field.offset),
                    })
                    .collect(),
                runtime_metadata_address_space: None,
                runtime_contract: None,
            }
        } else {
            match &node.shape {
                Shape::Slice { stride, .. } => ObjectLayoutPlan {
                    layout: ObjectLayout {
                        size: LayoutExpr::Mul(
                            Box::new(LayoutExpr::Metadata),
                            Box::new(LayoutExpr::Constant(*stride)),
                        ),
                        align: LayoutExpr::Constant(node.layout.align),
                    },
                    members: Vec::new(),
                    runtime_metadata_address_space: None,
                    runtime_contract: None,
                },
                Shape::String => ObjectLayoutPlan {
                    layout: ObjectLayout {
                        size: LayoutExpr::Metadata,
                        align: LayoutExpr::Constant(node.layout.align),
                    },
                    members: Vec::new(),
                    runtime_metadata_address_space: None,
                    runtime_contract: None,
                },
                Shape::Dynamic => {
                    let contract =
                        runtime.ok_or("dynamic debug layout lacks compiler runtime slots")?;
                    contract.validate()?;
                    ObjectLayoutPlan {
                        layout: ObjectLayout {
                            size: contract.read(contract.size),
                            align: contract.read(contract.align),
                        },
                        members: Vec::new(),
                        runtime_metadata_address_space: Some(contract.metadata_address_space),
                        runtime_contract: Some(contract),
                    }
                }
                Shape::Aggregate {
                    fields,
                    packed_align,
                    tail_field: Some(tail),
                    union: false,
                } => {
                    let tail_plan = plans
                        .get(&fields[*tail].ty)
                        .ok_or("dynamic debug tail plan is missing")?;
                    let mut members: Vec<_> = fields
                        .iter()
                        .map(|field| MemberLayout {
                            ty: field.ty,
                            offset: LayoutExpr::Constant(field.offset),
                        })
                        .collect();
                    let field_align = match packed_align {
                        Some(cap) => LayoutExpr::Min(
                            Box::new(tail_plan.layout.align.clone()),
                            Box::new(LayoutExpr::Constant(*cap)),
                        ),
                        None => tail_plan.layout.align.clone(),
                    };
                    members[*tail].offset = LayoutExpr::AlignUp(
                        Box::new(LayoutExpr::Constant(fields[*tail].offset)),
                        Box::new(field_align),
                    );
                    ObjectLayoutPlan {
                        layout: ObjectLayout::with_tail(
                            fields[*tail].offset,
                            node.layout.align,
                            &tail_plan.layout,
                            *packed_align,
                        ),
                        members,
                        runtime_metadata_address_space: tail_plan.runtime_metadata_address_space,
                        runtime_contract: tail_plan.runtime_contract,
                    }
                }
                Shape::Pattern { base } => plans
                    .get(base)
                    .ok_or("dynamic pattern base layout is missing")?
                    .clone(),
                _ => return Err("unsized debug shape lacks a complete object layout recipe".into()),
            }
        };
        plans.insert(id, plan);
    }
    plans
        .remove(&root)
        .ok_or_else(|| "debug root layout plan was not constructed".into())
}

#[cfg(test)]
#[path = "object_layout/tests.rs"]
mod tests;

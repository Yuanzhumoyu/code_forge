//! 单一布局求值器：访问大小、分配步长和字段偏移共享 checked 算术。
//! 布局可以随 TypeStore 更新；只在本次查询内记忆结果，不跨修改缓存。
use super::types::{TypeEntry, TypeStore};
use crate::{IrError, TypeContext, TypeId};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeLayout {
    /// 访存字节数；可伸缩对象仅给出最小值，不能用来证明访问覆盖。
    pub size: u32,
    /// 目标 ABI 对齐，以字节计；与宿主指针大小无关。
    pub align: u32,
    /// 连续对象之间的步长，包含访问大小之外的尾填充。
    pub allocation_size: u32,
    /// false 表示 opaque/token/metadata 或含可伸缩部分的对象。
    pub fixed: bool,
    pub field_offsets: Vec<u32>,
}

pub(crate) fn invalid(detail: impl std::fmt::Display) -> IrError {
    IrError::Semantic(format!("invalid type layout: {detail}"))
}

fn aligned(size: u32, align: u32) -> Result<u32, IrError> {
    if !align.is_power_of_two() {
        return Err(invalid("alignment must be a nonzero power of two"));
    }
    // 无需先加 align-1；已经对齐的 u32::MAX-边界不能被中间值溢出误拒绝。
    size.checked_add(size.wrapping_neg() & (align - 1))
        .ok_or_else(|| invalid("allocation size exceeds u32"))
}

pub(crate) struct LayoutQuery<'a> {
    store: &'a TypeStore,
    active: Vec<TypeId>,
    // 同时记录子树高度；整表按叶子到根验证时，缓存不能绕过深度上限。
    done: HashMap<TypeId, (TypeLayout, usize)>,
}

impl<'a> LayoutQuery<'a> {
    pub(crate) fn new(store: &'a TypeStore) -> Self {
        Self {
            store,
            active: Vec::new(),
            done: HashMap::new(),
        }
    }

    pub(crate) fn get(&mut self, ty: TypeId) -> Result<TypeLayout, IrError> {
        // 标量没有递归边，热路径无需分配 DFS 栈或 HashMap。
        if !matches!(
            self.store.entry_opt(ty),
            Some(
                TypeEntry::Array { .. }
                    | TypeEntry::Struct { .. }
                    | TypeEntry::Vector { .. }
                    | TypeEntry::ScalableVector { .. }
            )
        ) {
            return self.compute(ty);
        }
        if let Some((layout, height)) = self.done.get(&ty) {
            if self.active.len() + height > 256 {
                return Err(invalid("type nesting exceeds 256"));
            }
            return Ok(layout.clone());
        }
        if self.active.contains(&ty) {
            return Err(invalid(format!("recursive by-value type {ty}")));
        }
        if self.active.len() >= 256 {
            return Err(invalid("type nesting exceeds 256"));
        }
        self.active.push(ty);
        let result = self.compute(ty);
        self.active.pop();
        if let Ok(layout) = &result {
            let height_of = |child: &TypeId| self.done.get(child).map_or(0, |(_, height)| *height);
            let height = 1 + match self.store.get(ty) {
                TypeEntry::Struct { fields, .. } => fields
                    .iter()
                    .map(|field| height_of(&field.ty))
                    .max()
                    .unwrap_or(0),
                TypeEntry::Array { elem, .. }
                | TypeEntry::Vector { elem, .. }
                | TypeEntry::ScalableVector { elem, .. } => height_of(elem),
                _ => 0,
            };
            if height > 256 {
                return Err(invalid("type nesting exceeds 256"));
            }
            self.done.insert(ty, (layout.clone(), height));
        }
        result
    }

    fn compute(&mut self, ty: TypeId) -> Result<TypeLayout, IrError> {
        let entry = self
            .store
            .entry_opt(ty)
            .ok_or_else(|| invalid(format!("unknown type {ty}")))?;
        let data = &self.store.data_layout;
        let mut fixed = true;
        let mut field_offsets = Vec::new();
        let (size, align) = match entry {
            TypeEntry::Int { bits } => (bits.div_ceil(8), data.integer_align(*bits)),
            TypeEntry::Float { fmt } => {
                let bits = 1u32 + u32::from(fmt.exp_bits) + u32::from(fmt.mant_bits);
                let bits = u16::try_from(bits).map_err(|_| invalid("float width exceeds u16"))?;
                (u32::from(bits).div_ceil(8), data.float_align(bits))
            }
            TypeEntry::Pointer { addr_space } => (
                data.pointer_size(*addr_space),
                data.pointer_align(*addr_space),
            ),
            TypeEntry::Function { .. } => (data.pointer_size(0), data.pointer_align(0)),
            TypeEntry::Vector { elem, len } | TypeEntry::ScalableVector { elem, min_len: len } => {
                let element = self.get(*elem)?;
                let size = element
                    .size
                    .checked_mul(*len)
                    .ok_or_else(|| invalid("vector size exceeds u32"))?;
                let bits = size
                    .checked_mul(8)
                    .ok_or_else(|| invalid("vector width exceeds u32"))?;
                fixed = element.fixed && matches!(entry, TypeEntry::Vector { .. });
                let align = if fixed {
                    data.vector_align(bits)
                } else {
                    element.align
                };
                (size, align)
            }
            TypeEntry::Array { elem, len } => {
                let element = self.get(*elem)?;
                fixed = element.fixed;
                let size = u64::from(element.allocation_size)
                    .checked_mul(*len)
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| invalid("array size exceeds u32"))?;
                (size, element.align)
            }
            TypeEntry::Struct {
                fields, is_packed, ..
            } => {
                let mut offset = 0u32;
                let mut member_align = 1;
                for field in fields {
                    let layout = self.get(field.ty)?;
                    fixed &= layout.fixed;
                    let align = if *is_packed { 1 } else { layout.align };
                    member_align = member_align.max(align);
                    offset = aligned(offset, align)?;
                    field_offsets.push(offset);
                    offset = offset
                        .checked_add(layout.allocation_size)
                        .ok_or_else(|| invalid("struct size exceeds u32"))?;
                }
                let align = if *is_packed {
                    1
                } else {
                    member_align.max(data.aggregate_align)
                };
                (aligned(offset, member_align)?, align)
            }
            TypeEntry::Token | TypeEntry::Metadata | TypeEntry::Opaque => {
                fixed = false;
                (0, 1)
            }
        };
        Ok(TypeLayout {
            size,
            align,
            allocation_size: aligned(size, align)?,
            fixed,
            field_offsets,
        })
    }
}

impl TypeStore {
    /// 可失败的布局入口。不截断大数组、不把递归类型解释成零大小。
    pub fn layout(&self, ty: TypeId) -> Result<TypeLayout, IrError> {
        self.data_layout.validate()?;
        LayoutQuery::new(self).get(ty)
    }

    /// 在读取或编译边界验证整张类型表；共享子类型在本趟只求值一次。
    pub fn validate_layouts(&self) -> Result<(), IrError> {
        self.data_layout.validate()?;
        let mut query = LayoutQuery::new(self);
        for index in 0..self.type_count() {
            query.get(TypeId::new(index as u32))?;
        }
        Ok(())
    }
}

impl TypeContext {
    /// 输入边界的可失败布局查询；同一读段的多次查询应复用 TypeStore 快照。
    pub fn layout(&self, ty: TypeId) -> Result<TypeLayout, IrError> {
        self.borrow().layout(ty)
    }

    /// 校验类型表后才允许进入使用不变量查询接口的优化与编译路径。
    pub fn validate_layouts(&self) -> Result<(), IrError> {
        self.borrow().validate_layouts()
    }
}

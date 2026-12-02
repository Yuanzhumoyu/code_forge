//! 对象地址、metadata 与 MIR 索引共用一份持有所有权的表达式图。
//! 内存读取保留目标地址空间和实际标量宽度，约束参与所有依赖路径。

use super::types::{DebugLocation, ExpressionEncoding, StorageLocation};
#[cfg(test)]
use std::collections::HashMap;
use std::sync::Arc;

mod encoding;

#[cfg(test)]
pub struct MemoryInputs<'a> {
    pub frame_base: u64,
    pub value_bits: u32,
    pub read: &'a mut dyn FnMut(u32, u64, u8) -> Result<u64, String>,
}

#[derive(Clone, Debug)]
pub struct ValueRecipe(Arc<Node>);

#[derive(Debug)]
enum Node {
    Constant(u64),
    Object,
    Frame(DebugLocation),
    Read {
        address: ValueRecipe,
        space: u32,
        bytes: u8,
    },
    Binary {
        operation: Operation,
        left: ValueRecipe,
        right: ValueRecipe,
    },
    Alignment(ValueRecipe),
    Require {
        value: ValueRecipe,
        dependency: ValueRecipe,
    },
    Guard {
        value: ValueRecipe,
        left: ValueRecipe,
        right: ValueRecipe,
        relation: Relation,
    },
}

#[derive(Clone, Copy, Debug)]
pub enum Operation {
    Add,
    Subtract,
    Multiply,
    Minimum,
    Maximum,
    AlignUp,
}

#[derive(Clone, Copy, Debug)]
pub enum Relation {
    LessThan,
    LessEqual,
    Equal,
}

impl Relation {
    fn accepts(self, left: u64, right: u64) -> bool {
        match self {
            Self::LessThan => left < right,
            Self::LessEqual => left <= right,
            Self::Equal => left == right,
        }
    }
}

impl ValueRecipe {
    pub fn constant(value: u64) -> Self {
        Self(Arc::new(Node::Constant(value)))
    }
    /// DWARF 的当前对象独立于函数帧，每个数组元素读取自身的描述符。
    pub fn object() -> Self {
        Self(Arc::new(Node::Object))
    }
    pub fn constant_value(&self) -> Option<u64> {
        match self.0.as_ref() {
            Node::Constant(value) => Some(*value),
            _ => None,
        }
    }

    pub fn frame(location: DebugLocation) -> Result<Self, String> {
        location.validate()?;
        Ok(Self(Arc::new(Node::Frame(location))))
    }

    pub fn read(self, space: u32, bytes: u64) -> Result<Self, String> {
        let bytes =
            u8::try_from(bytes).map_err(|_| "debug read width exceeds descriptor capacity")?;
        if bytes == 0 || u32::from(bytes) * u8::BITS > u64::BITS {
            return Err("debug read width exceeds the current scalar carrier".into());
        }
        Ok(Self(Arc::new(Node::Read {
            address: self,
            space,
            bytes,
        })))
    }

    pub fn binary(self, operation: Operation, right: Self) -> Self {
        Self(Arc::new(Node::Binary {
            operation,
            left: self,
            right,
        }))
    }

    pub fn offset(self, bytes: u64) -> Self {
        self.binary(Operation::Add, Self::constant(bytes))
    }

    pub fn alignment(self) -> Self {
        Self(Arc::new(Node::Alignment(self)))
    }

    /// 保留原值，但要求依赖可用；依赖失败时不向消费者交付对象地址。
    pub fn require(self, dependency: Self) -> Self {
        if dependency.constant_value().is_some() {
            return self;
        }
        Self(Arc::new(Node::Require {
            value: self,
            dependency,
        }))
    }

    /// 条件决定整个值是否可用；静态违约立即拒绝，动态违约由求值器检查。
    pub fn guard(self, relation: Relation, left: Self, right: Self) -> Result<Self, String> {
        if let (Some(left), Some(right)) = (left.constant_value(), right.constant_value()) {
            if !relation.accepts(left, right) {
                return Err("debug value violates its source bounds or extent".into());
            }
            return Ok(self);
        }
        Ok(Self(Arc::new(Node::Guard {
            value: self,
            left,
            right,
            relation,
        })))
    }

    pub fn constrain(self, relation: Relation, bound: Self) -> Result<Self, String> {
        self.clone().guard(relation, self, bound)
    }

    fn key(&self) -> *const Node {
        Arc::as_ptr(&self.0)
    }

    pub fn storage_unavailable(&self, encoding: ExpressionEncoding) -> bool {
        self.order().iter().any(|recipe| matches!(recipe.0.as_ref(), Node::Frame(location)
            if !matches!(location.storage, StorageLocation::Frame { .. }) || !encoding.has_frame_base))
    }

    fn children(&self) -> Vec<&Self> {
        match self.0.as_ref() {
            Node::Constant(_) | Node::Object | Node::Frame(_) => Vec::new(),
            Node::Read { address, .. } | Node::Alignment(address) => vec![address],
            Node::Binary { left, right, .. } => vec![left, right],
            Node::Require { value, dependency } => vec![value, dependency],
            Node::Guard {
                value, left, right, ..
            } => vec![value, left, right],
        }
    }

    fn order(&self) -> Vec<&Self> {
        let mut order = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut work = vec![(self, false)];
        while let Some((recipe, finish)) = work.pop() {
            if seen.contains(&recipe.key()) {
                continue;
            }
            if finish {
                seen.insert(recipe.key());
                order.push(recipe);
            } else {
                work.push((recipe, true));
                work.extend(
                    recipe
                        .children()
                        .into_iter()
                        .rev()
                        .map(|child| (child, false)),
                );
            }
        }
        order
    }

    #[cfg(test)]
    pub fn evaluate(&self, inputs: &mut MemoryInputs<'_>) -> Result<Option<u64>, String> {
        self.evaluate_at(None, inputs)
    }

    #[cfg(test)]
    pub fn evaluate_at(
        &self,
        object: Option<u64>,
        inputs: &mut MemoryInputs<'_>,
    ) -> Result<Option<u64>, String> {
        let max = value_max(inputs.value_bits)?;
        let mut values = HashMap::<*const Node, Option<u64>>::new();
        let mut work = vec![(self, 0usize)];
        while let Some((recipe, next)) = work.pop() {
            if values.contains_key(&recipe.key()) {
                continue;
            }
            let children = recipe.children();
            if next > 0 && values[&children[next - 1].key()].is_none() {
                // 数组根被删除时，连仍存活的索引槽也不读取，避免构造失效地址。
                values.insert(recipe.key(), None);
                continue;
            }
            if let Some(child) = children.get(next) {
                work.push((recipe, next + 1));
                if !values.contains_key(&child.key()) {
                    work.push((child, 0));
                }
                continue;
            }
            let get = |child: &Self| -> Option<u64> { values[&child.key()] };
            // 不可用依赖同时阻止后续依赖读取。
            let value = if recipe.children().iter().any(|child| get(child).is_none()) {
                None
            } else {
                match recipe.0.as_ref() {
                    Node::Constant(value) => Some(*value),
                    Node::Object => object,
                    Node::Require { value, .. } => get(value),
                    Node::Frame(location) => match location.storage {
                        StorageLocation::Frame { offset, align } => {
                            let raw = inputs
                                .frame_base
                                .checked_add_signed(offset)
                                .ok_or("debug frame address overflows")?;
                            Some(align_up(raw, align)?)
                        }
                        StorageLocation::Unavailable => None,
                        StorageLocation::Object(_) => {
                            return Err("debug frame object is unresolved".into());
                        }
                    },
                    Node::Read {
                        address,
                        space,
                        bytes,
                    } => {
                        let value = (inputs.read)(
                            *space,
                            get(address).expect("available address"),
                            *bytes,
                        )?;
                        if value > value_max(u32::from(*bytes) * u8::BITS)? {
                            return Err(
                                "debug reader returned more bits than the actual scalar slot"
                                    .into(),
                            );
                        }
                        Some(value)
                    }
                    Node::Binary {
                        operation,
                        left,
                        right,
                    } => {
                        let left = get(left).expect("available left operand");
                        let right = get(right).expect("available right operand");
                        Some(match operation {
                            Operation::Add => {
                                left.checked_add(right).ok_or("debug sum overflows")?
                            }
                            Operation::Subtract => left
                                .checked_sub(right)
                                .ok_or("debug difference underflows")?,
                            Operation::Multiply => {
                                left.checked_mul(right).ok_or("debug product overflows")?
                            }
                            Operation::Minimum => left.min(right),
                            Operation::Maximum => left.max(right),
                            Operation::AlignUp => align_up(left, right)?,
                        })
                    }
                    Node::Alignment(value) => {
                        let value = get(value).expect("available alignment");
                        if !value.is_power_of_two() {
                            return Err(
                                "debug dynamic alignment is invalid before packed capping".into()
                            );
                        }
                        Some(value)
                    }
                    Node::Guard {
                        value,
                        left,
                        right,
                        relation,
                    } => {
                        if !relation.accepts(
                            get(left).expect("available left bound"),
                            get(right).expect("available right bound"),
                        ) {
                            return Err("debug value violates its source bounds or extent".into());
                        }
                        get(value)
                    }
                }
            };
            if value.is_some_and(|value| value > max) {
                return Err("debug expression exceeds the target value width".into());
            }
            values.insert(recipe.key(), value);
        }
        Ok(values[&self.key()])
    }
}

fn value_max(bits: u32) -> Result<u64, String> {
    if bits == 0 || bits > u64::BITS {
        return Err("debug value exceeds its current scalar carrier".into());
    }
    Ok(u64::MAX >> (u64::BITS - bits))
}

#[cfg(test)]
fn align_up(value: u64, align: u64) -> Result<u64, String> {
    if !align.is_power_of_two() {
        return Err("debug alignment is not a nonzero power of two".into());
    }
    value
        .checked_add(align - 1)
        .map(|value| value & !(align - 1))
        .ok_or_else(|| "debug alignment overflows".into())
}

#[cfg(test)]
#[path = "recipe/tests.rs"]
pub(crate) mod tests;

//! 类型化对象上下文使用同一份表达式图描述地址与值。
//! 每次解引用读取当前指针自身的数据槽与 metadata，不借用其他对象的描述符。

use super::collection::{Primitive, Representation, Shape, TypeId, TypeNode};
use super::instances::{OwnedType, StorageRoot};
use super::object_layout::{RuntimeLayoutContract, object_layout_plan};
#[cfg(test)]
pub use super::recipe::MemoryInputs;
use super::recipe::{Operation, Relation, ValueRecipe};
use super::target::DwarfAddressSpaces;
use super::types::{DebugLocation, ExpressionEncoding, LayoutExpr, ObjectAddress, StorageLocation};
use super::values::{Expression, Piece};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetadataMeaning {
    Length,
    RuntimeAddress { address_space: u32 },
}

#[derive(Clone, Copy)]
pub enum LayoutProperty {
    Value,
    MemberLocation,
}

#[derive(Clone, Debug)]
struct MetadataSource {
    value: ValueRecipe,
    meaning: MetadataMeaning,
}

#[derive(Clone, Debug)]
pub struct ElementIndex {
    value: ValueRecipe,
}

impl ElementIndex {
    #[cfg(test)]
    pub fn constant(value: u64) -> Self {
        Self {
            value: ValueRecipe::constant(value),
        }
    }
}

#[derive(Clone, Debug)]
pub struct MaterializedContext {
    owner: OwnedType,
    ty: TypeId,
    address: ValueRecipe,
    address_space: u32,
    metadata: Option<MetadataSource>,
    variant: Option<u32>,
}

impl MaterializedContext {
    /// 类型模板使用调试器当前对象；不定长模板在绑定真实描述符之前，
    /// 没有 metadata，也不能发布依赖 metadata 的动态属性。
    pub fn from_type(owner: OwnedType, address_space: u32) -> Self {
        let ty = owner.in_collection().1;
        Self {
            owner,
            ty,
            address: ValueRecipe::object(),
            address_space,
            metadata: None,
            variant: None,
        }
    }

    pub fn from_storage(
        variable: &StorageRoot,
        storage_space: u32,
        object_space: u32,
    ) -> Result<Self, String> {
        let location = *variable.position().dwarf_location(object_space)?;
        if matches!(location.object, ObjectAddress::Direct { .. }) && storage_space != object_space
        {
            return Err("direct debug object changed its storage address space".into());
        }
        let root = ValueRecipe::frame(DebugLocation {
            object: ObjectAddress::Direct { offset: 0 },
            metadata: None,
            ..location
        })?;
        let address = match location.object {
            ObjectAddress::Direct { offset } => root.clone().offset(offset),
            ObjectAddress::Indirect(slot) => root
                .clone()
                .offset(slot.offset)
                .read(storage_space, u64::from(slot.bytes))?,
        };
        let metadata = location
            .metadata
            .map(|slot| {
                Ok::<_, String>(MetadataSource {
                    value: root
                        .clone()
                        .offset(slot.offset)
                        .read(storage_space, u64::from(slot.bytes))?,
                    meaning: variable
                        .position()
                        .metadata_address_space()
                        .map_or(MetadataMeaning::Length, |address_space| {
                            MetadataMeaning::RuntimeAddress { address_space }
                        }),
                })
            })
            .transpose()?;
        let owner = variable.ty().clone();
        let ty = owner.in_collection().1;
        let context = Self {
            owner,
            ty,
            address,
            address_space: object_space,
            metadata,
            variant: None,
        };
        if !matches!(location.storage, StorageLocation::Unavailable) {
            context.validate_metadata()?;
        }
        Ok(context)
    }

    pub fn node(&self) -> &TypeNode {
        self.owner
            .collection()
            .get(self.ty)
            .expect("context retains its type owner")
    }
    pub fn ty(&self) -> OwnedType {
        self.owner
            .with_id(self.ty)
            .expect("context type was validated")
    }
    pub fn address_space(&self) -> u32 {
        self.address_space
    }
    pub fn metadata_meaning(&self) -> Option<MetadataMeaning> {
        self.metadata.as_ref().map(|source| source.meaning)
    }
    #[cfg(test)]
    pub fn object_address(&self, inputs: &mut MemoryInputs<'_>) -> Result<Option<u64>, String> {
        self.address.evaluate(inputs)
    }

    pub fn location_expression(
        &self,
        encoding: ExpressionEncoding,
        default_space: u32,
    ) -> Result<Option<Vec<u8>>, String> {
        self.address.encode(encoding, default_space)
    }

    /// 源码值先校验完整对象布局，避免消费者用失效 metadata 解析字段。
    pub fn source_expression(
        &self,
        runtime: Option<RuntimeLayoutContract>,
        encoding: ExpressionEncoding,
        default_space: u32,
    ) -> Result<Option<Vec<u8>>, String> {
        let mut address = self.address.clone();
        if !self.node().layout.sized && !address.storage_unavailable(encoding) {
            let plan = object_layout_plan(self.owner.collection(), self.ty, runtime)?;
            address = address
                .require(self.value_expression(&plan.layout().size, runtime)?)
                .require(
                    self.value_expression(&plan.layout().align, runtime)?
                        .alignment(),
                );
        }
        address.encode_property(encoding, default_space)
    }

    pub(super) fn validate_address_type(&self, pointer: &OwnedType) -> Result<(), String> {
        self.same_owner(pointer)?;
        let Shape::Pointer { pointee, .. } = pointer.node().shape else {
            return Err("debug address value requires a pointer source type".into());
        };
        if pointee != self.ty {
            return Err("debug address pointee differs from its source place type".into());
        }
        let (first, metadata) = match &pointer.node().layout.representation {
            Representation::Scalar(first) => (first, None),
            Representation::Pair { first, second, .. } => (first, Some(second)),
            _ => return Err("debug address lacks its actual pointer representation".into()),
        };
        if first.primitive
            != (Primitive::Pointer {
                address_space: self.address_space,
            })
        {
            return Err("debug address value changed the object's address space".into());
        }
        let meaning = metadata
            .map(|carrier| match carrier.primitive {
                Primitive::Integer { signed: false } => Ok(MetadataMeaning::Length),
                Primitive::Pointer { address_space } => {
                    Ok(MetadataMeaning::RuntimeAddress { address_space })
                }
                _ => Err("debug address metadata has an invalid carrier".to_string()),
            })
            .transpose()?;
        if meaning != self.metadata_meaning() {
            // 已删除的根可能缺少 metadata，编码时必须保持整个宽指针不可用。
            if self.metadata.is_some() || self.node().layout.sized {
                return Err("debug address value differs from its object's metadata".into());
            }
        }
        Ok(())
    }

    pub(super) fn address_pieces(
        &self,
        pointer: &OwnedType,
        encoding: ExpressionEncoding,
        spaces: &DwarfAddressSpaces,
    ) -> Result<Option<Vec<Piece>>, String> {
        self.validate_address_type(pointer)?;
        let (first, second) = match &pointer.node().layout.representation {
            Representation::Scalar(first) => (first, None),
            Representation::Pair {
                first,
                second,
                second_offset,
            } => (first, Some((second, *second_offset))),
            _ => unreachable!("address type was validated"),
        };
        let encode = |value: &ValueRecipe,
                      carrier: &super::collection::Carrier|
         -> Result<Option<Expression>, String> {
            if carrier.bytes > u64::from(encoding.address_bytes) {
                return Err("debug address component exceeds the CU value width".into());
            }
            if let Primitive::Pointer { address_space } = carrier.primitive
                && address_space != spaces.default
                && !spaces.classes.contains_key(&address_space)
            {
                return Err("debug address value lacks a target DWARF address class".into());
            }
            Ok(value
                .encode_value(encoding, spaces.default)?
                .map(Expression::bytes))
        };
        let Some(data) = encode(&self.address, first)? else {
            return Ok(None);
        };
        let bits = |bytes: u64| {
            bytes
                .checked_mul(8)
                .ok_or_else(|| "debug address extent overflows".to_string())
        };
        let mut pieces = vec![Piece {
            offset_bits: 0,
            size_bits: bits(first.bytes)?,
            source_bit_offset: 0,
            expression: Some(data),
        }];
        let Some((second, offset)) = second else {
            return Ok(Some(pieces));
        };
        let Some(metadata) = &self.metadata else {
            return Ok(None);
        };
        let Some(metadata) = encode(&metadata.value, second)? else {
            return Ok(None);
        };
        pieces.push(Piece {
            offset_bits: bits(offset)?,
            size_bits: bits(second.bytes)?,
            source_bit_offset: 0,
            expression: Some(metadata),
        });
        Ok(Some(pieces))
    }

    pub fn layout_expression(
        &self,
        expression: &LayoutExpr,
        runtime: Option<RuntimeLayoutContract>,
        encoding: ExpressionEncoding,
        default_space: u32,
        property: LayoutProperty,
    ) -> Result<Option<Vec<u8>>, String> {
        // 对象被删除后不发布动态属性；先检查存储，避免读取失效 metadata。
        if self.address.storage_unavailable(encoding) {
            return Ok(None);
        }
        let value = self.value_expression(expression, runtime)?;
        match property {
            LayoutProperty::Value => value.encode_property(encoding, default_space),
            LayoutProperty::MemberLocation => value.encode_member(encoding, default_space),
        }
    }

    pub fn unsigned_index(&self) -> Result<ElementIndex, String> {
        let Shape::Scalar(super::collection::ScalarKind::Unsigned) = self.node().shape else {
            return Err("debug index type is not an unsigned scalar".into());
        };
        let Representation::Scalar(carrier) = &self.node().layout.representation else {
            return Err("debug index lacks its actual scalar representation".into());
        };
        if !matches!(carrier.primitive, Primitive::Integer { signed: false }) {
            return Err("debug index carrier is not an unsigned integer".into());
        }
        Ok(ElementIndex {
            value: self
                .address
                .clone()
                .read(self.address_space, carrier.bytes)?,
        })
    }

    fn sequence(&self) -> Result<(TypeId, u64, ValueRecipe), String> {
        match &self.node().shape {
            Shape::Array {
                element,
                count,
                stride,
            } => Ok((*element, *stride, ValueRecipe::constant(*count))),
            Shape::Slice { element, stride } => {
                let source = self
                    .metadata
                    .as_ref()
                    .ok_or("debug slice lacks its actual count source")?;
                if source.meaning != MetadataMeaning::Length {
                    return Err("debug slice metadata is not a length".into());
                }
                Ok((*element, *stride, source.value.clone()))
            }
            _ => Err("debug sequence projection requires an array or slice".into()),
        }
    }

    pub fn element(&self, index: ElementIndex) -> Result<Self, String> {
        let (element, stride, count) = self.sequence()?;
        let index = index.value.constrain(Relation::LessThan, count)?;
        let offset = index.binary(Operation::Multiply, ValueRecipe::constant(stride));
        Ok(Self {
            owner: self.owner.clone(),
            ty: element,
            address: self.address.clone().binary(Operation::Add, offset),
            address_space: self.address_space,
            metadata: None,
            variant: None,
        })
    }

    pub fn constant_index(
        &self,
        offset: u64,
        from_end: bool,
        min_length: u64,
    ) -> Result<Self, String> {
        let (_, _, count) = self.sequence()?;
        let minimum = ValueRecipe::constant(min_length);
        let count = count.clone().guard(Relation::LessEqual, minimum, count)?;
        let value = if from_end {
            // MIR 的尾端索引从一开始；零偏移不是合法元素位置。
            if offset == 0 {
                return Err("debug endpoint-relative index starts at one".into());
            }
            if let Some(count) = count.constant_value() {
                ValueRecipe::constant(
                    count
                        .checked_sub(offset)
                        .ok_or("debug endpoint-relative index exceeds its sequence")?,
                )
            } else {
                let offset =
                    ValueRecipe::constant(offset).constrain(Relation::LessEqual, count.clone())?;
                count.binary(Operation::Subtract, offset)
            }
        } else {
            ValueRecipe::constant(offset).guard(
                Relation::LessEqual,
                ValueRecipe::constant(min_length),
                count,
            )?
        };
        self.element(ElementIndex { value })
    }

    pub fn subslice(
        &self,
        from: u64,
        to: u64,
        from_end: bool,
        result: OwnedType,
    ) -> Result<Self, String> {
        self.same_owner(&result)?;
        let (element, stride, count) = self.sequence()?;
        let (start, length) = if let Some(count) = count.constant_value() {
            let end = if from_end {
                count
                    .checked_sub(to)
                    .ok_or("debug subslice end precedes its sequence")?
            } else {
                to
            };
            if from > end || end > count {
                return Err("debug subslice bounds are outside its source sequence".into());
            }
            (
                ValueRecipe::constant(from),
                ValueRecipe::constant(end - from),
            )
        } else {
            // 先检查尾端裁剪，再做无符号减法；地址和长度共同依赖有效起点。
            let to = ValueRecipe::constant(to).constrain(Relation::LessEqual, count.clone())?;
            let end = if from_end {
                count.binary(Operation::Subtract, to)
            } else {
                to
            };
            let start = ValueRecipe::constant(from).constrain(Relation::LessEqual, end.clone())?;
            let length = end.binary(Operation::Subtract, start.clone());
            (start, length)
        };
        let node = result.node();
        let expected_count = match &node.shape {
            Shape::Slice {
                element: child,
                stride: child_stride,
            } if *child == element && *child_stride == stride => None,
            Shape::Array {
                element: child,
                stride: child_stride,
                count,
            } if *child == element && *child_stride == stride => Some(*count),
            _ => return Err("debug subslice result differs from its actual element layout".into()),
        };
        let offset = start.binary(Operation::Multiply, ValueRecipe::constant(stride));
        let mut address = self.address.clone().binary(Operation::Add, offset);
        if let Some(expected) = expected_count {
            address = address.guard(
                Relation::Equal,
                length.clone(),
                ValueRecipe::constant(expected),
            )?;
        }
        let metadata = (!node.layout.sized).then_some(MetadataSource {
            value: length,
            meaning: MetadataMeaning::Length,
        });
        Ok(Self {
            ty: result.in_collection().1,
            owner: self.owner.clone(),
            address,
            address_space: self.address_space,
            metadata,
            variant: None,
        })
    }

    pub fn downcast(&self, variant: u32) -> Result<Self, String> {
        let Shape::Enumeration { variants, .. } = &self.node().shape else {
            return Err("debug downcast requires an enumeration".into());
        };
        if !variants.iter().any(|value| value.index == variant) {
            return Err("debug downcast variant is outside its enumeration".into());
        }
        Ok(Self {
            variant: Some(variant),
            ..self.clone()
        })
    }

    pub fn reinterpret(&self, result: OwnedType) -> Result<Self, String> {
        self.same_owner(&result)?;
        let before = &self.node().layout;
        let after = &result.node().layout;
        if before.sized != after.sized || (before.sized && before.bytes != after.bytes) {
            return Err("debug type projection changed the object extent".into());
        }
        Ok(Self {
            ty: result.in_collection().1,
            variant: None,
            ..self.clone()
        })
    }

    pub fn field(
        &self,
        index: usize,
        runtime: Option<RuntimeLayoutContract>,
    ) -> Result<Self, String> {
        let (field, offset) = match &self.node().shape {
            Shape::Aggregate { fields, .. } => {
                let field = fields
                    .get(index)
                    .ok_or("debug field index is outside its aggregate")?;
                let plan = object_layout_plan(self.owner.collection(), self.ty, runtime)?;
                let offset = self.value_expression(&plan.members[index].offset, runtime)?;
                (field, offset)
            }
            Shape::Enumeration { variants, .. } => {
                let selected = self
                    .variant
                    .ok_or("debug enum field requires its actual variant")?;
                let variant = variants
                    .iter()
                    .find(|value| value.index == selected)
                    .ok_or("debug enum variant is missing")?;
                let field = variant
                    .fields
                    .get(index)
                    .ok_or("debug field index is outside its variant")?;
                (field, ValueRecipe::constant(field.offset))
            }
            _ => return Err("debug field requires an aggregate or selected enum variant".into()),
        };
        let metadata = (!self.owner.collection().get(field.ty)?.layout.sized)
            .then(|| self.metadata.clone())
            .flatten();
        Ok(Self {
            owner: self.owner.clone(),
            ty: field.ty,
            address: self.address.clone().binary(Operation::Add, offset),
            address_space: self.address_space,
            metadata,
            variant: None,
        })
    }

    pub fn dereference(&self) -> Result<Self, String> {
        let Shape::Pointer { pointee, .. } = &self.node().shape else {
            return Err("debug dereference requires a pointer".into());
        };
        let (first, second) = match &self.node().layout.representation {
            Representation::Scalar(first) => (first, None),
            Representation::Pair {
                first,
                second,
                second_offset,
            } => (first, Some((second, *second_offset))),
            _ => return Err("debug pointer lacks its actual scalar layout".into()),
        };
        let Primitive::Pointer { address_space } = first.primitive else {
            return Err("debug data pointer is not an address".into());
        };
        let metadata = second
            .map(|(carrier, offset)| {
                let meaning = match carrier.primitive {
                    Primitive::Integer { signed: false } => MetadataMeaning::Length,
                    Primitive::Pointer { address_space } => {
                        MetadataMeaning::RuntimeAddress { address_space }
                    }
                    _ => return Err("debug pointer metadata has an invalid carrier".into()),
                };
                Ok::<_, String>(MetadataSource {
                    value: self
                        .address
                        .clone()
                        .offset(offset)
                        .read(self.address_space, carrier.bytes)?,
                    meaning,
                })
            })
            .transpose()?;
        let context = Self {
            owner: self.owner.clone(),
            ty: *pointee,
            address: self.address.clone().read(self.address_space, first.bytes)?,
            address_space,
            metadata,
            variant: None,
        };
        context.validate_metadata()?;
        Ok(context)
    }

    #[cfg(test)]
    pub fn complete_layout(
        &self,
        runtime: Option<RuntimeLayoutContract>,
        inputs: &mut MemoryInputs<'_>,
    ) -> Result<Option<(u64, u64, Vec<u64>)>, String> {
        if self.address.evaluate(inputs)?.is_none() {
            return Ok(None);
        }
        let plan = object_layout_plan(self.owner.collection(), self.ty, runtime)?;
        let Some(size) = self
            .value_expression(&plan.layout().size, runtime)?
            .evaluate(inputs)?
        else {
            return Ok(None);
        };
        let Some(align) = self
            .value_expression(&plan.layout().align, runtime)?
            .alignment()
            .evaluate(inputs)?
        else {
            return Ok(None);
        };
        let offsets = plan
            .members
            .iter()
            .map(|member| {
                self.value_expression(&member.offset, runtime)?
                    .evaluate(inputs)
            })
            .collect::<Result<Option<Vec<_>>, String>>()?;
        Ok(offsets.map(|offsets| (size, align, offsets)))
    }

    fn same_owner(&self, ty: &OwnedType) -> Result<(), String> {
        if !self.owner.same_collection(ty) {
            return Err("debug type projection changed its function's type owner".into());
        }
        Ok(())
    }

    fn validate_metadata(&self) -> Result<(), String> {
        let mut id = self.ty;
        loop {
            let node = self.owner.collection().get(id)?;
            if node.layout.sized {
                return if self.metadata.is_none() {
                    Ok(())
                } else {
                    Err("sized debug object unexpectedly carries metadata".into())
                };
            }
            match &node.shape {
                Shape::Aggregate {
                    fields,
                    tail_field: Some(tail),
                    ..
                } => id = fields[*tail].ty,
                Shape::Pattern { base } => id = *base,
                Shape::Slice { .. } | Shape::String => {
                    return if self.metadata_meaning() == Some(MetadataMeaning::Length) {
                        Ok(())
                    } else {
                        Err("debug slice/string lacks its actual unsigned length".into())
                    };
                }
                Shape::Dynamic => {
                    return if matches!(
                        self.metadata_meaning(),
                        Some(MetadataMeaning::RuntimeAddress { .. })
                    ) {
                        Ok(())
                    } else {
                        Err("debug dynamic object lacks its runtime layout pointer".into())
                    };
                }
                _ => return Err("unsized debug type has no metadata interpretation".into()),
            }
        }
    }

    fn value_expression(
        &self,
        expression: &LayoutExpr,
        runtime: Option<RuntimeLayoutContract>,
    ) -> Result<ValueRecipe, String> {
        let mut values = HashMap::<*const LayoutExpr, ValueRecipe>::new();
        let mut work = vec![(expression, false)];
        while let Some((expression, finish)) = work.pop() {
            if !finish {
                work.push((expression, true));
                match expression {
                    LayoutExpr::Read { base, .. } => work.push((base, false)),
                    LayoutExpr::Add(a, b)
                    | LayoutExpr::Mul(a, b)
                    | LayoutExpr::Min(a, b)
                    | LayoutExpr::Max(a, b)
                    | LayoutExpr::AlignUp(a, b) => {
                        work.push((b, false));
                        work.push((a, false));
                    }
                    _ => {}
                }
                continue;
            }
            let get = |child: &LayoutExpr| values[&(child as *const LayoutExpr)].clone();
            let value = match expression {
                LayoutExpr::Constant(value) => ValueRecipe::constant(*value),
                LayoutExpr::Metadata => self
                    .metadata
                    .as_ref()
                    .ok_or("debug layout lacks its actual metadata source")?
                    .value
                    .clone(),
                LayoutExpr::Read {
                    base,
                    offset,
                    bytes,
                } => {
                    let source = self
                        .metadata
                        .as_ref()
                        .ok_or("debug runtime layout lacks metadata")?;
                    let MetadataMeaning::RuntimeAddress { address_space } = source.meaning else {
                        return Err("debug runtime layout metadata is not an address".into());
                    };
                    let contract =
                        runtime.ok_or("debug runtime layout lacks its compiler slot contract")?;
                    if address_space != contract.metadata_address_space {
                        return Err("debug runtime read changed metadata address space".into());
                    }
                    let value = get(base)
                        .offset(*offset)
                        .read(address_space, u64::from(*bytes))?;
                    if *offset == contract.align.offset && *bytes == contract.align.bytes {
                        value.alignment()
                    } else {
                        value
                    }
                }
                LayoutExpr::Add(a, b) => get(a).binary(Operation::Add, get(b)),
                LayoutExpr::Mul(a, b) => get(a).binary(Operation::Multiply, get(b)),
                LayoutExpr::Min(a, b) => get(a).binary(Operation::Minimum, get(b)),
                LayoutExpr::Max(a, b) => get(a).binary(Operation::Maximum, get(b)),
                LayoutExpr::AlignUp(a, b) => get(a).binary(Operation::AlignUp, get(b).alignment()),
            };
            values.insert(expression as *const LayoutExpr, value);
        }
        values
            .remove(&(expression as *const LayoutExpr))
            .ok_or_else(|| "debug layout expression was not constructed".into())
    }
}

#[cfg(test)]
#[path = "materialized/tests.rs"]
mod tests;

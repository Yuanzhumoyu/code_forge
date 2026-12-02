//! 直接发射持有的 rustc 类型集合。类型模板使用当前对象，
//! 绑定的动态视图保留自身描述符的 metadata 表达式。

use super::collection::{
    Carrier, FloatRepresentation, FunctionSignature, Primitive, Representation, ScalarKind, Shape,
    Tag, TagEncoding, TypeId,
};
use super::die::{Attribute, DieId, UnitWriter};
use super::instances::{FunctionDebug, OwnedType};
use super::materialized::MaterializedContext;
use super::object_layout::object_layout_plan;
use super::target::DwarfAddressSpaces;
use super::types::{ByteOrder, ExpressionEncoding, LayoutExpr, ValueInputs};
use std::collections::HashMap;

struct Task {
    id: DieId,
    context: MaterializedContext,
    bound: bool,
}

pub(super) struct TypeWriter<'a> {
    unit: &'a mut UnitWriter,
    function: &'a FunctionDebug,
    spaces: &'a DwarfAddressSpaces,
    encoding: ExpressionEncoding,
    templates: HashMap<(TypeId, u32), DieId>,
    pending: Vec<Task>,
    roots: Vec<DieId>,
}

impl<'a> TypeWriter<'a> {
    pub fn new(
        unit: &'a mut UnitWriter,
        function: &'a FunctionDebug,
        spaces: &'a DwarfAddressSpaces,
        encoding: ExpressionEncoding,
    ) -> Self {
        Self {
            unit,
            function,
            spaces,
            encoding,
            templates: HashMap::new(),
            pending: Vec::new(),
            roots: Vec::new(),
        }
    }

    fn request(&mut self, context: MaterializedContext, bound: bool) -> DieId {
        let ty = (context.ty().in_collection().1, context.address_space());
        if !bound && let Some(id) = self.templates.get(&ty) {
            return id.clone();
        }
        let id = self.unit.reserve();
        if !bound {
            self.templates.insert(ty, id.clone());
        }
        self.roots.push(id.clone());
        self.pending.push(Task {
            id: id.clone(),
            context,
            bound,
        });
        id
    }

    fn template(&mut self, ty: OwnedType, address_space: u32) -> DieId {
        self.request(MaterializedContext::from_type(ty, address_space), false)
    }

    pub fn source(&mut self, context: MaterializedContext) -> Result<DieId, String> {
        if !self.function.owns(&context.ty()) {
            return Err("debug type writer received another function's type owner".into());
        }
        let bound = !context.node().layout.sized;
        let context = if bound {
            context
        } else {
            MaterializedContext::from_type(context.ty(), context.address_space())
        };
        let root = self.request(context, bound);
        while let Some(task) = self.pending.pop() {
            self.emit(task)?;
        }
        Ok(root)
    }

    pub fn finish(self) -> Vec<DieId> {
        self.roots
    }

    /// 函数签名只有类型，没有某次调用的描述符；不生成绑定到帧的动态视图。
    pub fn signature(
        &mut self,
        signature: &FunctionSignature,
    ) -> Result<super::signatures::SignatureTypes, String> {
        let mut request =
            |id| Ok::<_, String>(self.template(self.function.owned_type(id)?, self.spaces.default));
        let output = signature.output.map(&mut request).transpose()?;
        let inputs = signature
            .inputs
            .iter()
            .copied()
            .map(request)
            .collect::<Result<_, _>>()?;
        while let Some(task) = self.pending.pop() {
            self.emit(task)?;
        }
        Ok(super::signatures::SignatureTypes {
            output,
            inputs,
            variadic: signature.variadic,
        })
    }

    fn owned_child(context: &MaterializedContext, ty: TypeId) -> Result<OwnedType, String> {
        context.ty().with_id(ty)
    }

    fn child(
        &mut self,
        context: &MaterializedContext,
        index: usize,
        ty: TypeId,
        bound: bool,
    ) -> Result<DieId, String> {
        let child = Self::owned_child(context, ty)?;
        if child.node().layout.sized || !bound {
            return Ok(self.template(child, context.address_space()));
        }
        let view = context.field(index, self.function.runtime_contract(context))?;
        Ok(self.request(view, true))
    }

    fn property(
        &self,
        attributes: &mut Vec<(u64, Attribute)>,
        name: u64,
        expression: &LayoutExpr,
        context: &MaterializedContext,
    ) -> Result<(), String> {
        if let Some(value) = constant_value(expression)? {
            attributes.push((name, Attribute::Unsigned(value)));
        } else if context.metadata_meaning().is_some() {
            let property = if name == 0x38 {
                super::materialized::LayoutProperty::MemberLocation
            } else {
                super::materialized::LayoutProperty::Value
            };
            if let Some(bytes) = context.layout_expression(
                expression,
                self.function.runtime_contract(context),
                self.encoding,
                self.spaces.default,
                property,
            )? {
                attributes.push((name, Attribute::expression(bytes)));
            }
        }
        Ok(())
    }

    fn layout(
        &self,
        attributes: &mut Vec<(u64, Attribute)>,
        context: &MaterializedContext,
    ) -> Result<(), String> {
        let node = context.node();
        if node.layout.sized {
            attributes.push((0x0b, Attribute::Unsigned(node.layout.bytes)));
            attributes.push((0x88, Attribute::Unsigned(node.layout.align)));
            return Ok(());
        }
        // 裸动态类型模板没有描述符，不能把静态前缀大小当作完整对象大小。
        if context.metadata_meaning().is_none() {
            if !matches!(node.shape, Shape::Dynamic | Shape::Opaque { .. }) {
                attributes.push((0x88, Attribute::Unsigned(node.layout.align)));
            }
            return Ok(());
        }
        let plan = object_layout_plan(
            context.ty().collection(),
            context.ty().in_collection().1,
            self.function.runtime_contract(context),
        )?;
        self.property(attributes, 0x0b, &plan.layout().size, context)?;
        if let Some(align) = constant_value(&plan.layout().align)? {
            if !align.is_power_of_two() {
                return Err("debug alignment is invalid".into());
            }
            attributes.push((0x88, Attribute::Unsigned(align)));
        }
        // 变量位置或字段位置已提供对象地址；类型只描述布局及自身 metadata。
        // 再发布 data_location 会把同一地址重复绑定到类型，妨碍不可用值的字段访问。
        Ok(())
    }

    fn define_leaf(
        &mut self,
        tag: u64,
        attributes: Vec<(u64, Attribute)>,
    ) -> Result<DieId, String> {
        let id = self.unit.reserve();
        self.unit.define(&id, tag, attributes, Vec::new())?;
        Ok(id)
    }

    fn scalar(&mut self, name: String, carrier: &Carrier) -> Result<DieId, String> {
        let mut attributes = vec![
            (0x03, Attribute::Text(name)),
            (0x0b, Attribute::Unsigned(carrier.bytes)),
        ];
        let encoding = match &carrier.primitive {
            Primitive::Integer { signed: true } => 5,
            Primitive::Integer { signed: false } => 7,
            Primitive::Pointer { .. } => 1,
            Primitive::Float(FloatRepresentation::Ieee) => 4,
            other => {
                attributes.push((
                    0x5a,
                    Attribute::Text(format!(
                        "target scalar representation {other:?} needs a debugger encoding contract"
                    )),
                ));
                let id = self.define_leaf(0x13, attributes)?;
                self.roots.push(id.clone());
                return Ok(id);
            }
        };
        attributes.push((0x3e, Attribute::Unsigned(encoding)));
        let id = self.define_leaf(0x24, attributes)?;
        self.roots.push(id.clone());
        Ok(id)
    }

    fn address_class(
        &self,
        attributes: &mut Vec<(u64, Attribute)>,
        space: u32,
    ) -> Result<(), String> {
        if space != self.spaces.default {
            attributes.push((
                0x33,
                Attribute::Unsigned(
                    *self
                        .spaces
                        .classes
                        .get(&space)
                        .ok_or("debug pointer lacks a target DWARF address-class mapping")?,
                ),
            ));
        }
        Ok(())
    }

    fn member(
        &mut self,
        context: &MaterializedContext,
        index: usize,
        name: String,
        ty: TypeId,
        offset: LayoutExpr,
        bound: bool,
    ) -> Result<DieId, String> {
        let child = self.child(context, index, ty, bound)?;
        let mut attributes = vec![
            (0x03, Attribute::Text(name)),
            (0x49, Attribute::Reference(child)),
        ];
        self.property(&mut attributes, 0x38, &offset, context)?;
        self.define_leaf(0x0d, attributes)
    }

    fn emit(&mut self, task: Task) -> Result<(), String> {
        let context = task.context;
        let node = context.node().clone();
        let mut attributes = vec![(0x03, Attribute::Text(node.name.clone()))];
        self.layout(&mut attributes, &context)?;
        let mut children = Vec::new();
        let tag = match &node.shape {
            Shape::Scalar(kind) => {
                let encoding = match kind {
                    ScalarKind::Boolean => 2,
                    ScalarKind::Character => 0x10,
                    ScalarKind::Signed => 5,
                    ScalarKind::Unsigned => 7,
                    ScalarKind::Float => 4,
                };
                let unusual = matches!(&node.layout.representation,
                    Representation::Scalar(Carrier { primitive: Primitive::Float(value), .. }) if *value != FloatRepresentation::Ieee);
                if unusual {
                    attributes.push((
                        0x5a,
                        Attribute::Text(format!(
                            "target float representation {:?} needs a debugger encoding contract",
                            node.layout.representation
                        )),
                    ));
                    0x13
                } else {
                    attributes.push((0x3e, Attribute::Unsigned(encoding)));
                    0x24
                }
            }
            Shape::Pointer { pointee, .. } => {
                let (first, second) = match &node.layout.representation {
                    Representation::Scalar(first) => (first, None),
                    Representation::Pair {
                        first,
                        second,
                        second_offset,
                    } => (first, Some((second, *second_offset))),
                    _ => return Err("debug pointer has no target representation".into()),
                };
                let Primitive::Pointer { address_space } = first.primitive else {
                    return Err("debug pointer has no address carrier".into());
                };
                let child = if second.is_some() {
                    match &Self::owned_child(&context, *pointee)?.node().shape {
                        Shape::Slice { element, .. } => {
                            self.template(Self::owned_child(&context, *element)?, address_space)
                        }
                        Shape::String => self.scalar(
                            "u8".into(),
                            &Carrier {
                                primitive: Primitive::Integer { signed: false },
                                bytes: 1,
                            },
                        )?,
                        _ => self.template(Self::owned_child(&context, *pointee)?, address_space),
                    }
                } else {
                    self.template(Self::owned_child(&context, *pointee)?, address_space)
                };
                if let Some((metadata, offset)) = second {
                    let mut data_attributes = vec![
                        (0x0b, Attribute::Unsigned(first.bytes)),
                        (0x49, Attribute::Reference(child)),
                    ];
                    self.address_class(&mut data_attributes, address_space)?;
                    let data = self.define_leaf(0x0f, data_attributes)?;
                    self.roots.push(data.clone());
                    children.push(self.define_leaf(
                        0x0d,
                        vec![
                            (0x03, Attribute::Text("data_ptr".into())),
                            (0x49, Attribute::Reference(data)),
                            (0x38, Attribute::Unsigned(0)),
                        ],
                    )?);
                    let metadata_name = match metadata.primitive {
                        Primitive::Integer { signed: false } => "length",
                        Primitive::Pointer { .. } => "vtable",
                        _ => return Err("debug descriptor metadata has no semantic meaning".into()),
                    };
                    let metadata = self.scalar(metadata_name.into(), metadata)?;
                    children.push(self.define_leaf(
                        0x0d,
                        vec![
                            (0x03, Attribute::Text(metadata_name.into())),
                            (0x49, Attribute::Reference(metadata)),
                            (0x38, Attribute::Unsigned(offset)),
                        ],
                    )?);
                    // 切片描述符采用 Rust 标准双字段表示。调试器使用当前元素
                    // 自身的 data_ptr 和 length 构造数组视图，同样支持描述符
                    // 数组及指向描述符的引用。
                    0x13
                } else {
                    attributes.push((0x49, Attribute::Reference(child)));
                    self.address_class(&mut attributes, address_space)?;
                    // Rust 引用在 DWARF 中保留指针值语义；DW_TAG_reference_type
                    // 会让 GDB 在 Rust 自身解引用前先执行 C++ 隐式解引用。
                    0x0f
                }
            }
            Shape::Function { signature } => {
                let mut signature_attributes = vec![(0x27, Attribute::Flag(true))]; // 完整函数原型
                if let Some(output) = signature.output {
                    let output = self.template(
                        Self::owned_child(&context, output)?,
                        context.address_space(),
                    );
                    signature_attributes.push((0x49, Attribute::Reference(output)));
                }
                let mut parameters =
                    Vec::with_capacity(signature.inputs.len() + usize::from(signature.variadic));
                for input in &signature.inputs {
                    let input = self.template(
                        Self::owned_child(&context, *input)?,
                        context.address_space(),
                    );
                    parameters
                        .push(self.define_leaf(0x05, vec![(0x49, Attribute::Reference(input))])?);
                }
                if signature.variadic {
                    parameters.push(self.define_leaf(0x18, Vec::new())?);
                }
                let signature_id = self.unit.reserve();
                self.unit
                    .define(&signature_id, 0x15, signature_attributes, parameters)?;
                self.roots.push(signature_id.clone());
                attributes.push((0x49, Attribute::Reference(signature_id)));
                if let Representation::Scalar(Carrier {
                    primitive: Primitive::Pointer { address_space },
                    ..
                }) = node.layout.representation
                {
                    self.address_class(&mut attributes, address_space)?;
                }
                0x0f
            }
            Shape::Aggregate { fields, union, .. } => {
                let plan = if node.layout.sized || context.metadata_meaning().is_some() {
                    Some(object_layout_plan(
                        context.ty().collection(),
                        context.ty().in_collection().1,
                        self.function.runtime_contract(&context),
                    )?)
                } else {
                    None
                };
                for (index, field) in fields.iter().enumerate() {
                    let offset = plan.as_ref().map(|plan| plan.members[index].offset.clone());
                    // 未绑定描述符的动态尾字段，其偏移也可能依赖运行时布局。
                    let child = self.child(&context, index, field.ty, task.bound)?;
                    let mut member = vec![
                        (0x03, Attribute::Text(field.name.clone())),
                        (0x49, Attribute::Reference(child)),
                    ];
                    if let Some(offset) = offset {
                        self.property(&mut member, 0x38, &offset, &context)?;
                    } else if context.ty().collection().get(field.ty)?.layout.sized {
                        member.push((0x38, Attribute::Unsigned(field.offset)));
                    }
                    children.push(self.define_leaf(0x0d, member)?);
                }
                if *union { 0x17 } else { 0x13 }
            }
            Shape::Array {
                element, stride, ..
            }
            | Shape::Slice { element, stride } => {
                let child = self.template(
                    Self::owned_child(&context, *element)?,
                    context.address_space(),
                );
                attributes.extend([
                    (0x49, Attribute::Reference(child)),
                    (0x51, Attribute::Unsigned(*stride)),
                    (0x09, Attribute::Unsigned(0)),
                ]);
                let count = match &node.shape {
                    Shape::Array { count, .. } => LayoutExpr::Constant(*count),
                    _ => LayoutExpr::Metadata,
                };
                let mut range = vec![(0x22, Attribute::Unsigned(0))];
                self.property(&mut range, 0x37, &count, &context)?;
                children.push(self.define_leaf(0x21, range)?);
                0x01
            }
            Shape::String => {
                let byte = self.scalar(
                    "u8".into(),
                    &Carrier {
                        primitive: Primitive::Integer { signed: false },
                        bytes: 1,
                    },
                )?;
                attributes.extend([
                    (0x49, Attribute::Reference(byte)),
                    (0x51, Attribute::Unsigned(1)),
                ]);
                let mut range = vec![(0x22, Attribute::Unsigned(0))];
                self.property(&mut range, 0x37, &LayoutExpr::Metadata, &context)?;
                children.push(self.define_leaf(0x21, range)?);
                0x01
            }
            Shape::Enumeration {
                variants,
                semantic_discriminant,
                tag,
            } => {
                if variants.iter().all(|variant| variant.fields.is_empty()) {
                    let base = Self::owned_child(&context, *semantic_discriminant)?;
                    attributes.push((
                        0x49,
                        Attribute::Reference(self.template(base.clone(), context.address_space())),
                    ));
                    for variant in variants {
                        let value = integer_attribute(
                            variant.discriminant_bits,
                            &base.node().layout.representation,
                            self.encoding.byte_order,
                        )?;
                        children.push(self.define_leaf(
                            0x28,
                            vec![(0x03, Attribute::Text(variant.name.clone())), (0x1c, value)],
                        )?);
                    }
                    0x04
                } else {
                    let mut part_attributes = Vec::new();
                    let mut variant_children = Vec::new();
                    if let Tag::Multiple {
                        carrier, offset, ..
                    } = tag
                    {
                        let ty = self.scalar("discriminant".into(), carrier)?;
                        let discr = self.define_leaf(
                            0x0d,
                            vec![
                                (0x03, Attribute::Text("discriminant".into())),
                                (0x49, Attribute::Reference(ty)),
                                (0x38, Attribute::Unsigned(*offset)),
                                (0x34, Attribute::Flag(true)),
                            ],
                        )?;
                        part_attributes.push((0x15, Attribute::Reference(discr.clone())));
                        variant_children.push(discr);
                    }
                    for variant in variants.iter().filter(|variant| !variant.uninhabited) {
                        let mut variant_attributes = Vec::new();
                        if let Tag::Multiple {
                            carrier, encoding, ..
                        } = tag
                        {
                            let value = match encoding {
                                TagEncoding::Direct => Some(variant.discriminant_bits),
                                TagEncoding::Niche {
                                    start,
                                    first,
                                    last,
                                    untagged,
                                } => {
                                    if variant.index == *untagged {
                                        None
                                    } else if (*first..=*last).contains(&variant.index) {
                                        Some(start.wrapping_add(u128::from(variant.index - first)))
                                    } else {
                                        return Err("debug niche variant is outside its physical tag contract".into());
                                    }
                                }
                            };
                            if let Some(value) = value {
                                variant_attributes.push((
                                    0x16,
                                    integer_attribute(
                                        value,
                                        &Representation::Scalar(carrier.clone()),
                                        self.encoding.byte_order,
                                    )?,
                                ));
                            }
                        }
                        let selected = context.downcast(variant.index)?;
                        let mut members = Vec::new();
                        for (index, field) in variant.fields.iter().enumerate() {
                            members.push(self.member(
                                &selected,
                                index,
                                field.name.clone(),
                                field.ty,
                                LayoutExpr::Constant(field.offset),
                                task.bound,
                            )?);
                        }
                        // Rust 调试器将每个变体视作一个具名成员，成员引用独立的载荷结构。
                        // 载荷结构保持枚举的完整大小及对齐，字段偏移仍相对原对象。
                        let mut payload_attributes =
                            vec![(0x03, Attribute::Text(variant.name.clone()))];
                        self.layout(&mut payload_attributes, &context)?;
                        let payload = self.unit.reserve();
                        self.unit
                            .define(&payload, 0x13, payload_attributes, members)?;
                        children.push(payload.clone());
                        let member = self.define_leaf(
                            0x0d,
                            vec![
                                (0x03, Attribute::Text(variant.name.clone())),
                                (0x49, Attribute::Reference(payload)),
                                (0x38, Attribute::Unsigned(0)),
                            ],
                        )?;
                        let id = self.unit.reserve();
                        self.unit
                            .define(&id, 0x19, variant_attributes, vec![member])?;
                        variant_children.push(id);
                    }
                    let part = self.unit.reserve();
                    self.unit
                        .define(&part, 0x33, part_attributes, variant_children)?;
                    children.push(part);
                    0x13
                }
            }
            Shape::Pattern { base } => {
                attributes.push((
                    0x49,
                    Attribute::Reference(
                        self.template(Self::owned_child(&context, *base)?, context.address_space()),
                    ),
                ));
                0x16
            }
            Shape::Dynamic => {
                attributes.push((
                    0x5a,
                    Attribute::Text(
                        "runtime layout available; concrete implementor fields are not collected"
                            .into(),
                    ),
                ));
                0x13
            }
            Shape::Opaque { reason } => {
                attributes.push((0x5a, Attribute::Text(reason.clone())));
                0x13
            }
        };
        self.unit.define(&task.id, tag, attributes, children)
    }
}

fn constant_value(expression: &LayoutExpr) -> Result<Option<u64>, String> {
    let mut work = vec![expression];
    while let Some(expression) = work.pop() {
        match expression {
            LayoutExpr::Metadata | LayoutExpr::Read { .. } => return Ok(None),
            LayoutExpr::Constant(_) => {}
            LayoutExpr::Add(a, b)
            | LayoutExpr::Mul(a, b)
            | LayoutExpr::Min(a, b)
            | LayoutExpr::Max(a, b)
            | LayoutExpr::AlignUp(a, b) => {
                work.push(b);
                work.push(a);
            }
        }
    }
    let mut read = |_, _| Err("constant debug layout must not read memory".into());
    expression
        .evaluate(&mut ValueInputs {
            metadata: None,
            value_bits: 64,
            read: &mut read,
        })
        .map(Some)
}

fn integer_attribute(
    bits: u128,
    representation: &Representation,
    order: ByteOrder,
) -> Result<Attribute, String> {
    let Representation::Scalar(carrier) = representation else {
        return Err("debug discriminant has no scalar representation".into());
    };
    let width = u32::try_from(
        carrier
            .bytes
            .checked_mul(8)
            .ok_or("debug discriminant width overflows")?,
    )
    .map_err(|_| "debug discriminant width overflows")?;
    if width == 0 || width > 128 {
        return Err("debug discriminant needs a wider value carrier".into());
    }
    let bits = bits & (u128::MAX >> (128 - width));
    let signed = matches!(carrier.primitive, Primitive::Integer { signed: true });
    if width <= 64 {
        return Ok(if signed {
            Attribute::Signed(((bits << (128 - width)) as i128 >> (128 - width)) as i64)
        } else {
            Attribute::Unsigned(bits as u64)
        });
    }
    let bytes = match order {
        ByteOrder::Little => bits.to_le_bytes()[..carrier.bytes as usize].to_vec(),
        ByteOrder::Big => bits.to_be_bytes()[16 - carrier.bytes as usize..].to_vec(),
    };
    Ok(Attribute::Block(bytes))
}

#[cfg(test)]
#[path = "type_writer/tests.rs"]
mod tests;

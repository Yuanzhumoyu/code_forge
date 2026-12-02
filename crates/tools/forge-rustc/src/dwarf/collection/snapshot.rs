//! rustc 查询结束后仍可由函数任务持有的完整类型快照。
//! 名称只用于显示；所有引用只能在持有该快照的集合中解释。

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeId(pub(crate) u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FloatRepresentation {
    Ieee,
    BFloat,
    X87ExplicitInteger,
    DoubleDouble,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Primitive {
    Integer { signed: bool },
    Float(FloatRepresentation),
    Pointer { address_space: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Carrier {
    pub primitive: Primitive,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Representation {
    Scalar(Carrier),
    Pair {
        first: Carrier,
        second: Carrier,
        second_offset: u64,
    },
    Vector {
        element: Carrier,
        lanes: u32,
    },
    /// 完整长度取决于运行时 vscale，minimum_lanes 不能当作实际元素数。
    ScalableVector {
        element: Carrier,
        minimum_lanes: u32,
        vectors: u8,
    },
    Memory,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// sized=false 时仅为 rustc 给出的静态布局前缀，绝非完整对象大小。
    pub bytes: u64,
    pub align: u64,
    pub sized: bool,
    pub representation: Representation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub ty: TypeId,
    pub offset: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variant {
    pub name: String,
    pub index: u32,
    /// 完整原始位模式；有符号解释由 semantic_discriminant 类型给出。
    pub discriminant_bits: u128,
    pub fields: Vec<Field>,
    pub uninhabited: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TagEncoding {
    Direct,
    Niche {
        start: u128,
        first: u32,
        last: u32,
        untagged: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tag {
    Empty,
    Single {
        variant: u32,
    },
    Multiple {
        carrier: Carrier,
        offset: u64,
        encoding: TagEncoding,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScalarKind {
    Boolean,
    Character,
    Signed,
    Unsigned,
    Float,
}

/// 可调用对象的源码签名；参数保持声明顺序。
/// 引用的参数、结果及递归类型均由同一个类型集合持有。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FunctionSignature {
    pub output: Option<TypeId>,
    pub inputs: Vec<TypeId>,
    pub variadic: bool,
}

impl FunctionSignature {
    /// 签名编号只在所属类型集合内有效，包括不需要运行时存储的类型。
    pub fn validate(&self, collection: &TypeCollection) -> Result<(), String> {
        for id in self.output.iter().chain(&self.inputs) {
            collection.get(*id)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    Scalar(ScalarKind),
    Pointer {
        pointee: TypeId,
        reference: bool,
        mutable: bool,
    },
    Function {
        signature: FunctionSignature,
    },
    Array {
        element: TypeId,
        count: u64,
        stride: u64,
    },
    Slice {
        element: TypeId,
        stride: u64,
    },
    String,
    Aggregate {
        fields: Vec<Field>,
        union: bool,
        packed_align: Option<u64>,
        tail_field: Option<usize>,
    },
    Enumeration {
        variants: Vec<Variant>,
        semantic_discriminant: TypeId,
        tag: Tag,
    },
    Dynamic,
    Pattern {
        base: TypeId,
    },
    Opaque {
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeNode {
    pub name: String,
    pub layout: Layout,
    pub shape: Shape,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeCollection {
    pub roots: Vec<TypeId>,
    pub nodes: Vec<TypeNode>,
}

impl TypeCollection {
    pub fn get(&self, ty: TypeId) -> Result<&TypeNode, String> {
        self.nodes
            .get(ty.0 as usize)
            .ok_or_else(|| "debug type ID is outside its owned collection".into())
    }

    pub fn validate(&self) -> Result<(), String> {
        u32::try_from(self.nodes.len()).map_err(|_| "debug collection exceeds ID capacity")?;
        for root in &self.roots {
            self.get(*root)?;
        }
        for node in &self.nodes {
            if node.name.as_bytes().contains(&0) || !node.layout.align.is_power_of_two() {
                return Err("debug type has an invalid name or target alignment".into());
            }
            match &node.layout.representation {
                Representation::Scalar(value) => {
                    if value.bytes == 0 || value.bytes > node.layout.bytes {
                        return Err("debug scalar exceeds its actual object".into());
                    }
                }
                Representation::Pair {
                    first,
                    second,
                    second_offset,
                } => {
                    if first.bytes == 0
                        || second.bytes == 0
                        || first.bytes > *second_offset
                        || second_offset
                            .checked_add(second.bytes)
                            .is_none_or(|end| end > node.layout.bytes)
                    {
                        return Err(
                            "debug scalar pair exceeds or overlaps its actual storage".into()
                        );
                    }
                }
                Representation::Vector { element, lanes } => {
                    if element
                        .bytes
                        .checked_mul(u64::from(*lanes))
                        .is_none_or(|size| size > node.layout.bytes)
                    {
                        return Err("debug vector lanes exceed target storage".into());
                    }
                }
                Representation::Memory => {}
                Representation::ScalableVector {
                    element,
                    minimum_lanes,
                    vectors,
                } => {
                    if element.bytes == 0
                        || *minimum_lanes == 0
                        || *vectors == 0
                        || node.layout.sized
                    {
                        return Err("scalable debug vector requires dynamic extent and nonzero carrier geometry".into());
                    }
                }
            }
            match &node.shape {
                Shape::Pointer { pointee, .. } => {
                    self.get(*pointee)?;
                    let first = match &node.layout.representation {
                        Representation::Scalar(value) => value,
                        Representation::Pair { first, .. } => first,
                        _ => return Err("debug pointer has no target pointer carrier".into()),
                    };
                    if !matches!(first.primitive, Primitive::Pointer { .. }) {
                        return Err("debug pointer carrier is not an address".into());
                    }
                }
                Shape::Function { signature } => {
                    signature.validate(self)?;
                    // FnDef 是零大小函数项，FnPtr 使用目标代码指针布局。
                    // 签名引用不参与按值包含关系，因此允许递归可调用类型。
                    let code_pointer = matches!(
                        &node.layout.representation,
                        Representation::Scalar(Carrier {
                            primitive: Primitive::Pointer { .. },
                            ..
                        })
                    );
                    let function_item = node.layout.bytes == 0
                        && matches!(&node.layout.representation, Representation::Memory);
                    if !node.layout.sized || !(code_pointer || function_item) {
                        return Err(
                            "debug callable has neither function-item nor code-pointer storage"
                                .into(),
                        );
                    }
                }
                Shape::Array {
                    element,
                    count,
                    stride,
                } => {
                    let element = self.get(*element)?;
                    if !element.layout.sized
                        || element.layout.bytes > *stride
                        || count.checked_mul(*stride) != Some(node.layout.bytes)
                    {
                        return Err(
                            "debug array does not preserve element storage and exact count".into(),
                        );
                    }
                }
                Shape::Slice { element, stride } => {
                    let element = self.get(*element)?;
                    if node.layout.sized || !element.layout.sized || element.layout.bytes > *stride
                    {
                        return Err("debug slice has invalid static element geometry".into());
                    }
                }
                Shape::Aggregate {
                    fields,
                    union,
                    packed_align,
                    tail_field,
                } => {
                    if packed_align.is_some_and(|align| !align.is_power_of_two()) {
                        return Err("debug packed alignment is invalid".into());
                    }
                    if tail_field.is_some_and(|index| index >= fields.len()) {
                        return Err("debug aggregate tail is outside its field list".into());
                    }
                    if node.layout.sized == tail_field.is_some() {
                        return Err("debug aggregate sized flag and dynamic tail differ".into());
                    }
                    if let Some(index) = tail_field
                        && (*union
                            || *index + 1 != fields.len()
                            || self.get(fields[*index].ty)?.layout.sized)
                    {
                        return Err(
                            "debug aggregate tail is not an actual final unsized field".into()
                        );
                    }
                    for (index, field) in fields.iter().enumerate() {
                        let child = self.get(field.ty)?;
                        if field.name.as_bytes().contains(&0) || (*union && field.offset != 0) {
                            return Err(
                                "debug aggregate member has an invalid name or union offset".into(),
                            );
                        }
                        if !child.layout.sized && *tail_field != Some(index) {
                            return Err(
                                "debug unsized member lacks an explicit tail identity".into()
                            );
                        }
                        if node.layout.sized
                            && field
                                .offset
                                .checked_add(child.layout.bytes)
                                .is_none_or(|end| end > node.layout.bytes)
                        {
                            return Err("debug member exceeds its complete target object".into());
                        }
                    }
                }
                Shape::Enumeration {
                    variants,
                    semantic_discriminant,
                    tag,
                } => {
                    self.get(*semantic_discriminant)?;
                    for variant in variants {
                        if variant.name.as_bytes().contains(&0) {
                            return Err("invalid debug variant name".into());
                        }
                        for field in &variant.fields {
                            let child = self.get(field.ty)?;
                            if field.name.as_bytes().contains(&0)
                                || (!variant.uninhabited
                                    && field
                                        .offset
                                        .checked_add(child.layout.bytes)
                                        .is_none_or(|end| end > node.layout.bytes))
                            {
                                return Err("debug variant member exceeds its target object".into());
                            }
                        }
                    }
                    if let Tag::Multiple {
                        carrier, offset, ..
                    } = tag
                        && offset
                            .checked_add(carrier.bytes)
                            .is_none_or(|end| end > node.layout.bytes)
                    {
                        return Err("debug enum tag exceeds actual target storage".into());
                    }
                }
                Shape::Pattern { base } => {
                    self.get(*base)?;
                }
                Shape::String | Shape::Dynamic if node.layout.sized => {
                    return Err("dynamic debug shape was incorrectly marked sized".into());
                }
                _ => {}
            }
        }
        // 指针边不参与按值包含关系；保留递归指针，同时拒绝非法按值循环。
        let mut states = vec![0u8; self.nodes.len()];
        for root in 0..self.nodes.len() {
            let mut work = vec![(TypeId(root as u32), false)];
            while let Some((id, exit)) = work.pop() {
                let index = id.0 as usize;
                if exit {
                    states[index] = 2;
                    continue;
                }
                if states[index] == 2 {
                    continue;
                }
                if states[index] == 1 {
                    return Err("debug type collection contains an inline cycle".into());
                }
                states[index] = 1;
                work.push((id, true));
                let children: Vec<_> = match &self.get(id)?.shape {
                    Shape::Aggregate { fields, .. } => {
                        fields.iter().map(|field| field.ty).collect()
                    }
                    Shape::Array { element, .. } | Shape::Slice { element, .. } => vec![*element],
                    Shape::Pattern { base } => vec![*base],
                    Shape::Enumeration { variants, .. } => variants
                        .iter()
                        .flat_map(|variant| variant.fields.iter().map(|field| field.ty))
                        .collect(),
                    _ => Vec::new(),
                };
                work.extend(children.into_iter().rev().map(|child| (child, false)));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

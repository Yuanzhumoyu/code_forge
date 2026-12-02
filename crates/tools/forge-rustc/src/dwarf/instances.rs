//! 函数任务拥有变量及其类型集合，图内编号不能脱离共同所有者解释。
//! 实际存储布局决定对象指针和 metadata 槽；最终帧表只解析本函数对象。

use super::collection::{
    Carrier, FunctionSignature, Layout, Primitive, Representation, Shape, TypeCollection, TypeId,
};
use super::materialized::{MaterializedContext, MetadataMeaning};
use super::object_layout::RuntimeLayoutContract;
use super::scopes::{Declaration, Scope, ScopeTree};
use super::target::DwarfAddressSpaces;
use super::types::ExpressionEncoding;
use super::types::{DebugLocation, ObjectAddress, ScalarSlot, StorageLocation};
use super::values::{ConstantValue, Expression, Piece};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub enum StorageView {
    Direct {
        object: u32,
        offset: u64,
        storage: Layout,
    },
    /// 不定长源对象的 Alloca 保存其宽指针，源对象本体由调用方持有。
    Indirect {
        object: u32,
        storage: Layout,
    },
    Unavailable,
}

/// 源码名称属于存储上的投影视图；根编号只能在所属函数中解释。
#[derive(Clone, Debug)]
pub struct SourceVariable {
    pub name: String,
    /// MIR 在内联后仍保留原函数的参数序号。
    pub argument_index: Option<u16>,
    /// 源码作用域参与变量身份，存储根不决定作用域。
    pub scope: usize,
    pub declaration: Declaration,
    pub description: SourceDescription,
}

#[derive(Clone, Debug)]
pub enum SourceDescription {
    Whole(SourceValue),
    Composite {
        root: usize,
        fragments: Vec<SourceFragment>,
    },
}

#[derive(Clone, Debug)]
pub struct SourceFragment {
    /// 指向完整源码类型的字段编号，保持源码声明顺序。
    pub fields: Vec<usize>,
    pub value: SourceValue,
}

#[derive(Clone, Debug)]
pub enum SourceValue {
    Place {
        root: usize,
        projections: Vec<Projection>,
    },
    /// 指针值来自另一个源码对象的地址，类型根与对象必须属于同一函数。
    /// 指针自身的溢出槽被删除后，仍可使用有效的对象地址。
    Address {
        root: usize,
        place: SourcePlace,
    },
    Constant {
        root: usize,
        value: ConstantValue,
    },
}

#[derive(Clone, Debug)]
pub struct SourcePlace {
    pub root: usize,
    pub projections: Vec<Projection>,
}

struct LocatedFragment<'a> {
    offset: u64,
    bytes: u64,
    value: &'a SourceValue,
}

#[derive(Clone, Debug)]
pub enum Projection {
    Dereference,
    Field(usize),
    Index {
        root: usize,
    },
    ConstantIndex {
        offset: u64,
        from_end: bool,
        min_length: u64,
    },
    Subslice {
        from: u64,
        to: u64,
        from_end: bool,
        result_root: usize,
    },
    Downcast(u32),
    Reinterpret {
        result_root: usize,
    },
}

#[derive(Clone, Debug)]
pub struct OwnedType {
    collection: Arc<TypeCollection>,
    id: TypeId,
}

impl OwnedType {
    pub fn node(&self) -> &super::collection::TypeNode {
        self.collection
            .get(self.id)
            .expect("owned root was validated at construction")
    }
    pub fn collection(&self) -> &TypeCollection {
        &self.collection
    }
    /// 返回图内 ID 时同时借用所属集合，不能把该数字当跨函数类型键。
    pub fn in_collection(&self) -> (&TypeCollection, TypeId) {
        (&self.collection, self.id)
    }
    pub(super) fn with_id(&self, id: TypeId) -> Result<Self, String> {
        self.collection.get(id)?;
        Ok(Self {
            collection: Arc::clone(&self.collection),
            id,
        })
    }
    pub(super) fn same_collection(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.collection, &other.collection)
    }
}

#[derive(Clone, Debug)]
pub struct VariableLocation {
    location: DebugLocation,
    expected_storage_align: Option<u64>,
    data_address_space: Option<u32>,
    metadata_address_space: Option<u32>,
}

impl VariableLocation {
    #[cfg(test)]
    pub fn location(&self) -> &DebugLocation {
        &self.location
    }
    pub fn metadata_address_space(&self) -> Option<u32> {
        self.metadata_address_space
    }

    pub fn dwarf_location(&self, object_address_space: u32) -> Result<&DebugLocation, String> {
        if self
            .data_address_space
            .is_some_and(|space| space != object_address_space)
        {
            return Err("debug object requires an address-space-aware location expression".into());
        }
        Ok(&self.location)
    }
}

#[derive(Clone, Debug)]
pub struct StorageRoot {
    ty: OwnedType,
    position: VariableLocation,
}

impl StorageRoot {
    pub fn ty(&self) -> &OwnedType {
        &self.ty
    }
    pub fn position(&self) -> &VariableLocation {
        &self.position
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameObject {
    pub id: u32,
    pub offset: i64,
    pub align: u64,
}

#[derive(Clone, Debug)]
pub struct FunctionDebug {
    symbol: String,
    collection: Arc<TypeCollection>,
    signature: FunctionSignature,
    roots: Vec<StorageRoot>,
    sources: Vec<SourceVariable>,
    scopes: ScopeTree,
    storage_space: u32,
    runtime: HashMap<u32, RuntimeLayoutContract>,
}

/// 整份源码模型统一发布；变量身份和最终指令位置共用本函数的作用域树。
pub struct FunctionSources {
    pub storage_space: u32,
    pub scopes: ScopeTree,
    pub variables: Vec<SourceVariable>,
    pub contracts: Vec<RuntimeLayoutContract>,
}

impl FunctionDebug {
    /// 每个类型根对应一份存储视图；名称与作用域仅由源码变量持有。
    pub fn new(
        symbol: String,
        collection: TypeCollection,
        storage: Vec<StorageView>,
        signature: FunctionSignature,
    ) -> Result<Self, String> {
        collection.validate()?;
        signature.validate(&collection)?;
        if symbol.is_empty() || symbol.as_bytes().contains(&0) {
            return Err("invalid debug function symbol".into());
        }
        if collection.roots.len() != storage.len() {
            return Err("debug type and storage root counts differ".into());
        }
        let collection = Arc::new(collection);
        let roots = storage
            .into_iter()
            .zip(&collection.roots)
            .map(|(storage, &id)| {
                let ty = OwnedType {
                    collection: Arc::clone(&collection),
                    id,
                };
                let position = variable_location(&ty, storage)?;
                Ok(StorageRoot { ty, position })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Self {
            symbol,
            collection,
            signature,
            roots,
            sources: Vec::new(),
            scopes: ScopeTree::new(vec![Scope::root()], Vec::new())?,
            storage_space: 0,
            runtime: HashMap::new(),
        })
    }

    pub fn symbol(&self) -> &str {
        &self.symbol
    }
    #[cfg(test)]
    pub fn roots(&self) -> &[StorageRoot] {
        &self.roots
    }
    pub fn sources(&self) -> &[SourceVariable] {
        &self.sources
    }
    pub fn scopes(&self) -> &ScopeTree {
        &self.scopes
    }
    pub fn signature(&self) -> &FunctionSignature {
        &self.signature
    }
    pub(super) fn collection(&self) -> &TypeCollection {
        &self.collection
    }

    pub(super) fn owned_type(&self, id: TypeId) -> Result<OwnedType, String> {
        self.collection.get(id)?;
        Ok(OwnedType {
            collection: Arc::clone(&self.collection),
            id,
        })
    }
    pub(super) fn owns(&self, ty: &OwnedType) -> bool {
        Arc::ptr_eq(&self.collection, &ty.collection)
    }

    pub fn publish_sources(mut self, input: FunctionSources) -> Result<Self, String> {
        for origin in input.scopes.functions() {
            origin.signature.validate(&self.collection)?;
        }
        let mut runtime = HashMap::new();
        for contract in input.contracts {
            contract.validate()?;
            if runtime
                .insert(contract.metadata_address_space, contract)
                .is_some()
            {
                return Err("duplicate runtime contract for debug metadata address space".into());
            }
        }
        self.storage_space = input.storage_space;
        self.runtime = runtime;
        self.sources = input.variables;
        self.scopes = input.scopes;
        // sources的有序记录本身持有身份；同名、同scope、同声明位置不代表同一MIR来源。
        for source in &self.sources {
            self.scopes.inline_owner(source.scope)?;
            if source.name.as_bytes().contains(&0)
                || source
                    .declaration
                    .file
                    .as_ref()
                    .is_some_and(|file| file.as_bytes().contains(&0))
            {
                return Err("debug source name contains a string terminator".into());
            }
            if source.argument_index == Some(0) {
                return Err("debug argument indices start at one".into());
            }
            self.source_type(source)?;
            if matches!(source.description, SourceDescription::Composite { .. }) {
                self.locate_fragments(source)?;
            }
        }
        Ok(self)
    }

    fn root_context(&self, root: usize) -> Result<MaterializedContext, String> {
        let variable = self
            .roots
            .get(root)
            .ok_or("debug source root is outside its function")?;
        let object_space = variable
            .position
            .data_address_space
            .unwrap_or(self.storage_space);
        MaterializedContext::from_storage(variable, self.storage_space, object_space)
    }

    pub fn runtime_contract(&self, context: &MaterializedContext) -> Option<RuntimeLayoutContract> {
        match context.metadata_meaning() {
            Some(MetadataMeaning::RuntimeAddress { address_space }) => {
                self.runtime.get(&address_space).copied()
            }
            _ => None,
        }
    }

    pub fn materialize(&self, value: &SourceValue) -> Result<MaterializedContext, String> {
        let (root, projections) = match value {
            SourceValue::Place { root, projections } => (*root, projections),
            SourceValue::Address { root, place } => {
                let ty = self
                    .roots
                    .get(*root)
                    .ok_or("debug address type root is outside its function")?
                    .ty()
                    .clone();
                self.materialize_place(place.root, &place.projections)?
                    .validate_address_type(&ty)?;
                return Ok(MaterializedContext::from_type(ty, self.storage_space));
            }
            SourceValue::Constant { root, value } => {
                let ty = self
                    .roots
                    .get(*root)
                    .ok_or("debug constant type root is outside its function")?
                    .ty()
                    .clone();
                if !ty.node().layout.sized {
                    return Err("debug constant requires a complete sized type".into());
                }
                value.validate(ty.node().layout.bytes)?;
                return Ok(MaterializedContext::from_type(ty, self.storage_space));
            }
        };
        self.materialize_place(root, projections)
    }

    fn materialize_place(
        &self,
        root: usize,
        projections: &[Projection],
    ) -> Result<MaterializedContext, String> {
        let mut context = self.root_context(root)?;
        for projection in projections {
            context = match *projection {
                Projection::Dereference => context.dereference()?,
                Projection::Field(index) => {
                    context.field(index, self.runtime_contract(&context))?
                }
                Projection::Index { root } => {
                    context.element(self.root_context(root)?.unsigned_index()?)?
                }
                Projection::ConstantIndex {
                    offset,
                    from_end,
                    min_length,
                } => context.constant_index(offset, from_end, min_length)?,
                Projection::Subslice {
                    from,
                    to,
                    from_end,
                    result_root,
                } => {
                    let result = self
                        .roots
                        .get(result_root)
                        .ok_or("debug subslice type root is outside its function")?
                        .ty()
                        .clone();
                    context.subslice(from, to, from_end, result)?
                }
                Projection::Downcast(variant) => context.downcast(variant)?,
                Projection::Reinterpret { result_root } => {
                    let result = self
                        .roots
                        .get(result_root)
                        .ok_or("debug projected type root is outside its function")?
                        .ty()
                        .clone();
                    context.reinterpret(result)?
                }
            };
        }
        Ok(context)
    }

    pub fn source_type(&self, source: &SourceVariable) -> Result<MaterializedContext, String> {
        match &source.description {
            SourceDescription::Whole(value) => self.materialize(value),
            SourceDescription::Composite { root, .. } => {
                let ty = self
                    .roots
                    .get(*root)
                    .ok_or("debug composite type root is outside its function")?
                    .ty()
                    .clone();
                if !ty.node().layout.sized {
                    return Err("debug composite requires the full sized source type".into());
                }
                Ok(MaterializedContext::from_type(ty, self.storage_space))
            }
        }
    }

    fn locate_fragments<'a>(
        &self,
        source: &'a SourceVariable,
    ) -> Result<Vec<LocatedFragment<'a>>, String> {
        let SourceDescription::Composite { fragments, .. } = &source.description else {
            return Ok(Vec::new());
        };
        let context = self.source_type(source)?;
        let ty = context.ty();
        let collection = ty.collection();
        let mut located = Vec::with_capacity(fragments.len());
        for fragment in fragments {
            let mut id = ty.in_collection().1;
            let mut offset = 0u64;
            for index in &fragment.fields {
                let node = collection.get(id)?;
                let Shape::Aggregate {
                    fields,
                    union: false,
                    ..
                } = &node.shape
                else {
                    return Err(
                        "MIR debug fragments must project through ordinary aggregate fields".into(),
                    );
                };
                let field = fields
                    .get(*index)
                    .ok_or("debug fragment field is outside its original source type")?;
                offset = offset
                    .checked_add(field.offset)
                    .ok_or("debug fragment source offset overflows")?;
                id = field.ty;
            }
            let supplied = self.materialize(&fragment.value)?.ty();
            let expected = collection.get(id)?;
            // 优化 MIR 可以用另一个源码类型承载相同的值位模式，例如消除
            // &mut T 到 &T 的重借用。字段路径决定源码类型，值根决定传输表示；
            // 比较 Ty 身份会误拒绝合法片段。必须核对完整长度、标量类别、
            // 目标指针地址空间及标量对的偏移，不能仅凭字节数接受任意值。
            // 类型对齐不参与比较：实际存储对齐由各自的存储根独立验证。
            if supplied.node().layout.sized != expected.layout.sized
                || supplied.node().layout.bytes != expected.layout.bytes
                || supplied.node().layout.representation != expected.layout.representation
            {
                return Err(format!(
                    "debug fragment value representation differs from its original field: variable={} fields={:?} expected={} supplied={} value={:?}",
                    source.name,
                    fragment.fields,
                    expected.name,
                    supplied.node().name,
                    fragment.value,
                ));
            }
            let bytes = expected.layout.bytes;
            if !expected.layout.sized {
                return Err("debug fragment lacks a fixed source extent".into());
            }
            if offset
                .checked_add(bytes)
                .is_none_or(|end| end > context.node().layout.bytes)
            {
                return Err("debug fragment exceeds its full source variable".into());
            }
            located.push(LocatedFragment {
                offset,
                bytes,
                value: &fragment.value,
            });
        }
        located.sort_by_key(|fragment| fragment.offset);
        let mut end = 0;
        for fragment in &located {
            if fragment.bytes == 0 {
                continue;
            }
            if fragment.offset < end {
                return Err("debug source fragments overlap".into());
            }
            end = fragment.offset + fragment.bytes;
        }
        Ok(located)
    }

    fn value_expression(
        &self,
        value: &SourceValue,
        encoding: ExpressionEncoding,
        spaces: &DwarfAddressSpaces,
    ) -> Result<Option<Expression>, String> {
        match value {
            SourceValue::Place { .. } => {
                let context = self.materialize(value)?;
                Ok(context
                    .source_expression(self.runtime_contract(&context), encoding, spaces.default)?
                    .map(Expression::bytes))
            }
            SourceValue::Address { root, place } => {
                self.materialize(value)?;
                let Some(pieces) = self
                    .materialize_place(place.root, &place.projections)?
                    .address_pieces(self.roots[*root].ty(), encoding, spaces)?
                else {
                    return Ok(None);
                };
                // 窄指针和宽指针统一使用片段：动态约束失效留下空片段，
                // 调试器能够表示不可用，而不会读取空表达式栈。
                Ok(Some(super::values::composite(
                    self.roots[*root]
                        .ty()
                        .node()
                        .layout
                        .bytes
                        .checked_mul(8)
                        .ok_or("debug address extent overflows")?,
                    pieces,
                )?))
            }
            SourceValue::Constant {
                value: constant, ..
            } => {
                self.materialize(value)?;
                Ok(Some(constant.encode(encoding, spaces)?))
            }
        }
    }

    pub(super) fn source_expression(
        &self,
        source: &SourceVariable,
        encoding: ExpressionEncoding,
        spaces: &DwarfAddressSpaces,
    ) -> Result<Option<Expression>, String> {
        match &source.description {
            SourceDescription::Whole(value) => self.value_expression(value, encoding, spaces),
            SourceDescription::Composite { .. } => {
                let total_bits = self
                    .source_type(source)?
                    .node()
                    .layout
                    .bytes
                    .checked_mul(8)
                    .ok_or("debug source bit extent overflows")?;
                let mut pieces = Vec::new();
                for fragment in self.locate_fragments(source)? {
                    let base = fragment
                        .offset
                        .checked_mul(8)
                        .ok_or("debug fragment bit offset overflows")?;
                    match fragment.value {
                        SourceValue::Constant { value, .. } => {
                            for mut piece in value.pieces(encoding, spaces)? {
                                piece.offset_bits = piece
                                    .offset_bits
                                    .checked_add(base)
                                    .ok_or("debug constant fragment offset overflows")?;
                                pieces.push(piece);
                            }
                        }
                        SourceValue::Address { root, place } => {
                            if let Some(address) = self
                                .materialize_place(place.root, &place.projections)?
                                .address_pieces(self.roots[*root].ty(), encoding, spaces)?
                            {
                                for mut piece in address {
                                    piece.offset_bits = piece
                                        .offset_bits
                                        .checked_add(base)
                                        .ok_or("debug address fragment offset overflows")?;
                                    pieces.push(piece);
                                }
                            }
                        }
                        SourceValue::Place { .. } => pieces.push(Piece {
                            offset_bits: base,
                            size_bits: fragment
                                .bytes
                                .checked_mul(8)
                                .ok_or("debug fragment bit extent overflows")?,
                            source_bit_offset: 0,
                            // 外层组合负责片段边界；来源只提供地址与约束。
                            expression: self
                                .materialize(fragment.value)?
                                .location_expression(encoding, spaces.default)?
                                .map(Expression::bytes),
                        }),
                    }
                }
                Ok(Some(super::values::composite(total_bits, pieces)?))
            }
        }
    }

    fn resolve_data_symbols(&mut self, symbols: &HashMap<String, String>) {
        fn resolve(value: &mut SourceValue, symbols: &HashMap<String, String>) {
            if let SourceValue::Constant { value, .. } = value {
                value.resolve_symbols(symbols);
            }
        }
        for source in &mut self.sources {
            match &mut source.description {
                SourceDescription::Whole(value) => resolve(value, symbols),
                SourceDescription::Composite { fragments, .. } => {
                    for fragment in fragments {
                        resolve(&mut fragment.value, symbols);
                    }
                }
            }
        }
    }

    /// 完整检查帧表后才替换变量位置，失败不能部分解析。
    /// 已删除的对象明确 Unavailable；同一对象 ID 在其他函数没有任何效力。
    pub fn resolve_locations(&mut self, objects: &[FrameObject]) -> Result<(), String> {
        let mut frames = HashMap::new();
        for object in objects {
            if !object.align.is_power_of_two()
                || frames
                    .insert(object.id, (object.offset, object.align))
                    .is_some()
            {
                return Err("duplicate debug frame object or invalid alignment".into());
            }
        }
        let positions = self
            .roots
            .iter()
            .map(|variable| {
                let mut position = variable.position.clone();
                if let StorageLocation::Object(id) = position.location.storage {
                    if let Some(&(_, align)) = frames.get(&id)
                        && position
                            .expected_storage_align
                            .is_some_and(|expected| expected != align)
                    {
                        return Err(
                            "debug frame alignment differs from actual allocated object layout"
                                .into(),
                        );
                    }
                    position.location.resolve(&frames);
                    position.location.validate()?;
                }
                Ok(position)
            })
            .collect::<Result<Vec<_>, String>>()?;
        for (variable, position) in self.roots.iter_mut().zip(positions) {
            variable.position = position;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub struct DebugTasks {
    functions: Vec<FunctionDebug>,
    line_entries: Vec<(String, code_forge::ir::SourceLocation)>,
}

impl DebugTasks {
    pub fn add_line_entry(&mut self, symbol: &str, location: code_forge::ir::SourceLocation) {
        self.line_entries.push((symbol.into(), location));
    }
    pub fn line_entries(&self) -> &[(String, code_forge::ir::SourceLocation)] {
        &self.line_entries
    }
    pub fn resolve_data_symbols(&mut self, symbols: &HashMap<String, String>) {
        for function in &mut self.functions {
            function.resolve_data_symbols(symbols);
        }
    }
    pub fn functions(&self) -> &[FunctionDebug] {
        &self.functions
    }
    pub fn resolve_locations(
        &mut self,
        symbol: &str,
        objects: &[FrameObject],
    ) -> Result<(), String> {
        if let Some(function) = self
            .functions
            .iter_mut()
            .find(|function| function.symbol() == symbol)
        {
            function.resolve_locations(objects)?;
        }
        Ok(())
    }
    pub fn add(&mut self, function: FunctionDebug) -> Result<(), String> {
        if self
            .functions
            .iter()
            .any(|old| old.symbol == function.symbol)
        {
            return Err("duplicate debug function publication".into());
        }
        self.functions.push(function);
        Ok(())
    }
    /// 只在同一个对象所有者内归并；不同 CGU 的同名函数副本必须持有独立记录。
    /// 上游任务顺序确定输出顺序，先核对全部定义，再一并发布函数和源码行。
    pub fn append(&mut self, mut task: Self) -> Result<(), String> {
        let mut symbols: std::collections::HashSet<_> = self
            .functions
            .iter()
            .map(|function| function.symbol.as_str())
            .collect();
        for function in &task.functions {
            if !symbols.insert(function.symbol.as_str()) {
                return Err(format!(
                    "debug task merge contains duplicate function {}",
                    function.symbol
                ));
            }
        }
        self.functions.append(&mut task.functions);
        self.line_entries.append(&mut task.line_entries);
        Ok(())
    }
}

fn slot_width(carrier: &Carrier) -> Result<u8, String> {
    let bytes =
        u8::try_from(carrier.bytes).map_err(|_| "debug scalar slot exceeds descriptor width")?;
    if bytes == 0 {
        return Err("debug scalar slot has zero width".into());
    }
    Ok(bytes)
}

fn address_space(carrier: &Carrier) -> Result<u32, String> {
    match carrier.primitive {
        Primitive::Pointer { address_space } => Ok(address_space),
        _ => Err("debug object address carrier is not a pointer".into()),
    }
}

fn pointer_carriers(layout: &Layout) -> Result<(&Carrier, Option<(&Carrier, u64)>), String> {
    match &layout.representation {
        Representation::Scalar(first) => Ok((first, None)),
        Representation::Pair {
            first,
            second,
            second_offset,
        } => {
            if !matches!(
                second.primitive,
                Primitive::Pointer { .. } | Primitive::Integer { signed: false }
            ) {
                return Err("debug pointer metadata is not an address or unsigned length".into());
            }
            Ok((first, Some((second, *second_offset))))
        }
        _ => Err("debug pointer lacks its actual target scalar representation".into()),
    }
}

fn variable_location(ty: &OwnedType, storage: StorageView) -> Result<VariableLocation, String> {
    let (location, expected_storage_align, data_address_space, metadata_address_space) =
        match storage {
            StorageView::Unavailable => (
                DebugLocation {
                    storage: StorageLocation::Unavailable,
                    storage_bytes: 0,
                    object: ObjectAddress::Direct { offset: 0 },
                    metadata: None,
                },
                None,
                None,
                None,
            ),
            StorageView::Direct {
                object,
                offset,
                storage,
            } => {
                if !ty.node().layout.sized
                    || !storage.sized
                    || !storage.align.is_power_of_two()
                    || offset
                        .checked_add(ty.node().layout.bytes)
                        .is_none_or(|end| end > storage.bytes)
                {
                    return Err("direct debug object exceeds its sized actual storage".into());
                }
                (
                    DebugLocation {
                        storage: StorageLocation::Object(object),
                        storage_bytes: storage.bytes,
                        object: ObjectAddress::Direct { offset },
                        metadata: None,
                    },
                    Some(storage.align),
                    None,
                    None,
                )
            }
            StorageView::Indirect { object, storage } => {
                if ty.node().layout.sized || !storage.sized || !storage.align.is_power_of_two() {
                    return Err("indirect debug storage must describe an unsized object's actual pointer slot".into());
                }
                let (first, second) = pointer_carriers(&storage)?;
                let (second, offset) =
                    second.ok_or("indirect unsized debug storage lacks a metadata carrier")?;
                validate_metadata(ty, Some(second))?;
                if first.bytes > offset {
                    return Err("debug data and metadata slots overlap".into());
                }
                let space = address_space(first)?;
                let metadata_space = match second.primitive {
                    Primitive::Pointer { address_space } => Some(address_space),
                    _ => None,
                };
                (
                    DebugLocation {
                        storage: StorageLocation::Object(object),
                        storage_bytes: storage.bytes,
                        object: ObjectAddress::Indirect(ScalarSlot {
                            offset: 0,
                            bytes: slot_width(first)?,
                        }),
                        metadata: Some(ScalarSlot {
                            offset,
                            bytes: slot_width(second)?,
                        }),
                    },
                    Some(storage.align),
                    Some(space),
                    metadata_space,
                )
            }
        };
    location.validate()?;
    Ok(VariableLocation {
        location,
        expected_storage_align,
        data_address_space,
        metadata_address_space,
    })
}

/// 只沿本类型的实际动态尾解释 metadata；独立指针不参与这条尾链。
fn validate_metadata(ty: &OwnedType, carrier: Option<&Carrier>) -> Result<(), String> {
    let mut id = ty.id;
    loop {
        let node = ty.collection.get(id)?;
        if node.layout.sized {
            return if carrier.is_none() {
                Ok(())
            } else {
                Err("sized debug referent unexpectedly has metadata".into())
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
                return if carrier.is_some_and(|value| {
                    matches!(value.primitive, Primitive::Integer { signed: false })
                }) {
                    Ok(())
                } else {
                    Err("slice/string debug metadata is not its unsigned length carrier".into())
                };
            }
            Shape::Dynamic => {
                return if carrier
                    .is_some_and(|value| matches!(value.primitive, Primitive::Pointer { .. }))
                {
                    Ok(())
                } else {
                    Err("dynamic debug metadata is not its runtime layout pointer".into())
                };
            }
            _ => return Err("unsized debug type has no metadata interpretation".into()),
        }
    }
}

#[cfg(test)]
#[path = "instances/tests.rs"]
mod tests;

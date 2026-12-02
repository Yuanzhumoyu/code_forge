//! 源码作用域、函数签名、机器范围和持有类型集合共用一个编译单元。
use super::die::{Attribute, DieId, EncodedUnit, UnitWriter};
use super::instances::SourceVariable;
use super::ranges::RangeLists;
use super::scopes::{CodeRow, Declaration};
use super::signatures::{SignatureIdentity, bindings};
use super::type_writer::TypeWriter;
use super::values::Expression;
use super::{DebugUnitInput, SourceFiles};
use code_forge::forge_object::DebugRelocation;
use code_forge::ir::SourceLocation;
use std::collections::{HashMap, HashSet};

pub(super) struct EncodedDebugUnit {
    pub unit: EncodedUnit,
    pub ranges: Vec<u8>,
    pub range_relocations: Vec<DebugRelocation>,
}

struct InlineOrigin {
    id: DieId,
    parameters: Vec<DieId>,
    identity: SignatureIdentity,
    name: String,
    declaration: Declaration,
}

struct SourceDraft<'a> {
    source: &'a SourceVariable,
    ty: DieId,
    location: Option<Expression>,
}

pub(super) fn declaration_location(declaration: &Declaration) -> SourceLocation {
    SourceLocation {
        file: declaration.file.as_deref().map(Into::into),
        line: declaration.line,
        column: declaration.column,
        scope: None,
    }
}

fn declaration_attributes(declaration: &Declaration, files: &SourceFiles) -> Vec<(u64, Attribute)> {
    let location = declaration_location(declaration);
    let mut attributes = vec![(0x3a, Attribute::Unsigned(files.id(&location)))];
    if let Some(line) = declaration.line {
        attributes.push((0x3b, Attribute::Unsigned(u64::from(line))));
    }
    if let Some(column) = declaration.column {
        attributes.push((0x39, Attribute::Unsigned(u64::from(column))));
    }
    attributes
}

fn source_attributes(draft: &SourceDraft<'_>, files: &SourceFiles) -> Vec<(u64, Attribute)> {
    let mut attributes = declaration_attributes(&draft.source.declaration, files);
    attributes.extend([
        (0x03, Attribute::Text(draft.source.name.clone())),
        (0x49, Attribute::Reference(draft.ty.clone())),
    ]);
    if let Some(location) = &draft.location {
        attributes.push((0x02, Attribute::Expression(location.clone())));
    }
    attributes
}

fn variadic_tail(
    unit: &mut UnitWriter,
    children: &mut Vec<DieId>,
    variadic: bool,
) -> Result<(), String> {
    if variadic {
        let id = unit.reserve();
        unit.define(&id, 0x18, Vec::new(), Vec::new())?;
        children.push(id);
    }
    Ok(())
}

pub(super) fn encode(
    input: &DebugUnitInput<'_>,
    files: &SourceFiles,
) -> Result<EncodedDebugUnit, String> {
    let mut unit = UnitWriter::new(input.target.expression())?;
    let mut range_lists = RangeLists::new(input.target.expression())?;
    let root = unit.reserve();
    let mut children = Vec::<DieId>::new();
    let mut symbols = HashSet::new();
    let mut debug_functions = HashMap::new();
    for function in input.functions {
        if debug_functions
            .insert(function.symbol(), function)
            .is_some()
        {
            return Err("duplicate owned debug function in compilation unit".into());
        }
    }
    // 链接身份选定共享内联来源；显示名和局部类型编号不能代替实例身份。
    let mut inline_origins: HashMap<String, InlineOrigin> = HashMap::new();
    for (symbol, declaration, rows) in input.lines {
        if !symbols.insert(symbol.as_str()) {
            return Err("duplicate subprogram in compilation unit".into());
        }
        let function_id = unit.reserve();
        children.push(function_id.clone());
        let extent = *input
            .function_sizes
            .get(symbol)
            .ok_or("debug subprogram has no final code extent")?;
        let mut function_attributes = vec![
            (0x03, Attribute::Text(symbol.clone())),
            (0x3a, Attribute::Unsigned(files.id(declaration))),
            (
                0x11,
                Attribute::Address {
                    symbol: symbol.clone(),
                    addend: 0,
                },
            ),
            (0x12, Attribute::Unsigned(extent)),
            (
                0x3b,
                Attribute::Unsigned(u64::from(declaration.line.unwrap_or(0))),
            ),
        ];
        let target = super::DwarfTarget {
            frame_register: input.frame_registers.get(symbol.as_str()).copied(),
            ..input.target
        };
        let mut function_children = Vec::new();
        if input.full
            && let Some(function) = debug_functions.get(symbol.as_str())
        {
            let tree = function.scopes();
            let code_rows = rows
                .iter()
                .map(|(offset, location)| {
                    Ok(CodeRow {
                        offset: u64::from(*offset),
                        scope: location
                            .scope
                            .map(|scope| {
                                usize::try_from(scope)
                                    .map_err(|_| "debug scope exceeds host index carrier")
                            })
                            .transpose()?,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            let ranges = tree.ranges(&code_rows, extent)?;
            let scope_ids: Vec<_> = (0..tree.scopes().len())
                .map(|scope| {
                    if scope == tree.root() {
                        function_id.clone()
                    } else {
                        unit.reserve()
                    }
                })
                .collect();
            let mut scope_children = vec![Vec::new(); scope_ids.len()];
            for &scope in tree.order() {
                if let Some(parent) = tree.scopes()[scope].parent {
                    scope_children[parent].push(scope_ids[scope].clone());
                }
            }
            let mut frame = Vec::new();
            if let Some(register) = target.frame_register {
                if register < 32 {
                    frame.push(0x50 + register as u8);
                } else {
                    frame.push(0x90);
                    uleb(&mut frame, u64::from(register));
                }
            }
            function_attributes.push((0x40, Attribute::expression(frame)));
            let mut drafts = Vec::new();
            let mut types = TypeWriter::new(&mut unit, function, input.spaces, target.expression());
            let physical_signature = types.signature(function.signature())?;
            function_attributes.extend(physical_signature.attributes());
            let mut origins = Vec::new();
            for origin in tree.functions() {
                let identity = SignatureIdentity::new(function.collection(), &origin.signature)?;
                if let Some(existing) = inline_origins.get(&origin.symbol) {
                    if existing.name != origin.name
                        || existing.declaration != origin.declaration
                        || existing.identity != identity
                    {
                        return Err("inline linkage identity has inconsistent declarations or signature types".into());
                    }
                } else {
                    origins.push((origin, identity, types.signature(&origin.signature)?));
                }
            }
            for source in function.sources() {
                let context = function.source_type(source)?;
                let location = if ranges[source.scope].is_empty() {
                    None
                } else {
                    function.source_expression(source, target.expression(), input.spaces)?
                };
                drafts.push(SourceDraft {
                    source,
                    ty: types.source(context)?,
                    location,
                });
            }
            children.extend(types.finish());
            for (origin, identity, signature) in origins {
                let id = unit.reserve();
                let mut attributes = declaration_attributes(&origin.declaration, files);
                attributes.extend([
                    (0x03, Attribute::Text(origin.name.clone())),
                    (0x6e, Attribute::Text(origin.symbol.clone())),
                    (0x20, Attribute::Unsigned(1)),
                ]);
                attributes.extend(signature.attributes());
                let mut parameters = Vec::new();
                for ty in &signature.inputs {
                    let parameter = unit.reserve();
                    unit.define(
                        &parameter,
                        0x05,
                        vec![(0x49, Attribute::Reference(ty.clone()))],
                        Vec::new(),
                    )?;
                    parameters.push(parameter);
                }
                let mut declarations = parameters.clone();
                variadic_tail(&mut unit, &mut declarations, signature.variadic)?;
                unit.define(&id, 0x2e, attributes, declarations)?;
                children.push(id.clone());
                inline_origins.insert(
                    origin.symbol.clone(),
                    InlineOrigin {
                        id,
                        parameters,
                        identity,
                        name: origin.name.clone(),
                        declaration: origin.declaration.clone(),
                    },
                );
            }
            let mut consumed = HashSet::new();
            for &scope in tree.order() {
                let (signature, origin) = if scope == tree.root() {
                    (function.signature(), None)
                } else if let Some(call) = &tree.scopes()[scope].inlined {
                    let function = &tree.functions()[call.function];
                    (
                        &function.signature,
                        Some(
                            inline_origins
                                .get(&function.symbol)
                                .ok_or("inline signature has no abstract origin")?,
                        ),
                    )
                } else {
                    continue;
                };
                let bound = bindings(function, signature, origin.map(|_| scope))?;
                let mut parameters = Vec::new();
                for (slot, source) in bound.into_iter().enumerate() {
                    let mut attributes = Vec::new();
                    if let Some(origin) = origin {
                        attributes
                            .push((0x31, Attribute::Reference(origin.parameters[slot].clone())));
                    }
                    if let Some(source) = source {
                        consumed.insert(source);
                        attributes.extend(source_attributes(&drafts[source], files));
                    } else if origin.is_none() {
                        attributes.push((
                            0x49,
                            Attribute::Reference(physical_signature.inputs[slot].clone()),
                        ));
                    }
                    let id = unit.reserve();
                    unit.define(&id, 0x05, attributes, Vec::new())?;
                    parameters.push(id);
                }
                variadic_tail(&mut unit, &mut parameters, signature.variadic)?;
                scope_children[scope].splice(0..0, parameters);
            }
            for (index, draft) in drafts.into_iter().enumerate() {
                if consumed.contains(&index) {
                    continue;
                }
                let id = unit.reserve();
                unit.define(&id, 0x34, source_attributes(&draft, files), Vec::new())?;
                scope_children[draft.source.scope].push(id);
            }
            for &scope in tree.order().iter().rev() {
                if scope == tree.root() {
                    continue;
                }
                let source = &tree.scopes()[scope];
                let mut attributes = range_lists.attributes(symbol, &ranges[scope])?;
                let tag = if let Some(call) = &source.inlined {
                    let origin = &tree.functions()[call.function];
                    let origin = inline_origins
                        .get(&origin.symbol)
                        .ok_or("inline scope has no abstract origin")?;
                    attributes.push((0x31, Attribute::Reference(origin.id.clone())));
                    attributes.push((
                        0x58,
                        Attribute::Unsigned(files.id(&declaration_location(&call.callsite))),
                    ));
                    if let Some(line) = call.callsite.line {
                        attributes.push((0x59, Attribute::Unsigned(u64::from(line))));
                    }
                    if let Some(column) = call.callsite.column {
                        attributes.push((0x57, Attribute::Unsigned(u64::from(column))));
                    }
                    0x1d // DW_TAG_inlined_subroutine
                } else {
                    0x0b
                }; // DW_TAG_lexical_block
                unit.define(
                    &scope_ids[scope],
                    tag,
                    attributes,
                    std::mem::take(&mut scope_children[scope]),
                )?;
            }
            function_children = std::mem::take(&mut scope_children[tree.root()]);
        }
        unit.define(&function_id, 0x2e, function_attributes, function_children)?;
    }
    if debug_functions
        .keys()
        .any(|symbol| !symbols.contains(symbol))
    {
        return Err("owned debug function has no emitted subprogram".into());
    }
    let mut attributes = vec![
        (0x25, Attribute::Text(input.producer.into())),
        (0x03, Attribute::Text(input.source.into())),
        (0x13, Attribute::Unsigned(0x1c)),
    ];
    if let Some((symbol, _, _)) = input.lines.first() {
        attributes.push((
            0x11,
            Attribute::Address {
                symbol: symbol.clone(),
                addend: 0,
            },
        ));
        attributes.push((0x12, Attribute::Unsigned(input.code_span)));
    }
    attributes.push((
        0x10,
        Attribute::SectionOffset {
            section: ".debug_line".into(),
            addend: 0,
        },
    ));
    unit.define(&root, 0x11, attributes, children)?;
    let unit = unit.finish(&root)?;
    let (ranges, range_relocations) = range_lists.finish()?;
    Ok(EncodedDebugUnit {
        unit,
        ranges,
        range_relocations,
    })
}

fn uleb(bytes: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 127) as u8;
        value >>= 7;
        bytes.push(byte | if value == 0 { 0 } else { 128 });
        if value == 0 {
            return;
        }
    }
}

#[cfg(test)]
#[path = "info/tests.rs"]
mod tests;

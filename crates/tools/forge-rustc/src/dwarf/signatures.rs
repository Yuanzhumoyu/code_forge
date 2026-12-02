//! 源码签名生成有序形参声明，具体位置与内联调用独立绑定。
use super::collection::{FunctionSignature, Shape, TypeCollection, TypeId, TypeNode};
use super::die::{Attribute, DieId};
use super::instances::FunctionDebug;
use std::collections::HashMap;

pub(super) struct SignatureTypes {
    pub output: Option<DieId>,
    pub inputs: Vec<DieId>,
    pub variadic: bool,
}

impl SignatureTypes {
    pub fn attributes(&self) -> Vec<(u64, Attribute)> {
        let mut result = vec![(0x27, Attribute::Flag(true))];
        if let Some(output) = &self.output {
            result.push((0x49, Attribute::Reference(output.clone())));
        }
        result
    }
}

/// 链接身份先选中来源，再比较完整可达类型图；不同集合的局部编号不能直接比较。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SignatureIdentity {
    signature: FunctionSignature,
    nodes: Vec<TypeNode>,
}

impl SignatureIdentity {
    pub fn new(collection: &TypeCollection, signature: &FunctionSignature) -> Result<Self, String> {
        signature.validate(collection)?;
        let mut ids = HashMap::new();
        let mut work = Vec::new();
        let intern =
            |id: &mut TypeId, ids: &mut HashMap<TypeId, TypeId>, work: &mut Vec<TypeId>| {
                let next = TypeId(
                    u32::try_from(work.len())
                        .map_err(|_| "debug signature type graph exceeds ID capacity")?,
                );
                let mapped = *ids.entry(*id).or_insert_with(|| {
                    work.push(*id);
                    next
                });
                *id = mapped;
                Ok::<_, String>(())
            };
        let mut signature = signature.clone();
        for id in signature.output.iter_mut().chain(&mut signature.inputs) {
            intern(id, &mut ids, &mut work)?;
        }
        let mut nodes = Vec::new();
        let mut cursor = 0;
        while cursor < work.len() {
            let mut node = collection.get(work[cursor])?.clone();
            let mut remap = |id: &mut TypeId| intern(id, &mut ids, &mut work);
            match &mut node.shape {
                Shape::Pointer { pointee, .. } => remap(pointee)?,
                Shape::Array { element, .. } | Shape::Slice { element, .. } => remap(element)?,
                Shape::Pattern { base } => remap(base)?,
                Shape::Function { signature } => {
                    for id in signature.output.iter_mut().chain(&mut signature.inputs) {
                        remap(id)?;
                    }
                }
                Shape::Aggregate { fields, .. } => {
                    for field in fields {
                        remap(&mut field.ty)?;
                    }
                }
                Shape::Enumeration {
                    variants,
                    semantic_discriminant,
                    ..
                } => {
                    remap(semantic_discriminant)?;
                    for variant in variants {
                        for field in &mut variant.fields {
                            remap(&mut field.ty)?;
                        }
                    }
                }
                _ => {}
            }
            nodes.push(node);
            cursor += 1;
        }
        Ok(Self { signature, nodes })
    }
}

/// 每个调用的形参只绑定一个完整源码身份，缺失参数仍由声明提供类型。
/// 解构绑定、同一参数的多个别名及类型不匹配的描述保留为词法变量。
pub(super) fn bindings(
    function: &FunctionDebug,
    signature: &FunctionSignature,
    owner: Option<usize>,
) -> Result<Vec<Option<usize>>, String> {
    let mut result = vec![None; signature.inputs.len()];
    let mut ambiguous = vec![false; result.len()];
    for (index, source) in function.sources().iter().enumerate() {
        let Some(argument) = source.argument_index else {
            continue;
        };
        if function.scopes().inline_owner(source.scope)? != owner {
            continue;
        }
        let slot = usize::from(argument)
            .checked_sub(1)
            .ok_or("debug argument indices start at one")?;
        let Some(input) = signature.inputs.get(slot) else {
            continue;
        };
        if function.source_type(source)?.ty().in_collection().1 != *input {
            continue;
        }
        if result[slot].replace(index).is_some() {
            ambiguous[slot] = true;
        }
    }
    for (source, ambiguous) in result.iter_mut().zip(ambiguous) {
        if ambiguous {
            *source = None;
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests;

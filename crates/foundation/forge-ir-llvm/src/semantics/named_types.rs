//! 按依赖顺序一次性注册命名类型，既支持结构体也支持数组、向量与标量别名。
//! 不创建零大小占位：任何布局查询看到的都是完整定义，前向链长不受遍数限制。
use super::*;
use std::collections::VecDeque;

pub(super) fn define(items: &[ParsedItem], ctx: &TypeContext) -> Result<(), IrError> {
    let mut definitions = Vec::new();
    let mut names = HashMap::new();
    for item in items {
        if let ParsedItem::TypeDef(name, ty) = item {
            let name = name.trim_start_matches('%');
            if names.insert(name, definitions.len()).is_some() {
                return Err(IrError::Semantic(format!(
                    "duplicate type definition `%{name}`"
                )));
            }
            definitions.push((name, ty));
        }
    }
    let mut waiting = vec![0usize; definitions.len()];
    let mut users = vec![Vec::new(); definitions.len()];
    for (index, (_, ty)) in definitions.iter().enumerate() {
        let mut pending = vec![*ty];
        while let Some(ty) = pending.pop() {
            match ty {
                ParsedType::Named(name) => {
                    let name = name.trim_start_matches('%');
                    let dependency = names
                        .get(name)
                        .ok_or_else(|| IrError::Semantic(format!("unknown type `%{name}`")))?;
                    waiting[index] += 1;
                    users[*dependency].push(index);
                }
                ParsedType::Struct(fields) | ParsedType::StructPacked(fields) => {
                    pending.extend(fields);
                }
                ParsedType::Array(_, elem)
                | ParsedType::Vec(_, elem)
                | ParsedType::VecScalable(_, elem) => pending.push(elem),
                // 不透明指针不产生对所指类型的值依赖，因此经指针递归仍合法。
                ParsedType::Ptr
                | ParsedType::PtrAddrSpace(_)
                | ParsedType::Int(_)
                | ParsedType::Float(_)
                | ParsedType::Void
                | ParsedType::Metadata
                | ParsedType::Opaque
                | ParsedType::Token => {}
            }
        }
    }
    // 队列与反向边均按源顺序建立，使 TypeId 分配不依赖 HashMap 的迭代顺序。
    let mut ready: VecDeque<_> = waiting
        .iter()
        .enumerate()
        .filter_map(|(index, &count)| (count == 0).then_some(index))
        .collect();
    let mut resolved = 0;
    while let Some(index) = ready.pop_front() {
        let (name, ty) = definitions[index];
        let id = match ty {
            ParsedType::Struct(fields) | ParsedType::StructPacked(fields) => {
                let fields = fields
                    .iter()
                    .map(|field| {
                        to_type_result(field, ctx).map(forge_ir::ir::types::TypeField::new)
                    })
                    .collect::<Result<_, _>>()?;
                ctx.borrow_mut().struct_named(
                    name,
                    fields,
                    matches!(ty, ParsedType::StructPacked(_)),
                )
            }
            _ => to_type_result(ty, ctx)?,
        };
        ctx.borrow_mut().define_named(name, id);
        resolved += 1;
        for &user in &users[index] {
            waiting[user] -= 1;
            if waiting[user] == 0 {
                ready.push_back(user);
            }
        }
    }
    if resolved != definitions.len() {
        let index = waiting.iter().position(|&count| count != 0).unwrap();
        return Err(IrError::Semantic(format!(
            "type `%{}` has a recursive by-value dependency",
            definitions[index].0
        )));
    }
    if !definitions.is_empty() {
        ctx.validate_layouts()?;
    }
    Ok(())
}

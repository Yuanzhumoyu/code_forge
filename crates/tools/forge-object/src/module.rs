//! 整模块对象交付事务：模块编号在此解析，所有定义完成后才应用重定位。
//! 不查全局后端注册表；对象目标和链接表均随模块交付。
use std::collections::HashMap;

use forge_codegen::{CompiledModule, SymbolRef};
use forge_ir::{FuncRef, GlobalId, ImmStr, IrError};

/// 将一个编译模块一次性导出为完整的可重定位对象。
///
/// 输入只读；验证、定义布局、重定位或序列化任一步失败均不返回半成品。
/// 未解析外部名字留给系统链接器，模块局部编号必须在本模块内找到对应身份。
/// 编译前必须显式绑定对象目标；此处不从 ISA 名字猜测或允许导出时替换。
/// 帧段由函数CFI自动生成；其他调试段在同一事务内导出，源码及变量信息由前端提供。
pub fn write_module(
    module: &CompiledModule,
    debug: &[crate::DebugSection],
) -> Result<Vec<u8>, IrError> {
    let target = module
        .target()
        .object_target()
        .ok_or_else(|| error("module has no captured object target"))?;
    module.data_layout().validate()?;
    let endian = match target.endianness() {
        object::Endianness::Little => forge_ir::Endianness::Little,
        object::Endianness::Big => forge_ir::Endianness::Big,
    };
    if module.data_layout().endianness != endian {
        return Err(error("module layout and object endianness differ"));
    }
    let mut functions = HashMap::new();
    let mut globals = HashMap::new();
    for unit in module.iter_units() {
        // 函数字节、签名和模块必须属于同一捕获目标；不能只验证外围模块布局。
        if unit.artifact.function.target != *module.target()
            || unit.artifact.signature.target != unit.artifact.function.target
        {
            return Err(error(
                "function target differs from its module or signature",
            ));
        }
        if unit.artifact.object_link != *module.object_link() {
            return Err(error(
                "function object link contract differs from its module",
            ));
        }
        insert(&mut functions, unit.id, &unit.name)?;
    }
    for import in module.imports() {
        insert(&mut functions, import.id, &import.name)?;
    }
    for global in module.globals() {
        insert(&mut globals, global.id, &global.name)?;
        if global.contract.endianness() != endian {
            return Err(error("global layout and object endianness differ"));
        }
    }
    // 模块身份只在适配器解析；公共对象事务无需 JitSig、FuncRef 或 GlobalId。
    let mut resolved = Vec::new();
    for unit in module.iter_units() {
        let mut function = unit.artifact.function.clone();
        for reloc in &mut function.relocations {
            reloc.symbol = resolve(&reloc.symbol, &functions, &globals)?;
        }
        resolved.push((unit, function));
    }
    let input = crate::ObjectInput {
        endianness: endian,
        functions: resolved
            .iter()
            .map(|(unit, body)| crate::ObjectFunction {
                name: &unit.name,
                body: Some(body),
                symbol: &unit.symbol,
            })
            .chain(module.imports().iter().map(|import| crate::ObjectFunction {
                name: &import.name,
                body: None,
                symbol: &import.symbol,
            }))
            .collect(),
        data: module.globals().iter().map(Into::into).collect(),
        comdats: module.comdats(),
    };
    crate::ObjectLayout::new(target, &input, module.object_link())?.finish(debug)
}

fn insert<K: Eq + std::hash::Hash>(
    map: &mut HashMap<K, ImmStr>,
    id: K,
    name: &ImmStr,
) -> Result<(), IrError> {
    if name.is_empty() || map.insert(id, name.clone()).is_some() {
        return Err(error("empty or duplicate module object identity"));
    }
    Ok(())
}

fn resolve(
    reference: &SymbolRef,
    functions: &HashMap<FuncRef, ImmStr>,
    globals: &HashMap<GlobalId, ImmStr>,
) -> Result<SymbolRef, IrError> {
    let name = match reference {
        SymbolRef::Function(id) => functions.get(id),
        SymbolRef::Global(id) => globals.get(id),
        // 名字永不按 G0/@0 等拼写重解释，函数内标签留到函数布局确定后处理。
        SymbolRef::Named(name) if !name.is_empty() => return Ok(reference.clone()),
        SymbolRef::Runtime(name) if !name.is_empty() => return Ok(reference.clone()),
        SymbolRef::CodeOffset(_) => return Ok(reference.clone()),
        _ => None,
    };
    name.cloned()
        .map(SymbolRef::Named)
        .ok_or_else(|| error(format!("unresolved module identity: {reference}")))
}

fn error(message: impl std::fmt::Display) -> IrError {
    IrError::Emit(format!("module object: {message}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sparse_module_ids_and_literal_names_remain_distinct() {
        let functions = [(FuncRef::new(7), "@0".into())].into();
        let globals = [(GlobalId::new(3), "G0".into())].into();
        assert_eq!(
            resolve(&SymbolRef::Function(FuncRef::new(7)), &functions, &globals).unwrap(),
            SymbolRef::named("@0")
        );
        assert_eq!(
            resolve(&SymbolRef::Global(GlobalId::new(3)), &functions, &globals).unwrap(),
            SymbolRef::named("G0")
        );
        assert!(resolve(&SymbolRef::Function(FuncRef::new(0)), &functions, &globals).is_err());
        assert!(resolve(&SymbolRef::Global(GlobalId::new(0)), &functions, &globals).is_err());
        for name in ["@0", "G0"] {
            assert_eq!(
                resolve(&SymbolRef::named(name), &functions, &globals).unwrap(),
                SymbolRef::named(name)
            );
        }
    }
}

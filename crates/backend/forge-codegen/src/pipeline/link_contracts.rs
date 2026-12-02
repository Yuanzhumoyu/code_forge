//! 本机和外部镜像共用符号种类、调用和数据存储契约；只读取产物，不查询地址。
//! 增量装载在成功发布时提交返回的契约目录，失败事务不会污染后续链接。
use crate::pipeline::signature::FunctionContract;
use crate::{CompiledModule, DataContract, DataInitializer};
use forge_ir::ir::symbol::{Linkage, SymbolInfo};
use forge_ir::{ImmStr, IrError};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) enum SymbolContract {
    Function(Box<FunctionContract>),
    Data(Box<DataSymbol>),
}

#[derive(Clone)]
pub(crate) struct DataSymbol {
    target: Arc<crate::TargetSpec>,
    contract: DataContract,
    required_alignment: u32,
    definition_alignment: Option<u32>,
}

impl DataSymbol {
    fn new(contract: &DataContract, definition: bool, target: Arc<crate::TargetSpec>) -> Self {
        Self {
            target,
            contract: contract.clone(),
            required_alignment: if definition { 0 } else { contract.alignment() },
            definition_alignment: definition.then_some(contract.alignment()),
        }
    }

    fn merge(&mut self, other: &Self, name: &str) -> Result<(), IrError> {
        if !self.target.same_environment(&other.target)
            || !self.contract.same_storage(&other.contract)
        {
            return Err(IrError::Semantic(format!(
                "link data contract mismatch for {name}"
            )));
        }
        let required = self.required_alignment.max(other.required_alignment);
        let provided = self.definition_alignment.or(other.definition_alignment);
        if let Some(alignment) = provided.filter(|&alignment| alignment < required) {
            return Err(IrError::Semantic(format!(
                "link data alignment contract mismatch for {name}: definition provides {alignment}, declarations require {required}"
            )));
        }
        // 合并发生在事务副本上；失败不能改变已发布定义或丢失其他声明的更强要求。
        self.required_alignment = required;
        self.definition_alignment = provided;
        Ok(())
    }
}

impl SymbolContract {
    fn merge(&mut self, other: &Self, name: &str) -> Result<(), IrError> {
        match (self, other) {
            (Self::Function(a), Self::Function(b)) if a.matches(b) => Ok(()),
            (Self::Data(a), Self::Data(b)) => a.merge(b, name),
            (Self::Function(_), Self::Function(_)) => Err(IrError::Semantic(format!(
                "link function contract mismatch for {name}"
            ))),
            _ => Err(IrError::Semantic(format!(
                "link symbol kind mismatch for {name}"
            ))),
        }
    }
}

pub(crate) fn validate<'a>(
    published: &HashMap<ImmStr, SymbolContract>,
    modules: impl Iterator<Item = &'a CompiledModule>,
) -> Result<HashMap<ImmStr, SymbolContract>, IrError> {
    let mut pending = HashMap::<ImmStr, SymbolContract>::new();
    let mut check = |name: &ImmStr, contract: SymbolContract| {
        if let Some(previous) = pending.get_mut(name) {
            previous.merge(&contract, name)?;
        } else if let Some(previous) = published.get(name) {
            let mut merged = previous.clone();
            merged.merge(&contract, name)?;
            pending.insert(name.clone(), merged);
        } else {
            pending.insert(name.clone(), contract);
        }
        Ok::<_, IrError>(())
    };
    for module in modules {
        // 两种消费者采用相同静态符号语义；声明不能被弱链接/TLS 或局部名称补造。
        for (name, info, definition) in module
            .iter_units()
            .map(|u| (&u.name, &u.symbol, true))
            .chain(module.imports().iter().map(|u| (&u.name, &u.symbol, false)))
            .chain(module.globals().iter().map(|g| {
                (
                    &g.name,
                    &g.symbol,
                    !matches!(g.initializer, DataInitializer::Declaration),
                )
            }))
        {
            validate_symbol(name, info, definition)?;
        }
        for unit in module
            .iter_units()
            .filter(|u| u.symbol.linkage == Linkage::External)
        {
            check(
                &unit.name,
                SymbolContract::Function(Box::new(unit.artifact.signature.contract.clone())),
            )?;
        }
        for import in module.imports() {
            check(
                &import.name,
                SymbolContract::Function(Box::new(import.contract.clone())),
            )?;
        }
        for global in module.globals() {
            if global.symbol.linkage == Linkage::External
                || matches!(global.initializer, DataInitializer::Declaration)
            {
                check(
                    &global.name,
                    SymbolContract::Data(Box::new(DataSymbol::new(
                        &global.contract,
                        !matches!(global.initializer, DataInitializer::Declaration),
                        module.target().clone(),
                    ))),
                )?;
            }
        }
    }
    // 无类型的外部地址只能由提供者保证 ABI；仍记住所有已接受的声明，
    // 防止本次或后续事务以互相矛盾的契约使用同一个名字。
    Ok(pending)
}

fn validate_symbol(name: &str, info: &SymbolInfo, definition: bool) -> Result<(), IrError> {
    if name.is_empty() {
        return Err(IrError::Semantic("empty link symbol name".into()));
    }
    if info.comdat.is_some()
        || info.tls_model.is_some()
        || !matches!(
            info.linkage,
            Linkage::External | Linkage::Internal | Linkage::Private
        )
    {
        return Err(IrError::capability(
            "ABI_LINK_SYMBOL_SELECTION",
            format!("link symbol {name} requires linkage selection/TLS"),
        ));
    }
    if !definition && info.linkage != Linkage::External {
        return Err(IrError::Semantic(format!(
            "local declaration {name} has no definition"
        )));
    }
    Ok(())
}

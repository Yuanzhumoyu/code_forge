//! 数据装载先完整校验和分配，全部成功后才交给装载器登记符号。
use super::memory::AddressSpace;
use crate::{CompiledGlobal, DataAccess, DataInitializer, SymbolRef};
use forge_ir::ir::symbol::Linkage;
use forge_ir::{DataLayout, IrError};
use forge_isa_runtime::mem::DataMemory;
use std::collections::HashSet;

pub(super) struct LoadedData {
    pub symbols: Vec<(SymbolRef, u64)>,
    pub working: Vec<(SymbolRef, usize)>,
    pub memory: Vec<DataMemory>,
    pub exports: Vec<(forge_ir::ImmStr, u64)>,
}

pub(super) fn load(
    globals: &[&CompiledGlobal],
    layout: &DataLayout,
    resolve: impl Fn(&str) -> Option<u64>,
    is_defined: impl Fn(&str) -> bool,
    addresses: &mut AddressSpace,
    native: bool,
) -> Result<LoadedData, IrError> {
    let mut names = HashSet::new();
    for global in globals {
        // 本装载器分配宿主地址空间 0。其他空间须有专用映射器，不能用普通堆代替。
        if global.addr_space != 0 || global.symbol.tls_model.is_some() || global.is_ifunc {
            return Err(IrError::capability(
                "ABI_JIT_DATA_PROVIDER",
                format!(
                    "JIT global `{}` requires an address-space/TLS/ifunc loader",
                    global.name
                ),
            ));
        }
        forge_ir::DataRelocation::validate_all(&global.relocations, global.size)?;
        // 合并、弱定义和可丢弃定义需要链接会话裁决；不能偷偷作为强定义分配。
        if !matches!(
            global.symbol.linkage,
            Linkage::External | Linkage::Internal | Linkage::Private
        ) || global.symbol.comdat.is_some()
        {
            return Err(IrError::capability(
                "ABI_LINK_SYMBOL_SELECTION",
                format!("JIT global `{}` requires linkage selection", global.name),
            ));
        }
        if !global.alignment.is_power_of_two() || global.allocation_size < global.size {
            return Err(IrError::Semantic(format!(
                "invalid JIT global layout: {}",
                global.name
            )));
        }
        for identity in [
            SymbolRef::Named(global.name.clone()),
            SymbolRef::Global(global.id),
        ] {
            if !names.insert(identity.clone()) {
                return Err(IrError::Semantic(format!(
                    "duplicate JIT data symbol `{identity}`"
                )));
            }
        }
        if global.symbol.linkage == Linkage::External
            && !matches!(global.initializer, DataInitializer::Declaration)
            && is_defined(&global.name)
        {
            return Err(IrError::Semantic(format!(
                "duplicate JIT global definition `{}`",
                global.name
            )));
        }
    }
    let mut result = LoadedData {
        symbols: vec![],
        working: vec![],
        memory: vec![],
        exports: vec![],
    };
    let bits = layout.pointer_size(0) * 8;
    for global in globals {
        let address = match &global.initializer {
            DataInitializer::Declaration => resolve(&global.name).ok_or_else(|| {
                IrError::Semantic(format!("unresolved JIT global `{}`", global.name))
            })?,
            initializer => {
                let initial = match initializer {
                    DataInitializer::Bytes(bytes) => bytes.as_slice(),
                    DataInitializer::Zero => &[],
                    DataInitializer::Declaration => unreachable!(),
                };
                let memory = DataMemory::new(global.allocation_size, global.alignment, initial)
                    .map_err(|error| IrError::Emit(error.to_string()))?;
                let address = if native {
                    memory.as_ptr() as usize as u64
                } else {
                    addresses.allocate(
                        layout.pointer_size(0) * 8,
                        global.allocation_size,
                        u64::from(global.alignment),
                    )?
                };
                for reference in [
                    SymbolRef::Named(global.name.clone()),
                    SymbolRef::Global(global.id),
                ] {
                    result.working.push((reference, memory.as_ptr() as usize));
                }
                result.memory.push(memory);
                address
            }
        };
        if address == 0 || !address.is_multiple_of(u64::from(global.alignment)) {
            return Err(IrError::Semantic(format!(
                "JIT global `{}` address does not satisfy its alignment",
                global.name
            )));
        }
        if !super::memory::address_fits(address, global.allocation_size, bits) {
            return Err(IrError::Semantic(format!(
                "JIT global `{}` address does not fit target pointer width",
                global.name
            )));
        }
        result
            .symbols
            .push((SymbolRef::Named(global.name.clone()), address));
        result.symbols.push((SymbolRef::Global(global.id), address));
        if global.symbol.linkage == Linkage::External
            && !matches!(global.initializer, DataInitializer::Declaration)
        {
            result.exports.push((global.name.clone(), address));
        }
    }
    Ok(result)
}

/// 全部函数／数据已取得最终地址后再求值，允许前向与环形地址引用。
/// 不通过指针读取目标内容；引用只取地址，因此环不会形成求值递归。
pub(super) fn finish(
    globals: &[CompiledGlobal],
    memory: &mut [DataMemory],
    layout: &DataLayout,
    resolve: impl Fn(&str) -> Option<u64>,
) -> Result<(), IrError> {
    for (global, memory) in globals
        .iter()
        .filter(|g| !matches!(g.initializer, DataInitializer::Declaration))
        .zip(memory)
    {
        if !global.relocations.is_empty() {
            let mut bytes = match &global.initializer {
                DataInitializer::Bytes(bytes) => bytes.clone(),
                DataInitializer::Zero => vec![
                    0;
                    usize::try_from(global.size).map_err(|_| {
                        IrError::Emit("data size exceeds host capacity".into())
                    })?
                ],
                DataInitializer::Declaration => unreachable!(),
            };
            forge_ir::DataRelocation::apply_all(
                &global.relocations,
                &mut bytes,
                layout.endianness,
                |name, addr_space| {
                    if addr_space != 0 {
                        return Err(IrError::capability(
                            "ABI_JIT_DATA_PROVIDER",
                            "data reference needs an address-space provider",
                        ));
                    }
                    resolve(name)
                        .map(forge_ir::util::big::Big::from)
                        .ok_or_else(|| {
                            IrError::Semantic(format!("unresolved JIT data reference {name}"))
                        })
                },
            )?;
            memory
                .write(0, &bytes)
                .map_err(|e| IrError::Emit(e.to_string()))?;
        }
        if global.access == DataAccess::ReadOnly {
            memory.seal().map_err(|e| IrError::Emit(e.to_string()))?;
        }
    }
    Ok(())
}

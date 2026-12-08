//! 未发布模块的链接事务。局部编号只查本模块；导出名称才进入跨模块目录。
use super::memory::CodeMemory;
use super::{CompiledEntry, JitLoader, data, memory};
use crate::machine::target::TargetMachine;
use crate::{CompiledFunction, CompiledModule, SymbolRef};
use forge_ir::ir::symbol::Linkage;
use forge_ir::{FuncRef, ImmStr, IrError};
use forge_isa_runtime::mem::DataMemory;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use crate::pipeline::link_contracts as contracts;
#[cfg(test)]
mod tests;

/// 进程内不复用的模块身份；不是地址，也不依赖目标位宽。失败事务消耗的编号不回收。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ModuleId(u64);

impl ModuleId {
    fn allocate() -> Result<Self, IrError> {
        static NEXT: Mutex<u64> = Mutex::new(0);
        let mut next = NEXT
            .lock()
            .map_err(|_| IrError::Internal("module identity lock poisoned".into()))?;
        let id = Self(*next);
        *next = next
            .checked_add(1)
            .ok_or_else(|| IrError::Internal("module identity exhausted".into()))?;
        Ok(id)
    }
}

/// 模块拥有的函数身份；不能用另一模块的局部 FuncRef 查询该函数。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SymbolId {
    pub module: ModuleId,
    pub function: FuncRef,
}

/// 已完全链接的不可变模块。只暴露检查接口；内存不能被后续注册或装载改写。
pub struct ExecutableModule {
    target: Arc<crate::TargetSpec>,
    pub(super) id: ModuleId,
    pub(super) functions: HashMap<FuncRef, CompiledEntry>,
    pub(super) names: HashMap<ImmStr, FuncRef>,
    pub(super) symbols: HashMap<SymbolRef, u64>,
    working_data: HashMap<SymbolRef, usize>,
    // 同一事务的代码共享一块映射，既保持前向调用距离，也一次性撤销写权限。
    // 模块只可借用，不可移出 loader；导入的其他已发布模块由 loader 一起保活。
    _code: Option<Arc<CodeMemory>>,
    _data: Vec<DataMemory>,
    // 位于代码／数据映射之后释放；无重定位函数也可能引用库内地址，必须保活。
    // Rust 按字段声明顺序析构；运行时查询器的析构代码也可能依赖执行资源中的库，
    // 因而查询器必须先于执行资源释放，不能只保证机器码执行期间库仍在。
    _runtime: Vec<crate::RuntimeCapability>,
    _execution: Vec<crate::ExecutionResources>,
}

impl ExecutableModule {
    /// 发布后仍保留编译时的环境、完整布局和扩展，不从首个函数或 loader 重建。
    pub fn target(&self) -> &crate::TargetSpec {
        &self.target
    }
    pub fn id(&self) -> ModuleId {
        self.id
    }
    pub fn symbol(&self, name: &str) -> Option<SymbolId> {
        self.names.get(name).map(|&function| SymbolId {
            module: self.id,
            function,
        })
    }
    pub fn function(&self, id: FuncRef) -> Option<&CompiledFunction> {
        self.functions.get(&id).map(|entry| &entry.function)
    }
    pub fn lookup(&self, reference: &SymbolRef) -> Option<u64> {
        self.symbols.get(reference).copied()
    }
    /// 工作存储用于检查字节；lookup 返回的客体地址不能在宿主解引用。
    /// 只接受本模块拥有的定义，不为外部声明伪造宿主存储。
    pub fn working_ptr(&self, reference: &SymbolRef) -> Option<*const u8> {
        let function = match reference {
            SymbolRef::Function(id) => self.functions.get(id),
            SymbolRef::Named(name) => self.names.get(name).and_then(|id| self.functions.get(id)),
            _ => None,
        };
        function
            .map(|entry| entry.working_address as *const u8)
            .or_else(|| self.data_ptr(reference))
    }
    pub(super) fn data_ptr(&self, reference: &SymbolRef) -> Option<*const u8> {
        self.working_data
            .get(reference)
            .map(|&address| address as *const u8)
    }
}

/// 构建期只保存产物；finish 成功前，任何入口均不在 loader 中可见。
/// 可同时暂存多个模块，解析它们之间的前向命名引用；失败由 RAII 丢弃全部映射。
pub struct LinkSession<'a, M: TargetMachine> {
    loader: &'a mut JitLoader<M>,
    modules: Vec<(ModuleId, CompiledModule)>,
}

impl<'a, M: TargetMachine> LinkSession<'a, M> {
    pub(super) fn new(loader: &'a mut JitLoader<M>) -> Self {
        Self {
            loader,
            modules: vec![],
        }
    }
    pub fn add(&mut self, module: CompiledModule) -> Result<ModuleId, IrError> {
        if module.isa() != self.loader.context.machine().isa_info().name() {
            return Err(IrError::Semantic(format!(
                "JIT ISA mismatch: artifact {} / loader {}",
                module.isa(),
                self.loader.context.machine().isa_info().name()
            )));
        }
        let id = ModuleId::allocate()?;
        self.modules.push((id, module));
        Ok(id)
    }
    pub fn finish(self) -> Result<(), IrError> {
        link(self.loader, self.modules)
    }
}

fn link<M: TargetMachine>(
    loader: &mut JitLoader<M>,
    input: Vec<(ModuleId, CompiledModule)>,
) -> Result<(), IrError> {
    // 先给符号级违约明确诊断；地址域、分配和外部查询都不能掩盖类型／端序冲突。
    let contracts = contracts::validate(&loader.contracts, input.iter().map(|(_, m)| m))?;
    let target = input.first().map(|(_, module)| module.target().clone());
    // 同一事务共享代码／GOT 地址空间，不能把不同指针域拼进同一映像。
    if let Some(target) = &target {
        for (_, module) in &input {
            if !target.same_call_domain(module.target()) {
                return Err(IrError::Semantic(
                    "JIT transaction target address domain mismatch".into(),
                ));
            }
        }
    }
    let native = target
        .as_ref()
        .is_some_and(|target| memory::native(target, loader.host_abi.as_deref()));
    let mut addresses = loader.address_space.clone();
    let mut exports = HashSet::new();
    let mut size = 0usize;
    for (_, module) in &input {
        let mut names = HashSet::new();
        for (name, info, definition) in module
            .iter_units()
            .map(|u| (&u.name, &u.symbol, true))
            .chain(module.imports().iter().map(|u| (&u.name, &u.symbol, false)))
            .chain(module.globals().iter().map(|g| {
                (
                    &g.name,
                    &g.symbol,
                    !matches!(g.initializer, crate::DataInitializer::Declaration),
                )
            }))
        {
            let exported = info.linkage == Linkage::External;
            if !names.insert(name.clone()) {
                return Err(IrError::Semantic(format!("duplicate module symbol {name}")));
            }
            if definition
                && exported
                && (!exports.insert(name.clone()) || loader.has_definition(name.as_str()))
            {
                return Err(IrError::Semantic(format!(
                    "duplicate JIT definition {name}"
                )));
            }
        }
        for unit in module.iter_units() {
            unit.artifact.validate()?;
            // 普通符号回调只能提供进程地址，不能提供线程／模块偏移或 TLS 描述符。
            // 在任何外部解析和内存分配前拒绝，整个安装事务不发布部分结果。
            for relocation in &unit.artifact.function.relocations {
                relocation.kind.require_address_resolution()?;
            }
            if unit.artifact.function.target != *module.target()
                || unit.artifact.signature.target != unit.artifact.function.target
            {
                return Err(IrError::Semantic(
                    "compiled function target differs from module or signature".into(),
                ));
            }
            // 在分配和发布前检查整个事务，包含未导出的被调函数。只在 bind 检查入口
            // 会漏掉调用链中的扩展要求；loader 的独立参照固定，旧模块也经过同一门禁。
            // 异构产物仍可装载检查，但绑定不会授予本机执行能力。
            if let Some(host) = loader
                .host_abi
                .as_ref()
                .filter(|host| host.supports(&unit.artifact.function.target))
            {
                let missing: Vec<_> = host
                    .missing_features(unit.artifact.signature.target.features())
                    .collect();
                if !missing.is_empty() {
                    return Err(IrError::Semantic(format!(
                        "JIT function {} requires unavailable host features: {}",
                        unit.name,
                        missing.join(", ")
                    )));
                }
            }
            // 能力缺失必须在分配／解析外部符号前失败；没有重定位的代码无需编码器。
            if !unit.artifact.function.relocations.is_empty() {
                unit.artifact.relocations.patcher()?;
            }
            let alignment = usize::try_from(unit.artifact.function.alignment)
                .ok()
                .filter(|&n| n != 0)
                .ok_or_else(|| IrError::Semantic("invalid compiled function alignment".into()))?;
            if unit.artifact.function.code.is_empty() {
                return Err(IrError::Semantic(format!("empty code for {}", unit.name)));
            }
            size = size
                .checked_add(unit.artifact.function.code.len())
                .and_then(|s| s.checked_add(alignment - 1))
                .filter(|&s| s <= isize::MAX as usize)
                .ok_or_else(|| IrError::Semantic("JIT code size overflow".into()))?;
            // GOT 与代码共用最终映射，保证窄 PC 位移可达；槽只保存不可变地址，
            // 发布时与代码一起撤销写权限。空间按目标布局预留，不采用宿主 usize。
            let (pointer_bytes, pointer_align) = module.target().data_layout().pointer_layout[&0];
            let slot_size = usize::try_from(pointer_bytes)
                .ok()
                .and_then(|bytes| bytes.checked_add(pointer_align as usize - 1))
                .ok_or_else(|| IrError::Semantic("JIT GOT slot size overflow".into()))?;
            let slots = unit
                .artifact
                .function
                .relocations
                .iter()
                .filter(|r| r.kind.needs_got())
                .count();
            size = slots
                .checked_mul(slot_size)
                .and_then(|bytes| size.checked_add(bytes))
                .filter(|&size| size <= isize::MAX as usize)
                .ok_or_else(|| IrError::Semantic("JIT GOT image size overflow".into()))?;
        }
    }
    // 一次分配最终地址，全部修正发生在 Vec 中；RX 映射在成功前不对外可见。
    let mut image = vec![0; size];
    let mut memory = if size == 0 {
        None
    } else {
        Some(CodeMemory::new(size, native)?)
    };
    let working_base = memory.as_ref().map_or(0, |m| m.as_ptr() as usize);
    let base = if size == 0 {
        0
    } else if native {
        working_base as u64
    } else {
        addresses.allocate(
            target.as_ref().expect("code target").pointer_bits(),
            u64::try_from(size)
                .map_err(|_| IrError::Emit("JIT image exceeds address carrier".into()))?,
            1,
        )?
    };
    let mut cursor = 0usize;
    let mut staged = Vec::new();
    let mut visible = HashMap::new();
    let mut function_exports = HashMap::new();
    let mut data_exports = HashMap::new();
    let mut pending = Vec::new();
    for (id, module) in input {
        let crate::CompiledModuleParts {
            functions: units,
            imports,
            globals,
            target,
            ..
        } = module.into_parts();
        let mut loaded = ExecutableModule {
            target: target.clone(),
            id,
            functions: HashMap::new(),
            names: HashMap::new(),
            symbols: HashMap::new(),
            working_data: HashMap::new(),
            _code: None,
            _data: vec![],
            _execution: vec![],
            _runtime: vec![],
        };
        for unit in units {
            // 已在分配前验证；消费产物的对齐，不从装载器或 ISA 名字重建。
            let alignment = unit.artifact.function.alignment as usize;
            let absolute = base
                .checked_add(cursor as u64)
                .ok_or_else(|| IrError::Semantic("code address overflow".into()))?;
            cursor +=
                ((alignment as u64 - absolute % alignment as u64) % alignment as u64) as usize;
            let address = base + cursor as u64;
            loaded.symbols.insert(SymbolRef::Function(unit.id), address);
            loaded
                .symbols
                .insert(SymbolRef::Named(unit.name.clone()), address);
            loaded.names.insert(unit.name.clone(), unit.id);
            if unit.symbol.linkage == Linkage::External {
                visible.insert(unit.name.clone(), address);
                function_exports.insert(
                    unit.name.clone(),
                    SymbolId {
                        module: id,
                        function: unit.id,
                    },
                );
            }
            // 局部标签与外部符号必须由同一编码能力解释。即使 ISA 名相同，
            // 装载器的机器也可能来自另一版本或另一配置，不能替换产物的实现。
            loaded._runtime.push(unit.artifact.runtime.clone());
            // 名称空间随函数产物而来，两个同名后端／不同函数可以绑定不同运行时。
            pending.push((
                id,
                unit.id,
                cursor,
                unit.artifact.relocations,
                unit.artifact.runtime,
            ));
            loaded._execution.push(unit.artifact.execution);
            let working_address = working_base + cursor;
            cursor += unit.artifact.function.code.len();
            loaded.functions.insert(
                unit.id,
                CompiledEntry {
                    function: unit.artifact.function,
                    jit_sig: unit.artifact.signature,
                    address,
                    working_address,
                    native,
                },
            );
        }
        staged.push((loaded, imports, globals, target));
    }
    // 定义先分配，声明后解析；同一事务的数据前向引用与函数前向引用采用同一目录。
    for (loaded, _, globals, layout) in &mut staged {
        let definitions: Vec<_> = globals
            .iter()
            .filter(|g| !matches!(g.initializer, crate::DataInitializer::Declaration))
            .collect();
        let data = data::load(
            &definitions,
            layout.data_layout(),
            |_| None,
            |_| false,
            &mut addresses,
            memory::native(layout, loader.host_abi.as_deref()),
        )?;
        visible.extend(data.exports);
        loaded.symbols.extend(data.symbols);
        loaded.working_data.extend(data.working);
        loaded._data = data.memory;
        for global in definitions
            .iter()
            .filter(|global| global.symbol.linkage == Linkage::External)
        {
            data_exports.insert(global.name.clone(), (loaded.id, global.id));
        }
    }
    // 一个事务对外部名字只查询一次。即使用户回调内部可变，所有模块也必须
    // 看到同一份解析结果；缓存属于本事务，失败不会污染 loader 的注册表。
    let resolved = RefCell::new(HashMap::<String, Option<u64>>::new());
    let resolve = |name: &str| {
        if let Some(address) = resolved.borrow().get(name) {
            return *address;
        }
        let address = visible
            .get(name)
            .copied()
            .or_else(|| loader.lookup_target_symbol(name, native))
            .filter(|&address| address != 0);
        resolved.borrow_mut().insert(name.to_owned(), address);
        address
    };
    for (loaded, imports, globals, layout) in &mut staged {
        for import in imports {
            let address = resolve(&import.name)
                .filter(|&address| address != 0)
                .ok_or_else(|| {
                    IrError::Semantic(format!("unresolved JIT function {}", import.name))
                })?;
            if !memory::address_fits(address, 1, layout.pointer_bits()) {
                return Err(IrError::Semantic(format!(
                    "JIT function {} address does not fit target pointer width",
                    import.name
                )));
            }
            loaded
                .symbols
                .insert(SymbolRef::Function(import.id), address);
            loaded
                .symbols
                .insert(SymbolRef::Named(import.name.clone()), address);
        }
        let declarations: Vec<_> = globals
            .iter()
            .filter(|g| matches!(g.initializer, crate::DataInitializer::Declaration))
            .collect();
        let data = data::load(
            &declarations,
            layout.data_layout(),
            resolve,
            |_| false,
            &mut addresses,
            memory::native(layout, loader.host_abi.as_deref()),
        )?;
        loaded.symbols.extend(data.symbols);
    }
    for (loaded, _, globals, layout) in &mut staged {
        // 同名私有对象优先在本模块解析；只有缺失名称才查询事务导出和外部目录。
        data::finish(globals, &mut loaded._data, layout.data_layout(), |name| {
            loaded
                .symbols
                .get(&SymbolRef::Named(name.into()))
                .copied()
                .or_else(|| resolve(name))
        })?;
    }
    let mut modules: HashMap<_, _> = staged.into_iter().map(|(m, _, _, _)| (m.id, m)).collect();
    for (id, function, offset, patcher, runtime) in pending {
        let module = modules.get_mut(&id).expect("staged module");
        let entry = module
            .functions
            .get_mut(&function)
            .expect("staged function");
        // 缓存限于本产物，不能让另一个实例的同名运行时地址命中它。
        let mut runtime_addresses = HashMap::new();
        // 每函数保留独立运行时身份；同一符号的多次 GOT 引用只分配一个槽。
        let mut got_addresses = HashMap::new();
        for reloc in &entry.function.relocations {
            let target = if let SymbolRef::Runtime(name) = &reloc.symbol {
                if let Some(address) = runtime_addresses.get(name) {
                    *address
                } else {
                    let address = u64::try_from(runtime.resolve(name)?).map_err(|_| {
                        IrError::Emit("runtime address exceeds relocation address carrier".into())
                    })?;
                    runtime_addresses.insert(name.clone(), address);
                    address
                }
            } else {
                reloc
                    .symbol
                    .code_address(entry.address, entry.function.code.len())?
                    .or_else(|| module.symbols.get(&reloc.symbol).copied())
                    .or_else(|| reloc.symbol.name().and_then(resolve))
                    .ok_or_else(|| {
                        IrError::Semantic(format!(
                            "unresolved JIT reference {} in {id:?}",
                            reloc.symbol
                        ))
                    })?
            };
            // 绝对重定位按**字段宽度**校验地址：编码结果取决于该字段自身的字节数，
            // 不能拿 IR 数据布局声明的指针宽度当载体（布局数据可以故意写错，
            // `relocation_encoding_is_independent_of_ir_data_endianness_and_pointer_width`
            // 就覆盖这种情形）。相对重定位写的是位移，仍按目标指针宽度约束地址。
            let carrier_bits = if reloc.kind.is_relative() {
                module.target.pointer_bits()
            } else {
                reloc.kind.width_bytes().saturating_mul(8)
            };
            if !memory::address_fits(target, 1, carrier_bits) {
                return Err(IrError::Semantic(
                    "JIT reference address does not fit relocation carrier width".into(),
                ));
            }
            let target = if reloc.kind.needs_got() {
                if let Some(address) = got_addresses.get(&reloc.symbol) {
                    *address
                } else {
                    let (bytes, align) = module.target.data_layout().pointer_layout[&0];
                    let align = align as usize;
                    let absolute = base
                        .checked_add(cursor as u64)
                        .ok_or_else(|| IrError::Emit("JIT GOT address overflow".into()))?;
                    cursor = cursor
                        .checked_add(
                            ((align as u64 - absolute % align as u64) % align as u64) as usize,
                        )
                        .ok_or_else(|| IrError::Emit("JIT GOT alignment overflow".into()))?;
                    let end = cursor
                        .checked_add(bytes as usize)
                        .filter(|&end| end <= image.len())
                        .ok_or_else(|| IrError::Emit("JIT GOT exceeds reserved image".into()))?;
                    forge_isa_runtime::relocation::write_integer(
                        &mut image[cursor..end],
                        i128::from(target),
                        false,
                        module.target.endian(),
                    )?;
                    let address = base + cursor as u64;
                    cursor = end;
                    got_addresses.insert(reloc.symbol.clone(), address);
                    address
                }
            } else {
                target
            };
            super::relocation::apply(
                &mut entry.function.code,
                reloc,
                target,
                entry.address,
                patcher.patcher()?,
            )?;
        }
        image[offset..offset + entry.function.code.len()].copy_from_slice(&entry.function.code);
    }
    if let Some(memory) = &mut memory {
        memory.finish(&image)?;
    }
    let memory = memory.map(Arc::new);
    for module in modules.values_mut() {
        module._code = memory.clone();
    }
    // 发布点之后没有可失败的链接操作，也没有调用用户 resolver。已发布模块永不替换。
    loader.modules.extend(modules);
    loader.compiled.extend(function_exports);
    loader.data_exports.extend(data_exports);
    loader.symbols.extend(visible);
    loader.contracts.extend(contracts);
    loader.address_space = addresses;
    Ok(())
}

//! 外部镜像链接只消费实际产物：模块编号、目标布局、声明和实例重定位能力。
//! 本模块没有 ISA、寄存器或设备目录；启动代码和客体资源预算由具体执行器提供。
use code_forge::backend::machine::reloc_patcher::{RelocPatcher, apply_relocation};
use code_forge::backend::{
    CompiledArtifact, CompiledFunction, CompiledGlobal, CompiledModule, DataAccess, DataInitializer,
};
use code_forge::ir::ir::symbol::Linkage;
use code_forge::ir::{DataRelocation, Endianness, IrError, util::big::Big};
use code_forge::{SymbolRef, backend::TargetSpec};
use std::collections::HashMap;

struct Function<'a> {
    module: usize,
    id: u32,
    name: String,
    code: &'a CompiledFunction,
    patcher: Option<&'a dyn RelocPatcher>,
    exported: bool,
    artifact: Option<&'a CompiledArtifact>,
}

/// 独立 ABI 参照可混排真实编译产物与手写指令；二者的实例能力分别交付。
pub enum ImageFunction<'a> {
    Compiled {
        id: u32,
        artifact: &'a CompiledArtifact,
    },
    Code {
        id: u32,
        code: &'a CompiledFunction,
        patcher: Option<&'a dyn RelocPatcher>,
    },
}

/// 借用整个产物集合，运行结束前产物持有的实例和执行资源仍存活。
pub struct ImageInput<'a> {
    functions: Vec<Function<'a>>,
    modules: Vec<&'a CompiledModule>,
    target: &'a TargetSpec,
}

impl<'a> ImageInput<'a> {
    /// 独立入口的镜像编号为 0；模块引用必须交付完整模块，不能猜测其源编号。
    /// 借用完整产物，在镜像构建及运行期间保留实例能力与执行资源。
    pub fn artifact(artifact: &'a CompiledArtifact) -> Result<Self, String> {
        if artifact
            .function
            .relocations
            .iter()
            .any(|r| matches!(r.symbol, SymbolRef::Function(_) | SymbolRef::Global(_)))
        {
            return Err(
                "single artifact needs its complete module for module-local references".into(),
            );
        }
        let mut input = Self::mixed(&[ImageFunction::Compiled { id: 0, artifact }])?;
        input.functions[0].name = "entry".into();
        Ok(input)
    }

    pub fn compiled(modules: &[&'a CompiledModule]) -> Result<Self, String> {
        let first = modules.first().ok_or("empty guest module set")?;
        CompiledModule::validate_link_contracts(modules.iter().copied())
            .map_err(|e| e.to_string())?;
        let mut functions = Vec::new();
        for (index, module) in modules.iter().enumerate() {
            if !first.target().same_call_domain(module.target()) {
                return Err("guest modules have different call domains".into());
            }
            for unit in module.iter_units() {
                let artifact = &unit.artifact;
                artifact.validate().map_err(|e| e.to_string())?;
                if artifact.function.target != *module.target()
                    || artifact.signature.target != *module.target()
                    || artifact.object_link != *module.object_link()
                {
                    return Err(format!(
                        "{}: inconsistent compiled artifact contract",
                        unit.name
                    ));
                }
                functions.push(Function {
                    module: index,
                    id: unit.id.index(),
                    name: unit.name.to_string(),
                    code: &artifact.function,
                    patcher: if artifact.function.relocations.is_empty() {
                        None
                    } else {
                        artifact.relocations.patcher().map_err(|e| e.to_string())?
                    },
                    exported: unit.symbol.linkage == Linkage::External,
                    artifact: Some(artifact),
                });
            }
        }
        Ok(Self {
            functions,
            modules: modules.to_vec(),
            target: first.target(),
        })
    }

    /// 手写 ABI 参照显式交付编号和编码器，不为裸机器码虚构源码签名或编译能力。
    pub fn code(
        functions: &'a [(u32, CompiledFunction)],
        patcher: Option<&'a dyn RelocPatcher>,
    ) -> Result<Self, String> {
        let functions: Vec<_> = functions
            .iter()
            .map(|(id, code)| ImageFunction::Code {
                id: *id,
                code,
                patcher,
            })
            .collect();
        Self::mixed(&functions)
    }

    /// 编号由参照夹具交付；编译产物保留签名、补丁器及资源，不退化为裸代码。
    pub fn mixed(functions: &[ImageFunction<'a>]) -> Result<Self, String> {
        let mut entries = Vec::new();
        for function in functions {
            let (id, code, patcher, artifact) = match function {
                ImageFunction::Compiled { id, artifact } => {
                    artifact.validate().map_err(|e| e.to_string())?;
                    let patcher = if artifact.function.relocations.is_empty() {
                        None
                    } else {
                        artifact.relocations.patcher().map_err(|e| e.to_string())?
                    };
                    (*id, &artifact.function, patcher, Some(*artifact))
                }
                ImageFunction::Code { id, code, patcher } => (*id, *code, *patcher, None),
            };
            entries.push(Function {
                module: 0,
                id,
                name: format!("code{id}"),
                code,
                patcher,
                exported: false,
                artifact,
            });
        }
        let first = entries.first().ok_or("empty guest code set")?;
        let target = &first.code.target;
        if entries
            .iter()
            .any(|f| !target.same_call_domain(&f.code.target))
        {
            return Err("guest code has different call domains".into());
        }
        Ok(Self {
            functions: entries,
            modules: vec![],
            target,
        })
    }

    pub fn target(&self) -> &TargetSpec {
        self.target
    }

    /// 先完成所有地址布局，再解析声明和初值表达式。失败只丢弃私有镜像。
    /// data_alignment 是容器的段边界，不能代替每个对象自己的对齐和分配跨度。
    pub fn link(
        &self,
        prefix: &[u8],
        base: u64,
        data_alignment: u32,
        budget: usize,
    ) -> Result<LinkedImage<'a>, String> {
        // 镜像链接器没有系统 TLS 提供者，不能把 TLS 槽当作普通客体地址解析。
        for function in &self.functions {
            for relocation in &function.code.relocations {
                relocation
                    .kind
                    .require_address_resolution()
                    .map_err(|e| e.to_string())?;
            }
        }
        if prefix.len() > budget {
            return Err("guest image exceeds resource budget".into());
        }
        let mut linked = LinkedImage {
            bytes: prefix.to_vec(),
            data_start: 0,
            read_only_end: 0,
            base,
            module_count: self.modules.len().max(1),
            symbols: HashMap::new(),
            names: HashMap::new(),
            functions: HashMap::new(),
            exports: HashMap::new(),
            artifacts: HashMap::new(),
        };
        let mut starts = Vec::new();
        for function in &self.functions {
            let code = function.code;
            if code.code.is_empty() || code.code_size != code.code.len() {
                return Err(format!("{}: invalid guest code size", function.name));
            }
            let start = reserve(
                &mut linked.bytes,
                base,
                code.alignment,
                code.code.len(),
                budget,
            )?;
            linked.bytes[start..start + code.code.len()].copy_from_slice(&code.code);
            let address = base
                .checked_add(start as u64)
                .ok_or("guest code address overflow")?;
            linked.define(
                function.module,
                SymbolRef::Function(code_forge::ir::FuncRef::new(function.id)),
                &function.name,
                address,
                function.exported,
            )?;
            if let Some(artifact) = function.artifact {
                linked.artifacts.insert(address, artifact);
            }
            starts.push(start);
        }
        linked.data_start = if self.modules.iter().any(|m| {
            m.globals()
                .iter()
                .any(|g| !matches!(g.initializer, DataInitializer::Declaration))
        }) {
            reserve(&mut linked.bytes, base, data_alignment, 0, budget)?
        } else {
            linked.bytes.len()
        };
        let mut globals = Vec::new();
        // 权限相同的对象连续布局，在权限转换处按执行器的保护粒度分离。对象自己的
        // 对齐和分配跨度仍逐一兑现；模块顺序或源声明交错不能使可写对象进入只读页。
        for access in [DataAccess::ReadOnly, DataAccess::ReadWrite] {
            if access == DataAccess::ReadWrite {
                linked.read_only_end = reserve(&mut linked.bytes, base, data_alignment, 0, budget)?;
            }
            for (index, module) in self.modules.iter().enumerate() {
                for global in module.globals().iter().filter(|g| g.access == access) {
                    validate_global(global)?;
                    if matches!(global.initializer, DataInitializer::Declaration) {
                        continue;
                    }
                    let size = usize::try_from(global.allocation_size)
                        .map_err(|_| "guest data size overflow")?;
                    let start = reserve(&mut linked.bytes, base, global.alignment, size, budget)?;
                    if let DataInitializer::Bytes(bytes) = &global.initializer {
                        linked.bytes[start..start + bytes.len()].copy_from_slice(bytes);
                    }
                    linked.define(
                        index,
                        SymbolRef::Global(global.id),
                        global.name.as_str(),
                        base.checked_add(start as u64)
                            .ok_or("guest data address overflow")?,
                        global.symbol.linkage == Linkage::External,
                    )?;
                    globals.push((index, global, start));
                }
            }
        }
        for (index, module) in self.modules.iter().enumerate() {
            for import in module.imports() {
                let address = linked.export(import.name.as_str())?;
                linked.alias(
                    index,
                    SymbolRef::Function(import.id),
                    import.name.as_str(),
                    address,
                )?;
            }
            for global in module
                .globals()
                .iter()
                .filter(|g| matches!(g.initializer, DataInitializer::Declaration))
            {
                let address = linked.export(global.name.as_str())?;
                if address % u64::from(global.alignment) != 0 {
                    return Err(format!(
                        "{}: guest declaration alignment mismatch",
                        global.name
                    ));
                }
                linked.alias(
                    index,
                    SymbolRef::Global(global.id),
                    global.name.as_str(),
                    address,
                )?;
            }
        }
        let end = base
            .checked_add(linked.bytes.len() as u64)
            .ok_or("guest image address overflow")?;
        let bits = self.target.pointer_bits();
        if bits < 64
            && (base >= (1u64 << bits)
                || end > (1u64 << bits)
                || linked
                    .symbols
                    .values()
                    .any(|&address| address >= (1u64 << bits)))
        {
            return Err("guest image exceeds its pointer address space".into());
        }
        for (function, &start) in self.functions.iter().zip(&starts) {
            let code = function.code;
            for relocation in &code.relocations {
                let address = relocation
                    .symbol
                    .code_address(base + start as u64, code.code.len())
                    .map_err(|e| e.to_string())?
                    .map(Ok)
                    .unwrap_or_else(|| linked.resolve(function.module, &relocation.symbol))?;
                apply_relocation(
                    &mut linked.bytes[start..start + code.code.len()],
                    relocation,
                    address,
                    base + start as u64,
                    function.patcher,
                )
                .map_err(|e| e.to_string())?;
            }
        }
        for (module, global, start) in globals {
            let size = usize::try_from(global.size).map_err(|_| "guest object size overflow")?;
            let mut bytes = linked.bytes[start..start + size].to_vec();
            DataRelocation::apply_all(
                &global.relocations,
                &mut bytes,
                self.modules[module].data_layout().endianness,
                |name, address_space| {
                    if address_space != 0 {
                        return Err(IrError::Unsupported(
                            "guest data needs an address-space provider".into(),
                        ));
                    }
                    linked
                        .named(module, name)
                        .map(Big::from)
                        .map_err(IrError::Semantic)
                },
            )
            .map_err(|e| e.to_string())?;
            linked.bytes[start..start + size].copy_from_slice(&bytes);
        }
        Ok(linked)
    }
}

fn validate_global(global: &CompiledGlobal) -> Result<(), String> {
    if global.addr_space != 0 || global.is_ifunc {
        return Err(format!(
            "{}: guest image needs an address-space or ifunc provider",
            global.name
        ));
    }
    if !global.alignment.is_power_of_two()
        || global.allocation_size < global.size
        || matches!(&global.initializer, DataInitializer::Bytes(bytes) if bytes.len() as u64 != global.size)
        || (matches!(global.initializer, DataInitializer::Declaration)
            && !global.relocations.is_empty())
    {
        return Err(format!(
            "{}: invalid guest object layout or initializer",
            global.name
        ));
    }
    DataRelocation::validate_all(&global.relocations, global.size).map_err(|e| e.to_string())
}

fn reserve(
    bytes: &mut Vec<u8>,
    base: u64,
    alignment: u32,
    size: usize,
    budget: usize,
) -> Result<usize, String> {
    if alignment == 0 {
        return Err("invalid guest image alignment".into());
    }
    let alignment = u64::from(alignment);
    let address = base
        .checked_add(bytes.len() as u64)
        .ok_or("guest image address overflow")?;
    // 代码对齐可为 3、13 等任意正步长；对象自己的二次幂约束在对象校验中检查。
    let padding = (alignment - address % alignment) % alignment;
    let aligned = address
        .checked_add(padding)
        .ok_or("guest image alignment overflow")?;
    let start = usize::try_from(aligned - base).map_err(|_| "guest image offset overflow")?;
    let end = start
        .checked_add(size)
        .filter(|&end| end <= budget)
        .ok_or("guest image exceeds resource budget")?;
    bytes.resize(end, 0);
    Ok(start)
}

pub struct LinkedImage<'a> {
    pub bytes: Vec<u8>,
    pub data_start: usize,
    /// 代码与只读对象之后的保护边界；只读初值重定位已完成，可写对象从此处起分配。
    pub read_only_end: usize,
    base: u64,
    module_count: usize,
    symbols: HashMap<(usize, SymbolRef), u64>,
    names: HashMap<(usize, String), u64>,
    functions: HashMap<(usize, String), u64>,
    exports: HashMap<String, u64>,
    // 地址来自同一次布局与声明解析；入口契约不能另外按名字猜一个提供者。
    artifacts: HashMap<u64, &'a CompiledArtifact>,
}

pub(super) enum Entry<'a> {
    Named { module: usize, name: &'a str },
    Code(u32),
}

impl Entry<'_> {
    pub(super) fn offset(&self, image: &LinkedImage) -> Result<usize, String> {
        match self {
            Self::Named { module, name } => image.offset(*module, name),
            Self::Code(id) => image.code_offset(*id),
        }
    }

    pub(super) fn artifact<'a>(
        &self,
        image: &LinkedImage<'a>,
    ) -> Result<Option<&'a CompiledArtifact>, String> {
        let offset = self.offset(image)?;
        Ok(image.artifacts.get(&(image.base + offset as u64)).copied())
    }
}

impl LinkedImage<'_> {
    fn define(
        &mut self,
        module: usize,
        id: SymbolRef,
        name: &str,
        address: u64,
        exported: bool,
    ) -> Result<(), String> {
        self.alias(module, id, name, address)?;
        if exported && self.exports.insert(name.to_owned(), address).is_some() {
            return Err(format!("duplicate guest export {name}"));
        }
        Ok(())
    }
    fn alias(
        &mut self,
        module: usize,
        id: SymbolRef,
        name: &str,
        address: u64,
    ) -> Result<(), String> {
        if matches!(id, SymbolRef::Function(_)) {
            self.functions.insert((module, name.to_owned()), address);
        }
        if self.symbols.insert((module, id), address).is_some()
            || self
                .names
                .insert((module, name.to_owned()), address)
                .is_some()
        {
            return Err(format!("duplicate guest module identity {name}"));
        }
        Ok(())
    }
    fn export(&self, name: &str) -> Result<u64, String> {
        self.exports
            .get(name)
            .copied()
            .ok_or_else(|| format!("unresolved guest import {name}"))
    }
    pub fn named(&self, module: usize, name: &str) -> Result<u64, String> {
        self.check_module(module)?;
        self.names
            .get(&(module, name.to_owned()))
            .copied()
            .or_else(|| self.exports.get(name).copied())
            .ok_or_else(|| format!("unresolved guest symbol {name}"))
    }
    pub fn resolve(&self, module: usize, reference: &SymbolRef) -> Result<u64, String> {
        self.check_module(module)?;
        match reference {
            SymbolRef::Named(name) => self.named(module, name.as_str()),
            SymbolRef::Runtime(name) => Err(format!(
                "guest runtime {name} was not delivered; host addresses cannot enter a guest image"
            )),
            _ => self
                .symbols
                .get(&(module, reference.clone()))
                .copied()
                .ok_or_else(|| format!("unresolved guest module reference {reference}")),
        }
    }
    pub fn offset(&self, module: usize, name: &str) -> Result<usize, String> {
        self.check_module(module)?;
        // 入口只接受该模块的函数定义或已解析函数声明，不能把数据或别的模块当入口。
        let address = self
            .functions
            .get(&(module, name.to_owned()))
            .ok_or_else(|| format!("guest module {module} has no function entry {name}"))?;
        usize::try_from(address - self.base).map_err(|_| "guest entry offset overflow".into())
    }
    pub fn code_offset(&self, id: u32) -> Result<usize, String> {
        let address = self.resolve(0, &SymbolRef::Function(code_forge::ir::FuncRef::new(id)))?;
        usize::try_from(address - self.base).map_err(|_| "guest entry offset overflow".into())
    }
    fn check_module(&self, module: usize) -> Result<(), String> {
        if module >= self.module_count {
            return Err(format!("unknown guest module {module}"));
        }
        Ok(())
    }
}

/// 具体执行器确认其客体的地址和数据端序，通用镜像不能按 ISA 名推导这些事实。
pub(super) fn validate_target(input: &ImageInput<'_>, isa: &str) -> Result<(), String> {
    let target = input.target();
    if target.isa() != isa || target.pointer_bits() != 64 || target.endian() != Endianness::Little {
        return Err(format!(
            "{isa} executor cannot run the supplied guest target"
        ));
    }
    Ok(())
}

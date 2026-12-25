//! JIT 装载器：编译产物通过 LinkSession 完成链接后才发布。
//! 绑定检查签名，执行代码仍需显式 unsafe；外部地址的有效性由提供者保证。
use crate::machine::target::TargetMachine;
use crate::pipeline::compiler::CompileSession;
use crate::pipeline::error::CompileError;
use crate::pipeline::session::{CompiledModule, CompiledUnit};
use crate::pipeline::signature::JitSig;
use crate::{CompileContext, CompileOptions, CompiledFunction, SymbolRef};
use forge_ir::{
    FuncRef, FuncSigEntry, FunctionBuilder, FunctionSignature, ImmStr, IrError, Module, ModuleSigs,
};
use forge_isa_runtime::mem::MemError;
use std::collections::HashMap;
use std::sync::Arc;

mod abi;
mod binding;
mod data;
mod host;
mod link;
mod memory;
mod relocation;
#[cfg(feature = "jit_rust_abi")]
pub mod rust_abi;
mod signature;
mod symbols;
pub use binding::{JitBindError, JitFn, JitVariadicFn, VariadicTermination};
pub use host::HostAbi;
pub use link::{ExecutableModule, LinkSession, ModuleId, SymbolId};
pub use signature::{JitCallSignature, JitValue};
use symbols::platform_symbol_lookup;

fn mem_to_compile_err(e: MemError) -> IrError {
    IrError::Emit(e.0)
}
pub type SymbolResolver<'a> = dyn Fn(&str) -> Option<u64> + 'a;

/// 内存由所属 ExecutableModule 持有；入口只是该映射里的最终地址。
struct CompiledEntry {
    function: CompiledFunction,
    address: u64,
    // 只用于宿主字节访问，不参加目标重定位；所属模块保持此存储存活。
    working_address: usize,
    native: bool,
    jit_sig: JitSig,
}

/// 编译薄委托与不可变模块的所有者。没有待解析符号，也没有替换／卸载接口。
/// 模块间直接调用的依赖因此与整个 loader 同寿命；借用句柄不能逃离所有者。
pub struct JitLoader<M: TargetMachine> {
    context: Arc<CompileContext<M>>,
    host_abi: Option<Arc<HostAbi>>,
    address_space: memory::AddressSpace,
    modules: HashMap<ModuleId, ExecutableModule>,
    /// 只有导出函数进入名称目录；内部／私有函数用 ModuleId + FuncRef 查询。
    compiled: HashMap<ImmStr, SymbolId>,
    /// 数据工作存储按发布身份查询，不能凭地址相等认领另一指针域或私有对象。
    data_exports: HashMap<ImmStr, (ModuleId, forge_ir::GlobalId)>,
    /// 跨模块只共享原始名字；Function/Global 编号永远留在所属模块表里。
    symbols: HashMap<ImmStr, u64>,
    /// 包括已接受的外部声明；裸地址不具有可验证的实现签名。
    contracts: HashMap<ImmStr, crate::pipeline::link_contracts::SymbolContract>,
    /// 便捷 add_function 的独立调用序，不受整模块装载的局部编号影响。
    /// 首个成功函数建立布局域；未添加函数时不伪造默认目标布局。
    sigs: Option<ModuleSigs>,
    added_names: Vec<ImmStr>,
    #[allow(clippy::type_complexity)]
    user_resolver: Option<Box<dyn Fn(&str) -> Option<u64> + Send + Sync>>,
}

impl<M: TargetMachine> JitLoader<M> {
    pub fn new(machine: M) -> Self {
        Self::from_context(Arc::new(CompileContext::new(
            Arc::new(machine),
            CompileOptions::new(),
        )))
    }

    /// 流式定义并立刻链接单个函数：
    /// - 自动创建入口块并把入口参数切片传给构建闭包；
    /// - 若签名未显式指定调用约定（仍为默认值），且本机存在宿主 ABI 参照，则自动绑定宿主 C 约定。
    pub fn define_function(
        &mut self,
        name: &str,
        signature: FunctionSignature,
        build_fn: impl FnOnce(&mut FunctionBuilder, &[forge_ir::Value]),
    ) -> Result<(), IrError> {
        let mut sig = signature;
        if sig.calling_convention == forge_ir::CallConvId::default()
            && let Some(host) = self.host_abi.as_ref()
        {
            sig = sig.with_calling_convention(forge_ir::CallConvId::named(host.convention()));
        }
        self.add_function(name, &sig, |b| {
            let (_entry, params) = b.create_entry_block();
            build_fn(b, &params);
        })
    }
    /// 捕获请求与后端的独立宿主参照；不查询全局目录或从请求 ABI 反推执行能力。
    pub fn from_context(context: Arc<CompileContext<M>>) -> Self {
        let host_abi = context.machine().host_abi();
        Self {
            context,
            host_abi,
            address_space: Default::default(),
            modules: HashMap::new(),
            compiled: HashMap::new(),
            data_exports: HashMap::new(),
            symbols: HashMap::new(),
            contracts: HashMap::new(),
            sigs: None,
            added_names: vec![],
            user_resolver: None,
        }
    }
    /// 普通名称查询顺序：本次事务导出 → 已注册／已发布名字 → 用户回调 → 平台动态符号。
    /// 后端运行时是产物的独立名称空间，不参与此目录或用户定义冲突判断。
    /// 回调只影响以后链接；已发布模块内的地址不会被追溯修改。
    pub fn set_symbol_resolver(
        &mut self,
        resolver: impl Fn(&str) -> Option<u64> + Send + Sync + 'static,
    ) {
        self.user_resolver = Some(Box::new(resolver));
    }
    pub fn link_session(&mut self) -> LinkSession<'_, M> {
        LinkSession::new(self)
    }
    pub fn module(&self, id: ModuleId) -> Option<&ExecutableModule> {
        self.modules.get(&id)
    }

    /// 便捷函数单独成事务，可引用此前成功添加的函数或自身。
    /// 互递归／前向引用必须先构建完整 Module 或 LinkSession，不发布未链接的函数。
    pub fn add_function(
        &mut self,
        name: &str,
        signature: &FunctionSignature,
        build_fn: impl FnOnce(&mut FunctionBuilder),
    ) -> Result<(), IrError> {
        if self.has_definition(name) {
            return Err(IrError::Semantic(format!(
                "duplicate JIT definition {name}"
            )));
        }
        // 先构建 IR 才有真实属性与类型；递归调用也检查这份完整声明。
        let types = forge_ir::TypeContext::new();
        if let Some(signatures) = self
            .sigs
            .as_ref()
            .or_else(|| self.context.module_sigs().map(AsRef::as_ref))
        {
            types
                .borrow_mut()
                .set_data_layout(signatures.data_layout().clone());
        }
        let mut builder = FunctionBuilder::new(name, types, signature.clone());
        build_fn(&mut builder);
        let source = builder.finish()?;
        let mut sigs = match &self.sigs {
            Some(signatures) => signatures.clone(),
            None => ModuleSigs::new(
                self.context.module_sigs().map_or_else(
                    || source.types.borrow().data_layout.clone(),
                    |signatures| signatures.data_layout().clone(),
                ),
                self.context.target_triple().cloned(),
                vec![],
            )?,
        };
        sigs.push(FuncSigEntry::from_function(&source)?)?;
        let session =
            CompileSession::from_context(Arc::clone(&self.context)).with_module_sigs(sigs.clone());
        let mut artifact = session.compile(&source).map_err(CompileError::into_ir)?;
        for reloc in &mut artifact.function.relocations {
            if let SymbolRef::Function(id) = reloc.symbol {
                let i = id.index() as usize;
                reloc.symbol = if i == self.added_names.len() {
                    SymbolRef::Function(FuncRef::new(0))
                } else {
                    SymbolRef::Named(self.added_names.get(i).cloned().ok_or_else(|| {
                        IrError::Semantic(format!("unknown add_function reference {i}"))
                    })?)
                };
            }
        }
        let unit = CompiledUnit {
            id: FuncRef::new(0),
            name: name.into(),
            artifact,
            symbol: Default::default(),
        };
        let module = CompiledModule::single(unit);
        self.install(module)?;
        // 编译与链接都成功后才提交调用序；失败不会消耗便捷函数的编号。
        self.sigs = Some(sigs);
        self.added_names.push(name.into());
        Ok(())
    }
    pub fn compile_module(&mut self, module: &Module) -> Result<(), IrError> {
        let session = CompileSession::from_context(Arc::clone(&self.context));
        let compiled = session
            .compile_module(module)
            .map_err(CompileError::into_ir)?;
        self.install(compiled).map(|_| ())
    }
    /// 一份模块是一个完整事务；函数、数据、全部导入及重定位成功后才发布。
    /// 返回的身份可查询模块私有符号。同名导出失败，不替换旧地址或代码。
    pub fn install(&mut self, compiled: CompiledModule) -> Result<ModuleId, IrError> {
        let mut session = self.link_session();
        let id = session.add(compiled)?;
        session.finish()?;
        Ok(id)
    }
    /// 注册不可替换的外部地址。提供者保证地址与签名／权限以及 loader 存活期一致。
    pub fn register_external(&mut self, name: &str, addr: u64) -> Result<(), IrError> {
        if name.is_empty() || addr == 0 || self.has_definition(name) {
            return Err(IrError::Semantic(format!(
                "invalid or duplicate JIT external symbol {name}"
            )));
        }
        self.symbols.insert(name.into(), addr);
        Ok(())
    }
    /// 查询导出代码的工作存储；loader 保活字节，客体映像不赋予本机执行能力。
    pub fn get_ptr(&self, name: &str) -> Option<*const u8> {
        self.entry(name)
            .ok()
            .map(|e| e.working_address as *const u8)
    }
    pub fn signature(&self, name: &str) -> Option<&JitSig> {
        self.entry(name).ok().map(|e| &e.jit_sig)
    }
    pub fn function(&self, name: &str) -> Option<&CompiledFunction> {
        self.entry(name).ok().map(|e| &e.function)
    }
    fn entry(&self, name: &str) -> Result<&CompiledEntry, IrError> {
        let id = self.compiled.get(name).ok_or_else(|| {
            IrError::Internal(format!("function '{name}' not found in JIT exports"))
        })?;
        self.entry_by_id(*id)
    }
    fn entry_by_id(&self, id: SymbolId) -> Result<&CompiledEntry, IrError> {
        self.modules
            .get(&id.module)
            .and_then(|m| m.functions.get(&id.function))
            .ok_or_else(|| IrError::Internal("published JIT symbol has no owner".into()))
    }
    pub fn lookup_symbol(&self, name: &str) -> Option<u64> {
        self.lookup_target_symbol(name, true)
    }
    /// 客体解析器返回目标地址；宿主平台目录只有本机目标可以使用。
    fn lookup_target_symbol(&self, name: &str, native: bool) -> Option<u64> {
        self.symbols
            .get(name)
            .copied()
            .or_else(|| self.user_resolver.as_ref().and_then(|r| r(name)))
            .or_else(|| native.then(|| platform_symbol_lookup(name)).flatten())
    }
    /// 取得已发布数据的宿主工作存储；目标地址由 lookup_symbol 返回。
    /// 外部声明没有本装载器拥有的存储，因此不把解析器地址转换成可读指针。
    pub fn get_data_ptr(&self, name: &str) -> Option<*const u8> {
        let (module, global) = self.data_exports.get(name)?;
        self.modules
            .get(module)?
            .data_ptr(&SymbolRef::Global(*global))
    }
    fn has_definition(&self, name: &str) -> bool {
        self.symbols.contains_key(name)
    }
    /// 导出函数数；私有函数在所属模块内查询。
    pub fn len(&self) -> usize {
        self.compiled.len()
    }
    pub fn is_empty(&self) -> bool {
        self.compiled.is_empty()
    }
}
impl<M: TargetMachine + Clone + Default> Default for JitLoader<M> {
    fn default() -> Self {
        Self::new(M::default())
    }
}
#[cfg(test)]
mod tests;

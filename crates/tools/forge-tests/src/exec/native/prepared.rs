//! 缓存属于一次完整链接的所有者；入口身份及源码通道不能只凭函数名字复用。
use super::{Arguments, ResultChannel, channel, compile_adapter};
use code_forge::backend::{
    CompileContext, CompiledArtifact, CompiledModule, CompiledUnit, FunctionContract, TargetMachine,
};
use code_forge::ir::FuncRef;
use code_forge::jit::{JitLoader, ModuleId, SymbolId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    provider: usize,
    function: FuncRef,
    arguments: Arguments,
    result: ResultChannel,
}

type Entry = unsafe extern "C" fn(*const u8, *const u64) -> u64;

struct Adapter<M: TargetMachine> {
    // 裸入口永远不公开；它的映射及编译实例随同这个私有所有者存活。
    _jit: JitLoader<M>,
    entry: Entry,
    callee: usize,
    parameters: usize,
    result: ResultChannel,
}

struct Loaded<M: TargetMachine> {
    jit: JitLoader<M>,
    modules: Vec<CompiledModule>,
    ids: Vec<ModuleId>,
    context: Arc<CompileContext<M>>,
    cache: RefCell<HashMap<Key, Rc<Adapter<M>>>>,
}

/// 一次完整链接及其调用适配缓存。副本共享同一代码、全局数据与入口身份。
/// 不把模块装载或缓存放进进程全局，不跨请求复用同名 ABI 或实例资源。
pub struct PreparedNativeModule<M: TargetMachine> {
    loaded: Rc<Loaded<M>>,
}

impl<M: TargetMachine> Clone for PreparedNativeModule<M> {
    fn clone(&self) -> Self {
        Self {
            loaded: self.loaded.clone(),
        }
    }
}

/// 准备句柄保活实际被调模块和适配器；释放原输入及准备模块仍可调用。
/// 该句柄不导出裸函数指针，不承诺跨线程使用，执行的语义安全仍须由调用者证明。
pub struct PreparedNativeCall<M: TargetMachine> {
    _loaded: Rc<Loaded<M>>,
    adapter: Rc<Adapter<M>>,
}

impl<M: TargetMachine> Clone for PreparedNativeCall<M> {
    fn clone(&self) -> Self {
        Self {
            _loaded: self._loaded.clone(),
            adapter: self.adapter.clone(),
        }
    }
}

impl<M: TargetMachine> PreparedNativeModule<M> {
    /// 克隆完整产物并一次性完成链接；失败不交付准备对象。
    pub fn new(
        context: Arc<CompileContext<M>>,
        modules: &[&CompiledModule],
    ) -> Result<Self, String> {
        if modules.is_empty() {
            return Err("empty native module set".into());
        }
        let host = context
            .machine()
            .host_abi()
            .ok_or("native execution needs an independent host ABI reference")?;
        for module in modules {
            if !host.supports(module.target())
                || !host.supports_features(module.target().features())
            {
                return Err("compiled module is not compatible with the host call boundary".into());
            }
            for unit in module.iter_units() {
                let target = &unit.artifact.signature.target;
                if !host.supports(target) || !host.supports_features(target.features()) {
                    return Err(
                        "compiled artifact is not compatible with the host call boundary".into(),
                    );
                }
            }
        }
        let modules: Vec<_> = modules.iter().map(|m| (*m).clone()).collect();
        let mut jit = JitLoader::from_context(context.clone());
        let mut link = jit.link_session();
        let ids = modules
            .iter()
            .map(|m| link.add(m.clone()).map_err(|e| e.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        link.finish().map_err(|e| e.to_string())?;
        Ok(Self {
            loaded: Rc::new(Loaded {
                jit,
                modules,
                ids,
                context,
                cache: RefCell::new(HashMap::new()),
            }),
        })
    }

    /// 独立函数同样保留实际产物；模块局部引用仍须交付完整模块。
    pub fn from_artifact(
        context: Arc<CompileContext<M>>,
        artifact: &CompiledArtifact,
    ) -> Result<Self, String> {
        artifact.validate().map_err(|e| e.to_string())?;
        if artifact.function.relocations.iter().any(|r| {
            matches!(
                r.symbol,
                code_forge::SymbolRef::Function(_) | code_forge::SymbolRef::Global(_)
            )
        }) {
            return Err(
                "single artifact needs its complete module for module-local references".into(),
            );
        }
        let module = CompiledModule::single(CompiledUnit {
            id: FuncRef::new(0),
            name: "entry".into(),
            artifact: artifact.clone(),
            symbol: Default::default(),
        });
        Self::new(context, &[&module])
    }

    /// 指定模块中的定义或声明解析到实际提供者，按提供者身份与固定通道复用适配器。
    /// 只解析到平台裸地址的声明仍不具有编译定义，不能据名字获得调用资格。
    pub fn prepare(
        &self,
        main_module: usize,
        name: &str,
        arguments: Arguments,
        result: ResultChannel,
    ) -> Result<PreparedNativeCall<M>, String> {
        let loaded = &self.loaded;
        let module = loaded
            .modules
            .get(main_module)
            .ok_or("unknown native module")?;
        let function = module
            .unit(name)
            .map(|unit| unit.id)
            .or_else(|| {
                module
                    .imports()
                    .iter()
                    .find(|i| i.name.as_str() == name)
                    .map(|i| i.id)
            })
            .ok_or_else(|| format!("no function entry '{name}' in native module {main_module}"))?;
        let address = loaded
            .jit
            .module(loaded.ids[main_module])
            .and_then(|m| m.lookup(&code_forge::SymbolRef::Function(function)))
            .ok_or("native entry has no resolved function address")?;
        let (provider, unit) = loaded
            .modules
            .iter()
            .enumerate()
            .find_map(|(index, module)| {
                let linked = loaded.jit.module(loaded.ids[index])?;
                module
                    .iter_units()
                    .find(|unit| {
                        linked.lookup(&code_forge::SymbolRef::Function(unit.id)) == Some(address)
                    })
                    .map(|unit| (index, unit))
            })
            .ok_or("native entry needs an owned compiled definition")?;
        let key = Key {
            provider,
            function: unit.id,
            arguments,
            result,
        };
        if let Some(adapter) = loaded.cache.borrow().get(&key).cloned() {
            return Ok(PreparedNativeCall {
                _loaded: loaded.clone(),
                adapter,
            });
        }
        let artifact = &unit.artifact;
        let declaration = channel::scalar_signature(artifact, arguments, result)?;
        let caller = FunctionContract::for_declaration(&declaration, &loaded.context)
            .map_err(|e| e.to_string())?;
        if !caller.matches(&artifact.signature.contract) {
            return Err("native entry call contract mismatch".into());
        }
        let callee =
            usize::try_from(address).map_err(|_| "native entry exceeds host pointer width")?;
        let compiled = compile_adapter(loaded.context.clone(), artifact, declaration)?;
        // 适配器用独立私有装载器，准备失败不会向原模块所有者发布额外模块。
        let mut jit = JitLoader::from_context(loaded.context.clone());
        let id = jit.install(compiled).map_err(|e| e.to_string())?;
        let bound = jit
            .bind_symbol::<extern "C" fn(*const u8, *const u64) -> u64>(SymbolId {
                module: id,
                function: FuncRef::new(0),
            })
            .map_err(|e| e.to_string())?;
        if !bound.is_host_compatible() {
            return Err("compiled artifact is not compatible with the host call boundary".into());
        }
        // SAFETY: binder 已核对精确宿主 ABI；函数指针不公开，原装载器移入
        // 同一私有所有者，所有使用均由准备句柄保活，并在 unsafe 调用点执行。
        let entry: Entry = unsafe { bound.raw() };
        let adapter = Rc::new(Adapter {
            _jit: jit,
            entry,
            callee,
            parameters: artifact.signature.source.params.len(),
            result,
        });
        loaded.cache.borrow_mut().insert(key, adapter.clone());
        Ok(PreparedNativeCall {
            _loaded: loaded.clone(),
            adapter,
        })
    }
}

impl<M: TargetMachine> PreparedNativeCall<M> {
    /// 重复调用已准备入口，参数和返回均采用准备时选定的位模式通道。
    ///
    /// # Safety
    /// 调用者须保证生成代码的内存访问、外部数据／函数地址、展开和返回语义有效。
    /// 句柄负责保活全部链接及实例资源；通道与契约核对不证明函数自身的语义安全。
    pub unsafe fn call(&self, args: &[u64]) -> Result<u64, String> {
        if args.len() != self.adapter.parameters {
            return Err("execution channel requires an exact nonvariadic scalar signature".into());
        }
        // 缓存借用不跨越执行点；外部回调可重入准备逻辑，不持有 RefCell 可变借用。
        Ok(unsafe { (self.adapter.entry)(self.adapter.callee as *const u8, args.as_ptr()) })
    }

    /// 按已经准备的 f64 返回通道解释结果，不重新编译或改变契约。
    ///
    /// # Safety
    /// 须满足 [`Self::call`] 的全部条件。
    pub unsafe fn call_f64(&self, args: &[u64]) -> Result<f64, String> {
        if self.adapter.result != ResultChannel::F64 {
            return Err("prepared return type does not match f64 execution channel".into());
        }
        unsafe { self.call(args) }.map(f64::from_bits)
    }

    /// 按已经准备的 f32 返回通道解释结果。
    ///
    /// # Safety
    /// 须满足 [`Self::call`] 的全部条件。
    pub unsafe fn call_f32(&self, args: &[u64]) -> Result<f32, String> {
        if self.adapter.result != ResultChannel::F32 {
            return Err("prepared return type does not match f32 execution channel".into());
        }
        unsafe { self.call(args) }.map(|bits| f32::from_bits(bits as u32))
    }
}

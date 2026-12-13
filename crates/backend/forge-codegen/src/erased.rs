//! 编译层的类型擦除边界；运行层机器不依赖编译器，也不注册管线工厂。

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use forge_abi::AbiRegistry;
use forge_ir::{FuncRef, Function, IrError, Module};

use crate::{
    CompileContext, CompileOptions, CompileResources, CompileSession, CompiledArtifact,
    TargetMachine,
};
mod validation;

/// 独立函数与模块入口是不同的输入：不能用包装模块虚构 FuncRef 签名，
/// 也不能从模块里抽出函数后丢弃目标、签名或 metadata。
#[derive(Clone, Copy)]
pub enum CompileInput<'a> {
    /// 独立函数的符号编号由调用方解释；环境与布局均须保留，不能补造签名表。
    Function {
        function: &'a Function,
        target: Option<&'a forge_ir::TargetTriple>,
    },
    Module {
        module: &'a Module,
        entry: FuncRef,
    },
}

/// 跨类型擦除边界的显式请求。ABI 是调用者的快照，编译器不得查询默认目录。
/// 布局来自输入自己的类型库；独立环境显式传入，模块环境来自模块，不由后端名或宿主推断。
pub struct FunctionRequest<'a> {
    pub input: CompileInput<'a>,
    pub options: &'a CompileOptions,
    pub abi: &'a AbiRegistry,
    /// 由请求的所有者选择；静态和插件编译共用此预算，不在擦除后重建默认资源。
    pub resources: &'a CompileResources,
}

impl FunctionRequest<'_> {
    /// 先验证入口，避免把无效的外部请求变为索引 panic。
    pub fn function(&self) -> Result<&Function, IrError> {
        match self.input {
            CompileInput::Function { function, .. } => Ok(function),
            CompileInput::Module { module, entry } => {
                if entry.index() as usize >= module.function_count() {
                    return Err(IrError::Semantic("编译请求入口超出函数表".into()));
                }
                Ok(module.get_function(entry))
            }
        }
    }
}

/// 可存入编译器目录的对象；静态适配器与动态插件实现同一请求契约。
/// 名称和 ISA 在实例存活期间保持稳定；产物目标必须声明同一 ISA。
pub trait ErasedCompiler: Send + Sync {
    /// 发现目录中的后端名称；允许多个实现面向同一 ISA，不能用它查询 ABI。
    fn name(&self) -> &str;
    /// 实际机器的 ISA 身份，与产物 TargetSpec 及 ABI 绑定键一致。
    /// 不提供 name() 默认值，否则外部后端仍会被迫遵循内置命名约定。
    fn isa(&self) -> &str;
    fn compile(&self, request: &FunctionRequest<'_>) -> Result<CompiledArtifact, IrError>;

    /// 带跨函数优化上下文的编译：`table` 的键与请求函数的 `FuncRef` 同一编号
    /// 空间，宿主负责保证。默认实现**忽略**该表——不做 IPA 的实现仍然合法；
    /// 只有真正消费它的后端才需要覆写。
    fn compile_with_table(
        &self,
        request: &FunctionRequest<'_>,
        _table: &Arc<HashMap<FuncRef, Function>>,
    ) -> Result<CompiledArtifact, IrError> {
        self.compile(request)
    }
}

/// 直接拥有实际机器的适配器。任意 TargetMachine 都可使用，无需 Clone、
/// Any 下转型、ISA 白名单或另一张管线注册表。同名实例仍有独立的能力。
pub struct MachineCompiler<M: TargetMachine> {
    name: String,
    machine: Arc<M>,
    /// 跨函数共享的帧布局缓存（机器 + 调用计划）。
    frame_layout_cache: Arc<
        std::sync::Mutex<
            Vec<(
                forge_abi::AbiPlan,
                crate::pipeline::frame_layout::FrameLayoutInfo,
            )>,
        >,
    >,
    /// 跨函数共享的分配器机器静态配置。
    regalloc_static: Arc<
        std::sync::OnceLock<
            Result<Arc<crate::pipeline::alloc_config::RegAllocMachineStatic>, IrError>,
        >,
    >,
    /// 跨函数共享的约定级 clobbers（空签名 plan；键含注册表作用域）。
    conv_clobbers: Arc<
        std::sync::Mutex<
            std::collections::HashMap<
                (Option<(String, String)>, String),
                Vec<forge_ir::RegClobber>,
            >,
        >,
    >,
    /// 跨函数共享的整签名 ABI plan 缓存。
    plan_cache: Arc<crate::pipeline::legalize::classify::AbiPlanCache>,
}

impl<M: TargetMachine> MachineCompiler<M> {
    pub fn new(machine: Arc<M>) -> Self {
        Self {
            name: machine.isa_info().name().into(),
            machine,
            frame_layout_cache: Arc::new(std::sync::Mutex::new(Vec::new())),
            regalloc_static: Arc::new(OnceLock::new()),
            conv_clobbers: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            plan_cache: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    /// 发行版可给同一 ISA 的不同实现命名；只修改发现名称，不改写机器身份或能力。
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<M: TargetMachine> ErasedCompiler for MachineCompiler<M> {
    fn name(&self) -> &str {
        &self.name
    }

    fn isa(&self) -> &str {
        self.machine.isa_info().name()
    }

    fn compile(&self, request: &FunctionRequest<'_>) -> Result<CompiledArtifact, IrError> {
        self.compile_request(request, None)
    }

    fn compile_with_table(
        &self,
        request: &FunctionRequest<'_>,
        table: &Arc<HashMap<FuncRef, Function>>,
    ) -> Result<CompiledArtifact, IrError> {
        self.compile_request(request, Some(Arc::clone(table)))
    }
}

impl<M: TargetMachine> MachineCompiler<M> {
    fn compile_request(
        &self,
        request: &FunctionRequest<'_>,
        function_table: Option<Arc<HashMap<FuncRef, Function>>>,
    ) -> Result<CompiledArtifact, IrError> {
        let function = request.function()?;
        let mut context = CompileContext::new_with_resources(
            Arc::clone(&self.machine),
            request.options.clone(),
            Arc::new(request.abi.clone()),
            request.resources.clone(),
        );
        context = match request.input {
            CompileInput::Function { target, .. } => context.with_function_target(target.cloned()),
            CompileInput::Module { module, .. } => {
                context.with_module_sigs(module.signature_table()?)
            }
        }
        .with_frame_layout_cache(Arc::clone(&self.frame_layout_cache))
        .with_regalloc_static_cache(Arc::clone(&self.regalloc_static))
        .with_conv_clobbers_cache(Arc::clone(&self.conv_clobbers))
        .with_plan_cache(Arc::clone(&self.plan_cache));
        if let Some(table) = function_table {
            context = context.with_function_table(table);
        }
        CompileSession::from_context(Arc::new(context))
            .compile(function)
            .map_err(crate::CompileError::into_ir)
    }
}

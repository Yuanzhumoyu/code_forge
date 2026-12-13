//! 一次编译请求的共享状态；函数管线只持有它的 Arc，不修改请求配置。

use std::collections::HashMap;
use std::sync::Arc;

use forge_ir::{Module, ModuleSigs};

use crate::TargetMachine;
use crate::pipeline::compiler::CompileSession;
use crate::pipeline::executor::{CancellationToken, CompileExecutor, CompileResources};
use crate::pipeline::options::CompileOptions;
use crate::pipeline::regalloc_bt::BacktrackingAllocator;

/// 机器、选项、模块签名及资源所有者的不可变绑定。
///
/// 单函数入口和模块内所有任务共享此对象；优化后的 IR、寄存器分配和发射状态
/// 由每次函数编译独立创建。派生配置会创建新上下文，不影响持有旧 Arc 的任务。
/// 机器内部的线程安全仍由 TargetMachine 的 Send + Sync 契约负责。
/// 执行器计数与取消信号属于显式共享的运行状态，不改变选项与签名快照。
pub struct CompileContext<M: TargetMachine> {
    machine: Arc<M>,
    reloc_patcher: Option<Arc<dyn crate::RelocPatcher>>,
    runtime_symbols: Option<Arc<forge_isa_runtime::machine::runtime_symbols::RuntimeSymbols>>,
    pub(crate) execution: crate::ExecutionResources,
    abi: Arc<forge_abi::AbiRegistry>,
    default_abi_target: Option<forge_ir::TargetTriple>,
    object_link: std::sync::OnceLock<Result<Arc<forge_abi_model::LinkRelocTable>, String>>,
    /// `FrameLayoutInfo` 只依赖机器与调用计划（不含函数体）。按计划缓存，跨派生
    /// 请求/`MachineCompiler` 跨函数共享；命中时只克隆少量槽表。
    frame_layout_cache: Arc<
        std::sync::Mutex<
            Vec<(
                forge_abi::AbiPlan,
                crate::pipeline::frame_layout::FrameLayoutInfo,
            )>,
        >,
    >,
    /// 机器静态的分配器配置（类表/拓扑/spill/scratch/SP/FP）。跨派生请求共享；
    /// 与 ABI 无关，逐函数只克隆 `Arc`。
    regalloc_static: Arc<
        std::sync::OnceLock<
            Result<Arc<crate::pipeline::alloc_config::RegAllocMachineStatic>, forge_ir::IrError>,
        >,
    >,
    /// 约定级 clobbers（空签名的 plan）按**注册表作用域 + 约定名**缓存；签名无关，
    /// 跨函数共享。作用域必须进键——`c` 在不同目标上解析成 win64/sysv64，破坏集不同。
    conv_clobbers: Arc<
        std::sync::Mutex<HashMap<(Option<(String, String)>, String), Vec<forge_ir::RegClobber>>>,
    >,
    /// 整签名 ABI plan 缓存（注册表作用域 + 约定名 + 签名 + 指针视图）；跨函数共享。
    plan_cache: Arc<crate::pipeline::legalize::classify::AbiPlanCache>,
    options: CompileOptions,
    input: InputContext,
    resources: CompileResources,
    target: Option<Arc<crate::TargetSpec>>,
    /// 跨函数优化（内联）的只读函数表：键与本函数的 `FuncRef` 同一编号空间。
    /// 只由宿主在请求边界提供；编译器不推断、不按名字重建。
    function_table: Option<Arc<HashMap<forge_ir::FuncRef, forge_ir::Function>>>,
}

/// 环境和符号上下文一起切换。独立函数也有目标环境，但没有模块内 FuncRef 表；
/// 不能为了保存 triple 而伪造模块，也不能让两个可单独覆盖的字段争夺目标来源。
#[derive(Clone)]
enum InputContext {
    Function(Option<forge_ir::TargetTriple>),
    Module(Arc<ModuleSigs>),
}

impl<M: TargetMachine> Clone for CompileContext<M> {
    fn clone(&self) -> Self {
        Self {
            machine: Arc::clone(&self.machine),
            reloc_patcher: self.reloc_patcher.clone(),
            runtime_symbols: self.runtime_symbols.clone(),
            execution: self.execution.clone(),
            abi: Arc::clone(&self.abi),
            default_abi_target: self.default_abi_target.clone(),
            object_link: self.object_link.clone(),
            frame_layout_cache: Arc::clone(&self.frame_layout_cache),
            regalloc_static: Arc::clone(&self.regalloc_static),
            conv_clobbers: Arc::clone(&self.conv_clobbers),
            plan_cache: Arc::clone(&self.plan_cache),
            options: self.options.clone(),
            input: self.input.clone(),
            resources: self.resources.clone(),
            target: self.target.clone(),
            function_table: self.function_table.clone(),
        }
    }
}

impl<M: TargetMachine> CompileContext<M> {
    /// 建立请求并捕获当前 ABI 目录。之后的目录修改只影响新建请求。
    /// 独立目标域应通过 with_abi_registry 提供自己的规则与绑定快照。
    pub fn new(machine: Arc<M>, options: CompileOptions) -> Self {
        let abi = Arc::new(
            crate::pipeline::conv_registry::registry()
                .read()
                .expect("约定注册表被投毒")
                .clone(),
        );
        Self::new_with_abi(machine, options, abi)
    }

    /// 以显式 ABI 数据建立请求，不先读取进程默认目录再覆盖。插件及独立目标域
    /// 使用此入口，避免无关全局目录的内容或锁状态影响请求。目标由输入模式稍后绑定。
    pub fn new_with_abi(
        machine: Arc<M>,
        options: CompileOptions,
        abi: Arc<forge_abi::AbiRegistry>,
    ) -> Self {
        Self::new_with_resources(machine, options, abi, CompileResources::default())
    }

    /// 类型擦除及显式宿主请求使用此入口，不先创建默认资源再覆盖。
    pub fn new_with_resources(
        machine: Arc<M>,
        options: CompileOptions,
        abi: Arc<forge_abi::AbiRegistry>,
        resources: CompileResources,
    ) -> Self {
        // 捕获一次实例资源，派生请求只共享所有权；不能等到装载时重查另一份能力。
        let runtime_symbols = machine.runtime_symbols();
        let mut execution = crate::ExecutionResources::default();
        execution.retain(machine.clone());
        if let Some(symbols) = &runtime_symbols {
            execution.retain(symbols.clone());
        }
        let mut context = Self {
            default_abi_target: machine.default_abi_target(),
            reloc_patcher: machine.reloc_patcher(),
            runtime_symbols,
            execution,
            machine,
            abi,
            object_link: Default::default(),
            frame_layout_cache: Arc::new(std::sync::Mutex::new(Vec::new())),
            regalloc_static: Arc::new(std::sync::OnceLock::new()),
            conv_clobbers: Arc::new(std::sync::Mutex::new(HashMap::new())),
            plan_cache: Arc::new(std::sync::Mutex::new(Vec::new())),
            options,
            input: InputContext::Function(None),
            resources,
            target: None,
            function_table: None,
        };
        context.scope_abi();
        context
    }

    /// 为该模块派生请求；签名表从模块生成一次，随后仅克隆 Arc。
    pub fn with_module_sigs(mut self, sigs: ModuleSigs) -> Self {
        self.target = None;
        self.input = InputContext::Module(Arc::new(sigs));
        self.scope_abi();
        self
    }

    /// 派生独立函数请求，显式替换目标并移除旧模块的符号上下文。None 表示调用方
    /// 未声明环境，不能继承上个模块的 triple；函数布局仍由输入的类型库提供。
    pub fn with_function_target(mut self, target: Option<forge_ir::TargetTriple>) -> Self {
        self.target = None;
        self.input = InputContext::Function(target);
        self.scope_abi();
        self
    }

    /// 派生新配置；共享旧上下文的任务继续使用旧值。
    pub fn with_options(mut self, options: CompileOptions) -> Self {
        self.target = None;
        self.options = options;
        self
    }

    /// 提供跨函数优化用的只读函数表。表的键必须与本请求函数里的 `FuncRef`
    /// 同一编号空间（宿主保证）；编译器只按表内条目内联，缺失即按外部调用处理。
    pub fn with_function_table(
        mut self,
        table: Arc<HashMap<forge_ir::FuncRef, forge_ir::Function>>,
    ) -> Self {
        self.function_table = Some(table);
        self
    }

    /// 跨函数优化函数表（`Arc` 克隆，无则不做 IPA 内联）。
    pub fn function_table(&self) -> Option<Arc<HashMap<forge_ir::FuncRef, forge_ir::Function>>> {
        self.function_table.clone()
    }

    /// 替换请求的 ABI 数据；模块 worker、合法化、入口及调用点共用同一快照。
    /// 注册表的钩子由 Arc 共享，其结果稳定性由 AbiHooks 契约保证。
    pub fn with_abi_registry(mut self, abi: Arc<forge_abi::AbiRegistry>) -> Self {
        self.abi = abi;
        self.object_link = Default::default();
        self.scope_abi();
        self
    }

    fn scope_abi(&mut self) {
        // 两种 builder 调用次序得到相同环境；派生请求不能保留上个模块的目标。
        // 默认环境只参与 ABI 名称解析，不能伪造输入的 triple 或授予执行能力。
        let target = self
            .target_triple()
            .or(self.default_abi_target.as_ref())
            .map(ToString::to_string);
        self.abi = Arc::new((*self.abi).clone().with_target(target, "forge-ir"));
    }

    pub fn target_triple(&self) -> Option<&forge_ir::TargetTriple> {
        match &self.input {
            InputContext::Function(target) => target.as_ref(),
            InputContext::Module(sigs) => sigs.target_triple(),
        }
    }

    /// 模块编排在启动任务前冻结目标；函数与声明只克隆同一 Arc，不能各自再取机器事实。
    pub(crate) fn freeze_target(
        &mut self,
        layout: &forge_ir::DataLayout,
    ) -> Result<(), forge_ir::IrError> {
        self.target = Some(Arc::new(self.describe_target(layout)?));
        Ok(())
    }

    pub(crate) fn target_for(
        &self,
        layout: &forge_ir::DataLayout,
    ) -> Result<Arc<crate::TargetSpec>, forge_ir::IrError> {
        if let Some(target) = &self.target {
            if target.data_layout() != layout {
                return Err(forge_ir::IrError::Semantic(
                    "函数布局与已冻结目标不一致".into(),
                ));
            }
            return Ok(target.clone());
        }
        Ok(Arc::new(self.describe_target(layout)?))
    }

    fn describe_target(
        &self,
        layout: &forge_ir::DataLayout,
    ) -> Result<crate::TargetSpec, forge_ir::IrError> {
        crate::TargetSpec::new(
            self.machine().isa_info().name().to_owned(),
            self.target_triple().cloned(),
            layout.clone(),
            self.machine().int_widths().to_vec(),
            self.options().target_features().clone(),
        )?
        .with_relocation_model(self.options().relocation_model())
        .with_object_target(self.options().object_target().cloned())
    }

    pub fn abi_registry(&self) -> &Arc<forge_abi::AbiRegistry> {
        &self.abi
    }

    /// 使用本次请求的 ABI 快照和实际机器身份，不从发布目录补查对象链接规则。
    pub(crate) fn object_link(
        &self,
    ) -> Result<Arc<forge_abi_model::LinkRelocTable>, forge_ir::IrError> {
        // 模块在启动 worker 前捕获一次；单函数入口按需捕获。派生请求共享不可变表，
        // 替换 ABI 快照时撤销缓存，不能让任务数变成重复合并链接目录的次数。
        self.object_link
            .get_or_init(|| {
                self.abi
                    .link_tables(self.machine().isa_info().name())
                    .map(Arc::new)
                    .map_err(|error| error.to_string())
            })
            .clone()
            .map_err(forge_ir::IrError::Semantic)
    }

    /// 局部标签发射与产物链接共用创建请求时捕获的编码能力。派生请求只克隆 Arc，
    /// 不重复调用后端工厂；同名机器或稍后的后端配置不能改变已编译字节的解释。
    pub fn reloc_patcher(&self) -> Option<&Arc<dyn crate::RelocPatcher>> {
        self.reloc_patcher.as_ref()
    }

    /// 捕获本请求的真实机器和 ABI 数据，不按 ISA 名另建机器或查询全局 planner。
    pub fn call_planner(&self) -> Arc<dyn forge_isa_runtime::machine::call_plan::CallPlanner> {
        crate::pipeline::abi_target::call_planner(self.machine.clone(), self.abi.clone())
    }

    /// 将此请求加入宿主管理的预算域；模块任务和直接函数编译均使用它。
    pub fn with_executor(mut self, executor: Arc<CompileExecutor>) -> Self {
        self.resources = self.resources.with_executor(executor);
        self
    }

    /// 指定请求取消信号。克隆上下文保留此信号，新的独立请求应提供新 token。
    pub fn with_cancellation(mut self, cancellation: CancellationToken) -> Self {
        self.resources = self.resources.with_cancellation(cancellation);
        self
    }

    pub fn executor(&self) -> &Arc<CompileExecutor> {
        self.resources.executor()
    }

    pub fn cancellation(&self) -> &CancellationToken {
        self.resources.cancellation()
    }

    /// 传递给擦除／外部编译入口时保持同一个准入域和取消信号。
    pub fn resources(&self) -> &CompileResources {
        &self.resources
    }

    /// 该请求持有的机器。
    pub fn machine(&self) -> &M {
        &self.machine
    }

    /// 按调用计划缓存 `FrameLayoutInfo`（只依赖机器 + plan，不含函数体）。
    pub(crate) fn frame_layout(
        &self,
        plan: Option<&forge_abi::AbiPlan>,
    ) -> Result<crate::pipeline::frame_layout::FrameLayoutInfo, forge_ir::IrError> {
        let Some(plan) = plan else {
            // 无 plan 的 fail-closed 与错误消息仍由 frame_layout_info 一处给出。
            return crate::pipeline::frame_layout::frame_layout_info(self.machine(), None);
        };
        {
            let cache = self
                .frame_layout_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some((_, info)) = cache.iter().find(|(key, _)| key == plan) {
                return Ok(info.clone());
            }
        }
        let info = crate::pipeline::frame_layout::frame_layout_info(self.machine(), Some(plan))?;
        let mut cache = self
            .frame_layout_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((_, existing)) = cache.iter().find(|(key, _)| key == plan) {
            return Ok(existing.clone());
        }
        cache.push((plan.clone(), info.clone()));
        Ok(info)
    }

    /// 机器静态的分配器配置；首次成功构建后由请求（及其派生/共享缓存）复用。
    /// 缓存与 ABI 无关（callee-saved/形参个数不在其中）。
    pub(crate) fn regalloc_static(
        &self,
    ) -> Result<Arc<crate::pipeline::alloc_config::RegAllocMachineStatic>, forge_ir::IrError> {
        if let Some(cached) = self.regalloc_static.get() {
            return cached.clone();
        }
        let built = crate::pipeline::alloc_config::RegAllocMachineStatic::build(self.machine())?;
        let _ = self.regalloc_static.set(Ok(Arc::new(built)));
        self.regalloc_static
            .get()
            .expect("regalloc static cache just initialized")
            .clone()
    }

    /// 跨函数共享分配器静态配置（`MachineCompiler` 使用）。
    pub(crate) fn with_regalloc_static_cache(
        mut self,
        cache: Arc<
            std::sync::OnceLock<
                Result<
                    Arc<crate::pipeline::alloc_config::RegAllocMachineStatic>,
                    forge_ir::IrError,
                >,
            >,
        >,
    ) -> Self {
        self.regalloc_static = cache;
        self
    }

    /// 约定级 clobbers 缓存（键 = 注册表作用域 + 约定名；空签名的 plan 与函数无关）。
    pub(crate) fn conv_clobbers_cache(
        &self,
    ) -> &std::sync::Mutex<HashMap<(Option<(String, String)>, String), Vec<forge_ir::RegClobber>>>
    {
        &self.conv_clobbers
    }

    /// 整签名 ABI plan 缓存（注册表作用域 + 约定名 + 签名 + 指针视图）。
    pub(crate) fn plan_cache(&self) -> &Arc<crate::pipeline::legalize::classify::AbiPlanCache> {
        &self.plan_cache
    }

    /// 跨函数共享整签名 plan 缓存（`MachineCompiler` 使用）。
    pub(crate) fn with_plan_cache(
        mut self,
        cache: Arc<crate::pipeline::legalize::classify::AbiPlanCache>,
    ) -> Self {
        self.plan_cache = cache;
        self
    }

    /// 跨函数共享约定级 clobbers（`MachineCompiler` 使用）。
    pub(crate) fn with_conv_clobbers_cache(
        mut self,
        cache: Arc<
            std::sync::Mutex<
                HashMap<(Option<(String, String)>, String), Vec<forge_ir::RegClobber>>,
            >,
        >,
    ) -> Self {
        self.conv_clobbers = cache;
        self
    }

    /// 跨函数共享帧布局缓存（`MachineCompiler` 使用）。
    pub(crate) fn with_frame_layout_cache(
        mut self,
        cache: Arc<
            std::sync::Mutex<
                Vec<(
                    forge_abi::AbiPlan,
                    crate::pipeline::frame_layout::FrameLayoutInfo,
                )>,
            >,
        >,
    ) -> Self {
        self.frame_layout_cache = cache;
        self
    }

    pub(crate) fn runtime_symbols(
        &self,
    ) -> Option<Arc<forge_isa_runtime::machine::runtime_symbols::RuntimeSymbols>> {
        self.runtime_symbols.clone()
    }

    /// 该请求的完整选项。
    pub fn options(&self) -> &CompileOptions {
        &self.options
    }

    /// 模块签名上下文；None 表示调用方只提供了独立函数。
    pub fn module_sigs(&self) -> Option<&Arc<ModuleSigs>> {
        match &self.input {
            InputContext::Function(_) => None,
            InputContext::Module(sigs) => Some(sigs),
        }
    }
}

impl<M: TargetMachine> CompileSession<M> {
    /// 固定默认配置的新会话；不会读取其他请求的优化设置。
    pub fn new(machine: M) -> Self {
        Self::from_arc(Arc::new(machine))
    }

    /// 从共享机器建立默认请求，避免克隆机器实现。
    pub fn from_arc(machine: Arc<M>) -> Self {
        Self::from_context(Arc::new(CompileContext::new(
            machine,
            CompileOptions::new(),
        )))
    }

    /// 函数任务入口：复用完整请求，只创建本地编译器状态。
    pub fn from_context(context: Arc<CompileContext<M>>) -> Self {
        Self {
            context,
            reg_alloc: BacktrackingAllocator,
        }
    }

    /// 请求所有权，可交给其他函数任务而不丢失选项。
    pub fn context(&self) -> &Arc<CompileContext<M>> {
        &self.context
    }

    pub(crate) fn machine(&self) -> &M {
        self.context.machine()
    }

    /// 派生带模块签名的新会话，已有请求不受影响。
    pub fn with_module_sigs(mut self, sigs: ModuleSigs) -> Self {
        self.context = Arc::new((*self.context).clone().with_module_sigs(sigs));
        self
    }

    /// 派生带显式选项的新会话；模块和单函数入口均使用此配置。
    pub fn with_options(mut self, options: CompileOptions) -> Self {
        self.context = Arc::new((*self.context).clone().with_options(options));
        self
    }

    /// 当前请求选项。
    pub fn options(&self) -> &CompileOptions {
        self.context.options()
    }

    /// 从模块获取签名表，供独立编译模块内函数时解析调用点。
    pub fn for_module(machine: M, module: &Module) -> Result<Self, forge_ir::IrError> {
        Ok(Self::new(machine).with_module_sigs(module.signature_table()?))
    }
}

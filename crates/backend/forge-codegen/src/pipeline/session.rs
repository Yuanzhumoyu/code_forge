//! 模块级编译编排 —— [`CompiledModule`] 与 [`CompileSession`] 的整模块/单函数入口。
//!
//! 分工：`compiler/` 是**单函数**管线（IR → 机器码），本文件是**宿主面**——
//! 把"一个模块怎么编译"（数据段、符号、并按 `FuncRef` 序逐个编译）唯一地实现一次。
//! JIT（`runtime/jit.rs`）与对象文件出口（`forge-object`）都从这里取产物，
//! 不再各自重抄一遍"并行/串行 + 签名表 + 符号名"的编排。
//!
//! v30 M1：产物/入口改带 [`CompileError`]（阶段 + 函数）；并行策略由
//! [`CompileSession::options`] 决定（`Parallelism::{Auto, Serial, Threads}`）。
//! 每个产物单元携带 [`JitSig`]（源码、ABI 及目标描述），
//! 变参事实来自模块自己的 [`forge_ir::ModuleSigs`]。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::machine::target::TargetMachine;
use crate::pipeline::compiler::CompileSession;
use crate::pipeline::context::CompileContext;
use crate::pipeline::data::{CompiledGlobal, compile_globals};
use crate::pipeline::error::CompileError;
use crate::pipeline::options::worker_count;
use crate::pipeline::signature::{FunctionContract, JitSig};
use crate::pipeline::stage::Stage;
use crate::{CompiledArtifact, CompiledFunction, IrError, TargetSpec};
use forge_ir::ir::function::Function;
use forge_ir::ir::types::FunctionSignature;
use forge_ir::{FuncRef, ImmStr, Module};

/// 一个产物函数：机器码 + 源码签名（JIT 装载器按 `FuncRef` 序安装）。
#[derive(Clone)]
pub struct CompiledUnit {
    /// 输入模块的函数编号；导入不生成代码，不能靠产物数组位置恢复编号。
    pub id: FuncRef,
    /// 函数名（与 IR 一致）。
    pub name: ImmStr,
    /// 单函数入口交付的同一种产物；模块只附加符号身份，不另装配签名或能力。
    pub artifact: CompiledArtifact,
    pub symbol: forge_ir::ir::symbol::SymbolInfo,
}

/// 函数声明保留链接身份与调用契约，不生成可调用的空函数体。
#[derive(Clone)]
pub struct CompiledImport {
    pub id: FuncRef,
    pub name: ImmStr,
    pub symbol: forge_ir::ir::symbol::SymbolInfo,
    pub contract: FunctionContract,
}

/// 一次整模块编译的产物：机器码、符号和目标数据描述，不含宿主地址或映射。
///
/// 函数定义按原始 FuncRef 递增排列；声明单独保存在 imports 中，因此定义数组
/// 下标不等于 FuncRef。装载器必须使用每个单元的显式编号；编译不发布符号。
///
/// **类型无关**（无 `M` 参数）：每个单元携带编译请求的重定位能力与执行资源。
/// ISA 名只是目标域的粗检查，不能证明两台同名机器有相同编码语义；
/// 链接消费产物自己的能力，宿主执行资格另由独立 ABI 参照检查。
/// 克隆保留实例能力和资源所有者，可分别装载而不消费调用方的原始产物。
#[derive(Clone)]
pub struct CompiledModule {
    target: Arc<TargetSpec>,
    object_link: Arc<forge_abi_model::LinkRelocTable>,
    functions: Vec<CompiledUnit>,
    imports: Vec<CompiledImport>,
    globals: Vec<CompiledGlobal>,
    /// 源 ComdatId 只在所属模块有效；目录与产物共同拥有，导出时无需原 IR。
    comdats: Vec<forge_ir::ir::symbol::Comdat>,
}

/// 消费式拆分保留完整模块契约；命名字段避免新增组目录时丢失旧元组成员。
pub struct CompiledModuleParts {
    pub functions: Vec<CompiledUnit>,
    pub imports: Vec<CompiledImport>,
    pub globals: Vec<CompiledGlobal>,
    pub target: Arc<TargetSpec>,
    pub object_link: Arc<forge_abi_model::LinkRelocTable>,
    pub comdats: Vec<forge_ir::ir::symbol::Comdat>,
}

impl CompiledModule {
    /// 链接前统一核对命名符号的种类、调用与存储契约；外部镜像和本机装载共用此规则。
    /// 不解析地址、不修改产物，定义选择和未解析导入仍由实际链接消费者检查。
    pub fn validate_link_contracts<'a>(
        modules: impl IntoIterator<Item = &'a Self>,
    ) -> Result<(), IrError> {
        crate::pipeline::link_contracts::validate(
            &std::collections::HashMap::new(),
            modules.into_iter(),
        )
        .map(|_| ())
    }

    /// 目标 ISA 名（与 `IsaInfo::name()` 同一口径；装载器用它核对机器）。
    pub fn isa(&self) -> &str {
        self.target.isa()
    }

    /// 空模块和仅含导入／数据的模块也保留 ABI 环境，不依赖首个函数推断。
    pub fn target_triple(&self) -> Option<&forge_ir::TargetTriple> {
        self.target.triple()
    }

    pub fn target(&self) -> &Arc<TargetSpec> {
        &self.target
    }

    /// 数据专用和空模块也保留编译请求的对象契约，不从首个函数或输出格式重建。
    pub fn object_link(&self) -> &Arc<forge_abi_model::LinkRelocTable> {
        &self.object_link
    }

    /// 已编译的函数定义数，不含声明。
    pub fn function_count(&self) -> usize {
        self.functions.len()
    }

    /// 按名字取产物单元（机器码 + 签名）。
    pub fn unit(&self, name: &str) -> Option<&CompiledUnit> {
        self.functions.iter().find(|u| u.name.as_str() == name)
    }

    /// 按名字取机器码。
    pub fn function(&self, name: &str) -> Option<&CompiledFunction> {
        self.unit(name).map(|u| &u.artifact.function)
    }

    /// 按名字取自包含签名，不暴露离开原类型库后失效的 TypeId。
    pub fn signature(&self, name: &str) -> Option<&JitSig> {
        self.unit(name).map(|u| &u.artifact.signature)
    }

    /// 逐单元遍历（`FuncRef` 序）。
    pub fn iter_units(&self) -> impl Iterator<Item = &CompiledUnit> {
        self.functions.iter()
    }

    /// 逐函数遍历（`FuncRef` 序）。
    pub fn iter_functions(&self) -> impl Iterator<Item = (&ImmStr, &CompiledFunction)> {
        self.functions
            .iter()
            .map(|u| (&u.name, &u.artifact.function))
    }

    /// 全局对象的目标布局、初值和声明；不包含本次编译进程的地址。
    pub fn globals(&self) -> &[CompiledGlobal] {
        &self.globals
    }

    pub fn comdats(&self) -> &[forge_ir::ir::symbol::Comdat] {
        &self.comdats
    }

    pub fn data_layout(&self) -> &forge_ir::DataLayout {
        self.target.data_layout()
    }

    /// 拆开所有权（装载器要装进可执行内存时用）。
    pub fn into_parts(self) -> CompiledModuleParts {
        CompiledModuleParts {
            functions: self.functions,
            imports: self.imports,
            globals: self.globals,
            target: self.target,
            object_link: self.object_link,
            comdats: self.comdats,
        }
    }

    pub fn imports(&self) -> &[CompiledImport] {
        &self.imports
    }

    /// 将独立产物及显式符号身份组成单定义模块，不补造导入或全局对象。
    /// 单元内的局部编号仍须指向该模块；外部名字由链接阶段解析。
    pub fn single(unit: CompiledUnit) -> Self {
        Self {
            target: unit.artifact.signature.target.clone(),
            object_link: unit.artifact.object_link.clone(),
            functions: vec![unit],
            imports: vec![],
            globals: vec![],
            comdats: vec![],
        }
    }
}

/// 每个函数只新建局部状态；必须传递完整上下文，不能重建默认选项。
fn compile_one<M: TargetMachine>(
    context: &Arc<CompileContext<M>>,
    id: FuncRef,
    func: &Function,
) -> Result<Option<CompiledUnit>, CompileError> {
    if func.entry_block.is_none() && func.dfg.blocks().next().is_none() {
        return Ok(None);
    }
    let artifact = CompileSession::from_context(Arc::clone(context)).compile(func)?;
    Ok(Some(CompiledUnit {
        id,
        name: func.name.clone(),
        artifact,
        symbol: func.symbol.clone(),
    }))
}

/// 模块只提交少量 lane，函数按索引递增领取，所有模块共用上下文的执行器。
/// 失败后停止领取更大索引；已经领取的低索引任务必须结束，确保总返回首个
/// FuncRef 顺序的错误，而非依赖线程抢占顺序。结果写回各自位置。
fn compile_functions<M: TargetMachine>(
    context: &Arc<CompileContext<M>>,
    module: &Module,
) -> Result<Vec<CompiledUnit>, CompileError> {
    let count = module.function_count();
    context
        .cancellation()
        .check()
        .map_err(CompileError::module)?;
    let executor = context.executor();
    let workers = worker_count(
        context.options().parallel(),
        count,
        executor.limits().capacity(),
    );
    if workers <= 1 {
        let result = (0..count)
            .map(|i| {
                let id = FuncRef::new(i as u32);
                compile_one(context, id, module.get_function(id))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|units| units.into_iter().flatten().collect());
        context
            .cancellation()
            .check()
            .map_err(CompileError::module)?;
        return result;
    }

    let next = AtomicUsize::new(0);
    let failed = AtomicUsize::new(count);
    let slots: Mutex<Vec<Option<Result<Option<CompiledUnit>, CompileError>>>> =
        Mutex::new((0..count).map(|_| None).collect());

    executor
        .dispatch(workers, &|_| {
            loop {
                if context.cancellation().is_cancelled() {
                    break;
                }
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= failed.load(Ordering::Acquire) {
                    break;
                }
                let id = FuncRef::new(i as u32);
                let result = compile_one(context, id, module.get_function(id));
                if result.is_err() {
                    failed.fetch_min(i, Ordering::AcqRel);
                }
                slots.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(result);
            }
        })
        .map_err(CompileError::module)?;
    // 取消的请求不交付部分产物。等待所有回调退出后再返回，借用和额度都已释放。
    context
        .cancellation()
        .check()
        .map_err(CompileError::module)?;

    slots
        .into_inner()
        .unwrap_or_else(|e| e.into_inner())
        .into_iter()
        .enumerate()
        .map(|(i, slot)| {
            slot.unwrap_or_else(|| {
                Err(CompileError::module(IrError::Internal(format!(
                    "compile worker 未产出函数 {i}"
                ))))
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|units| units.into_iter().flatten().collect())
}

impl<M: TargetMachine> CompileSession<M> {
    /// **整模块编译**（唯一实现）：校验并描述目标全局对象 → 逐函数编译（大模块并行）
    /// → 按 `FuncRef` 序返回。
    ///
    /// 签名表由模块自己给出（[`Module::signature_table`]），**每条函数**都装同一份
    /// （变参调用点的落点规划靠它）；每个产物单元同时记下源码签名（JIT 校验用）。
    pub fn compile_module(&self, module: &Module) -> Result<CompiledModule, CompileError> {
        // 模块入口持有符号表，先拒绝普通地址指令误用 TLS 与悬空 TLS 符号。
        module
            .validate_tls_addresses()
            .map_err(CompileError::module)?;
        self.context
            .cancellation()
            .check()
            .map_err(CompileError::module)?;
        // 数据专用／空模块也不能绕过目标编译能力准入。
        crate::pipeline::integer_caps::IntegerCaps::for_machine(self.machine())
            .map_err(CompileError::module)?;
        // 数据与函数必须属于同一目标布局；在任何 worker 运行前捕获并验证。
        // 产物布局从这份快照取得，不能另读可变类型上下文而形成两个事实源。
        let signatures = module.signature_table().map_err(CompileError::module)?;
        let data_layout = signatures.data_layout().clone();
        // ① 只产出目标数据描述；定义分配与导入解析属于链接／装载阶段。
        let globals = compile_globals(module).map_err(CompileError::module)?;
        let comdats = (0..module.comdat_count())
            .map(|index| {
                module
                    .get_comdat(forge_ir::ir::symbol::ComdatId(index as u32))
                    .clone()
            })
            .collect();

        // ② 签名表与逐函数编译（并行策略由选项决定；各函数互不共享可变状态）。
        let mut context = (**self.context()).clone().with_module_sigs(signatures);
        context
            .freeze_target(&data_layout)
            .map_err(CompileError::module)?;
        let target = context
            .target_for(&data_layout)
            .map_err(CompileError::module)?;
        let object_link = context.object_link().map_err(CompileError::module)?;
        let context = Arc::new(context);
        let functions = compile_functions(&context, module)?;
        let imports = module
            .iter_functions()
            .enumerate()
            .filter(|(_, f)| f.entry_block.is_none() && f.dfg.blocks().next().is_none())
            .map(|(i, f)| {
                Ok(CompiledImport {
                    id: FuncRef::new(i as u32),
                    name: f.name.clone(),
                    symbol: f.symbol.clone(),
                    contract: FunctionContract::for_declaration(f, &context)?,
                })
            })
            .collect::<Result<_, IrError>>()
            .map_err(CompileError::module)?;
        context
            .cancellation()
            .check()
            .map_err(CompileError::module)?;

        Ok(CompiledModule {
            target,
            object_link,
            functions,
            imports,
            globals,
            comdats,
        })
    }

    /// **单函数便捷入口**：用 `build_fn` 建 IR 再编译，返回编译产物。
    ///
    /// 与 [`Self::compile_module`] 走同一条 `compile` 实现；会话上装了模块签名表时
    /// 同样生效（跨函数变参调用不再因为"单函数入口"而失去规划依据）。
    pub fn add_function(
        &self,
        name: &str,
        signature: &FunctionSignature,
        build_fn: impl FnOnce(&mut forge_ir::ir::builder::FunctionBuilder),
    ) -> Result<CompiledArtifact, CompileError> {
        let store = forge_ir::ir::types::TypeContext::new();
        // 模块上下文已经明确布局；便捷入口沿用它，不能另建默认 64 位环境。
        if let Some(signatures) = self.context.module_sigs() {
            store
                .borrow_mut()
                .set_data_layout(signatures.data_layout().clone());
        }
        let mut builder =
            forge_ir::ir::builder::FunctionBuilder::new(name, store, signature.clone());
        build_fn(&mut builder);
        let func: Function = builder
            .finish()
            .map_err(|e| CompileError::at(Stage::ISel, &ImmStr::from(name), e))?;
        self.compile(&func)
    }
}

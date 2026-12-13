//! forge-opt: IR optimization framework.
//!
//! # Pipeline (PassManager::for_level)
//! - O1: 常量折叠、复制传播、CSE、DSE、DCE、跳转线程化。
//! - O2: O1 + GVN/PRE、SCCP、块参数合并、preheader、LICM、尾调用、代数重写。
//! - O3: O2 + 内联、mem2reg、归纳变量简化、循环展开。各档末尾运行 DCE。
//!
//! 配置来自显式 OptimizerOptions；本 crate 不读取进程环境来选择或跳过变换。
//!
//! # Pass modules
//! - scalar/: 常量/复制传播、CSE/GVN、死代码/死写、跳转线程化、mem2reg、SCCP。
//! - loops/: preheader、LICM、归纳变量简化、循环展开。
//! - ipa/: 函数特化、内联、LTO、尾调用。
//! - advanced/: 代数重写、PGO。

use forge_ir::*;
mod runner;
mod verification;

// ============================================================
// PassResult
// ============================================================

#[derive(Clone, Debug, Default)]
pub struct PassResult {
    pub changed: bool,
    pub instructions_removed: usize,
    pub instructions_added: usize,
    pub blocks_removed: usize,
    pub values_replaced: usize,
}

/// 不动点迭代轮数上限（防线：pass 的 `changed` 若恒真会让流水线挂死）。
pub const MAX_FIXED_POINT_ROUNDS: usize = 256;

/// pass 之后的 IR 校验策略来自共享请求模型；显式 Error 在 release 中同样生效。
///
/// 历史行为等价于 `Warn`：校验失败只 `log::warn`，坏 IR 继续流向下一个 pass。
/// Auto 在本地执行时解析：debug 为 Error，release 为 Off；插件使用宿主解析值。
///
/// S6 修复记录（打开严格校验后逐条暴露并修掉，见
/// `docs/archive/forge-ir-v3-plan.md` §6）：
/// - 多个 pass 直接 `dfg.make_inst` 建指令而不登记 use-lists
///   （`gvn_pre`/`pgo`/`inline`/`lto`/`func_specialize` 与 forge-codegen 的聚合展开）
///   → 统一改用 `Function::{make_inst, make_inst_with_meta_and_loc}`；
/// - `gvn_pre` 往"操作数尚未定义"的前驱块插入表达式（`DominanceViolation`）
///   → 插入前检查操作数定义块是否支配该前驱；
/// - `tail_call` 把**跨函数**尾调用改写成"跳到被调方入口块编号"
///   （`BlockParamCountMismatch`：块编号空间不同）→ 只处理自递归尾调用，并用
///   `kill_inst` 做原子删除；
/// - `inline` 只用 `replace_all_uses` 替换 call 结果（漏终结符用值），随后
///   `kill_inst` 把该值 VOID 化 → 调用方 `ret` 返回 VOID（真实错码）
///   → 改用 `apply_replacements`（指令操作数 + 终结符全覆盖）。
pub use forge_compile_model::{OptimizerOptions, PassVerify};

/// 累加单轮 `PassResult` 到总计。
///
/// 历史实现只做 `total.changed |= r.changed`，`instructions_removed` 等计数
/// **全部丢失**（调用方拿到的统计恒为 0）。
fn accumulate(total: &mut PassResult, r: &PassResult) {
    total.changed |= r.changed;
    total.instructions_removed += r.instructions_removed;
    total.instructions_added += r.instructions_added;
    total.blocks_removed += r.blocks_removed;
    total.values_replaced += r.values_replaced;
}

// ============================================================
// OptimizationLevel
// ============================================================

pub use forge_compile_model::OptimizationLevel;

// ============================================================
// OptimizationPass trait
// ============================================================

pub trait OptimizationPass: Send {
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str {
        ""
    }
    fn is_function_pass(&self) -> bool {
        true
    }

    fn run_on_function(&self, _func: &mut Function) -> Result<PassResult, IrError> {
        Ok(PassResult::default())
    }

    fn run_on_module(&self, _module: &mut Module) -> Result<PassResult, IrError> {
        Ok(PassResult::default())
    }
}

// ============================================================
// PassRunMode
// ============================================================

#[derive(Clone, Debug)]
pub enum PassRunMode {
    /// 执行一次，即使未修改 IR 也按请求策略校验。
    Once,
    /// 直到一轮返回 changed=false；达到 MAX_FIXED_POINT_ROUNDS 仍变化则报错。
    UntilFixedPoint,
    /// 精确执行 n 轮（0 不执行），不会因 changed=false 提前停止。
    Iterate(usize),
}

// ============================================================
// PassManager
// ============================================================

pub struct PassManager {
    passes: Vec<(Box<dyn OptimizationPass>, PassRunMode)>,
    options: OptimizerOptions,
}

impl PassManager {
    pub fn new() -> Self {
        Self {
            passes: Vec::new(),
            options: OptimizerOptions::new(),
        }
    }

    /// 设置 pass 后校验策略；Error/Warn/Off 在所有构建模式下生效。
    pub fn set_verify_after_pass(&mut self, policy: PassVerify) -> &mut Self {
        self.options = self.options.clone().with_verify(policy);
        self
    }

    /// 当前策略。
    pub fn verify_after_pass(&self) -> PassVerify {
        self.options.verify().resolved()
    }

    pub fn is_empty(&self) -> bool {
        self.passes.is_empty()
    }

    pub fn add_pass(&mut self, pass: Box<dyn OptimizationPass>, mode: PassRunMode) {
        self.passes.push((pass, mode));
    }

    /// 配置已组装的管线。先校验所有禁用名称，再替换选项；失败会消费并丢弃此管理器。
    /// 不删除 pass 对象：再次配置可重新启用，不需要重建或复制 pass 的内部状态。
    pub fn with_options(mut self, options: OptimizerOptions) -> Result<Self, IrError> {
        for name in options.disabled_passes() {
            if !self.passes.iter().any(|(pass, _)| pass.name() == name) {
                return Err(IrError::Semantic(format!(
                    "当前优化管线不存在 pass `{name}`"
                )));
            }
        }
        self.options = options;
        Ok(self)
    }

    fn disabled(&self, name: &str) -> bool {
        self.options
            .disabled_passes()
            .binary_search_by(|entry| entry.as_str().cmp(name))
            .is_ok()
    }

    /// 只运行函数 pass；每轮迭代单独失效缓存并按请求策略校验。
    /// pass 报错时仍清除缓存，但不回滚 IR；调用方必须丢弃失败的编译产物。
    pub fn run_on_function(&self, func: &mut Function) -> Result<PassResult, IrError> {
        func.types.borrow().validate_layouts()?;
        let mut total = PassResult::default();
        for (pass, mode) in &self.passes {
            if pass.is_function_pass() && !self.disabled(pass.name()) {
                let result = runner::run_iterations(pass.name(), mode, || {
                    let result = pass.run_on_function(func);
                    // 不以 changed 或成功为条件：失败前也可能已修改 CFG。
                    func.analysis_mut().invalidate();
                    let result = result?;
                    verification::after_pass(func, pass.name(), &self.options)?;
                    Ok(result)
                })?;
                accumulate(&mut total, &result);
            }
        }
        Ok(total)
    }

    /// 只运行模块 pass，迭代模式与函数入口一致。每轮校验所有函数体，
    /// 不替代跨函数签名/符号的模块级校验；错误不回滚已发生的变换。
    pub fn run_on_module(&self, module: &mut Module) -> Result<PassResult, IrError> {
        module.types.borrow().validate_layouts()?;
        let mut total = PassResult::default();
        for (pass, mode) in &self.passes {
            if !pass.is_function_pass() && !self.disabled(pass.name()) {
                let result = runner::run_iterations(pass.name(), mode, || {
                    let result = pass.run_on_module(module);
                    // 模块 pass 可改写任意函数；失败路径也不能留下陈旧分析。
                    for func in module.iter_functions_mut() {
                        func.analysis_mut().invalidate();
                    }
                    let result = result?;
                    for func in module.iter_functions() {
                        verification::after_pass(func, pass.name(), &self.options)?;
                    }
                    Ok(result)
                })?;
                accumulate(&mut total, &result);
            }
        }
        Ok(total)
    }
}

impl Default for PassManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PassManager {
    /// Create a PassManager with the standard scalar optimization pipeline
    /// (same as `for_level(OptimizationLevel::O1)`).
    pub fn default_pipeline() -> Self {
        Self::for_level(OptimizationLevel::O1)
    }

    /// Create a PassManager pre-configured for the given optimization level.
    ///
    /// Note: IPA passes (Inline, TailCall) are initialized with an empty
    /// function table. Use [`for_level_with_table`] to provide a pre-built
    /// function table for cross-function optimization.
    pub fn for_level(level: OptimizationLevel) -> Self {
        // 空函数表时 Inline/TailCall 实际不生效（静默 no-op）——显式告警（P1）
        if level >= OptimizationLevel::O2 {
            eprintln!(
                "forge-opt: for_level({level:?}) 使用空函数表——Inline/TailCall IPA pass 将是 no-op；\
                 跨函数优化请用 for_level_with_table"
            );
        }
        Self::for_level_with_table(level, std::collections::HashMap::new())
    }

    /// Create a PassManager for the given level with a pre-built function
    /// table for IPA passes (Inline, TailCall).
    ///
    /// The function table maps `FuncRef` → `Function` and should include all
    /// functions that may be called. Functions are moved into the table
    /// (ownership transferred).
    pub fn for_level_with_table(
        level: OptimizationLevel,
        fn_table: std::collections::HashMap<FuncRef, Function>,
    ) -> Self {
        Self::for_level_with_shared_table(level, std::sync::Arc::new(fn_table))
    }

    /// [`for_level_with_table`](Self::for_level_with_table) 的共享所有权形式：
    /// 同一张只读函数表可被多个函数任务的 pipeline 同时持有（不克隆 IR）。
    pub fn for_level_with_shared_table(
        level: OptimizationLevel,
        fn_table: std::sync::Arc<std::collections::HashMap<FuncRef, Function>>,
    ) -> Self {
        let mut pm = Self::new();
        if level == OptimizationLevel::O0 {
            return pm;
        }

        pm.add_pass(
            Box::new(crate::scalar::const_fold::ConstFoldPass::new()),
            PassRunMode::UntilFixedPoint,
        );
        pm.add_pass(
            Box::new(crate::scalar::copy_prop::CopyPropPass::new()),
            PassRunMode::UntilFixedPoint,
        );
        pm.add_pass(
            Box::new(crate::scalar::cse::CsePass::new()),
            PassRunMode::Once,
        );
        // 仅在后写完整覆盖前写的字节范围，且中间无观察/排序屏障时消除。
        pm.add_pass(
            Box::new(crate::scalar::dead_store::DeadStoreElimPass::new()),
            PassRunMode::Once,
        );
        pm.add_pass(
            Box::new(crate::scalar::dead_code::DeadCodeElimPass::new()),
            PassRunMode::UntilFixedPoint,
        );
        pm.add_pass(
            Box::new(crate::scalar::jump_thread::JumpThreadPass::new()),
            PassRunMode::UntilFixedPoint,
        );
        pm.add_pass(
            Box::new(crate::scalar::if_convert::IfConvertPass::new()),
            PassRunMode::Once,
        );

        // 函数表的唯一消费者是 InlinePass：O2 在标量化之前内联（内联进来的
        // alloca/store 由随后这一次 mem2reg 一并 SSA 化），O3 在标量/循环化
        // 之后内联（更激进、且其后再跑一次 mem2reg）。
        // TailCall 需要被调方入口可跳转的完整证明，目前不随这张表启用。
        if level >= OptimizationLevel::O2 {
            // O2: advanced scalar + loop + IPA optimizations
            // **先内联**：闭包/泛型被调方的调用开销在热循环里占比很高，且内联
            // 越早，后续 mem2reg/GVN/SCCP 对新暴露的代码越有效。成本模型对
            // 循环内调用按 3× 计（见 `evaluate_inline_cost`），默认阈值即可放进
            // 小闭包，不需要单独的 O2 阈值。
            if level == OptimizationLevel::O2 {
                let mut inline =
                    crate::ipa::inline::InlinePass::new_shared(std::sync::Arc::clone(&fn_table));
                // “调用块 + 返回块”的小垫片预优化后约 8–14 条指令；默认 20 在
                // 循环惩罚（3×）下进不来。128 覆盖到中等大小（如排序里
                // partition 的闭包副本 ~60 条指令），与 LLVM -O2 的内联尺度对齐。
                inline.set_threshold(256);
                // `max_depth` 在本实现里是**每函数内联调用点数上限**（默认 8）：
                // 排序网络这类全展开的小函数（sort13_optimal 45 个 compare-swap）
                // 需要把全部（相同的）小被调方内联进来。
                inline.set_max_depth(64);
                pm.add_pass(Box::new(inline), PassRunMode::Once);
            }
            // mem2reg 是常规 -O2 的一部分：先把 MIR 局部从 alloca/store/load
            // 提升为 SSA，后续 GVN/SCCP/LICM 才看得到寄存器值。O3 在 inline
            // 之后会再跑一次（内联会暴露新的 alloca）。
            pm.add_pass(
                Box::new(crate::scalar::mem2reg::Mem2RegPass::new()),
                PassRunMode::Once,
            );
            // mem2reg（尤其字节级 store→load 转发）会把读删掉、把写入暴露成
            // 死写；紧跟一次 DSE，让“只写不读”的缓冲整组消失。
            pm.add_pass(
                Box::new(crate::scalar::dead_store::DeadStoreElimPass::new()),
                PassRunMode::Once,
            );
            pm.add_pass(
                Box::new(crate::scalar::gvn::GvnPass::new()),
                PassRunMode::Once,
            );
            pm.add_pass(Box::new(crate::scalar::gvn_pre::PrePass), PassRunMode::Once);
            pm.add_pass(
                Box::new(crate::scalar::sccp::SccpPass::new()),
                PassRunMode::Once,
            );
            // SCCP/内联会留下新的 copy 与常量条件分支：再传播一次并折叠
            // 常量分支/空块，避免循环体里残留多余的 mov 与恒真跳转块。
            pm.add_pass(
                Box::new(crate::scalar::copy_prop::CopyPropPass::new()),
                PassRunMode::UntilFixedPoint,
            );
            // 窥孔需要先看到 copy-prop 后的真实来源（`icmp eq (copy (icmp ..)), 0`
            // 要合并成反转谓词）；窥孔恒等分支会生成 Copy，再传播一次清掉。
            pm.add_pass(
                Box::new(crate::scalar::peephole::PeepholePass::new()),
                PassRunMode::Once,
            );
            pm.add_pass(
                Box::new(crate::scalar::copy_prop::CopyPropPass::new()),
                PassRunMode::UntilFixedPoint,
            );
            pm.add_pass(
                Box::new(crate::scalar::jump_thread::JumpThreadPass::new()),
                PassRunMode::UntilFixedPoint,
            );
            pm.add_pass(
                Box::new(crate::scalar::block_param_coalesce::BlockParamCoalescePass::new()),
                PassRunMode::UntilFixedPoint,
            );
            // 块参数合并把循环不变量替换回原本的入口定义后，可能暴露此前被
            // 块参数挡住的新 alloca 直接访问（GEP/phi 消失），再提升一次。
            pm.add_pass(
                Box::new(crate::scalar::mem2reg::Mem2RegPass::new()),
                PassRunMode::Once,
            );
            pm.add_pass(
                Box::new(crate::scalar::block_param_coalesce::BlockParamCoalescePass::new()),
                PassRunMode::UntilFixedPoint,
            );
            // P1 剩余项：规范 preheader——多循环外 pred 的循环插入独立
            // preheader 块，LICM 外提目标不再回退 header。
            pm.add_pass(
                Box::new(crate::loops::insert_preheader::InsertPreheaderPass::new()),
                PassRunMode::Once,
            );
            // LICM 默认属于 O2+；是否执行由请求中的禁用集合决定。
            // 外提仍须满足 LICM 的别名、屏障及可推测执行证明。
            pm.add_pass(
                Box::new(crate::loops::licm::LicmPass::new()),
                PassRunMode::Once,
            );
            pm.add_pass(
                Box::new(crate::ipa::tail_call::TailCallPass::new(
                    std::collections::HashMap::new(),
                )),
                PassRunMode::Once,
            );
            pm.add_pass(
                Box::new(crate::advanced::algebraic::EGraphPass::new()),
                PassRunMode::Once,
            );
            // egraph 把 x+0 / x*1 改成 Copy：先 copy-prop 露出真实来源，再做
            // 标量窥孔，最后再传播一次清理窥孔产生的 Copy。
            pm.add_pass(
                Box::new(crate::scalar::copy_prop::CopyPropPass::new()),
                PassRunMode::UntilFixedPoint,
            );
            pm.add_pass(
                Box::new(crate::scalar::peephole::PeepholePass::new()),
                PassRunMode::Once,
            );
            pm.add_pass(
                Box::new(crate::scalar::copy_prop::CopyPropPass::new()),
                PassRunMode::UntilFixedPoint,
            );
            pm.add_pass(
                Box::new(crate::scalar::block_param_affine::BlockParamAffinePass::new()),
                PassRunMode::Once,
            );
            // 块参数合并/二次 mem2reg 把指针关系显式化后，后段再做一次 GVN：
            // 可消除「合并前地址来自两个块参数、合并后变成同一块参数 + 常量偏移」
            // 的冗余 load，也清理前段干净化留下的重复纯计算。
            pm.add_pass(
                Box::new(crate::scalar::gvn::GvnPass::new()),
                PassRunMode::Once,
            );
            // 中后段遍（SCCP/EGraph/窥孔）会删掉某个 alloca 的最后一次读，留下
            // 只写不读的本地槽（内联后落在非入口块，mem2reg 不收）。在最终 DCE
            // 前补一次 DSE，把这些死写连 allocas 一起清掉。
            pm.add_pass(
                Box::new(crate::scalar::dead_store::DeadStoreElimPass::new()),
                PassRunMode::Once,
            );
            // Trailing DCE: collapse instructions that became dead only after
            // the O1 DCE position (GVN/CSE/SCCP/代数重写 leave both Nop
            // tombstones and indirect dead code). Keeps the optimized IR clean
            // for whatever runs next (later O3 passes or codegen).
            pm.add_pass(
                Box::new(crate::scalar::dead_code::DeadCodeElimPass::new()),
                PassRunMode::UntilFixedPoint,
            );
            // 分支条件由空桥接块前驱里的纯 Icmp 定义时下沉到分支块，随后
            // JumpThread 可把变空的原块收缩掉，后端 BrCmp 也可直接融合。
            pm.add_pass(
                Box::new(crate::scalar::compare_placement::SinkComparePass::new()),
                PassRunMode::Once,
            );
            // 常量分支折成 jmp 后，原分支块要等 DCE 清掉其中的死常量才变成
            // 空块；DCE 之后再跑一次跳转线程把它收缩掉。
            pm.add_pass(
                Box::new(crate::scalar::jump_thread::JumpThreadPass::new()),
                PassRunMode::UntilFixedPoint,
            );
            pm.add_pass(
                Box::new(crate::scalar::if_convert::IfConvertPass::new()),
                PassRunMode::Once,
            );
            // if-convert 产生的指针选择可能重复读取同一对地址：先把
            // load(select c,pA,pB) 转发为 select(c, load pA, load pB)，
            // 再按 Select 复制共享比较并清理死指针选择。
            pm.add_pass(
                Box::new(crate::scalar::load_select::LoadSelectForwardPass::new()),
                PassRunMode::Once,
            );
            pm.add_pass(
                Box::new(crate::scalar::compare_placement::SplitSharedComparePass::new()),
                PassRunMode::Once,
            );
            // 先把 `jmp B` + 唯一前驱的线性块链合并：消掉桥接跳转与单前驱块参数，
            // 后续 store-load 转发/DSE 与寄存器分配看到更紧凑的块。
            pm.add_pass(
                Box::new(crate::scalar::block_merge::BlockMergePass::new()),
                PassRunMode::Once,
            );
            pm.add_pass(
                Box::new(crate::scalar::loop_layout::LoopExitLayoutPass::new()),
                PassRunMode::Once,
            );
            // 排序网络/交换代码在一串唯一后继块里 store 后立刻 load 同一地址：
            // 沿唯一前驱直线链转发为 SSA 值，后续 DSE 才能删掉中间死写。
            pm.add_pass(
                Box::new(crate::scalar::store_load_forward::StoreLoadForwardPass::new()),
                PassRunMode::Once,
            );
            pm.add_pass(
                Box::new(crate::scalar::dead_store::DeadStoreElimPass::new()),
                PassRunMode::Once,
            );
            pm.add_pass(
                Box::new(crate::scalar::dead_code::DeadCodeElimPass::new()),
                PassRunMode::Once,
            );
        }

        if level >= OptimizationLevel::O3 {
            // O3: aggressive optimizations (inlining, loop transformations, mem2reg)
            pm.add_pass(
                Box::new(crate::ipa::inline::InlinePass::new_shared(
                    std::sync::Arc::clone(&fn_table),
                )),
                PassRunMode::Once,
            );
            pm.add_pass(
                Box::new(crate::scalar::mem2reg::Mem2RegPass::new()),
                PassRunMode::Once,
            );
            pm.add_pass(
                Box::new(crate::scalar::dead_store::DeadStoreElimPass::new()),
                PassRunMode::Once,
            );
            pm.add_pass(
                Box::new(crate::loops::ind_var_simplify::IndVarSimplifyPass::new()),
                PassRunMode::Once,
            );
            pm.add_pass(
                Box::new(crate::loops::loop_unroll::LoopUnrollPass::new()),
                PassRunMode::Once,
            );
            // Trailing DCE (see O2 note): loop transformations (ind-var
            // simplify / unroll) are the heaviest Nop/dead-code producers.
            pm.add_pass(
                Box::new(crate::scalar::dead_code::DeadCodeElimPass::new()),
                PassRunMode::UntilFixedPoint,
            );
        }

        pm
    }

    /// **内联副本**的轻量管线：只消除 alloca/store/常量噪音，让内联成本模型
    /// 看到被调方的真实指令形态；完整优化仍由调用者自己的管线完成。
    ///
    /// 副本是"一次性材料"，逐任务为每个直接被调方跑整条 O2（GVN/SCCP/LICM/
    /// egraph）会让大构建的编译时间成倍增长——这里只保留必需的四个 pass。
    pub fn inline_copy_pipeline() -> Self {
        let mut pm = Self::new();
        pm.add_copy_passes();
        pm
    }

    /// 副本预优化 + **一层内联**：副本自己的直接被调方先展开（例如
    /// `wrap_mut_2` 闭包体里的用户闭包），这样调用者拿到的副本已经不含
    /// 那层调用——否则把 wrapper 铺进热循环只是换一次调用，收益为零。
    pub fn inline_copy_pipeline_with_table(
        table: std::sync::Arc<std::collections::HashMap<FuncRef, Function>>,
    ) -> Self {
        let mut pm = Self::new();
        let mut inline = crate::ipa::inline::InlinePass::new_shared(table);
        // 第二层内联作用于未 SSA 化的 raw 副本：阈值 24 保持副本紧凑（实测
        // 48 会把 `select_unpredictable` 的 33 条指令内联进 swap_if_less 副本，
        // 把它撑到 81 条超过外层 48 阈值而失去内联）。
        inline.set_threshold(24);
        pm.add_pass(Box::new(inline), PassRunMode::Once);
        pm.add_copy_passes();
        pm
    }

    fn add_copy_passes(&mut self) {
        self.add_pass(
            Box::new(crate::scalar::mem2reg::Mem2RegPass::new()),
            PassRunMode::Once,
        );
        self.add_pass(
            Box::new(crate::scalar::const_fold::ConstFoldPass::new()),
            PassRunMode::UntilFixedPoint,
        );
        self.add_pass(
            Box::new(crate::scalar::copy_prop::CopyPropPass::new()),
            PassRunMode::UntilFixedPoint,
        );
        self.add_pass(
            Box::new(crate::scalar::dead_code::DeadCodeElimPass::new()),
            PassRunMode::UntilFixedPoint,
        );
    }
}

// ============================================================
// Optimization pass modules
// ============================================================
pub mod advanced;
pub mod const_value;
pub mod ipa;
pub mod loops;
pub mod scalar;
pub mod support;

pub use const_value::ConstValue;

// ============================================================
// 测试: 管道集成
// ============================================================

#[cfg(test)]
mod pipeline_tests {
    use super::*;

    /// Build a simple callee: fn add_one(x: i32) -> i32 { x + 1 }
    fn build_add_one() -> Function {
        let sig = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("add_one", TypeContext::new(), sig);
        let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "x")]);
        b.switch_to_block(entry);
        let one = b.constant(1i32);
        let sum = b.iadd(params[0], one);
        b.ret(&[sum]);
        b.finish().expect("build")
    }

    /// Verify for_level_with_table populates the function table so
    /// InlinePass can actually inline calls.
    #[test]
    fn pipeline_with_table_enables_inlining() {
        let callee = build_add_one();
        let callee_ref = FuncRef::new(0);
        let mut fn_table = std::collections::HashMap::new();
        fn_table.insert(callee_ref, callee);

        // Build caller: fn test() -> i32 { add_one(41) }
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let c41 = b.constant(41i32);
        let ret = b.call(callee_ref, &[c41], &[TypeId::I32]);
        b.ret(&[ret[0]]);
        let mut caller = b.finish().expect("build");

        // Build pipeline with function table → inline pass gets real table
        let pm = PassManager::for_level_with_table(OptimizationLevel::O3, fn_table);
        let r = pm.run_on_function(&mut caller).unwrap();

        // O3 pipeline includes InlinePass with the real function table
        assert!(r.changed, "Pipeline with fn_table should enable inlining");
    }

    /// O2 也必须消费同一张函数表：热循环里的闭包调用是常规 -O2 的内联目标，
    /// 旧管线把 O2 的表交给 TailCall，内联在 O2 恒为 no-op。
    #[test]
    fn o2_pipeline_inlines_call_inside_loop() {
        let callee = build_add_one();
        let callee_ref = FuncRef::new(0);
        let mut fn_table = std::collections::HashMap::new();
        fn_table.insert(callee_ref, callee);

        // fn test() { loop { add_one(5) } }（编译期形态，不执行）
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("loop_caller", TypeContext::new(), sig);
        let entry = b.create_block();
        let body = b.create_block();
        let exit = b.create_block();
        b.switch_to_block(entry);
        let zero = b.constant(0i32);
        b.jump(body, &[]);
        b.switch_to_block(body);
        let five = b.constant(5i32);
        let cmp = b.icmp(IntCC::Slt, zero, five);
        let _called = b.call(callee_ref, &[five], &[TypeId::I32]);
        b.branch(cmp, body, &[], exit, &[]);
        b.switch_to_block(exit);
        let done = b.constant(0i32);
        b.ret(&[done]);

        let mut caller = b.finish().expect("build");
        let pm = PassManager::for_level_with_table(OptimizationLevel::O2, fn_table);
        let r = pm.run_on_function(&mut caller).unwrap();
        assert!(r.changed, "O2 with a function table must inline loop calls");

        let still_calls = caller
            .dfg
            .block_data_iter()
            .flat_map(|blk| blk.inst_order.iter())
            .any(|&iid| matches!(caller.dfg.inst_data(iid).opcode, Opcode::Call));
        assert!(!still_calls, "闭合的闭包调用应被内联掉");
    }

    /// Verify for_level (without module) still works for backward compat.
    #[test]
    fn pipeline_without_module_still_works() {
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let a = b.constant(3i32);
        let bv = b.constant(5i32);
        let sum = b.iadd(a, bv);
        b.ret(&[sum]);
        let mut func = b.finish().expect("build");

        let pm = PassManager::for_level(OptimizationLevel::O1);
        let r = pm.run_on_function(&mut func).unwrap();
        // const_fold should fold 3+5=8
        assert!(r.changed, "O1 pipeline should fold constants");
    }

    /// Count `Opcode::Nop` tombstones left in a function.
    fn count_nops(func: &Function) -> usize {
        func.dfg
            .block_data_iter()
            .flat_map(|blk| blk.inst_order.iter())
            .filter(|&&i| func.dfg.inst_data(i).is_tombstone())
            .count()
    }

    fn build_many_ops() -> Function {
        let sig = FunctionSignature::new(&[], &[TypeId::I32]);
        let mut b = FunctionBuilder::new("many_ops", TypeContext::new(), sig);
        let entry = b.create_block();
        b.switch_to_block(entry);
        let v1 = b.constant(1i32);
        let v2 = b.constant(2i32);
        let mut acc = b.iadd(v1, v2);
        for _ in 0..19 {
            let x = b.constant(3i32);
            acc = b.iadd(acc, x);
            acc = b.imul(acc, v1);
        }
        b.ret(&[acc]);
        b.finish().expect("build")
    }

    /// Tombstone hygiene: the O2/O3 pipelines leave `Nop` instructions behind
    /// (GVN/CSE/SCCP rewrite dead instructions to Nop after DCE already ran in
    /// O1). They are skipped by codegen, but carrying them through every later
    /// pass + codegen costs traversal time. A trailing DCE should collapse
    /// dead instructions that became dead only after the O1 DCE position.
    #[test]
    fn o2_pipeline_nop_residue() {
        fn build_loop() -> Function {
            let sig = FunctionSignature::new(&[(TypeId::I32, "n")], &[TypeId::I32]);
            let mut b = FunctionBuilder::new("loop", TypeContext::new(), sig);
            let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "n")]);
            // header 是循环头：携带 (i, sum) 两个块参数——jump/branch 的实参数
            // 必须与块参数一一对应（此前的夹具建了 0 参数块却传 2 个实参，
            // 属于**非法 IR**，被当时"只 warn 不失败"的 pass 后校验掩盖）。
            let (header, hparams) =
                b.create_block_with_params(&[(TypeId::I32, "i"), (TypeId::I32, "sum")]);
            let body = b.create_block();
            let exit = b.create_block();
            b.switch_to_block(entry);
            let zero = b.constant(0i32);
            let one = b.constant(1i32);
            b.jump(header, &[zero, zero]);
            b.switch_to_block(header);
            let i = hparams[0];
            let sum = hparams[1];
            let cond = b.icmp(IntCC::Slt, i, params[0]);
            b.branch(cond, body, &[], exit, &[]);
            b.switch_to_block(body);
            let next_sum = b.iadd(sum, i);
            let next_i = b.iadd(i, one);
            b.jump(header, &[next_i, next_sum]);
            b.switch_to_block(exit);
            b.ret(&[sum]);
            b.finish().expect("build")
        }
        type FunctionBuilderFn = fn() -> Function;
        let funcs: Vec<(&str, FunctionBuilderFn)> =
            vec![("many_ops", build_many_ops), ("loop", build_loop)];
        for (name, build) in &funcs {
            for level in [
                OptimizationLevel::O1,
                OptimizationLevel::O2,
                OptimizationLevel::O3,
            ] {
                let mut f = build();
                let pm = PassManager::for_level(level);
                pm.run_on_function(&mut f).unwrap();
                let nops = count_nops(&f);
                eprintln!("{name} after {level:?}: nops = {nops}");
                // Trailing-DCE claim: if this ever becomes > 0, the trailing
                // DCE (or physical Nop removal) optimization has a target.
            }
        }
    }

    /// **严格校验门禁**：`PassVerify::Error` 下所有流水线必须保持 IR 不变量。
    ///
    /// （2026-09-14 打开严格校验时曾暴露两笔欠账，已于同日修掉；本测试守住"全绿"。）
    ///
    /// 2026-09-14 打开"pass 后严格校验"时首次暴露两笔欠账：
    /// ① 多个 pass 直接 `dfg.make_inst` 建指令而**不登记 use-lists**
    ///    （`gvn_pre`/`pgo`/`inline`/`lto`/`func_specialize`，以及 forge-codegen 的
    ///    聚合展开路径）；② `gvn_pre` 会往"操作数尚未定义"的前驱块插入表达式
    ///    （`DominanceViolation`）。
    /// 两处都已修（改用 `Function::make_inst` 系列 + PRE 的先决条件检查），
    /// 本测试把"严格模式全绿"固定下来：任何 pass 再制造不变量破坏都会在此变成
    /// 失败用例，而不是继续被 `Warn` 静默吞掉。
    #[test]
    fn strict_verification_passes_for_all_pipelines() {
        fn build_loop() -> Function {
            let sig = FunctionSignature::new(&[(TypeId::I32, "n")], &[TypeId::I32]);
            let mut b = FunctionBuilder::new("debt", TypeContext::new(), sig);
            let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "n")]);
            let (header, hparams) =
                b.create_block_with_params(&[(TypeId::I32, "i"), (TypeId::I32, "sum")]);
            let body = b.create_block();
            let exit = b.create_block();
            b.switch_to_block(entry);
            let zero = b.constant(0i32);
            let one = b.constant(1i32);
            b.jump(header, &[zero, zero]);
            b.switch_to_block(header);
            let i = hparams[0];
            let sum = hparams[1];
            let cond = b.icmp(IntCC::Slt, i, params[0]);
            b.branch(cond, body, &[], exit, &[]);
            b.switch_to_block(body);
            let next_sum = b.iadd(sum, i);
            let next_i = b.iadd(i, one);
            b.jump(header, &[next_i, next_sum]);
            b.switch_to_block(exit);
            b.ret(&[sum]);
            b.finish().expect("build")
        }

        fn build_call_with_table() -> (Function, std::collections::HashMap<FuncRef, Function>) {
            let callee = build_add_one();
            let callee_ref = FuncRef::new(0);
            let mut table = std::collections::HashMap::new();
            table.insert(callee_ref, callee);

            let sig = FunctionSignature::new(&[], &[TypeId::I32]);
            let mut b = FunctionBuilder::new("test", TypeContext::new(), sig);
            let entry = b.create_block();
            b.switch_to_block(entry);
            let c41 = b.constant(41i32);
            let call_ret = b.call(callee_ref, &[c41], &[TypeId::I32]);
            b.ret(&[call_ret[0]]);
            (b.finish().expect("build"), table)
        }

        // 三种形状 × 三个优化级别，全部在严格校验下跑通
        for level in [
            OptimizationLevel::O1,
            OptimizationLevel::O2,
            OptimizationLevel::O3,
        ] {
            for build in [
                build_many_ops as fn() -> Function,
                build_loop as fn() -> Function,
            ] {
                let mut f = build();
                let mut pm = PassManager::for_level(level);
                pm.set_verify_after_pass(PassVerify::Error);
                pm.run_on_function(&mut f)
                    .unwrap_or_else(|e| panic!("{level:?} 严格校验失败：{e:?}"));
            }

            // 带函数表（启用 inline）的路径
            let (mut caller, table) = build_call_with_table();
            let mut pm = PassManager::for_level_with_table(level, table);
            pm.set_verify_after_pass(PassVerify::Error);
            pm.run_on_function(&mut caller)
                .unwrap_or_else(|e| panic!("{level:?} + inline 严格校验失败：{e:?}"));
        }
    }
}

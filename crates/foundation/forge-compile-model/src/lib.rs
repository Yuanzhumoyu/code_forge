//! 编译请求的共享数据模型。
//!
//! 优化器、生成后端和类型擦除入口使用同一种选项，避免运行时反向依赖编译器，
//! 或在边界两侧维护会漂移的枚举。这里不读取环境、不存储进程级编译配置；
//! 宿主解析自己的配置后，将值随请求传入。

mod diagnostics;
mod optimizer;
mod relocation;
mod target_features;
pub use diagnostics::{DiagnosticOptions, Trace};
pub use forge_object_model as object;
pub use optimizer::{OptimizerOptions, PassVerify};
pub use relocation::RelocationModel;
pub use target_features::TargetFeatures;

/// 默认优化管线的等级；具体 pass 由 forge-opt 定义。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OptimizationLevel {
    /// 创建空优化管线。与完全跳过优化的 `None` 保持区别。
    O0,
    /// 基础标量优化。
    O1,
    /// 标量、循环及过程间优化。
    O2,
    /// 包含内联、栈槽提升与循环展开的优化。
    O3,
}

/// 模块内函数任务的并行策略，由宿主执行器解释。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parallelism {
    /// 使用宿主自动选择的并发度。
    Auto,
    /// 顺序执行函数任务。
    Serial,
    /// 请求至多 n 个并发任务；0 和 1 都按串行处理。
    Threads(usize),
}

/// 合法化后的完整 IR 校验策略；不控制必需的合法性检查。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyLevel {
    /// 按构建模式选择：debug 开启，release 关闭。
    Auto,
    /// 关闭可选的完整校验。
    Off,
    /// 开启完整校验。
    On,
}

impl VerifyLevel {
    /// 跨插件边界时由宿主解析 Auto，再传递明确的布尔值。
    pub const fn enabled(self) -> bool {
        match self {
            Self::Auto => cfg!(debug_assertions),
            Self::Off => false,
            Self::On => true,
        }
    }
}

/// 不可变的请求选项；构造器消费旧值，派生新配置不影响已提交的任务。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileOptions {
    opt_level: Option<OptimizationLevel>,
    parallel: Parallelism,
    verify: VerifyLevel,
    optimizer: OptimizerOptions,
    diagnostics: DiagnosticOptions,
    target_features: TargetFeatures,
    relocation_model: RelocationModel,
    object_target: Option<std::sync::Arc<object::TargetConfig>>,
}

impl CompileOptions {
    /// 固定默认值：跳过 IR 优化、自动并行、按构建模式校验。
    pub const fn new() -> Self {
        Self {
            opt_level: None,
            parallel: Parallelism::Auto,
            verify: VerifyLevel::Auto,
            optimizer: OptimizerOptions::new(),
            diagnostics: DiagnosticOptions::new(),
            target_features: TargetFeatures::new(),
            relocation_model: RelocationModel::Static,
            object_target: None,
        }
    }

    /// 明确跳过 IR 优化管线。
    pub const fn off() -> Self {
        Self::new()
    }

    /// 运行指定等级的优化管线。
    pub const fn speed(level: OptimizationLevel) -> Self {
        Self::new().with_opt_level(level)
    }

    /// 派生指定优化等级的选项。
    pub const fn with_opt_level(mut self, level: OptimizationLevel) -> Self {
        self.opt_level = Some(level);
        self
    }

    /// 派生指定并行策略的选项。
    pub const fn with_parallel(mut self, parallel: Parallelism) -> Self {
        self.parallel = parallel;
        self
    }

    /// 派生指定校验策略的选项。
    pub const fn with_verify(mut self, verify: VerifyLevel) -> Self {
        self.verify = verify;
        self
    }

    /// 配置 IR 优化管线；合法化后的校验仍独立由 with_verify 决定。
    pub fn with_optimizer(mut self, optimizer: OptimizerOptions) -> Self {
        self.optimizer = optimizer;
        self
    }

    pub fn optimizer(&self) -> &OptimizerOptions {
        &self.optimizer
    }

    /// 派生完整诊断快照；不会读取或更新进程环境。
    pub fn with_diagnostics(mut self, diagnostics: DiagnosticOptions) -> Self {
        self.diagnostics = diagnostics;
        self
    }

    pub fn diagnostics(&self) -> &DiagnosticOptions {
        &self.diagnostics
    }

    /// 目标特性属于请求；改变它不影响已提交的任务或其它 ISA 的会话。
    pub fn with_target_features(mut self, features: TargetFeatures) -> Self {
        self.target_features = features;
        self
    }

    pub fn target_features(&self) -> &TargetFeatures {
        &self.target_features
    }

    /// 模式随请求捕获，所有函数和运行时桥使用同一份链接契约。
    pub const fn with_relocation_model(mut self, model: RelocationModel) -> Self {
        self.relocation_model = model;
        self
    }

    pub const fn relocation_model(&self) -> RelocationModel {
        self.relocation_model
    }

    /// 对象目标在编译前捕获，派生请求可显式替换或清除；None 不允许对象导出。
    /// 编码器容器宽度不替代 IR 数据布局，也不从目标名字补造对象属性。
    pub fn with_object_target(
        mut self,
        target: Option<std::sync::Arc<object::TargetConfig>>,
    ) -> Self {
        self.object_target = target;
        self
    }

    pub fn object_target(&self) -> Option<&std::sync::Arc<object::TargetConfig>> {
        self.object_target.as_ref()
    }

    /// None 表示完全跳过 IR 优化。
    pub const fn opt_level(&self) -> Option<OptimizationLevel> {
        self.opt_level
    }

    /// 模块任务并行策略。
    pub const fn parallel(&self) -> Parallelism {
        self.parallel
    }

    /// 合法化后的校验策略。
    pub const fn verify(&self) -> VerifyLevel {
        self.verify
    }
}

impl Default for CompileOptions {
    fn default() -> Self {
        Self::new()
    }
}

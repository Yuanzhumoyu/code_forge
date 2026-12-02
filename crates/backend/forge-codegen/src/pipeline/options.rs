//! 请求选项来自共享数据模型；运行时和插件使用同一组类型。

pub use forge_isa_runtime::{
    CompileOptions, DiagnosticOptions, OptimizerOptions, Parallelism, PassVerify, RelocationModel,
    TargetFeatures, Trace, VerifyLevel,
};

/// 模块内并发度；所有策略均受所属执行器的共享预算限制。
/// 空模块也返回 1，串行路径自然生成空结果。
pub(crate) fn worker_count(parallel: Parallelism, functions: usize, capacity: usize) -> usize {
    let requested = match parallel {
        Parallelism::Auto if functions < 8 => 1,
        Parallelism::Auto => capacity,
        Parallelism::Serial => 1,
        Parallelism::Threads(n) => n.max(1),
    };
    requested.min(functions.max(1)).min(capacity)
}

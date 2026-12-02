//! 函数局部的诊断视图；不读取环境，不使用线程局部配置或进程级开关缓存。
pub use forge_isa_runtime::{DiagnosticOptions, Trace};

/// 将请求选项与函数身份绑定，供合法化、分配、发射共享。
/// 名字只用于过滤文本追踪；事件、验证结果和生成代码不受名字过滤影响。
/// 拥有选项与名字，跨阶段克隆不会借用入口的临时配置，也不会继承 worker 的上次请求。
#[derive(Clone, Debug, Default)]
pub struct FunctionDiagnostics {
    options: DiagnosticOptions,
    function: String,
}
impl FunctionDiagnostics {
    pub fn new(options: DiagnosticOptions, function: impl Into<String>) -> Self {
        Self {
            options,
            function: function.into(),
        }
    }
    pub fn enabled(&self, trace: Trace) -> bool {
        self.options.trace(trace, &self.function)
    }
    pub fn options(&self) -> &DiagnosticOptions {
        &self.options
    }
}

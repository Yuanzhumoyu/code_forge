//! 优化器请求数据。默认值固定，环境解析由宿主入口负责。

/// 每个 pass 后的完整校验；显式策略在 debug/release 中均生效。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PassVerify {
    /// 按当前构建模式选择；跨库时由发送端解析，接收端不得重新推导。
    #[default]
    Auto,
    /// 不校验。
    Off,
    /// 违规只报告诊断，用于检查坏 IR，不能视为编译正确性保证。
    Warn,
    /// 发现违规立即失败；不可达块等建议不算违规。
    Error,
}

impl PassVerify {
    /// 将 Auto 解析为本地构建的默认策略；跨动态库前必须调用并序列化解析值。
    pub const fn resolved(self) -> Self {
        match self {
            Self::Auto if cfg!(debug_assertions) => Self::Error,
            Self::Auto => Self::Off,
            explicit => explicit,
        }
    }
}

/// 优化器的不可变请求配置。
///
/// 禁用名称必须存在于已选择的管线中；PassManager 配置时校验，拼写错误不会
/// 静默当作生效。集合在构造时排序去重，使跨线程及序列化顺序确定。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptimizerOptions {
    disabled_passes: Vec<String>,
    verify: PassVerify,
    dump_each: bool,
    dump_on_error: bool,
}

impl OptimizerOptions {
    pub const fn new() -> Self {
        Self {
            disabled_passes: Vec::new(),
            verify: PassVerify::Auto,
            dump_each: false,
            dump_on_error: false,
        }
    }

    /// 替换禁用集合。名称采用 OptimizationPass::name 的精确拼写。
    pub fn with_disabled_passes(mut self, names: impl IntoIterator<Item = String>) -> Self {
        self.disabled_passes = names.into_iter().collect();
        self.disabled_passes.sort();
        self.disabled_passes.dedup();
        self
    }

    /// 设置每轮 pass 后的校验；不控制合法化阶段的 VerifyLevel。
    pub const fn with_verify(mut self, verify: PassVerify) -> Self {
        self.verify = verify;
        self
    }
    /// 向执行方的 stderr 打印每轮成功执行后的 IR，禁用的 pass 不打印。
    /// 并行请求的输出可能交错；该选项不提供有序诊断收集。
    pub const fn with_dump_each(mut self, enabled: bool) -> Self {
        self.dump_each = enabled;
        self
    }
    /// 仅在 Error 策略检测到硬性 IR 违规时向 stderr 打印 IR。
    /// 不捕获 pass 自身返回的错误，也不为 Off/Warn 策略额外打印。
    pub const fn with_dump_on_error(mut self, enabled: bool) -> Self {
        self.dump_on_error = enabled;
        self
    }
    pub fn disabled_passes(&self) -> &[String] {
        &self.disabled_passes
    }
    pub const fn verify(&self) -> PassVerify {
        self.verify
    }
    pub const fn dump_each(&self) -> bool {
        self.dump_each
    }
    pub const fn dump_on_error(&self) -> bool {
        self.dump_on_error
    }
}

impl Default for OptimizerOptions {
    fn default() -> Self {
        Self::new()
    }
}

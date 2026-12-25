//! 编译请求的诊断选项。只描述数据，不读取环境、不打开输出文件。
use crate::VerifyLevel;

/// 代码生成追踪点；枚举使拼写错误成为编译错误，环境名称仅由宿主入口解释。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trace {
    Abi,
    Aggregate,
    Allocate,
    CallClobber,
    CodeHex,
    Emit,
    Expire,
    FunctionSize,
    Ir,
    Live,
    Lower,
    Binding,
    RegAlloc,
    Spill,
    Stack,
    Timing,
    VCode,
    AllocDump,
    EmittedVCode,
    LineRows,
    RegAllocCheck,
    LiveEviction,
}

impl Trace {
    /// 协议按名称传输；添加或改名须更新精确版本，不能按枚举内存布局编码。
    pub const ALL: [Self; 22] = [
        Self::Abi,
        Self::Aggregate,
        Self::Allocate,
        Self::CallClobber,
        Self::CodeHex,
        Self::Emit,
        Self::Expire,
        Self::FunctionSize,
        Self::Ir,
        Self::Live,
        Self::Lower,
        Self::Binding,
        Self::RegAlloc,
        Self::Spill,
        Self::Stack,
        Self::Timing,
        Self::VCode,
        Self::AllocDump,
        Self::EmittedVCode,
        Self::LineRows,
        Self::RegAllocCheck,
        Self::LiveEviction,
    ];
    pub const fn name(self) -> &'static str {
        match self {
            Self::Abi => "abi",
            Self::Aggregate => "aggregate",
            Self::Allocate => "allocate",
            Self::CallClobber => "call-clobber",
            Self::CodeHex => "code-hex",
            Self::Emit => "emit",
            Self::Expire => "expire",
            Self::FunctionSize => "function-size",
            Self::Ir => "ir",
            Self::Live => "live",
            Self::Lower => "lower",
            Self::Binding => "binding",
            Self::RegAlloc => "regalloc",
            Self::Spill => "spill",
            Self::Stack => "stack",
            Self::Timing => "timing",
            Self::VCode => "vcode",
            Self::AllocDump => "alloc-dump",
            Self::EmittedVCode => "emitted-vcode",
            Self::LineRows => "line-rows",
            Self::RegAllocCheck => "regalloc-check",
            Self::LiveEviction => "live-eviction",
        }
    }
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "abi" => Some(Self::Abi),
            "aggregate" => Some(Self::Aggregate),
            "allocate" => Some(Self::Allocate),
            "call-clobber" => Some(Self::CallClobber),
            "code-hex" => Some(Self::CodeHex),
            "emit" => Some(Self::Emit),
            "expire" => Some(Self::Expire),
            "function-size" => Some(Self::FunctionSize),
            "ir" => Some(Self::Ir),
            "live" => Some(Self::Live),
            "lower" => Some(Self::Lower),
            "binding" => Some(Self::Binding),
            "regalloc" => Some(Self::RegAlloc),
            "spill" => Some(Self::Spill),
            "stack" => Some(Self::Stack),
            "timing" => Some(Self::Timing),
            "vcode" => Some(Self::VCode),
            "alloc-dump" => Some(Self::AllocDump),
            "emitted-vcode" => Some(Self::EmittedVCode),
            "line-rows" => Some(Self::LineRows),
            "regalloc-check" => Some(Self::RegAllocCheck),
            "live-eviction" => Some(Self::LiveEviction),
            _ => None,
        }
    }
}

/// 不可变诊断快照，随 CompileOptions 传给每个函数及插件。
///
/// 默认不打印/落盘；两个结构校验默认 Auto。追踪不参与编译决策；校验失败则报错。
/// event_path 是执行方文件系统的 UTF-8 路径，插件也写此路径，不能用于远程文件代理。
/// 并发事件无函数间顺序保证；同一个动态库实例内写入串行化，跨库/进程由宿主隔离路径。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticOptions {
    traces: Vec<Trace>,
    function_filter: Option<String>,
    event_path: Option<String>,
    event_summary_only: bool,
    verify_registers: VerifyLevel,
    verify_fields: VerifyLevel,
    verify_spill_init: bool,
}
impl DiagnosticOptions {
    pub const fn new() -> Self {
        Self {
            traces: Vec::new(),
            function_filter: None,
            event_path: None,
            event_summary_only: false,
            verify_registers: VerifyLevel::Auto,
            verify_fields: VerifyLevel::Auto,
            verify_spill_init: false,
        }
    }
    /// 替换整个追踪集合（不追加）；排序去重以支持确定性编码及二分查询。
    pub fn with_traces(mut self, traces: impl IntoIterator<Item = Trace>) -> Self {
        self.traces = traces.into_iter().collect();
        self.traces.sort();
        self.traces.dedup();
        self
    }
    /// 所有文本追踪统一按函数名子串过滤，事件与正确性校验不受过滤影响。
    pub fn with_function_filter(mut self, filter: Option<String>) -> Self {
        self.function_filter = filter;
        self
    }
    /// 追加 JSON 行；输出失败经日志报告，不改变编译结果。None 关闭输出。
    pub fn with_event_path(mut self, path: Option<String>) -> Self {
        self.event_path = path;
        self
    }
    /// 仅写摘要事件（跳过逐值/逐指令海量事件），用于画像模式降低写盘干扰。
    pub const fn with_event_summary_only(mut self, summary_only: bool) -> Self {
        self.event_summary_only = summary_only;
        self
    }
    pub const fn with_verify_registers(mut self, verify: VerifyLevel) -> Self {
        self.verify_registers = verify;
        self
    }
    pub const fn with_verify_fields(mut self, verify: VerifyLevel) -> Self {
        self.verify_fields = verify;
        self
    }
    /// 显式实验校验：序言写槽尚未全量建模，可能保守拒绝可执行代码，默认关闭。
    pub const fn with_verify_spill_init(mut self, verify: bool) -> Self {
        self.verify_spill_init = verify;
        self
    }
    pub fn trace(&self, trace: Trace, function: &str) -> bool {
        self.traces.binary_search(&trace).is_ok()
            && self
                .function_filter
                .as_ref()
                .is_none_or(|filter| function.contains(filter))
    }
    pub fn traces(&self) -> &[Trace] {
        &self.traces
    }
    pub fn function_filter(&self) -> Option<&str> {
        self.function_filter.as_deref()
    }
    pub fn event_path(&self) -> Option<&str> {
        self.event_path.as_deref()
    }
    pub const fn event_summary_only(&self) -> bool {
        self.event_summary_only
    }
    pub const fn verify_registers(&self) -> VerifyLevel {
        self.verify_registers
    }
    pub const fn verify_fields(&self) -> VerifyLevel {
        self.verify_fields
    }
    pub const fn verify_spill_init(&self) -> bool {
        self.verify_spill_init
    }
}
impl Default for DiagnosticOptions {
    fn default() -> Self {
        Self::new()
    }
}

//! IR、目标声明和序列化边界共用的线程局部访问模型；消费者直接依赖基础 IR。

/// 线程局部地址的访问模型；对象的 TLS 身份和存储布局不随访问模型改变。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TlsModel {
    /// 通用动态模型，允许运行时加载的模块；解析协议由目标 ABI 决定。
    GeneralDynamic,
    /// 局部动态模型，在当前模块内共享 TLS 块解析，再加各静态的块内偏移。
    LocalDynamic,
    /// 初始执行模型，偏移通过间接槽取得；要求线程的静态 TLS 区已有该模块。
    /// 启动时加载的共享库也可使用，不能把它限制为主程序或任意动态加载。
    InitialExec,
    /// 局部执行模型，线程指针偏移在链接时确定；要求主程序满足该静态链接契约。
    LocalExec,
}

impl TlsModel {
    /// 固定的边界编码；不能依赖 Rust 枚举布局或在消费者中重列一份编号。
    pub const fn wire_tag(self) -> u8 {
        match self {
            Self::GeneralDynamic => 0,
            Self::LocalDynamic => 1,
            Self::InitialExec => 2,
            Self::LocalExec => 3,
        }
    }

    /// 先验证完整整数再解码，禁止将超出范围的值截成合法的模型编号。
    pub const fn from_wire_tag(tag: u64) -> Option<Self> {
        match tag {
            0 => Some(Self::GeneralDynamic),
            1 => Some(Self::LocalDynamic),
            2 => Some(Self::InitialExec),
            3 => Some(Self::LocalExec),
            _ => None,
        }
    }

    /// Forge 文本和目标声明使用可读的模型名称。
    pub const fn name(self) -> &'static str {
        match self {
            Self::GeneralDynamic => "general_dynamic",
            Self::LocalDynamic => "local_dynamic",
            Self::InitialExec => "initial_exec",
            Self::LocalExec => "local_exec",
        }
    }

    /// LLVM 全局声明采用无下划线的标准拼写。
    pub const fn llvm_name(self) -> &'static str {
        match self {
            Self::GeneralDynamic => "generaldynamic",
            Self::LocalDynamic => "localdynamic",
            Self::InitialExec => "initialexec",
            Self::LocalExec => "localexec",
        }
    }

    /// 两种文本语言共用解码，未知名称不能退化为通用动态模型。
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "general_dynamic" | "generaldynamic" => Some(Self::GeneralDynamic),
            "local_dynamic" | "localdynamic" => Some(Self::LocalDynamic),
            "initial_exec" | "initialexec" => Some(Self::InitialExec),
            "local_exec" | "localexec" => Some(Self::LocalExec),
            _ => None,
        }
    }
}

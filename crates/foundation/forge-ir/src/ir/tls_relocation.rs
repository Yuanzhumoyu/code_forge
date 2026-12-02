//! TLS 链接位置的共享语义；目标的重定位类型号与指令位段仍由目标声明给出。

/// TLS 符号所需的链接位置，不能由普通符号地址或 GOT 地址槽代替。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TlsRelocationKind {
    /// 相对系统线程指针的符号偏移；偏移方向由目标 TLS ABI 决定。
    ThreadOffset,
    /// 相对定义模块 TLS 块起点的符号偏移。
    ModuleOffset,
    /// GOT 中保存线程指针偏移的槽，槽内容不是普通符号地址。
    GotThreadOffset,
    /// 通用动态模型的模块编号／块内偏移索引对。
    GotDynamicIndex,
    /// 局部动态模型用于解析当前模块 TLS 块的索引对。
    GotModuleIndex,
    /// TLS 描述符的解析器及参数槽。
    GotDescriptor,
    /// 描述符调用的链接松弛标记；链接器必须同时看到所属符号。
    DescriptorCall,
}

impl TlsRelocationKind {
    /// 固定的插件边界编号；各消费者共享此目录，不依赖枚举布局。
    pub const fn wire_tag(self) -> u32 {
        match self {
            Self::ThreadOffset => 0,
            Self::ModuleOffset => 1,
            Self::GotThreadOffset => 2,
            Self::GotDynamicIndex => 3,
            Self::GotModuleIndex => 4,
            Self::GotDescriptor => 5,
            Self::DescriptorCall => 6,
        }
    }

    pub const fn from_wire_tag(tag: u32) -> Option<Self> {
        match tag {
            0 => Some(Self::ThreadOffset),
            1 => Some(Self::ModuleOffset),
            2 => Some(Self::GotThreadOffset),
            3 => Some(Self::GotDynamicIndex),
            4 => Some(Self::GotModuleIndex),
            5 => Some(Self::GotDescriptor),
            6 => Some(Self::DescriptorCall),
            _ => None,
        }
    }

    /// 槽位置可以由目标指令使用 PC 基准；这不是槽内容的语义。
    /// 例如有些目标使用 GOT 基址寄存器，不能因位置在 GOT 中就自动减去 PC。
    pub const fn allows_pc_relative(self) -> bool {
        matches!(
            self,
            Self::GotThreadOffset
                | Self::GotDynamicIndex
                | Self::GotModuleIndex
                | Self::GotDescriptor
        )
    }
}

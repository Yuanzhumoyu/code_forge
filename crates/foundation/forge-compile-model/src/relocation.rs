//! 重定位模式是编译请求的一部分，不由宿主平台或链接器命令倒推。

/// 代码取址的链接契约；目标谱负责选择满足该契约的指令序列。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum RelocationModel {
    /// 地址在最终链接时确定，允许代码包含绝对地址字段。
    #[default]
    Static = 0,
    /// 代码允许整体移动；外部地址通过目标提供的间接表或映像重定位取得。
    Pic = 1,
}

impl RelocationModel {
    /// DSL 使用具名值；协议和谓词共用此枚举的固定编号。
    pub const fn from_name(name: &str) -> Option<Self> {
        match name.as_bytes() {
            b"static" => Some(Self::Static),
            b"pic" => Some(Self::Pic),
            _ => None,
        }
    }

    pub const fn from_tag(tag: u32) -> Option<Self> {
        match tag {
            0 => Some(Self::Static),
            1 => Some(Self::Pic),
            _ => None,
        }
    }
}

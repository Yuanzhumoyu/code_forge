//! 调试段引用的对象契约：目标地址与段内偏移分开描述，附加值只保留一份。

#[derive(Clone, Debug)]
pub struct DebugSection {
    /// DWARF 逻辑段名（如 `.debug_info`）；对象 writer 负责转换 Mach-O 等格式的名字。
    pub name: String,
    pub data: Vec<u8>,
    pub relocations: Vec<DebugRelocation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DebugTarget {
    /// 已定义函数/数据符号的地址，宽度由目标指针布局决定。
    Symbol(String),
    /// 同批提交的调试段中的偏移，宽度由 DWARF32/64 决定，与指针宽度无关。
    Section(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugRelocation {
    /// 当前调试段内的字节位置；usize 仅用于索引宿主缓冲区，不表示目标地址。
    pub offset: usize,
    /// 被链接器改写的字节数。地址取目标指针宽度，段偏移取 DWARF 格式宽度。
    pub width: u8,
    pub target: DebugTarget,
    /// 字段本身必须为零，object 负责写入目标格式的显式或隐式 addend。
    pub addend: i64,
}

impl DebugRelocation {
    pub fn address(offset: usize, width: u8, symbol: &str, addend: i64) -> Self {
        Self {
            offset,
            width,
            target: DebugTarget::Symbol(symbol.into()),
            addend,
        }
    }

    pub fn section_offset(offset: usize, width: u8, section: &str, addend: i64) -> Self {
        Self {
            offset,
            width,
            target: DebugTarget::Section(section.into()),
            addend,
        }
    }
}

//! Literal 的身份来自格式记录，不来自符号或宿主数值解释。
//! 依据 LLVM21.1.0 InputSection.cpp 与 SyntheticSections.cpp：NUL 结尾字符串、
//! 4／8／16 字节位模式分别去重，记录内部偏移保留；重复记录取最强对齐。

use super::{Section, error};
use forge_ir::IrError;
use object::macho;

pub(super) struct Record {
    pub start: u64,
    pub end: u64,
    pub alignment: u32,
}

pub(super) fn is_literal(section: &Section) -> bool {
    matches!(
        section.header.flags.typ(),
        macho::S_CSTRING_LITERALS
            | macho::S_4BYTE_LITERALS
            | macho::S_8BYTE_LITERALS
            | macho::S_16BYTE_LITERALS
    )
}

pub(super) fn records(section: &Section) -> Result<Option<Vec<Record>>, IrError> {
    if !is_literal(section) {
        return Ok(None);
    }
    // 带重定位的字节不是常量；不能在补字段前按原字节误合并不同引用。
    if !section.relocations.is_empty() {
        return Err(error("Mach-O literal section cannot contain relocations"));
    }
    let width = match section.header.flags.typ() {
        macho::S_4BYTE_LITERALS => Some(4),
        macho::S_8BYTE_LITERALS => Some(8),
        macho::S_16BYTE_LITERALS => Some(16),
        _ => None,
    };
    if width.is_some_and(|width| !section.data.len().is_multiple_of(width)) {
        return Err(error("incomplete Mach-O fixed-width literal record"));
    }
    let mut records = Vec::new();
    let mut start = 0;
    while start < section.data.len() {
        let size = match width {
            Some(width) => width,
            None => section.data[start..]
                .iter()
                .position(|&byte| byte == 0)
                .map(|length| length + 1)
                .ok_or_else(|| error("Mach-O literal string is not NUL terminated"))?,
        };
        let end = start + size;
        // 输入段对齐与记录偏移共同决定真实要求，零偏移保留整个段对齐。
        let alignment = section.header.align.min((start as u64).trailing_zeros());
        records.push(Record {
            start: start as u64,
            end: end as u64,
            alignment: width.map_or(alignment, |width| alignment.max(width.trailing_zeros())),
        });
        start = end;
    }
    Ok(Some(records))
}

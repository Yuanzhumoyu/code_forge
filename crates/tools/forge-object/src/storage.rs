//! 目标段的存储跨度；BSS 大小不受宿主 Vec/usize 容量约束。
use forge_ir::IrError;
use object::{Object, ObjectSection};

#[derive(Clone, Copy)]
pub(crate) struct Layout {
    pub size: u64,
    pub alignment: u64,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            size: 0,
            alignment: 1,
        }
    }
}

impl Layout {
    /// 在调用编码器的非受检 append_bss 前检查偏移对齐和加法。
    pub fn append(self, size: u64, alignment: u64) -> Result<Self, IrError> {
        if !alignment.is_power_of_two() {
            return Err(IrError::Emit("invalid object storage alignment".into()));
        }
        let padding = self.size.wrapping_neg() & (alignment - 1);
        let size = self
            .size
            .checked_add(padding)
            .and_then(|offset| offset.checked_add(size))
            .ok_or_else(|| IrError::Emit("object storage span overflow".into()))?;
        Ok(Self {
            size,
            alignment: self.alignment.max(alignment),
        })
    }
}

/// 用无载荷对象实际验证尺寸载体，不能从 ISA/指针宽度猜 ELF32、COFF 或 Mach-O 头。
/// object 的部分 writer 会把大尺寸 as u32；仅检查 write 返回值无法发现截断。
pub(crate) fn validate_bss(target: &crate::TargetConfig, layout: Layout) -> Result<(), IrError> {
    validate_uninitialized(
        target,
        layout,
        object::write::StandardSection::UninitializedData,
    )
}

/// 普通 BSS 与 TLS BSS 共用编码器容量检查，并核对真实段种类，避免静默丢失 TLS 标志。
pub(crate) fn validate_uninitialized(
    target: &crate::TargetConfig,
    layout: Layout,
    section: object::write::StandardSection,
) -> Result<(), IrError> {
    let mut probe = target.object();
    let id = probe.section_id(section);
    probe.append_section_bss(id, layout.size, layout.alignment);
    let bytes = probe
        .write()
        .map_err(|e| IrError::Unsupported(e.to_string()))?;
    let file = object::File::parse(bytes.as_slice()).map_err(|e| IrError::Emit(e.to_string()))?;
    let valid = file.sections().any(|s| {
        s.kind() == section.kind()
            && s.size() == layout.size
            && s.align() == layout.alignment
            && s.data().is_ok_and(|b| b.is_empty())
    });
    if !valid {
        return Err(IrError::Unsupported(
            "object encoder cannot preserve BSS size/alignment".into(),
        ));
    }
    Ok(())
}

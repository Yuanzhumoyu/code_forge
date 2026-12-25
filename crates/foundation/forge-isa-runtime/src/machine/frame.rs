//! TargetFrameLowering — 函数栈帧发射接口。
//!
//! 负责 prologue/epilogue 生成和栈帧布局。
//! 与 TargetABI 分离：ABI 描述调用约定，FrameLowering 实现栈帧操作。

use crate::{AllocResult, CodeSink, IrError};
use forge_ir::RegClass; // AllocResult = AllocResult (type alias)

/// 栈增长方向：大多数架构向下（高地址 → 低地址），PA-RISC 等架构向上增长。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StackGrowth {
    #[default]
    Down,
    Up,
}

/// 同一栈字节相对各个已建立基址的坐标。未知基址为 None，后端不能猜测它。
/// 宿主 i64 只承载有符号字节距离，不代表目标的指针宽度。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameAddress {
    pub sp: Option<i64>,
    pub fp: Option<i64>,
}

impl FrameAddress {
    pub const fn from_sp(offset: i64) -> Self {
        Self {
            sp: Some(offset),
            fp: None,
        }
    }

    pub const fn from_fp(offset: i64) -> Self {
        Self {
            sp: None,
            fp: Some(offset),
        }
    }
}

/// 私有溢出槽的存储契约；容量与地址对齐是两个独立的字节量。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpillLayout {
    pub size: u32,
    pub align: u32,
}

impl SpillLayout {
    pub fn validate(self, value_bytes: u16) -> Result<Self, IrError> {
        if value_bytes == 0
            || self.size < u32::from(value_bytes)
            || self.align == 0
            || self.size > i32::MAX as u32
            || self.align > i32::MAX as u32
        {
            return Err(IrError::Semantic("invalid backend spill layout".into()));
        }
        Ok(self)
    }

    /// 同一值在不同物理落点搬运时，槽须容纳所有实现，且满足每一个对齐要求。
    pub fn merge(self, other: Self) -> Result<Self, IrError> {
        self.validate(1)?;
        other.validate(1)?;
        let (mut a, mut b) = (self.align, other.align);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let align = (self.align / a)
            .checked_mul(other.align)
            .ok_or_else(|| IrError::Semantic("spill alignment overflow".into()))?;
        Self {
            size: self.size.max(other.size),
            align,
        }
        .validate(1)
    }
}

/// 函数级栈帧管理。
pub trait TargetFrameLowering: Send + Sync + 'static {
    type Inst: super::inst::MachineInst;

    /// true：Return 跳到函数末尾的共享尾声；false：每个 Return 块就地发射完整尾声。
    fn needs_epilogue_label(&self) -> bool {
        true
    }

    /// 函数入口对齐要求（字节、非零）；编译时与 ISA 编码边界取最小公倍数，
    /// 同时约束 JIT 与对象输出。对象编码器不能表示时应拒绝，不能降低对齐。
    fn function_alignment(&self) -> u32 {
        1
    }

    /// 栈增长方向（默认向下增长）。
    fn stack_growth(&self) -> StackGrowth {
        StackGrowth::Down
    }

    /// 调用/分支指令后的延迟槽条数（默认 0）。
    fn delay_slot(&self) -> u8 {
        0
    }

    /// VLIW 指令包槽数（默认 1，表示常规逐条发射；> 1 时按基本块边界以 NOP 补齐至包宽整数倍）。
    fn bundle_slots(&self) -> u32 {
        1
    }

    /// 单条延迟槽填充 NOP 字节序列（默认复用 `text_align_fill()`）。
    fn delay_slot_nop_bytes(&self) -> &'static [u8] {
        self.text_align_fill()
    }

    /// **热循环对齐要求**（字节；0 = 不对齐，缺省）。发射侧对 CFG 回边识别出的
    /// **自然循环的所有块**（头 + 循环体）之前按 [`Self::text_align_fill`] 填充到
    /// 该对齐；对齐整个循环足迹而非只对齐头，可让热循环对前序代码的布局收缩不敏感。
    /// 非零时必须同时给出合法的填充字节序列（通常是本 ISA 的 NOP 编码）。
    fn loop_alignment(&self) -> u32 {
        0
    }

    /// 文本对齐填充的**字节序列**（一般是一条 NOP 的编码，如 x86 `0x90`、
    /// A64/RISC-V 的 4 字节 NOP）。长度必须整除 [`Self::loop_alignment`]。
    /// 为空表示没有可用的填充编码 ⇒ 不做热循环对齐。
    fn text_align_fill(&self) -> &'static [u8] {
        &[]
    }

    /// 每个函数允许的对齐填充**总字节预算**：超出后停止填充（按块发射序确定性地
    /// 截断），避免异常 CFG 让文本无限膨胀。缺省 4096 字节。
    fn text_align_budget(&self) -> u32 {
        4096
    }

    /// 精确保存该物理视图所需的槽对齐；有对齐要求的后端必须声明要求。
    fn saved_register_alignment(&self, _reg: forge_ir::PReg) -> Result<u32, IrError> {
        Ok(1)
    }

    /// 序言自身会改写、必须先保存的物理视图，按从栈顶向下的顺序声明。
    /// 与 ABI 的 callee-saved 分开：FP 建立之前只能使用入口 SP 坐标。
    /// 大小来自各视图，对齐来自实际搬运能力，不由指针宽度推算。
    fn fixed_saved_registers(&self) -> Vec<forge_ir::PReg> {
        Vec::new()
    }

    fn fixed_save_layout(
        &self,
        topology: &forge_ir::RegTopology,
        prefix: u32,
        entry: super::stack::StackBase,
    ) -> Result<super::saved_registers::SavedRegisters, IrError> {
        super::saved_registers::SavedRegisters::layout(
            self.fixed_saved_registers(),
            topology,
            prefix,
            entry,
            |reg| self.saved_register_alignment(reg),
        )
    }

    /// 返回该值类可搬运落点共用的私有槽布局；全部可分配位置与 spill scratch
    /// 必须可搬运，保留但可作为 ABI 源的落点也须纳入布局。特殊保留视图可以
    /// 不可搬运，若 ABI 实际指定它则在搬运时拒绝。None 表示缺少完整分配能力；
    /// 实际需要溢出时分配器必须报错，不能猜主 GPR 的宽度。
    fn spill_layout(&self, _class: RegClass) -> Result<Option<SpillLayout>, IrError> {
        Ok(None)
    }

    /// 发射函数序言：保存帧指针、callee-saved 寄存器、分配栈帧。
    /// 成功时提交完整序列；失败时 sink 的字节、标签、重定位与 CFI 均保持不变。
    /// 手写后端可使用 CodeSink::transaction，DSL 后端自动生成这一边界。
    fn emit_prologue(
        &self,
        frame_size: u32,
        reg_map: &AllocResult,
        sink: &mut CodeSink,
    ) -> Result<(), IrError>;

    /// 发射函数尾声：恢复 callee-saved 寄存器、释放栈帧、返回。
    /// 与序言相同的原子追加契约；失败不能破坏已发射函数体或当前 CFI 状态。
    fn emit_epilogue(
        &self,
        frame_size: u32,
        reg_map: &AllocResult,
        sink: &mut CodeSink,
    ) -> Result<(), IrError>;

    /// Emit a jump to the epilogue label (used at end of return blocks).
    /// 编码失败时不得残留字节或未解析标签引用。
    fn emit_epilogue_jump(
        &self,
        _encoder: &std::sync::Arc<dyn super::encoder::TargetEncoder<Inst = Self::Inst>>,
        _reg_map: &AllocResult,
        _epilogue_block: crate::emit::LabelRef,
        _sink: &mut CodeSink,
    ) -> Result<(), IrError> {
        // 默认实现：未覆盖的 ISA 报错而非 panic（错误优雅传播）
        // 这份谱没覆盖这个帧操作 ⇒ **能力缺口**（进台账，可搜索、可豁免），不是"未实现"。
        Err(IrError::capability(
            "FRAME_EMIT_EPILOGUE_JUMP",
            "TargetFrameLowering::emit_epilogue_jump must be overridden per ISA",
        ))
    }

    /// 从私有溢出槽加载到指定物理视图。
    ///
    /// `reg` 是真实物理视图；`width` 是需要保留的值字节数，不能超过视图容量。
    /// 例如 FPR128 可保存 4、8 或 16 字节，但 FPR64 不可用 width=16 冒充宽寄存器。
    /// DSL 依据拓扑查找模板载体及指令编码视图，FPR/VEC/KReg 不隐含共享文件。
    /// 私有槽内可选择较宽搬运，但必须符合 `spill_layout(class)` 的容量与对齐契约；
    /// 保存义务和变参区必须使用精确宽度以免覆盖相邻槽。
    /// `address` 同时传入所有可用基址坐标，由后端按实际偏移选择并发射。
    /// None 表示基址未建立，不能将另一坐标的数值原样挪用。公共布局须覆盖
    /// 所有可能选中的候选；独立基址查询已删除，避免查询与发射选出不同模板。
    fn emit_spill_load(
        &self,
        _reg: forge_ir::PReg,
        _address: FrameAddress,
        _width: u16,
        _sink: &mut CodeSink,
    ) -> Result<(), IrError> {
        // 这份谱没覆盖这个帧操作 ⇒ **能力缺口**（进台账，可搜索、可豁免），不是"未实现"。
        Err(IrError::capability(
            "FRAME_SPILL_LOAD",
            "TargetFrameLowering::emit_spill_load must be overridden per ISA",
        ))
    }

    /// 将指定物理视图保存到私有溢出槽，地址／宽度契约同 [`Self::emit_spill_load`]。
    fn emit_spill_store(
        &self,
        _reg: forge_ir::PReg,
        _address: FrameAddress,
        _width: u16,
        _sink: &mut CodeSink,
    ) -> Result<(), IrError> {
        // 这份谱没覆盖这个帧操作 ⇒ **能力缺口**（进台账，可搜索、可豁免），不是"未实现"。
        Err(IrError::capability(
            "FRAME_SPILL_STORE",
            "TargetFrameLowering::emit_spill_store must be overridden per ISA",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::SpillLayout;

    #[test]
    fn common_layout_keeps_capacity_and_all_alignment_factors() {
        let a = SpillLayout { size: 7, align: 6 };
        let b = SpillLayout {
            size: 513,
            align: 10,
        };
        assert_eq!(
            a.merge(b).unwrap(),
            SpillLayout {
                size: 513,
                align: 30
            }
        );
        assert_eq!(a.merge(b).unwrap(), b.merge(a).unwrap());
        assert!(SpillLayout { size: 1, align: 0 }.validate(1).is_err());
        assert!(a.validate(8).is_err());
        assert!(
            a.merge(SpillLayout {
                size: 1,
                align: i32::MAX as u32
            })
            .is_err()
        );
    }
}

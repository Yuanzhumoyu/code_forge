//! TargetABI — 调用约定接口。
//!
//! 描述参数传递、返回值、栈对齐等 ABI 规则。
//! 与 TargetFrameLowering 分离：ABI 描述"什么"，FrameLowering 实现"怎么做"。

use forge_ir::{CallConvId, PhysReg};

/// 帧布局模式（[machine.frame].layout）：callee-saved 保存槽相对帧的位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameLayoutKind {
    /// fp-outside（x86/demo）：callee-saved 在 FP 下方、sub SP 区域之外。
    Outside,
    /// fp-inside（riscv）：ra/fp/callee-saved 保存槽在帧内顶部。
    Inside,
}

/// 声明式帧机制（[machine.frame]）。其余帧数值
/// （min_frame / callee_saved_bytes / stack_slot_shift）由
/// `pipeline::frame_layout::frame_layout_info` 从本结构 + reg_info 推导。
#[derive(Debug, Clone, Copy)]
pub struct FrameLayout {
    /// 调用指令在进入被调方前实际压入的字节数；返回地址在寄存器中时为 0。
    /// 与 ABI 调用点对齐共同决定入口余数，不从地址宽度或后端名称猜测。
    pub call_push_bytes: u32,
    /// 帧布局模式（缺省 fp-outside）。
    pub kind: FrameLayoutKind,
}

impl FrameLayout {
    /// FP 的实际地址保证：内置帧指向入口 SP，外置帧位于固定保存区下方。
    /// 布局与发射共用此转换，固定前缀和槽间填充均包含在 fixed_depth 中。
    pub fn frame_base(
        self,
        align: u32,
        fixed_depth: u32,
    ) -> Result<super::stack::StackBase, forge_ir::IrError> {
        let entry = super::stack::StackBase::aligned(align)?.subtract(self.call_push_bytes);
        Ok(match self.kind {
            FrameLayoutKind::Inside => entry,
            FrameLayoutKind::Outside => entry.subtract(fixed_depth),
        })
    }
}

impl Default for FrameLayout {
    fn default() -> Self {
        FrameLayout {
            call_push_bytes: 0,
            kind: FrameLayoutKind::Outside,
        }
    }
}

/// 寄存器位置的计数规则（运行时侧的中性镜像；与 `forge_abi::PositionRule` 同义）。
///
/// 由 `[machine].arg_place` 生成（v20 A5-3 起是机器事实，v21 W9 改名自 `arg_slot`；
/// 此前是 `[abi].arg_slot`）；约定侧的正式
/// 位置是 `AbiRules::position`（进 plan 的 `AbiPlan::position`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArgPlacement {
    /// 按类各自计数（riscv SysV / AAPCS64：整数与浮点序列独立推进）。
    #[default]
    ByClass,
    /// 按**位置**计数：第 i 个参数用第 i 个槽（Windows x64：int/float 共用位置游标）。
    ByPosition,
}

/// 调用约定描述。
pub trait TargetABI: Send + Sync + 'static {
    type Reg: PhysReg;

    /// 当前调用约定。
    fn call_conv(&self) -> CallConvId {
        CallConvId::default()
    }

    /// 参数传递寄存器（按顺序）。
    fn arg_regs(&self) -> Vec<Self::Reg>;

    /// 寄存器参数位置上限（by-position：int/float 共享位置计数，位置
    /// < 此值走寄存器、≥ 此值走栈——Windows x64 = 4 个 int 槽）。缺省
    /// = arg_regs().len()（全部参数寄存器传参，无栈参数）。
    fn int_arg_slot_count(&self) -> usize {
        self.arg_regs().len()
    }

    /// 按引用传参的向量大小阈值（字节）：**超过**此字节的向量参数/返回走
    /// by-ref（调用方栈上分配副本、传指针 GPR；被调方入口从 [ptr] 加载）。
    /// 例如 x86 声明 `vector by-ref limit=128`（位）→ 16 字节：>16 字节向量
    /// （V256/V512）按引用传参，≤16 字节（V64/V128）仍寄存器传值。
    /// None = 不启用 by-ref（缺省；宽向量参数/返回将被拒绝）。
    fn vector_by_ref_limit(&self) -> Option<u32> {
        None
    }

    /// **寄存器位置的计数规则**（缺省 `by_class`）：`by_position` = int/float 共用位置
    /// 游标（Windows x64）；`by_class` = 两类各自独立推进（riscv SysV / AAPCS64）。
    ///
    /// **机器事实**由 TOML 的 `[machine].arg_place` 声明（v20 A5-3 起是机器事实，
    /// v21 W9 改名自 `arg_slot`；此前在
    /// `[abi].arg_slot`）——它是**这台机器的谱面缺省约定**用哪种计数，供"没有 plan 的
    /// 回退路径"使用；约定侧的正式位置是 `AbiRules::position`（进 plan，优先）。
    fn arg_placement(&self) -> ArgPlacement {
        ArgPlacement::ByClass
    }

    /// 帧布局机制与调用压栈量；固定保存列表由 TargetFrameLowering 提供。
    /// min_frame / callee_saved_bytes / stack_slot_shift 从两区的实际槽表推导。
    fn frame_layout(&self) -> FrameLayout {
        FrameLayout::default()
    }

    /// 红区大小。`Some(n)` 表示栈指针以下 n 字节不被信号处理程序破坏。
    fn red_zone(&self) -> Option<u32> {
        None
    }
}

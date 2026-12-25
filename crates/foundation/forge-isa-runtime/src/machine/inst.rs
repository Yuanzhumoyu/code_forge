//! MachineInst trait — machine instruction interface.
//!
//! Defines the core trait that all machine instruction types must implement:
//! operand queries (uses/defs), effect tracking, branch/call/ret detection,
//! and memory access modeling.
//!
//! DSL-generated `Inst` enums implement this trait automatically.

use forge_ir::*;
use smallvec::SmallVec;
use std::hash::Hash;

// ============================================================
// EffectKind — instruction effect classification
// ============================================================

/// Instruction effect kind — maps to DSL `[effect]` system at runtime.
///
/// Guides the optimizer (dead code elimination, reordering) and register allocator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EffectKind {
    /// Pure computation (no side effects — can be deleted/reordered).
    Pure,
    /// Memory read.
    Read,
    /// Memory write.
    Write,
    /// Conditional branch.
    Branch,
    /// Unconditional jump.
    Jump,
    /// Function return.
    Ret,
    /// Function call.
    Call,
    /// Trap / system call.
    Trap,
    /// Custom extension effect (architecture-specific).
    Custom(u8),
}

impl EffectKind {
    /// Whether this effect modifies architectural state beyond destination registers.
    pub fn has_side_effects(&self) -> bool {
        !matches!(self, Self::Pure)
    }
}

// ============================================================
// MemAccess — memory access description
// ============================================================

/// Memory access description.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemAccess {
    /// Access type: load / store / atomic read-modify-write.
    pub kind: MemAccessKind,
    /// Access size in bytes.
    pub size: u8,
}

/// Memory access type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemAccessKind {
    /// Load (read).
    Load,
    /// Store (write).
    Store,
    /// Atomic read-modify-write.
    LoadStore,
}

// ============================================================
// MachineInst trait
// ============================================================

/// Machine instruction trait.
///
/// Implemented by ISA-DSL generated `Inst` enums or hand-written ISA types.
/// 操作数的**角色**（v23 M4）：读还是写。
///
/// regalloc 的活区间口径依赖它：`Use` 在指令**起点**、`Def` 在指令**终点**——
/// 顺序错了活区间就错（静默错值）。因此 [`MachineInst::operands`] 的顺序有契约：
/// **uses 在前、defs 在后**，且各自保持字段序。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OperandRole {
    /// 读（输入）。
    Use,
    /// 写（输出）。
    Def,
}

/// **一个操作数**（v23 M4）：字段序号 + 值寄存器 + 类 + 约束 + 角色 + 可改写性。
///
/// 为什么要有它：这些事实原本分居**两处**——`MachineInst` 的七个方法
/// （`uses`/`defs`/`use_constraints`/`def_constraints`/`reg_field`/`set_reg_field`/
/// `is_reg_field_settable`）与指令包里的绑定表 `InstPacket::inst_ops`
/// （`Vec<SmallVec<[(XReg, field, is_def); 2]>>`，由生成物逐 arm `map_reg_field` 填）。
/// 两处必须逐条对齐，错一处就是活区间/回填错。合并成一张表后，"对齐"这件事
/// 在结构上不存在。
///
/// 字段口径：
/// - `field` = `reg_field`/`set_reg_field` 的 `i`（寄存器**字段**序号，不是操作数序号）；
/// - `reg` = 该字段当前的**值 XReg**（虚拟寄存器；分配后由 `set_reg_field` 回填物理号）；
/// - `class` = 该值的**类型宽度类**（如 I32 → `GPR(4)`）；`None` = "按槽声明类"，
///   调用方按指令声明的槽类重建（多类槽 `gprx` 必须用 `Some`，否则回退 64 位视图
///   ⇒ encode opsize 恒 64、auto 宽度分发失效，见 WA-35）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstOperand {
    /// 寄存器**字段**序号（`reg_field`/`set_reg_field` 的 `i`）。
    pub field: u8,
    /// 该字段**当前**的占位寄存器物理号——`None` = 该字段没有寄存器槽
    /// （旧 `uses()` 会跳过这类字段，语义照旧由这里表达）。
    ///
    /// **注意**：微指令字段里放的是**占位物理寄存器**，不是虚拟寄存器（vreg）。
    /// "第几个 vreg 落到这个字段"目前由 lowering 在 `InstPacket::map_reg_field`
    /// 时给出（管线侧的平行旁表）。把它并进本表的前提是**让字段占位直接携带 vreg 号**
    /// ——那是 M4 批次 C 的前置条件，已记在方案 §13。
    pub slot: Option<u32>,
    /// 该字段的**声明类**（多类槽才有值）；`None` = 单类槽/由指令声明的槽类决定。
    pub class: Option<RegClass>,
    pub constraint: OperandConstraint,
    pub role: OperandRole,
    /// `set_reg_field(field, …)` 会不会真的改写它（模板里写死的物理字段 = `false`）。
    pub settable: bool,
}

pub trait MachineInst: Clone + std::fmt::Debug + Send + Sync + Hash + Eq {
    /// 后期连续编码的子指令；寄存器分配与溢出编辑只处理外层边界。
    /// 能力检查和编码必须遍历子指令，不能只检查外层的空扩展集合。
    fn encoded_sequence(&self) -> Option<&[Self]> {
        None
    }

    /// 机器辅助调用自己的完整 ABI 破坏集。Some(&[]) 同样是显式契约；
    /// None 才使用 IR 调用计划或现有辅助调用约定，不能按集合是否为空判断。
    fn call_clobbers(&self) -> Option<&[RegClobber]> {
        None
    }

    /// 执行本指令要求的额外 CPU 扩展；空集是该 ISA 的基线指令。
    /// 编码工具可操作任何声明指令，编译产物必须由请求显式满足这些要求。
    fn required_features(&self) -> &'static [&'static str] {
        &[]
    }

    /// **本指令的操作数表**（v23 M4 的单一模型）。
    ///
    /// 顺序契约：`Use` 在前、`Def` 在后，各组内保持字段序（regalloc 的
    /// "use 在 inst_start、def 在 inst_end"由此保证）。
    fn operands(&self) -> SmallVec<[InstOperand; 4]>;

    /// Temporary registers (XReg) read by this instruction.
    ///
    /// 缺省由 [`Self::operands`] 派生（生成物与手写实现都不必再各写一遍）。
    fn uses(&self) -> SmallVec<[u32; 4]> {
        self.operands()
            .iter()
            .filter(|o| o.role == OperandRole::Use)
            .filter_map(|o| o.slot)
            .collect()
    }

    /// Temporary registers (XReg) written by this instruction.
    fn defs(&self) -> SmallVec<[u32; 2]> {
        self.operands()
            .iter()
            .filter(|o| o.role == OperandRole::Def)
            .filter_map(|o| o.slot)
            .collect()
    }

    /// Effect tags for this instruction (derived from DSL `effect` system).
    ///
    /// Default implementation infers from uses/defs/memory_access:
    /// - Has defs and no memory access → Pure
    /// - Has memory access(Load) → Read
    /// - Has memory access(Store) → Write
    fn effects(&self) -> SmallVec<[EffectKind; 2]> {
        let mut e = SmallVec::new();
        if let Some(ma) = self.memory_access() {
            match ma.kind {
                MemAccessKind::Load => e.push(EffectKind::Read),
                MemAccessKind::Store => e.push(EffectKind::Write),
                MemAccessKind::LoadStore => {
                    e.push(EffectKind::Read);
                    e.push(EffectKind::Write);
                }
            }
        }
        if e.is_empty() && !self.defs().is_empty() {
            e.push(EffectKind::Pure);
        }
        e
    }

    /// Whether this is a branch instruction.
    fn is_branch(&self) -> bool;

    /// Branch target blocks.
    fn branch_targets(&self) -> SmallVec<[Block; 2]>;

    /// **是否无条件跳转**（执行后**一定**不顺序落到下一条指令）。
    ///
    /// 用途：跨块活跃区间分析里的 CFG 构造——顺序落下的边（fallthrough）只在
    /// **可能**落到下一块时才加。这不是优化：把"一定不落下"的边也加上只会让区间变大
    /// （安全但费寄存器）；反过来漏加会**少一条控制流边**、把活值判死 ⇒ 静默错值。
    ///
    /// 缺省 `false` = **保守假设"可能顺序落下"**（多一条边、不会错）。谱里声明
    /// `effect = ["Jump"]`（且不含 `Branch`）的指令由 DSL 生成 `true`。
    fn is_unconditional_branch(&self) -> bool {
        false
    }

    /// Whether this is a call instruction.
    fn is_call(&self) -> bool;

    /// Whether this is a return instruction.
    fn is_ret(&self) -> bool;

    /// Whether this is a terminator (branch, jump, return — ends a basic block).
    fn is_terminator(&self) -> bool {
        self.is_branch() || self.is_ret()
    }

    /// Memory access information, if any.
    fn memory_access(&self) -> Option<MemAccess> {
        None
    }

    /// Whether this instruction has side effects (cannot be deleted or reordered).
    fn has_side_effects(&self) -> bool {
        self.is_call() || self.is_ret() || self.is_branch() || self.memory_access().is_some()
    }

    /// Register-to-register move information. Returns (dst, src) if it's a move.
    fn is_move(&self) -> Option<(u32, u32)> {
        None
    }

    /// 隐式写入的条件标志组列表（如 `["EFLAGS"]` / `["NZCV"]` / `["CR0"]`）。
    fn def_flag_groups(&self) -> &'static [&'static str] {
        &[]
    }

    /// 隐式读取的条件标志组列表（如 `["EFLAGS"]` / `["CR1"]`）。
    fn use_flag_groups(&self) -> &'static [&'static str] {
        &[]
    }

    /// 是否隐式写入任意架构条件标志位。
    fn defs_flags(&self) -> bool {
        !self.def_flag_groups().is_empty()
    }

    /// 是否隐式读取任意架构条件标志位。
    fn uses_flags(&self) -> bool {
        !self.use_flag_groups().is_empty()
    }

    /// 构造寄存器搬移。虚拟落点与固定物理落点分别表达，不用虚构的编号 0 占位。
    /// width 是需保留的值位数，物理身份与可编码视图由后端拓扑决定。
    /// 字段顺序及重复源由 operands() 描述；调用方必须按角色绑定，不能假定两字段。
    /// 可用指令由请求扩展限制；静态辅助构造也不得绕过请求而查询宿主 CPU。
    /// 缺少可用且可编码的候选返回错误；不允许用块参数别名省略必要的数据传递。
    fn make_reg_move(
        _dst: MoveOperand,
        _src: MoveOperand,
        _width: u16,
        _features: &crate::TargetFeatures,
    ) -> Result<Self, crate::IrError>
    where
        Self: Sized,
    {
        Err(crate::IrError::capability(
            "SPEC_MOVE_TABLE_GAP",
            "target has no register move implementation",
        ))
    }

    /// 读取第 `i` 个 Ireg/Freg 寄存器字段的物理索引。
    /// 微指令构造时以默认寄存器占位，分配器分配后经 [`Self::set_reg_field`] 回填。
    ///
    /// 缺省由 [`Self::operands`] 派生（`field == i` 的那一项）；没有该字段 ⇒ 0。
    fn reg_field(&self, i: usize) -> u32 {
        self.operands()
            .iter()
            .find(|o| usize::from(o.field) == i)
            .and_then(|o| o.slot)
            .unwrap_or(0)
    }

    /// 字段当前的完整物理身份。类别与编号不能分开比较，别名可使用不同编号。
    fn reg_field_physical(&self, i: usize) -> Option<PReg> {
        self.operands()
            .iter()
            .find(|o| usize::from(o.field) == i)
            .and_then(|o| Some(PReg::new(o.slot?, o.class?)))
    }

    /// 回填完整分配身份，并用 value_class 选择多类槽的编码宽度。固定类槽由指令决定。
    /// 后端必须按物理拓扑转换视图，不能在另一类里复用裸编号或扩大分配位置的写入范围。
    /// 未声明、不可编码的视图及错误字段返回错误；失败时保留原字段。
    fn set_reg_field(
        &mut self,
        _i: usize,
        _reg: PReg,
        _value_class: RegClass,
    ) -> Result<(), crate::IrError> {
        Err(crate::IrError::capability(
            "SPEC_REGISTER_FIELD_REWRITE",
            "target cannot rewrite register field",
        ))
    }

    /// 第 `i` 个寄存器字段是否**可被 [`Self::set_reg_field`] 改写**。
    ///
    /// 默认 `true`（手写 machine 实现沿用旧契约）；DSL 生成实现按该变体的
    /// Reg 操作数表精确返回——固定物理字段（模板里写死的 RAX 等、不参与
    /// `map_reg_field` 的字段）返回 `false`。
    ///
    /// 用途：regalloc 对 **spilled def** 的 fail-closed 校验——spilled def 依赖
    /// emission 把该字段改写成 scratch 寄存器后 store 回槽；字段不可改写时，
    /// 指令实际写入物理寄存器而 store-back 从 scratch 读 → **静默写坏 spill 槽**
    /// （读回垃圾 → 偶发 AV/挂起）。此时宁可编译期报错（WORKAROUNDS WA-40）。
    fn is_reg_field_settable(&self, _i: usize) -> bool {
        true
    }

    /// Whether this instruction is foldable (no side effects, can be deleted).
    fn is_foldable(&self) -> bool {
        !self.has_side_effects()
    }

    /// Physical register indices clobbered by this instruction (used for calls).
    fn clobbers(&self) -> &[forge_ir::RegClobber] {
        &[]
    }

    // ── Operand constraints (for register allocator) ──

    /// 每个 def 操作数的寄存器约束（与 defs() 并行）。缺省由 [`Self::operands`] 派生。
    fn def_constraints(&self) -> SmallVec<[OperandConstraint; 2]> {
        self.operands()
            .iter()
            .filter(|o| o.role == OperandRole::Def)
            .map(|o| o.constraint)
            .collect()
    }

    /// 每个 use 操作数的寄存器约束（与 uses() 并行）。缺省由 [`Self::operands`] 派生。
    fn use_constraints(&self) -> SmallVec<[OperandConstraint; 4]> {
        self.operands()
            .iter()
            .filter(|o| o.role == OperandRole::Use)
            .map(|o| o.constraint)
            .collect()
    }
}

// v23 M4 批次 C：**回写入口只留 `set_reg_field`（按字段号）**。
//
// 方案原本设想 `set_operand_reg(i, preg, class)`（按 `operands()` 的序号回写），实现后
// 实测发现两个序号空间**不同源**：绑定表（`InstPacket::inst_ops`）只登记**绑定到 vreg**
// 的字段，而形状表（`operands()`）登记该变体**全部** use/def 字段——物理寄存器占位的
// 操作数只出现在后者。于是 `set_operand_reg(bind_idx)` 会写到**另一个字段**上
// （实测：`add` 这类 InOut 指令的旁表只有 1 条、形状表有 2 条）。
//
// 因此该 API 已删除（不留"看着对、用起来错"的半接通接口），回写统一为
// `is_reg_field_settable(field)` + `set_reg_field(field, preg, class)`：
// 字段号来自绑定表，可改写性来自形状表——两处各自只回答自己知道的事。

// ============================================================
// OperandConstraint — per-operand register allocation constraint
// ============================================================

/// 搬运一侧的落点。Virtual 只要求后端提供合法占位，真实值通过 OperandBind 回填；
/// Physical 保留 ABI／内联汇编指定的物理存储，不允许改成另一个同号寄存器。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveOperand {
    Virtual(RegClass),
    Physical(PReg),
}

/// 单个操作数的寄存器分配约束。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OperandConstraint {
    /// 任意同类型寄存器。
    Any,
    /// 必须为指定物理寄存器。
    Fixed(PReg),
    /// 必须与第 N 个输入操作数共享同一物理寄存器
    /// （用于 x86 双操作数指令，如 `add dst, src`）。
    ReuseInput(usize),
    /// 必须在栈上（溢出槽）。
    Stack,
    /// Call 指令的 clobber 约束。
    Clobber(PReg),
}

// ============================================================
// DummyInst — 用于测试的占位机器指令
// ============================================================

/// 用于测试的占位机器指令。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DummyInst {
    pub id: u32,
}

impl MachineInst for DummyInst {
    /// 占位指令没有操作数（v23 M4 起这是唯一必答的方法）。
    fn operands(&self) -> SmallVec<[InstOperand; 4]> {
        SmallVec::new()
    }

    fn is_branch(&self) -> bool {
        false
    }

    fn branch_targets(&self) -> SmallVec<[Block; 2]> {
        SmallVec::new()
    }

    fn is_call(&self) -> bool {
        false
    }

    fn is_ret(&self) -> bool {
        false
    }
}

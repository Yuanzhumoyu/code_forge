//! Stage 7 of the compilation pipeline: frame layout.
//!
//! Computes spill slots, stack alignment and the total frame size from the
//! ABI/register metadata of the target machine.

use super::frame_bounds::{FrameBounds, FrameRegions, invalid};
use crate::AllocResult;
use crate::machine::abi::FrameLayoutKind;
use crate::machine::target::TargetMachine;
use crate::pipeline::compiler::CompileState;
use forge_ir::IrError;
use forge_isa_runtime::machine::abi_model::AbiPlan;
use forge_isa_runtime::machine::saved_registers::SavedRegisters;
use forge_isa_runtime::machine::stack::StackBase;

/// 帧布局三数值——从声明式 `[machine.frame]`（layout + 固定保存区）+ reg_info
/// 推导，是 min_frame / callee_saved_bytes / stack_slot_shift 的唯一来源。
/// 取代 v14 的 `[machine.frame].min_frame_bytes / callee_saved_bytes_override /
/// stack_slot_shift` 三个魔法数键（riscv 的 104/0/16 全可由 固定保存区 +
/// callee_saved 表推出）。
///
/// - **fp-outside**（x86/demo）：callee-saved 位于 FP 下方、sub SP 区域之外——
///   spill 区从 -(frame) - callee_saved_bytes + spill_base_offset 起、栈槽基准
///   fp - callee_saved_bytes。min_frame = 0（无固定下限）。
/// - **fp-inside**：ra/fp/callee-saved 保存槽在帧内顶部；帧最小为
///   固定保存区、变参保存区与显式槽布局的总深度（包括对齐填充）。
///   callee_saved_bytes = 0（spill 区从 -(frame) + spill_base_offset 起，留在帧内，否则落
///   帧外与递归帧重叠——fib 死循环）；栈槽平移 = **固定保存区 + cs_bytes**
///   （整块保存区都在帧内顶部，局部槽必须整体下移；v27 M6-118 实测只移
///   fp_push 会让局部落在 callee-saved 槽上）。
#[derive(Debug, Clone)]
pub(crate) struct FrameLayoutInfo {
    pub min_frame: u32,
    pub callee_saved_bytes: i32,
    pub stack_slot_shift: i32,
    pub saved_registers: SavedRegisters,
    pub fixed_saved_registers: SavedRegisters,
    /// 建帧后的实际 FP 同余类，局部对象和 ABI 保存对象共享这一地址事实。
    pub frame_base: StackBase,
    /// 入口 SP 相对已建立 FP 的距离；内置帧为零，外置帧含固定槽及其前缀。
    pub entry_offset: u32,
}

/// FP 的余数来自调用指令与实际序言；Inside 的 FP 指向入口 SP，Outside
/// 则在保存 FP 后建立。保存义务与私有槽必须使用这一地址事实。
fn frame_base(
    layout: crate::machine::abi::FrameLayout,
    align: u32,
    fixed_bytes: u32,
) -> Result<StackBase, IrError> {
    let bounds = FrameBounds::representation();
    bounds.value(u64::from(layout.call_push_bytes))?;
    bounds.value(u64::from(fixed_bytes))?;
    layout.frame_base(align, fixed_bytes)
}

pub(crate) fn frame_layout_info<M: TargetMachine + ?Sized>(
    machine: &M,
    layout: Option<&AbiPlan>,
) -> Result<FrameLayoutInfo, IrError> {
    let fl = machine.abi().frame_layout();
    let ri = machine.reg_info();
    // 内外两种帧都按完整 ABI 保存义务生成槽位。宽度取计划，最低地址对齐取
    // 目标模板，不能按主 GPR 槽宽乘数量，也不能由分配器另拼一份保存表。
    //
    // 无 plan ⇒ **明确报错**（A6 的 fail-closed）：调用计划在编译入口就是必需的，
    // 走到这里还缺 plan 说明有路径漏接——**不**退回"按谱表数/零"这种会少算帧字节的缺省
    // （x86 显式选 sysv64：5 vs 7，少算 16 字节会让局部/spill 槽与 push 槽重叠，
    // 覆盖调用者保存值 ⇒ 静默错值）。
    let Some(plan) = layout else {
        return Err(invalid(
            "帧布局需要调用计划（plan）：没有 plan 时 callee-saved/栈区账目无从计算\
             （编译入口 fail-closed，见 docs/reference/backend-pipeline.md 与 v23 M3 的 A6 收口）",
        ));
    };
    let bounds = FrameBounds::representation();
    // 连续变参保存区位于入口 SP 下方，固定保存槽必须从该区域之后开始。
    let fixed_prefix = plan
        .va_area
        .as_ref()
        .filter(|v| v.save_contiguous)
        .and_then(|v| v.save.as_ref())
        .filter(|s| s.frame_offset.is_none())
        .map(|s| s.size)
        .unwrap_or(0);
    // 两种序言都先预留连续变参区，再排固定槽；局部槽平移只在这里计算一次。
    let frame = machine.frame_lowering();
    let topology = ri.register_topology();
    let fixed_saved_registers = frame.fixed_save_layout(
        &topology,
        fixed_prefix,
        StackBase::aligned(plan.stack.align)?.subtract(fl.call_push_bytes),
    )?;
    let fixed_bytes = fixed_saved_registers.depth();
    let prefix = if fl.kind == FrameLayoutKind::Inside {
        fixed_bytes
    } else {
        0
    };
    // 两区会在不同阶段恢复，物理别名不能重复保存，否则后恢复的旧快照会覆盖值。
    if fixed_saved_registers.slots().iter().any(|fixed| {
        plan.callee_saved
            .regs
            .iter()
            .any(|r| topology.conflicts(fixed.reg, r.preg()))
    }) {
        return Err(invalid("fixed and ABI saved registers overlap"));
    }
    let saved_registers = SavedRegisters::layout(
        plan.callee_saved.regs.iter().map(|r| r.preg()),
        &topology,
        prefix,
        frame_base(fl, plan.stack.align, fixed_bytes)?,
        |reg| frame.saved_register_alignment(reg),
    )?;
    let cs_bytes = saved_registers.bytes() as i32;
    let frame_base = frame_base(fl, plan.stack.align, fixed_bytes)?;
    Ok(match fl.kind {
        FrameLayoutKind::Outside => FrameLayoutInfo {
            min_frame: 0,
            // 固定保存位于 FP 及其上方，局部区紧接 FP 下方的 ABI 保存槽。
            callee_saved_bytes: cs_bytes,
            stack_slot_shift: cs_bytes,
            saved_registers,
            fixed_saved_registers,
            frame_base,
            entry_offset: fixed_bytes,
        },
        FrameLayoutKind::Inside => FrameLayoutInfo {
            min_frame: bounds.add(prefix, cs_bytes as u32)?,
            callee_saved_bytes: 0,
            // **栈槽平移必须覆盖整块保存区**（v27 M6-118 修正）：保存槽
            // [fp - fp_push - cs_bytes, fp) 全在帧内顶部，局部槽若只按
            // `fp_push` 平移就会落在 callee-saved 槽上（实测 `write_str` 的
            // 局部 `fp-0x40` 正是 `x24` 的保存槽 ⇒ 返回时 x24 被局部值覆盖
            // ⇒ `core::fmt::write` 里 `blr x24` 跳到 0）。
            stack_slot_shift: bounds.add(fixed_bytes, cs_bytes as u32)? as i32,
            saved_registers,
            fixed_saved_registers,
            frame_base,
            entry_offset: 0,
        },
    })
}

/// 分配后按**实际用到**的 callee-saved 子集重建 ABI 保存槽表。
///
/// 帧坐标（`callee_saved_bytes`/`stack_slot_shift`）仍由约定整张表决定，因此
/// 调用方必须保持帧字节不变：fp-outside 下序言用等量的 SP 调整补足
/// `callee_saved_bytes - saved_registers.bytes()` 的差额。固定保存区不在本函数
/// 范围内——`fixed_saved_registers` 与 ABI 保存义务保持分离。
pub(crate) fn saved_registers_for_used<M: TargetMachine + ?Sized>(
    machine: &M,
    plan: &AbiPlan,
    fixed_saved_depth: u32,
    topology: &forge_ir::RegTopology,
    used: impl Fn(forge_ir::PReg) -> bool,
) -> Result<SavedRegisters, IrError> {
    let fl = machine.abi().frame_layout();
    let prefix = if fl.kind == FrameLayoutKind::Inside {
        fixed_saved_depth
    } else {
        0
    };
    SavedRegisters::layout(
        plan.callee_saved
            .regs
            .iter()
            .map(|r| r.preg())
            .filter(|reg| used(*reg)),
        topology,
        prefix,
        frame_base(fl, plan.stack.align, fixed_saved_depth)?,
        |reg| machine.frame_lowering().saved_register_alignment(reg),
    )
}

impl<I: crate::machine::inst::MachineInst + 'static> CompileState<I> {
    // ── Stage 7: Frame Layout ──

    pub(crate) fn calculate_frame_size<M2: TargetMachine<Inst = I>>(
        &self,
        alloc_result: &mut AllocResult,
        machine: &M2,
    ) -> Result<u32, IrError> {
        let store = self
            .ctx
            .type_store
            .as_ref()
            .ok_or_else(|| invalid("missing target layout"))?;
        let bounds = FrameBounds::new(store.data_layout.pointer_size(0))?;
        // spill 区域：使用 regalloc 报告的 spill_area_size（含对齐与全部槽位），
        // 而不是仅对分配到的槽求和——后者在槽释放/复用时会低估实际需要的栈帧。
        let spill: u32 = alloc_result.frame_info.spill_area_size;
        // 局部变量区（stack_addr 槽）：lowering 时跟踪的最大深度。不含它，
        // 局部槽会落在 sub rsp 分配区之外（Windows 无 red zone → SEGV）。
        let locals: u32 = self.ctx.max_stack_bytes;
        // 局部槽从 FP-shift 向下增长；push 区已在 sub SP 之外，
        // 只有 shift-callee_saved_bytes 仍须计入分配帧。
        let local_prefix = u32::try_from(self.ctx.stack_slot_shift - self.ctx.callee_saved_bytes)
            .map_err(|_| invalid("local area precedes saved registers"))?;
        // 两块区域必须相加：spill 槽从 sp_base = -(frame) - callee_saved 起向上
        // 分配，locals 槽从 rbp - callee_saved 起向下分配；若取 max，较小一方的
        // 槽会写进另一方的区域（stack_addr 多槽 + regalloc spill 并存时互相覆盖，
        // 导致局部变量被垃圾地址覆盖——forge-rustc w2 无限循环即此 bug）。
        // 栈参数区（Windows x64 第 5+ 参数 + shadow space）：调用方在 call
        // 前把超寄存器参数 store 到 [rsp+shadow+off]，帧底之上必须预留该
        // 区域——否则 store 写穿 rsp 之下（无 red zone）→ SEGV。
        let stack_args = self.ctx.max_stack_arg_bytes;
        let align = self.abi_plan.stack.align;
        let spill_align = alloc_result.frame_info.spill_area_align;
        // SP 是 outgoing 区的基址；spill 区单独对齐，填充不可混入 ABI 参数大小。
        let spill_base = bounds.spill_base(stack_args, align, spill_align)?;
        // 最小帧（fp-inside 推导 = fp_push + callee_saved 区）：riscv 的
        // ra/fp 保存槽需帧 ≥ 固定值，否则 emit 模板的 {frame_size_mN} 偏移
        // 为负（写坏 sp 下方）。
        // v23 M5（C6）：读 lowering 前算好的那一份（不再重算）。
        let min_frame = self.ctx.min_frame;
        // sub SP 之前已经消耗外置保存区；最终减栈量依据这一实际余数计算，
        // 不能由保存寄存器个数固定时偶然成立的 frame_padding 常量决定。
        let base = frame_base(
            machine.abi().frame_layout(),
            align,
            self.fixed_saved_registers.depth(),
        )?
        .subtract(self.ctx.callee_saved_bytes as u32);
        let frame_size = FrameRegions {
            locals,
            spills: spill,
            outgoing: spill_base,
            local_prefix,
            minimum: min_frame,
            base,
            external: self.ctx.callee_saved_bytes as u32,
        }
        .finish(bounds)?;
        alloc_result.frame_info.spill_base_offset = spill_base;
        Ok(frame_size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::arm64::TargetMachine as ArmTm;

    /// 固定保存位于 FP 上方；局部区与 spill 的上边界均紧邻 ABI 保存区，
    /// 不再为固定保存重复留下地址宽度大小的空隙。
    #[test]
    fn outside_spill_base_excludes_the_frame_pointer_slot() {
        let tm = crate::arch::x86::TargetMachine::new();
        let reg = forge_abi::builtin::registry().expect("内置注册表");
        let sig = forge_abi::Signature::new(vec![], Some(forge_abi::TyView::int(8, 8)));
        let plan = crate::pipeline::abi_target::plan_for_signature(
            &tm,
            &reg,
            "win64",
            &sig,
            forge_abi::TyView::ptr(8),
        )
        .expect("win64 plan");
        let info = frame_layout_info(&tm, Some(&plan)).unwrap();
        let saved_bytes = plan
            .callee_saved
            .regs
            .iter()
            .map(|reg| i32::from(reg.class.bytes()))
            .sum::<i32>();
        assert_eq!(info.callee_saved_bytes, saved_bytes);
        assert_eq!(info.stack_slot_shift, saved_bytes);
        assert_eq!(info.fixed_saved_registers.bytes(), 8);
    }

    /// S2.3：分配后只保留实际用到的 callee-saved；未用集合不必保存，
    /// 帧坐标仍由整张表给出（序言补差额）。
    #[test]
    fn used_saved_registers_keep_only_the_selected_subset() {
        let tm = crate::arch::x86::TargetMachine::new();
        let reg = forge_abi::builtin::registry().expect("内置注册表");
        let sig = forge_abi::Signature::new(vec![], Some(forge_abi::TyView::int(8, 8)));
        let plan = crate::pipeline::abi_target::plan_for_signature(
            &tm,
            &reg,
            "win64",
            &sig,
            forge_abi::TyView::ptr(8),
        )
        .expect("win64 plan");
        let full = frame_layout_info(&tm, Some(&plan)).unwrap();
        let topology = tm.reg_info().register_topology();
        let depth = full.fixed_saved_registers.depth();

        let empty = saved_registers_for_used(&tm, &plan, depth, &topology, |_| false).unwrap();
        assert!(empty.slots().is_empty());
        assert_eq!(empty.bytes(), 0);

        let first = plan.callee_saved.regs[0].preg();
        let one =
            saved_registers_for_used(&tm, &plan, depth, &topology, |reg| reg == first).unwrap();
        assert_eq!(one.slots().len(), 1);
        assert_eq!(one.slots()[0].reg, first);
        assert_eq!(one.bytes(), u32::from(first.class.bytes()));
        assert!(one.bytes() < full.saved_registers.bytes());
    }

    /// **fp-inside**（arm64）不需要扣：保存区在帧内顶部，`callee_saved_bytes = 0`。
    #[test]
    fn inside_spill_base_is_zero() {
        let tm = ArmTm::new();
        let reg = forge_abi::builtin::registry().expect("内置注册表");
        let sig = forge_abi::Signature::new(
            vec![],
            Some(forge_abi::TyView::float(
                forge_ir::ir::types::FloatFmt::F64,
                8,
                8,
            )),
        );
        let plan = crate::pipeline::abi_target::plan_for_signature(
            &tm,
            &reg,
            "aapcs64",
            &sig,
            forge_abi::TyView::ptr(8),
        )
        .expect("aapcs64 plan");
        let info = frame_layout_info(&tm, Some(&plan)).unwrap();
        assert_eq!(info.callee_saved_bytes, 0);
    }

    #[test]
    fn inside_budget_uses_exact_width_and_padding_from_shared_slots() {
        let tm = ArmTm::new();
        let mut plan = crate::pipeline::abi_target::plan_for_signature(
            &tm,
            &forge_abi::builtin::registry().unwrap(),
            "aapcs64",
            &forge_abi::Signature::new(vec![], None),
            forge_abi::TyView::ptr(8),
        )
        .unwrap();
        plan.callee_saved.regs = vec![
            forge_abi::RegRef::new(19, 19, forge_ir::RegClass::GPR(64), "X19"),
            forge_abi::RegRef::new(40, 8, forge_ir::RegClass::FPR(128), "Q8"),
            forge_abi::RegRef::new(41, 9, forge_ir::RegClass::FPR(64), "V9"),
        ];
        let info = frame_layout_info(&tm, Some(&plan)).unwrap();
        assert_eq!(
            info.saved_registers
                .slots()
                .iter()
                .map(|s| s.depth)
                .collect::<Vec<_>>(),
            [24, 48, 56]
        );
        assert_eq!(info.saved_registers.bytes(), 40);
        assert_eq!(info.min_frame, 56);
        assert_eq!(info.stack_slot_shift, 56);
    }

    /// **FPR callee-saved 进得了帧**（v20 A6 激活的守卫）：AAPCS64 的表是
    /// X19-X28（10）+ V8-V15（8）= 18 条，而谱里声明的 `[machine].callee_saved_gpr`
    /// 只有 10 条——帧顶槽位公式要求帧装得下**整张表**，所以 fp-inside 的
    /// `min_frame` 必须按 **plan** 数（16 的 fp/lr 保存区 + 18×8 = 160），
    /// 否则多保存的 8 个 FPR 会写到帧外。
    #[test]
    fn arm64_fp_inside_frame_counts_the_plan_callee_saved_table() {
        let tm = ArmTm::new();
        let reg = forge_abi::builtin::registry().expect("内置注册表");
        let sig = forge_abi::Signature::new(
            vec![],
            Some(forge_abi::TyView::float(
                forge_ir::ir::types::FloatFmt::F64,
                8,
                8,
            )),
        );
        let plan = crate::pipeline::abi_target::plan_for_signature(
            &tm,
            &reg,
            "aapcs64",
            &sig,
            forge_abi::TyView::ptr(8),
        )
        .expect("aapcs64 plan");
        let cl = plan.clone();

        let gpr = cl
            .callee_saved
            .regs
            .iter()
            .filter(|r| !r.class.is_fp())
            .count();
        let fpr = cl
            .callee_saved
            .regs
            .iter()
            .filter(|r| r.class.is_fp())
            .count();
        assert_eq!(gpr, 10, "AAPCS64 的 GPR callee-saved = X19-X28");
        assert_eq!(fpr, 8, "AAPCS64 的 FPR callee-saved = V8-V15");

        let with_plan = frame_layout_info(&tm, Some(&cl)).unwrap();
        assert_eq!(
            with_plan.min_frame,
            16 + 18 * 8,
            "fp-inside 的最小帧 = fp/lr 保存区 + plan 整张表"
        );
        // fp-inside 下 spill 寻址不依赖 cs 字节数 ⇒ 这条切换不影响 sp_base。
        assert_eq!(with_plan.callee_saved_bytes, 0);
        // **无 plan ⇒ 明确报错**（A6 收口）：不再退回"零/谱表数"这种会少算帧字节的缺省。
        assert!(
            frame_layout_info(&tm, None).is_err(),
            "无 plan 时帧布局必须 fail-closed，而不是按零算"
        );
    }
}

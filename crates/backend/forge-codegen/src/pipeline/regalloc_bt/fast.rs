//! O0 专用极速寄存器分配路径（FastAlloc，Phase 1）。
//!
//! 借鉴 Cranelift `fastalloc` / LLVM `RegAllocFast` 思路：
//! 在 `OptLevel::None` 下跳过 Ion 全局 clobber/bundle/循环权重预分析与
//! `release_gpr_scratch` 多次试分配，以最小编译开销完成安全、正确的线性分配，
//! 同时完全遵守物理拓扑、`entry_arg_srcs`、`clobber_map` 与 `SpillEdit` 契约。

use super::spill::build_spill_edits;
use super::state::BtState;
use crate::IrError;
use crate::machine::inst::MachineInst;
use crate::machine::lowering::OperandBind;
use crate::pipeline::alloc_config::RegAllocConfig;
use crate::pipeline::alloc_result::AllocResult;
use crate::pipeline::liverange;
use forge_ir::RegClobber;
use smallvec::SmallVec;

/// O0 极速线性分配入口。
pub(super) fn allocate_fast<I: MachineInst>(
    func_name: &str,
    vcode: &crate::VCode<I>,
    config: &RegAllocConfig,
    inst_ops: &[SmallVec<[OperandBind; 2]>],
    clobber_map: &[Vec<RegClobber>],
) -> Result<AllocResult, IrError> {
    let intervals = liverange::compute_live_intervals(
        vcode,
        inst_ops,
        &config.param_xregs,
        func_name,
        &config.diagnostics,
    );
    let mut state = BtState::new(config, intervals);
    state.ion = Some(super::ion::IonContext::build_fast(
        vcode,
        inst_ops,
        clobber_map,
        &state.intervals,
    ));
    state.preallocate_params(func_name)?;

    let mut global_inst = 0usize;
    for (block_idx, block) in vcode.blocks().enumerate() {
        state.process_block(
            block_idx as u32,
            block,
            inst_ops,
            clobber_map,
            &mut global_inst,
        )?;
    }

    // 仅在显式开启 VerifyRegisters::On 时跑 O(N²) 重叠校验，O0 默认跳过以最大化吞吐。
    if config.diagnostics.options().verify_registers() == crate::VerifyLevel::On {
        super::verify::verify_no_overlap(
            &state.assignments,
            &state.spill_slots,
            &state.intervals,
            &config.diagnostics,
            &config.topology,
        )?;
    }
    let mut result = state.build_result()?;
    result.edits = build_spill_edits(
        vcode,
        inst_ops,
        &result.assignments,
        &result.spill_slots,
        config,
    )?;
    Ok(result)
}

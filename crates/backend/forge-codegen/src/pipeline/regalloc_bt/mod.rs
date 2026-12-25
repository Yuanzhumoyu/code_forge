//! Backtracking 寄存器分配器。
//!
//! 受 regalloc2 (Cranelift) 和 IonMonkey 启发，
//! 使用 Belady's MIN 启发式进行溢出决策，原生支持固定寄存器约束。
//!
//! ## 算法概要
//!
//! 1. 计算 LiveInterval（带 holes）
//! 2. 按块顺序处理指令：
//!    - 释放已死亡 XReg 的寄存器
//!    - 为 use 操作数确保 XReg 在寄存器中（必要时 reload）
//!    - 为 def 操作数分配寄存器（必要时驱逐）
//!    - 处理固定寄存器约束和 reuse 约束
//! 3. 生成 AllocResult
//!
//! ## 溢出选择
//!
//! 空闲选择与驱逐都从后端声明的候选出发，并按物理拓扑避开保留资源。
//! 候选影响多个子视图时须同时溢出所有占用者，按其中最近的下一次使用评分；
//! 当前指令的输入和输出不参与驱逐。没有候选的 def 写入溢出槽，use 则返回错误。
//! 最终拥有溢出槽的值统一由 def 写槽、use 重装，驱逐点不把陈旧寄存器副本写回。

use self::spill::build_spill_edits;
use crate::IrError;
use crate::machine::inst::MachineInst;
use crate::pipeline::alloc_config::RegAllocConfig;
use crate::pipeline::alloc_result::AllocResult;
use crate::pipeline::liverange;

// ============================================================
// Backtracking Allocator
// ============================================================

/// Backtracking 寄存器分配器。
pub struct BacktrackingAllocator;

impl BacktrackingAllocator {
    pub fn new() -> Self {
        Self
    }

    /// 执行寄存器分配。
    pub fn allocate<I: MachineInst>(
        &self,
        vcode: &crate::VCode<I>,
        config: &RegAllocConfig,
        inst_ops: &[smallvec::SmallVec<[crate::machine::lowering::OperandBind; 2]>],
        clobber_map: &[Vec<forge_ir::RegClobber>],
    ) -> Result<AllocResult, IrError> {
        self.allocate_named("", vcode, config, inst_ops, clobber_map)
    }

    /// 同 [`Self::allocate`]，但带**函数名**——只服务诊断
    /// （`FORGE_DUMP_ALLOC` 的分段标题与过滤）。名字不参与任何分配决策。
    ///
    /// 分配器可跨函数共享；名字来自调用参数，诊断来自 config 的函数快照，
    /// 两者不写入分配器本身，也不读取进程默认配置。
    pub fn allocate_named<I: MachineInst>(
        &self,
        func_name: &str,
        vcode: &crate::VCode<I>,
        config: &RegAllocConfig,
        inst_ops: &[smallvec::SmallVec<[crate::machine::lowering::OperandBind; 2]>],
        clobber_map: &[Vec<forge_ir::RegClobber>],
    ) -> Result<AllocResult, IrError> {
        let timing = config.diagnostics.enabled(crate::Trace::Timing);
        let t_validate = std::time::Instant::now();
        // 1. 计算 LiveInterval（XReg → 微指令字段映射驱动）
        contract::validate(vcode, config, clobber_map)?;
        let d_validate = t_validate.elapsed();
        if config.fast_mode {
            return fast::allocate_fast(func_name, vcode, config, inst_ops, clobber_map);
        }
        let t_live = std::time::Instant::now();
        let intervals = liverange::compute_live_intervals(
            vcode,
            inst_ops,
            &config.param_xregs,
            func_name,
            &config.diagnostics,
        );
        let d_live = t_live.elapsed();

        // 2. 构建 Ion 预分析与分配状态
        let t_pre = std::time::Instant::now();
        let mut state = BtState::new(config, intervals);
        state.ion = Some(ion::IonContext::build(
            vcode,
            inst_ops,
            clobber_map,
            &state.intervals,
        ));
        state.preallocate_params(func_name)?;

        let d_pre = t_pre.elapsed();
        let t_proc = std::time::Instant::now();
        // 4. 逐块处理（按 inst_ops 分配 XReg）
        let mut global_inst = 0usize;
        for (block_idx, block) in vcode.blocks().enumerate() {
            let block_u32 = block_idx as u32;
            state.process_block(block_u32, block, inst_ops, clobber_map, &mut global_inst)?;
        }
        let d_proc = t_proc.elapsed();

        // 5. 构建 AllocResult，并补上**逐指令溢出编辑**（决策在分配器里做）
        //
        // 自检（最坏 O(区间数²)，由请求 verify_registers 策略决定）：
        // **同一物理寄存器上不得出现重叠的活区间**。分配器一旦把两个同时活着的值分到
        // 同一寄存器，机器码就会出现"store 的地址寄存器 == 上一条 load 的目标"这类形态
        // （v27 M6 实测：LICM 外提 `StackAddr` 触发），结果只有错值/AV 两种。
        // 有 spill 槽的 vreg 不参与（它没有物理寄存器）。
        // 仅 Auto 按构建模式取默认值，显式 On/Off 均不受 debug_assertions 门控。
        if config.diagnostics.options().verify_registers().enabled() {
            verify::verify_no_overlap(
                &state.assignments,
                &state.spill_slots,
                &state.intervals,
                &config.diagnostics,
                &config.topology,
            )?;
        }
        // 取证视图服从请求的统一函数过滤器。
        if config.diagnostics.enabled(crate::Trace::AllocDump) {
            dump::dump_alloc(func_name, vcode, inst_ops, &state);
        }
        let t_result = std::time::Instant::now();
        let mut result = state.build_result()?;
        result.edits = build_spill_edits(
            vcode,
            inst_ops,
            &result.assignments,
            &result.spill_slots,
            config,
        )?;
        let d_result = t_result.elapsed();
        if timing {
            crate::pipeline::profile::Profile::summarize_stages(
                "regalloc-split",
                func_name,
                &[
                    ("validate", d_validate),
                    ("liveness", d_live),
                    ("prealloc", d_pre),
                    ("process", d_proc),
                    ("result", d_result),
                ],
            );
        }
        Ok(result)
    }
}

impl Default for BacktrackingAllocator {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================
// 测试
// ============================================================

mod contract;
mod dense;
mod dump;
mod fast;
mod freepool;
mod ion;
mod reload;
mod reserve;
mod spill;
mod state;
mod verify;

use state::BtState;

#[cfg(test)]
mod clobber_map_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod topology_tests;

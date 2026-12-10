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
        let t_live = std::time::Instant::now();
        let intervals = liverange::compute_live_intervals(
            vcode,
            inst_ops,
            &config.param_xregs,
            func_name,
            &config.diagnostics,
        );
        let d_live = t_live.elapsed();

        // 2. 构建状态
        let t_pre = std::time::Instant::now();
        let mut state = BtState::new(config, intervals);

        // 3. 预分配前 param_reg_count 个参数 XReg，确保它们在函数入口处有
        // 不同的寄存器。序言 (gen_move_args) 在函数体执行之前批量复制 ABI
        // 参数寄存器 → 参数 XReg。如果两个参数共享同一物理寄存器，第二个
        // MOV 会覆盖第一个参数的值。通过在此处（早于任何指令处理）分配
        // 这些参数，分配器将它们视为在 ProgPoint(0,0) 同时活跃，从而分配
        // 不同寄存器。
        // 注意：dead 参数（函数体无 use 的 XReg）区间为 [0,0]，与活参数的重叠
        // 判定（end > start）不成立，会被复用活参数的寄存器——但 @move_args
        // 的收参 mov 实际写入该寄存器，在活参数 store 前覆盖其值（混合参数
        // 场景：f(i32, f64) 的 b 覆盖 a → a=0）。因此 dead 参数不预分配，
        // gen_move_args 依 assignments 跳过其收参 mov。
        // 栈参数（下标 ≥ param_reg_count，Windows x64 第 5+）不预分配寄存器：
        // 直接 spill 到栈槽（gen_move_args 从 ABI 栈槽 load 到 spill 槽），
        // 避免参数占满寄存器 → 函数体无寄存器可驱逐（grow_impl_runtime
        // 7 参数 regalloc 失败）。AllocResult.spill_slot 可查其槽偏移。
        for (pi, &vreg) in config.param_xregs.iter().enumerate() {
            if pi >= config.param_reg_count {
                // 栈参数：强制 spill（分配槽 + 不占寄存器）
                if !state.spill_slots.contains_key(&vreg) {
                    state.spill_vreg(vreg)?;
                }
                continue;
            }
            if !state.assignments.contains_key(&vreg) {
                let live = state.intervals.get(&vreg);
                let is_dead = live
                    .map(|iv| iv.uses.is_empty() && iv.defs.is_empty())
                    .unwrap_or(false);
                if is_dead {
                    continue;
                }
                let class = state.vreg_class(vreg);
                // **形参 home 回避入口实参寄存器**（2026-11-01）：收参是
                // `mov home, abi_src` 一串直线 mov，home 是运行期值，生成期排不出
                // 安全顺序；把入口实参寄存器当约束就消除了顺序依赖。
                // 回避不开（池里只剩这些号）⇒ **这个形参直接走 spill**：它的槽是权威
                // 副本，入口写槽由 `move_args` 的 spilled-slot 初始化负责（M1）；
                // 绝不能退回"随便挑一个号"——那正好会踩掉后面形参还没收的源寄存器。
                //
                // 整张入口源表交给拓扑判断，类别和编码号都不决定共享存储关系。
                let preg = match state.pop_free_avoiding(class, &config.entry_arg_srcs) {
                    Some(p) => {
                        state.assignments.insert(vreg, p);
                        state.set_reg_owner(p, vreg);
                        p
                    }
                    None => {
                        // **可见性**（2026-11-01）：这是"正确但慢"的取舍——形参数
                        // ≥ 可分配寄存器数时形参一律溢出。事件化而不是报错：它不是
                        // 能力缺口，但用户应该能看见"我的函数为什么全是 ld/st"。
                        crate::pipeline::events::emit(
                            "PARAM-SPILLED",
                            config.diagnostics.options(),
                            &[
                                ("fn", crate::pipeline::events::Field::Str(func_name)),
                                ("param", crate::pipeline::events::Field::Usize(pi)),
                                (
                                    "reason",
                                    crate::pipeline::events::Field::Str("entry-src-reserved"),
                                ),
                            ],
                        );
                        state.spill_vreg(vreg)?;
                        continue;
                    }
                };
                state.active.insert(vreg, preg); // 将预分配的参数 XReg 添加到 active 列表中
                state.peak_active = state.peak_active.max(state.active.len());
                if config.diagnostics.enabled(crate::Trace::RegAlloc) {
                    eprintln!("[pre] v{} class={class:?} -> {preg:?}", vreg.index());
                }
            }
        }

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
mod freepool;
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

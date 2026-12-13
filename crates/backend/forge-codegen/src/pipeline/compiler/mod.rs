//! CompileSession v20 — staged compilation pipeline.
//!
//! Drives IR → machine code compilation through the TargetMachine component traits.
//! Each stage is a self-contained method; the pipeline is explicit and debuggable.
//!
//! # Pipeline Stages
//!
//! 1. Block Mapping          — IR Block → VBlockId
//! 2. VReg Pre-allocation    — params, phi, block params → VReg
//! 3. Pattern Matching       — detect IR patterns for optimized lowering
//! 4. Instruction Selection  — TargetLowering::lower_inst / lower_terminator
//! 6. Register Allocation    — pluggable allocator
//! 7. Frame Layout           — compute spill slots, alignment, frame size
//! 8. Prologue               — TargetFrameLowering::emit_prologue
//! 9. Instruction Emission   — TargetEncoder + spill/label/fixup handling
//! 10. Epilogue              — TargetFrameLowering::emit_epilogue
//! 11. Fixup Resolution      — CodeSink::finish()

use std::sync::Arc;

use crate::machine::target::TargetMachine;
use crate::pipeline::context::CompileContext;
use crate::pipeline::error::CompileError;
use crate::pipeline::stage::Stage;

use crate::pipeline::events;
use crate::pipeline::regalloc_bt::BacktrackingAllocator;
use crate::pipeline::signature::JitSig;
use crate::{CompiledFunction, IrError};
use forge_ir::*;

mod output;
mod regalloc_trial;

/// **编译会话**——IR → 机器码的唯一编译实现（单函数与整模块两条入口都走它）。
///
/// 单函数：`new`/`for_module` → `compile`（或 `compile_with_alloc`）。
/// 整模块：`for_module` → `compile_module`（见 `pipeline/session.rs` 的 `CompiledModule`）。
pub struct CompileSession<M: TargetMachine> {
    pub(crate) context: Arc<CompileContext<M>>,
    pub(crate) reg_alloc: BacktrackingAllocator,
}

impl<M: TargetMachine> CompileSession<M> {
    /// 公共失败出口：发 `CAPABILITY-GAP`，成功/失败都由这里收口。
    fn compile_checked(
        &self,
        func: &Function,
    ) -> Result<(CompiledFunction, crate::AllocResult, JitSig), CompileError> {
        // **机读出口**（v25 M3）：成功路径的事件在 `compile_stages` 里发
        //（那里才有阶段耗时），这里只负责**失败路径**——缺口 ID 是 CI 最想按类分的字段。
        let r = self.compile_with_alloc_inner(func);
        if let Err(e) = &r {
            let gap = e.gap_id();
            events::emit(
                "CAPABILITY-GAP",
                self.options().diagnostics(),
                &[
                    ("fn", events::Field::Str(func.name.as_ref())),
                    ("gap", events::Field::Str(gap.as_deref().unwrap_or(""))),
                    ("stage", events::Field::Str(e.stage().id())),
                ],
            );
        }
        r
    }

    /// 单函数管线入口：给错误补上**阶段 + 函数**（v30 M1）。
    ///
    /// 阶段标签由 `compile_stages` 随执行推进；出错时停在最后进入的阶段。
    fn compile_with_alloc_inner(
        &self,
        func: &Function,
    ) -> Result<(CompiledFunction, crate::AllocResult, JitSig), CompileError> {
        let mut stage = Stage::Legalize;
        let name = func.name.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // 唯一准入点：单函数、模块任务、擦除入口都经过这里。模块编排不占额度，
            // 防止父任务占满预算后等待子函数；RAII 在错误、取消和展开时归还额度。
            let _permit = self
                .context
                .executor()
                .acquire(self.context.cancellation())?;
            self.compile_stages(func, &mut stage)
        }));
        result
            .unwrap_or_else(|payload| Err(crate::pipeline::executor::panic_error(payload)))
            .map_err(|e| CompileError::at(stage, &name, e))
    }

    fn compile_stages(
        &self,
        func: &Function,
        stage: &mut Stage,
    ) -> Result<(CompiledFunction, crate::AllocResult, JitSig), IrError> {
        // 机器声明与函数是否使用整数无关；在优化前拒绝，不能由常量折叠掩盖缺失能力。
        crate::pipeline::integer_caps::IntegerCaps::for_machine(self.machine())?;
        if let Some(signatures) = self.context.module_sigs() {
            signatures.validate_function_layout(func)?;
        }
        // 即便关闭 Verifier / 优化，也不能让损坏的布局进入不变量查询路径。
        func.types.validate_layouts()?;
        // 在优化删除或合并指令前验证 TLS 契约，错误输入不能靠无用结果逃过校验。
        for (_, instruction) in func.dfg.insts() {
            if instruction.opcode == forge_ir::Opcode::TlsAddr {
                forge_ir::TlsAddress::decode_inst(instruction, &func.dfg)
                    .map_err(|detail| IrError::Semantic(detail.into()))?;
            }
        }
        // 混洗的结果长度、源类型和掩码范围必须在 DCE 之前成立。
        func.validate_vector_shuffles()?;
        // P0-1：IR 级优化管线接入——若启用，克隆函数跑对应 O 级别管线，
        // 用优化后的克隆体继续编译（原 func 不被修改；PassManager 需要
        // &mut Function）。未启用时不克隆（零开销）。
        // 注：**没有**"绕过优化"的旁路入口——要优化就 `with_options(CompileOptions::speed(..))`，
        // 不要就用 `CompileOptions::off()`；请求不读取进程级默认。
        crate::pipeline::call_contract::local(func)?;
        if let Some(signatures) = self.context.module_sigs() {
            crate::pipeline::call_contract::declarations(
                func,
                signatures,
                self.machine().isa_info().name(),
                self.context.abi_registry(),
            )?;
        }
        let mut owned: Function;
        let func: &Function = if let Some(level) = self.options().opt_level() {
            owned = func.clone();
            // 宿主提供了本 CGU 的函数表 ⇒ IPA 内联可用；没有就退回纯函数内管线
            //（`for_level` 在 O2+ 会显式告警表为空，而不是静默 no-op）。
            let pm = match self.context.function_table() {
                Some(table) => forge_opt::PassManager::for_level_with_shared_table(level, table),
                None => forge_opt::PassManager::for_level(level),
            }
            .with_options(self.options().optimizer().clone())?;
            pm.run_on_function(&mut owned)?;
            &owned
        } else {
            if !self.options().optimizer().disabled_passes().is_empty() {
                return Err(IrError::Semantic(
                    "未启用优化管线，不能指定禁用 pass".into(),
                ));
            }
            func
        };

        let diagnostics = crate::pipeline::trace::FunctionDiagnostics::new(
            self.options().diagnostics().clone(),
            func.name.to_string(),
        );
        let mut profile = crate::pipeline::profile::Profile::start();
        self.context.cancellation().check()?;
        let fname = func.name.to_string();
        events::emit(
            "COMPILE-START",
            diagnostics.options(),
            &[("fn", events::Field::Str(&fname))],
        );
        // 前置能力门（v30 M2：值池 / 宽向量 / 异常——只读，fail-closed）。
        crate::pipeline::precheck::run(self.machine(), func)?;
        // 合法化批次编排（v30 M2：外提到 `legalize::schedule`；次序与理由见那里）。
        let crate::pipeline::legalize::schedule::Output {
            func: func_owned,
            abi_slots,
            abi,
            stack_objects,
        } = crate::pipeline::legalize::schedule::run(
            &self.context,
            func,
            self.context.module_sigs().cloned(),
            self.options().verify().enabled(),
            &diagnostics,
        )?;
        // Stage 4+ 读取的 Function：有改写（pattern/聚合展开）时用副本。
        let func_ref: &Function = func_owned.as_ref().unwrap_or(func);
        crate::pipeline::precheck::lowered(self.machine(), func_ref)?;
        *stage = Stage::ISel;
        self.context.cancellation().check()?;
        let original_entry = abi.original_entry.clone();
        let mut state = CompileState::new(
            &self.context,
            func_ref,
            self.context.module_sigs().cloned(),
            abi_slots,
            abi,
            diagnostics.clone(),
        )?;
        // 已知局部区与显式传出区先经过同一整帧检查。分配器尚未添加 spill，
        // 这里是下限检查；最终 Stage 7 仍检查包含 spill 和调用区的完整结果。
        *stage = Stage::Frame;
        state.prepare_local_frame(func_ref)?;
        state.calculate_frame_size(&mut crate::AllocResult::new(), self.machine())?;
        *stage = Stage::ISel;
        // 捕获入口实际计划，保留声明属性的分类结果；不能仅凭类型投影重建 ABI。
        let jit_sig = JitSig::from_store(
            func,
            state
                .ctx
                .type_store
                .as_deref()
                .expect("lowering type snapshot"),
            &self.context,
            original_entry.unwrap_or_else(|| state.abi_plan.clone()),
            state.abi_plan.clone(),
        )?;
        // Stage 1: Block mapping
        state.create_blocks(func_ref);
        profile.mark("blocks");

        // Stage 2: VReg pre-allocation
        state.alloc_params(func_ref);
        state.pre_allocate_block_param_xregs(func_ref);
        state.pre_allocate_phi_vregs(func_ref);
        profile.mark("vreg");

        // Stage 4: Instruction selection
        state.lower_all_blocks(func_ref, self.machine().lowering().as_ref())?;
        profile.mark("lower");

        // 打印本次发射实际消费的调用计划，配置来自请求诊断快照。
        if diagnostics.enabled(crate::Trace::Abi) {
            eprintln!("[abi] === fn: {}", func_ref.name);
            for line in state.abi_plan.to_text().lines() {
                eprintln!("[abi] {line}");
            }
        }

        if diagnostics.enabled(crate::Trace::VCode) {
            eprintln!("[vcode] === fn: {}", func_ref.name);
            for (bi, block) in state.vcode.blocks().enumerate() {
                eprintln!("[vcode] block {bi}: {:?}", block.ir_block);
                for inst in &block.instructions {
                    eprintln!("[vcode]   {:?}", inst);
                }
            }
        }

        // Stage 5 (peep): 纯值死定义消除（ISA 无关，**仅优化档**）。lowering 只为模板
        // 实际引用的操作数登记读取；被当作立即数消费的 Iconst 物化（movabs）等因此
        // 无人读。和 IR 优化管线同档：`opt_level = None`（O0/不优化）保留整条计算链，
        // 调试形态与指令选择测试依赖"实际发射的链"不被删。
        let dead_defs = if self.options().opt_level().is_some() {
            state.eliminate_dead_pure_defs()
        } else {
            0
        };
        if dead_defs > 0 && diagnostics.enabled(crate::Trace::VCode) {
            eprintln!("[peep] 删除 {dead_defs} 条无人读的纯值定义");
        }
        profile.mark("peep");

        // Stage 6: Register allocation
        *stage = Stage::RegAlloc;
        self.context.cancellation().check()?;
        let mut alloc_result = state.run_regalloc(&self.reg_alloc, self.machine())?;
        profile.mark("regalloc");
        // **溢出决策事件化**（v27 M6-87，P4）：逐值报出"谁被溢出、落在哪个槽"。
        // 只是可见性：`emit` 未设置出口环境变量时零开销（见 `pipeline::events` 契约）。
        for (vreg_idx, slot) in alloc_result.spill_slots.iter().enumerate() {
            if let Some(slot) = slot {
                events::emit(
                    "SPILL-VALUE",
                    diagnostics.options(),
                    &[
                        ("fn", events::Field::Str(&fname)),
                        ("vreg", events::Field::Usize(vreg_idx)),
                        ("offset", events::Field::I64(i64::from(slot.offset))),
                        ("size", events::Field::U64(u64::from(slot.size))),
                    ],
                );
            }
        }
        // **逐指令溢出编辑事件化**（v27 M6-90，P4）：`SPILL-VALUE` 只说"谁溢出到哪"，
        // 这里补上"在哪条指令前后搬、搬到哪个 scratch"——排查错值的顺序从此可机读
        // （reload → bind → store 与发射侧的分段顺序一一对应）。
        for (inst_idx, edits) in alloc_result.edits.iter().enumerate() {
            for e in edits {
                let (kind, offset, scratch, width) = match e {
                    crate::alloc_result::SpillEdit::Reload {
                        slot,
                        scratch,
                        width,
                        ..
                    } => ("reload", i64::from(slot.offset), scratch, *width),
                    crate::alloc_result::SpillEdit::Bind { scratch, .. } => {
                        ("bind", 0, scratch, 0u16)
                    }
                    crate::alloc_result::SpillEdit::Store {
                        slot,
                        scratch,
                        width,
                        ..
                    } => ("store", i64::from(slot.offset), scratch, *width),
                };
                events::emit(
                    "SPILL-EDIT",
                    diagnostics.options(),
                    &[
                        ("fn", events::Field::Str(&fname)),
                        ("inst", events::Field::Usize(inst_idx)),
                        ("kind", events::Field::Str(kind)),
                        ("offset", events::Field::I64(offset)),
                        ("scratch", events::Field::U64(u64::from(scratch.num))),
                        ("width", events::Field::Usize(usize::from(width))),
                    ],
                );
            }
        }
        events::emit(
            "ALLOC-SUMMARY",
            diagnostics.options(),
            &[
                ("fn", events::Field::Str(&fname)),
                (
                    "assigned",
                    events::Field::Usize(
                        alloc_result
                            .assignments
                            .iter()
                            .filter(|a| a.is_some())
                            .count(),
                    ),
                ),
                (
                    "spills",
                    events::Field::Usize(
                        alloc_result
                            .spill_slots
                            .iter()
                            .filter(|s| s.is_some())
                            .count(),
                    ),
                ),
                (
                    "edits",
                    events::Field::Usize(alloc_result.edits.iter().map(|e| e.len()).sum()),
                ),
                ("peak_live", events::Field::Usize(alloc_result.peak_live)),
            ],
        );
        // Stage 7: Frame layout
        *stage = Stage::Frame;
        let frame_size = state.calculate_frame_size(&mut alloc_result, self.machine())?;
        profile.mark("frame");

        // Stage 8-11: Emission
        *stage = Stage::Emit;
        self.context.cancellation().check()?;
        let mut result = state.emit_code(
            func_ref,
            &alloc_result,
            frame_size,
            self.machine(),
            self.context.reloc_patcher(),
            jit_sig.target.clone(),
        )?;
        // 所有槽分配和平移已经完成，输出与机器取址使用同一张表。
        // 原始 Alloca 在合法化中变成 Copy，不能把新建 raw 的编号当作源对象身份。
        for slot in stack_objects {
            let offset = *state
                .alloca_offsets
                .get(slot.raw)
                .ok_or_else(|| IrError::Internal("missing allocated stack object".into()))?;
            let offset = i32::try_from(offset - i64::from(state.ctx.stack_slot_shift))
                .map_err(|_| IrError::Internal("stack object offset overflow".into()))?;
            result
                .stack_objects
                .push(forge_isa_runtime::StackObjectLocation {
                    id: slot.object.index(),
                    offset,
                    align: slot.align,
                });
        }
        profile.mark("emit");
        self.context.cancellation().check()?;
        // 仅发射成功且未取消才发布成功事件，失败统一由 compile_checked 报告。
        // 时间单位统一微秒（`as_micros()`），避免不同平台的 Debug 格式混进 JSON。
        let code_bytes = result.code.len();
        let relocs = result.relocations.len();
        events::emit(
            "COMPILE-DONE",
            diagnostics.options(),
            &[
                ("fn", events::Field::Str(&fname)),
                (
                    "total_us",
                    events::Field::U64(profile.total().as_micros() as u64),
                ),
                (
                    "blocks_us",
                    events::Field::U64(profile.get("blocks").as_micros() as u64),
                ),
                (
                    "vreg_us",
                    events::Field::U64(profile.get("vreg").as_micros() as u64),
                ),
                (
                    "lower_us",
                    events::Field::U64(profile.get("lower").as_micros() as u64),
                ),
                (
                    "peep_us",
                    events::Field::U64(profile.get("peep").as_micros() as u64),
                ),
                (
                    "regalloc_us",
                    events::Field::U64(profile.get("regalloc").as_micros() as u64),
                ),
                (
                    "frame_us",
                    events::Field::U64(profile.get("frame").as_micros() as u64),
                ),
                (
                    "emit_us",
                    events::Field::U64(profile.get("emit").as_micros() as u64),
                ),
                ("code_bytes", events::Field::Usize(code_bytes)),
            ],
        );
        events::emit(
            "EMIT-SUMMARY",
            diagnostics.options(),
            &[
                ("fn", events::Field::Str(&fname)),
                ("code_bytes", events::Field::Usize(code_bytes)),
                ("relocs", events::Field::Usize(relocs)),
            ],
        );
        // v26 M4：原名 `CF_CODEGEN_TIMING`——它属于**第三个命名族**、绕过了观测开关台账
        // （M1 的守卫只认 `FORGE_TRACE_*`，所以它一直没被发现）。改名并登记进 `KNOBS`。
        if diagnostics.enabled(crate::Trace::Timing) {
            // 逐次打印会把写盘时间混进后续编译/基准；改为线程内累计、每 1000 次打印平均值。
            profile.summarize_if_due(func_ref.name.as_ref());
        }
        if diagnostics.enabled(crate::Trace::FunctionSize) {
            eprintln!("[codegen] fn={} code_bytes={code_bytes}", func_ref.name);
        }
        if diagnostics.enabled(crate::Trace::CodeHex) {
            let hex: String = result
                .code
                .iter()
                .take(64)
                .map(|b| format!("{b:02x}"))
                .collect();
            eprintln!("[codegen] fn={} head={hex}", func_ref.name);
        }
        Ok((result, alloc_result, jit_sig))
    }
}

// ============================================================
// CompileState — mutable pipeline state
// ============================================================

mod state;

pub(crate) use state::CompileState;

#[cfg(test)]
mod alloc_integration_tests;

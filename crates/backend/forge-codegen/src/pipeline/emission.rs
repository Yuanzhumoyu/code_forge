//! Stages 8-11 of the compilation pipeline: prologue, instruction emission,
//! epilogue and fixup resolution.
//!
//! Emits the machine-code stream through the TargetEncoder, handling
//! spills (via TargetFrameLowering), labels and relocations.

use crate::machine::encoder::TargetEncoder;
use crate::machine::target::TargetMachine;
use crate::pipeline::alloc_result::SpillEdit;
use crate::pipeline::compiler::CompileState;
use crate::pipeline::vcode::VCodeBlock;
use crate::{AllocResult, CodeSink, CompiledFunction};
use forge_ir::*;

// 布局结果立即移交调用者；不为缩小临时枚举增加每函数的堆分配。
#[allow(clippy::large_enum_variant)]
enum Emission {
    Complete(CompiledFunction),
    Relax(std::collections::BTreeSet<usize>),
}

struct EmissionLayout<'a> {
    target: std::sync::Arc<crate::TargetSpec>,
    selected: &'a std::collections::BTreeSet<usize>,
}

/// 指令地址步长可以是 3/13 等非二次幂，取 max 或向上取二次幂都可能破坏边界。
/// 发射产物保留最小公倍数；宿主指针大小、模块包装和对象格式不参与计算。
fn function_alignment<M: TargetMachine>(machine: &M) -> Result<u32, IrError> {
    let code = machine.isa_info().code_alignment();
    let function = machine.frame_lowering().function_alignment();
    if code == 0 || function == 0 {
        return Err(IrError::Semantic(
            "backend code/function alignment must be nonzero".into(),
        ));
    }
    let (mut a, mut b) = (code, function);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    (code / a)
        .checked_mul(function)
        .ok_or_else(|| IrError::Semantic("backend function alignment overflow".into()))
}

/// 识别热循环块：CFG 回边对应的**自然循环**。
///
/// 回边用 DFS 着色找（可规约 CFG 上"指向灰色祖先"的边；结构化控制流都落在这里）。
/// 对每条回边 `tail → head`，自然循环 = `{head} ∪ {从 tail 反向可达、且不经过 head
/// 的块}`；多个循环取并集。顺序由 `layout.block_order` 与 `block_successors` 决定，
/// 因此**确定**。不可规约的残余边保守地不识别（只是少对齐一个块，不影响语义）。
///
/// 对齐**整个循环体**而不只是头：实测仅对齐头时，循环体块被前序代码的收缩推过
/// 64B 边界（fetch 行数 +1）就会回归；热循环的整体足迹对齐后对上游布局摆动不敏感。
fn hot_loop_blocks(func: &Function) -> std::collections::HashSet<Block> {
    use forge_ir::entity::map::SecondaryMap;
    use std::collections::HashSet;
    let mut preds: SecondaryMap<Block, Vec<Block>> = SecondaryMap::new();
    for &u in &func.layout.block_order {
        for v in func.dfg.block_successors(u) {
            preds.get_mut_or_default(v).push(u);
        }
    }
    let mut back_edges: Vec<(Block, Block)> = Vec::new(); // (tail, head)
    let mut state: SecondaryMap<Block, u8> = SecondaryMap::new(); // 0/缺省=白 1=灰 2=黑
    for &root in &func.layout.block_order {
        if state.get(root).copied().unwrap_or(0) != 0 {
            continue;
        }
        state.insert(root, 1);
        let mut stack: Vec<(Block, usize)> = vec![(root, 0)];
        while let Some((u, ci)) = stack.pop() {
            let succs = func.dfg.block_successors(u);
            if ci < succs.len() {
                let v = succs[ci];
                stack.push((u, ci + 1));
                match state.get(v).copied().unwrap_or(0) {
                    0 => {
                        state.insert(v, 1);
                        stack.push((v, 0));
                    }
                    // 灰色 = 当前 DFS 栈上的祖先 ⇒ 回边；其目标就是循环头。
                    1 => {
                        back_edges.push((u, v));
                    }
                    _ => {}
                }
            } else {
                state.insert(u, 2);
            }
        }
    }
    let mut hot = HashSet::new();
    for (tail, head) in back_edges {
        hot.insert(head);
        let mut seen: HashSet<Block> = HashSet::new();
        let mut work = vec![tail];
        while let Some(n) = work.pop() {
            if n == head || !seen.insert(n) {
                continue;
            }
            hot.insert(n);
            if let Some(ps) = preds.get(n) {
                work.extend(ps.iter().copied());
            }
        }
    }
    hot
}

/// 在 `sink` 当前位置按 `fill` 重复填充到 `align` 的整数倍，消耗共享预算。
///
/// `fill` 是本 ISA 的 NOP 编码字节（对齐块前的填充可能被顺序落下执行，不能填
/// 非法字节）。配置非法（长度不整除）时在 `align` 字节内停止，保证**有界**。
fn pad_to_alignment(sink: &mut CodeSink, align: u32, fill: &[u8], budget: &mut u32) {
    if align <= 1 || fill.is_empty() {
        return;
    }
    let align = align as usize;
    let mut emitted = 0usize;
    while !sink.offset().is_multiple_of(align) {
        if emitted + fill.len() > align || fill.len() as u32 > *budget {
            break;
        }
        sink.put_bytes(fill);
        *budget -= fill.len() as u32;
        emitted += fill.len();
    }
}

impl<I: crate::machine::inst::MachineInst + 'static> CompileState<I> {
    // ── Stage 8-11: Emission ──

    pub(crate) fn emit_code<M2: TargetMachine<Inst = I>>(
        &mut self,
        _func: &Function,
        alloc_result: &AllocResult,
        frame_size: u32,
        machine: &M2,
        reloc_patcher: Option<&std::sync::Arc<dyn crate::RelocPatcher>>,
        target: std::sync::Arc<crate::TargetSpec>,
    ) -> Result<CompiledFunction, IrError> {
        // 如 LLVM BranchRelaxation，按完整布局单调扩展超距分支。分配与溢出编辑
        // 保持不变；每轮重发字节、源码行和 CFI，避免事后插字节造成调试 PC 漂移。
        let mut selected = std::collections::BTreeSet::new();
        loop {
            match self.emit_code_layout(
                _func,
                alloc_result,
                frame_size,
                machine,
                reloc_patcher,
                EmissionLayout {
                    target: target.clone(),
                    selected: &selected,
                },
            )? {
                Emission::Complete(result) => return Ok(result),
                Emission::Relax(next) => selected = next,
            }
        }
    }

    fn emit_code_layout<M2: TargetMachine<Inst = I>>(
        &mut self,
        _func: &Function,
        alloc_result: &AllocResult,
        frame_size: u32,
        machine: &M2,
        reloc_patcher: Option<&std::sync::Arc<dyn crate::RelocPatcher>>,
        layout: EmissionLayout<'_>,
    ) -> Result<Emission, IrError> {
        let EmissionLayout { target, selected } = layout;
        let mut sink = CodeSink::with_target_features(
            machine.isa_info().endianness(),
            self.ctx.target_features.clone(),
        );
        sink.set_label_relaxations(selected.clone());
        sink.set_address_symbols(self.ctx.address_symbols().to_vec().into())?;
        if let Some(patcher) = reloc_patcher {
            sink.set_patcher(patcher.clone());
        }
        let frame_lowering = machine.frame_lowering();
        let encoder = machine.encoder();
        // 检查最终 VCode，覆盖普通 lowering、模式匹配及内联汇编入口。
        // 与可选 Verifier 无关：缺少 CPU 特性不能交付不可执行的机器码。
        // 先检查 VCode，使手写编码器同样受请求约束；帧与直接编码在真正发射时
        // 向同一个 sink 检查，不能仅扫描此处便假定最终字节全部满足能力要求。
        for block in self.vcode.blocks() {
            for inst in &block.instructions {
                sink.check_instruction(inst)
                    .map_err(|error| IrError::Semantic(error.to_string()))?;
            }
        }
        // FP 下方、sub SP 区域之外的保存字节数，消费整帧布局的同一结果。
        // 帧指针自身的保存槽不在这一范围内。
        let callee_saved_bytes = self.ctx.callee_saved_bytes;

        // **v21 W9（选项 A）：序言按 plan 的整张表推** ⇒ 运行时保存数 == plan ⇒
        // 帧基准（plan）与运行时值**同源**，不再需要"少推的槽补进帧字节数"的补偿
        //（旧的 `cs_skipped` = 静态表长 − 实际推入数，随两键删除一并消失）。
        let frame_size_emitted = frame_size;

        // **`NO_FRAME`（`#[unsafe(naked)]`）**：不建栈帧、不存 callee-saved、不发序/尾声
        //（函数体里的汇编自带 `ret`）。与栈帧互斥是硬约束——真要了栈槽就是错值路径，
        // 所以这里**明确报错**而不是静默忽略。
        let no_frame = _func.attributes.contains(FunctionAttributes::NO_FRAME);
        if no_frame {
            // 硬约束只有一条：**不许 spill**（spill 槽要在帧里）。`frame_size` 本身不必为 0
            // ——它含 fp 保存槽那 8 字节的记账，而 naked **根本不发序言**，那 8 字节不会存在。
            // 真正的「函数体不许有局部」由 lowering 保证（`LowerCtxt::new` 的 `naked` 形参
            // 不建任何栈槽、入口也不收参），两侧各守一半。
            let spills = alloc_result.frame_info.spill_area_size;
            if spills != 0 {
                return Err(IrError::Internal(format!(
                    "naked 与栈帧互斥：`{}` 标了 NO_FRAME，却需要 {spills} 字节 spill 区 \
                     （naked 函数体不应有局部/spill）",
                    _func.name.as_str()
                )));
            }
        }

        // 诊断：`FORGE_DUMP_VCODE=1` 打印**寄存器分配之后**的机器级代码（每块逐条，
        // 含物理寄存器与 spill 编辑）。IR 语义等价却编出错值时，这是唯一能看到
        // "到底发成了什么"的入口（v27 M6：LICM 仅外提 StackAddr 就改变结果，
        // 而末态 IR 逐行等价 ⇒ 必须对照机器级输出）。
        if self.diagnostics.enabled(crate::Trace::EmittedVCode) {
            eprintln!(
                "[vcode] === {}（frame_size={frame_size}, callee_saved={}, stack_args={}）===",
                _func.name.as_str(),
                self.ctx.callee_saved_bytes,
                self.ctx.max_stack_arg_bytes
            );
            let mut gi = 0usize;
            for vb in self.vcode.blocks() {
                eprintln!(
                    "[vcode] block {:?} (ir {:?}, ret={})",
                    vb.id, vb.ir_block, vb.is_return_block
                );
                for inst in &vb.instructions {
                    // **绑定表**（旁表）才是分配器看到的真实操作数：字段里放的是占位
                    // 物理寄存器，`inst_ops[gi]` 才给出该字段对应的 vreg 与角色。
                    let binds = self.inst_ops.get(gi);
                    eprintln!(
                        "[vcode]   {inst:?}\n            binds={binds:?} uses={:?} defs={:?}",
                        crate::machine::inst::MachineInst::uses(inst),
                        crate::machine::inst::MachineInst::defs(inst)
                    );
                    // 分配后归属：绑定表的 vreg → 最终物理寄存器/溢出槽（v27 调试用）。
                    if let Some(binds) = binds {
                        let resolved: Vec<String> = binds
                            .iter()
                            .map(|b| {
                                let place = if let Some(preg) = alloc_result.preg(b.vreg) {
                                    format!("{preg:?}")
                                } else if alloc_result.is_spilled(b.vreg) {
                                    format!("spill@{}", alloc_result.spill_slot(b.vreg).offset)
                                } else {
                                    "unassigned".to_string()
                                };
                                format!("{}:{:?} v{} -> {place}", b.field, b.role, b.vreg.index())
                            })
                            .collect();
                        eprintln!("[vcode]     resolved={resolved:?}");
                    }
                    gi += 1;
                }
            }
        }

        // Stage 8: Prologue
        if !no_frame {
            frame_lowering.emit_prologue(frame_size_emitted, alloc_result, &mut sink)?;
        }

        // Stage 9: Instruction Emission（自然次序；重排 hack 已随 v23 M5 删除，见下）
        // 可变借用 vcode 收集块引用（替代整 VCode clone），inst_ops 单独
        // 借用字段——拆分借用避免闭包捕获 &mut self。
        // v23 M5：绑定表/溢出决策都不再在这里读了——编辑序列由分配器产出（AllocResult::edits）。
        // 回填宽度类**不再**在这里现推：值宽类已由管线折进 `OperandBind::class`
        // （v23 M4 批次 C 第二步，见 compiler.rs 的折入步骤）——此处只借绑定表。
        let vblocks: Vec<&mut VCodeBlock<I>> = self.vcode.blocks_mut().collect();
        let mut vblocks = vblocks;

        // 热循环对齐（ISA 数据；0 = 关闭）。在**可识别自然循环的所有块**前填充，
        // 填充字节来自 `[machine.text].align_fill`（NOP 编码），总预算按函数共享。
        let loop_blocks = hot_loop_blocks(_func);
        let loop_align = frame_lowering.loop_alignment();
        let align_fill = frame_lowering.text_align_fill();
        let mut align_budget = frame_lowering.text_align_budget();

        // 全局指令索引与分配器使用的 VCode 块序一致，不受尾声内联与边跳板影响。
        let block_starts: Vec<usize> = {
            let mut starts = Vec::with_capacity(vblocks.len());
            let mut acc = 0usize;
            for vb in vblocks.iter() {
                starts.push(acc);
                acc += vb.instructions.len();
            }
            starts
        };
        // 预存每个块的物理后继块 IR 标签，供块尾无条件跳转直落消除查询（架构无关）。
        let next_ir_blocks: Vec<Option<forge_ir::Block>> = (0..vblocks.len())
            .map(|i| vblocks.get(i + 1).map(|vb| vb.ir_block))
            .collect();
        // 预存每个块的物理前驱是否同处热循环：避免在热循环内部连续直落块之间插入热路径 NOP 填充。
        let prev_in_loop: Vec<bool> = (0..vblocks.len())
            .map(|i| i > 0 && loop_blocks.contains(&vblocks[i - 1].ir_block))
            .collect();

        // **统一尾声标签由 sink 分配**（v23 M5：替掉 `ExternalLabel::EPILOGUE` 哨兵）。
        // 只有"不内联尾声"的 ISA 才需要它（`needs_epilogue_label`）——那种形态下所有
        // return 块跳到同一段收尾代码，而那段代码在所有块之后发射，因此是**前向引用**，
        // 由 `CodeSink` 的 pending fixup 兜住。
        let epilogue_label = if frame_lowering.needs_epilogue_label() {
            debug_assert!(
                (vblocks.len() as u64) < crate::pipeline::emit::LabelRef::MACHINE_LABEL_BASE as u64,
                "块索引空间 0x{:X} 已逼近机器标签基址（块数 {}）",
                crate::pipeline::emit::LabelRef::MACHINE_LABEL_BASE,
                vblocks.len()
            );
            Some(sink.new_label())
        } else {
            None
        };

        // Helper: emit one block (bind label, instructions, optional epilogue JMP)
        // 闭包不捕获 self：只捕获 inst_ops 的借用 + 其余局部引用。
        // 按实际发射顺序收集完整来源；不同文件的相同行号不能合并。
        let mut line_tables: Vec<(u32, forge_ir::SourceLocation)> = Vec::new();
        let mut emit_one = |sink: &mut CodeSink,
                            vb: &mut VCodeBlock<I>,
                            vcode_idx: usize,
                            align_budget: &mut u32|
         -> Result<(), IrError> {
            // 填充在标签**之前**：分支目标落在对齐后的块首；顺序落下时执行的是
            // 合法 NOP（由谱声明的 align_fill 保证）。
            if loop_blocks.contains(&vb.ir_block) && !prev_in_loop[vcode_idx] {
                pad_to_alignment(sink, loop_align, align_fill, align_budget);
            }
            sink.bind_label(vb.ir_block);
            let block_len = vb.instructions.len();
            let next_block = next_ir_blocks[vcode_idx];
            let bundle_slots = frame_lowering.bundle_slots();
            let mut emitted_slots: u32 = 0;
            for (gi, inst) in (block_starts[vcode_idx]..).zip(vb.instructions.iter_mut()) {
                // v23 M5：绑定表已不再在这里消费（溢出的决策/编辑序列来自分配器），
                // 但 `inst_ops` 的取值仍需推进 `gi`——真正的读取在下面的 edits 里。
                let inst_local_idx = gi - block_starts[vcode_idx];
                let location = vb.inst_locations.get(inst_local_idx).cloned().flatten();
                let edits = alloc_result
                    .edits
                    .get(gi)
                    .map(|e| e.as_slice())
                    .unwrap_or(&[]);
                // 架构无关直落优化：块尾无条件跳转且唯一目标紧邻下一个物理块（且非带尾声的 return 块、
                // 无延迟槽与溢出编辑）时直接顺序直落，省去零偏移跳转指令。
                if inst_local_idx + 1 == block_len
                    && edits.is_empty()
                    && (!vb.is_return_block || no_frame)
                    && frame_lowering.delay_slot() == 0
                    && !inst.defs_flags()
                    && inst.is_unconditional_branch()
                    && let Some(next_ir) = next_block
                {
                    let targets = inst.branch_targets();
                    if targets.len() == 1 && targets[0] == next_ir {
                        continue;
                    }
                }
                let start_off = u32::try_from(sink.offset())
                    .map_err(|_| IrError::Emit("source row offset exceeds its carrier".into()))?;
                let dump_gi = gi;
                let binds: &[crate::machine::lowering::OperandBind] =
                    self.inst_ops.get(gi).map(|b| b.as_slice()).unwrap_or(&[]);
                Self::emit_inst_with_spills(
                    inst,
                    encoder.as_ref(),
                    alloc_result,
                    // 与序言实际分配的一致，否则 FP 口径的 spill 基点错位。
                    frame_size_emitted,
                    frame_lowering.as_ref(),
                    sink,
                    callee_saved_bytes,
                    binds,
                    // v23 M5：溢出编辑由**分配器**产出（谁溢出、用哪个 scratch、改写哪个
                    // 字段、要不要写回），发射侧只按序执行。
                    edits,
                    _func.name.as_str(),
                    &self.diagnostics,
                )?;
                // 诊断：连同**全局指令序号**一起打，便于与 `FORGE_DUMP_ALLOC` 的绑定表对齐。
                if self.diagnostics.enabled(crate::Trace::Spill) {
                    eprintln!("[spill-gi] #{} ⇒ {inst:?}", dump_gi);
                }
                // 消费 `[machine.frame].delay_slot`：在控制流转移指令后填充目标声明的延迟槽 NOP。
                let delay_slots = frame_lowering.delay_slot();
                if delay_slots > 0 && (inst.is_terminator() || inst.is_call()) {
                    let nop = frame_lowering.delay_slot_nop_bytes();
                    if !nop.is_empty() {
                        for _ in 0..delay_slots {
                            sink.put_bytes(nop);
                            emitted_slots = emitted_slots.saturating_add(1);
                        }
                    }
                }
                if sink.offset() > start_off as usize {
                    emitted_slots = emitted_slots.saturating_add(1);
                    let location = location.unwrap_or_default();
                    // 零字节伪指令不产生行；同一来源展开的相邻机器指令只记起点。
                    match line_tables.last() {
                        Some((_, last)) if *last == location => {}
                        _ => line_tables.push((start_off, location)),
                    }
                }
            }
            // 消费 `[encoding].bundle_slots`：VLIW 指令包在基本块边界向上补齐至包宽整数倍。
            if bundle_slots > 1 && emitted_slots > 0 {
                let rem = emitted_slots % bundle_slots;
                if rem != 0 {
                    let nop = frame_lowering.delay_slot_nop_bytes();
                    if !nop.is_empty() {
                        for _ in 0..(bundle_slots - rem) {
                            sink.put_bytes(nop);
                        }
                    }
                }
            }
            if vb.is_return_block && !no_frame {
                let epilogue_start = sink.offset();
                if let Some(epilogue) = epilogue_label {
                    // 最后一块紧邻共享尾声标签时直接顺序直落，省去 1 条零偏移无条件跳转。
                    if vcode_idx + 1 < block_starts.len() {
                        frame_lowering.emit_epilogue_jump(encoder, alloc_result, epilogue, sink)?;
                    }
                } else {
                    // 无共享尾声标签的目标必须在每个 Return 块就地恢复并返回。
                    // 不能依赖 Return 是最后一个块：拆边会追加跳板，多返回函数也无此保证。
                    // 下一段机器码可能是另一个基本块，不能继承这个返回点的尾声状态。
                    sink.cfi_event(crate::machine::cfi::CfiEvent::RememberState)?;
                    frame_lowering.emit_epilogue(frame_size, alloc_result, sink)?;
                    sink.cfi_event(crate::machine::cfi::CfiEvent::RestoreState)?;
                }
                if sink.offset() > epilogue_start {
                    line_tables.push((
                        u32::try_from(epilogue_start).map_err(|_| {
                            IrError::Emit("source row offset exceeds its carrier".into())
                        })?,
                        forge_ir::SourceLocation::default(),
                    ));
                }
            }
            Ok(())
        };

        // **按 vcode 的自然次序发射**（v23 M5：删掉"非返回块先发、返回块最后"的重排 hack）。
        // 重排当年是为了"返回块的 epilogue_jump 干扰前向 PC-relative 分支偏移计算"——那是
        // 编码器**急切算偏移**时代的遗留：现在 `emit_epilogue_jump` 把目标写成**标签号**，
        // 由 `CodeSink` 记 pending fixup，`bind_label`/`finish` 时统一打补丁（见 `emit.rs`），
        // 前向引用天然成立。回归判据 = 两矩阵（x86 前向跳转 / riscv 分支范围）+ `asm_exec`。
        for (vcode_idx, vb) in vblocks.iter_mut().enumerate() {
            emit_one(&mut sink, vb, vcode_idx, &mut align_budget)?;
        }

        // Stage 10: Epilogue（`NO_FRAME` 时整段跳过：naked 的返回由它自己的汇编负责）
        if !no_frame && let Some(epilogue) = epilogue_label {
            // 把所有 return 块的前向跳转落到这里。标签由 `sink.new_label()` 分配（独立 id
            // 区间），不再有哨兵常量、也不需要"块数不撞保留区间"的空间断言。
            sink.bind_label(epilogue);
            let epilogue_start = sink.offset();
            frame_lowering.emit_epilogue(frame_size, alloc_result, &mut sink)?;
            if sink.offset() > epilogue_start {
                line_tables.push((
                    u32::try_from(epilogue_start).map_err(|_| {
                        IrError::Emit("source row offset exceeds its carrier".into())
                    })?,
                    forge_ir::SourceLocation::default(),
                ));
            }
        }

        // Stage 11: Fixup resolution
        if let Some(next) = sink.required_label_relaxations().map_err(IrError::Emit)? {
            return Ok(Emission::Relax(next));
        }
        let cfi = sink.take_cfi()?;
        let (code, relocations) = sink.finish().map_err(IrError::Emit)?;
        if self.diagnostics.enabled(crate::Trace::LineRows) {
            eprintln!("[lines] {} {:?}", _func.name.as_str(), line_tables);
        }
        Ok(Emission::Complete(CompiledFunction {
            target,
            alignment: function_alignment(machine)?,
            code_size: code.len(),
            code,
            relocations,
            line_entries: line_tables,
            cfi,
            stack_objects: Vec::new(),
        }))
    }

    fn emit_inst(
        inst: &I,
        encoder: &dyn TargetEncoder<Inst = I>,
        alloc_result: &AllocResult,
        sink: &mut CodeSink,
        diagnostics: &crate::pipeline::trace::FunctionDiagnostics,
    ) -> Result<(), IrError> {
        sink.check_instruction(inst)
            .map_err(|error| IrError::Emit(error.to_string()))?;
        if diagnostics.enabled(crate::Trace::Emit) {
            eprintln!("[forge] emit {inst:?} alloc={alloc_result:?}");
        }
        encoder
            .encode(inst, alloc_result, sink)
            .map_err(|e| IrError::Emit(format!("encode error: {e}")))
    }

    /// Emit an instruction, **按分配器给的溢出编辑序列**执行（v23 M5 的 `SpillEdit`）。
    ///
    /// 决策（谁溢出、用哪个 scratch、哪个字段改写、要不要写回）全部在分配器里做完
    /// （`build_spill_edits`）；这里只剩三类动作，按序执行：
    /// `Reload`（装值）→ `Bind`（改写字段）→ 发指令 → `Store`（写回槽）。
    /// 因此**不再**在这里挑 scratch、也不再在这里做 `settable` 预检（都前移了）。
    ///
    /// FrameInfo 同时提供 SP/FP 坐标，包含 outgoing 区后的对齐填充；由后端选择可达模板。
    #[allow(clippy::too_many_arguments)]
    fn emit_inst_with_spills(
        inst: &mut I,
        encoder: &dyn TargetEncoder<Inst = I>,
        alloc_result: &AllocResult,
        frame_size: u32,
        frame_lowering: &dyn crate::machine::frame::TargetFrameLowering<Inst = I>,
        sink: &mut CodeSink,
        callee_saved_bytes: i32,
        binds: &[crate::machine::lowering::OperandBind],
        edits: &[crate::pipeline::alloc_result::SpillEdit],
        fname: &str,
        diagnostics: &crate::pipeline::trace::FunctionDiagnostics,
    ) -> Result<(), IrError> {
        // 纯同物理寄存器搬移判定（覆盖普通分配、固定物理操作数与 Reload/Bind 后自拷贝）：
        // 需满足 is_move 返回同编号且两操作数物理视图（类+号）完全一致，避免误删跨文件或宽写零扩展搬移。
        let is_noop_self_move = |inst: &I| -> bool {
            if !matches!(crate::machine::inst::MachineInst::is_move(inst), Some((d, s)) if d == s) {
                return false;
            }
            let shape = inst.operands();
            let d_op = shape
                .iter()
                .find(|o| o.role == crate::machine::inst::OperandRole::Def);
            let u_op = shape
                .iter()
                .find(|o| o.role == crate::machine::inst::OperandRole::Use);
            if let (Some(d_op), Some(u_op)) = (d_op, u_op)
                && let (Some(d_phys), Some(u_phys)) = (
                    inst.reg_field_physical(usize::from(d_op.field)),
                    inst.reg_field_physical(usize::from(u_op.field)),
                )
            {
                d_phys == u_phys
            } else {
                false
            }
        };
        if edits.is_empty() {
            if is_noop_self_move(inst) {
                return Ok(());
            }
            return Self::emit_inst(inst, encoder, alloc_result, sink, diagnostics);
        }
        // 后端一次接收同一字节的全部坐标；模板选择不能反过来影响地址计算。
        let stack_growth = frame_lowering.stack_growth();
        let spill_address = |slot_off: i32| {
            alloc_result.frame_info.spill_address_with_growth(
                slot_off,
                frame_size,
                i64::from(callee_saved_bytes),
                stack_growth,
            )
        };

        // 1) 装值：把槽里的值装进各自的 scratch（宽度档由 width 选、指令族由 class 选）。
        //    只有实际读取旧值的字段需要重装；纯写结果可能复用输入 scratch。
        for e in edits {
            if let SpillEdit::Reload {
                slot,
                scratch,
                class,
                width,
            } = e
            {
                if diagnostics.enabled(crate::Trace::Spill) {
                    eprintln!(
                        "[spill] {fname} load {} width={} slot_off={} class={class:?}",
                        scratch.num, width, slot.offset
                    );
                }
                frame_lowering.emit_spill_load(
                    *scratch,
                    spill_address(slot.offset)?,
                    *width,
                    sink,
                )?;
            }
        }

        // 2) 改写字段：被溢出的字段改指 scratch（字段号来自编辑序列——用它而不是
        //    enumerate 位置：指令含物理寄存器字段时绑定表会跳过该字段，用位置会错位）。
        for e in edits {
            if let SpillEdit::Bind {
                field,
                scratch,
                class,
            } = e
            {
                inst.set_reg_field(usize::from(*field), *scratch, *class)?;
            }
        }

        // 3) 发指令（encode 从指令字段读寄存器，已由上面的 Bind 改写）。
        //
        // 诊断：`FORGE_TRACE_SPILL=1` 时把**改写后**的指令打出来——此时字段里是
        // **实际生效**的物理寄存器（含 scratch），这是"机器码语义"的唯一可读快照
        //（`FORGE_DUMP_VCODE` 打的是回写前的占位态）。
        if diagnostics.enabled(crate::Trace::Spill) {
            eprintln!("[spill] {fname} ⇒ {inst:?}");
            eprintln!("[spill] {fname} binds={binds:?}");
        }
        let result = if is_noop_self_move(inst) {
            Ok(())
        } else {
            Self::emit_inst(inst, encoder, alloc_result, sink, diagnostics)
        };

        // 4) 写回槽：spilled def 的结果 store 回它自己的槽。
        for e in edits {
            if let SpillEdit::Store {
                slot,
                scratch,
                class,
                width,
            } = e
            {
                if diagnostics.enabled(crate::Trace::Spill) {
                    eprintln!(
                        "[spill] {fname} store {} width={} slot_off={} class={class:?}",
                        scratch.num, width, slot.offset
                    );
                }
                frame_lowering.emit_spill_store(
                    *scratch,
                    spill_address(slot.offset)?,
                    *width,
                    sink,
                )?;
            }
        }

        result
    }
}

#[cfg(test)]
mod tests;

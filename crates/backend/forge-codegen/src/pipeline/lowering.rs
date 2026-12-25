//! Stage 1-5 of the compilation pipeline: block mapping, VReg pre-allocation,
//! instruction selection.
//!
//! These methods operate on [`super::compiler::CompileState`] and are split out
//! of `compiler.rs` to keep each pipeline stage's responsibilities in one file.

use crate::machine::lowering::TargetLowering;
use crate::machine::pattern::{
    PatternSpec, eval_pat_pred, type_elem_id, type_vec_bytes, type_width_bits,
};
use crate::pipeline::clobbers;
use crate::pipeline::compiler::CompileState;
use forge_ir::entity::map::SecondaryMap;
use forge_ir::*;
use std::collections::HashSet;

mod alias;
mod blocks;
mod call_regs;
mod frame;
mod pattern;
mod symbols;
use pattern::match_pat_term;

impl<I: crate::machine::inst::MachineInst + 'static> CompileState<I> {
    /// 值的操作宽度与计算位置分开。窄标量仍占后端声明的完整计算视图，
    /// 使宽写指令和溢出暂存具有同一写入边界；向量及更宽的地址保留实际类。
    pub(crate) fn value_reg_class(&self, ty: TypeId) -> RegClass {
        let class = self.ctx.reg_class_for(&ty);
        // 指针类型保持目标地址类路由，支持地址/数据分离架构（如 `Address`-only 与 `Value`-only 组）。
        if ty == TypeId::PTR || self.ctx.type_store.as_ref().is_some_and(|s| s.is_ptr(ty)) {
            return class;
        }
        if self
            .ctx
            .type_store
            .as_ref()
            .is_some_and(|s| s.is_vector(ty) || s.is_scalable_vector(ty))
        {
            return class;
        }
        let pool = if class.is_int() {
            self.ctx.value_gpr_class
        } else if class.is_fp() {
            self.ctx.value_fpr_class
        } else {
            return class;
        };
        if class.bits() < pool.bits() {
            pool
        } else {
            class
        }
    }

    // ── Stage 1-4 在 lowering/blocks.rs（可达块映射 + 逐块选择）──

    // ── Stage 2: VReg Pre-allocation ──

    pub(crate) fn alloc_params(&mut self, func: &Function) {
        if let Some(entry_id) = func.entry_block {
            let entry = func.dfg.block(entry_id);
            let param_values = func.dfg.block_param_values(entry_id);
            for (i, param_ty) in entry.params.iter().enumerate() {
                // 标量计算位置使用目标值池；操作宽度仍由值描述决定。
                // 向量和宽于值池的类型保留目标声明的实际类。
                let class = self.value_reg_class(*param_ty);
                let xreg = self.ctx.alloc_xreg_with_width(class);
                self.ctx.set_value_desc(xreg, *param_ty);

                self.param_xregs.push(xreg);
                if let Some(&param_val) = param_values.get(i) {
                    self.value_to_xreg.insert(param_val, xreg);
                }
            }
        }
        self.prepare_sret_value(func);
    }

    pub(crate) fn pre_allocate_phi_vregs(&mut self, func: &Function) {
        for (block, _) in func.dfg.blocks() {
            for inst in func.dfg.block_inst_iter(block) {
                if matches!(inst.opcode, Opcode::Copy) {
                    // Copy 复用已有操作数映射；前向使用则预分配同一身份。
                    // 类别取结果类型，避免把浮点值误当整数寄存器编号。
                    // 值 XReg 保持**池宽**（int→GPR64、fp→FPR64）；类由元数据
                    // 提供（`value_gpr_class`/`value_fpr_class`：x86 = GPR(8)/FPR(8)，
                    // 1 字节寄存器 ISA = GPR(1)）。宽度只在 set_reg_field 回填多类槽
                    // （gprx）时从值描述查 IR 类型推导（见 compiler.rs 回填处
                    // ——WA-35 DSL 修复）。
                    let class = inst
                        .results
                        .first()
                        .and_then(|v| func.dfg.value_type(*v))
                        .map(|t| self.value_reg_class(t))
                        .unwrap_or(self.ctx.value_gpr_class);
                    let xreg = inst
                        .operands
                        .first()
                        .and_then(|v| self.value_to_xreg.get(*v).copied())
                        .unwrap_or_else(|| self.ctx.alloc_xreg(class));
                    if let Some(v) = inst.results.first().copied() {
                        let ty = func.dfg.value_type(v).unwrap_or(TypeId::VOID);
                        self.value_to_xreg.insert(v, xreg);
                        self.ctx.set_value_desc(xreg, ty);
                    }
                    for v in &inst.operands {
                        let ty = func.dfg.value_type(*v).unwrap_or(TypeId::VOID);
                        self.value_to_xreg.insert(*v, xreg);
                        self.ctx.set_value_desc(xreg, ty);
                    }
                }
            }
        }
    }

    // ── Stage 4: Instruction Selection ──

    pub(crate) fn lower_block(
        &mut self,
        block: Block,
        block_data: &BlockData,
        dfg: &DataFlowGraph,
        use_lists: &UseLists,
        lowering: &dyn TargetLowering<Inst = I>,
    ) -> Result<(), IrError> {
        let vblock_id = self.block_map[block];
        self.vcode.switch_to_block(vblock_id);

        // S6：块内逆序预扫——匹配 树型匹配（内部节点单 use、同块），命中后
        // 内部节点并入 consumed（前向循环跳过）、根指令记录 (模式名, 叶值)。
        // 无 树型匹配 的 ISA 生成空表 → 此处零开销空转。
        let patterns = lowering.patterns();
        let mut consumed: HashSet<Inst> = HashSet::new();
        let mut roots: SecondaryMap<Inst, (String, Vec<Value>)> = SecondaryMap::new();
        if !patterns.is_empty() {
            self.scan_patterns(
                block,
                block_data,
                dfg,
                use_lists,
                patterns,
                &mut consumed,
                &mut roots,
            );
        }
        if let Some(min_bits) = lowering.fused_branch_compare_min_bits() {
            self.mark_fused_branch_compare(block, dfg, use_lists, min_bits, &mut consumed);
        }

        // block_inst_iter 返回借用迭代器，避免每块深克隆整块指令。
        for &ii in &block_data.inst_order {
            if consumed.contains(&ii) {
                continue; // 内部节点已并入命中模式（整棵子树 fused，不单独 lowering）
            }
            let inst = &dfg.inst_data(ii);
            let args: smallvec::SmallVec<[XReg; 8]> = inst
                .operands
                .iter()
                .map(|v| {
                    let ty = dfg.value_type(*v).unwrap_or(TypeId::VOID);
                    // 与 results/参数分派一致：按类型映射多宽度类（I32→GPR(4)，
                    // 动态 vector → VEC），避免同一 value 因首次出现上下文不同
                    // 而落入不同宽度类。
                    let class = self.value_reg_class(ty);
                    self.get_or_alloc_xreg(*v, class)
                })
                .collect();

            // 同池同宽的位模式重解释（Bitcast / Ptrtoint·Inttoptr）直接复用源 XReg。
            if self.try_zero_cost_alias(inst, &args, dfg)? {
                continue;
            }

            // 标量位重解释传递实际有效位；寄存器池可更宽，指针布局也可不同。
            // 两端保留各自值身份，复用机器声明的搬运能力，不按 ISA 或浮点格式选指令。
            if inst.opcode == Opcode::Bitcast
                && let (Some(&src), Some(&dst), Some(&source)) =
                    (inst.operands.first(), inst.results.first(), args.first())
                && let (Some(src_ty), Some(dst_ty), Some(store)) = (
                    dfg.value_type(src),
                    dfg.value_type(dst),
                    self.ctx.type_store.as_ref(),
                )
                && let (Some(src_bits), Some(dst_bits)) =
                    (store.scalar_bits(src_ty), store.scalar_bits(dst_ty))
                && src_bits != 0
                && src_bits == dst_bits
            {
                let bits = u16::try_from(dst_bits).map_err(|_| {
                    IrError::capability(
                        "SPEC_MOVE_TABLE_GAP",
                        "bitcast value width exceeds move representation",
                    )
                })?;
                let destination_class = self.value_reg_class(dst_ty);
                let destination = self.get_or_alloc_xreg(dst, destination_class);
                self.ctx.set_value_desc(destination, dst_ty);
                if destination != source {
                    self.push_move_bits(destination, source, bits)?;
                }
                continue;
            }

            let result = if matches!(inst.opcode, Opcode::Copy) {
                // Phi/Copy 不生成机器指令（同寄存器语义）：result 必须指向
                // 操作数的 XReg 并写回映射——pre_allocate_phi_vregs 可能已把
                // result 映射到独立新寄存器（位模式转换链——bitcast 结果 → Copy
                // → 下游消费），不写回会导致下游读到空寄存器（浮点字段 ABI bug）。
                let x = inst
                    .operands
                    .first()
                    .and_then(|v| self.value_to_xreg.get(*v).copied())
                    .or_else(|| Some(self.ctx.alloc_xreg(self.ctx.value_gpr_class)));
                if let (Some(xr), Some(r)) = (x, inst.results.first()) {
                    if self.diagnostics.enabled(crate::Trace::Lower) {
                        eprintln!(
                            "[copy] result={r:?} -> xreg={xr:?} op0={:?}",
                            inst.operands.first()
                        );
                    }
                    self.value_to_xreg.insert(*r, xr);
                }
                x
            } else {
                inst.results.first().copied().map(|v| {
                    self.value_to_xreg.get(v).copied().unwrap_or_else(|| {
                        let result_ty = dfg.value_type(v).unwrap_or(TypeId::VOID);
                        // 标量使用目标值池宽，指令操作宽度另由值的 IR 类型推导。
                        // 向量使用真实类宽：spill/reload 按 XReg 的类宽搬运，
                        // 若套用较窄的标量池，会丢失向量高位。
                        let class = self.value_reg_class(result_ty);
                        let xreg = self.ctx.alloc_xreg(class);
                        self.value_to_xreg.insert(v, xreg);
                        self.ctx.set_value_desc(xreg, result_ty);
                        xreg
                    })
                })
            };
            let _ = result;

            if matches!(inst.opcode, Opcode::Copy) {
                continue; // Phi doesn't generate machine instructions
            }

            // v27 M2.5/S1：内联汇编——文本交本 ISA 汇编器展开（实现见 `pipeline/inline_asm.rs`）。
            if self.expand_inline_asm(inst, dfg)? {
                continue;
            }

            // Nop 是优化 pass 的墓碑指令，不生成机器指令（任何目标上都可编译）。
            if matches!(inst.opcode, Opcode::Nop) {
                continue;
            }

            let result_ty = inst
                .results
                .first()
                .and_then(|v| dfg.value_type(*v))
                // 无结果指令（如 Store）用第一个操作数（被存的值）推断宽度，
                // 否则默认 64 会让 i32 store 写 8 字节，覆盖相邻局部变量槽。
                .or_else(|| inst.operands.first().and_then(|v| dfg.value_type(*v)));
            self.ctx.default_opsize = match result_ty {
                Some(ty) => self.ctx.opsize_from_type(&ty),
                // 无类型信息可用（罕见）：用 ISA 的值池宽（x86/riscv = 64 位；
                // 1 字节寄存器 ISA = 8 位）——不再是 x86 的常量 64。
                None => self.ctx.value_gpr_class.bits() as u8,
            };
            // 访存宽度独立于寄存器池：Load 取结果类型，Store 取被存值类型，避免越界。
            // mem_opsize_for：聚合类型（bits()=0）走 TypeStore::size_bytes，
            // 否则 {i32,i32} store 宽度为 0（机器码缺陷 → 执行 SEGV）。
            if matches!(inst.opcode, Opcode::Load | Opcode::AtomicLoad) {
                if let Some(ty) = inst.results.first().and_then(|v| dfg.value_type(*v)) {
                    self.ctx.default_opsize = self.ctx.mem_opsize_for(&ty);
                }
            } else if matches!(inst.opcode, Opcode::Store | Opcode::AtomicStore)
                && let Some(v) = inst.operands.first()
                && let Some(ty) = dfg.value_type(*v)
            {
                self.ctx.default_opsize = self.ctx.mem_opsize_for(&ty);
            }
            // Icmp 的比较宽度取操作数（bool 结果会让 cmp/setcc 用 32 位比较
            // 64 位值——高位被截断，如 usize 比较 z=0x1FFFFFFFFFFFFFFF 时
            // 低 32 位 0xFFFFFFFF 被当 -1）。
            if matches!(inst.opcode, Opcode::Icmp)
                && let Some(op0) = inst.operands.first()
                && let Some(oty) = dfg.value_type(*op0)
            {
                self.ctx.default_opsize = self.ctx.opsize_from_type(&oty);
            }
            // ExtractValue/InsertValue：字段操作在聚合的 64 位域进行——
            // `mov rd, rs1` 必须完整拷贝（否则 32 位截断只剩字段 0）、
            // `shr/shl` 必须 64 位（32 位 shr 移位量 ≥32 时结果 0）。
            // default_opsize 取 rs1（聚合）的字节宽度。
            if matches!(inst.opcode, Opcode::ExtractValue | Opcode::InsertValue)
                && let Some(op0) = inst.operands.first()
                && let Some(oty) = dfg.value_type(*op0)
            {
                self.ctx.default_opsize = self.ctx.mem_opsize_for(&oty);
            }
            // Call/CallIndirect：返回 mov（`MOV_RM8_R64 rd, RAX`）的宽度取结果
            // 类型——聚合结果 bits()=0 会错成 32 位截断（只留字段 0）；用
            // size_bytes（{i32,i32} → 64 位完整拷贝）。
            if matches!(inst.opcode, Opcode::Call | Opcode::CallIndirect)
                && let Some(rt) = inst.results.first().and_then(|v| dfg.value_type(*v))
            {
                self.ctx.default_opsize = self.ctx.mem_opsize_for(&rt);
            }
            // Alloca：帧槽偏移注入（预扫描分配；`lea_off rd, alloca_offset` 规则
            // 取用；平移 callee-saved 区与 StackAddr 的 current_offset 一致——
            // lea 基准 rbp - callee_saved_bytes）。
            if matches!(inst.opcode, Opcode::Alloca) {
                let off = self.alloca_offsets.get(ii).copied().ok_or_else(|| {
                    IrError::Internal("alloca missing preallocated frame slot".into())
                })?;
                self.ctx.current_alloca_offset = self
                    .shift_local_offset(off)
                    .ok_or_else(|| IrError::Internal("alloca offset overflow".into()))?;
            }

            self.ctx.current_const_index = u32::MAX;
            if let Some(Immediate::Const(cid)) = inst.immediates.first() {
                // raw（含 tag 位）——DSL 侧用 ConstId::from_raw 还原；用 index() 会丢掉 tag（v3 S2 实测踩过：float/vector 常量全错）
                self.ctx.current_const_index = cid.raw();
            } else if inst.opcode == Opcode::Icmp
                && let Some(&rhs) = inst.operands.get(1)
                && let Some(ValueDef::Inst(cid_inst, 0)) = dfg.value_def(rhs).copied()
                && dfg.inst_data(cid_inst).opcode == Opcode::Iconst
                && let Some(Immediate::Const(cid)) = dfg.inst_data(cid_inst).immediates.first()
            {
                // 比较右操作数为 Iconst 时把池常量暴露给 `iconst` 谓词/占位符，
                // 供 ISA 立即数比较规则（如 x86 CMP_R_IMM32）直接编码，免物化寄存器。
                self.ctx.current_const_index = cid.raw();
            }
            // 全量 immediates 缓存：Uint/Int/Const 提取为 u64 值列表
            //（ShuffleVector 的 mask、Vextract/Vinsert 的 index、比较指令的 cond 等）。
            //
            // **比较条件（v3 S1）**：`Immediate::IntCC`/`FloatCC` 折成
            // `IntCC::code()`/`FloatCC::code()`（规范码 1..=10 / 1..=16），
            // ISA TOML 的 `cond` 谓词读的正是这个数字；映射只有一份
            // （forge-ir 的 `code()`，历史实现是每个 ISA 模块各生成一张 `icmp_id`/`fcmp_id`）。
            //
            // 非数值 immediate（Block/Type/String/Agg）折 0：它们不是"目标模板可读的
            // 数值属性"，但**必须显式列出**——不给 `_` 兜底臂，新增 `Immediate` 变体
            // 时编译器会强制这里重新表态。
            self.ctx.current_immediates = inst
                .immediates
                .iter()
                .map(|imm| match imm {
                    Immediate::Uint(v) => *v,
                    Immediate::Int(v) => *v as u64,
                    Immediate::Const(c) => c.raw() as u64,
                    Immediate::Global(g) => g.index() as u64,
                    Immediate::Func(f) => f.index() as u64,
                    Immediate::IntCC(cc) => cc.code() as u64,
                    Immediate::FloatCC(cc) => cc.code() as u64,
                    Immediate::Block(_) | Immediate::Type(_) | Immediate::String(_) => 0,
                })
                .collect();
            self.ctx.current_func_ref = match inst.immediates.first() {
                Some(Immediate::Func(f)) => Some(*f),
                _ => None,
            };
            // 逐实参声明属性快照（2026-10-08）：生成的 lowering 读不到指令本身，
            // 而调用点的**形状**要靠 `byval(聚合类型)`（见 `LowerCtx::current_param_attrs`）。
            self.ctx.current_param_attrs = inst.param_attrs.to_vec();
            self.ctx.conv.current_inst = Some(ii);
            // Vextract/Vinsert：idx 从操作数注入（LLVM idx 是 i32 操作数——
            // 常量折叠为立即数供 target 模板使用；变量 idx 折叠为 0）
            if matches!(inst.opcode, Opcode::Vextract | Opcode::Vinsert)
                && let Some(&idx_v) =
                    inst.operands
                        .get(if inst.opcode == Opcode::Vinsert { 2 } else { 1 })
            {
                let fold_idx = (|| {
                    let def = dfg.value_data_opt(idx_v)?.def;
                    let forge_ir::ir::dfg::ValueDef::Inst(ii, _) = def else {
                        return None;
                    };
                    let id = dfg.inst_data_opt(ii)?;
                    if id.opcode != forge_ir::ir::opcode::Opcode::Iconst {
                        return None;
                    }
                    let im = id.immediates.first()?;
                    match im {
                        Immediate::Uint(v) => Some(*v),
                        Immediate::Int(v) => Some(*v as u64),
                        Immediate::Const(c) => self
                            .ctx
                            .constant_pool
                            .as_ref()
                            .and_then(|cp| cp.bits(*c))
                            .map(|bv| bv.bits as u64),
                        _ => None,
                    }
                })();
                self.ctx.current_immediates.insert(0, fold_idx.unwrap_or(0));
                if self.diagnostics.enabled(crate::Trace::Lower) {
                    let dbg = dfg.value_data_opt(idx_v).map(|v| &v.def);
                    let idbg = dfg
                        .inst_data_opt(forge_ir::Inst::new(1))
                        .map(|d| (d.opcode, &d.immediates));
                    eprintln!(
                        "[vextract] op={:?} idx_operand={:?} def={:?} inst1={:?} folded={:?}",
                        inst.opcode, idx_v, dbg, idbg, fold_idx
                    );
                }
            }
            // 常量移位量：把 operand1 的 Iconst **真值**折进 imm0，供目标模板
            // 选择立即数移位编码（如 x86 `C1 /4|/5|/7 ib`）。这是 ISA 无关的
            // 形态暴露——是否用立即数形式完全由谱面 `[[lower.*]]` 的 `imm0`
            // 谓词决定；移位语义不变（IR 的移位量已按位宽取模，立即数与 CL
            // 编码对硬件同值；超出立即数范围时谱面规则不命中、回退 CL 形式）。
            if matches!(
                inst.opcode,
                Opcode::Ishl
                    | Opcode::Ushr
                    | Opcode::Sshr
                    | Opcode::Rotl
                    | Opcode::Rotr
                    | Opcode::Iadd
                    | Opcode::Isub
                    | Opcode::Band
                    | Opcode::Bor
                    | Opcode::Bxor
            ) && let Some(&count_v) = inst.operands.get(1)
                && let Some(value) = (|| {
                    let def = dfg.value_data_opt(count_v)?.def;
                    let forge_ir::ir::dfg::ValueDef::Inst(cid_inst, _) = def else {
                        return None;
                    };
                    let id = dfg.inst_data_opt(cid_inst)?;
                    if id.opcode != Opcode::Iconst {
                        return None;
                    }
                    match id.immediates.first()? {
                        Immediate::Uint(v) => Some(*v),
                        Immediate::Int(v) => Some(*v as u64),
                        Immediate::Const(c) => self
                            .ctx
                            .constant_pool
                            .as_ref()
                            .and_then(|cp| cp.bits(*c))
                            .map(|bv| bv.bits as u64),
                        _ => None,
                    }
                })()
            {
                self.ctx.current_immediates.insert(0, value);
            }
            symbols::address_context(&mut self.ctx, inst, dfg)?;
            if inst.opcode == Opcode::StackAddr
                && let Some(Immediate::Int(v)) = inst.immediates.first()
            {
                // 只有 StackAddr 的立即数描述局部地址。普通指令的负立即数
                // 不得扩大帧；地址验证必须先于 trace 中的算术。
                let bounds = crate::pipeline::frame_bounds::FrameBounds::new(
                    self.ctx
                        .type_store
                        .as_ref()
                        .ok_or_else(|| IrError::Internal("missing frame type layout".into()))?
                        .data_layout
                        .pointer_size(0),
                )?;
                let shifted = self.shift_local_offset(*v).ok_or_else(|| {
                    crate::pipeline::frame_bounds::invalid("stack address overflow")
                })?;
                self.ctx.current_offset = bounds.offset(shifted)?;
                if self.diagnostics.enabled(crate::Trace::Stack) {
                    eprintln!(
                        "[forge] StackAddr v={v} shift={} -> fp{:+}",
                        self.ctx.stack_slot_shift, self.ctx.current_offset
                    );
                }
                // 正偏移（rbp 上方）不是本函数局部变量槽，不参与 locals 帧计算；
                // 负偏移槽深 = -v + 槽单位（元数据 `slot_bytes`）。直接 (-v as u32)
                // 对正偏移会下溢成巨大值导致帧大小溢出崩溃
                //（io_stack_addr_distinct_offsets）。
                let depth = if *v >= 0 {
                    0
                } else {
                    bounds.add(
                        bounds.value(v.unsigned_abs())?,
                        u32::from(self.ctx.slot_bytes),
                    )?
                };
                self.ctx.max_stack_bytes = self.ctx.max_stack_bytes.max(depth);
            }
            // **`va_start` 的对象槽由后端分配**（v20 V3）：生成器不猜偏移——它只读
            // `ctx.current_offset`（与 `StackAddr` 同一条通路），大小/对齐来自 plan 的
            // `va_area`（`CallLayout.va`）。分配在 locals 区自顶向下的**最低端**：
            // 槽占 `[-depth, -depth+size)`，`depth` 对 `align` 向上取整后接在现有
            // locals 之后 ⇒ 与前端 `stack_addr(-N)` 的槽不重叠（后者从 -16/-24 起）。
            //
            // 为什么不让前端 `alloca`：`va_list` 的大小/对齐是**约定的数据**（win64 = 8、
            // sysv64 = 24），前端不该知道；而 `max_stack_bytes` 本来就是管线在算的。
            if inst.opcode == Opcode::VaStart
                && let Some(va) = self.ctx.conv.va.as_ref()
            {
                let bounds = crate::pipeline::frame_bounds::FrameBounds::new(
                    self.ctx
                        .type_store
                        .as_ref()
                        .ok_or_else(|| IrError::Internal("missing frame type layout".into()))?
                        .data_layout
                        .pointer_size(0),
                )?;
                let (size, align) = (va.size, va.align);
                let depth = bounds.object(
                    self.ctx.max_stack_bytes,
                    size,
                    align,
                    self.ctx.stack_slot_shift as u32,
                    self.frame_base,
                )?;
                self.ctx.current_offset = self.va_object_offset(depth, size).ok_or_else(|| {
                    crate::pipeline::frame_bounds::invalid("va_start offset overflow")
                })?;
                self.ctx.max_stack_bytes = depth;
                if self.diagnostics.enabled(crate::Trace::Stack) {
                    eprintln!(
                        "[forge] VaStart 对象槽：size={size} align={align} depth={depth} \
                         -> lea rbp{:+}",
                        self.ctx.current_offset
                    );
                }
            }
            // 即使关闭可选 Verifier，坏内存序/未知运算也不能进入机器指令选择。
            // 各 ISA 通过统一视图读取属性，不复制立即数槽位或使用宿主位宽。
            self.ctx.current_atomic = inst
                .atomic_info()
                .map_err(|e| IrError::Semantic(format!("invalid atomic instruction: {e}")))?;

            // 全部结果映射（多结果 op——如溢出 op 的 (result, flag)）
            let results: smallvec::SmallVec<[XReg; 8]> = inst
                .results
                .iter()
                .map(|v| {
                    self.value_to_xreg.get(*v).copied().unwrap_or_else(|| {
                        let result_ty = dfg.value_type(*v).unwrap_or(TypeId::VOID);
                        // 按类型分派到多宽度类（I32→GPR(4) 池、F32/F64→FPR(8) 池、
                        // 动态 vector → VEC）
                        let xreg = self.ctx.alloc_xreg(self.value_reg_class(result_ty));
                        self.value_to_xreg.insert(*v, xreg);
                        self.ctx.set_value_desc(xreg, result_ty);
                        xreg
                    })
                })
                .collect();

            if self.diagnostics.enabled(crate::Trace::Lower) {
                eprintln!(
                    "[forge] lower op={:?} operands={:?} args={:?} results={:?}",
                    inst.opcode, inst.operands, args, results
                );
            }
            // 每次 lowering 前清空写死寄存器（生成代码在 arm 尾部设置）
            self.ctx.current_clobbers.clear();
            // **补登记缺失的值描述**（v27 M6-108）：谓词属性 `rs1_width`/`rd`/`elem`
            // 读的是 `desc_of`；某些值（legalize 改写/复制/常量转发之后）没有描述，
            // 于是按 `rs1_width` 分派的规则（arm64 `Iadd` 等）整体不命中——
            // 报错形如 `Iadd no matching rule（attrs: rs1_width=None）`。这里在
            // 调用 lower_inst 前用 IR 类型把**缺失**的描述补齐（已有描述不动）。
            {
                let mut __missing: Vec<(crate::prelude::XReg, forge_ir::TypeId)> = Vec::new();
                for (__v, __x) in inst.operands.iter().zip(args.iter()) {
                    if self.ctx.desc_of(__x).is_none()
                        && let Some(__ty) = dfg.value_type(*__v)
                    {
                        __missing.push((*__x, __ty));
                    }
                }
                for (__v, __x) in inst.results.iter().zip(results.iter()) {
                    if self.ctx.desc_of(__x).is_none()
                        && let Some(__ty) = dfg.value_type(*__v)
                    {
                        __missing.push((*__x, __ty));
                    }
                }
                for (__x, __ty) in __missing {
                    self.ctx.set_value_desc(__x, __ty);
                }
            }
            let machine_insts = if let Some((name, leaves)) = roots.get(ii) {
                // S6 pattern 命中：叶变量 → XReg（树 DFS 序），根结果 XReg 不变。
                if self.diagnostics.enabled(crate::Trace::Lower) {
                    eprintln!(
                        "[forge] pattern name={name} op={:?} leaves={leaves:?} results={results:?}",
                        inst.opcode
                    );
                }
                let leaf_xregs: smallvec::SmallVec<[XReg; 8]> = leaves
                    .iter()
                    .map(|v| {
                        let ty = dfg.value_type(*v).unwrap_or(TypeId::VOID);
                        let class = self.value_reg_class(ty);
                        self.get_or_alloc_xreg(*v, class)
                    })
                    .collect();
                lowering.lower_pattern(name, &leaf_xregs, &results, &mut self.ctx)?
            } else {
                lowering.lower_inst(&inst.opcode, &args, &results, &mut self.ctx)?
            };
            // 规则及模式的临时值已由同一LowerCtx分配；指令包只传递身份。
            // 展开不再重映射或预留编号，结果表大小随真实值数增长。
            self.protect_call_registers(&machine_insts)?;
            self.inst_ops.extend(machine_insts.inst_ops);
            // 规则级写死寄存器（`ctx.current_clobbers`，每次 lowering 前已 clear）
            // + 调用点的约定级破坏集；包级展开到包内每条指令。
            let mut pack_clobbers = std::mem::take(&mut self.ctx.current_clobbers);
            // 调用点带上约定级破坏集（详见 `pipeline/clobbers.rs`）。
            clobbers::merge_call_clobbers(
                &self.ctx.conv,
                &machine_insts.insts,
                &mut pack_clobbers,
                &self.diagnostics,
            );
            self.inst_clobbers.extend(std::iter::repeat_n(
                pack_clobbers,
                machine_insts.insts.len(),
            ));
            // 同一 IR 指令展开的机器指令共享完整来源，不能丢弃文件与列。
            for mi in machine_insts.insts {
                self.vcode.push_inst_loc(mi, inst.loc.clone());
            }
        }

        // Lower terminator
        self.ctx.current_clobbers.clear();
        // 未终止的块是坏 IR：这里**报错**而不是 panic（`finish()` 与校验器本应
        // 已拦住；这是 codegen 侧的兜底，fail-closed 但不崩进程）。
        if block_data.terminator_opt().is_none() {
            return Err(IrError::Internal(
                "IR 含未终止的基本块：无法 lower 终结符".to_string(),
            ));
        }
        // 块参数拷贝必须在终结符**之前**（跳转一执行，参数寄存器就该是新值）。
        self.emit_block_arg_copies(dfg, block)?;
        // CFG 的支配顺序不要求等于 Layout：定义块可以排在使用块之后。
        // 终结符与普通指令一样，先在共享表中保留操作数身份，后续定义必须
        // 复用它。目标生成器不得私自分配一个无法被定义找回的临时寄存器。
        let term = dfg.inst_data(dfg.block_terminator(block).unwrap());
        for &value in &term.operands {
            let ty = dfg
                .value_type(value)
                .ok_or_else(|| IrError::Semantic("untyped terminator input".into()))?;
            let reg = self.get_or_alloc_xreg(value, self.value_reg_class(ty));
            self.ctx.set_value_desc(reg, ty);
        }
        if let Some(view) = dfg.term_asm_br(block) {
            for &value in view.inputs {
                let ty = dfg
                    .value_type(value)
                    .ok_or_else(|| IrError::Semantic("untyped asm input".into()))?;
                let reg = self.get_or_alloc_xreg(value, self.value_reg_class(ty));
                self.ctx.set_value_desc(reg, ty);
            }
            let term = dfg.inst_data(dfg.block_terminator(block).unwrap());
            self.expand_inline_asm(term, dfg)?;
        }
        let term_insts = lowering.lower_terminator(
            dfg,
            block,
            &self.value_to_xreg,
            &self.block_map,
            &mut self.ctx,
        )?;
        // 终结符沿用函数上下文的同一编号域，不建立包级分配或转换。
        self.inst_ops.extend(term_insts.inst_ops);
        let term_clobbers = std::mem::take(&mut self.ctx.current_clobbers);
        self.inst_clobbers
            .extend(std::iter::repeat_n(term_clobbers, term_insts.insts.len()));
        let term_location = dfg
            .block_terminator(block)
            .and_then(|id| dfg.inst_data(id).loc.clone());
        for mi in term_insts.insts {
            self.vcode.push_inst_loc(mi, term_location.clone());
        }

        if dfg.term_kind(block) == Some(forge_ir::TermKind::Return)
            && let Some(vb) = self.vcode.block_mut(vblock_id)
        {
            vb.is_return_block = true;
        }

        Ok(())
    }

    pub(crate) fn get_or_alloc_xreg(&mut self, val: Value, class: RegClass) -> XReg {
        if let Some(xreg) = self.value_to_xreg.get(val).copied() {
            xreg
        } else {
            let xreg = self.ctx.alloc_xreg(class);
            self.value_to_xreg.insert(val, xreg);
            xreg
        }
    }

    // ── S6: 树型匹配 树匹配（逆序预扫）──

    /// 块内逆序预扫：对每条尚未 consumed 的指令，按 `patterns()` 的裁决序
    /// （Op 节点数降 / when 叶子数降 / 声明序升）试匹配，首个结构 + `when` + 扩展条件
    /// 全中者生效。命中后内部节点指令并入 `consumed`（前向循环跳过）、
    /// 根指令 → (模式名, 叶值 DFS 序) 写入 `roots` 供前向循环分发。
    #[allow(clippy::too_many_arguments)]
    fn scan_patterns(
        &self,
        block: Block,
        block_data: &BlockData,
        dfg: &DataFlowGraph,
        use_lists: &UseLists,
        patterns: &'static [PatternSpec],
        consumed: &mut HashSet<Inst>,
        roots: &mut SecondaryMap<Inst, (String, Vec<Value>)>,
    ) {
        for &ii in block_data.inst_order.iter().rev() {
            if consumed.contains(&ii) {
                continue;
            }
            let inst = &dfg.inst_data(ii);
            for spec in patterns {
                if spec.op != inst.opcode
                    || inst.operands.len() != spec.args.len()
                    || !spec.is_available(&self.ctx.target_features)
                {
                    continue;
                }
                let mut leaves: Vec<Option<Value>> = vec![None; spec.var_count as usize];
                let mut internals: Vec<Inst> = Vec::new();
                let matched = inst
                    .operands
                    .iter()
                    .zip(spec.args.iter())
                    .all(|(&operand, term)| {
                        match_pat_term(
                            dfg,
                            self.ctx.constant_pool.as_ref(),
                            use_lists,
                            block,
                            operand,
                            term,
                            &mut leaves,
                            &mut internals,
                        )
                    });
                if !matched {
                    continue;
                }
                // 结果地址还有返回处的机器级使用，未出现在 IR use-lists 中。
                // 不能融合掉它的唯一 SSA 定义，让后续回送读取未定义的 XReg。
                if self.entry_sret_value.is_some_and(|value| {
                    internals
                        .iter()
                        .any(|id| dfg.inst_data(*id).results.contains(&value))
                }) {
                    continue;
                }
                // 根指令派生属性上的 `when`（与 lowering 规则 __attr 语义一致）。
                // 模式还可以查询被匹配子树中唯一的比较指令条件码（`cond`）：
                // 例如 `Iadd(x, Uextend(Icmp(a,b)))` 按无符号条件选择进位/借位序列。
                if let Some(when) = spec.when {
                    let attr = |name: &str| {
                        if matches!(name, "cond" | "cmp_width") {
                            for &inner in &internals {
                                let inner_inst = dfg.inst_data(inner);
                                if matches!(inner_inst.opcode, Opcode::Icmp | Opcode::Fcmp) {
                                    if name == "cmp_width" {
                                        let tc = self.ctx.type_store.as_deref();
                                        return inner_inst.operands.first().and_then(|v| {
                                            dfg.value_type(*v).map(|t| type_width_bits(t, tc))
                                        });
                                    }
                                    return inner_inst.immediates.first().and_then(|im| match im {
                                        Immediate::IntCC(cc) => Some(i64::from(cc.code())),
                                        Immediate::FloatCC(cc) => Some(i64::from(cc.code())),
                                        _ => None,
                                    });
                                }
                            }
                        }
                        self.pattern_root_attr(dfg, inst, name)
                    };
                    if !eval_pat_pred(when, &attr) {
                        continue;
                    }
                }
                consumed.extend(internals);
                roots.insert(
                    ii,
                    (
                        spec.name.to_string(),
                        leaves.into_iter().map(|o| o.unwrap()).collect(),
                    ),
                );
                break;
            }
        }
    }

    /// S6：根指令的派生属性（镜像生成器 `gen_lowering_attrs` 的 `__attr`）——
    /// 类型从 IR 值推导（`dfg.value_type`，与生成代码经 `ctx.desc_of`
    /// 推导同值）。模式根为算术 op，`cond`/`imm0` 恒 None → 走 `_ => None`。
    fn pattern_root_attr(
        &self,
        dfg: &DataFlowGraph,
        inst: &Instruction,
        name: &str,
    ) -> Option<i64> {
        let tc = self.ctx.type_store.as_deref();
        let r0 = inst.results.first().and_then(|v| dfg.value_type(*v));
        let o0 = inst.operands.first().and_then(|v| dfg.value_type(*v));
        let o1 = inst.operands.get(1).and_then(|v| dfg.value_type(*v));
        match name {
            "rd" => r0.map(|t| type_width_bits(t, tc)),
            "rs1_width" => o0.map(|t| type_width_bits(t, tc)),
            "rs2_width" => o1.map(|t| type_width_bits(t, tc)),
            "rd_vec" => r0.and_then(|t| type_vec_bytes(t, tc)),
            "rs1_vec" => o0.and_then(|t| type_vec_bytes(t, tc)),
            "elem" => r0.map(|t| type_elem_id(t, tc)),
            _ => None,
        }
    }
}

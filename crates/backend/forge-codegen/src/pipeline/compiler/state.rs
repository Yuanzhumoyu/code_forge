//! 从 `compiler.rs` 拆出（v25 M4：逐字搬移，不改行为）。

use crate::machine::target::TargetMachine;
use crate::pipeline::alloc_config::RegAllocConfig as NewRegAllocConfig;
use crate::pipeline::alloc_result::AllocResult;
use crate::pipeline::regalloc_bt::BacktrackingAllocator;
use crate::{IrError, LowerCtx, MachineInst, VBlockId, VCode};
use forge_abi::RegRef;
use forge_ir::entity::map::SecondaryMap;
use forge_ir::*;
use std::collections::HashMap;

pub(crate) struct CompileState<I: MachineInst> {
    pub(crate) saved_registers: forge_isa_runtime::machine::saved_registers::SavedRegisters,
    pub(crate) fixed_saved_registers: forge_isa_runtime::machine::saved_registers::SavedRegisters,
    pub(crate) frame_base: forge_isa_runtime::machine::stack::StackBase,
    /// 目标帧栈增长方向（从 `TargetFrameLowering::stack_growth()` 捕获，供局部槽与 spill 坐标共享）。
    pub(crate) stack_growth: forge_isa_runtime::machine::frame::StackGrowth,
    pub(crate) diagnostics: crate::pipeline::trace::FunctionDiagnostics,
    pub(crate) vcode: VCode<I>,
    /// XReg → 微指令寄存器字段映射（与 vcode 的指令序列平行）。
    /// 由各指令包的 inst_ops 聚合；分配器按此构建活区间并回写字段。
    /// 本函数的符号名（诊断用：`FORGE_DUMP_ALLOC` 的分段标题与过滤都靠它）。
    pub(crate) fn_name: forge_ir::ImmStr,
    pub(crate) inst_ops: Vec<smallvec::SmallVec<[crate::machine::lowering::OperandBind; 2]>>,
    /// 每条 vcode 指令的写死物理寄存器集（与 inst_ops/instructions 平行；
    /// 来自 lower 规则的 clobbers 声明，包级展开到包内每条指令）。
    pub(crate) inst_clobbers: Vec<Vec<forge_ir::RegClobber>>,
    /// 汇编搬入／逐出口捕获期间尚未消费的物理值，交给溢出编辑器保护。
    pub(crate) protected_regs: HashMap<usize, Vec<PReg>>,
    /// IR 值 → XReg 映射（v3 S2：`Value` 是密集句柄 ⇒ `SecondaryMap`，不哈希）。
    pub(crate) value_to_xreg: SecondaryMap<Value, XReg>,
    /// IR 块 → VCode 块映射（同理：`Block` 是密集句柄）。
    pub(crate) block_map: SecondaryMap<Block, VBlockId>,
    /// 块参数独立 XReg 与目标寄存器类；各入边按此表发并行拷贝。
    pub(crate) block_param_xregs: SecondaryMap<Block, Vec<(XReg, crate::prelude::RegClass)>>,
    pub(crate) ctx: LowerCtx,
    /// 机器静态的分配器配置（请求级缓存；`MachineCompiler` 跨函数共享）。
    pub(crate) regalloc_static:
        std::sync::Arc<crate::pipeline::alloc_config::RegAllocMachineStatic>,
    pub(crate) param_xregs: Vec<XReg>,
    pub(crate) entry_sret_value: Option<Value>,
    /// Alloca 指令 → 帧槽偏移（预扫描分配；lowering 时经 ctx.current_alloca_offset
    /// 供 `lea_off rd, alloca_offset` 规则取用）。`Inst` 是密集句柄 ⇒ `SecondaryMap`。
    pub(crate) alloca_offsets: SecondaryMap<Inst, i64>,
    /// **该函数的 `AbiPlan`**（v20 A3b 预备 / A6 fail-closed）：编译入口按 IR 签名 +
    /// 约定数据算出来，供发射侧（`CallLayout`）与 `FORGE_TRACE_ABI=1` 诊断使用。
    ///
    /// v20 A6 起**算不出来 = 编译错误**（不再留个 note 继续走旧路径）：每条发射路径都必须
    /// 有 plan，否则调用点/收参处会各自 fail-closed，错误消息离现场远，且"算不出来"容易被
    /// 误当成"这条签名能编"。缺口清单见 `docs/archive/calling-convention-redesign-plan.md` 的 A6。
    pub(crate) abi_plan: forge_abi::AbiPlan,
    /// v27 M2.5/S1：**内联汇编文本 → 机器指令**。由本 ISA 的 `TargetAssembler` 提供；
    /// ISA 没接汇编器时为 `None`（此时遇到 `InlineAsm` 就 fail-closed）。
    /// v27 M6-94：第二个参数 = **外部标签表**（inline asm 的 `label` 操作数：名字 → 块下标），
    /// 无外部标签时传空表（与旧行为一致）。
    /// 为什么存成闭包：`CompileState` 不能借住 `&M`（生命周期），而汇编器本身是
    /// `Arc<dyn TargetAssembler>`（`Send + Sync + 'static`）⇒ clone 一个 Arc 即可。
    pub(crate) asm_parse:
        Option<std::sync::Arc<dyn Fn(&str, &[(&str, Block)]) -> Option<Vec<I>> + Send + Sync>>,
    /// 合法化与展开共用目标汇编目录；不另存名字闭包与单一整数池。
    pub(crate) asm_registers: Option<crate::machine::inline_asm::AsmRegisterFile>,
}

impl<I: MachineInst + 'static> CompileState<I> {
    /// **纯值定义的死代码消除**（ISA 无关）。
    ///
    /// lowering 只为发射模板/占位符**实际引用**的操作数登记绑定；被规则当作立即数
    /// （`imm0`、`iconst` 等）消费、之后不再被任何指令读取的 IR 值，其物化
    /// （如 Iconst → `movabs`）是死定义。这里按 VCode 的读取关系把它们删掉：
    ///
    /// 保守判据（任一不满足就保留）：
    /// - `!has_side_effects()`（非 call/ret/branch/内存访问）且 `clobbers()` 为空；
    /// - `effects()` 只含 `Pure`（Read/Write/Custom/Trap 一律保留）；
    /// - 至少一个 `Def` 绑定，且每个 Def 字段 `settable`（写死物理字段可能被后续指令
    ///   隐式读取，不能删）；
    pub(super) fn new<M: TargetMachine<Inst = I>>(
        request: &crate::CompileContext<M>,
        func: &Function,
        module_sigs: Option<std::sync::Arc<forge_ir::ModuleSigs>>,
        abi_slots: Option<crate::pipeline::va_expand::AbiSlots>,
        abi: crate::pipeline::legalize::abi_projection::AbiProjection,
        diagnostics: crate::pipeline::trace::FunctionDiagnostics,
    ) -> Result<Self, IrError> {
        let machine = request.machine();
        let regalloc_static = request.regalloc_static()?;
        // 取一次读锁（v3 S3 读路径纪律）：本函数只读类型，内部不再逐次取锁。
        // 先从 func.types clone 出 TypeContext（Arc，O(1)）再取**一次快照**——守卫借的是
        // 这个局部，不与 func 的 &mut 借用冲突；快照交给 LowerCtx（lowering 期间类型表
        // 只读，生成代码不再逐指令取锁，见 v3 S3 余项①）。
        // v27 M2.5/S1：把本 ISA 的汇编器 clone 进来（闭包转 `Vec<I>`；无汇编器 ⇒ None）。
        let asm_parse: Option<
            std::sync::Arc<dyn Fn(&str, &[(&str, Block)]) -> Option<Vec<I>> + Send + Sync>,
        > = machine.assembler().map(|a| {
            let a = std::sync::Arc::clone(a);
            let f = move |text: &str, labels: &[(&str, Block)]| {
                a.parse_insts_with_labels(text, labels).ok()
            };
            std::sync::Arc::new(f)
                as std::sync::Arc<dyn Fn(&str, &[(&str, Block)]) -> Option<Vec<I>> + Send + Sync>
        });
        // 大多数函数没有汇编；只在需要时物化目录，避免逐函数复制整个寄存器文件。
        let asm_registers = func
            .dfg
            .insts()
            .any(|(_, d)| {
                matches!(
                    d.opcode,
                    Opcode::InlineAsm | Opcode::AsmBr | Opcode::AsmResult
                )
            })
            .then(|| {
                crate::machine::inline_asm::AsmRegisterFile::from_target(
                    machine.reg_info().as_ref(),
                )
            });
        let types_ctx = func.types.clone();
        let store = types_ctx.borrow();
        let mut ctx = LowerCtx::new();
        ctx.target_features = request.options().target_features().clone();
        ctx.relocation_model = request.options().relocation_model();
        ctx.object_format = request
            .options()
            .object_target()
            .map(|target| target.format());
        ctx.conv.planner = Some(request.call_planner());
        let entry_sret_value = abi.entry_sret_value;
        ctx.conv.materialized_calls = abi.calls;
        ctx.conv.layout = abi.entry;
        ctx.type_store = Some(store.clone());
        // 值/地址寄存器类与栈槽单位：全部由 TargetRegInfo 元数据提供
        //（DSL 从 [meta].value_gpr_width/addr_width/slot_bytes 生成）——
        // lowering 里不再出现 RegClass::GPR64/FPR64 字面量（1 字节寄存器 ISA
        // 的值池是 GPR(1)，写死 8 字节会生成不存在的类）。
        {
            let ri = machine.reg_info();
            ctx.value_gpr_class = ri.value_gpr_class();
            ctx.value_fpr_class = ri.value_fpr_class();
            ctx.addr_class = ri.addr_class();
            // 消费 `[reg.<name>].capabilities`：当目标显式声明了相互分离的纯 `Address`
            // 与纯 `Value` 可分配寄存器类（如 m68k `A0-A7` / `D0-D7`）时，自动将指针与
            // 整型标量路由至各自能力类；传统统一 GPR 架构保持零开销直通。
            let addr_caps =
                ri.classes_with_capability(crate::machine::isa_info::RegCapability::Address);
            let val_caps =
                ri.classes_with_capability(crate::machine::isa_info::RegCapability::Value);
            let alloc_caps =
                ri.classes_with_capability(crate::machine::isa_info::RegCapability::Allocatable);
            let addr_only = addr_caps
                .iter()
                .copied()
                .filter(|c| alloc_caps.contains(c) && !val_caps.contains(c))
                .max_by_key(|c| c.bits());
            let val_only = val_caps
                .iter()
                .copied()
                .filter(|c| alloc_caps.contains(c) && !addr_caps.contains(c))
                .max_by_key(|c| c.bits());
            if let (Some(addr_rc), Some(val_rc)) = (addr_only, val_only) {
                ctx.addr_class = addr_rc;
                ctx.value_gpr_class = val_rc;
            }
            ctx.slot_bytes = ri.slot_bytes();
            ctx.vector_tiers = ri.vector_tiers().to_vec();
            ctx.type_map = ri.type_map().to_vec();
        }
        // **调用约定装配**（v20）：名字解析（未注册 fail-closed）、约定级返回槽、函数级
        // plan（算不出 = 编译错误）、约定级破坏集、模块签名表——规则与消息都在
        // `pipeline/abi_setup.rs`，这里一个调用点。
        let abi_plan = crate::pipeline::abi_setup::setup_conv(
            &mut ctx,
            machine,
            request.abi_registry(),
            func,
            module_sigs,
            &diagnostics,
            Some(request.conv_clobbers_cache()),
        )?;

        // 固定保存与 ABI 保存槽统一布局；局部平移只包含实际位于 FP 下方的区域。
        // 所有阶段消费同一份槽表，不另用地址宽度预留 FP 间隙。
        let fl = request.frame_layout(ctx.conv.layout())?;
        ctx.callee_saved_bytes = fl.callee_saved_bytes;
        ctx.stack_slot_shift = fl.stack_slot_shift;
        ctx.min_frame = fl.min_frame;
        ctx.is_float_return = store
            .get_signature(func.signature)
            .returns
            .iter()
            .any(|t| ctx.reg_class_for(t).is_fp());
        ctx.constant_pool = Some(func.constants.clone());

        // **变参 ABI 槽**（v20 变参 V3）：保存区与 `va_list` 对象两段的深度由
        // `plan_abi_slots` 在编译入口算好（排在前端局部槽之下）并经 `abi_slots` 传进来——
        // 这里只**播种**：抬 `max_stack_bytes`（帧尺寸要覆盖它们）并记下序言 spill 用的
        // 保存区偏移。展开出来的 `StackAddr` 会让 lowering 自己再统计一次（同一组深度）。
        //
        // 连续保存区已作为固定保存前缀参与 frame_layout，不能在此再次平移局部区。
        if let Some(sl) = abi_slots {
            // 是否保存由计划决定；调用方 home 区不占本帧深度，不能以深度零判定无保存区。
            ctx.va_save_off = ctx
                .conv
                .layout()
                .and_then(|plan| plan.va_area.as_ref())
                .and_then(|va| va.save.as_ref())
                .filter(|save| save.size != 0)
                .map(|_| sl.save_off);
            if i64::from(ctx.stack_slot_shift) != sl.shift {
                return Err(crate::pipeline::frame_bounds::invalid(
                    "inconsistent local frame coordinates",
                ));
            }
            ctx.max_stack_bytes = ctx.max_stack_bytes.max(sl.max_depth);
        }
        Ok(Self {
            saved_registers: fl.saved_registers,
            fixed_saved_registers: fl.fixed_saved_registers,
            frame_base: fl.frame_base,
            stack_growth: machine.frame_lowering().stack_growth(),
            diagnostics,
            fn_name: func.name.clone(),
            vcode: VCode::new(),
            inst_ops: Vec::new(),
            inst_clobbers: Vec::new(),
            protected_regs: HashMap::new(),
            value_to_xreg: SecondaryMap::new(),
            block_map: SecondaryMap::new(),
            block_param_xregs: SecondaryMap::new(),
            ctx,
            regalloc_static,
            param_xregs: Vec::new(),
            entry_sret_value,
            alloca_offsets: SecondaryMap::new(),
            abi_plan,
            asm_parse,
            asm_registers,
        })
    }

    // ── Stage 6: Register Allocation ──

    pub(super) fn run_regalloc<M2: TargetMachine<Inst = I>>(
        &mut self,
        allocator: &BacktrackingAllocator,
        machine: &M2,
        fast_mode: bool,
    ) -> Result<AllocResult, IrError> {
        // 类表/拓扑/spill/scratch/SP/FP 是**机器**事实：生成器每次调用都会重建。
        // 复用请求（或 MachineCompiler 跨函数）缓存；逐函数只克隆 `Arc`，不做
        // HashMap/Vec 深拷贝。ABI 相关的 callee-saved/形参个数仍按本次请求计算。
        let static_config = &self.regalloc_static;

        // v20 A5-3 ④：callee-saved 是**约定事实**——有 plan 就用 plan 的（同一台机器
        // 换约定必须跟着换：sysv64 的 RDI/RSI 不是 callee-saved，win64 是）。谱里那份
        // 是无 plan（未注册约定 / 合成夹具）时的兜底。
        //
        // v20 A6 起**两类都喂**：GPR 与 FPR 各占一项（编号空间分开，免得 X8 与 V8 同号
        // 相撞）。FPR 那半只有在"发射侧能按类保存"之后才敢开——`callee_save` 角色已带类
        // 限定；保存槽按完整 plan 的精确宽度生成。缺任何一环，FPR 值都会跨调用被破坏。
        // v23 M5（C4）：**(类, 号) 一张表** —— 以前这里按类分成两条平行 `Vec<u32>`，
        // 消费端"只比号不比类"（GPR 号与 FPR 号互相误判）。现在类随号一起走。
        let callee_saved: Vec<(forge_ir::RegClass, u32)> = match self.ctx.conv.layout() {
            Some(cl) => cl
                .callee_saved
                .regs
                .iter()
                .map(|r| (r.class, r.slot))
                .collect(),
            // 无 plan（未注册约定/合成夹具）：v21 W9 删除谱面 callee-saved 两键之后这里
            // 没有兜底表可读——按 A6 的口径，没有 plan 的签名在更早的入口就 fail-closed，
            // 因此空表即可（保持"不静默用别家寄存器名"的纪律）。
            None => Vec::new(),
        };

        // 全架构对称叶子判定：函数体内无调用即视为叶子函数，统一优先分配
        // caller-saved 并启用入口参数零拷贝与按需 callee-saved 保存过滤。
        // 下方 `entry_arg_srcs` 已完整涵盖直接寄存器参数、`Indirect` 指针参数及
        // `sret`/`context`/`variadic` 隐藏入口源，避免收参前踩踏未消费的入参寄存器。
        let is_leaf = !self
            .vcode
            .blocks()
            .any(|block| block.instructions.iter().any(|inst| inst.is_call()));

        let reg_info = NewRegAllocConfig {
            topology: std::sync::Arc::clone(&static_config.topology),
            diagnostics: self.diagnostics.clone(),
            classes: std::sync::Arc::clone(&static_config.classes),
            sp_reg: static_config.sp_reg,
            fp_reg: static_config.fp_reg,
            callee_saved,
            is_leaf,
            protected_regs: self.protected_regs.clone(),
            scratch_regs: std::sync::Arc::clone(&static_config.scratch_regs),
            ranked_candidates: std::sync::Arc::clone(&static_config.ranked_candidates),
            fast_mode,
            param_xregs: self.param_xregs.clone(),
            // 寄存器参数数 = **布局里在寄存器里落一个值的形参个数**（v20 A5-3：谱面的
            // `[abi.arg_class]` 已删除，不再用"int 参数槽上限"这个生成期近似——
            // `Indirect { reg: Some(..) }` 也要算：by-ref 的指针在寄存器里、被调方还要把 `[ptr]` 的值
            // load 进自己的形参寄存器——不预分配就会走"spilled ⇒ 不收参"（实测宽向量 by-ref 全 0）。
            param_reg_count: self
                .ctx
                .conv
                .layout()
                .map(|cl| {
                    cl.args
                        .iter()
                        .filter(|a| {
                            // 受支持的落点 = 单寄存器 / 带指针的间接（v23 M2：走访问器，
                            // 不再穷举运行时镜像的枚举）。
                            a.place.as_reg().is_some() || a.place.indirect_ptr().is_some()
                        })
                        .count()
                })
                .unwrap_or(0),
            // **入口实参寄存器**：把这些物理号告诉分配器，让形参的 home 回避它们。
            // 收参是一串 `mov home, abi_src`（home 是运行期值），若某个 home 恰好是
            // 后面某个形参的 abi_src，先收的 mov 会踩掉后收的源——生成期排不出安全
            // 顺序，所以在分配期回避（见 `RegAllocConfig::entry_arg_srcs`）。
            // **带类**：GPR 与 FPR 的编号空间独立，混在一起会互相拉黑。
            // 用 `PReg`（号 + 类）表达这对事实，而不是裸元组。
            entry_arg_srcs: self
                .ctx
                .conv
                .layout()
                .map(|cl| {
                    cl.args
                        .iter()
                        .filter_map(|a| {
                            a.place
                                .as_reg()
                                .or_else(|| a.place.indirect_ptr())
                                .map(RegRef::preg)
                        })
                        // 隐式结果指针与隐藏入口源在序言之后才捕获，收用户参数时必须保护。
                        .chain(
                            cl.hidden
                                .sret
                                .iter()
                                .filter_map(forge_abi::PointerLoc::as_reg)
                                .map(RegRef::preg),
                        )
                        .chain(cl.hidden.context.iter().map(RegRef::preg))
                        .chain(cl.hidden.variadic.iter().map(|meta| meta.reg.preg()))
                        .collect()
                })
                .unwrap_or_default(),
            param_entry_srcs: self
                .ctx
                .conv
                .layout()
                .map(|cl| {
                    cl.args
                        .iter()
                        .map(|a| a.place.as_reg().map(RegRef::preg))
                        .collect()
                })
                .unwrap_or_default(),
        };

        // **折入绑定表：把值的描述类折进 `OperandBind` 一次（v24 M2 起描述已单一来源）。**
        //
        // 以前两个回填点各自把这张表推成"值宽类"，**且口径不同**：
        // `compiler.rs` 主回填走 `ctx.reg_class_for(ty)`（ISA 类型映射），
        // `emission.rs` 的 spill 回填走 `forge_ir::RegClass::from_type_id(ty)`。
        // 现场只有一处是对的、另一处是兜底——同一件事两种写法。现在在这里折成
        // `OperandBind::class`，两个回填点读同一个值。
        // 不再被读（写入面仍留在 lowering 期作草稿，见方案 §13 的余项）。
        for slot in self.inst_ops.iter_mut() {
            for bind in slot.iter_mut() {
                if let Some(d) = self.ctx.desc_of(&bind.vreg) {
                    // 类**就是描述里的类**（`set_value_desc` 的唯一推导处算好）——
                    // 不再由这里"从类型再推一次"（那正是两处口径分叉的来源）。
                    bind.class = Some(d.class);
                }
            }
        }

        // **v23 M4 收敛守卫**：旁表（`inst_ops`）与指令的**操作数表**必须逐条对齐。
        //
        // 批次 C 要删掉旁表，这条断言就是"删了以后行为不变"的判据——现在先当守卫跑起来。
        // 只对拍 `(field, role)`：旁表里存的是**虚拟寄存器**，而字段里放的是**占位物理
        // 寄存器**，两者本就不相等（让字段占位携带 vreg 号是批次 C 的前置条件，见方案 §13）。
        //
        // 判据的意义：`map_reg_field(xreg, inst, field, is_def)` 的 `(field, is_def)` 必须
        // 能在该指令的操作数表里找到同字段同角色的项；找不到就说明"旁表说的落点"与
        // "指令形状表说的落点"已经分叉——regalloc 会按旁表分配、发射按形状表回填。
        #[cfg(debug_assertions)]
        {
            use crate::machine::inst::OperandRole;
            let mut gi = 0usize;
            for block in self.vcode.blocks() {
                for inst in &block.instructions {
                    if let Some(slot) = self.inst_ops.get(gi) {
                        let ops = inst.operands();
                        for bind in slot.iter() {
                            let (xr, field) = (&bind.vreg, bind.field);
                            let want = bind.role;
                            let hit = ops.iter().any(|o| {
                                usize::from(o.field) == usize::from(field) && o.role == want
                            });
                            assert!(
                                hit,
                                "v23 M4：旁表与操作数表分叉——第 {gi} 条指令的字段 {field} \
                                 被登记为 {want:?}（vreg {}），但操作数表里没有这一项：{ops:?}",
                                xr.index()
                            );
                            // **多类槽的值宽类来源：可见但不强制**（v23 M4，2026-10-11 实测）。
                            //
                            // 形状表说该字段是**多类槽**（`class == None` = 宽度由运行期决定）
                            // 时，回填用的是绑定带的类；绑定没带（值描述表里没有这个 vreg
                            // 的记录）就退到 vreg 的**池宽类**。
                            //
                            // 实测：确实存在这种绑定（如 `test_jit_agg_by_value_stack_sysv64`
                            // 第 15 条指令、riscv 侧也有）——但这是**既有**行为：改动前的两个
                            // 回填点同样先查值描述、查不到就退池宽类，所以 M4 没有改变
                            // 它。这里**断言**会过强（等于要求代码具备它从来没有的性质），
                            // 因此改成**可观测**：`FORGE_TRACE_M4=1` 时报出来，留存量级。
                            if let Some(op) = ops
                                .iter()
                                .find(|o| o.field == bind.field && o.role == bind.role)
                                && op.class.is_none()
                                && bind.class.is_none()
                                && self.diagnostics.enabled(crate::Trace::Binding)
                            {
                                eprintln!(
                                    "[m4] 多类槽字段 {} 的 vreg {} 没有值宽类记录 ⇒ 回填退池宽类\
                                     （第 {gi} 条指令，指令形状：{ops:?}）",
                                    bind.field,
                                    xr.index()
                                );
                            }
                        }
                        // **旁表条数不是从形状表推导出来的（2026-10-11 实测，两次修正）**：
                        //
                        // - InOut 字段（如 x86 `add dst, src` 的 dst）在操作数表里**同时**进
                        //   `uses` 与 `defs`，但旁表里它可能 **0 条**（该槽是物理寄存器占位、
                        //   不参与 vreg 映射）或 **1 条 Def**（vreg 绑定）——实测两种都有。
                        // - 因此"删掉 `is_def`、一律按表派生角色"会把这些情况变成 use+def 各一条，
                        //   **改变 regalloc 的活区间口径**（属行为变更，不是纯重构）。
                        //
                        // 这里只钉一条**可证伪的**事实：旁表条数不得为形状表里该字段出现次数的
                        // 函数以外的值——即 InOut 字段最多 1 条（0 或 1），普通字段最多 1 条。
                        // 真正的判据仍是上面那条子集关系；本块是"改动会被看见"的哨兵。
                        for op in ops.iter() {
                            let in_uses = ops
                                .iter()
                                .any(|o| o.field == op.field && o.role == OperandRole::Use);
                            let in_defs = ops
                                .iter()
                                .any(|o| o.field == op.field && o.role == OperandRole::Def);
                            if in_uses && in_defs {
                                let n = slot.iter().filter(|b| b.field == op.field).count();
                                assert!(
                                    n <= 1,
                                    "v23 M4：InOut 字段 {} 的旁表条数 {n} > 1（实测契约是 0 或 1）\
                                     ——旁表语义变了，请当行为变更处理：{slot:?}",
                                    op.field
                                );
                            }
                        }
                    }
                    gi += 1;
                }
            }
        }

        let alloc_result = allocator.allocate_named(
            self.fn_name.as_str(),
            &self.vcode,
            &reg_info,
            &self.inst_ops,
            &self.inst_clobbers,
        )?;
        // O0 FastAlloc 模式跳过二次 scratch 释放试分配以最大化编译吞吐。
        let mut alloc_result = if reg_info.fast_mode {
            alloc_result
        } else {
            super::regalloc_trial::release_gpr_scratch(
                allocator,
                self.fn_name.as_str(),
                &self.vcode,
                &reg_info,
                &self.inst_ops,
                &self.inst_clobbers,
                alloc_result,
            )
        };
        // 全架构对称按需保存：分配后只保存实际用到或被规则 clobber 命中的
        // callee-saved 寄存器（Outside 由序言补齐 `callee_saved_bytes` 差额；
        // Inside 的保存槽位于已分配帧顶 `prefix = fixed_saved_depth` 之下，
        // 过滤后序言/尾声仅读写活跃保存槽，且纯叶子函数可直接命中 `omit_frame`）。
        if let Some(plan) = self.ctx.conv.layout() {
            let topology = static_config.topology.as_ref();
            let filtered = {
                let assignments = &alloc_result.assignments;
                let clobbers = &self.inst_clobbers;
                crate::pipeline::frame_layout::saved_registers_for_used(
                    machine,
                    plan,
                    self.fixed_saved_registers.depth(),
                    topology,
                    |preg| {
                        assignments
                            .iter()
                            .flatten()
                            .any(|assigned| topology.conflicts(*assigned, preg))
                            || clobbers
                                .iter()
                                .flatten()
                                .any(|clobber| topology.affects(*clobber, preg))
                    },
                )?
            };
            self.saved_registers = filtered;
        }
        // 分配器不重新推导保存义务；所有帧机制共用分配前建立的槽布局。
        alloc_result.saved_registers = self.saved_registers.clone();
        alloc_result.fixed_saved_registers = self.fixed_saved_registers.clone();
        // v20 A3b-2b：把中性调用布局一并交给帧件（序言/尾声只拿到 AllocResult）。
        alloc_result.call_layout = self.ctx.conv.layout.clone();
        // 原始 ABI outgoing 区大小；spill 起点由整帧布局独立对齐。
        alloc_result.stack_arg_bytes = self.ctx.max_stack_arg_bytes;
        // rbp 之下的字节数（spill 基点）：与 emission 同一来源（frame_layout_info），
        // 否则 move_args 收 spilled 参数与 spill 编辑按不同基点寻址（v27 M6-95）。
        alloc_result.callee_saved_bytes = i64::from(self.ctx.callee_saved_bytes);
        // 寄存器保存区 / 对象槽偏移（v20 变参 V3）：序言 spill 用前者。
        alloc_result.va_save_off = self.ctx.va_save_off;
        // 帧顶保存区字节数（v20 V7）：fp-inside 的存取机制要按它把自己的偏移减掉一份。
        // 参数字节宽（IR 类型 size_bytes）——@move_args 的 by-ref 宽向量收参按
        // 真实字节宽分派 32B/64B load 变体。寄存器类宽对 >128 位向量恒为
        // VEC(32)（reg_class_for），无法区分 V256/V512：旧实现用 __pv.width()
        // 使 64B 分支永不可达 → V512 收参只 load 32B（WA-37 D5）。
        alloc_result.param_bytes =
            self.param_xregs
                .iter()
                .map(|v| {
                    self.ctx
                        .desc_of(v)
                        .and_then(|d| self.ctx.type_store.as_ref().map(|s| s.size_bytes(d.ty)))
                        // 不让大对象大小经窄化截断后伪装成一个可搬运的小参数。
                        .map(|b| {
                            u16::try_from(b).map_err(|_| {
                            IrError::capability("ABI_ENTRY_OBJECT_SIZE", format!(
                                "entry parameter object size exceeds representation: {b} bytes"
                            ))
                        })
                        })
                        .unwrap_or(Ok(0))
                })
                .collect::<Result<Vec<_>, _>>()?;

        // 分配后回写：按 inst_ops 把 XReg 的分配结果填入微指令寄存器字段（物理 Reg）
        let mut global_inst = 0usize;
        for block in self.vcode.blocks_mut() {
            for inst in block.instructions.iter_mut() {
                if let Some(slot) = self.inst_ops.get(global_inst) {
                    for bind in slot.iter() {
                        let (xreg, field_idx) = (bind.vreg, bind.field);
                        if let Some(preg) = alloc_result.preg(xreg) {
                            // class：值宽类已由上面的折入步骤写进绑定（原实现现场从
                            // 值描述推，与 emission 的 spill 回填口径不同）；
                            // `None`（该 vreg 没有类型记录）退到 vreg 自身类。
                            let cls = bind.class.unwrap_or_else(|| xreg.class());
                            inst.set_reg_field(field_idx as usize, preg, cls)?;
                        }
                    }
                }
                global_inst += 1;
            }
        }
        let _ = std::mem::take(&mut self.param_xregs); // param_xregs 现在由 alloc_result 管理

        // 回写自检服从请求策略（仅 Auto 取决于构建模式）：字段里的寄存器
        // 必须来自"分配结果"或"溢出编辑"，不许停在 lowering 期的占位寄存器上。
        if self.diagnostics.options().verify_fields().enabled() {
            crate::pipeline::field_check::verify_field_bindings(
                self.fn_name.as_str(),
                &self.vcode,
                &self.inst_ops,
                &alloc_result,
                &reg_info.topology,
            )?;
        }
        // 槽初始化检查独立于字段检查；序言写槽尚未全量建模，默认关闭。
        if self.diagnostics.options().verify_spill_init() {
            crate::pipeline::spill_init::verify_spill_init(
                self.fn_name.as_str(),
                &self.vcode,
                &alloc_result,
            )?;
        }
        Ok(alloc_result)
    }

    /// 判定本函数是否满足架构无关的「纯叶子无帧快路径」安全条件：
    /// 零调用、零内联汇编、零保存寄存器、零局部槽/栈对象、零 spill、零变参、零栈参数，
    /// 且 VCode 中无任何指令直接读写 FP/SP 物理寄存器。
    pub(super) fn can_omit_frame(
        &self,
        func: &Function,
        alloc_result: &AllocResult,
        has_stack_objects: bool,
    ) -> bool {
        if func.attributes.contains(FunctionAttributes::NO_FRAME)
            || has_stack_objects
            || self.ctx.max_stack_bytes != 0
            || self.ctx.max_stack_arg_bytes != 0
            || self.ctx.va_save_off.is_some()
            || alloc_result.saved_registers.bytes() != 0
            || alloc_result.frame_info.spill_area_size != 0
        {
            return false;
        }
        let Some(cl) = self.ctx.conv.layout() else {
            return false;
        };
        if cl.va_area.is_some() || !cl.hidden.variadic.is_empty() {
            return false;
        }
        if !cl
            .args
            .iter()
            .all(|a| a.place.as_reg().is_some() || a.place.indirect_ptr().is_some())
        {
            return false;
        }
        if !cl.hidden.sret.as_ref().is_none_or(|p| p.as_reg().is_some()) {
            return false;
        }
        if func.dfg.blocks().any(|(_, b)| {
            b.inst_order.iter().any(|&ii| {
                matches!(
                    func.dfg.inst_data(ii).opcode,
                    Opcode::InlineAsm | Opcode::StackAddr
                )
            })
        }) {
            return false;
        }
        let topology = self.regalloc_static.topology.as_ref();
        let sp_reg = self.regalloc_static.sp_reg;
        let fp_reg = self.regalloc_static.fp_reg;
        // 固定保存寄存器（如链接寄存器 LR/RA 或 FP）若被分配或被指令显式/隐式破坏，
        // 则不可省略序言保存。
        let fixed_regs: smallvec::SmallVec<[forge_ir::PReg; 4]> = self
            .fixed_saved_registers
            .slots()
            .iter()
            .map(|s| s.reg)
            .collect();
        if self.inst_clobbers.iter().flatten().any(|clobber| {
            fixed_regs
                .iter()
                .any(|&fixed| topology.affects(*clobber, fixed))
        }) {
            return false;
        }
        for block in self.vcode.blocks() {
            for inst in &block.instructions {
                if inst.is_call() {
                    return false;
                }
                for op in inst.operands() {
                    if let (Some(slot), Some(class)) = (op.slot, op.class) {
                        let preg = forge_ir::PReg::new(slot, class);
                        if sp_reg.is_some_and(|sp| topology.conflicts(preg, sp))
                            || fp_reg.is_some_and(|fp| topology.conflicts(preg, fp))
                            || fixed_regs
                                .iter()
                                .any(|&fixed| topology.conflicts(preg, fixed))
                        {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }
}

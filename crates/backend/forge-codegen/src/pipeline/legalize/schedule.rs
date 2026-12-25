//! 合法化批次编排：地址索引先规范化，宽值拆分后才进行最终物化。
//!
//! 批次次序与理由仍在下面逐条注释里（v23 收尾 M7 修正的 ABI 槽时机）；
//! `compiler` 只负责"什么时候调用它"，不再持有批次细节。
//!
//! 返回：需要继续编译的函数副本（没改写 ⇒ `None`，调用方用原函数）与 ABI 槽。

use std::sync::Arc;

use crate::IrError;
use crate::machine::target::TargetMachine;
use crate::pipeline::va_expand::AbiSlots;
use forge_ir::{Function, ModuleSigs};

/// 合法化产物。
pub(crate) struct Output {
    pub(crate) stack_objects: Vec<super::stack_objects::ObjectSlot>,
    pub(crate) abi: super::abi_projection::AbiProjection,
    /// 就地改写后的副本（`None` = 没有任何 pass 需要改写，调用方继续用原函数）。
    pub(crate) func: Option<Function>,
    /// 变参 ABI 槽（排布在聚合族之后；`None` = 本函数没有变参）。
    pub(crate) abi_slots: Option<AbiSlots>,
}

/// 跑完整合法化批次。
///
/// `verify` = 是否在合法化之后跑**完整** [`forge_ir::Verifier`]（v31：取代旧的
/// "只跑 use-lists"——GEP 展开的 `add ptr, i64` 由 `type_rule = "binop_ptr_off"`
/// 正式承认，不再需要"verify 不跑"的例外）。
pub(crate) fn run<M: TargetMachine>(
    request: &crate::CompileContext<M>,
    func: &Function,
    module_sigs: Option<Arc<ModuleSigs>>,
    verify: bool,
    diagnostics: &crate::pipeline::trace::FunctionDiagnostics,
) -> Result<Output, IrError> {
    let machine = request.machine();
    let registry = request.abi_registry();
    // 可变的 IR 副本：聚合 store/参数展开（agg_expand）需要 &mut Function。
    // 展开后读取 func_ref（Stage 4+ 全部只读原函数；S6 的树型 树型匹配
    // 匹配发生在 lowering 驱动内逐块预扫，不需要在编译期克隆整个 Function）。
    //
    // **合法化前的 IR dump**（`FORGE_TRACE_IR=1`）：verifier 只在合法化**之后**跑，
    // 出了违例时"是前端就错、还是某个 pass 改坏"完全看不出来——两段都打出来才能二分
    // （2026-11-02：`dyn_u128` 的 `LoadAddrNotPointer`/`CallInvalidTarget` 就靠它定位）。
    // 配置已在请求入口解析；合法化只查询类型化追踪点，不再读取环境开关。
    if diagnostics.enabled(crate::Trace::Ir) {
        eprintln!(
            "[forge] 合法化前 IR：fn {}\n{}",
            func.name,
            forge_ir::text::TextExt::to_text(func, &forge_ir_forge_text::ForgePrint)
                .expect("print")
        );
        dump_non_pointer_mem_ops("合法化前", func);
    }
    let needs_agg_expand = crate::pipeline::agg_expand::needs_agg_expand(func)
        || func
            .dfg
            .insts()
            .any(|(_, i)| i.opcode == forge_ir::Opcode::Alloca);
    let mut func_owned: Option<Function> = needs_agg_expand.then(|| func.clone());

    // **变参 IR 展开**（v20 变参 V3/V6）：`VaStart`/`VaArg` 在这里展开成显式 IR——按 plan 的
    // 形状数据（字段布局 + 保存区 + 取参规则）跑同一套算法，理由见 `pipeline/va_expand.rs`。
    //
    // 时机：与聚合展开同一处（**必须**在 `CompileState::new` 之前——它克隆常量池；展开会
    // 往池里插常量），也在 lowering 之前。
    //
    // **ABI 槽（保存区 + `va_list` 对象）的排布时机（v23 收尾 M7 修正）**：它必须排在
    // 前端局部槽之下，深度靠扫 IR 得到。**扫的必须是合法化之后的 IR**——聚合族 pass 会
    // 新增 `Alloca`（聚合槽），若在它们之前排定，lowering 看到的局部区更大 ⇒ 新槽可能
    // 落进 ABI 槽区（症状：字段各自读对、一起用就错、每次运行还不同）。所以：
    //
    // ```text
    //   聚合边界 → VaArg 读取 → 整数合法化 → plan_abi_slots → VaStart 初始化
    // ```
    //
    // 读取不依赖帧槽，必须先成为普通访存供宽值拆分；初始化依赖扫描结果，随后补上。
    let mut abi_slots: Option<AbiSlots> = None;
    let mut stack_objects = Vec::new();
    let mut abi = super::abi_projection::AbiProjection::default();
    let mut va_pending: Option<(
        forge_isa_runtime::machine::call_layout::VaInfo,
        i64, // stack_slot_shift
        forge_isa_runtime::machine::stack::StackBase,
        u32, // entry_offset
    )> = None;
    if crate::pipeline::va_expand::has_va_op(func) {
        match crate::pipeline::va_expand::va_info_for_expansion(
            machine,
            registry,
            func,
            module_sigs.clone(),
            diagnostics,
        )? {
            Some((va, layout)) => {
                let fl = crate::pipeline::frame_layout::frame_layout_info(machine, Some(&layout))?;
                va_pending = Some((
                    va,
                    i64::from(fl.stack_slot_shift),
                    fl.frame_base,
                    fl.entry_offset,
                ));
                // 变参也要就地改写 IR ⇒ 需要有可变的副本（与聚合展开同一份）。
                func_owned.get_or_insert_with(|| func.clone());
            }
            None => {
                return Err(IrError::capability(
                    "VA_SHAPE_MISSING",
                    format!(
                        "变参：函数 `{}` 用了 VaStart/VaArg，但它的约定没声明 `hidden.va_list`\
                         （`va_list` 的形状）——变参需要形状数据，生成器不再有专用臂",
                        func.name
                    ),
                ));
            }
        }
    }

    // Stage 0.5: 聚合对象快照与精确字节物化。必须在 CompileState 创建**之前**
    // 执行：CompileState 克隆 func 的常量池，若先建 state 再展开，新常量
    // 只进 func_owned 副本的池，lowering 读 state 里旧池（idx 错位 → 0）。
    crate::pipeline::legalize::ensure_scalar_owned(machine, func, &mut func_owned);
    if let Some(f) = func_owned.as_mut() {
        // 在任何使用点展开之前冻结输入聚合 load；各批次不得重复读取外部对象。
        super::aggregate_snapshot::capture_loads(f)?;
        // **合法化单一驱动**（v23 M6）：定序、依赖传递与"改了什么"都收在驱动里。
        // 聚合按值传参来自请求约定的整签名计划：前缀寄存器占用、隐藏参数和栈偏移
        // 同时计算，再由物化相选择寄存器拆段、调用方副本或栈字节。约定名解析失败 ⇒ fail-closed
        //（与 `abi_setup::setup_conv` 同口径）。
        let agg_conv = crate::pipeline::conv_registry::resolve(registry, &f.calling_convention)?;
        let mut lctx = crate::pipeline::legalize::LegalizeCtx::new(
            machine,
            registry,
            agg_conv,
            diagnostics.clone(),
        );
        lctx.module_sigs = module_sigs;
        lctx.plan_cache = Some(request.plan_cache().clone());
        lctx.target_features = request.options().target_features().clone();
        lctx.relocation_model = request.options().relocation_model();
        lctx.object_format = request
            .options()
            .object_target()
            .map(|target| target.format());
        let mut changes = crate::pipeline::legalize::LegalizeDriver::scalar().run(f, &mut lctx)?;
        // ① 聚合族先跑（不含 va）：它新增 `Alloca` ⇒ 必须在 ABI 槽排布前落定。
        changes.merge(
            crate::pipeline::legalize::LegalizeDriver::with_aggregates_except_va()
                .run(f, &mut lctx)?,
        );
        // 取参计算不需要 ABI 帧槽，先展开为普通访存再进行宽值拆肢。
        // VaStart 只提供列表地址，仍留到槽扫描之后；新增聚合读取快照也参与扫描。
        if let Some((va, ..)) = &va_pending {
            let before = crate::pipeline::agg_expand::IrSize::of(f);
            let count = crate::pipeline::va_expand::expand_arguments(f, va, &mut lctx.agg_slots)?;
            if diagnostics.enabled(crate::Trace::Aggregate) {
                eprintln!("[forge] 变参读取展开：{count} 条");
            }
            changes.merge(crate::pipeline::agg_expand::IrSize::of(f).delta_to(before, false));
        }
        // 向量拆 lane 必须在 ABI 边界物化后；产生的标量运算再经过同一语义合法化。
        // 标量批幂等，不能让新产生的除法、转换或位宽绕过共享规则。
        if super::vector_scalarize::needed(machine, f) {
            changes.merge(super::vector_scalarize::expand(f, machine)?);
            changes.merge(super::LegalizeDriver::scalar().run(f, &mut lctx)?);
        }
        // **①.5 宽值批**：必须在**聚合批之后**（跨界宽值已由计划相/聚合批改写成
        // 按引用指针、sret 缓冲或向量槽），在**收尾批之前**（物化相要看到已拆肢的
        // load/store）。见 `LegalizeDriver::wide` 的说明与 `WA-52`。
        changes.merge(super::LegalizeDriver::addresses().run(f, &mut lctx)?);
        changes.merge(crate::pipeline::legalize::LegalizeDriver::wide().run(f, &mut lctx)?);
        // **② 排 ABI 槽**：此时才扫 IR——深度里已含聚合族新建的槽（见上方时机注释）。
        if let Some((va, shift, base, entry_offset)) = va_pending.take() {
            let slots = crate::pipeline::va_expand::plan_abi_slots(
                f,
                &va,
                crate::machine::target::TargetMachine::reg_info(machine).slot_bytes() as u32,
                shift,
                base,
                entry_offset,
            )?;
            abi_slots = Some(slots);
            lctx.va = Some((va, slots));
            // **③ 初始化 va_list**（读取已在宽值合法化前展开）。
            changes.merge(crate::pipeline::legalize::LegalizeDriver::va_only().run(f, &mut lctx)?);
        }
        // ④ 收尾物化：GEP 已按指针位宽展开，物化须等 va 登记完位置。
        changes.merge(crate::pipeline::legalize::LegalizeDriver::finalize().run(f, &mut lctx)?);
        // 所有创建私有槽的 pass 都已完成，再统一落实实际地址对齐。
        // 同一个对象在 ABI 预扫描与此展开中使用相同预留量；这里只替换它的取址方式。
        // va/finalize 可另建对象，最终 lowering 仍扫描全部槽和 va 的固定 StackAddr。
        stack_objects = super::stack_objects::expand(f)?;
        if let Some(edges) = &lctx.edges {
            abi = super::abi_projection::finish(f, edges, lctx.sret_ptr.is_some())?;
            // 实际指针 SSA 身份与隐式结果物化分开：显式栈参数已被移出 formals。
            abi.entry_sret_value = lctx.entry_sret_value.or(lctx.sret_ptr);
        }
        if diagnostics.enabled(crate::Trace::Ir) {
            eprintln!(
                "[forge] 合法化后 IR：fn {}\n{}",
                f.name,
                forge_ir::text::TextExt::to_text(f, &forge_ir_forge_text::ForgePrint)
                    .expect("print")
            );
        }
        if diagnostics.enabled(crate::Trace::Aggregate) {
            eprintln!(
                "[forge] 聚合展开 {}：共 {} 项（+{} 指令 / +{} 值 / +{} 常量 / sret={}）",
                f.name,
                changes.total(),
                changes.new_insts,
                changes.new_values,
                changes.new_consts,
                changes.sret
            );
        }
        // 聚合展开是**就地改写 IR**（墓碑化/改 Copy/重写操作数）——debug 构建下
        // 先校验 **use-def 一致性**（2026-09-14 S6：这些站点此前只改字段、
        // 不更新 use-lists，留下陈旧 use 项）；`verify` 打开时再跑**完整 Verifier**。
        #[cfg(debug_assertions)]
        {
            if let Err(errors) = f.use_lists.verify(&f.dfg) {
                return Err(IrError::Internal(format!(
                    "聚合展开后 use-lists 不一致（fn {}）：{errors:?}",
                    f.name
                )));
            }
        }
        // **完整 IR 校验**（v31）：合法化是唯一会就地改写 IR 的阶段。
        // 旧注释说"GEP 的 `add ptr, i64` 类型不自洽 ⇒ verify 不跑"——那笔欠账已由
        // `Iadd` 迁到 `binop_ptr_off` 族（`add ptr, i64` 是正式形状）偿清；这里跑
        // 全量校验，任何 pass 把类型改坏都当场 fail-closed。
        if verify {
            let mut verifier = forge_ir::Verifier::with_ctx(f.types.clone());
            if let Err(errors) = verifier.verify(f)
                && let Some(errors) = verification_errors(errors, f)
            {
                // IR 打印只由请求控制；release 与 debug 使用相同显式诊断策略。
                if diagnostics.enabled(crate::Trace::Ir) {
                    eprintln!(
                        "[forge] 合法化后 IR 校验失败：fn {}（{} 条）\n{}\n[forge] 违例明细：{:#?}",
                        f.name,
                        errors.len(),
                        forge_ir::text::TextExt::to_text(f, &forge_ir_forge_text::ForgePrint)
                            .expect("print"),
                        errors
                    );
                    dump_non_pointer_mem_ops("合法化后", f);
                }
                let detail = errors
                    .iter()
                    .map(|e| format!("{e:?}"))
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(IrError::Verify(format!(
                    "合法化后 IR 校验失败（fn {}，{} 条）：{detail}",
                    f.name,
                    errors.len()
                )));
            }
        }
    }

    // 架构无关 Switch 终结符合法化：降级为平衡二分比较跳转树（先于 param_copies，
    // 使 Switch 携带的块参数边统一由 param_copies 拆分规范化）。
    super::switch_lower::lower_switches(func, &mut func_owned);

    // 所有 IR 展开结束后再规范化传参边，避免后续改写重新引入条件边上的并行拷贝。
    // 即使关闭优化也必须执行：这是 SSA 到机器代码的语义要求。
    if crate::pipeline::param_copies::split_param_edges(func, &mut func_owned) && verify {
        let f = func_owned
            .as_ref()
            .expect("edge splitting owns the function");
        if let Err(errors) = forge_ir::Verifier::with_ctx(f.types.clone()).verify(f)
            && let Some(errors) = verification_errors(errors, f)
        {
            return Err(IrError::Verify(format!(
                "block argument edge splitting: {errors:?}"
            )));
        }
    }

    // 架构无关直落分支定向：当 BrCmp 可融合分支的 `else` 目标恰好紧邻下一布局块时，
    // 翻转比较条件并交换 `(then, else)`，使 `{true}` 成为物理直落目标并由发射阶段消除冗余 `jmp`。
    orient_fallthrough_branches(func, &mut func_owned);

    Ok(Output {
        stack_objects,
        abi,
        func: func_owned,
        abi_slots,
    })
}

fn orient_fallthrough_branches(func: &Function, func_owned: &mut Option<Function>) {
    let view = func_owned.as_ref().unwrap_or(func);
    // 仅收集入口可达块，与 `create_blocks` 的物理发射序列保持完全一致。
    let mut reachable: std::collections::HashSet<forge_ir::Block> =
        std::collections::HashSet::new();
    let mut work = vec![view.entry()];
    while let Some(blk) = work.pop() {
        if !reachable.insert(blk) {
            continue;
        }
        work.extend(view.dfg.block_successors(blk));
    }
    let ordered: Vec<forge_ir::Block> = view
        .layout
        .block_order
        .iter()
        .copied()
        .filter(|b| reachable.contains(b))
        .collect();
    let mut flips: Vec<(forge_ir::Block, forge_ir::Inst, forge_ir::IntCC)> = Vec::new();
    for pair in ordered.windows(2) {
        let (blk, next_blk) = (pair[0], pair[1]);
        let Some((cond, then_b, _, else_b, _)) = view.dfg.term_branch(blk) else {
            continue;
        };
        if else_b != next_blk || then_b == next_blk {
            continue;
        }
        if view.use_lists.use_count(cond) != 1 {
            continue;
        }
        let Some(forge_ir::ValueDef::Inst(cmp_ii, 0)) = view.dfg.value_def(cond).copied() else {
            continue;
        };
        let cmp = view.dfg.inst_data(cmp_ii);
        if cmp.opcode == forge_ir::Opcode::Icmp
            && cmp.block == blk
            && cmp.operands.len() == 2
            && let Some(forge_ir::Immediate::IntCC(cc)) = cmp.immediates.first().copied()
        {
            flips.push((blk, cmp_ii, cc.invert()));
        }
    }
    if flips.is_empty() {
        return;
    }
    let owned = func_owned.get_or_insert_with(|| func.clone());
    for (blk, cmp_ii, inv_cc) in flips {
        if let Some(imm) = owned.dfg.inst_mut(cmp_ii).immediates.first_mut() {
            *imm = forge_ir::Immediate::IntCC(inv_cc);
        }
        let Some((cond, then_b, then_args, else_b, else_args)) = owned.dfg.term_branch(blk) else {
            continue;
        };
        let then_args = then_args.to_vec();
        let else_args = else_args.to_vec();
        owned.branch(blk, cond, else_b, &else_args, then_b, &then_args);
    }
}

/// Verifier 同时返回建议和错误；不可达死块是合法 IR，不能因本次是否恰好
/// 展开了 GEP 而升级为编译错误。严重级与优化器入口一致，建议仍写诊断日志。
fn verification_errors(
    errors: Vec<forge_ir::VerifyError>,
    f: &Function,
) -> Option<Vec<forge_ir::VerifyError>> {
    let errors: Vec<_> = errors
        .into_iter()
        .filter(|e| {
            if !e.is_error() {
                log::warn!("IR verification after legalization in {}: {e:?}", f.name);
            }
            e.is_error()
        })
        .collect();
    (!errors.is_empty()).then_some(errors)
}

/// 把 `Load`/`CallIndirect` 逐条打出来（**带每个操作数的类型**）。
///
/// 用途：verifier 只给 `Inst(n)` 句柄，而 IR 正文不带指令号——`LoadAddrNotPointer`
/// /`CallInvalidTarget` 这类违例因此只能看到"某处类型不对"。合法化前后各打一次，
/// 就能二分"是前端就错、还是某个 pass 改坏"，并直接看到坏在哪条指令的哪个操作数。
fn dump_non_pointer_mem_ops(tag: &str, f: &Function) {
    use forge_ir::Opcode;
    for (b, _) in f.dfg.blocks() {
        for ii in f.dfg.block(b).inst_order.clone() {
            let inst = f.dfg.inst_data(ii);
            if !matches!(inst.opcode, Opcode::Load | Opcode::CallIndirect) {
                continue;
            }
            let ops: Vec<String> = inst
                .operands
                .iter()
                .map(|v| {
                    let ty = f.dfg.value_type(*v);
                    format!("{v:?}:{ty:?}")
                })
                .collect();
            eprintln!(
                "[forge] {tag} 访存/间接调用：{:?} {:?} ops=[{}]",
                ii,
                inst.opcode,
                ops.join(", ")
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verification_keeps_hard_failures_when_warnings_are_present() {
        let mut b = forge_ir::FunctionBuilder::new(
            "diagnostics",
            forge_ir::TypeContext::new(),
            forge_ir::FunctionSignature::new(&[], &[]),
        );
        b.create_block_here();
        b.ret(&[]);
        let f = b.finish().unwrap();
        let warning = forge_ir::VerifyError::UnreachableBlock {
            block: forge_ir::Block::new(1),
        };
        assert!(verification_errors(vec![warning.clone()], &f).is_none());
        let hard =
            verification_errors(vec![warning, forge_ir::VerifyError::MissingEntry], &f).unwrap();
        assert_eq!(hard.len(), 1);
        assert!(matches!(hard[0], forge_ir::VerifyError::MissingEntry));
    }
}

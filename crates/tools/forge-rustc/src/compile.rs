//! 编译入口：`lower_and_compile`（LowerCtxt → ISA 编译）与 ISA 后端选择。
//!
//! `lower_and_compile` 被 backend.rs 的 codegen_crate 调用；
//! `backend_for_target` 为 codegen_crate 选择实例；其余阶段消费已捕获的 Compilation。

use crate::error::ForgeError;
use crate::func_ref::FuncRefTable;
use crate::lower::LowerCtxt;
use crate::prelude::*;
use code_forge::backend::CompileOptions;
mod configuration;
mod diagnostics;
mod optimization;
pub(crate) use configuration::Configuration;
mod session;
pub(crate) use session::Compilation;

/// CLI 边界只解析一次优化器环境选项。后端和插件不再读取这些变量，所有函数
/// 与运行时 shim 继承同一快照；非法值直接报错，不能让调试开关看似生效。
fn optimizer_options(
    mut value: impl FnMut(&str) -> Result<Option<String>, String>,
) -> Result<code_forge::backend::OptimizerOptions, String> {
    use code_forge::backend::{OptimizerOptions, PassVerify};
    for old in [
        "FORGE_DISABLE_LICM",
        "FORGE_LICM_ONLY",
        "FORGE_OPT_TRACE_LICM",
    ] {
        if value(old)?.is_some() {
            return Err(format!(
                "{old} 已删除；使用 FORGE_OPT_SKIP=licm 或 FORGE_OPT_DUMP_EACH=1 检查完整 pass"
            ));
        }
    }
    fn boolean(name: &str, value: Option<String>) -> Result<bool, String> {
        match value.as_deref() {
            None | Some("0") => Ok(false),
            Some("1") => Ok(true),
            _ => Err(format!("{name} 只接受 0 或 1")),
        }
    }
    let disabled = value("FORGE_OPT_SKIP")?
        .map(|text| {
            text.split(',')
                .map(|s| s.trim().to_owned())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if disabled.iter().any(String::is_empty) {
        return Err("FORGE_OPT_SKIP 含空 pass 名称".into());
    }
    let verify = match value("FORGE_OPT_VERIFY")?.as_deref() {
        None | Some("auto") => PassVerify::Auto,
        Some("off") => PassVerify::Off,
        Some("warn") => PassVerify::Warn,
        Some("error") => PassVerify::Error,
        _ => return Err("FORGE_OPT_VERIFY 只接受 auto/off/warn/error".into()),
    };
    Ok(OptimizerOptions::new()
        .with_disabled_passes(disabled)
        .with_verify(verify)
        .with_dump_each(boolean(
            "FORGE_OPT_DUMP_EACH",
            value("FORGE_OPT_DUMP_EACH")?,
        )?)
        .with_dump_on_error(boolean("FORGE_OPT_DUMP_IR", value("FORGE_OPT_DUMP_IR")?)?))
}

/// 单个实例的完整编译管线：LowerCtxt::new → lower_body → ISA 编译。
pub(crate) fn lower_and_compile<'tcx, 'f>(
    tcx: TyCtxt<'tcx>,
    instance: &Instance<'tcx>,
    body: &'tcx Body<'tcx>,
    func_refs: &'f mut FuncRefTable,
    referenced: &mut Vec<(String, Instance<'tcx>)>,
    // 调用方 codegen_crate 已选定并校验目标，在此传入同一编译会话。
    // **本函数不再二次推导**：目标校验只能有一个失败点（缺口守卫要求 ID 恰好一处）。
    compilation: &'f Compilation,
    options: &CompileOptions,
) -> Result<CompiledFunction, ForgeError> {
    // 这段代码也会格式化 Ty（调试类型描述、日志和暂存错误），不保证输出
    // rustc 诊断。在线程内限定完整路径打印，避免成功编译触发诊断专用查询。
    rustc_middle::ty::print::with_no_trimmed_paths!({
        // ISA 已由调用方按目标三元组和发行 manifest 选择；这里不维护架构白名单。
        crate::trace::set_panic_context(Some(format!(
            "lowering {} [{}]",
            crate::trace::def_path(tcx, instance.def_id()),
            crate::lower::symbol_name_for_instance(tcx, instance, compilation.traces()),
        )));

        // `#[unsafe(naked)]`：既不建栈槽（`LowerCtxt::new` 的 naked 形参），
        // 也不发射序/尾声（IR `NO_FRAME`）——两条都到位才是"没有编译器痕迹"的函数。
        let naked = tcx
            .codegen_fn_attrs(instance.def_id())
            .flags
            .contains(rustc_middle::middle::codegen_fn_attrs::CodegenFnAttrFlags::NAKED);
        // C 变参**定义** fail-closed（`[cap:VARARGS_DEF]`）：真做需要被调方序言建寄存器保存区，
        // 见 `abi::varargs_def_unsupported` 的说明。不这样拦，用户只会看到一串
        // `unsupported intrinsic: va_end`（且此前还会先 panic 在 ABI 计数断言上）。
        if crate::abi::fn_abi_is_c_variadic(tcx, instance) {
            return Err(crate::abi::varargs_def_unsupported(&format!(
                "定义 `{}`",
                crate::trace::def_path(tcx, instance.def_id())
            )));
        }
        // 本任务共用一份类型库：主函数与内联副本的 `TypeId` 必须同源，
        // 否则副本里的结果类型在调用者类型库里会被解释成别的类型。
        let types = TypeContext::new();
        let lctx = LowerCtxt::new(
            crate::lower::LowerEnv {
                tcx,
                compilation,
                types: types.clone(),
                func_refs,
                referenced,
            },
            instance,
            body,
            crate::lower::LowerOptions {
                naked,
                inline_copy: false,
            },
        )?;
        if crate::trace::trace_enabled("GLOBAL", compilation.traces()) {
            eprintln!(
                "[forge] lowering fn {:?}",
                crate::trace::def_path(tcx, instance.def_id())
            );
        }
        let mut func = lctx.lower_body(body)?;
        // `#[unsafe(naked)]`：函数体只有汇编、**没有**编译器序/尾声与栈帧 ⇒ 打上 `NO_FRAME`，
        // 由发射侧跳过序言/尾声（`pipeline/emission.rs` 里那条硬约束会兜住"naked 却要栈槽"）。
        if naked {
            func.attributes.set(FunctionAttributes::NO_FRAME);
        }
        // O0 极速路径：先做单趟局部寄存化，再按需展开极小 `#[inline(always)]` 原语
        //（对齐 LLVM AlwaysInliner，消除 O0 下 `wrapping_add`/`wrapping_mul` 等标准库
        // 算术原语的跨函数调用，同时完整调试信息模式 `DebugInfo::Full` 下保持原栈帧不变）。
        if options.opt_level().is_none() {
            let _ = code_forge::optimize::scalar::fast_local_reg::run_fast_local_reg(&mut func);
            if !naked && tcx.sess.opts.debuginfo != rustc_session::config::DebugInfo::Full {
                inline_always_o0(
                    tcx,
                    instance,
                    &types,
                    func_refs,
                    referenced,
                    options,
                    compilation,
                    &mut func,
                );
            }
        }
        // IR 层诊断（用户建议：先确认后端 IR 是否正确，再查字节码）：
        // FORGE_TRACE_IR=1 时 dump forge-ir（LLVM 风格）——确认 StackAddr/Store
        // 的槽偏移与构造/判别的一致性（enumerate None 路径错位排查）。
        if crate::trace::trace_enabled("IR", compilation.traces()) {
            eprintln!(
                "[forge] === IR dump: {} ===\n{}",
                crate::trace::def_path(tcx, instance.def_id()),
                forge_ir::text::TextExt::to_text(&func, &forge_ir_forge_text::ForgePrint)
                    .expect("print")
            );
            // ret values 数诊断（ScalarPair 双返回：被调方 Return 的 values 数
            // 决定是否生成 RDX 返回 mov——enumerate None 路径 r3.b 残留排查）
            for bi in 0..func.dfg.block_count() {
                if let Some(values) = func.dfg.term_return_values(Block::new(bi as u32)) {
                    eprintln!("[forge] IR ret b{bi} values={}", values.len());
                }
            }
        }
        // codegen_crate 已在分发任务前注册目标与管线。函数编译只消费选定后端，
        // 不再次注册某个内建 ISA；动态插件同样从捕获的注册结果取得编译器。
        // rustc 的查询包含会话特性及当前函数的 #[target_feature]。私有快照避免
        // 一个函数启用扩展后污染并行编译的基线函数，也适用于 8/16/32 位目标。
        let features = code_forge::backend::TargetFeatures::from_names(
            tcx.asm_target_features(instance.def_id())
                .iter()
                .map(|name| name.as_str().to_owned()),
        )
        .expect("rustc function target feature names");
        let options = options.clone().with_target_features(features);
        // O2+：为本函数准备**直接被调方**的内联 IR 副本。它只是优化器输入，
        // 真实定义仍由各实例自己的任务发射（副本不登记调试/行信息）。
        let inline_table = inline_function_table(
            tcx,
            instance,
            &types,
            func_refs,
            referenced,
            &options,
            compilation,
        );
        let r = match &inline_table {
            Some(table) => compilation.compile_with_table(&func, &options, table),
            None => compilation.compile(&func, &options),
        };
        if let Ok(compiled) = &r {
            func_refs.resolve_debug_frames(
                &crate::lower::symbol_name_for_instance(tcx, instance, compilation.traces()),
                &compiled.stack_objects,
            )?;
        }
        crate::trace::set_panic_context(None);
        r
    })
}

/// 为 `-O2+` 的单个函数任务构建**直接被调方**的内联函数表。
///
/// 键是调用点使用的 `FuncRef`（与 `func_refs` 同一编号空间，按符号去重），
/// 值是预先过一遍同档优化管线的被调方 IR 副本——成本模型必须看到真实指令
/// 形态，否则 alloca/store 会把 3 条指令的闭包算成十几条而永不内联。
///
/// 只取**单 MIR 基本块**的被调方：当前内联器不支持多块函数，降级它们是纯浪费。
/// 无 MIR（上游实例/外部声明）、naked、`#[link_section]`、C 变参一律跳过；
/// 任何一步失败都退回普通调用，不改变主函数的编译结果。
#[allow(clippy::too_many_arguments)] // 编译上下文：查询、实例、类型库与符号表各自独立
/// O0 极轻量 `#[inline(always)]` 展开：仅对显式标注 `#[inline(always)]` 且规模极小
///（可达块 ≤ 2、语句 ≤ 12）的直接被调方降级副本、跑单趟 `FastLocalRegPass` 后就地内联，
/// 随后再补跑一次 `FastLocalRegPass` 消除内联引入的局部缓冲，零 O2 优化管线开销。
#[allow(clippy::too_many_arguments)]
fn inline_always_o0<'tcx>(
    tcx: TyCtxt<'tcx>,
    instance: &Instance<'tcx>,
    types: &TypeContext,
    func_refs: &mut FuncRefTable,
    referenced: &mut Vec<(String, Instance<'tcx>)>,
    options: &CompileOptions,
    compilation: &crate::compile::Compilation,
    func: &mut Function,
) {
    if options
        .optimizer()
        .disabled_passes()
        .iter()
        .any(|name| name == "inline")
    {
        return;
    }
    let own = crate::lower::symbol_name_for_instance(tcx, instance, compilation.traces());
    let callees = referenced.clone();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut table = std::collections::HashMap::new();
    const MAX_ALWAYS_O0: usize = 16;
    for (sym, callee) in callees {
        if table.len() >= MAX_ALWAYS_O0 {
            break;
        }
        if sym == own || !seen.insert(sym.clone()) {
            continue;
        }
        let attrs = tcx.codegen_fn_attrs(callee.def_id());
        if !matches!(attrs.inline, rustc_attr_ir::InlineAttr::Always) {
            continue;
        }
        if callee_disallow_reason(tcx, &callee).is_some() {
            continue;
        }
        let body = tcx.instance_mir(callee.def);
        let (blocks, statements) = reachable_mir_metrics(body);
        if blocks > 8 || statements > 32 {
            continue;
        }
        let Some(mut callee_func) =
            lower_inline_copy(tcx, &callee, types, func_refs, referenced, compilation)
        else {
            continue;
        };
        let _ = code_forge::optimize::scalar::fast_local_reg::run_fast_local_reg(&mut callee_func);
        if !copy_function_refs_safe(tcx, compilation, func_refs, referenced, &callee_func) {
            continue;
        }
        let fr = FuncRef::new(func_refs.intern(&sym));
        table.insert(fr, callee_func);
    }
    if table.is_empty() {
        return;
    }
    let pass = code_forge::optimize::ipa::inline::InlinePass::new(table);
    if let Ok(res) = code_forge::optimize::OptimizationPass::run_on_function(&pass, func)
        && res.changed
    {
        let _ = code_forge::optimize::scalar::fast_local_reg::run_fast_local_reg(func);
    }
}

fn inline_function_table<'tcx>(
    tcx: TyCtxt<'tcx>,
    instance: &Instance<'tcx>,
    types: &TypeContext,
    func_refs: &mut FuncRefTable,
    referenced: &mut Vec<(String, Instance<'tcx>)>,
    options: &CompileOptions,
    compilation: &crate::compile::Compilation,
) -> Option<std::sync::Arc<std::collections::HashMap<FuncRef, Function>>> {
    let level = options.opt_level()?;
    if level < code_forge::optimize::OptimizationLevel::O2 {
        return None;
    }
    // 内联 pass 被禁用时表没有消费者：不付降级/预优化的钱。
    if options
        .optimizer()
        .disabled_passes()
        .iter()
        .any(|name| name == "inline")
    {
        return None;
    }
    // 成本由下面的三道**结构性上限**收住（每调用者 ≤8 个候选、被调方单 MIR
    // 块且 ≤16 条语句、同符号只降级一次），不按“有没有循环”筛调用者：
    // crate 级 A/B 实测建表在噪声内，而按循环筛会漏掉“自己被热循环调用的
    // 小垫片”（`wrap_mut_2::{closure#0}` 对用户闭包的内联，实测值 6 个百分点）。
    let own = crate::lower::symbol_name_for_instance(tcx, instance, compilation.traces());
    // 快照：副本降级会向 referenced 追加它自己的直接调用。
    let callees = referenced.clone();
    let mut table = std::collections::HashMap::new();
    // 总副本预算（跨层共享）：每层每个调用方 ≤8 个直接候选、子层 ≤4 个、
    // 最多两层（链：调用方 → 被调方 → 子被调方 → 孙被调方）；总预算防膨胀。
    const MAX_INLINE_CALLEES: usize = 8;
    const MAX_COPY_DEPTH: usize = 3;
    const COPY_BUDGET: usize = 64;
    let mut budget = COPY_BUDGET;
    build_copy_table(
        tcx,
        &own,
        callees,
        MAX_COPY_DEPTH,
        MAX_INLINE_CALLEES,
        &mut budget,
        types,
        func_refs,
        referenced,
        options,
        compilation,
        &mut table,
    );
    (!table.is_empty()).then(|| std::sync::Arc::new(table))
}

/// 递归构建一个调用方任务的内联副本表。
///
/// `roots` 是调用方（或某一层副本）的直接被调方；每个被调方降级为共享类型库/
/// 符号表的 IR 副本（`lower_inline_copy`），并把自己降级时登记的直接调用
/// 作为下一层递归（`depth > 0`），子表随 `inline_copy_pipeline_with_table`
/// 在副本预优化时一起展开（如 `sort13 → swap_if_less → call_mut → lt`）。
/// `budget` 跨层共享，`max_entries` 限制本层条目数。
#[allow(clippy::too_many_arguments)] // 编译上下文：查询、类型库、符号表、选项各自独立
fn build_copy_table<'tcx>(
    tcx: TyCtxt<'tcx>,
    own: &str,
    callees: Vec<(String, Instance<'tcx>)>,
    depth: usize,
    max_entries: usize,
    budget: &mut usize,
    types: &TypeContext,
    func_refs: &mut FuncRefTable,
    referenced: &mut Vec<(String, Instance<'tcx>)>,
    options: &CompileOptions,
    compilation: &crate::compile::Compilation,
    table: &mut std::collections::HashMap<FuncRef, Function>,
) {
    // `referenced` 每个调用点一条：同一符号会被推多次，副本只降级一次。
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (sym, callee) in callees {
        if table.len() >= max_entries || *budget == 0 {
            break;
        }
        if !seen.insert(sym.clone()) {
            continue;
        }
        let skip = |reason: &str| {
            if crate::trace::trace_enabled("FN", compilation.traces()) {
                eprintln!("[forge] inline-skip {own} -> {sym}: {reason}");
            }
        };
        if sym == own {
            skip("self");
            continue;
        }
        // 实例级过滤：上游已定义、无 MIR、naked、#[link_section]、C 变参、
        // 过大（块/语句上限）都不做内联副本。
        if let Some(reason) = callee_disallow_reason(tcx, &callee) {
            skip(reason);
            continue;
        }
        // 副本自己的直接调用仍登记进调用者 `referenced`（on-demand 补编靠它
        // 发现 AvailableExternally 实例）；同时留快照建局部子表（下一层内联）。
        let before_refs = referenced.len();
        let Some(mut callee_func) =
            lower_inline_copy(tcx, &callee, types, func_refs, referenced, compilation)
        else {
            skip("lower");
            continue;
        };
        *budget -= 1;
        let copy_refs: Vec<(String, Instance<'tcx>)> = referenced[before_refs..].to_vec();
        let mut sub_table = std::collections::HashMap::new();
        if depth > 0 && !copy_refs.is_empty() {
            build_copy_table(
                tcx,
                &sym,
                copy_refs,
                depth - 1,
                4,
                budget,
                types,
                func_refs,
                referenced,
                options,
                compilation,
                &mut sub_table,
            );
        }
        let pipeline = if sub_table.is_empty() {
            code_forge::optimize::PassManager::inline_copy_pipeline()
        } else {
            code_forge::optimize::PassManager::inline_copy_pipeline_with_table(std::sync::Arc::new(
                sub_table,
            ))
        };
        let Ok(pm) = pipeline.with_options(options.optimizer().clone()) else {
            skip("pipeline");
            continue;
        };
        let before = callee_func
            .dfg
            .block_data_iter()
            .flat_map(|b| b.inst_order.iter())
            .filter(|&&i| !callee_func.dfg.inst_data(i).is_tombstone())
            .count();
        if pm.run_on_function(&mut callee_func).is_err() {
            skip("opt");
            continue;
        }
        // **CGU 本地链接不变式**：副本里的每个残余函数引用都必须能解析到
        // 跨 CGU 可见的定义（见 `copy_function_refs_safe` 的判定规则）。
        if !copy_function_refs_safe(tcx, compilation, func_refs, referenced, &callee_func) {
            skip("function-refs");
            continue;
        }
        if crate::trace::trace_enabled("FN", compilation.traces()) {
            let after = callee_func
                .dfg
                .block_data_iter()
                .flat_map(|b| b.inst_order.iter())
                .filter(|&&i| !callee_func.dfg.inst_data(i).is_tombstone())
                .count();
            eprintln!("[forge] inline-copy {own} -> {sym}: {before} -> {after} insts");
        }
        let fr = FuncRef::new(func_refs.intern(&sym));
        table.insert(fr, callee_func);
    }
}

/// 内联副本里的残余函数引用能否跨 CGU 解析。
///
/// 逐个 `Immediate::Func` 检查其符号：
/// - 在分区计划里外部可见（或单对象构建）：本 crate 会以可跨对象解析的链接
///   发射它，放行；
/// - 在分区计划里是 `Internal`/`Private`：跨 CGU 引用会 `LNK2001`，拒绝；
/// - 不在分区计划：按 on-demand 补编判定——在 `referenced` 里有对应实例时
///   必须非上游共享且实例有 MIR（否则 `instance_mir` 会 ICE 或 sysroot 不
///   提供外部定义）；不在 `referenced` 的是 lowering 直接 intern 的运行时
///   导入符号（如 `memcmp`），外部可见，放行。
fn copy_function_refs_safe<'tcx>(
    tcx: TyCtxt<'tcx>,
    compilation: &crate::compile::Compilation,
    func_refs: &FuncRefTable,
    referenced: &[(String, Instance<'tcx>)],
    func: &Function,
) -> bool {
    for (_, inst) in func.dfg.insts() {
        for imm in &inst.immediates {
            let Immediate::Func(fr) = imm else {
                continue;
            };
            let Some(sym) = func_refs.symbol(fr.raw()) else {
                return false;
            };
            let reason: Option<&str> = match compilation.symbol_is_external(sym) {
                Some(true) => None,
                Some(false) => Some("internal"),
                None => match referenced.iter().find(|(name, _)| name == sym) {
                    Some((_, callee)) => {
                        if callee.upstream_monomorphization(tcx).is_some() {
                            Some("upstream")
                        } else if !instance_has_mir(tcx, callee) {
                            Some("no-mir")
                        } else {
                            None
                        }
                    }
                    None => None,
                },
            };
            if let Some(reason) = reason {
                if crate::trace::trace_enabled("FN", compilation.traces()) {
                    eprintln!("[forge] inline-ref-reject {sym}: {reason}");
                }
                return false;
            }
        }
    }
    true
}

/// 实例是否有可降级的 MIR：常规项看 DefId 的 MIR 可用性；编译器生成的
/// shim（`FnMut::call_mut` 的 FnPtr shim、drop glue 等）由 `instance_mir`
/// 合成，不受 DefId（trait 方法可能无 body）限制。
fn instance_has_mir<'tcx>(tcx: TyCtxt<'tcx>, instance: &Instance<'tcx>) -> bool {
    match instance.def {
        ty::InstanceKind::Item(def_id) => tcx.is_mir_available(def_id),
        _ => true,
    }
}

/// 实例级过滤：上游已定义、无 MIR、naked、`#[link_section]`、C 变参、
/// 过大（块/语句上限）的被调方都不做内联副本。块数放宽是因为 MIR 里含
/// unwind/cleanup 等不可达块，降级后由 `is_linear_callee` 精确判定。
/// 拒绝原因（None = 允许）：实例没有可克隆的本地 MIR，或超出规模上限。
/// 上限只控制降级/预优化的成本：块数放宽是因为 MIR 含不可达的 unwind 块，
/// 语句上限给到 96 以覆盖带 `select_unpredictable`/边界检查的小辅助。
fn callee_disallow_reason<'tcx>(
    tcx: TyCtxt<'tcx>,
    callee: &Instance<'tcx>,
) -> Option<&'static str> {
    use rustc_middle::middle::codegen_fn_attrs::CodegenFnAttrFlags;
    if callee.upstream_monomorphization(tcx).is_some() {
        return Some("upstream");
    }
    if !instance_has_mir(tcx, callee) {
        return Some("no-mir");
    }
    let attrs = tcx.codegen_fn_attrs(callee.def_id());
    if attrs.flags.contains(CodegenFnAttrFlags::NAKED) || attrs.link_section.is_some() {
        return Some("naked/link-section");
    }
    if crate::abi::fn_abi_is_c_variadic(tcx, callee) {
        return Some("c-variadic");
    }
    let body = tcx.instance_mir(callee.def);
    // 只统计 lowering 实际会走到的正常边：MIR 常携带不可达的 unwind/cleanup
    // 清理块，按总块数设上限会把小函数误判为超大（`insert_tail` 等）。
    let (blocks, statements) = reachable_mir_metrics(body);
    if blocks > 24 {
        return Some("many-blocks");
    }
    if statements > 96 {
        return Some("too-large");
    }
    None
}

/// MIR 可达基本块数与其中语句数：与 lowering 的可达性一致（只沿正常边，
/// 不跟 unwind/cleanup；`UbChecks` 与常量判别的 `switchInt` 只走匹配分支）。
fn reachable_mir_metrics(body: &mir::Body<'_>) -> (usize, usize) {
    use rustc_middle::mir::TerminatorKind;
    let mut seen = std::collections::HashSet::new();
    let mut work = vec![mir::START_BLOCK];
    let mut statements = 0usize;
    while let Some(bb) = work.pop() {
        if !seen.insert(bb) {
            continue;
        }
        let Some(data) = body.basic_blocks.get(bb) else {
            continue;
        };
        statements += data.statements.len();
        match &data.terminator().kind {
            TerminatorKind::Goto { target, .. } => work.push(*target),
            TerminatorKind::SwitchInt { discr, targets } => {
                let const_value = |discr: &mir::Operand<'_>| -> Option<i128> {
                    match discr {
                        mir::Operand::RuntimeChecks(_) => Some(0),
                        mir::Operand::Constant(c) => {
                            let scalar = c.const_.try_to_scalar_int()?;
                            let bits = scalar.to_bits(scalar.size());
                            Some(match scalar.size().bytes() {
                                1 => (bits as u8) as i128,
                                2 => (bits as u16) as i128,
                                4 => (bits as u32) as i128,
                                _ => bits as i128,
                            })
                        }
                        _ => None,
                    }
                };
                if let Some(v) = const_value(discr) {
                    let tgt = targets
                        .iter()
                        .find(|(cv, _)| *cv as i128 == v)
                        .map(|(_, bb)| bb)
                        .unwrap_or_else(|| targets.otherwise());
                    work.push(tgt);
                } else {
                    work.extend(targets.iter().map(|(_, bb)| bb));
                    work.push(targets.otherwise());
                }
            }
            TerminatorKind::Call {
                target: Some(t), ..
            } => work.push(*t),
            TerminatorKind::Assert { target, .. } => work.push(*target),
            TerminatorKind::Drop { target, .. } => work.push(*target),
            TerminatorKind::FalseEdge { real_target, .. } => work.push(*real_target),
            TerminatorKind::InlineAsm { targets, .. } => work.extend(targets.iter().copied()),
            _ => {}
        }
    }
    (seen.len(), statements)
}

/// 降级一个被调方的**内联副本**：与主函数共享类型库/符号表（`FuncRef`
/// 同源），不写调试/行信息，也不登记数据根/静态引用。只有直线块链且不带
/// 数据引用的副本可用；其余返回 None（退回普通调用）。
fn lower_inline_copy<'tcx>(
    tcx: TyCtxt<'tcx>,
    callee: &Instance<'tcx>,
    types: &TypeContext,
    func_refs: &mut FuncRefTable,
    referenced: &mut Vec<(String, Instance<'tcx>)>,
    compilation: &crate::compile::Compilation,
) -> Option<Function> {
    let body = tcx.instance_mir(callee.def);
    let monomorphized = callee.instantiate_mir_and_normalize_erasing_regions(
        tcx,
        ty::TypingEnv::fully_monomorphized(),
        ty::EarlyBinder::bind(tcx, body.clone()),
    );
    let body = tcx.arena.alloc(monomorphized);
    func_refs.set_reference_only(true);
    let lowered = LowerCtxt::new(
        crate::lower::LowerEnv {
            tcx,
            compilation,
            types: types.clone(),
            func_refs,
            referenced,
        },
        callee,
        body,
        crate::lower::LowerOptions {
            naked: false,
            inline_copy: true,
        },
    )
    .and_then(|lctx| lctx.lower_body(body));
    func_refs.set_reference_only(false);
    let func = lowered.ok()?;
    if !code_forge::optimize::ipa::inline::is_inlinable_callee(&func) {
        return None;
    }
    // 带数据引用的副本整份丢弃：内联后调用者会真的引用该数据，而
    // DataGraph 会在调用者 CGU 里生成外部引用——若定义侧是本地符号
    // 就链接失败（2026-12-13 `memchr` 的 `<&u32 as Debug>` vtable 实测）。
    if func.dfg.insts().any(|(_, inst)| {
        inst.immediates
            .iter()
            .any(|imm| matches!(imm, Immediate::Global(_)))
    }) {
        return None;
    }
    Some(func)
}

// ISA 后端选择// ============================================================

/// 发行后端与插件共用同一目标目录，返回可直接捕获的实例所有权。
/// 未知目标返回 None；不补默认 ISA、不二次查名称，也不泄漏字符串延长生命周期。
pub fn backend_for_target(
    target_triple: &str,
) -> Option<std::sync::Arc<dyn code_forge::backend::ErasedCompiler>> {
    code_forge::backend::arch::ensure_all();
    Registry::global().backend_for_target(target_triple)
}

impl Compilation {
    /// 使用会话捕获的后端及 ABI 编译独立函数。
    pub(crate) fn compile(
        &self,
        func: &Function,
        options: &CompileOptions,
    ) -> Result<CompiledFunction, ForgeError> {
        self.compile_inner(func, options, None)
    }

    /// 带跨函数优化函数表的编译；只有本函数任务自己的 CGU 表会传进来。
    pub(crate) fn compile_with_table(
        &self,
        func: &Function,
        options: &CompileOptions,
        table: &std::sync::Arc<std::collections::HashMap<FuncRef, Function>>,
    ) -> Result<CompiledFunction, ForgeError> {
        self.compile_inner(func, options, Some(table))
    }

    fn compile_inner(
        &self,
        func: &Function,
        options: &CompileOptions,
        table: Option<&std::sync::Arc<std::collections::HashMap<FuncRef, Function>>>,
    ) -> Result<CompiledFunction, ForgeError> {
        let artifact = self.compile_artifact_with_table(func, options, table)?;
        let cf = artifact.function;
        // 对象出口只消费底层发射数据；完整签名由编译器交付后在此显式取舍，
        // 不能要求后端或插件通过一条缺失契约的编译旁路服务 rustc。
        // 字节码层诊断（用户建议：IR 层确认后查字节码）：
        // FORGE_TRACE_BC=1 时 hex dump 机器码 + reloc（配 llvm-objdump 反汇编对照）。
        if crate::trace::trace_enabled("BC", self.traces()) {
            let hex: Vec<String> = cf
                .code
                .iter()
                .take(4096)
                .map(|b| format!("{b:02x}"))
                .collect();
            eprintln!(
                "[forge] BC {} code_size={} relocs={} bytes=[{}]",
                func.name,
                cf.code_size,
                cf.relocations.len(),
                hex.join(" ")
            );
            for r in &cf.relocations {
                eprintln!(
                    "[forge] BC reloc {} @0x{:x} addend={}",
                    r.symbol, r.offset, r.addend
                );
            }
        }
        Ok(cf)
    }
}

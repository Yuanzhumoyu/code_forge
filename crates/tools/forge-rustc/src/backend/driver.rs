//! 单函数任务编译驱动、panic 守卫与静态/数据引用归并。
use super::plan::CguPlan;
use super::*;

/// 单个函数实例的编译产出（错误不中止后续函数——主线程统一报告）。
pub(super) struct FnOutcome<'tcx> {
    /// mangled 符号名（错误报告/发射用）。
    pub(super) sym_name: String,
    /// 编译 + 就地 resolve 完成的结果（模块内身份已全部替换为真实符号名）。
    pub(super) result: Result<CompiledFunction, String>,
    /// 本函数**直接引用**的被调实例（符号名 + Instance）：`-O1+` 时 rustc 的
    /// `#[inline]` 实例可能被 MIR inliner 内联掉、不进 CGU 分区；forge 没有
    /// 内联 pass ⇒ 需要按需补编这些实例（`codegen_crate` 的 fixpoint）。
    pub(super) referenced: Vec<(String, Instance<'tcx>)>,
}

/// 一个函数任务的产出：函数结果（任务序 = 组内符号序）+ 任务私有
/// FuncRefTable（登记条目待主线程归并）+ 所属 plan 下标。
pub(super) struct TaskOutcome<'tcx> {
    pub(super) plan: usize,
    pub(super) fns: Vec<FnOutcome<'tcx>>,
    pub(super) table: FuncRefTable,
}

/// 任务编号仅用于该任务，按根登记顺序替换成数据图的 crate 内唯一符号。
pub(super) fn resolve_task_data<'tcx>(
    tcx: TyCtxt<'tcx>,
    graph: &mut crate::global_data::DataGraph<'tcx>,
    task: &mut TaskOutcome<'tcx>,
) {
    // 静态身份与匿名分配分别归并；TLS 的外部声明必须在公共对象事务前显式登记，
    // 不能由重定位名字或访问模型反推符号种类。
    for &def_id in task.table.static_refs() {
        if let Err(error) = graph.reference_static(def_id, task.plan) {
            tcx.dcx()
                .err(format!("code-forge: static reference: {error}"));
        }
    }
    let mut debug_symbols = HashMap::new();
    for (alloc, placeholder) in task.table.data_roots() {
        match graph.resolve(*alloc, task.plan) {
            Ok(name) => {
                debug_symbols.insert(placeholder.clone(), name.clone());
                for outcome in &mut task.fns {
                    if let Ok(function) = &mut outcome.result {
                        for reloc in &mut function.relocations {
                            if reloc.symbol.name() == Some(placeholder.as_str()) {
                                reloc.symbol = code_forge::SymbolRef::named(name.clone());
                            }
                        }
                    }
                }
            }
            Err(error) => {
                tcx.dcx().err(format!("code-forge: data graph: {error}"));
            }
        }
    }
    task.table.resolve_debug_data(&debug_symbols);
}

/// 单函数任务的带 panic 兜底入口（并行/串行两条路径共用同一任务体——
/// par_map 每个元素、串行 map 每个函数各调一次）。panic（ICE 类）→ 该
/// 函数记为 Err（不中止其它函数），主线程统一 dcx 报告后编译失败。
pub(super) fn compile_fn_task_guarded<'tcx>(
    tcx: TyCtxt<'tcx>,
    plans: &[CguPlan<'tcx>],
    pi: usize,
    fi: usize,
    options: &CompileOptions,
    compilation: &crate::compile::Compilation,
) -> TaskOutcome<'tcx> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        compile_fn_task(tcx, plans, pi, fi, options, compilation)
    }))
    .unwrap_or_else(|payload| {
        // worker panic：该函数记为错误，主线程统一 dcx 报告后编译失败——
        // 不 abort（trace.rs panic hook 已打印现场上下文）。
        let msg = if let Some(s) = payload.downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = payload.downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown worker panic".to_string()
        };
        TaskOutcome {
            plan: pi,
            fns: vec![FnOutcome {
                sym_name: format!("<worker panic @plan{pi} item{fi}>"),
                result: Err(format!("codegen worker panic: {msg}")),
                referenced: Vec::new(),
            }],
            table: FuncRefTable::default(),
        }
    })
}

/// 编译 `plans[pi].items[fi]` 这个函数实例（组内 items 为 A1 符号序表）。
/// 任务内私有 FuncRefTable：FuncRef/GlobalId 由本表分配、每函数编译完就地
/// resolve 成真实符号名（本表只读查询），编号不跨函数逃逸 → 无需任何
/// 跨任务共享/加锁。tcx 查询（instance_mir/layout_of/arena 分配）由 rustc
/// 查询引擎执行——本函数可能运行在 rustc 查询池作业线程上（M4 par_map
/// 并行分支），也可运行在主线程（串行分支/非并行模式），两处都是 rustc
/// 注册线程（或主线程本身），查询 TLS 完整（WA-38/M4：自定义 std::thread
/// 无此上下文——见 codegen_crate 注释）。
/// `#[link_section]` 会被本后端**静默忽略**（它只发 `.text`/`.data`/`.rodata` 三段）
/// ⇒ 这里**明确拒绝**。缺口 ID 只在这一处出现（`capability_gaps_guard` 要求恰好一处）。
pub(super) fn reject_link_section(tcx: TyCtxt<'_>, def_id: rustc_hir::def_id::DefId) -> bool {
    let Some(section) = tcx.codegen_fn_attrs(def_id).link_section else {
        return false;
    };
    tcx.dcx().err(format!(
        "{}",
        IrError::capability(
            "LINK_SECTION",
            format!(
                "`#[link_section = \"{section}\"]` 不支持：本后端只发射 .text/.data/.rodata \
                 三段（段名/段标志由发射层决定），放错段既不报错也不生效。请去掉该属性；\
                 或把它迁到对象层的\"任意段\"支持（方案 M4-T4）"
            )
        )
    ));
    true
}

pub(super) fn compile_fn_task<'tcx>(
    tcx: TyCtxt<'tcx>,
    plans: &[CguPlan<'tcx>],
    pi: usize,
    fi: usize,
    options: &CompileOptions,
    compilation: &crate::compile::Compilation,
) -> TaskOutcome<'tcx> {
    let MonoItem::Fn(instance) = &plans[pi].items[fi] else {
        return TaskOutcome {
            plan: pi,
            fns: Vec::new(),
            table: FuncRefTable::default(),
        };
    };
    compile_instance(tcx, instance, pi, options, compilation)
}

/// 编译单个 `Instance`（CGU 分区里的普通函数任务，或 `-O1+` 缺失实例的
/// **按需补编**共用）。`plan` 只影响产出分组/诊断。
pub(super) fn compile_instance<'tcx>(
    tcx: TyCtxt<'tcx>,
    instance: &Instance<'tcx>,
    pi: usize,
    options: &CompileOptions,
    compilation: &crate::compile::Compilation,
) -> TaskOutcome<'tcx> {
    let mut table = FuncRefTable::default();
    let mut fns = Vec::with_capacity(1);
    let mut referenced: Vec<(String, Instance<'tcx>)> = Vec::new();
    {
        let def_id = instance.def_id();
        if crate::trace::trace_enabled("FN", compilation.traces()) {
            eprintln!(
                "[forge] emit plan#{pi} {}",
                crate::trace::def_path(tcx, def_id),
            );
        }
        // 与调用处共用 rustc 的实例化归属查询；跨 crate 泛型副本不能冒充定义 crate 的符号。
        let sym_name = crate::lower::symbol_name_for_instance(tcx, instance, compilation.traces());

        // MonoItem::Fn 实例（含跨 crate 单态化泛型、drop glue 等 shim）
        // 都有 MIR body 可用，统一降级；失败即报错，绝不产出桩函数。
        // 泛型实例的 body 需按实例替换（否则 Call 的 FnDef 常量 substs 含
        // 未替换参数，symbol_name_for_instance 会断言 panic）
        let result: Result<CompiledFunction, String> = (|| {
            if reject_link_section(tcx, instance.def_id()) {
                return Err("`#[link_section]` 已拒绝（诊断见上）".to_string());
            }
            let body = tcx.instance_mir(instance.def);
            let monomorphized = instance.instantiate_mir_and_normalize_erasing_regions(
                tcx,
                ty::TypingEnv::fully_monomorphized(),
                ty::EarlyBinder::bind(tcx, body.clone()),
            );
            let body = tcx.arena.alloc(monomorphized);
            let mut compiled = crate::compile::lower_and_compile(
                tcx,
                instance,
                body,
                &mut table,
                &mut referenced,
                compilation,
                options,
            )
            .map_err(|e| e.to_string())?;
            // 直接调用的重定位符号是 "@{FuncRef 序号}"，替换为真实符号名
            // GlobalAddr 重定位 "G{N}" → 真实数据符号名（两条 resolve 只读
            // 查询本任务表——就地完成，编号不跨函数逃逸）
            if crate::trace::trace_enabled("GLOBAL", compilation.traces()) {
                for r in &compiled.relocations {
                    eprintln!(
                        "[forge] reloc pre={} @{} addend={}",
                        r.symbol, r.offset, r.addend
                    );
                }
            }
            table.resolve_relocs(&mut compiled)?;
            table.resolve_global_relocs(&mut compiled)?;
            if crate::trace::trace_enabled("GLOBAL", compilation.traces()) {
                for r in &compiled.relocations {
                    if r.symbol.name().is_some_and(|name| name.contains("CNT")) {
                        eprintln!("[forge] reloc post={} @{}", r.symbol, r.offset);
                    }
                }
            }
            Ok(compiled)
        })();
        if crate::trace::trace_enabled("FN", compilation.traces())
            && let Ok(code) = &result
        {
            let head: Vec<String> = code
                .code
                .iter()
                .take(8)
                .map(|b| format!("{b:02x}"))
                .collect();
            eprintln!(
                "[forge] size plan#{pi} {sym_name} code_bytes={} head=[{}]",
                code.code.len(),
                head.join(" ")
            );
        }
        fns.push(FnOutcome {
            sym_name,
            result,
            referenced,
        });
    }
    TaskOutcome {
        plan: pi,
        fns,
        table,
    }
}

//! `rustc_codegen_ssa::traits::CodegenBackend` 实现入口。
use super::driver::*;
use super::options::*;
use super::plan::*;
use super::*;

/// rustc 的 `-Zcodegen-backend` 入口实现。
pub struct CodegenLibBackend;

impl CodegenBackend for CodegenLibBackend {
    fn name(&self) -> &'static str {
        "code-forge"
    }

    fn target_cpu(&self, _sess: &Session) -> String {
        // 型号尚未解析；不能报告目标默认型号，假装已经展开其隐含特性。
        "generic".to_string()
    }

    /// 特性属于编译目标，与宿主 CPU、指针位宽和原子访问宽度相互独立。
    /// rustc 统一解析 CLI 启用/禁用及隐含关系；函数属性在逐函数请求中合并。
    fn target_config(&self, sess: &rustc_session::EarlySession) -> rustc_codegen_ssa::TargetConfig {
        // 尚无 CPU 型号数据库，不能把 native 或具体型号悄悄解释为 generic。
        if let Some(cpu) = &sess.opts.cg.target_cpu {
            if cpu != "generic" {
                sess.dcx().fatal(format!("code-forge: unsupported target CPU `{cpu}`; use -Ctarget-cpu=generic and explicit -Ctarget-feature"));
            }
        }
        let mut base = crate::target_features::abi_baseline(&sess.target);
        // 官方解析器展开目标说明中的隐含关系；显式禁用仍保留给 rustc 校验。
        rustc_codegen_ssa::target_features::target_spec_to_backend_features(
            sess,
            |name, enable| {
                if enable {
                    base.insert(name);
                } else {
                    base.remove(name);
                }
            },
        );
        let internal_target_features =
            rustc_codegen_ssa::target_features::internal_target_features::<1>(
                sess,
                |name| std::iter::once(name).collect(),
                |name| base.contains(name),
            );
        rustc_codegen_ssa::TargetConfig {
            internal_target_features,
            // 未有完整降级和执行证据，不能让 core 的 cfg 选择不可靠的浮点路径。
            has_reliable_f16: false,
            has_reliable_f16_math: false,
            has_reliable_f16b: false,
            has_reliable_f128: false,
            has_reliable_f128_math: false,
        }
    }

    fn codegen_crate<'tcx>(&self, tcx: TyCtxt<'tcx>) -> Box<dyn Any> {
        // 每次 codegen_crate 只解析一次。普通任务、按需补编和 shim 借用同一值；
        // 显式非法覆盖在分发任务前报错，不能被当作“未设置”而继承 rustc 等级。
        let crate::compile::Configuration {
            options,
            traces,
            threads: forge_threads,
            single_object: force_single,
        } = match crate::compile::Configuration::from_env(tcx.sess.opts.optimize) {
            Ok(configuration) => configuration,
            Err(message) => {
                tcx.dcx().err(message);
                return Box::new(CompiledModules {
                    modules: Vec::new(),
                    allocator_module: None,
                });
            }
        };
        let options = options.with_target_features(
            code_forge::backend::TargetFeatures::from_names(
                tcx.sess
                    .internal_target_features
                    .iter()
                    .map(|name| name.as_str().to_owned()),
            )
            .expect("rustc target feature names"),
        );
        crate::trace::install_panic_hook();

        // v27 M4-② / `WA-04`：**用户显式**指定 `-Zshare-generics=yes` 时明确拒绝。
        //
        // 为什么在编译期拒绝：开了它以后，跨 crate 的泛型实例会被"共享"给上游 crate 生成，
        // 而本后端不生成辅助实例 ⇒ 到**链接期**才缺符号（LNK2019），错误离现场很远。
        // 只拒"用户显式指定"（`Some(true)`）；rustc 内部默认决策（`None`）不受影响。
        if tcx.sess.opts.unstable_opts.share_generics == Some(true) {
            tcx.dcx().err(format!(
                "{}",
                IrError::capability(
                    "SHARE_GENERICS",
                    "本后端不支持 `-Zshare-generics=yes`：跨 crate 的泛型实例不会被外部 crate \
                     生成，链接期会缺符号（LNK2019）。请去掉该 flag"
                )
            ));
            return Box::new(CompiledModules {
                modules: Vec::new(),
                allocator_module: None,
            });
        }

        // `[cap:CODEGEN_OPTS]`：**靠 LLVM 管线实现的代码生成选项一律明确拒绝**。
        //
        // 为什么必须拒绝而不是忽略：这些 flag 的语义都由 LLVM 后端实现（LTO 要吃 bitcode、
        // 覆盖率/`-Zsanitizer`/CFG 防护要在 IR 上插桩、PGO 要用 profile 指导优化）。
        // 本后端不吃 bitcode、也不跑那些 pass ⇒ 静默忽略会**悄悄产出与用户预期不同的
        // 产物**（最坏是安全问题：用户以为开了 CFG/ASAN）。实测（2026-10-19）这些 flag
        // 此前全部编译成功、一个都没报。
        //
        // 真正生效且我们**确实实现**的选项不在此列：`-C opt-level`（→ forge-opt）、
        // `-C debuginfo`（→ DWARF5）、`-C codegen-units`（→ 多 CGU）、`-C panic=abort`
        // （`panic=unwind` 另有 `[cap:UNWIND]` 拒绝）、`-C overflow-checks`（→ `Assert` 降级）、
        // `-C no-redzone`（我们从不使用红区）、`-C force-frame-pointers`（我们恒维护 RBP 帧指针）、
        // `-C split-debuginfo=packed`（调试信息本来就并进对象文件）。
        if let Some(msg) = unsupported_codegen_option(tcx) {
            tcx.dcx()
                .err(format!("{}", IrError::capability("CODEGEN_OPTS", msg)));
            return Box::new(CompiledModules {
                modules: Vec::new(),
                allocator_module: None,
            });
        }
        // **产物种类**：本后端只产出**对象文件**（`--emit=obj` / `--emit=link`）。其余
        // LLVM 专属产物我们不产出——此前是**静默什么都不生成**（退出码 0、用户要的文件
        // 根本不存在）：`--emit=asm` / `--emit=llvm-ir` 实测就是"成功但没产物"。
        if let Some(kind) = unsupported_emit_kind(tcx) {
            tcx.dcx().err(format!(
                "{}",
                IrError::capability(
                    "EMIT_KINDS",
                    format!(
                        "`--emit={kind}` 不支持：本后端直接产出机器码对象                         （`--emit=obj`/`--emit=link`）；汇编 / LLVM IR / bitcode 需要 LLVM 侧产物，                         我们既不生成也不伪造（静默不产出比报错更糟）"
                    )
                )
            ));
            return Box::new(CompiledModules {
                modules: Vec::new(),
                allocator_module: None,
            });
        }
        // v28 M5：动态产物（cdylib/dylib/proc-macro）需要 PIC/GOT/PLT/导入表与
        // 动态段，对象层尚未建模 ⇒ **明确拒绝**，不产出坏对象（`prefer-dynamic`
        // 在 `unsupported_codegen_option` 已拒）。
        let dynamic_output = tcx.crate_types().iter().copied().find(|ct| {
            matches!(
                ct,
                rustc_structures::CrateType::Cdylib
                    | rustc_structures::CrateType::Dylib
                    | rustc_structures::CrateType::ProcMacro
            )
        });
        if let Some(ct) = dynamic_output {
            tcx.dcx().err(format!(
                "{}",
                IrError::capability(
                    "DYNAMIC_OUTPUT",
                    format!(
                        "crate-type `{ct:?}` 不支持：动态库需要 PIC/GOT/PLT/导入表与动态段，\
                         对象层尚未建模。请用静态库/可执行文件（`--crate-type=lib/rlib/bin`）"
                    )
                )
            ));
            return Box::new(CompiledModules {
                modules: Vec::new(),
                allocator_module: None,
            });
        }

        // 注册表中的后端持有动态库所有权；加载器可以正常释放，不再泄漏它来
        // 保持函数指针有效。模块编译结束后全局后端仍可被其他编译任务使用。
        // 与 rustc 原生 codegen backend 相同，用户配置的插件属于受信任编译器扩展。
        // 全局后端目录按进程发布一次；同一 rustc 进程的后续 crate 不应再次
        // 注册同名插件。首次加载的错误同样固定并传播给所有编译任务。
        static PLUGINS: std::sync::OnceLock<
            Result<code_forge::forge_plugin::PluginLoader, String>,
        > = std::sync::OnceLock::new();
        match PLUGINS
            .get_or_init(|| unsafe { code_forge::forge_plugin::PluginLoader::load_from_env() })
        {
            Ok(_) => {}
            Err(error) => {
                tcx.dcx().err(format!("ISA 插件加载失败：{error}"));
                return Box::new(CompiledModules {
                    modules: Vec::new(),
                    allocator_module: None,
                });
            }
        }
        let target_triple = format!("{}", tcx.sess.opts.target_triple);

        // 在入口与普通函数编译前验证一次目标，不让未知目标进入生成阶段。
        let Some(compiler) = backend_for_target(&target_triple) else {
            tcx.dcx().err(format!(
                "{}",
                IrError::capability(
                    "TARGET",
                    format!("目标 `{target_triple}` 尚未注册 ISA 后端")
                )
            ));
            return Box::new(CompiledModules {
                modules: Vec::new(),
                allocator_module: None,
            });
        };
        // 插件初始化和目标选择完成后捕获一次；全部任务及运行时桥共享此快照。
        let compilation =
            match crate::compile::Compilation::capture(compiler, &target_triple, traces) {
                Ok(compilation) => compilation,
                Err(error) => {
                    tcx.dcx()
                        .err(format!("code-forge: 编译请求创建失败：{error}"));
                    return Box::new(CompiledModules {
                        modules: Vec::new(),
                        allocator_module: None,
                    });
                }
            };
        let config =
            match crate::object_target::for_session(tcx.sess, compilation.isa(), compilation.abi())
            {
                Ok(config) => std::sync::Arc::new(config),
                Err(error) => {
                    tcx.dcx()
                        .err(format!("code-forge: 目标对象格式不受支持：{error}"));
                    return Box::new(CompiledModules {
                        modules: Vec::new(),
                        allocator_module: None,
                    });
                }
            };
        // 对象头在任何函数生成前确定，普通函数、入口和运行时继承同一目标。
        let options = options
            .with_object_target(Some(config.clone()))
            .with_relocation_model(relocation_model(tcx.sess).expect("重定位模式已在入口校验"));
        let mut compiled_modules = Vec::new();

        // G5 / v27 M2：`panic=unwind` **明确拒绝**（当前后端只支持 panic=abort——没有
        // SEH 展开表（`.pdata`/`.xdata`）、没有 `__rust_eh_personality`、也没有 rustc
        // 侧的 landing pad 降级 ⇒ 真按 unwind 编会产出未定义行为/链接错误）。
        // v27 M2 起这条拒绝**带缺口 ID**（进 `backend-gaps.md` 台账、被
        // `capability_gaps_guard` 双向钉住）——原来只是一个裸字符串，既不在台账里、
        // 也没有守卫覆盖（读者无法从缺口全貌里看到它）。
        let panic_abort = tcx.sess.panic_strategy() == rustc_target::spec::PanicStrategy::Abort;
        if !panic_abort {
            tcx.dcx().err(format!(
                "code-forge: {}",
                IrError::capability(
                    "UNWIND",
                    "panic=unwind 不支持：缺 SEH 展开表（.pdata/.xdata）与 __rust_eh_personality，                     请用 -C panic=abort（决策见 backend-gaps.md 的 UNWIND 行）"
                )
            ));
            compiled_modules.push(CompiledModule {
                name: "empty".to_string(),
                kind: ModuleKind::Regular,
                object: None,
                global_asm_object: None,
                dwarf_object: None,
                bytecode: None,
                assembly: None,
                llvm_ir: None,
            });
            return Box::new(CompiledModules {
                modules: compiled_modules,
                allocator_module: None,
            });
        }

        let outdir = tcx.output_filenames(()).with_extension("").to_path_buf();
        let outdir = outdir
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .to_path_buf();

        // ── M6 Stage B：消费真 CGU 分区（不摊平）──
        // rustc 分区（rustc_monomorphize::partitioning::partition）返回按 CGU
        // **名字符串升序**的列表（确定性、跨会话稳定），每个 CGU 的
        // items 为 FxIndexMap（MonoItem → MonoItemData）；首 CGU 已由 rustc
        // 标为 primary。CGU 数量 ≤ `-C codegen-units`（merge 后）。
        let MonoItemPartitions { codegen_units, .. } = tcx.collect_and_partition_mono_items(());
        if crate::trace::trace_enabled("CGU", compilation.traces()) {
            eprintln!(
                "[forge] rustc partition: codegen_units={} (codegen-units opt={:?})",
                codegen_units.len(),
                tcx.sess.opts.cg.codegen_units
            );
            for cu in codegen_units {
                eprintln!(
                    "[forge]   cgu items={} name={}",
                    cu.items().len(),
                    cu.name()
                );
            }
        }

        // B-v2 门控：debuginfo 关闭或开启都可多对象（开启时每 CGU 对象带
        // 独立 DWARF CU——per-CGU CU，reloc 目标符号=本对象内定义，见下方
        // dwarf 块）；FORGE_SINGLE_OBJECT=1 逃生口强制单对象；单 CGU 天然
        // 单对象（`-C codegen-units=1` 回归锚 = Stage A 语义）。
        let debuginfo_on = tcx.sess.opts.debuginfo != rustc_session::config::DebugInfo::None;
        let debuginfo_full = tcx.sess.opts.debuginfo == rustc_session::config::DebugInfo::Full;
        let multi_object = !force_single && codegen_units.len() > 1;

        // 实例分组计划：单对象 = 1 个（跨 CGU 摊平）计划；多对象 = 每 CGU 一个
        //（组内过滤 allocator shim 并按符号名排序，各 CGU 保留自己的内部副本）。
        let mut plans = build_plans(tcx, codegen_units, multi_object, compilation.traces());
        // 任务启动前发布函数符号的跨 CGU 可见性表（内联副本的残余引用检查用）。
        {
            use code_forge::ir::ir::symbol::Linkage;
            // 单对象模式（plans 只有一个且无 CGU 名）：所有符号都在同一对象里，
            // 内部链接的引用也不会跨对象，直接视为可解析。
            let single_object = plans.iter().all(|plan| plan.cgu_name.is_none());
            let mut map: HashMap<String, bool> = HashMap::new();
            for plan in &plans {
                for (item, info) in &plan.symbols {
                    if matches!(item, MonoItem::Fn(_)) {
                        let name = mono_item_sort_key(tcx, *item, compilation.traces());
                        let external = single_object
                            || !matches!(info.linkage, Linkage::Internal | Linkage::Private);
                        map.insert(name, external);
                    }
                }
            }
            compilation.publish_fn_symbols(map);
        }
        let mut entry = match crate::entry::build(tcx, &compilation, &options) {
            Ok(entry) => entry,
            Err(error) => {
                tcx.dcx().err(format!("code-forge: 入口生成失败：{error}"));
                return Box::new(CompiledModules {
                    modules: Vec::new(),
                    allocator_module: None,
                });
            }
        };
        if let Some(entry) = &entry {
            // 入口只有一个所有者。即使用户定义处于另一 CGU，也不能输出两个强符号。
            if plans.iter().flat_map(|p| &p.items).any(|item| {
                matches!(item, MonoItem::Fn(_) | MonoItem::Static(_))
                    && mono_item_sort_key(tcx, *item, compilation.traces()) == entry.name
            }) {
                tcx.dcx().err(format!(
                    "code-forge: 入口符号 '{}' 与用户定义冲突",
                    entry.name
                ));
                return Box::new(CompiledModules {
                    modules: Vec::new(),
                    allocator_module: None,
                });
            }
            // 外部 Rust main 可能没有本地定义，包装函数本身仍需要一个普通对象。
            if plans.is_empty() {
                plans.push(CguPlan {
                    cgu_name: None,
                    items: Vec::new(),
                    symbols: HashMap::new(),
                });
            }
        }
        // 汇编文本跨 CGU 汇总成一份组成对象；交付阶段并入首个普通对象，
        // 使仅输出对象的用户也能拿到所有汇编定义与重定位。
        let mut global_asm_text: Option<crate::global_asm::GlobalAsmText> = None;

        if plans.is_empty() {
            compiled_modules.push(CompiledModule {
                name: "empty".to_string(),
                kind: ModuleKind::Regular,
                object: None,
                global_asm_object: None,
                dwarf_object: None,
                bytecode: None,
                assembly: None,
                llvm_ir: None,
            });
            return Box::new(CompiledModules {
                modules: compiled_modules,
                allocator_module: None,
            });
        }

        // ── 函数降级任务（M4 机制沿用，M6 按 CGU 分组）──
        // rustc 对 -Zcodegen-backend 只调 codegen_crate 一次、无按 CGU 回调
        // → forge 无法复用 rustc_codegen_ssa 的 per-CGU 调度；函数粒度任务化：
        // 全部 CGU 的**每个函数**是一个独立任务（任务序 = CGU 名升序 × 组内
        // 符号序——确定性），任务私有 FuncRefTable（FuncRef/GlobalId 以结构化
        // 引用留在机器码产物、每函数编译完就地 resolve——不跨函数逃逸，任务私有
        // 零加锁）。数据根按任务序交给 DataGraph 解析身份与依赖，调试条目单独归并；
        // 最终数据符号不能包含查询池分配的 AllocId，也不能按字节相等合并地址身份。
        //
        // ⚠️ 宿主线程上下文（WA-38，M4 根治）：rustc 1.99/1.100 查询引擎
        // 统一为 WorkerLocal——tcx 查询只能在 rustc 自建池线程上执行
        //（WorkerLocal registry / 作业 TLV ImplicitCtxt / per-thread
        // SessionGlobals 三者只由 rustc 池线程持有且**无注册 API**）→ M3
        // 的 `std::thread` 自建池方案是死路。根治：直接复用 rustc 自家并行
        // 原语 `rustc_data_structures::sync::par_map`——rustc_codegen_ssa 在
        // -Z threads>=2（`sess.opts.jobs.frontend.is_some()`）时用同一原语
        // 把 per-CGU 编译作为**嵌套池作业**并行（该原语与 LLVM 无关）。
        // forge 的 codegen_crate 本身运行在 rustc 池作业线程上（可安全跑
        // tcx 查询），par_map 的嵌套作业继承全套线程上下文 → 每个有界 lane
        // 顺序执行连续任务。par_* 在非并行模式自动退化为**当前线程
        // 按输入序串行**——行为与串行 map 恒等（产物一致）。
        let mut work: Vec<(usize, usize)> = Vec::new(); // (plan 下标, items 内下标)
        for (pi, plan) in plans.iter().enumerate() {
            for (fi, item) in plan.items.iter().enumerate() {
                if matches!(item, MonoItem::Fn(_)) {
                    work.push((pi, fi));
                }
            }
        }
        // M4 并行门控：env 显式要求并行（FORGE_CODEGEN_THREADS>1）&& rustc
        // 前端并行池存在（-Z threads>=2 / --jobs-frontend）&& 函数数 >1。
        let rustc_pool = tcx.sess.opts.jobs.frontend.is_parallel();
        let parallel = forge_threads > 1 && rustc_pool && work.len() > 1;
        let lanes = forge_threads
            .max(1)
            .min(work.len().max(1))
            .min(compilation.lane_capacity());
        if parallel {
            eprintln!(
                "[forge] FORGE_CODEGEN_THREADS>1 + rustc 并行前端（-Z threads）：\
                 {} 个函数降级任务（{} CGU，{lanes} lanes）提交到 rustc 查询池（par_map，确定序保序）",
                work.len(),
                plans.len()
            );
        } else if forge_threads > 1 && !rustc_pool && work.len() > 1 {
            eprintln!(
                "[forge] FORGE_CODEGEN_THREADS={forge_threads} 但 rustc 无并行前端\
                 （-Z threads>=2，经 RUSTFLAGS 传入）——forge 函数并行需 rustc 查询池\
                 （WA-38/M4），当前串行编译（产物不变）"
            );
        }
        let mut tasks: Vec<TaskOutcome<'tcx>> = if parallel {
            // Forge 的资源及 trait object 已保证 Send + Sync；只在 rustc 查询池
            // 边界转换为其 DynSync/DynSend，不能让通用后端依赖 rustc 私有标记。
            let shared = rustc_data_structures::marker::IntoDynSyncSend(&compilation);
            let chunks: Vec<Vec<TaskOutcome<'tcx>>> = rustc_data_structures::sync::par_map(
                work.chunks(work.len().div_ceil(lanes)),
                |chunk| {
                    chunk
                        .iter()
                        .map(|&(pi, fi)| {
                            compile_fn_task_guarded(tcx, &plans, pi, fi, &options, &shared)
                        })
                        .collect::<Vec<_>>()
                },
            );
            chunks.into_iter().flatten().collect()
        } else {
            work.iter()
                .copied()
                .map(|(pi, fi)| {
                    compile_fn_task_guarded(tcx, &plans, pi, fi, &options, &compilation)
                })
                .collect()
        };

        // 失败任务不是缺失定义，不能再按需编译；否则旧任务的调试记录会与重试记录
        // 冲突，把真正的 lowering 错误掩盖成重复发布。先完整报告任务失败再终止事务。
        for function in tasks.iter().flat_map(|task| &task.fns) {
            if let Err(error) = &function.result {
                tcx.dcx().err(format!(
                    "code-forge: 编译 {} 失败: {error}",
                    function.sym_name
                ));
            }
        }
        if tcx.dcx().has_errors().is_some() {
            return Box::new(CompiledModules {
                modules: Vec::new(),
                allocator_module: None,
            });
        }

        // 先构建静态根，再按确定性函数任务序解析匿名根。数据中的函数指针也进入
        // 按需补编闭包，不能只考虑代码里的直接调用。此阶段尚未发布任何对象。
        let mut data_graph = crate::global_data::DataGraph::new(tcx, compilation.traces());
        for (pi, plan) in plans.iter().enumerate() {
            for item in &plan.items {
                if let MonoItem::Static(def_id) = item {
                    if reject_link_section(tcx, *def_id) {
                        continue;
                    }
                    if let Err(error) =
                        data_graph.add_static(*def_id, pi, plan.symbols[item].clone())
                    {
                        tcx.dcx().err(format!("code-forge: {error}"));
                    }
                }
            }
        }
        for task in &mut tasks {
            resolve_task_data(tcx, &mut data_graph, task);
        }

        // ── 按需补编：`AvailableExternally` 实例（-O1+ 的 MIR inliner 缺口）──
        // rustc 在 -O1+ 会把 `#[inline]` 实例内联进调用者、并把独立定义标成
        // available-externally（**不进 CGU 分区**）；forge 优化器没有内联 pass，
        // 直接调用点会留下未定义符号（sort 的 `CopyOnDrop::drop`/`revswap`）。
        // 这里用 lowering 期间登记的 (符号名, Instance) 做 fixpoint，把缺失实例
        // 补编到**第一个 CGU**（不新增 CGU/对象：多对象与 DWARF per-CGU 的
        // 对象数契约不变）。
        let mut extra_items: Vec<MonoItem<'tcx>> = Vec::new();
        let mut extra_outcomes: Vec<TaskOutcome<'tcx>> = Vec::new();
        {
            const EXTRA_PI: usize = 0;
            let mut emitted: std::collections::HashSet<String> = tasks
                .iter()
                .flat_map(|t| t.fns.iter())
                .filter(|f| f.result.is_ok())
                .map(|f| f.sym_name.clone())
                .collect();
            let mut seen: std::collections::HashSet<String> = emitted.clone();
            let mut queue: Vec<(String, Instance<'tcx>)> =
                std::mem::take(&mut data_graph.functions);
            if let Some(entry) = &entry {
                queue.extend(entry.referenced.iter().cloned());
            }
            for t in &tasks {
                for f in &t.fns {
                    queue.extend(f.referenced.iter().cloned());
                }
            }
            loop {
                let mut newly: Vec<(String, Instance<'tcx>)> = Vec::new();
                for (sym, inst) in queue.drain(..) {
                    if emitted.contains(&sym) || !seen.insert(sym.clone()) {
                        continue;
                    }
                    // 上游 crate 已提供定义（非泛型/非 inline 的外部项，如
                    // `core::panicking::panic`）：不在本 crate 发射，也不能按需补编
                    //（`instance_mir` 对这种实例没有 MIR）。`upstream_monomorphization`
                    // 表达的正是"上游会 codegen"；`#[inline]`/泛型实例返回 None
                    // ——这些即使 impl 无泛型参数（`<i32 as Ord>::cmp`）也必须在本
                    // crate 单态化发射（kitchen 探针实测：漏了会链接缺符号）。
                    if inst.upstream_monomorphization(tcx).is_some() {
                        continue;
                    }
                    // 没有 MIR 的实例（`extern` 块声明、无 body 的项）也不能补编：
                    // `instance_mir` 会 ICE（`can't type-check body of …`）。
                    if !tcx.is_mir_available(inst.def_id()) {
                        continue;
                    }
                    newly.push((sym, inst));
                }
                if newly.is_empty() {
                    break;
                }
                for (sym, inst) in newly {
                    if crate::trace::trace_enabled("FN", compilation.traces()) {
                        eprintln!("[forge] on-demand instance {sym}");
                    }
                    let mut outcome =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            compile_instance(tcx, &inst, EXTRA_PI, &options, &compilation)
                        }))
                        .unwrap_or_else(|_| TaskOutcome {
                            plan: EXTRA_PI,
                            fns: Vec::new(),
                            table: FuncRefTable::default(),
                        });
                    // 补编失败（含 worker panic）⇒ 不把这个 item 放进 CGU0：
                    // 发射按 `plan.items` 与 outcomes 对位，空 outcome 会错位。
                    if outcome.fns.is_empty() {
                        continue;
                    }
                    resolve_task_data(tcx, &mut data_graph, &mut outcome);
                    queue.append(&mut data_graph.functions);
                    for f in &outcome.fns {
                        queue.extend(f.referenced.iter().cloned());
                        if f.result.is_ok() {
                            emitted.insert(f.sym_name.clone());
                        }
                    }
                    extra_items.push(MonoItem::Fn(inst));
                    extra_outcomes.push(outcome);
                }
            }
            if extra_items.is_empty() {
                seen.clear();
            }
        }
        if !extra_items.is_empty() {
            if crate::trace::trace_enabled("FN", compilation.traces()) {
                eprintln!(
                    "[forge] on-demand: {} extra instances appended to CGU0",
                    extra_items.len()
                );
            }
            // 追加到 CGU0 的 items 末尾，并把对应 TaskOutcome 插到 CGU0 任务段之后
            //（归并循环按 plan 连续消费 tasks）。
            let split = tasks.iter().take_while(|t| t.plan == 0).count();
            for (k, mut t) in extra_outcomes.into_iter().enumerate() {
                t.plan = 0;
                tasks.insert(split + k, t);
            }
            for item in extra_items {
                plans[0].symbols.insert(
                    item,
                    crate::symbols::on_demand(
                        config.format() == code_forge::forge_object::target::BinaryFormat::Coff,
                    ),
                );
                plans[0].items.push(item);
            }
        }
        // 调试记录只归并到所属对象，不能跨 CGU 用符号名合并泛型函数副本。
        // 数据图已按任务确定所有者并替换占位名，帧位置也已在各任务内解析。
        let mut debug_by_plan: Vec<crate::dwarf::instances::DebugTasks> =
            (0..plans.len()).map(|_| Default::default()).collect();
        let mut outcomes_by_plan: Vec<Vec<FnOutcome<'tcx>>> = Vec::new();
        outcomes_by_plan.resize_with(plans.len(), Vec::new);
        {
            let mut task_iter = tasks.into_iter().peekable();
            let mut total_fns = 0usize;
            for (pi, plan_outcomes) in outcomes_by_plan.iter_mut().enumerate() {
                // 任务按 (plan, fn 序) 保序（par_map 保输入序、串行 map 天然保序）
                while let Some(t) = task_iter.peek() {
                    if t.plan != pi {
                        break;
                    }
                    let mut t = task_iter.next().expect("M6: task 队列错位");
                    debug_by_plan[pi]
                        .append(t.table.take_debug_tasks())
                        .unwrap_or_else(|error| {
                            tcx.dcx().fatal(format!(
                                "code-forge: debug task publication in plan {pi}: {error}"
                            ))
                        });
                    total_fns += t.fns.len();
                    plan_outcomes.append(&mut t.fns);
                }
            }
            debug_assert!(
                task_iter.next().is_none(),
                "M6: 残留未归并的任务（plans/任务序错位）"
            );
            // 计划里的 Fn 实例数 = 初始 work + 按需补编追加到 CGU0 的实例。
            let expected_fns = plans
                .iter()
                .flat_map(|p| p.items.iter())
                .filter(|item| matches!(item, MonoItem::Fn(_)))
                .count();
            debug_assert_eq!(
                total_fns, expected_fns,
                "M6: worker 归并结果数必须等于函数实例数"
            );
        }
        let _ = work; // work 已消费（仅计数用）

        // 每 CGU 一个对象事务：先收集全部内容，布局后生成 DWARF，成功才写 .o。
        // 组内 Fn 结果和调试记录按 (CGU, 符号序) 消费。
        // 跨 CGU 引用经符号名 UNDEF 由链接器解析（COFF 标准）；数据记录仅
        // owner CGU 定义。
        // CU 名使用 crate 根文件；函数、语句和变量各自保留真实来源，稍后建立 CU 文件表。
        let dwarf_ctx = if debuginfo_on {
            let producer = format!(
                "code-forge {} (rustc {})",
                env!("CARGO_PKG_VERSION"),
                option_env!("CFG_VERSION").unwrap_or("")
            );
            // 源文件名：CU DW_AT_name + .debug_line file 条目必须指向磁盘上的
            // 真实源文件（gdb `list`/源码断点按此打开文件；crate 名匹配不到
            // .rs 文件）。取本地 crate 根模块所在文件。
            // rustc_span::FileName 无 Display（1.100 已移除）；Real 变体经
            // local_path() 取磁盘路径。
            let root_name = tcx
                .sess
                .source_map()
                .lookup_source_file(
                    tcx.def_span(rustc_hir::def_id::LOCAL_CRATE.as_def_id())
                        .lo(),
                )
                .name
                .clone();
            let src_file = match &root_name {
                rustc_span::FileName::Real(rf) => rf
                    .local_path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "<unknown>".to_string()),
                _ => "<unknown>".to_string(),
            };
            Some((producer, src_file))
        } else {
            None
        };

        // 目标约定的**链接层重定位表**（数据来自 conventions/*.toml）：对象层只
        // 按 `(格式, ISA 语义名)` 查表落链接器类型，没有 arch 分支（v27 M6-98）。
        let link_table = compilation.object_link();
        for (pi, plan) in plans.iter().enumerate() {
            if crate::trace::trace_enabled("CGU", compilation.traces()) {
                eprintln!(
                    "[forge] plan#{pi} cgu={} items={}",
                    plan.cgu_name.as_deref().unwrap_or("<single>"),
                    plan.items.len()
                );
            }
            let mut functions = Vec::new();
            let mut plan_fns = std::mem::take(&mut outcomes_by_plan[pi]).into_iter();
            let debug = &debug_by_plan[pi];
            // 机器行和代码尺寸与对象一起存活。同名副本可有不同帧、代码长度和来源，
            // 这些值不能从全局符号表取首个匹配项或让后一个对象覆盖。
            let mut fn_line_tables: HashMap<String, Vec<(u32, SourceLocation)>> = HashMap::new();
            let mut fn_sizes: HashMap<String, u64> = HashMap::new();

            // 组内实例按符号序收集，任务归并不改变定义顺序；此时尚未修改对象。
            for item in plan.items.iter() {
                match item {
                    MonoItem::Fn(_) => {
                        let outcome = plan_fns.next().expect("M6: Fn emission 顺序错位");
                        match outcome.result {
                            Ok(compiled_func) => {
                                if crate::trace::trace_enabled("GLOBAL", compilation.traces()) {
                                    eprintln!(
                                        "[forge] plan#{pi} add_function sym={}",
                                        outcome.sym_name
                                    );
                                }
                                fn_sizes.insert(
                                    outcome.sym_name.clone(),
                                    compiled_func.code.len() as u64,
                                );
                                // B1：收集该函数的 per-statement 行号表（主库 emission
                                // 输出 (机器码偏移, 行)）——debuginfo 开启时 dwarf.rs
                                // 生成 .debug_line 的每语句条目。
                                if !compiled_func.line_entries.is_empty() {
                                    fn_line_tables.insert(
                                        outcome.sym_name.clone(),
                                        compiled_func.line_entries.clone(),
                                    );
                                }
                                functions.push((
                                    outcome.sym_name,
                                    compiled_func,
                                    plan.symbols[item].clone(),
                                ));
                            }
                            Err(e) => {
                                tcx.dcx().err(format!(
                                    "code-forge: failed to compile '{}': {e}",
                                    outcome.sym_name
                                ));
                            }
                        }
                    }
                    MonoItem::Static(_) => {} // 数据图已在按需补编前完整收集。
                    MonoItem::GlobalAsm(item_id) => {
                        // v27 M2：不再是 `[WA-03] 不支持`——把模板展开进收集器，
                        // 循环外统一汇编，再由 object_output 合入普通对象（见 global_asm.rs）。
                        let collector = global_asm_text.get_or_insert_with(|| {
                            crate::global_asm::GlobalAsmText::new(&tcx.sess.target.arch)
                        });
                        if let Err(e) = collector.push_item(tcx, *item_id, compilation.traces()) {
                            tcx.dcx().err(format!("code-forge: {e}"));
                        }
                    }
                }
            }
            debug_assert!(plan_fns.next().is_none(), "M6: 残留未消费的 fn 结果");
            if pi == 0 {
                if let Some(entry) = entry.take() {
                    functions.push((entry.name, entry.body, Default::default()));
                }
            }

            // 编译失败不能拿缺失函数的输入继续布局。其他计划仍可收集诊断。
            if tcx.dcx().has_errors().is_some() {
                continue;
            }
            let input = ObjectInput {
                comdats: &[],
                endianness: crate::types::ir_data_layout(tcx).endianness,
                functions: functions
                    .iter()
                    .map(|(name, body, symbol)| ObjectFunction {
                        name,
                        body: Some(body),
                        symbol,
                    })
                    .collect(),
                // 可变性决定段权限，含指针不意味着可写；分配只由其 owner 定义。
                data: data_graph
                    .records
                    .iter()
                    .filter(|r| r.owner == pi)
                    .map(|r| r.object_data())
                    .collect(),
            };
            let layout = match ObjectLayout::new(&config, &input, link_table) {
                Ok(layout) => layout,
                Err(e) => {
                    tcx.dcx().err(format!("code-forge: 对象布局失败：{e}"));
                    continue;
                }
            };
            let mut debug_sections = Vec::new();

            // C1/C2 DebugInfo（B-v2 per-CGU CU）：`-C debuginfo` 非 None 时
            // **每个有函数的对象**生成独立 DWARF CU（.debug_line/.debug_line_str/
            // .debug_info/.debug_aranges/.debug_abbrev）并入该对象；CFI由对象事务直接消费帧产物
            // ——CU 内引用的符号 = 本对象已定义的函数（add_function 已登记），
            // 满足 add_dwarf 的同文件定义约束；纯数据对象不产 dwarf。
            if debuginfo_on && !debug.line_entries().is_empty() {
                // 函数声明与机器指令完整来源合并；DWARF 生成器统一分配本 CU 的文件号。
                // 仅剔除本对象发射失败的函数，跨对象同名定义从未进入此所有者。
                let entries: Vec<(String, SourceLocation)> = debug
                    .line_entries()
                    .iter()
                    .filter(|(s, _)| fn_sizes.contains_key(s))
                    .cloned()
                    .collect();
                if !entries.is_empty() {
                    let fns: Vec<(String, SourceLocation, Vec<(u32, SourceLocation)>)> = entries
                        .iter()
                        .map(|(s, l)| {
                            let stmts = fn_line_tables.get(s).cloned().unwrap_or_default();
                            (s.clone(), l.clone(), stmts)
                        })
                        .collect();
                    let functions: Vec<_> = debug
                        .functions()
                        .iter()
                        .filter(|function| fn_sizes.contains_key(function.symbol()))
                        .cloned()
                        .collect();
                    let (producer, src_file) =
                        dwarf_ctx.as_ref().expect("debuginfo_on ⇒ dwarf_ctx 存在");
                    let spaces = crate::dwarf::DwarfAddressSpaces {
                        default: tcx.data_layout.default_address_space.0,
                        classes: std::collections::HashMap::new(),
                    };
                    // 与对象事务借用同一批最终函数；变量位置仅投影帧基址列，不再复制帧事件。
                    let frame_registers = input
                        .functions
                        .iter()
                        .filter_map(|function| {
                            let register = function.body?.cfi.as_ref()?.entry.frame_register?;
                            Some((function.name, register))
                        })
                        .collect();
                    let sections =
                        crate::dwarf::build_dwarf_sections(crate::dwarf::DebugUnitInput {
                            target: crate::dwarf::DwarfTarget::new(
                                tcx.sess.target.pointer_width.into(),
                                crate::types::ir_data_layout(tcx).endianness,
                            )
                            .unwrap_or_else(|e| tcx.dcx().fatal(e)),
                            lines: &fns,
                            functions: &functions,
                            frame_registers: &frame_registers,
                            spaces: &spaces,
                            producer,
                            source: src_file,
                            code_span: layout
                                .text_span_from(&fns[0].0)
                                .unwrap_or_else(|e| tcx.dcx().fatal(e.to_string())),
                            function_sizes: &fn_sizes,
                            full: debuginfo_full,
                        })
                        .unwrap_or_else(|e| tcx.dcx().fatal(e));
                    // 地址与段偏移各自携带宽度，object 选择绝对地址/段偏移重定位。
                    debug_sections = sections;
                }
            }

            // 写入对象文件到磁盘（单对象 = forge_codegen_output.o——Stage A 的同名锚，
            // 多对象 = forge_codegen_output.{cgu 名}.o）。**这个名字保持不变**：
            // 确定性与数据符号两类测试都按 `forge_codegen_output*` 前缀认产物。
            // 此处只写组成对象；用户输出在所有 CGU/汇编完成并验证后统一交付。
            let module_name = match &plan.cgu_name {
                Some(cgu) => format!("forge_codegen_output.{cgu}"),
                None => "forge_codegen_output".to_string(),
            };
            let obj_path = outdir.join(format!("{module_name}.o"));
            // finish 消费事务；晚期重定位或调试失败时丢弃全部状态，绝不写半成品。
            let bytes = match layout.finish(&debug_sections) {
                Ok(bytes) => bytes,
                Err(e) => {
                    tcx.dcx().err(format!("code-forge: 对象构建失败：{e}"));
                    continue;
                }
            };
            match std::fs::write(&obj_path, bytes) {
                Ok(()) => {
                    compiled_modules.push(CompiledModule {
                        name: plan.cgu_name.clone().unwrap_or_else(|| module_name.clone()),
                        kind: ModuleKind::Regular,
                        object: Some(obj_path),
                        global_asm_object: None,
                        dwarf_object: None,
                        bytecode: None,
                        assembly: None,
                        llvm_ir: None,
                    });
                }
                Err(e) => {
                    tcx.dcx()
                        .err(format!("code-forge: failed to write object file: {e}"));
                }
            }
        }

        // global_asm_object 在这里暂存组成对象路径；object_output 合成成功后清空，
        // 防止 rustc 将同一份汇编再链接一次。此时尚未发布用户请求的对象。
        // 汇编或合成失败都阻止交付，不能把缺失符号的普通对象当作成功产物。
        if let Some(collector) = &global_asm_text
            && !collector.is_empty()
        {
            match collector.assemble(&outdir, &target_triple) {
                Ok(obj) => {
                    if let Some(first) = compiled_modules.first_mut() {
                        first.global_asm_object = Some(obj);
                        crate::trace::trace_enabled("GLOBAL", compilation.traces()).then(|| {
                            eprintln!(
                                "[forge] global_asm: {} 项已汇编，等待对象交付阶段合成",
                                collector.count()
                            )
                        });
                    } else {
                        // 没有对象模块（不应发生：至少有一个 CGU 计划）——不静默。
                        let _ = tcx.dcx().err(
                            "code-forge: [cap:GLOBAL_ASM] 有 global_asm 项但没有对象模块可挂载",
                        );
                    }
                }
                Err(e) => {
                    let _ = tcx.dcx().err(format!("code-forge: {e}"));
                }
            }
        }

        let allocator_module = if tcx.dcx().has_errors().is_none() {
            match crate::link_runtime::build(tcx, &config, &compilation, &options, &outdir) {
                Ok(module) => module,
                Err(e) => {
                    tcx.dcx()
                        .err(format!("code-forge: 链接运行时构建失败：{e}"));
                    None
                }
            }
        } else {
            None
        };
        if tcx.dcx().has_errors().is_none()
            && let Err(e) = crate::object_output::deliver(tcx, &config, &mut compiled_modules)
        {
            tcx.dcx().err(format!("code-forge: 对象交付失败：{e}"));
        }
        Box::new(CompiledModules {
            modules: compiled_modules,
            allocator_module,
        })
    }

    fn join_codegen(
        &self,
        ongoing_codegen: Box<dyn Any>,
        _sess: &Session,
        _incr_comp_session: Option<&IncrCompSession>,
        _outputs: &OutputFilenames,
        _crate_info: &CrateInfo,
    ) -> (CompiledModules, WorkProductMap) {
        let compiled_modules = *ongoing_codegen
            .downcast::<CompiledModules>()
            .expect("codegen results");

        let mut work_products = rustc_data_structures::unord::UnordMap::default();

        // M6 Stage B：每 CGU 一个 WorkProduct（module.name = CGU 名 →
        // WorkProductId::from_cgu_name，rustc 侧按 CGU 粒度记录——增量到
        // CGU 粒度由此获得；单对象模式 = 单个 WorkProduct，与 Stage A 一致）。
        for module in &compiled_modules.modules {
            if let Some(ref obj_path) = module.object {
                let wp_id = WorkProductId::from_cgu_name(&module.name);
                let mut saved = rustc_data_structures::unord::UnordMap::default();
                saved.insert("o".to_string(), obj_path.to_string_lossy().to_string());
                work_products.insert(
                    wp_id,
                    WorkProduct {
                        cgu_name: module.name.clone(),
                        saved_files: saved,
                    },
                );
            }
        }

        (compiled_modules, work_products)
    }
    // link() 使用 trait 的默认实现 (link_binary)
}

// ============================================================
// M6 Stage B：CGU 分区 → 实例分组计划
// ============================================================

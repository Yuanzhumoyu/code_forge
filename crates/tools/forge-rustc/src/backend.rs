//! CodegenBackend 外壳：rustc 入口 → CGU 分区 → 逐 CGU 降级编译 →
//! 每 CGU 独立对象文件写出 → 汇编合成与用户输出交付 → 增量元数据（多 WorkProduct）。
//!
//! # M3/M4/M5 演进（并行 CGU Stage A）→ M6（并行 CGU Stage B）
//!
//! Stage A（M3-M5）：单对象单模块。`collect_instances` 把 **全部 CGU 摊平**
//! 按符号名排序，函数降级任务（M4 起经 `rustc_data_structures::sync::par_map`
//! 提交 rustc 查询池）私有 FuncRefTable 归并后主线程**单 ObjectWriter** 按
//! 全局符号序 emission——产物与 `-C codegen-units` 无关（单 .o，链接器一次
//! 拿一个对象）。现行数据身份与发射由 global_data::DataGraph 管理。
//!
//! Stage B（M6，本版）：**每 CGU 独立对象文件 + 多 CompiledModule/WorkProduct**
//! （rustc 原生多对象形态，CGU 级增量由此可得）。rustc 对 -Zcodegen-backend
//! 只调 codegen_crate 一次、无按 CGU 回调（LLVM 在自己 codegen_crate 内并行，
//! forge 不可复用）→ forge 侧消费 `collect_and_partition_mono_items` 的**真
//! CGU 分区**（rustc 已按 CGU 名排序、跨会话稳定），每 CGU：
//! - 组内实例按符号名排序（确定性，沿用 A1 排序键）；
//! - 组内函数任务沿用 M4 原语（par_map 到 rustc 池，否则串行 map——两条路径
//!   共用同一任务体，产物一致）；任务私有表归并到组表；
//! - 组内收集 ObjectInput，ObjectLayout 布局后生成 DWARF，finish 成功才写
//!   `forge_codegen_output.{cgu}.o`；失败丢弃事务，不复用已失败的 writer；
//! - **数据 owner 归并**：静态、promoted 和虚表在 DataGraph 中保留分配身份，
//!   按确定性根/边遍历分配 crate 内唯一符号；只有 owner CGU 发射数据，
//!   其余 CGU 的函数对同符号走 UNDEF 外部引用 → 链接器解析（COFF 标准，
//!   无 LNK2005）。函数保留 rustc 分区的内部副本和链接属性；局部同名符号
//!   属于各自对象，弱共享定义由系统链接器合并，不扩张为公开强定义。
//! - 跨 CGU 函数引用 = 任务内就地 resolve 成真实符号名（M4 机制）→ 对象间
//!   UNDEF + 链接器解析。
//! - alloc/TLS 运行时由最终链接单元的独立 allocator_module 持有，不进入普通 CGU/rlib。
//! - **B-v2（debuginfo per-CGU CU）**：`-C debuginfo>=1` 不再强制单对象——
//!   每个有函数的 CGU 对象并入**独立 DWARF CU**（.debug_info/.debug_line/
//!   .debug_aranges/.debug_frame 等，CU 内 reloc 只引用本对象已定义函数符号，
//!   满足 add_dwarf 同文件定义约束）；纯数据对象不产 dwarf。
//!
//! 门控：env `FORGE_SINGLE_OBJECT=1` 或单 CGU（`-C codegen-units=1` 回归锚）
//! 回退 **Stage A 单对象路径**（跨 CGU 摊平 + 全局符号序 + 单 writer 尾注
//! 数据/dwarf——cgu=1 行为等价保持）。默认 rustc codegen-units=16，但非增量
//! 下 rustc 会合并过小 CGU（NON_INCR_MIN_CGU_SIZE，见 WA-39）——单模块小
//! crate 通常单 CGU → 单对象路径；显式 codegen-units + 多模块/大 crate 才
//! 产生多分区 → 多对象常态路径。

use crate::compile::backend_for_target;
use crate::func_ref::FuncRefTable;
use crate::prelude::*;
use code_forge::backend::CompileOptions;
use code_forge::forge_object::{ObjectFunction, ObjectInput, ObjectLayout};
use rustc_middle::mono::{CodegenUnit, MonoItemPartitions};

/// 这些选项的"关闭"拼写（`Debug` 形式）。用拼写而不是变体路径比较：这些枚举在
/// rustc 内部**反复改名/搬家**（`Lto`→`LtoCli`、`ControlFlowGuard`→`CFGuard`），
/// 而"关"总归是 `Unspecified`（= 目标默认）/`No`/`Off`/`Disabled`/`None` 之一。
/// **认不出就当开着**（fail-closed：宁可多拒一次并让用户看到实际拼写，
/// 绝不静默放过一个安全特性开关）。
fn option_is_off(value: &impl std::fmt::Debug) -> bool {
    matches!(
        format!("{value:?}").as_str(),
        "Unspecified" | "No" | "Off" | "Disabled" | "None" | "Default"
    )
}

/// 用户请求了**本后端不产出**的产物种类？返回它的 `--emit=` 拼写。
///
/// 覆盖面：只判"需要 LLVM 侧产物"的那几种。`Exe`（链接）、`Object`（对象）、
/// `Metadata`（rustc 自己写）、`DepInfo`、`Mir` 都不在此列。
///
/// 为什么必须显式拒绝：`--emit=asm`/`--emit=llvm-ir` 在本后端上**静默什么都不生成**
/// （退出码 0，用户要的文件根本不存在）——实测如此。静默不产出比报错更伤人。
fn unsupported_emit_kind(tcx: TyCtxt<'_>) -> Option<&'static str> {
    use rustc_session::config::OutputType;
    // 固定顺序，保证报错稳定（output_types 的遍历序不定）。
    // 本 rustc 的 `OutputType` 变体全集：Assembly / Bitcode / DepInfo / Exe /
    // LlvmAssembly / Metadata / Mir / Object / ThinLinkBitcode（**没有** `LlvmIr`，
    // LLVM IR 就是 `LlvmAssembly`）——所以这里只列四个"需要 LLVM 侧产物"的。
    const ORDER: [(OutputType, &str); 4] = [
        (OutputType::Assembly, "asm"),
        (OutputType::LlvmAssembly, "llvm-ir"),
        (OutputType::Bitcode, "llvm-bc"),
        (OutputType::ThinLinkBitcode, "thin-link-bitcode"),
    ];
    ORDER
        .iter()
        .find(|(ty, _)| tcx.sess.opts.output_types.contains_key(ty))
        .map(|(_, name)| *name)
}

fn unsupported_codegen_option<'tcx>(tcx: TyCtxt<'tcx>) -> Option<String> {
    let cg = &tcx.sess.opts.cg;
    let opts = &tcx.sess.opts;

    // LTO / 位码：两者都建立在"后端吐 LLVM bitcode"之上，我们吐的是成品对象文件。
    // 注意：**不拒 `-C embed-bitcode`**。它在新版 rustc 里默认就是开（rlib 里存 bitcode
    // 供下游 LTO 用）——本后端不产出 bitcode，但这个选项不改变**本次产物**的语义，
    // 只是"给下游留不留料"。拒它会拒掉每一次正常构建（实测踩过）。
    if !option_is_off(&cg.lto) {
        return Some(format!(
            "`-C lto`（当前 {:?}）不支持：LTO 需要后端产出 LLVM bitcode，\
             本后端直达机器码/对象文件。请去掉 `-C lto`（跨 crate 优化本后端不做）",
            cg.lto
        ));
    }
    // 覆盖率 / 插桩 / PGO / CFG 防护 / sanitizer：全是 LLVM pass 或 IR 插桩的语义。
    if !option_is_off(&cg.instrument_coverage) {
        return Some(
            "`-C instrument-coverage` 不支持：覆盖率计数与 `__llvm_covmap` 段由 LLVM 插桩产生，\
             本后端没有该管线。请去掉该 flag（覆盖率请用 LLVM 后端构建）"
                .to_string(),
        );
    }
    if !opts.unstable_opts.sanitizer.is_empty() {
        return Some(format!(
            "`-Zsanitizer`（当前 {:?}）不支持：sanitizer 是在 IR 上插桩的 LLVM pass，\
             本后端没有该管线 ⇒ 静默忽略会让你以为有检测、实际没有。请去掉该 flag",
            opts.unstable_opts.sanitizer
        ));
    }
    if !option_is_off(&opts.unstable_opts.instrument_mcount) {
        return Some(
            "`-Z instrument-mcount` 不支持：函数入口计数插桩由 LLVM 产生。请去掉该 flag"
                .to_string(),
        );
    }
    if !option_is_off(&cg.profile_generate) {
        return Some(
            "`-C profile-generate`（PGO 采集）不支持：插桩由 LLVM 产生，本后端没有该管线。\
             请去掉该 flag"
                .to_string(),
        );
    }
    if cg.profile_use.is_some() {
        return Some(
            "`-C profile-use`（PGO 使用）不支持：profile 指导优化由 LLVM pass 实现。请去掉该 flag"
                .to_string(),
        );
    }
    if !option_is_off(&cg.control_flow_guard) {
        return Some(format!(
            "`-C control-flow-guard`（当前 {:?}）不支持：CFG 检测在 LLVM 里插入 \
             `__guard_check_icall` 检查，本后端没有该插桩 ⇒ 静默忽略等于**安全特性没开**。\
             请去掉该 flag",
            cg.control_flow_guard
        ));
    }
    // Rust 动态运行时链接与代码取址模式分别校验；PIC 不等于动态链接 std。
    if cg.prefer_dynamic {
        return Some(
            "`-C prefer-dynamic` 不支持：对象/链接层按**静态**链接 rustc 运行时发射。\
             请去掉该 flag"
                .to_string(),
        );
    }
    if relocation_model(tcx.sess).is_err() {
        return Some(format!(
            "`-C relocation-model={:?}` 不支持：当前编译契约支持 static／pic",
            tcx.sess.relocation_model()
        ));
    }
    None
}

/// 使用 rustc 已解析的实际模式，包含目标默认值；不通过 Debug 字符串猜测。
fn relocation_model(sess: &Session) -> Result<code_forge::backend::RelocationModel, ()> {
    use rustc_target::spec::RelocModel;
    match sess.relocation_model() {
        RelocModel::Static => Ok(code_forge::backend::RelocationModel::Static),
        RelocModel::Pic => Ok(code_forge::backend::RelocationModel::Pic),
        _ => Err(()),
    }
}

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

/// 一个待发射对象的实例分组计划。
struct CguPlan<'tcx> {
    /// 多对象模式：rustc CGU 名（= module.name / WorkProductId / 对象文件名
    /// 后缀，跨会话稳定）；单对象模式：None（"forge_codegen_output"）。
    cgu_name: Option<String>,
    /// 保留实例（过滤 allocator shim 等）且按符号名排序（A1 确定性）——
    /// Fn/Static/GlobalAsm（GlobalAsm 恒排最后，发射时 dcx 报错终止）。
    items: Vec<MonoItem<'tcx>>,
    /// 每个定义继承其 CGU 的链接属性，内部副本不能因同名而变成公开强定义。
    symbols: HashMap<MonoItem<'tcx>, code_forge::ir::ir::symbol::SymbolInfo>,
}

/// 是否保留某 MonoItem：Fn 需跳过 alloc crate 的 allocator shim 实例
///（__rust_alloc/dealloc/realloc/alloc_zeroed——extern "C" 声明，C 符号名，
/// 它们是由最终运行时或用户 GlobalAlloc 提供的外部入口，
/// 且其 rustc 版内部依赖 Layout/Alignment 复杂 lowering）。Static/GlobalAsm 全保留。
fn keep_item<'tcx>(tcx: TyCtxt<'tcx>, item: MonoItem<'tcx>) -> bool {
    match item {
        MonoItem::Fn(instance) => {
            let def_id = instance.def_id();
            let in_alloc = tcx.crate_name(def_id.krate).as_str() == "alloc";
            if !in_alloc {
                return true;
            }
            let alloc_shims = [
                "__rust_alloc",
                "__rust_dealloc",
                "__rust_realloc",
                "__rust_alloc_zeroed",
            ];
            // 注意：闭包 DefId 无 item_name（ICE），用 def_path_str 兜底——
            // allocator shim 是普通 fn，def_path_str 以 "__rust_alloc" 结尾。
            let name = if let Some(n) = tcx.opt_item_name(def_id) {
                n.as_str().to_string()
            } else {
                crate::trace::def_path(tcx, def_id)
            };
            !alloc_shims.contains(&name.as_str())
        }
        _ => true,
    }
}

/// 消费 rustc 真 CGU 分区，构造实例分组计划。
///
/// - `multi_object = false`（单对象：debuginfo 开 / FORGE_SINGLE_OBJECT=1 /
///   单 CGU）：跨 CGU 摊平 + 全局符号序排序（= Stage A `collect_instances`
///   语义——cgu=1 与 debuginfo 用例产物/行为与旧路径等价），单计划（None 名）。
/// - `multi_object = true`：每 CGU 一个计划，保留分区的内部副本与弱定义属性。
///   局部同名符号属于各自对象；跨 CGU 的共享符号由链接器解析及合并。
/// - 计划序 = CGU 名字符串升序（rustc 已排序；跨会话稳定）。
///
/// E1 说明（WA-04 LNK2019）：裸 rustc 场景下，forge 编译的用户实例（如
/// slice::iter::Iter::next）引用 core 泛型辅助函数（如 unchecked_sub::
/// precondition_check），但 rustc collect 认为 core 由预编译 rlib 提供（rlib
/// 无该符号）→ LNK2019。尝试沿调用图补生成失败：裸 rustc 下 core rlib 只有
/// 优化码，`instance_mir` 查询 core 实例触发 ICE。根治路径：README 已记录的
/// `-Zshare-generics=yes`（cargo build-std 场景 LLVM 生成 core 实例）。slice_iter
/// 类用例标记 known_failure（WA-19）。
fn build_plans<'tcx>(
    tcx: TyCtxt<'tcx>,
    codegen_units: &'tcx [CodegenUnit<'tcx>],
    multi_object: bool,
    traces: &crate::trace::TraceSnapshot,
) -> Vec<CguPlan<'tcx>> {
    // 直接匹配 rustc 的格式枚举：`to_object()` 的返回类型来自 rustc_target
    // 的 object 实例，sysroot 两份同名 object 下不可命名（见 object_target.rs）。
    let coff = matches!(
        tcx.sess.target.binary_format,
        rustc_target::spec::BinaryFormat::Coff
    );
    if !multi_object {
        // 单对象（Stage A 语义）：跨 CGU 摊平 + 全局符号序 + 同名去重
        let mut items: Vec<MonoItem<'tcx>> = codegen_units
            .iter()
            .flat_map(|cgu| cgu.items().keys().copied())
            .filter(|item| keep_item(tcx, *item))
            .collect();
        items.sort_by_key(|a| mono_item_sort_key(tcx, *a, traces));
        let items = dedup_by_symbol(tcx, items, traces);
        if items.is_empty() {
            return Vec::new();
        }
        return vec![CguPlan {
            cgu_name: None,
            symbols: items
                .iter()
                .map(|item| {
                    // 合并 CGU 时优先保留共享定义属性；仅有内部副本时保持模块局部。
                    let data = codegen_units
                        .iter()
                        .filter_map(|cgu| cgu.items().get(item))
                        .find(|data| data.linkage != rustc_attr_ir::Linkage::Internal)
                        .or_else(|| codegen_units.iter().find_map(|cgu| cgu.items().get(item)))
                        .expect("planned item must have rustc linkage");
                    (
                        *item,
                        crate::symbols::definition(data.linkage, data.visibility, coff),
                    )
                })
                .collect(),
            items,
        }];
    }

    let mut plans: Vec<CguPlan<'tcx>> = Vec::new();
    for cgu in codegen_units {
        let mut items: Vec<MonoItem<'tcx>> = cgu
            .items()
            .keys()
            .copied()
            .filter(|item| keep_item(tcx, *item))
            .collect();
        items.sort_by_key(|a| mono_item_sort_key(tcx, *a, traces));
        // rustc 的内部副本由各 CGU 独立拥有；局部符号同名合法，弱共享定义由链接器合并。
        // 跨 CGU 去重会让其他对象对内部副本的引用变成无法解析的外部引用。
        if !items.is_empty() {
            plans.push(CguPlan {
                cgu_name: Some(cgu.name().to_string()),
                symbols: items
                    .iter()
                    .map(|item| {
                        let data = &cgu.items()[item];
                        let mut info =
                            crate::symbols::definition(data.linkage, data.visibility, coff);
                        // **链接提升**：函数的分区内部副本改为 LinkOnceODR——内联可能
                        // 把它带入其他 CGU 并留下跨 CGU 引用；相同副本由链接器按 ODR
                        // 合并（与 LLVM linkonce_odr 同义）。静态数据保持原链接（有身份语义）。
                        if matches!(item, MonoItem::Fn(_))
                            && matches!(info.linkage, code_forge::ir::ir::symbol::Linkage::Internal)
                        {
                            info.linkage = code_forge::ir::ir::symbol::Linkage::LinkOnceODR;
                        }
                        (*item, info)
                    })
                    .collect(),
                items,
            });
        }
    }
    plans
}

/// 单对象模式的同名实例去重（首见保留）：排序后相邻同名（=同实例，
/// LocalCopy 在多个 CGU 重复附着）只留一个——与 Stage A「第二次
/// add_function 静默跳过」产物一致，但省一次重复降级。
fn dedup_by_symbol<'tcx>(
    tcx: TyCtxt<'tcx>,
    items: Vec<MonoItem<'tcx>>,
    traces: &crate::trace::TraceSnapshot,
) -> Vec<MonoItem<'tcx>> {
    let mut out: Vec<MonoItem<'tcx>> = Vec::with_capacity(items.len());
    let mut seen: HashMap<String, ()> = HashMap::new();
    for item in items {
        match item {
            MonoItem::Fn(_) | MonoItem::Static(_) => {
                let key = mono_item_sort_key(tcx, item, traces);
                if seen.insert(key, ()).is_some() {
                    continue;
                }
                out.push(item);
            }
            MonoItem::GlobalAsm(_) => out.push(item),
        }
    }
    out
}

/// MonoItem 的确定性排序键：mangled 符号名（GlobalAsm 恒排最后）。
fn mono_item_sort_key<'tcx>(
    tcx: TyCtxt<'tcx>,
    item: MonoItem<'tcx>,
    traces: &crate::trace::TraceSnapshot,
) -> String {
    match item {
        MonoItem::Fn(instance) => crate::lower::symbol_name_for_instance(tcx, &instance, traces),
        MonoItem::Static(def_id) => {
            let instantiating_crate = if def_id.is_local() {
                rustc_hir::def_id::LOCAL_CRATE
            } else {
                def_id.krate
            };
            rustc_symbol_mangling::symbol_name_for_instance_in_crate(
                tcx,
                ty::Instance::mono(tcx, def_id),
                instantiating_crate,
            )
            .to_string()
        }
        MonoItem::GlobalAsm(_) => "\u{10ffff}".to_string(),
    }
}

// ============================================================
// M3/M4/M6：函数降级任务（提交 rustc 查询池；M6 起按 CGU 分组）
// ============================================================

/// 单个函数实例的编译产出（错误不中止后续函数——主线程统一报告）。
struct FnOutcome<'tcx> {
    /// mangled 符号名（错误报告/发射用）。
    sym_name: String,
    /// 编译 + 就地 resolve 完成的结果（模块内身份已全部替换为真实符号名）。
    result: Result<CompiledFunction, String>,
    /// 本函数**直接引用**的被调实例（符号名 + Instance）：`-O1+` 时 rustc 的
    /// `#[inline]` 实例可能被 MIR inliner 内联掉、不进 CGU 分区；forge 没有
    /// 内联 pass ⇒ 需要按需补编这些实例（`codegen_crate` 的 fixpoint）。
    referenced: Vec<(String, Instance<'tcx>)>,
}

/// 一个函数任务的产出：函数结果（任务序 = 组内符号序）+ 任务私有
/// FuncRefTable（登记条目待主线程归并）+ 所属 plan 下标。
struct TaskOutcome<'tcx> {
    plan: usize,
    fns: Vec<FnOutcome<'tcx>>,
    table: FuncRefTable,
}

/// 任务编号仅用于该任务，按根登记顺序替换成数据图的 crate 内唯一符号。
fn resolve_task_data<'tcx>(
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
fn compile_fn_task_guarded<'tcx>(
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
fn reject_link_section(tcx: TyCtxt<'_>, def_id: rustc_hir::def_id::DefId) -> bool {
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

fn compile_fn_task<'tcx>(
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
fn compile_instance<'tcx>(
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

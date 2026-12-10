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
        let lctx = LowerCtxt::new(
            tcx,
            instance,
            body,
            func_refs,
            referenced,
            naked,
            compilation,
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
        let r = compilation.compile(&func, &options);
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

// ISA 后端选择
// ============================================================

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
        let artifact = self.compile_artifact(func, options)?;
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

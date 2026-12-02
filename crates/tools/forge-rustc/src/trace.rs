//! 诊断设施（P2.3 / P2.4）：panic 现场 dump + `FORGE_TRACE_*` 环境变量收拢。
//!
//! # panic 现场 dump
//! `install_panic_hook()`（幂等，backend.rs 入口调用）在 panic 时输出当前
//! 编译上下文（正在 lowering 的实例）+ 排查提示（可用哪些 trace env）。
//! rustc 自己的 panic hook（ICE 报告/abort）会被链式保留。
//!
//! # 诊断 env 收拢
//! 所有 `FORGE_TRACE_*` 在入口捕获为 [`TraceSnapshot`]，查询不读取环境。
//! 名字来自唯一台账 `forge_isa_runtime::diagnostics::KNOBS`，不复制名单——它住在
//! `docs/reference/backend-pipeline.md` 的「观测开关」表，与台账、源码调用点由守卫
//! `trace_knobs_are_bijective` 三方钉住；这里再抄一遍必然漂移（v26 M1 之前就是这样）。

use std::cell::RefCell;

/// 普通名称查询不能使用诊断专用的路径裁剪；否则无任何诊断的成功编译
/// 会在 rustc 退出时触发 must_produce_diag 断言。日志、IR 名称及名称判断共用此入口。
pub(crate) fn def_path(tcx: rustc_middle::ty::TyCtxt<'_>, id: rustc_span::def_id::DefId) -> String {
    rustc_middle::ty::print::with_no_trimmed_paths!(tcx.def_path_str(id))
}

thread_local! {
    /// 当前正在编译的实例上下文（set_panic_context 维护）。
    static PANIC_CTX: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// 设置/清除 panic 上下文（进入单个实例编译时设置，完成后清除）。
pub(crate) fn set_panic_context(ctx: Option<String>) {
    PANIC_CTX.with(|c| *c.borrow_mut() = ctx);
}

/// 注册 panic hook（幂等）。panic 时先打印 forge-rustc 侧上下文，
/// 再调用 rustc 原有的 hook（ICE 报告）。
pub(crate) fn install_panic_hook() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let ctx = PANIC_CTX.with(|c| c.borrow().clone());
            if let Some(ctx) = ctx {
                eprintln!("[forge] panic during codegen, context: {ctx}");
            }
            eprintln!(
                "[forge] re-run with FORGE_TRACE_FN=1 for a lowering trace; see docs/reference/backend-pipeline.md for available trace options"
            );
            prev(info);
        }));
    });
}

/// 查询 `FORGE_TRACE_<name>` 是否开启（诊断输出开关）。
///
/// 名字由共享台账验证，值来自本次入口快照；未知名字在所有构建模式下拒绝。
pub(crate) fn trace_enabled(name: &str, snapshot: &TraceSnapshot) -> bool {
    let knob = code_forge::forge_isa_runtime::diagnostics::KNOBS
        .iter()
        .find(|knob| knob.name.strip_prefix("FORGE_TRACE_") == Some(name))
        .unwrap_or_else(|| panic!("未登记的追踪开关 FORGE_TRACE_{name}"));
    snapshot.enabled.contains(knob.name)
}

#[derive(Clone, Default)]
pub(crate) struct TraceSnapshot {
    enabled: std::collections::BTreeSet<&'static str>,
}

impl TraceSnapshot {
    pub(crate) fn parse(
        mut value: impl FnMut(&str) -> Result<Option<String>, String>,
    ) -> Result<Self, String> {
        let mut snapshot = Self::default();
        for knob in &code_forge::forge_isa_runtime::diagnostics::KNOBS {
            match value(knob.name)?.as_deref() {
                None | Some("0") => {}
                Some("1") => {
                    snapshot.enabled.insert(knob.name);
                }
                _ => return Err(format!("{} 只接受 0/1", knob.name)),
            }
        }
        Ok(snapshot)
    }
}

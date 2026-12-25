//! rustc 外部入口的代码生成诊断解析；一次读取后随请求传递，深层管线禁止再查环境。
use code_forge::backend::{DiagnosticOptions, Trace, VerifyLevel};

/// 可注入读取器，配置解析测试无需修改进程级环境。
pub(super) fn parse(
    mut value: impl FnMut(&str) -> Result<Option<String>, String>,
) -> Result<DiagnosticOptions, String> {
    for (old, new) in [
        ("DBG_CODE", "FORGE_TRACE_CODE_HEX"),
        ("FORGE_DUMP_ALLOC_FILTER", "FORGE_CODEGEN_TRACE_FILTER"),
        ("FORGE_TRACE_LIVE_FN", "FORGE_CODEGEN_TRACE_FILTER"),
    ] {
        if value(old)?.is_some() {
            return Err(format!("{old} 已删除；使用 {new}"));
        }
    }
    let mut traces = Vec::new();
    for (name, trace) in [
        ("FORGE_TRACE_ABI", Trace::Abi),
        ("FORGE_TRACE_AGG", Trace::Aggregate),
        ("FORGE_TRACE_ALLOC", Trace::Allocate),
        ("FORGE_TRACE_CALLCLOBBER", Trace::CallClobber),
        ("FORGE_TRACE_CODE_HEX", Trace::CodeHex),
        ("FORGE_TRACE_EMIT", Trace::Emit),
        ("FORGE_TRACE_EXPIRE", Trace::Expire),
        ("FORGE_TRACE_FN_SIZE", Trace::FunctionSize),
        ("FORGE_TRACE_IR", Trace::Ir),
        ("FORGE_TRACE_LIVE", Trace::Live),
        ("FORGE_TRACE_LOWER", Trace::Lower),
        ("FORGE_TRACE_M4", Trace::Binding),
        ("FORGE_TRACE_REGALLOC", Trace::RegAlloc),
        ("FORGE_TRACE_SPILL", Trace::Spill),
        ("FORGE_TRACE_STACK", Trace::Stack),
        ("FORGE_TRACE_TIMING", Trace::Timing),
        ("FORGE_TRACE_VCODE", Trace::VCode),
        ("FORGE_DUMP_ALLOC", Trace::AllocDump),
        ("FORGE_DUMP_VCODE", Trace::EmittedVCode),
        ("FORGE_LINE_ROWS", Trace::LineRows),
        ("FORGE_VERIFY_REGALLOC_TRACE", Trace::RegAllocCheck),
        ("FORGE_VERIFY_SPILL_LIVE", Trace::LiveEviction),
    ] {
        if boolean(name, value(name)?)? {
            traces.push(trace);
        }
    }
    let event_path = value("FORGE_CODEGEN_EVENTS")?;
    if event_path.as_ref().is_some_and(String::is_empty) {
        return Err("FORGE_CODEGEN_EVENTS 不能为空路径".into());
    }
    Ok(DiagnosticOptions::new()
        .with_traces(traces)
        .with_function_filter(value("FORGE_CODEGEN_TRACE_FILTER")?)
        .with_event_path(event_path)
        .with_event_summary_only(boolean(
            "FORGE_CODEGEN_EVENTS_SUMMARY_ONLY",
            value("FORGE_CODEGEN_EVENTS_SUMMARY_ONLY")?,
        )?)
        .with_verify_registers(verify(
            "FORGE_VERIFY_REGALLOC",
            value("FORGE_VERIFY_REGALLOC")?,
        )?)
        .with_verify_fields(verify(
            "FORGE_VERIFY_FIELDS",
            value("FORGE_VERIFY_FIELDS")?,
        )?)
        .with_verify_spill_init(boolean(
            "FORGE_VERIFY_SPILL_INIT",
            value("FORGE_VERIFY_SPILL_INIT")?,
        )?))
}
fn boolean(name: &str, value: Option<String>) -> Result<bool, String> {
    match value.as_deref() {
        None | Some("0") => Ok(false),
        Some("1") => Ok(true),
        _ => Err(format!("{name} 只接受 0/1")),
    }
}
fn verify(name: &str, value: Option<String>) -> Result<VerifyLevel, String> {
    match value.as_deref() {
        None | Some("auto") => Ok(VerifyLevel::Auto),
        Some("off") => Ok(VerifyLevel::Off),
        Some("on") => Ok(VerifyLevel::On),
        _ => Err(format!("{name} 只接受 auto/off/on")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config(pairs: &[(&str, &str)]) -> Result<DiagnosticOptions, String> {
        parse(|name| {
            Ok(pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, v)| (*v).into()))
        })
    }
    #[test]
    fn explicit_snapshot_and_invalid_values() {
        let options = config(&[
            ("FORGE_TRACE_LIVE", "1"),
            ("FORGE_TRACE_CODE_HEX", "0"),
            ("FORGE_CODEGEN_TRACE_FILTER", "sum"),
            ("FORGE_CODEGEN_EVENTS", "events.jsonl"),
            ("FORGE_VERIFY_FIELDS", "off"),
            ("FORGE_VERIFY_REGALLOC", "on"),
        ])
        .unwrap();
        assert!(options.trace(Trace::Live, "my_sum"));
        assert!(!options.trace(Trace::Live, "other"));
        assert!(!options.trace(Trace::CodeHex, "sum"));
        assert_eq!(options.verify_fields(), VerifyLevel::Off);
        assert_eq!(options.verify_registers(), VerifyLevel::On);
        assert_eq!(options.event_path(), Some("events.jsonl"));
        assert_eq!(config(&[]).unwrap(), DiagnosticOptions::new());
        for pair in [
            ("FORGE_TRACE_LIVE", "yes"),
            ("FORGE_VERIFY_FIELDS", "1"),
            ("FORGE_CODEGEN_EVENTS", ""),
            ("FORGE_TRACE_LIVE_FN", "sum"),
            ("DBG_CODE", "1"),
        ] {
            assert!(config(&[pair]).unwrap_err().contains(pair.0));
        }
    }
}

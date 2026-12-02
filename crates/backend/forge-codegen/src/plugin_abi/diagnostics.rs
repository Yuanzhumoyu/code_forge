//! v5 诊断字段：布尔值精确校验，Auto 在发送方解析；名称使用协议字符串。
use super::codec::{Reader, Writer};
use crate::{DiagnosticOptions, Trace, VerifyLevel};

pub(super) fn encode(w: &mut Writer, options: &DiagnosticOptions) -> Result<(), String> {
    // 宿主与插件可能采用不同的 debug assertions 设置；传输已确定的开关，
    // 避免同一请求在插件内重新解释 Auto 后改变校验强度。
    w.u32(u32::from(options.verify_registers().enabled()));
    w.u32(u32::from(options.verify_fields().enabled()));
    w.u32(u32::from(options.verify_spill_init()));
    w.count(options.traces().len())?;
    for trace in options.traces() {
        w.text(trace.name())?;
    }
    optional(w, options.function_filter())?;
    optional(w, options.event_path())
}
fn optional(w: &mut Writer, value: Option<&str>) -> Result<(), String> {
    w.u32(u32::from(value.is_some()));
    if let Some(value) = value {
        w.text(value)?;
    }
    Ok(())
}
pub(super) fn decode(r: &mut Reader<'_>) -> Result<DiagnosticOptions, String> {
    fn boolean(r: &mut Reader<'_>) -> Result<bool, String> {
        match r.u32()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("未知诊断布尔标签".into()),
        }
    }
    fn optional(r: &mut Reader<'_>) -> Result<Option<String>, String> {
        if boolean(r)? {
            Ok(Some(r.text()?))
        } else {
            Ok(None)
        }
    }
    let registers = if boolean(r)? {
        VerifyLevel::On
    } else {
        VerifyLevel::Off
    };
    let fields = if boolean(r)? {
        VerifyLevel::On
    } else {
        VerifyLevel::Off
    };
    let spill_init = boolean(r)?;
    // 每个字符串至少占一个 u32 长度字段，先按剩余帧容量检查计数再分配。
    let count = r.count(4)?;
    let mut traces = Vec::with_capacity(count);
    for _ in 0..count {
        let name = r.text()?;
        traces.push(Trace::from_name(&name).ok_or_else(|| format!("未知追踪点 {name}"))?);
    }
    Ok(DiagnosticOptions::new()
        .with_traces(traces)
        .with_verify_registers(registers)
        .with_verify_fields(fields)
        .with_verify_spill_init(spill_init)
        .with_function_filter(optional(r)?)
        .with_event_path(optional(r)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn auto_is_resolved_and_malformed_diagnostics_are_rejected() {
        let mut writer = Writer::new(b"DIAGTEST");
        encode(
            &mut writer,
            &DiagnosticOptions::new().with_traces([Trace::Ir]),
        )
        .unwrap();
        let bytes = writer.finish().unwrap();
        let decoded = decode(&mut Reader::new(&bytes, b"DIAGTEST").unwrap()).unwrap();
        assert_eq!(
            decoded.verify_fields(),
            if cfg!(debug_assertions) {
                VerifyLevel::On
            } else {
                VerifyLevel::Off
            }
        );
        assert_eq!(decoded.verify_registers(), decoded.verify_fields());
        // 三个布尔、名称数、过滤/路径可选标签：非法值不能变成默认值。
        for offset in [12, 16, 20, 24, 34, 38] {
            let mut bad = bytes.clone();
            bad[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(
                decode(&mut Reader::new(&bad, b"DIAGTEST").unwrap()).is_err(),
                "field {offset}"
            );
        }
        let mut bad = bytes;
        bad[32..34].copy_from_slice(b"??");
        assert!(
            decode(&mut Reader::new(&bad, b"DIAGTEST").unwrap())
                .unwrap_err()
                .contains("未知追踪点")
        );
    }
}

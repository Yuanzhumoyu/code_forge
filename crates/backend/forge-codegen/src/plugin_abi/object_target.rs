//! 对象目标以规范化标准对象跨边界，不序列化 object 枚举的 Rust 判别值。
use super::codec::{Reader, Writer};
use forge_isa_runtime::object::TargetConfig;
use std::sync::Arc;

// 目标记录只含头部事实。单独限制解析输入，避免先解析巨量段/符号，
// 再因非规范形式拒绝；这是传输资源预算，与 ISA、指针或容器位宽无关。
const MAX_TARGET_BYTES: usize = 64 * 1024;

pub(super) fn encode(w: &mut Writer, target: Option<&Arc<TargetConfig>>) -> Result<(), String> {
    w.u32(u32::from(target.is_some()));
    if let Some(target) = target {
        let bytes = target.to_object().map_err(|error| error.to_string())?;
        check_size(&bytes)?;
        w.blob(&bytes)?;
    }
    Ok(())
}

pub(super) fn decode(r: &mut Reader<'_>) -> Result<Option<Arc<TargetConfig>>, String> {
    if !r.boolean()? {
        return Ok(None);
    }
    let bytes = r.blob()?;
    check_size(bytes)?;
    // 重编码临时字节和最终目标同样消耗帧的累计分配预算。
    r.allocate::<u8>(bytes.len())?;
    r.allocate::<TargetConfig>(1)?;
    let target = TargetConfig::from_object(bytes).map_err(|error| error.to_string())?;
    // 只允许目标头，不让任意代码、段或不可保留的尾部成为“目标”传输。
    // 两端采用同一协议模型版本；未知属性不能被规范化后静默丢掉。
    if target.to_object().map_err(|error| error.to_string())? != bytes {
        return Err("noncanonical object target record".into());
    }
    Ok(Some(Arc::new(target)))
}

fn check_size(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_TARGET_BYTES {
        return Err("object target record exceeds resource limit".into());
    }
    Ok(())
}

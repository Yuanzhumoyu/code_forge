//! 函数表、库所有权及远端结果不可拆分；裸字节不授予实例调用能力。
use forge_codegen::plugin_abi::*;
use forge_codegen::{IrError, RelocKind, RelocPatcher};
use std::sync::Arc;

pub(super) struct Connection {
    api: PluginApi,
    _owner: Arc<dyn Send + Sync>,
}

impl Connection {
    // 只由已验证库加载路径和进程内测试构造；owner 保证全部 C 函数指针有效。
    pub(super) fn new(api: PluginApi, owner: Arc<dyn Send + Sync>) -> Self {
        Self { api, _owner: owner }
    }

    pub(super) fn exchange(
        self: &Arc<Self>,
        operation: u32,
        input: &[u8],
    ) -> Result<Vec<u8>, String> {
        self.request(operation, input, &forge_codegen::CancellationToken::new())
            .map(|(bytes, _reply)| bytes)
    }

    pub(super) fn request(
        self: &Arc<Self>,
        operation: u32,
        input: &[u8],
        cancellation: &forge_codegen::CancellationToken,
    ) -> Result<(Vec<u8>, Reply), String> {
        if input.len() > MAX_REQUEST_BYTES {
            return Err("插件请求超出资源上限".into());
        }
        let owner = RequestCancellation::new(cancellation);
        let signal = owner.as_raw();
        let handle = unsafe { (self.api.request)(operation, input.as_ptr(), input.len(), &signal) };
        if handle == 0 {
            return Err("插件未创建结果（请求无效或结果额度耗尽）".into());
        }
        let reply = Reply {
            connection: self.clone(),
            handle,
        };
        let mut length = 0;
        let mut status = u32::MAX;
        let code =
            unsafe { (self.api.read)(handle, std::ptr::null_mut(), 0, &mut length, &mut status) };
        if !matches!(code, TRANSPORT_OK | BUFFER_TOO_SMALL) {
            return Err(format!("插件结果长度查询失败：{code}"));
        }
        if length > MAX_RESULT_BYTES {
            return Err("插件结果长度超过资源上限".into());
        }
        if !matches!(status, STATUS_OK | STATUS_ERROR | STATUS_PANIC) {
            return Err(format!("未知插件结果状态：{status}"));
        }
        let mut output = vec![0; length];
        let mut copied = 0;
        let mut copied_status = u32::MAX;
        let code = unsafe {
            (self.api.read)(
                handle,
                output.as_mut_ptr(),
                output.len(),
                &mut copied,
                &mut copied_status,
            )
        };
        if code != TRANSPORT_OK || copied != length || copied_status != status {
            return Err("插件不可变结果在查询与复制之间发生变化".into());
        }
        if status != STATUS_OK {
            let detail = String::from_utf8(output).map_err(|_| "插件错误文本非 UTF-8")?;
            return Err(format!("插件请求失败（状态 {status}）：{detail}"));
        }
        Ok((output, reply))
    }
}

/// 最后一个能力／执行资源引用消失时释放远端结果，随后才允许卸载本地库。
pub(super) struct Reply {
    connection: Arc<Connection>,
    handle: u64,
}
impl Drop for Reply {
    fn drop(&mut self) {
        unsafe {
            (self.connection.api.release)(self.handle);
        }
    }
}

impl forge_codegen::RuntimeResolver for Reply {
    fn resolve(&self, name: &str) -> Result<usize, IrError> {
        let request = encode_runtime_request(self.handle, name).map_err(IrError::Emit)?;
        let bytes = self
            .connection
            .exchange(OP_RESOLVE_RUNTIME, &request)
            .map_err(IrError::Emit)?;
        decode_runtime_address(&bytes).map_err(IrError::Emit)
    }
}

impl RelocPatcher for Reply {
    fn encode(
        &self,
        field: &mut [u8],
        kind: RelocKind,
        semantic: &str,
        value: i128,
        endian: forge_codegen::ir::Endianness,
    ) -> Result<(), IrError> {
        let bytes = encode_relocation_request(self.handle, field, kind, semantic, value, endian)
            .map_err(IrError::Emit)?;
        let output = self
            .connection
            .exchange(OP_ENCODE_RELOCATION, &bytes)
            .map_err(IrError::Emit)?;
        // 远端错误、非法长度和不稳定响应都不能改写原字段；全量验证后一次提交。
        if output.len() != field.len() {
            return Err(IrError::Emit(
                "plugin relocation result changed field width".into(),
            ));
        }
        field.copy_from_slice(&output);
        Ok(())
    }
}

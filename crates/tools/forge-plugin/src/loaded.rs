//! 宿主函数表、动态库和结果句柄的所有权边界。
use forge_codegen::pipeline::conv_registry;
use forge_codegen::plugin_abi::*;
use forge_codegen::{CompileInput, ErasedCompiler, FunctionRequest};
use forge_codegen::{CompiledArtifact, IrError, Registry};
use libloading::Library;
use std::path::Path;
use std::sync::Arc;
mod transport;
use transport::Connection;
#[cfg(test)]
mod tests;

/// 函数表与库不可分离；只有最后一个拥有者释放后 Library 才释放。
pub struct LoadedPlugin {
    metadata: PluginMetadata,
    connection: Arc<Connection>,
}

impl LoadedPlugin {
    pub fn name(&self) -> &str {
        &self.metadata.name
    }
    pub fn metadata(&self) -> &PluginMetadata {
        &self.metadata
    }

    /// 编译额度覆盖编码、调用与验证；成功句柄转交产物，失败仍在额度内释放。
    pub fn compile(&self, request: &FunctionRequest<'_>) -> Result<CompiledArtifact, IrError> {
        compile_request(&self.connection, &self.metadata.isa, request)
    }

    fn error(detail: String) -> IrError {
        IrError::Unsupported(format!("[cap:PLUGIN_COMPILE] {detail}"))
    }

    fn exchange(&self, operation: u32, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.connection.exchange(operation, bytes)
    }
}

fn compile_request(
    connection: &Arc<Connection>,
    isa: &str,
    request: &FunctionRequest<'_>,
) -> Result<CompiledArtifact, IrError> {
    request.resources.run(|| {
        // 在外部调用前捕获预期契约；校验使用同一请求，不能响应后再查全局目录。
        let object_link = request
            .abi
            .link_tables(isa)
            .map_err(|error| LoadedPlugin::error(error.to_string()))?;
        // 先准入再分配传输缓冲区；取消的等待者不调用插件，也不预先编码整个模块。
        let bytes = match request.input {
            CompileInput::Function { function, target } => {
                encode_function_request(function, target, request.options, request.abi)
            }
            CompileInput::Module { module, entry } => {
                encode_request(module, entry, request.options, request.abi)
            }
        }
        .map_err(LoadedPlugin::error)?;
        let (bytes, reply) = connection
            .request(OP_COMPILE, &bytes, request.resources.cancellation())
            .map_err(LoadedPlugin::error)?;
        let mut result = decode_compiled(&bytes).map_err(LoadedPlugin::error)?;
        request
            .validate_artifact(isa, &object_link, &result)
            .map_err(|error| LoadedPlugin::error(error.to_string()))?;
        // C 句柄绑定的是本次实例；即使没有重定位，运行代码仍保活远端资源和库。
        let reply = Arc::new(reply);
        result.relocations = forge_codegen::RelocationCapability::Backend(reply.clone());
        result.runtime = forge_codegen::RuntimeCapability::new(reply.clone());
        result.execution.retain(reply);
        Ok(result)
    })
}

struct PluginBackend {
    plugin: Arc<LoadedPlugin>,
}
impl ErasedCompiler for PluginBackend {
    fn name(&self) -> &str {
        self.plugin.name()
    }
    fn isa(&self) -> &str {
        &self.plugin.metadata.isa
    }
    fn compile(&self, request: &FunctionRequest<'_>) -> Result<CompiledArtifact, IrError> {
        // 不再重复准入，也不在适配器内创建新取消信号。
        self.plugin.compile(request)
    }
}

/// 调用者已承担库构造、C API 和线程安全契约；所有注册发生在初始化成功后。
pub(super) unsafe fn load(path: &Path, registry: &Registry) -> Result<Arc<LoadedPlugin>, String> {
    let library = unsafe { Library::new(path) }.map_err(|e| format!("{}: {e}", path.display()))?;
    let version =
        unsafe { library.get::<unsafe extern "C" fn() -> u32>(b"__forge_plugin_abi_version") }
            .map_err(|e| format!("插件缺少 __forge_plugin_abi_version：{e}"))?;
    let version = unsafe { version() };
    if version != forge_codegen::PLUGIN_ABI_VERSION {
        return Err(format!(
            "插件 ABI 版本不匹配：插件 {version}，宿主 {}",
            forge_codegen::PLUGIN_ABI_VERSION
        ));
    }
    let api = PluginApi {
        request: *unsafe { library.get::<RequestFn>(b"__forge_plugin_request") }
            .map_err(|e| e.to_string())?,
        read: *unsafe { library.get::<ReadFn>(b"__forge_plugin_read") }
            .map_err(|e| e.to_string())?,
        release: *unsafe { library.get::<ReleaseFn>(b"__forge_plugin_release") }
            .map_err(|e| e.to_string())?,
    };
    let connection = Arc::new(Connection::new(api, Arc::new(library)));
    let metadata = decode_metadata(&connection.exchange(OP_METADATA, &[])?)
        .map_err(|e| format!("插件元数据：{e}"))?;
    let plugin = Arc::new(LoadedPlugin {
        metadata,
        connection,
    });
    let backend: Arc<dyn ErasedCompiler> = Arc::new(PluginBackend {
        plugin: plugin.clone(),
    });
    // 在进入插件初始化前拒绝已知的宿主元数据错误；不带锁跨入插件代码。
    drop(registry.prepare_backend(backend.clone(), &plugin.metadata.targets)?);
    {
        let mut abi = conv_registry::registry()
            .write()
            .map_err(|_| "宿主 ABI 表已投毒")?;
        let _candidate = abi
            .prepare_extension(&plugin.metadata.rules, &plugin.metadata.binding)
            .map_err(|e| format!("插件 ABI 校验失败：{e}"))?;
    }
    if !plugin.exchange(OP_INITIALIZE, &[])?.is_empty() {
        return Err("插件初始化响应必须为空".into());
    }
    // 初始化期间其他线程可能发布了后端，最终事务再次检查，不覆盖并发胜者。
    conv_registry::register_plugin_backend(
        registry,
        backend,
        &plugin.metadata.targets,
        &plugin.metadata.rules,
        &plugin.metadata.binding,
    )?;
    Ok(plugin)
}

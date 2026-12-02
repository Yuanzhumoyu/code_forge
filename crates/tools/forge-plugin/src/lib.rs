//! 动态 ISA 插件加载器。仅支持当前序列化协议，版本不匹配时在请求前拒绝。
//!
//! 原生库加载执行外部代码，加载入口为 unsafe；成功后后端与结果对象共同
//! 保持库存活。请求和产物跨 C ABI 只传字节与整数句柄，Rust IR 不过界。
//! CODEGEN_ISA_PLUGINS 使用 std::env::split_paths 的平台路径格式。

use std::path::Path;

#[cfg(feature = "plugins")]
mod loaded;
#[cfg(feature = "plugins")]
pub use loaded::LoadedPlugin;
#[cfg(feature = "plugins")]
use std::sync::Arc;

/// 加载器只持有共享库拥有者；销毁不影响已经外借或注册的后端。
#[derive(Default)]
pub struct PluginLoader {
    #[cfg(feature = "plugins")]
    libraries: Vec<Arc<LoadedPlugin>>,
}

impl PluginLoader {
    pub fn new() -> Self {
        Self::default()
    }

    /// 按环境变量加载插件；目录按路径排序，任何读取、加载或初始化失败均返回错误。
    /// 已成功发布的前序插件保留；事务单位是一个插件，错误不会伪装成空加载器。
    ///
    /// # Safety
    /// 环境变量及目录中的全部库必须受信任并遵守本 crate 的插件协议，包含
    /// 库初始化/析构、C 缓冲区、并发和 panic 策略。该条件不能由版本号证明。
    pub unsafe fn load_from_env() -> Result<Self, String> {
        let mut loader = Self::new();
        let Some(paths) = std::env::var_os("CODEGEN_ISA_PLUGINS") else {
            return Ok(loader);
        };
        for path in std::env::split_paths(&paths).filter(|p| !p.as_os_str().is_empty()) {
            if path.is_dir() {
                let mut files = std::fs::read_dir(&path)
                    .map_err(|e| format!("{}: {e}", path.display()))?
                    .map(|entry| entry.map(|e| e.path()))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                files.sort();
                for file in files {
                    if file
                        .extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|ext| matches!(ext, "dll" | "so" | "dylib"))
                    {
                        unsafe {
                            loader.load_plugin(&file)?;
                        }
                    }
                }
            } else {
                unsafe {
                    loader.load_plugin(&path)?;
                }
            }
        }
        Ok(loader)
    }

    /// 加载到全局注册表；失败不改变该插件的后端、前缀或宿主 ABI 状态。
    ///
    /// # Safety
    /// 库必须受信任并遵守当前协议的 C 缓冲区、线程安全和资源释放契约；库构造器
    /// 与析构器必须适合本进程。版本匹配只证明编码协议，不能证明原生代码安全。
    #[cfg(feature = "plugins")]
    pub unsafe fn load_plugin(&mut self, path: &Path) -> Result<(), String> {
        unsafe { self.load_plugin_into(path, forge_codegen::Registry::global()) }.map(|_| ())
    }

    /// 在指定注册表发布，返回共享拥有者。宿主可销毁隔离注册表，外借后端仍有效。
    ///
    /// # Safety
    /// 同 load_plugin；库还必须保证生成的机器码及重定位不借用插件内存，产物
    /// 跨库只表达可重定位符号。执行机器码仍需满足 JIT 的独立安全契约。
    #[cfg(feature = "plugins")]
    pub unsafe fn load_plugin_into(
        &mut self,
        path: &Path,
        registry: &forge_codegen::Registry,
    ) -> Result<Arc<LoadedPlugin>, String> {
        let plugin = unsafe { loaded::load(path, registry) }?;
        self.libraries.push(plugin.clone());
        Ok(plugin)
    }

    /// # Safety
    /// 同启用 plugins 时的加载契约；未启用特性时总是返回错误。
    #[cfg(not(feature = "plugins"))]
    pub unsafe fn load_plugin(&mut self, _path: &Path) -> Result<(), String> {
        Err("plugin support not enabled (compile with --features plugins)".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_loader() {
        let _loader = PluginLoader::new();
        #[cfg(feature = "plugins")]
        assert!(_loader.libraries.is_empty());
    }
}

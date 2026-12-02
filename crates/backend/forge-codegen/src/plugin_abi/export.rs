//! 导出宏只接线，所有协议/所有权逻辑位于普通 Rust 模块并可独立测试。

/// 导出版本化 C 插件入口；crate-type 应为 cdylib。
///
/// 默认构建必须允许 panic 展开，由结果服务器捕获为 STATUS_PANIC；
/// panic=abort、OOM 或进程终止无法转换为结果。初始化完成前拒绝编译。
///
/// ```ignore
/// forge_codegen::export_isa_plugin!(myisa, targets = ["myisa64"]);
/// ```
#[macro_export]
macro_rules! export_isa_plugin {
    ($module:ident, targets = [$($target:expr),* $(,)?]) => {
        $crate::export_isa_plugin!($module, targets = [$($target),*], rules = "", binding = "");
    };
    ($module:ident, targets = [$($target:expr),* $(,)?], rules = $rules:literal, binding = $binding:literal) => {
        static __FORGE_SERVER: $crate::plugin_abi::PluginServer = $crate::plugin_abi::PluginServer::new();
        static __FORGE_INITIALIZED: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();

        fn __forge_metadata() -> $crate::plugin_abi::PluginMetadata {
            let machine = $module::TargetMachine::new();
            $crate::plugin_abi::PluginMetadata {
                name: stringify!($module).into(),
                isa: <$module::TargetMachine as $crate::machine::target::TargetMachine>::isa_info(&machine).name().into(),
                targets: vec![$($target.into()),*], rules: $rules.into(), binding: $binding.into(),
            }
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn __forge_plugin_abi_version() -> u32 { $crate::PLUGIN_ABI_VERSION }

        /// # Safety
        /// 非空输入与取消描述须在调用期间可读；取消回调须满足 import 的所有权契约。
        /// 调用完成后插件不保留输入指针，取消信号通过独立 C 引用保活。
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn __forge_plugin_request(op: u32, input: *const u8, len: usize, cancellation: *const $crate::plugin_abi::PluginCancellation) -> u64 {
            unsafe { __FORGE_SERVER.request_raw(input, len, cancellation, |bytes, cancellation| {
                match op {
                    $crate::plugin_abi::OP_METADATA if bytes.is_empty() => $crate::plugin_abi::encode_metadata(&__forge_metadata()).map($crate::plugin_abi::PluginOutput::data),
                    $crate::plugin_abi::OP_INITIALIZE if bytes.is_empty() => {
                        // Result 固定下来，多个线程重复初始化不会重复注册或泄漏钩子。
                        __FORGE_INITIALIZED.get_or_init(|| {
                            $crate::plugin_abi::initialize($module::TargetMachine::new(), &__forge_metadata())
                        }).clone()?;
                        Ok($crate::plugin_abi::PluginOutput::data(Vec::new()))
                    }
                    $crate::plugin_abi::OP_COMPILE => {
                        __FORGE_INITIALIZED.get().ok_or("插件尚未初始化")?.clone()?;
                        $crate::plugin_abi::compile($module::TargetMachine::new(), bytes, cancellation)
                    }
                    $crate::plugin_abi::OP_ENCODE_RELOCATION => __FORGE_SERVER.encode_relocation(bytes).map($crate::plugin_abi::PluginOutput::data),
                    $crate::plugin_abi::OP_RESOLVE_RUNTIME => __FORGE_SERVER.resolve_runtime(bytes).map($crate::plugin_abi::PluginOutput::data),
                    _ => Err("未知插件操作或非空控制请求".into()),
                }
            }) }
        }

        /// # Safety
        /// 输出参数及缓冲区必须满足 PluginServer::read 的独占、对齐和容量契约。
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn __forge_plugin_read(handle: u64, out: *mut u8, cap: usize, len: *mut usize, status: *mut u32) -> u32 {
            unsafe { __FORGE_SERVER.read(handle, out, cap, len, status) }
        }

        /// 释放插件拥有的结果，不解引用宿主地址；无效或已释放句柄返回错误。
        #[unsafe(no_mangle)]
        pub extern "C" fn __forge_plugin_release(handle: u64) -> u32 { __FORGE_SERVER.release(handle) }
    };
}

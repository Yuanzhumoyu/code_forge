//! 插件侧结果所有权。句柄持有本次产物能力，不在持锁期间执行后端代码或析构。
use super::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// 字节响应与可选的编译实例能力。仅存在于插件内部，不跨 C ABI。
#[derive(Debug)]
pub struct PluginOutput {
    bytes: Vec<u8>,
    capability: Option<Arc<ArtifactCapability>>,
}

#[derive(Debug)]
struct ArtifactCapability {
    relocations: crate::RelocationCapability,
    runtime: crate::RuntimeCapability,
    _execution: crate::ExecutionResources,
}

impl PluginOutput {
    pub fn data(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            capability: None,
        }
    }

    /// 成功的编译响应必须拥有编码能力；不把未交付能力解释为连续整数。
    pub fn compiled(artifact: crate::CompiledArtifact) -> Result<Self, String> {
        artifact.relocations.patcher().map_err(|e| e.to_string())?;
        let bytes = encode_compiled(&artifact)?;
        Ok(Self {
            bytes,
            capability: Some(Arc::new(ArtifactCapability {
                relocations: artifact.relocations,
                runtime: artifact.runtime,
                _execution: artifact.execution,
            })),
        })
    }

    /// 仅检查传输字节；调用方仍须保留本对象才能继续使用该次编译的能力。
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

struct Reply {
    status: u32,
    output: PluginOutput,
}
struct State {
    next: u64,
    replies: BTreeMap<u64, Option<Reply>>,
    bytes: usize,
}

/// 每个动态库导出实例持有一份服务器；Rust 对象本身绝不跨 ABI。
pub struct PluginServer {
    state: Mutex<State>,
}

impl Default for PluginServer {
    fn default() -> Self {
        Self::new()
    }
}
impl PluginServer {
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                next: 1,
                replies: BTreeMap::new(),
                bytes: 0,
            }),
        }
    }

    /// 预留句柄再计算结果，包含正在执行的请求也受数量上限约束。
    /// 内存上限是全部已完成结果之和；超限结果转为诊断，调用方仍须释放。
    pub fn request(&self, run: impl FnOnce() -> Result<PluginOutput, String>) -> u64 {
        let handle = {
            let Ok(mut state) = self.state.lock() else {
                return 0;
            };
            if state.replies.len() >= MAX_LIVE_RESULTS || state.next == u64::MAX {
                return 0;
            }
            let handle = state.next;
            state.next += 1;
            state.replies.insert(handle, None);
            handle
        };
        let mut reply = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
            Ok(Ok(output)) => Reply {
                status: STATUS_OK,
                output,
            },
            Ok(Err(error)) => Reply {
                status: STATUS_ERROR,
                output: PluginOutput::data(error.into_bytes()),
            },
            Err(payload) => {
                // panic payload 可带会再次 panic 的 Drop；不跨 FFI 析构它。
                std::mem::forget(payload);
                Reply {
                    status: STATUS_PANIC,
                    output: PluginOutput::data(
                        b"plugin panicked while processing request".to_vec(),
                    ),
                }
            }
        };
        let Ok(mut state) = self.state.lock() else {
            dispose(reply);
            return 0;
        };
        let mut discarded = None;
        if reply.output.bytes.len() > MAX_RESULT_BYTES
            || state.bytes.saturating_add(reply.output.bytes.len()) > MAX_RESULT_BYTES
        {
            discarded = Some(std::mem::replace(
                &mut reply,
                Reply {
                    status: STATUS_ERROR,
                    output: PluginOutput::data(b"plugin result memory limit exceeded".to_vec()),
                },
            ));
        }
        // 诊断本身也计入预算；没有诊断空间时用空错误结果保留可释放句柄。
        if state.bytes.saturating_add(reply.output.bytes.len()) > MAX_RESULT_BYTES {
            reply.output.bytes.clear();
        }
        state.bytes += reply.output.bytes.len();
        state.replies.insert(handle, Some(reply));
        drop(state);
        // 超额产物可能持有自定义 Drop；即使析构重入服务器也不能持锁。
        dispose(discarded);
        handle
    }

    /// 调用 C ABI 请求处理器；空输入不要求构造空 Rust 切片的非空指针。
    ///
    /// # Safety
    /// 非空 input 必须在本次调用期间指向 len 字节可读、不可变内存。
    /// cancellation 描述须在调用期间可读，且满足 PluginCancellation::import 的所有权契约。
    /// 指针不得指向并发释放或修改的内存；合法长度不能证明指针有效。
    pub unsafe fn request_raw(
        &self,
        input: *const u8,
        len: usize,
        cancellation: *const PluginCancellation,
        run: impl FnOnce(&[u8], crate::CancellationToken) -> Result<PluginOutput, String>,
    ) -> u64 {
        if len > MAX_REQUEST_BYTES || (len != 0 && input.is_null()) || cancellation.is_null() {
            return 0;
        }
        let bytes = if len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(input, len) }
        };
        self.request(|| {
            // C 描述仅在本调用期间借用；导入信号自己的引用允许编译上下文安全派生。
            let cancellation = unsafe { (&*cancellation).import() }?;
            cancellation.check().map_err(|error| error.to_string())?;
            let output = run(bytes, cancellation.clone())?;
            // 晚到取消也不发布成功能力，产物在远端回收后交付可释放的错误句柄。
            cancellation.check().map_err(|error| error.to_string())?;
            Ok(output)
        })
    }

    /// 查询或复制不可变结果；不足的缓冲区不接收部分结果。
    ///
    /// # Safety
    /// len/status 必须独占、对齐、可写且彼此不重叠。非空 out 必须有 cap
    /// 字节可写容量，且不得与 len/status 重叠。结果可以多次读取；与释放
    /// 并发时由锁串行，先释放则返回 INVALID_HANDLE。
    pub unsafe fn read(
        &self,
        handle: u64,
        out: *mut u8,
        cap: usize,
        len: *mut usize,
        status: *mut u32,
    ) -> u32 {
        if len.is_null() || status.is_null() || (out.is_null() && cap != 0) {
            return INVALID_BUFFER;
        }
        let Ok(state) = self.state.lock() else {
            return INVALID_HANDLE;
        };
        let Some(Some(reply)) = state.replies.get(&handle) else {
            return INVALID_HANDLE;
        };
        unsafe {
            len.write(reply.output.bytes.len());
            status.write(reply.status);
        }
        if reply.output.bytes.len() > cap || (out.is_null() && !reply.output.bytes.is_empty()) {
            return BUFFER_TOO_SMALL;
        }
        if !reply.output.bytes.is_empty() {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    reply.output.bytes.as_ptr(),
                    out,
                    reply.output.bytes.len(),
                );
            }
        }
        TRANSPORT_OK
    }

    /// 释放已完成结果；从不解引用宿主提供的整数，也不复用已释放的句柄。
    pub fn release(&self, handle: u64) -> u32 {
        let Ok(mut state) = self.state.lock() else {
            return INVALID_HANDLE;
        };
        if !matches!(state.replies.get(&handle), Some(Some(_))) {
            return INVALID_HANDLE;
        }
        let reply = state.replies.remove(&handle).flatten().unwrap();
        state.bytes -= reply.output.bytes.len();
        drop(state);
        dispose(reply)
    }

    /// 查找的是编译结果身份，绝不按 ISA 名查机器。克隆后先解锁，再调用编码器；
    /// 并发 release 只撤销目录入口，当前操作持有的实例及资源仍然有效。
    pub fn encode_relocation(&self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let request = super::relocation::decode(bytes)?;
        let capability = {
            let state = self
                .state
                .lock()
                .map_err(|_| "plugin result lock poisoned")?;
            state
                .replies
                .get(&request.handle)
                .and_then(Option::as_ref)
                .and_then(|reply| reply.output.capability.clone())
                .ok_or("invalid compilation capability handle")?
        };
        let mut field = request.field.to_vec();
        match capability
            .relocations
            .patcher()
            .map_err(|e| e.to_string())?
        {
            Some(patcher) => patcher.encode(
                &mut field,
                request.kind,
                &request.semantic,
                request.value,
                request.endian,
            ),
            None => forge_isa_runtime::relocation::write_integer(
                &mut field,
                request.value,
                request.kind.is_relative(),
                request.endian,
            ),
        }
        .map_err(|e| e.to_string())?;
        Ok(field)
    }

    /// 只查询该结果捕获的运行时能力，不按插件名称、元数据或当前机器重建。
    pub fn resolve_runtime(&self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let (handle, name) = super::runtime::decode_request(bytes)?;
        let capability = {
            let state = self
                .state
                .lock()
                .map_err(|_| "plugin result lock poisoned")?;
            state
                .replies
                .get(&handle)
                .and_then(Option::as_ref)
                .and_then(|reply| reply.output.capability.clone())
                .ok_or("invalid compilation capability handle")?
        };
        let address = capability
            .runtime
            .resolve(&name)
            .map_err(|e| e.to_string())?;
        super::runtime::encode_address(address)
    }
}

/// 已删除句柄的析构失败也不能越过 extern C；句柄不会恢复或复用。
fn dispose(value: impl Sized) -> u32 {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(value))) {
        Ok(()) => TRANSPORT_OK,
        Err(payload) => {
            std::mem::forget(payload);
            TRANSPORT_PANIC
        }
    }
}

/// 初始化插件自己的 ABI 表；元数据错误通过 Result 返回，不使用 expect。
pub fn initialize<M: crate::machine::target::TargetMachine + Clone>(
    machine: M,
    metadata: &PluginMetadata,
) -> Result<(), String> {
    let isa = machine.isa_info().name().to_owned();
    if isa != metadata.isa {
        return Err("插件元数据 ISA 与机器不匹配".into());
    }
    let mut abi = crate::pipeline::conv_registry::registry()
        .write()
        .map_err(|_| "插件 ABI 表已投毒")?;
    abi.prepare_extension(&metadata.rules, &metadata.binding)
        .map_err(|e| e.to_string())?
        .publish();
    Ok(())
}

/// 一次请求只编译入口函数；模块签名表来自同一反序列化快照。
pub fn compile<M: crate::machine::target::TargetMachine>(
    machine: M,
    bytes: &[u8],
    cancellation: crate::CancellationToken,
) -> Result<PluginOutput, String> {
    cancellation.check().map_err(|error| error.to_string())?;
    let request = decode_request(bytes)?;
    // 必须完整替换目录，不能合并插件内置规则或读取初始化后改变的全局数据。
    let mut context = crate::CompileContext::new_with_abi(
        std::sync::Arc::new(machine),
        request.options,
        std::sync::Arc::new(request.abi),
    )
    .with_cancellation(cancellation);
    if request.module_signatures {
        context = context.with_module_sigs(
            request
                .module
                .signature_table()
                .map_err(|e| e.to_string())?,
        );
    } else {
        // 独立函数只有环境与布局，FuncRef 仍属于宿主的外部编号空间。
        context = context.with_function_target(request.module.target_triple.clone());
    }
    let session = crate::CompileSession::from_context(std::sync::Arc::new(context));
    let artifact = session
        .compile(request.module.get_function(request.function))
        .map_err(|e| e.to_string())?;
    PluginOutput::compiled(artifact)
}

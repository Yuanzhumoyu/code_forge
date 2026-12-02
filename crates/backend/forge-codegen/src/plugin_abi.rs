//! 插件协议：版本由 PLUGIN_ABI_VERSION 统一定义，跨库只传 C 整数、字节指针和整数句柄。
//!
//! 每个请求创建一个不可变结果，长度查询和复制不重新编译。结果内存由插件
//! 分配并释放，宿主只能复制字节。句柄在一次库装载内永不复用；释放后读取
//! 或重复释放返回错误。宿主必须持有 Library，直到全部请求和结果已结束。
//!
//! 请求与产物均带精确协议版本；IR 使用 forge-ir 二进制格式并单独校验版本。
//! Rust 类型布局、分配器、TypeId 和 trait 对象不会跨 ABI。原生库仍是受信任
//! 的进程内代码，协议校验不能隔离恶意指针、进程终止或 panic=abort。

mod cancellation;
pub(crate) mod codec;
mod diagnostics;
mod export;
mod object_link;
mod object_target;
mod relocation;
mod request;
mod runtime;
mod server;
mod signature;
pub(crate) mod target;
mod wire;

pub use cancellation::{PluginCancellation, RequestCancellation};
pub use relocation::encode_relocation_request;
pub use request::{CompileRequest, decode_request, encode_function_request, encode_request};
pub use runtime::{decode_runtime_address, encode_runtime_request};
pub use server::{PluginOutput, PluginServer, compile, initialize};
pub use signature::{decode_signature, encode_signature};
pub use wire::{PluginMetadata, decode_code, decode_metadata, encode_code, encode_metadata};
mod artifact;
pub use artifact::{decode_compiled, encode_compiled};

/// 操作号；未知值返回 STATUS_ERROR 的结果对象。
pub const OP_METADATA: u32 = 1;
pub const OP_INITIALIZE: u32 = 2;
pub const OP_COMPILE: u32 = 3;
/// 以仍存活的编译结果句柄调用该次实例的字段编码器。
pub const OP_ENCODE_RELOCATION: u32 = 4;
pub const OP_RESOLVE_RUNTIME: u32 = 5;

/// 结果状态，保存在结果对象内，不与传输层返回码混用。
pub const STATUS_OK: u32 = 0;
pub const STATUS_ERROR: u32 = 1;
pub const STATUS_PANIC: u32 = 2;

/// 传输层返回码。BUFFER_TOO_SMALL 会填写长度和结果状态，不写 payload。
pub const TRANSPORT_OK: u32 = 0;
pub const BUFFER_TOO_SMALL: u32 = 1;
pub const INVALID_HANDLE: u32 = 2;
pub const INVALID_BUFFER: u32 = 3;
pub const TRANSPORT_PANIC: u32 = 4;

/// 资源上限独立于宿主地址宽度；超限返回错误，不依赖截断转换。
pub const MAX_REQUEST_BYTES: usize = 64 << 20;
pub const MAX_RESULT_BYTES: usize = 128 << 20;
pub const MAX_LIVE_RESULTS: usize = 1024;

/// request 返回非零句柄；0 表示没有创建结果（非法缓冲区或结果额度耗尽）。
/// 非空输入必须指向 len 字节可读内存；调用返回后插件不再借用输入。
/// cancellation 必须指向有效的 C 描述；插件独立 retain，不能借用宿主调用栈。
pub type RequestFn = unsafe extern "C" fn(u32, *const u8, usize, *const PluginCancellation) -> u64;
/// 查询/复制同一结果。len/status 必须有效、独占且彼此不重叠；输出缓冲区
/// 必须可写且不与这两个字段重叠。out=null 且 cap=0 是合法长度查询。
pub type ReadFn = unsafe extern "C" fn(u64, *mut u8, usize, *mut usize, *mut u32) -> u32;
/// 释放句柄。调用期间库必须存活；整数句柄不允许在不同库实例之间交换。
pub type ReleaseFn = unsafe extern "C" fn(u64) -> u32;

/// 宿主复制的 C 函数表；拥有者必须同时持有加载它的动态库。
#[derive(Clone, Copy)]
pub struct PluginApi {
    pub request: RequestFn,
    pub read: ReadFn,
    pub release: ReleaseFn,
}

#[cfg(test)]
mod tests;

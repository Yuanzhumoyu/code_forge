//! 资源夹具专用的整数 C 控制入口，不属于生产插件协议。
pub type ControlFn = unsafe extern "C" fn(u32) -> u32;
pub const ARM: u32 = 0;
pub const WAIT_ENTERED: u32 = 1;
pub const RELEASE: u32 = 2;
pub const OK: u32 = 1;
pub const ERROR: u32 = 0;

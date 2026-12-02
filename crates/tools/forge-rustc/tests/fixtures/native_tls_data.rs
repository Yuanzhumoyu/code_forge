//! Forge 编译真实 Rust TLS 定义及取址，独立 LLVM 调用者核对同一线程实例。
#![no_std]
#![feature(thread_local)]

#[cfg_attr(forge_tls_regular_alignment, repr(C, align(16)))]
#[cfg_attr(not(forge_tls_regular_alignment), repr(C, align(64)))]
pub struct Initialized(pub [u8; 17]);
#[cfg_attr(forge_tls_regular_alignment, repr(C, align(16)))]
#[cfg_attr(not(forge_tls_regular_alignment), repr(C, align(65536)))]
pub struct Zero(pub [u8; 32]);

#[thread_local]
#[unsafe(no_mangle)]
pub static mut forge_tls_initialized: Initialized =
    Initialized([0x91, 0x23, 0x45, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
#[thread_local]
#[unsafe(no_mangle)]
pub static mut forge_tls_zero: Zero = Zero([0; 32]);
#[thread_local]
#[unsafe(no_mangle)]
pub static forge_tls_zst: () = ();
#[thread_local]
#[unsafe(no_mangle)]
pub static forge_tls_pointer: &u8 = &forge_tls_marker;
#[unsafe(no_mangle)]
pub static forge_tls_marker: u8 = 7;

// 四个入口只交换地址；目标模型由 rustc 选项指定，不在夹具中选择架构或寄存器。
#[unsafe(no_mangle)]
pub extern "C" fn forge_native_tls_initialized() -> *mut u8 {
    (&raw mut forge_tls_initialized).cast()
}
#[unsafe(no_mangle)]
pub extern "C" fn forge_native_tls_zero() -> *mut u8 {
    (&raw mut forge_tls_zero).cast()
}
#[unsafe(no_mangle)]
pub extern "C" fn forge_native_tls_pointer() -> *const *const u8 {
    (&raw const forge_tls_pointer).cast()
}
#[unsafe(no_mangle)]
pub extern "C" fn forge_native_tls_zst() -> *const u8 {
    (&raw const forge_tls_zst).cast()
}

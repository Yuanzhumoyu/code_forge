//! Forge 消费外部 Rust TLS；公开函数仅交换指针，观察者独立核对实例身份。
#![no_std]

use external_tls_provider::{EMPTY, INITIALIZED, POINTER, ZERO};

#[unsafe(no_mangle)]
pub extern "C" fn forge_external_tls_initialized() -> *mut u8 {
    (&raw mut INITIALIZED).cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn forge_external_tls_zero() -> *mut u8 {
    (&raw mut ZERO).cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn forge_external_tls_empty() -> *const u8 {
    (&raw const EMPTY).cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn forge_external_tls_pointer() -> *const *const u32 {
    (&raw const POINTER).cast()
}

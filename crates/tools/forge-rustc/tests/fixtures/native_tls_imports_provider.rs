//! 独立 LLVM 定义者提供原生 TLS 和普通静态，两者的存储身份必须分别保留。
#![no_std]
#![feature(thread_local)]

#[thread_local]
#[unsafe(no_mangle)]
pub static mut IMPORTED_TLS: u32 = 73;

#[unsafe(no_mangle)]
pub static IMPORTED_DATA: u32 = 29;

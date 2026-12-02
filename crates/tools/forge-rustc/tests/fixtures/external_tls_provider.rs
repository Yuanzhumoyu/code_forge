//! LLVM 编译的定义者保留 Rust TLS 静态及 rustc 生成的跨 crate 地址入口。
#![no_std]
#![feature(thread_local)]

#[repr(C, align(256))]
pub struct Aligned(pub [u8; 13]);
#[repr(align(64))]
pub struct Empty;

#[thread_local]
pub static mut INITIALIZED: Aligned = Aligned([17; 13]);
#[thread_local]
pub static mut ZERO: [u8; 32] = [0; 32];
#[thread_local]
pub static EMPTY: Empty = Empty;
pub static MARKER: u32 = 73;
#[thread_local]
pub static POINTER: &u32 = &MARKER;

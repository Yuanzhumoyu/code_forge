//! 由被测后端编译。窄输入直接用 LLVM 声明，防止 stdarch 的零扩展掩盖高位错误。
#![no_std]
#![allow(internal_features)]
#![feature(link_llvm_intrinsics)]
use core::arch::aarch64::{__crc32cd, __crc32cw, __crc32d, __crc32w};

unsafe extern "llvm-intrinsic" {
    #[link_name = "llvm.aarch64.crc32b"]
    fn byte(a: u32, data: u32) -> u32;
    #[link_name = "llvm.aarch64.crc32h"]
    fn half(a: u32, data: u32) -> u32;
    #[link_name = "llvm.aarch64.crc32cb"]
    fn byte_c(a: u32, data: u32) -> u32;
    #[link_name = "llvm.aarch64.crc32ch"]
    fn half_c(a: u32, data: u32) -> u32;
}

#[unsafe(no_mangle)]
#[target_feature(enable = "crc")]
pub unsafe extern "C" fn crc_update(case: u32, a: u32, data: u64) -> u32 {
    let w = data as u32;
    match case {
        0 => unsafe { byte(a, w) },
        1 => unsafe { half(a, w) },
        2 => __crc32w(a, w),
        3 => __crc32d(a, data),
        4 => unsafe { byte_c(a, w) },
        5 => unsafe { half_c(a, w) },
        6 => __crc32cw(a, w),
        7 => __crc32cd(a, data),
        _ => 0,
    }
}

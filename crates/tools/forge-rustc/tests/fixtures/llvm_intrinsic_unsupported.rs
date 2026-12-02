//! 未实现内建须明确诊断，不能触发 rustc 的普通 FnAbi 查询断言。
#![no_std]
#[cfg(target_arch = "x86")]
use core::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

#[unsafe(no_mangle)]
pub unsafe fn unsupported(data: *const __m128i, output: *mut __m128i) {
    unsafe { output.write(_mm_sad_epu8(data.read(), data.read())) }
}

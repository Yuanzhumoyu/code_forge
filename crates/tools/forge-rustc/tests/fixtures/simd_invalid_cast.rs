//! 即使输入输出所占字节数相同，数值转换也不能当成按位重解释。
#![no_std]
#![feature(core_intrinsics, repr_simd)]
#![allow(internal_features)]

#[repr(simd)]
struct Four([u16; 4]);
#[repr(simd)]
struct Eight([u8; 8]);
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invalid_cast(a: *const [u16; 4], out: *mut [u8; 8]) {
    unsafe {
        let v: Eight = core::intrinsics::simd::simd_cast(Four(*a));
        *out = core::mem::transmute(v);
    }
}

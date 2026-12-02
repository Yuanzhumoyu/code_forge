//! 移位内建只接受整数 lane，拒绝浮点输入且不发布部分对象。
#![no_std]
#![feature(core_intrinsics, repr_simd)]
#![allow(internal_features)]

use core::intrinsics::simd::{simd_shl, simd_shr};

#[repr(simd)]
struct F32x4([f32; 4]);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invalid_left(input: *const [f32; 4], out: *mut [f32; 4]) {
    unsafe { *out = core::mem::transmute(simd_shl(F32x4(*input), F32x4(*input))) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invalid_right(input: *const [f32; 4], out: *mut [f32; 4]) {
    unsafe { *out = core::mem::transmute(simd_shr(F32x4(*input), F32x4(*input))) }
}

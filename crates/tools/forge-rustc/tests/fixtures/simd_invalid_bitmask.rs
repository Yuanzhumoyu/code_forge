//! 非整数 lane、错误标量宽度和错误字节数组长度必须拒绝生成对象。
#![no_std]
#![feature(core_intrinsics, repr_simd)]
#![allow(internal_features)]

use core::intrinsics::simd::{simd_bitmask, simd_reduce_all, simd_reduce_any};

#[repr(simd)]
struct I8x4([i8; 4]);

#[repr(simd)]
struct F32x4([f32; 4]);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invalid_integer_width(input: *const [i8; 4], out: *mut u16) {
    unsafe { *out = simd_bitmask(I8x4(*input)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invalid_array_length(input: *const [i8; 4], out: *mut [u8; 2]) {
    unsafe { *out = simd_bitmask(I8x4(*input)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invalid_float_lane(input: *const [f32; 4], out: *mut u8) {
    unsafe { *out = simd_bitmask(F32x4(*input)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invalid_all(input: *const [f32; 4], out: *mut bool) {
    unsafe { *out = simd_reduce_all(F32x4(*input)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invalid_any(input: *const [f32; 4], out: *mut bool) {
    unsafe { *out = simd_reduce_any(F32x4(*input)) }
}

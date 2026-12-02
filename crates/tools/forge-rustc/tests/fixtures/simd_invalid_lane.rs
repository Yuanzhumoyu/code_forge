//! 常量索引越界和向静态内建传入动态索引都必须拒绝生成对象。
#![no_std]
#![feature(core_intrinsics, repr_simd)]
#![allow(internal_features)]

use core::intrinsics::simd::simd_extract;
#[cfg(not(dynamic_index))]
use core::intrinsics::simd::simd_insert;

#[repr(simd)]
struct I32x4([i32; 4]);

#[unsafe(no_mangle)]
#[cfg(not(dynamic_index))]
pub unsafe extern "C" fn invalid_extract(input: *const [i32; 4], out: *mut i32) {
    unsafe { *out = simd_extract(I32x4(*input), 4) }
}

#[unsafe(no_mangle)]
#[cfg(not(dynamic_index))]
pub unsafe extern "C" fn invalid_insert(input: *const [i32; 4], out: *mut [i32; 4]) {
    unsafe { *out = core::mem::transmute(simd_insert(I32x4(*input), u32::MAX, 7)) }
}

#[unsafe(no_mangle)]
#[cfg(dynamic_index)]
pub unsafe extern "C" fn invalid_dynamic_index(input: *const [i32; 4], index: u32, out: *mut i32) {
    unsafe { *out = simd_extract(I32x4(*input), index) }
}

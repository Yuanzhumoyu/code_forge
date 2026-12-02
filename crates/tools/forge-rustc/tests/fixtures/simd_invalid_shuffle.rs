//! 越界常量索引必须由 Forge 拒绝，不能发布部分 shuffle 结果。
#![no_std]
#![feature(core_intrinsics, repr_simd)]
#![allow(internal_features)]

#[derive(Clone, Copy)]
#[repr(simd)]
struct U32x4([u32; 4]);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invalid_shuffle(out: *mut [u32; 4]) {
    unsafe {
        let value: U32x4 = core::intrinsics::simd::simd_shuffle(
            U32x4([1, 2, 3, 4]),
            U32x4([5, 6, 7, 8]),
            const { U32x4([0, 7, 8, u32::MAX]) },
        );
        *out = core::mem::transmute(value);
    }
}

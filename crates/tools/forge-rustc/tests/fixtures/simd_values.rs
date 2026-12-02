//! Rust SIMD 内建通过指针交付完整结果，独立调用者不共享向量 ABI。
#![no_std]
#![feature(core_intrinsics, repr_simd)]
#![allow(internal_features)]

use core::intrinsics::simd::*;

macro_rules! integer_vector {
    ($name:ident, $scalar:ty, $lanes:literal, $export:ident) => {
        #[derive(Clone, Copy)]
        #[repr(simd)]
        struct $name([$scalar; $lanes]);

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $export(
            a: *const [$scalar; $lanes],
            b: *const [$scalar; $lanes],
            out: *mut [$scalar; $lanes],
            op: u32,
        ) {
            unsafe {
                let first = (*a)[0];
                let a = $name(*a);
                let b = $name(*b);
                let value: $name = match op {
                    0 => simd_and(a, b),
                    1 => simd_or(a, b),
                    2 => simd_xor(a, b),
                    3 => simd_eq(a, b),
                    4 => simd_ne(a, b),
                    5 => simd_lt(a, b),
                    6 => simd_le(a, b),
                    7 => simd_gt(a, b),
                    8 => simd_ge(a, b),
                    10 => simd_shl(a, b),
                    11 => simd_shr(a, b),
                    _ => simd_splat(first.wrapping_add(1)),
                };
                *out = core::mem::transmute(value);
            }
        }
    };
}

integer_vector!(I8x16, i8, 16, simd_i8);
integer_vector!(U8x16, u8, 16, simd_u8);
integer_vector!(I16x8, i16, 8, simd_i16);
integer_vector!(U16x8, u16, 8, simd_u16);
integer_vector!(I32x4, i32, 4, simd_i32);
integer_vector!(U32x4, u32, 4, simd_u32);
integer_vector!(I64x2, i64, 2, simd_i64);
integer_vector!(U64x2, u64, 2, simd_u64);
integer_vector!(I128x2, i128, 2, simd_i128);
integer_vector!(U128x2, u128, 2, simd_u128);
integer_vector!(Isizex4, isize, 4, simd_isize);
integer_vector!(Usizex4, usize, 4, simd_usize);
integer_vector!(U16x16, u16, 16, simd_u16_wide);

macro_rules! float_vector {
    ($name:ident, $mask:ident, $scalar:ty, $integer:ty, $lanes:literal, $export:ident, $splat:ident) => {
        #[derive(Clone, Copy)]
        #[repr(simd)]
        struct $name([$scalar; $lanes]);

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $export(
            a: *const [$scalar; $lanes],
            b: *const [$scalar; $lanes],
            out: *mut [$integer; $lanes],
            op: u32,
        ) {
            unsafe {
                let a = $name(*a);
                let b = $name(*b);
                let result: $mask = match op {
                    0 => simd_eq(a, b),
                    1 => simd_ne(a, b),
                    2 => simd_lt(a, b),
                    3 => simd_le(a, b),
                    4 => simd_gt(a, b),
                    _ => simd_ge(a, b),
                };
                *out = core::mem::transmute(result);
            }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $splat(value: $scalar, out: *mut [$scalar; $lanes]) {
            unsafe {
                let result: $name = simd_splat(value);
                *out = core::mem::transmute(result);
            }
        }
    };
}

float_vector!(F32x4, I32x4, f32, i32, 4, simd_f32, simd_splat_f32);
float_vector!(F64x2, I64x2, f64, i64, 2, simd_f64, simd_splat_f64);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn simd_shuffle_alias(a: *mut [u32; 4], b: *const [u32; 4]) {
    unsafe {
        // 索引同时选取两个输入，并以反序覆盖原输入，验证暂存结果的别名语义。
        let result: U32x4 = simd_shuffle(U32x4(*a), U32x4(*b), const { U32x4([7, 0, 4, 2]) });
        *a = core::mem::transmute(result);
    }
}

#[derive(Clone, Copy)]
#[repr(simd)]
struct U8x4([u8; 4]);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn simd_shuffle_shrink(
    a: *const [u8; 16],
    b: *const [u8; 16],
    out: *mut [u8; 4],
) {
    unsafe {
        let result: U8x4 = simd_shuffle(U8x16(*a), U8x16(*b), const { U32x4([31, 3, 16, 0]) });
        *out = core::mem::transmute(result);
    }
}

macro_rules! bitmask_vector {
    ($vector:ident, $scalar:ty, $lanes:literal, $result:ty, $bytes:literal, $export:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $export(
            input: *const [$scalar; $lanes],
            integer: *mut $result,
            bytes: *mut [u8; $bytes],
            reduced: *mut [bool; 2],
        ) {
            unsafe {
                let value = $vector(*input);
                *integer = simd_bitmask(value);
                *bytes = simd_bitmask(value);
                *reduced = [simd_reduce_all(value), simd_reduce_any(value)];
            }
        }
    };
}

bitmask_vector!(I64x2, i64, 2, u8, 1, simd_bitmask_short);
bitmask_vector!(U8x16, u8, 16, u16, 2, simd_bitmask_cross_byte);

#[derive(Clone, Copy)]
#[repr(simd)]
struct I8x10([i8; 10]);

bitmask_vector!(I8x10, i8, 10, u16, 2, simd_bitmask_partial);

#[derive(Clone, Copy)]
#[repr(simd)]
struct I8x130([i8; 130]);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn simd_bitmask_wide(
    input: *const [i8; 130],
    out: *mut [u8; 17],
    reduced: *mut [bool; 2],
) {
    unsafe {
        // 输出超过宿主 u128 的容量，且最后一个字节只有两个有效位。
        *out = simd_bitmask(I8x130(*input));
        *reduced = [
            simd_reduce_all(I8x130(*input)),
            simd_reduce_any(I8x130(*input)),
        ];
    }
}

macro_rules! lane_access {
    ($vector:ident, $scalar:ty, $lanes:literal, $export:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $export(
            input: *mut [$scalar; $lanes],
            index: u32,
            value: $scalar,
            selected: *mut [$scalar; 4],
        ) {
            unsafe {
                let vector = $vector(*input);
                let changed: $vector = simd_insert_dyn(vector, index, value);
                *selected = [
                    simd_extract(vector, 0),
                    simd_extract(vector, const { $lanes - 1 }),
                    simd_extract_dyn(vector, index),
                    simd_extract_dyn(changed, index),
                ];
                let changed: $vector = simd_insert(changed, 0, value);
                let changed: $vector = simd_insert(changed, const { $lanes - 1 }, value);
                // 输出覆盖原输入；常量与动态索引均须保留其余 lane。
                *input = core::mem::transmute(changed);
            }
        }
    };
}

lane_access!(U8x16, u8, 16, simd_lanes_u8);
lane_access!(I64x2, i64, 2, simd_lanes_i64);
lane_access!(F32x4, f32, 4, simd_lanes_f32);
lane_access!(F64x2, f64, 2, simd_lanes_f64);

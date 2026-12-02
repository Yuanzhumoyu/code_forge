//! 以数组指针交换结果，不把 Forge/LLVM 是否采用相同的向量调用约定混入数值验证。
#![no_std]
#![feature(core_intrinsics, repr_simd)]
#![allow(internal_features)]

use core::intrinsics::simd::{simd_as, simd_cast};

#[repr(simd)]
struct Four<T>([T; 4]);

macro_rules! conversion {
    ($name:ident, $op:ident, $from:ty, $to:ty) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(src: *const [$from; 4], dst: *mut [$to; 4]) {
            unsafe {
                let result: Four<$to> = $op(Four(*src));
                *dst = core::mem::transmute(result);
            }
        }
    };
}

conversion!(narrow, simd_cast, u32, u8);
conversion!(sign_extend, simd_cast, i8, u32);
conversion!(zero_extend, simd_cast, u8, i32);
conversion!(unsigned_float, simd_cast, u32, f32);
conversion!(signed_float, simd_cast, i32, f32);
conversion!(trunc_signed, simd_cast, f32, i32);
conversion!(trunc_unsigned, simd_cast, f32, u32);
conversion!(sat_signed, simd_as, f32, i32);
conversion!(sat_unsigned, simd_as, f32, u32);
conversion!(float_widen, simd_cast, f32, f64);
conversion!(float_narrow, simd_cast, f64, f32);

#[cfg(target_arch = "aarch64")]
mod neon {
    use core::arch::aarch64::*;
    // 走 stdarch 实际封装，而不是夹具中另行声明一个签名相似的内建。
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn shift_narrow(src: *const [u16; 8], dst: *mut [u8; 8]) {
        unsafe {
            let v = vshrn_n_u16::<4>(core::mem::transmute(*src));
            *dst = core::mem::transmute(v);
        }
    }

    macro_rules! binary_vector {
        ($export:ident, $op:ident, $ty:ty, $len:literal) => {
            #[unsafe(no_mangle)]
            pub unsafe extern "C" fn $export(
                a: *const [$ty; $len],
                b: *const [$ty; $len],
                out: *mut [$ty; $len],
            ) {
                unsafe {
                    let v = $op(core::mem::transmute(*a), core::mem::transmute(*b));
                    *out = core::mem::transmute(v);
                }
            }
        };
    }
    macro_rules! table_lookup {
        ($export:ident, $op:ident, $len:literal) => {
            #[unsafe(no_mangle)]
            pub unsafe extern "C" fn $export(
                table: *const [u8; 16],
                indices: *const [u8; $len],
                dst: *mut [u8; $len],
            ) {
                unsafe {
                    let result = $op(core::mem::transmute(*table), core::mem::transmute(*indices));
                    *dst = core::mem::transmute(result);
                }
            }
        };
    }
    // 真实 stdarch 入口；分别覆盖 64/128 位对象和两种有符号元素宽度。
    binary_vector!(qdmul4h, vqdmulh_s16, i16, 4);
    binary_vector!(qdmul8h, vqdmulhq_s16, i16, 8);
    binary_vector!(qdmul2s, vqdmulh_s32, i32, 2);
    binary_vector!(qdmul4s, vqdmulhq_s32, i32, 4);
    macro_rules! mla {
        ($export:ident, $op:ident, $ty:ty, $n:literal) => {
            #[unsafe(no_mangle)]
            pub unsafe extern "C" fn $export(
                acc: *const [$ty; $n],
                a: *const [$ty; $n],
                b: *const [$ty; $n],
                out: *mut [$ty; $n],
            ) {
                unsafe {
                    *out = core::mem::transmute($op(
                        core::mem::transmute(*acc),
                        core::mem::transmute(*a),
                        core::mem::transmute(*b),
                    ));
                }
            }
        };
    }
    mla!(mla8b, vmla_s8, i8, 8);
    mla!(mla4h, vmla_s16, i16, 4);
    mla!(mla2s, vmla_s32, i32, 2);
    table_lookup!(lookup8, vqtbl1_u8, 8);
    table_lookup!(lookup16, vqtbl1q_u8, 16);

    binary_vector!(pairs_u8, vpmax_u8, u8, 8);
    binary_vector!(pairs_q_u8, vpmaxq_u8, u8, 16);
    binary_vector!(pairs_u16, vpmax_u16, u16, 4);
    binary_vector!(pairs_q_u16, vpmaxq_u16, u16, 8);
    binary_vector!(pairs_u32, vpmax_u32, u32, 2);
    binary_vector!(pairs_q_u32, vpmaxq_u32, u32, 4);
}

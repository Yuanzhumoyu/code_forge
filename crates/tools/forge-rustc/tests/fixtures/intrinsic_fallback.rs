//! 真实Rust数学内建使用上游后备MIR，结果只通过指针交付给独立LLVM调用者。
#![no_std]
#![feature(core_intrinsics)]
#![allow(internal_features)]

macro_rules! math {
    ($name:ident, $ty:ty) => {
        #[cfg_attr(not(llvm_reference), unsafe(no_mangle))]
        #[cfg_attr(llvm_reference, unsafe(export_name = concat!(stringify!($name), "_reference")))]
        pub unsafe extern "C" fn $name(value: $ty, exponent: i32, out: *mut [$ty; 10]) {
            let result = [
                core::intrinsics::log2(value),
                core::intrinsics::log10(value),
                core::intrinsics::log(value),
                core::intrinsics::exp(value),
                core::intrinsics::exp2(value),
                core::intrinsics::sin(value),
                core::intrinsics::cos(value),
                core::intrinsics::sqrt(value),
                core::intrinsics::powf(value, 3.0),
                core::intrinsics::powi(value, exponent),
            ];
            // 调用者提供可写且正确对齐的完整输出数组，计算结束后一次交付。
            unsafe { *out = result };
        }
    };
}
math!(math_f32, f32);
math!(math_f64, f64);

/// 大对象和零尺寸对象使用后备 MIR；同一调用不会先按标量读取再重新打包。
#[cfg(not(llvm_reference))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn select_array(
    condition: bool,
    left: *const [u64; 4],
    right: *const [u64; 4],
    out: *mut [u64; 4],
) {
    let result = unsafe { core::intrinsics::select_unpredictable(condition, *left, *right) };
    core::intrinsics::select_unpredictable(condition, (), ());
    unsafe { *out = result };
}

#[cfg(not(llvm_reference))]
#[unsafe(no_mangle)]
pub extern "C" fn select_scalar(condition: bool, left: u64, right: u64) -> u64 {
    core::intrinsics::select_unpredictable(condition, left, right)
}

// Rust 禁止直接把内建重化为函数指针；通过正常函数的静态重定位进入后备调用。
#[inline(never)]
#[cfg(not(llvm_reference))]
extern "C" fn logarithm(value: f64) -> f64 {
    core::intrinsics::log2(value)
}
#[cfg(not(llvm_reference))]
static LOG2: extern "C" fn(f64) -> f64 = logarithm;

#[cfg(not(llvm_reference))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fallback_pointer(out: *mut extern "C" fn(f64) -> f64) {
    unsafe { *out = LOG2 };
}

#[cfg(not(llvm_reference))]
#[unsafe(no_mangle)]
pub extern "C" fn fallback_pointer_call(value: f64) -> f64 {
    LOG2(value)
}

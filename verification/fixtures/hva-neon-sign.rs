//! AAPCS64 最小复现：只切换第二个向量的有符号性；不需要自定义 SIMD 类型或特性开关。
#![no_std]

#[cfg(signed_member)]
use core::arch::aarch64::int32x4_t as Second;
use core::arch::aarch64::uint32x4_t;
#[cfg(not(signed_member))]
use core::arch::aarch64::uint32x4_t as Second;

#[repr(C)]
pub struct Pair(uint32x4_t, Second);
const _: () = assert!(size_of::<Pair>() == 32 && align_of::<Pair>() == 16);

// 指针只用于观察或提供内存，按值实参和返回分别走编译器自己的 C ABI 分类。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn consume(pair: Pair, out: *mut Pair) {
    unsafe { out.write(pair) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn produce(input: *const Pair) -> Pair {
    unsafe { input.read() }
}

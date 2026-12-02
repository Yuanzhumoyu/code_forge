//! 真实stdarch SHA包装，调用者只交换对象地址；不依赖跨编译器SIMD调用约定。
#![no_std]
#[cfg(target_arch = "x86")]
use core::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

macro_rules! message {
    ($name:ident, $operation:ident) => {
        #[unsafe(no_mangle)]
        #[target_feature(enable = "sha")]
        pub unsafe extern "C" fn $name(
            a: *const u32,
            b: *const u32,
            _k: *const u32,
            output: *mut u32,
        ) {
            unsafe {
                let a = a.cast::<__m128i>().read_unaligned();
                let b = b.cast::<__m128i>().read_unaligned();
                output.cast::<__m128i>().write_unaligned($operation(a, b));
            }
        }
    };
}

message!(sha256_msg1, _mm_sha256msg1_epu32);
message!(sha256_msg2, _mm_sha256msg2_epu32);

#[unsafe(no_mangle)]
#[target_feature(enable = "sha")]
pub unsafe extern "C" fn sha256_rounds2(
    a: *const u32,
    b: *const u32,
    k: *const u32,
    output: *mut u32,
) {
    unsafe {
        let a = a.cast::<__m128i>().read_unaligned();
        let b = b.cast::<__m128i>().read_unaligned();
        let k = k.cast::<__m128i>().read_unaligned();
        output
            .cast::<__m128i>()
            .write_unaligned(_mm_sha256rnds2_epu32(a, b, k));
    }
}

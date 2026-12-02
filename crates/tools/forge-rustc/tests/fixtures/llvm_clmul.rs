//! 真实stdarch包装只交换对象地址；所有向量宽度与忽略位立即数均由同一入口执行。
#![no_std]
#[cfg(target_arch = "x86")]
use core::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

macro_rules! clmul {
    ($name:ident, $vector:ty, $operation:ident, $features:literal) => {
        #[unsafe(no_mangle)]
        #[target_feature(enable = $features)]
        pub unsafe extern "C" fn $name(
            a: *const u64,
            b: *const u64,
            out: *mut u64,
            immediate: u32,
        ) {
            unsafe {
                let a = a.cast::<$vector>().read_unaligned();
                let b = b.cast::<$vector>().read_unaligned();
                let result = match immediate {
                    0x00 => $operation::<0x00>(a, b),
                    0x01 => $operation::<0x01>(a, b),
                    0x10 => $operation::<0x10>(a, b),
                    0x11 => $operation::<0x11>(a, b),
                    0xee => $operation::<0xee>(a, b),
                    0xef => $operation::<0xef>(a, b),
                    0xfe => $operation::<0xfe>(a, b),
                    _ => $operation::<0xff>(a, b),
                };
                out.cast::<$vector>().write_unaligned(result);
            }
        }
    };
}

clmul!(clmul128, __m128i, _mm_clmulepi64_si128, "pclmulqdq");
clmul!(clmul256, __m256i, _mm256_clmulepi64_epi128, "vpclmulqdq");
clmul!(
    clmul512,
    __m512i,
    _mm512_clmulepi64_epi128,
    "vpclmulqdq,avx512f"
);

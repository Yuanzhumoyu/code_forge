//! 源码使用真实 stdarch API；参数只交换对象地址，不借 SIMD ABI 传给测试调用者。
#![no_std]
#[cfg(target_arch = "x86")]
use core::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

macro_rules! shuffle {
    ($name:ident, $vector:ty, $operation:ident, $feature:literal) => {
        #[unsafe(no_mangle)]
        #[target_feature(enable = $feature)]
        pub unsafe extern "C" fn $name(data: *const u8, indices: *const u8, output: *mut u8) {
            unsafe {
                let a = (data as *const $vector).read_unaligned();
                let b = (indices as *const $vector).read_unaligned();
                (output as *mut $vector).write_unaligned($operation(a, b));
            }
        }
    };
}

shuffle!(shuffle16, __m128i, _mm_shuffle_epi8, "ssse3");
shuffle!(shuffle32, __m256i, _mm256_shuffle_epi8, "avx2");
shuffle!(shuffle64, __m512i, _mm512_shuffle_epi8, "avx512bw");

/// 提示本身不提供同步：每轮读写的可见性仍由明确的原子序建立。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spin_hint_roundtrip(
    value: *const core::sync::atomic::AtomicU32,
    rounds: u32,
) -> u32 {
    use core::sync::atomic::Ordering;
    let value = unsafe { &*value };
    for _ in 0..rounds {
        _mm_pause();
        core::hint::spin_loop();
        value.fetch_add(1, Ordering::AcqRel);
    }
    value.load(Ordering::Acquire)
}

#[unsafe(no_mangle)]
#[target_feature(enable = "sse2")]
pub unsafe extern "C" fn mul_high16(a: *const u16, b: *const u16, out: *mut u16, signed: bool) {
    unsafe {
        let a = (a as *const __m128i).read_unaligned();
        let b = (b as *const __m128i).read_unaligned();
        let value = if signed {
            _mm_mulhi_epi16(a, b)
        } else {
            _mm_mulhi_epu16(a, b)
        };
        (out as *mut __m128i).write_unaligned(value);
    }
}

#[unsafe(no_mangle)]
pub fn fast_fail() -> ! {
    // 当前 Windows std 的原始模板；只有编译与对象字节核对，不调用终止进程。
    unsafe { core::arch::asm!("int $$0x29", in("ecx") 7u32, options(noreturn, nostack)) }
}

//! 真实 stdarch 包装；跨编译器只传 C 整数与输出指针，不依赖 Rust 元组 ABI。
#![no_std]
#[cfg(target_arch = "x86")]
use core::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

macro_rules! carry {
    ($name:ident, $integer:ty, $operation:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(
            carry: u8,
            lhs: $integer,
            rhs: $integer,
            out: *mut $integer,
        ) -> u8 {
            let mut value = 0;
            let flag = $operation(carry, lhs, rhs, &mut value);
            unsafe { out.write_unaligned(value) };
            flag
        }
    };
}

carry!(add32, u32, _addcarry_u32);
carry!(sub32, u32, _subborrow_u32);
#[cfg(target_arch = "x86_64")]
carry!(add64, u64, _addcarry_u64);
#[cfg(target_arch = "x86_64")]
carry!(sub64, u64, _subborrow_u64);

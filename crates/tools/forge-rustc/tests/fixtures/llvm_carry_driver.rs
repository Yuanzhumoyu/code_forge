//! LLVM 的真实 stdarch 与更宽整数算术同时验收全部 u8 输入，包括非 0/1 标志。
#[cfg(target_arch = "x86")]
use std::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

unsafe extern "C" {
    fn add32(carry: u8, lhs: u32, rhs: u32, out: *mut u32) -> u8;
    fn sub32(carry: u8, lhs: u32, rhs: u32, out: *mut u32) -> u8;
    #[cfg(target_arch = "x86_64")]
    fn add64(carry: u8, lhs: u64, rhs: u64, out: *mut u64) -> u8;
    #[cfg(target_arch = "x86_64")]
    fn sub64(carry: u8, lhs: u64, rhs: u64, out: *mut u64) -> u8;
}

macro_rules! verify {
    ($integer:ty, $add:ident, $sub:ident, $llvm_add:ident, $llvm_sub:ident) => {{
        let max = <$integer>::MAX;
        let values = [
            0,
            1,
            2,
            max,
            max - 1,
            max / 2,
            max / 2 + 1,
            0xa5a5a5a5 as $integer,
        ];
        let mut checks = 0;
        for carry in 0..=u8::MAX {
            for lhs in values {
                for rhs in values {
                    for (subtract, forge, llvm) in [
                        (
                            false,
                            $add as unsafe extern "C" fn(
                                u8,
                                $integer,
                                $integer,
                                *mut $integer,
                            ) -> u8,
                            $llvm_add as fn(u8, $integer, $integer, &mut $integer) -> u8,
                        ),
                        (
                            true,
                            $sub as unsafe extern "C" fn(
                                u8,
                                $integer,
                                $integer,
                                *mut $integer,
                            ) -> u8,
                            $llvm_sub as fn(u8, $integer, $integer, &mut $integer) -> u8,
                        ),
                    ] {
                        // 保护相邻字，输出必须完整且只覆盖一个整数。
                        let mut actual = [max - 9, 0, max - 17];
                        let flag = unsafe { forge(carry, lhs, rhs, &mut actual[1]) };
                        let mut reference = 0;
                        let expected_flag = llvm(carry, lhs, rhs, &mut reference);
                        let incoming = u128::from(carry != 0);
                        let expected = if subtract {
                            (
                                u128::from(lhs).wrapping_sub(u128::from(rhs) + incoming)
                                    as $integer,
                                u8::from(u128::from(lhs) < u128::from(rhs) + incoming),
                            )
                        } else {
                            let sum = u128::from(lhs) + u128::from(rhs) + incoming;
                            (sum as $integer, u8::from(sum > u128::from(max)))
                        };
                        assert_eq!(
                            (reference, expected_flag),
                            expected,
                            "LLVM {carry} {lhs} {rhs} {subtract}"
                        );
                        assert_eq!(
                            (actual[1], flag),
                            expected,
                            "Forge {carry} {lhs} {rhs} {subtract}"
                        );
                        assert_eq!((actual[0], actual[2]), (max - 9, max - 17));
                        checks += 1;
                    }
                }
            }
        }
        checks
    }};
}

fn main() {
    let checks = verify!(u32, add32, sub32, _addcarry_u32, _subborrow_u32);
    #[cfg(target_arch = "x86_64")]
    let checks = checks + verify!(u64, add64, sub64, _addcarry_u64, _subborrow_u64);
    println!("carry_checks={checks} all_carry_controls_ok=true");
}

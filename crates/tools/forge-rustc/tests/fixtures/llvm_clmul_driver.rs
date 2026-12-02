//! 独立位串卷积与LLVM真实CLMUL交叉核对；覆盖组边界、全部选半、忽略位和输出别名。
#[cfg(target_arch = "x86")]
use std::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

unsafe extern "C" {
    fn clmul128(a: *const u64, b: *const u64, out: *mut u64, immediate: u32);
    fn clmul256(a: *const u64, b: *const u64, out: *mut u64, immediate: u32);
    fn clmul512(a: *const u64, b: *const u64, out: *mut u64, immediate: u32);
}

const IMMEDIATES: [u32; 8] = [0x00, 0x01, 0x10, 0x11, 0xee, 0xef, 0xfe, 0xff];

fn scalar(a: u64, b: u64) -> [u64; 2] {
    let mut result = 0u128;
    for bit in 0..64 {
        if (b >> bit) & 1 != 0 {
            result ^= u128::from(a) << bit;
        }
    }
    [result as u64, (result >> 64) as u64]
}

macro_rules! oracle {
    ($name:ident, $vector:ty, $lanes:literal, $operation:ident, $features:literal) => {
        #[target_feature(enable = $features)]
        unsafe fn $name(a: [u64; $lanes], b: [u64; $lanes], immediate: u32) -> [u64; $lanes] {
            unsafe {
                let a = std::mem::transmute::<[u64; $lanes], $vector>(a);
                let b = std::mem::transmute::<[u64; $lanes], $vector>(b);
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
                std::mem::transmute::<$vector, [u64; $lanes]>(result)
            }
        }
    };
}

oracle!(llvm128, __m128i, 2, _mm_clmulepi64_si128, "pclmulqdq");
oracle!(llvm256, __m256i, 4, _mm256_clmulepi64_epi128, "vpclmulqdq");
oracle!(
    llvm512,
    __m512i,
    8,
    _mm512_clmulepi64_epi128,
    "vpclmulqdq,avx512f"
);

fn main() {
    let available = [
        is_x86_feature_detected!("pclmulqdq"),
        is_x86_feature_detected!("vpclmulqdq") && is_x86_feature_detected!("avx"),
        is_x86_feature_detected!("vpclmulqdq") && is_x86_feature_detected!("avx512f"),
    ];
    let mut checks = 0;
    let mut oracle_checks = 0;
    let mut seed = 0x9e3779b97f4a7c15u64;
    for case in 0..256 {
        let inputs: [[u64; 10]; 2] = std::array::from_fn(|group| {
            std::array::from_fn(|lane| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                match case {
                    0 => 0,
                    1 => u64::MAX,
                    2 => 0xaaaaaaaaaaaaaaaa,
                    3 => 0x5555555555555555,
                    4..=67 => 1 << ((case - 4 + lane + group * 31) % 64),
                    68..=131 => !(1 << ((case - 68 + lane + group * 31) % 64)),
                    _ => seed,
                }
            })
        });
        for (width, (lanes, function)) in [
            (
                2,
                clmul128 as unsafe extern "C" fn(*const u64, *const u64, *mut u64, u32),
            ),
            (4, clmul256),
            (8, clmul512),
        ]
        .into_iter()
        .enumerate()
        {
            for immediate in IMMEDIATES {
                let mut expected = [0u64; 8];
                for group in 0..lanes / 2 {
                    let a = inputs[0][1 + group * 2 + (immediate & 1) as usize];
                    let b = inputs[1][1 + group * 2 + ((immediate >> 4) & 1) as usize];
                    expected[group * 2..group * 2 + 2].copy_from_slice(&scalar(a, b));
                }
                if available[width] {
                    let a = &inputs[0][1..1 + lanes];
                    let b = &inputs[1][1..1 + lanes];
                    let observed = unsafe {
                        match width {
                            0 => llvm128(a.try_into().unwrap(), b.try_into().unwrap(), immediate)
                                .to_vec(),
                            1 => llvm256(a.try_into().unwrap(), b.try_into().unwrap(), immediate)
                                .to_vec(),
                            _ => llvm512(a.try_into().unwrap(), b.try_into().unwrap(), immediate)
                                .to_vec(),
                        }
                    };
                    assert_eq!(observed, expected[..lanes]);
                    oracle_checks += lanes;
                }
                for alias in 0..3 {
                    let mut values = inputs;
                    let mut separate = [0xa5a5a5a5a5a5a5a5u64; 10];
                    let output = if alias < 2 {
                        unsafe { values[alias].as_mut_ptr().add(1) }
                    } else {
                        unsafe { separate.as_mut_ptr().add(1) }
                    };
                    unsafe {
                        function(
                            values[0].as_ptr().add(1),
                            values[1].as_ptr().add(1),
                            output,
                            immediate,
                        );
                    }
                    let observed = if alias < 2 {
                        &values[alias][1..1 + lanes]
                    } else {
                        &separate[1..1 + lanes]
                    };
                    assert_eq!(
                        observed,
                        &expected[..lanes],
                        "case={case} lanes={lanes} immediate={immediate:#x} alias={alias}"
                    );
                    checks += lanes;
                    for group in 0..2 {
                        for lane in 0..10 {
                            if alias != group || lane == 0 || lane > lanes {
                                assert_eq!(values[group][lane], inputs[group][lane]);
                            }
                        }
                    }
                    assert_eq!(separate[0], 0xa5a5a5a5a5a5a5a5);
                    assert!(
                        separate[1 + lanes..]
                            .iter()
                            .all(|value| *value == 0xa5a5a5a5a5a5a5a5)
                    );
                }
            }
        }
    }
    println!(
        "clmul_checks={checks} llvm_clmul_checks={oracle_checks} llvm_widths={available:?} all_clmul_controls_ok=true"
    );
}

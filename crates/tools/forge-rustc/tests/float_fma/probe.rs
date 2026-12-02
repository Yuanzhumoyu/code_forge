unsafe extern "C" {
    fn fma_f32(input: *const f32, output: *mut f32);
    fn fma_f64(input: *const f64, output: *mut f64);
    fn fmuladd_f32(input: *const f32, output: *mut f32);
    fn fmuladd_f64(input: *const f64, output: *mut f64);
}

pub fn probe() -> u32 {
    let mut checked = 0;
    macro_rules! observe {
        ($ty:ty, $calls:expr, $cases:expr) => {{
            for bits in $cases {
                let input = bits.map(<$ty>::from_bits);
                let exact = input[0].mul_add(input[1], input[2]);
                for (index, function) in $calls.into_iter().enumerate() {
                    // 输出两侧哨兵验证对象边界；LLVM 与 Forge 不共享数值降低。
                    let mut output = [19.0 as $ty, 0.0, 23.0];
                    unsafe { function(input.as_ptr(), output.as_mut_ptr().add(1)); }
                    assert_eq!(output[0], 19.0, "prefix modified");
                    assert_eq!(output[2], 23.0, "suffix modified");
                    let separate = input[0] * input[1] + input[2];
                    if exact.is_nan() {
                        assert!(output[1].is_nan(), "{bits:x?}");
                    } else if index == 0 {
                        assert_eq!(output[1].to_bits(), exact.to_bits(), "{bits:x?}");
                    } else {
                        // relaxed 契约允许一次或两次舍入，不能强迫两者数值相同。
                        assert!(output[1].to_bits() == exact.to_bits()
                            || output[1].to_bits() == separate.to_bits(), "{bits:x?}");
                    }
                    checked += 1;
                }
            }
        }};
    }
    observe!(
        f32,
        [fma_f32 as unsafe extern "C" fn(_, _), fmuladd_f32],
        [
            [0x3f800001u32, 0x3f7ffffe, 0xbf800000],
            [0x3f800001, 0x3f800001, 0xbf800002],
            [0x3f800800, 0x3f800800, 0x25000000],
            [0x7f7fffff, 0x40000000, 0xff7fffff],
            [1, 0x3f000000, 1],
            [1, 0x3f000000, 0x80000001],
            [0x80000000, 0x3f800000, 0x80000000],
            [0x7f800000, 0, 0x3f800000],
            [0x7f800000, 0x3f800000, 0xff800000],
            [0x7fc12345, 0x3f800000, 0x3f800000],
        ]
    );
    observe!(
        f64,
        [fma_f64 as unsafe extern "C" fn(_, _), fmuladd_f64],
        [
            [
                0x3ff0000000000001u64,
                0x3feffffffffffffe,
                0xbff0000000000000
            ],
            [0x3ff0000000000001, 0x3ff0000000000001, 0xbff0000000000002],
            [0x7fefffffffffffff, 0x4000000000000000, 0xffefffffffffffff],
            [1, 0x3fe0000000000000, 1],
            [1, 0x3fe0000000000000, 0x8000000000000001],
            [0x8000000000000000, 0x3ff0000000000000, 0x8000000000000000],
            [0x7ff0000000000000, 0, 0x3ff0000000000000],
            [0x7ff0000000000000, 0x3ff0000000000000, 0xfff0000000000000],
            [0x7ff8123412341234, 0x3ff0000000000000, 0x3ff0000000000000],
            [0x0010000000000000, 0x3fe0000000000000, 1],
        ]
    );
    assert_eq!(checked, 40);
    println!("FMA-LLVM-OBSERVED {checked}");
    0
}

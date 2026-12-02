//! 独立LLVM标准库调用者核对数学结果，涵盖域错误、无穷、次正规数、负零和整数指数。
macro_rules! case {
    ($test:ident, $name:ident, $reference:ident, $ty:ty) => {
        unsafe extern "C" {
            fn $name(value: $ty, exponent: i32, out: *mut [$ty; 10]);
            fn $reference(value: $ty, exponent: i32, out: *mut [$ty; 10]);
        }
        #[test]
        fn $test() {
            for input in [
                0.0,
                -0.0,
                -1.0,
                0.5,
                1.0,
                2.0,
                7.25,
                <$ty>::MIN_POSITIVE,
                <$ty>::from_bits(1),
                <$ty>::MAX,
                <$ty>::INFINITY,
                <$ty>::NEG_INFINITY,
                <$ty>::NAN,
            ] {
                for exponent in [-31, -1, 0, 1, 31] {
                    let mut expected = [
                        input.log2(),
                        input.log10(),
                        input.ln(),
                        input.exp(),
                        input.exp2(),
                        input.sin(),
                        input.cos(),
                        input.sqrt(),
                        input.powf(3.0),
                        input.powi(exponent),
                    ];
                    let mut result = [0.0; 10];
                    unsafe { $name(input, exponent, &mut result) };
                    let mut reference = [0.0; 10];
                    unsafe { $reference(input, exponent, &mut reference) };
                    // powi 的精度由 Rust 定义为 unspecified；LLVM 展开顺序可与
                    // compiler-builtins 后备不同。使用 LLVM 独立编译同一后备 MIR
                    // 核对每个位，其他操作另与 LLVM 标准库逐位比较，不引入误差阈值。
                    expected[9] = reference[9];
                    for (operation, (actual, reference)) in
                        result.into_iter().zip(reference).enumerate()
                    {
                        if reference.is_nan() {
                            assert!(actual.is_nan(), "fallback {input} {exponent} {operation}");
                        } else {
                            assert_eq!(
                                actual.to_bits(),
                                reference.to_bits(),
                                "fallback {input} {exponent} {operation}"
                            );
                        }
                    }
                    for (operation, (actual, expected)) in
                        result.into_iter().zip(expected).enumerate()
                    {
                        if expected.is_nan() {
                            assert!(actual.is_nan(), "{input} {exponent} {operation}");
                        } else {
                            assert_eq!(
                                actual.to_bits(),
                                expected.to_bits(),
                                "{input} {exponent} {operation}"
                            );
                        }
                    }
                }
            }
        }
    };
}
case!(math_f32_matches_llvm, math_f32, math_f32_reference, f32);
case!(math_f64_matches_llvm, math_f64, math_f64_reference, f64);

unsafe extern "C" {
    fn select_array(
        condition: bool,
        left: *const [u64; 4],
        right: *const [u64; 4],
        out: *mut [u64; 4],
    );
    fn select_scalar(condition: bool, left: u64, right: u64) -> u64;
    fn fallback_pointer(out: *mut extern "C" fn(f64) -> f64);
    fn fallback_pointer_call(value: f64) -> f64;
}

#[test]
fn aggregate_and_scalar_selection() {
    let left = [0, 1, u64::MAX, 0x1234_5678_9abc_def0];
    let right = [u64::MAX, 0, 0xabcdef, 0xfeed];
    for condition in [false, true] {
        let expected = if condition { left } else { right };
        let mut result = [0; 4];
        unsafe { select_array(condition, &left, &right, &mut result) };
        assert_eq!(result, expected);
        assert_eq!(
            unsafe { select_scalar(condition, left[3], right[3]) },
            expected[3]
        );
        // 先读取完整输入，再写回重叠目的地，左右原位调用均核对所有字段。
        let mut aliased = left;
        let alias = &mut aliased as *mut [u64; 4];
        unsafe { select_array(condition, alias, &right, alias) };
        assert_eq!(aliased, expected);
        let mut aliased = right;
        let alias = &mut aliased as *mut [u64; 4];
        unsafe { select_array(condition, &left, alias, alias) };
        assert_eq!(aliased, expected);
    }
}

#[test]
fn fallback_function_pointer_identity() {
    let mut function = std::mem::MaybeUninit::<extern "C" fn(f64) -> f64>::uninit();
    unsafe { fallback_pointer(function.as_mut_ptr()) };
    let function = unsafe { function.assume_init() };
    for input in [0.0_f64, -1.0, 0.5, 2.0, 7.25, f64::INFINITY] {
        let expected = input.log2();
        for actual in [function(input), unsafe { fallback_pointer_call(input) }] {
            if expected.is_nan() {
                assert!(actual.is_nan());
            } else {
                assert_eq!(actual.to_bits(), expected.to_bits(), "{input}");
            }
        }
    }
}

//! 独立 LLVM 调用者用 Rust 标量语义核对所有 lane，含符号位、NaN、别名及不同输出长度。
macro_rules! integer_case {
    ($test:ident, $export:ident, $scalar:ty, $lanes:literal) => {
        unsafe extern "C" {
            fn $export(
                a: *const [$scalar; $lanes],
                b: *const [$scalar; $lanes],
                out: *mut [$scalar; $lanes],
                op: u32,
            );
        }
        #[test]
        fn $test() {
            let a: [$scalar; $lanes] = std::array::from_fn(|i| {
                if i % 2 == 0 {
                    <$scalar>::MAX.wrapping_sub(i as $scalar)
                } else {
                    <$scalar>::MIN.wrapping_add(i as $scalar)
                }
            });
            let b: [$scalar; $lanes] = std::array::from_fn(|i| {
                if i % 3 == 0 {
                    a[i]
                } else {
                    (i as $scalar).wrapping_mul(17)
                }
            });
            for op in 0..10 {
                let mut out = [0; $lanes];
                unsafe {
                    $export(&a, &b, &mut out, op);
                }
                let expected: [$scalar; $lanes] = std::array::from_fn(|i| {
                    let yes = !0;
                    match op {
                        0 => a[i] & b[i],
                        1 => a[i] | b[i],
                        2 => a[i] ^ b[i],
                        3 => {
                            if a[i] == b[i] {
                                yes
                            } else {
                                0
                            }
                        }
                        4 => {
                            if a[i] != b[i] {
                                yes
                            } else {
                                0
                            }
                        }
                        5 => {
                            if a[i] < b[i] {
                                yes
                            } else {
                                0
                            }
                        }
                        6 => {
                            if a[i] <= b[i] {
                                yes
                            } else {
                                0
                            }
                        }
                        7 => {
                            if a[i] > b[i] {
                                yes
                            } else {
                                0
                            }
                        }
                        8 => {
                            if a[i] >= b[i] {
                                yes
                            } else {
                                0
                            }
                        }
                        _ => a[0].wrapping_add(1),
                    }
                });
                assert_eq!(out, expected, "operation {op}");
            }
            // 穷举合法移位量，逐 lane 使用不同计数；同时覆盖符号位、宽整数、
            // 目标指针整数及原位结果。期望值由独立 LLVM 标量调用者计算。
            for shift in 0..<$scalar>::BITS {
                let counts: [$scalar; $lanes] =
                    std::array::from_fn(|i| ((shift + i as u32) % <$scalar>::BITS) as $scalar);
                for op in [10, 11] {
                    let expected: [$scalar; $lanes] = std::array::from_fn(|i| {
                        if op == 10 {
                            a[i].wrapping_shl(counts[i] as u32)
                        } else {
                            a[i].wrapping_shr(counts[i] as u32)
                        }
                    });
                    let mut out = [0; $lanes];
                    let mut left_alias = a;
                    let mut right_alias = counts;
                    let left = std::ptr::addr_of_mut!(left_alias);
                    let right = std::ptr::addr_of_mut!(right_alias);
                    unsafe {
                        $export(&a, &counts, &mut out, op);
                        $export(left, &counts, left, op);
                        $export(&a, right, right, op);
                    }
                    assert_eq!(out, expected, "shift {shift}, operation {op}");
                    assert_eq!(left_alias, expected, "left alias: shift {shift}, op {op}");
                    assert_eq!(right_alias, expected, "right alias: shift {shift}, op {op}");
                }
            }
        }
    };
}

integer_case!(integer_i8, simd_i8, i8, 16);
integer_case!(integer_u8, simd_u8, u8, 16);
integer_case!(integer_i16, simd_i16, i16, 8);
integer_case!(integer_u16, simd_u16, u16, 8);
integer_case!(integer_i32, simd_i32, i32, 4);
integer_case!(integer_u32, simd_u32, u32, 4);
integer_case!(integer_i64, simd_i64, i64, 2);
integer_case!(integer_u64, simd_u64, u64, 2);
integer_case!(integer_i128, simd_i128, i128, 2);
integer_case!(integer_u128, simd_u128, u128, 2);
integer_case!(integer_isize, simd_isize, isize, 4);
integer_case!(integer_usize, simd_usize, usize, 4);
integer_case!(integer_u16_wide, simd_u16_wide, u16, 16);

macro_rules! float_case {
    ($test:ident, $export:ident, $scalar:ty, $integer:ty, $lanes:literal, $splat:ident) => {
        unsafe extern "C" {
            fn $export(
                a: *const [$scalar; $lanes],
                b: *const [$scalar; $lanes],
                out: *mut [$integer; $lanes],
                op: u32,
            );
            fn $splat(value: $scalar, out: *mut [$scalar; $lanes]);
        }
        #[test]
        fn $test() {
            for (left, right) in [
                (<$scalar>::NAN, 1.0),
                (1.0, <$scalar>::NAN),
                (-0.0, 0.0),
                (<$scalar>::INFINITY, <$scalar>::INFINITY),
                (<$scalar>::NEG_INFINITY, 2.0),
                (3.0, 1.0),
                (1.0, 3.0),
            ] {
                let a: [$scalar; $lanes] =
                    std::array::from_fn(|i| if i == 0 { left } else { i as $scalar });
                let b: [$scalar; $lanes] =
                    std::array::from_fn(|i| if i == 0 { right } else { -(i as $scalar) });
                for op in 0..6 {
                    let mut out = [0; $lanes];
                    unsafe {
                        $export(&a, &b, &mut out, op);
                    }
                    let expected: [$integer; $lanes] = std::array::from_fn(|i| {
                        let condition = match op {
                            0 => a[i] == b[i],
                            1 => a[i] != b[i],
                            2 => a[i] < b[i],
                            3 => a[i] <= b[i],
                            4 => a[i] > b[i],
                            _ => a[i] >= b[i],
                        };
                        if condition { -1 } else { 0 }
                    });
                    assert_eq!(out, expected, "{left} {right}, operation {op}");
                }
            }
            for value in [0.0, -0.0, 7.25, <$scalar>::NAN, <$scalar>::INFINITY] {
                let mut out = [0.0; $lanes];
                unsafe {
                    $splat(value, &mut out);
                }
                assert!(out.iter().all(|lane| lane.to_bits() == value.to_bits()));
            }
        }
    };
}

float_case!(float_f32, simd_f32, f32, i32, 4, simd_splat_f32);
float_case!(float_f64, simd_f64, f64, i64, 2, simd_splat_f64);

unsafe extern "C" {
    fn simd_shuffle_alias(a: *mut [u32; 4], b: *const [u32; 4]);
    fn simd_shuffle_shrink(a: *const [u8; 16], b: *const [u8; 16], out: *mut [u8; 4]);
}

#[test]
fn shuffle_alias_and_result_length() {
    let mut a = [10, 20, 30, 40];
    let b = [50, 60, 70, 80];
    unsafe {
        simd_shuffle_alias(&mut a, &b);
    }
    assert_eq!(a, [80, 10, 50, 30]);
    let a = std::array::from_fn(|i| i as u8 + 10);
    let b = std::array::from_fn(|i| i as u8 + 50);
    let mut out = [0; 4];
    unsafe {
        simd_shuffle_shrink(&a, &b, &mut out);
    }
    assert_eq!(out, [65, 13, 50, 10]);
}

macro_rules! bitmask_case {
    ($test:ident, $export:ident, $scalar:ty, $lanes:literal, $result:ty, $bytes:literal) => {
        unsafe extern "C" {
            fn $export(
                input: *const [$scalar; $lanes],
                integer: *mut $result,
                bytes: *mut [u8; $bytes],
                reduced: *mut [u8; 2],
            );
        }

        #[test]
        fn $test() {
            // 穷举单个位及全零、全一掩码，验证每个 lane 的位置和输出高位补零。
            for selected in 0..($lanes + 2) {
                let input = std::array::from_fn(|i| {
                    if i == selected || selected == $lanes + 1 {
                        !0
                    } else {
                        0
                    }
                });
                let little = cfg!(target_endian = "little");
                let one: $result = if selected < $lanes {
                    1 << if little {
                        selected
                    } else {
                        $lanes - selected - 1
                    }
                } else if selected == $lanes + 1 {
                    <$result>::MAX >> (<$result>::BITS as usize - $lanes)
                } else {
                    0
                };
                let mut integer = <$result>::MAX;
                let mut bytes = [0xff; $bytes];
                // 调用者直接检查原始字节，不能让 bool 的有效值假设掩盖非规范存储。
                let mut reduced = [0xff; 2];
                unsafe {
                    $export(&input, &mut integer, &mut bytes, &mut reduced);
                }
                assert_eq!(integer, one, "lane {selected}");
                assert_eq!(bytes, one.to_ne_bytes(), "lane {selected}");
                assert_eq!(
                    reduced,
                    [
                        u8::from(selected == $lanes + 1),
                        u8::from(selected != $lanes)
                    ]
                );
            }
        }
    };
}

bitmask_case!(bitmask_short, simd_bitmask_short, i64, 2, u8, 1);
bitmask_case!(bitmask_cross_byte, simd_bitmask_cross_byte, u8, 16, u16, 2);
bitmask_case!(bitmask_partial, simd_bitmask_partial, i8, 10, u16, 2);

unsafe extern "C" {
    fn simd_bitmask_wide(input: *const [i8; 130], out: *mut [u8; 17], reduced: *mut [u8; 2]);
}

#[test]
fn bitmask_wide_array() {
    // 用原始字节的独立期望值检查超过 128 位的结果，不将输出压成宿主整数。
    // 模式含跨字节及尾部的位；大端的首字节只使用最低两位。
    let input = std::array::from_fn(|i| if i % 8 == 0 || i == 129 { -1 } else { 0 });
    let expected = if cfg!(target_endian = "little") {
        [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 3]
    } else {
        [2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3]
    };
    let mut out = [0xff; 17];
    let mut reduced = [0xff; 2];
    unsafe {
        simd_bitmask_wide(&input, &mut out, &mut reduced);
    }
    assert_eq!(out, expected);
    assert_eq!(reduced, [0, 1]);
    for fill in [0, -1] {
        let input = [fill; 130];
        let mut expected = [if fill == 0 { 0 } else { 0xff }; 17];
        let padding = if cfg!(target_endian = "little") {
            16
        } else {
            0
        };
        expected[padding] &= 3;
        unsafe { simd_bitmask_wide(&input, &mut out, &mut reduced) }
        assert_eq!(out, expected);
        assert_eq!(reduced, [u8::from(fill != 0); 2]);
    }
}

macro_rules! integer_lane_case {
    ($test:ident, $export:ident, $scalar:ty, $lanes:literal) => {
        unsafe extern "C" {
            fn $export(
                input: *mut [$scalar; $lanes],
                index: u32,
                value: $scalar,
                selected: *mut [$scalar; 4],
            );
        }

        #[test]
        fn $test() {
            for index in 0..$lanes {
                let original = std::array::from_fn(|i| (i as $scalar).wrapping_add(7));
                let mut input = original;
                let mut selected = [0; 4];
                let value = <$scalar>::MAX;
                unsafe { $export(&mut input, index as u32, value, &mut selected) }
                assert_eq!(
                    selected,
                    [original[0], original[$lanes - 1], original[index], value]
                );
                let mut expected = original;
                expected[0] = value;
                expected[$lanes - 1] = value;
                expected[index] = value;
                assert_eq!(input, expected);
            }
        }
    };
}

integer_lane_case!(lanes_u8, simd_lanes_u8, u8, 16);
integer_lane_case!(lanes_i64, simd_lanes_i64, i64, 2);

macro_rules! float_lane_case {
    ($test:ident, $export:ident, $scalar:ty, $lanes:literal) => {
        unsafe extern "C" {
            fn $export(
                input: *mut [$scalar; $lanes],
                index: u32,
                value: $scalar,
                selected: *mut [$scalar; 4],
            );
        }

        #[test]
        fn $test() {
            for index in 0..$lanes {
                for value in [-0.0, 7.25, <$scalar>::NAN, <$scalar>::INFINITY] {
                    let original = std::array::from_fn(|i| i as $scalar + 0.5);
                    let mut input = original;
                    let mut selected = [0.0; 4];
                    unsafe { $export(&mut input, index as u32, value, &mut selected) }
                    assert_eq!(
                        selected.map(|v| v.to_bits()),
                        [original[0], original[$lanes - 1], original[index], value]
                            .map(|v| v.to_bits())
                    );
                    let mut expected = original;
                    expected[0] = value;
                    expected[$lanes - 1] = value;
                    expected[index] = value;
                    assert_eq!(input.map(|v| v.to_bits()), expected.map(|v| v.to_bits()));
                }
            }
        }
    };
}

float_lane_case!(lanes_f32, simd_lanes_f32, f32, 4);
float_lane_case!(lanes_f64, simd_lanes_f64, f64, 2);

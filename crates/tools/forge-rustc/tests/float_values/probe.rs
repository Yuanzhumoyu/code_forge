unsafe extern "C" {
    fn u8_float(p: *const u8, a: *mut f32, b: *mut f64);
    fn u16_float(p: *const u16, a: *mut f32, b: *mut f64);
    fn u32_float(p: *const u32, a: *mut f32, b: *mut f64);
    fn u64_float(p: *const u64, a: *mut f32, b: *mut f64);
    fn u128_float(p: *const u128, a: *mut f32, b: *mut f64);
    fn usize_float(p: *const usize, a: *mut f32, b: *mut f64);
    fn i8_float(p: *const i8, a: *mut f32, b: *mut f64);
    fn i16_float(p: *const i16, a: *mut f32, b: *mut f64);
    fn i32_float(p: *const i32, a: *mut f32, b: *mut f64);
    fn i64_float(p: *const i64, a: *mut f32, b: *mut f64);
    fn i128_float(p: *const i128, a: *mut f32, b: *mut f64);
    fn isize_float(p: *const isize, a: *mut f32, b: *mut f64);
    fn f32_int(p: *const f32, out: *mut u128);
    fn f64_int(p: *const f64, out: *mut u128);
    fn float_resize(a: *const f32, b: *const f64, x: *mut f64, y: *mut f32);
}

pub fn probe() -> u32 {
    macro_rules! integers {
        ($name:ident, $ty:ty) => {{
            for x in [
                0 as $ty,
                1 as $ty,
                <$ty>::MIN,
                <$ty>::MAX,
                -1i128 as $ty,
                ((1u128 << 54) + (1 << 30) + 1) as $ty,
                ((1u128 << 100) + (1 << 76) + 1) as $ty,
                ((1u128 << 100) + (1 << 47) - 1) as $ty,
            ] {
                let (mut a, mut b) = (0.0f32, 0.0f64);
                unsafe {
                    $name(&x, &mut a, &mut b);
                }
                if a.to_bits() != (x as f32).to_bits() || b.to_bits() != (x as f64).to_bits() {
                    return line!();
                }
            }
        }};
    }
    integers!(u8_float, u8);
    integers!(u16_float, u16);
    integers!(u32_float, u32);
    integers!(u64_float, u64);
    integers!(u128_float, u128);
    integers!(usize_float, usize);
    integers!(i8_float, i8);
    integers!(i16_float, i16);
    integers!(i32_float, i32);
    integers!(i64_float, i64);
    integers!(i128_float, i128);
    integers!(isize_float, isize);
    macro_rules! floats {
        ($name:ident, $ty:ty, $x:expr) => {{
            let x = $x as $ty;
            let mut out = [47u128; 13];
            unsafe {
                $name(&x, out.as_mut_ptr());
            }
            let expected = [
                (x as u8) as u128,
                (x as i8) as i128 as u128,
                (x as u16) as u128,
                (x as i16) as i128 as u128,
                (x as u32) as u128,
                (x as i32) as i128 as u128,
                (x as u64) as u128,
                (x as i64) as i128 as u128,
                x as u128,
                (x as i128) as u128,
                (x as usize) as u128,
                (x as isize) as i128 as u128,
                47,
            ];
            for i in 0..13 {
                if out[i] != expected[i] {
                    return line!();
                }
            }
        }};
    }
    // 边界两侧的相邻浮点数与任意 NaN payload 均从位模式输入，不让被测编译器折叠。
    let mut values = [
        0.0f64,
        -0.0,
        0.75,
        -0.75,
        127.99,
        -129.0,
        65535.9,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        f64::from_bits(1),
        f64::from_bits(0x8000000000000001),
        f64::from_bits(0x7ff0000000000001),
        0.0,
        0.0,
        0.0,
    ];
    for exponent in [7u64, 8, 15, 16, 31, 32, 63, 64, 127, 128] {
        let edge = (exponent + 1023) << 52;
        values[13] = f64::from_bits(edge - 1);
        values[14] = f64::from_bits(edge);
        values[15] = f64::from_bits(edge + 1);
        for x in values {
            floats!(f32_int, f32, x);
            floats!(f64_int, f64, x);
            floats!(f32_int, f32, -x);
            floats!(f64_int, f64, -x);
            let a = x as f32;
            let (mut wide, mut narrow) = (0.0f64, 0.0f32);
            unsafe {
                float_resize(&a, &x, &mut wide, &mut narrow);
            }
            if x.is_nan() {
                if !wide.is_nan() || !narrow.is_nan() {
                    return line!();
                }
            } else if wide.to_bits() != (a as f64).to_bits()
                || narrow.to_bits() != (x as f32).to_bits()
            {
                return line!();
            }
        }
    }
    0
}

unsafe extern "C" {
    fn unsigned8(p: *const u8, n: *const u128, s: i8, o: *mut u8, f: *mut u8);
    fn unsigned16(p: *const u16, n: *const u128, s: i8, o: *mut u16, f: *mut u8);
    fn unsigned32(p: *const u32, n: *const u128, s: i8, o: *mut u32, f: *mut u8);
    fn unsigned64(p: *const u64, n: *const u128, s: i8, o: *mut u64, f: *mut u8);
    fn unsigned128(p: *const u128, n: *const u128, s: i8, o: *mut u128, f: *mut u8);
    fn unsigned_size(p: *const usize, n: *const u128, s: i8, o: *mut usize, f: *mut u8);
    fn signed8(p: *const i8, n: *const u128, s: i8, o: *mut i8, f: *mut u8);
    fn signed16(p: *const i16, n: *const u128, s: i8, o: *mut i16, f: *mut u8);
    fn signed32(p: *const i32, n: *const u128, s: i8, o: *mut i32, f: *mut u8);
    fn signed64(p: *const i64, n: *const u128, s: i8, o: *mut i64, f: *mut u8);
    fn signed128(p: *const i128, n: *const u128, s: i8, o: *mut i128, f: *mut u8);
    fn signed_size(p: *const isize, n: *const u128, s: i8, o: *mut isize, f: *mut u8);
    fn conversions(p: *const i128, o: *mut u128, flag: bool);
    fn offset_values(p: *const [u8; 3], count: isize) -> *const [u8; 3];
    fn negate_floats(a: *const f32, b: *const f64, x: *mut f32, y: *mut f64);
}

pub fn probe() -> u32 {
    let objects = [[1u8; 3]; 9];
    for count in -4isize..=4 {
        let base = unsafe { objects.as_ptr().add(4) };
        if unsafe { offset_values(base, count) } != objects[(count + 4) as usize..].as_ptr() {
            return line!();
        }
    }
    for (a, b) in [
        (0u32, 0u64),
        (0x80000000, 0x8000000000000000),
        (0x3fc00000, 0xbff4000000000000),
        (0x7f800000, 0xfff0000000000000),
        (0x7fc01234, 0x7ff8000000012345),
    ] {
        let mut x = 0.0f32;
        let mut y = 0.0f64;
        unsafe {
            negate_floats(&f32::from_bits(a), &f64::from_bits(b), &mut x, &mut y);
        }
        if x.to_bits() != a ^ (1 << 31) || y.to_bits() != b ^ (1 << 63) {
            return line!();
        }
    }
    macro_rules! check {
        ($f:ident, $t:ty) => {{
            let inputs: [$t; 7] = [0, 1, 3, <$t>::MIN, <$t>::MAX, -1i128 as $t,
                0xfedcba987654321080abcdefa13579bdu128 as $t];
            for a in inputs {
                for b in inputs {
                    for count in [0u128, 1, 7, 8, 16, 32, 64, 128, (1 << 100) + 3, u128::MAX] {
                        for small in [-128i8, -1, 0, 7, 127] {
                            let mut output = [41 as $t; 12];
                            let mut flags = [0xa7u8; 8];
                            unsafe { $f([a, b].as_ptr(), &count, small, output.as_mut_ptr(), flags.as_mut_ptr()); }
                            // LLVM 的 wrapping API 是独立参照；先取计数低位与 Rust 的移位契约一致。
                            let expected = [a.wrapping_add(b), a.wrapping_sub(b), a.wrapping_mul(b),
                                a & b, a | b, a ^ b, !a, a.wrapping_shl(count as u32),
                                a.wrapping_shr(count as u32), a.wrapping_shl(small as u32),
                                a.wrapping_shr(small as u32), 41];
                            for i in 0..12 { if output[i] != expected[i] { return line!(); } }
                            let expected = [(a < b) as u8, (a <= b) as u8, (a == b) as u8,
                                (a != b) as u8, (a > b) as u8, (a >= b) as u8, a.cmp(&b) as i8 as u8, 0xa7];
                            for i in 0..8 { if flags[i] != expected[i] { return line!(); } }
                        }
                    }
                }
            }
        }};
    }
    check!(unsigned8, u8);
    check!(unsigned16, u16);
    check!(unsigned32, u32);
    check!(unsigned64, u64);
    check!(unsigned128, u128);
    check!(unsigned_size, usize);
    check!(signed8, i8);
    check!(signed16, i16);
    check!(signed32, i32);
    check!(signed64, i64);
    check!(signed128, i128);
    check!(signed_size, isize);
    for value in [
        0i128,
        1,
        -1,
        i128::MIN,
        i128::MAX,
        0x123456789abcdef080abcdefa13579bdu128 as i128,
    ] {
        for flag in [false, true] {
            let mut out = [41u128; 15];
            unsafe {
                conversions(&value, out.as_mut_ptr(), flag);
            }
            let expected = [
                (value as i8) as i128 as u128,
                (value as u8) as u128,
                (value as i16) as i128 as u128,
                (value as u16) as u128,
                (value as i32) as i128 as u128,
                (value as u32) as u128,
                (value as i64) as i128 as u128,
                (value as u64) as u128,
                value.wrapping_neg() as u128,
                (value as i8).wrapping_neg() as i128 as u128,
                (value as i16).wrapping_neg() as i128 as u128,
                (value as i32).wrapping_neg() as i128 as u128,
                (value as i64).wrapping_neg() as i128 as u128,
                (flag as u8 + 2) as u128,
                41,
            ];
            for i in 0..15 {
                if out[i] != expected[i] {
                    return line!();
                }
            }
        }
    }
    0
}

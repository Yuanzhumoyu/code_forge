//! 独立 LLVM 调用端只做标量计算；区分截断、饱和、符号扩展和逐对折叠。
macro_rules! check {
    ($export:ident, $from:ty, $to:ty, $input:expr) => {{
        unsafe extern "C" {
            fn $export(src: *const [$from; 4], dst: *mut [$to; 4]);
        }
        let a: [$from; 4] = $input;
        let mut out = [0 as $to; 4];
        unsafe {
            $export(&a, &mut out);
        }
        assert_eq!(out, a.map(|x| x as $to), stringify!($export));
    }};
}

#[test]
fn integer_casts_preserve_low_bits_and_source_sign() {
    check!(narrow, u32, u8, [0x12345678, 0x100, u32::MAX, 0x87654321]);
    check!(sign_extend, i8, u32, [-128, -1, 0, 126]);
    check!(zero_extend, u8, i32, [0xff, 0, 0x80, 0x7f]);
}

#[test]
fn floating_casts_round_and_truncate_in_range() {
    check!(unsigned_float, u32, f32, [0, 0x01000001, 0xfffffff0, 3]);
    check!(signed_float, i32, f32, [i32::MIN, -17, 0x01000003, 3]);
    check!(trunc_signed, f32, i32, [-2.99, -0.0, 3.91, 256.5]);
    check!(trunc_unsigned, f32, u32, [-0.5, 1.9, 2147483648., 31.5]);
    check!(
        float_widen,
        f32,
        f64,
        [-1.25, 0.5, f32::MIN_POSITIVE, 16777216.]
    );
    check!(
        float_narrow,
        f64,
        f32,
        [-1.25, 0.5, f64::MIN_POSITIVE, 16777217.]
    );
}

#[test]
fn saturating_cast_handles_nan_and_overflow() {
    let a = [f32::NAN, f32::NEG_INFINITY, f32::INFINITY, -4.9];
    check!(sat_signed, f32, i32, a);
    check!(sat_unsigned, f32, u32, a);
}

#[cfg(target_arch = "aarch64")]
#[test]
fn neon_signed_high_product_saturates_and_sets_sticky_qc() {
    // 用独立 LLVM 调用方读取 FPSR，并恢复进入测试前的值；不改其他测试的浮点环境。
    unsafe fn fpsr() -> u64 {
        let v: u64;
        unsafe { std::arch::asm!("mrs {}, fpsr",out(reg)v) };
        v
    }
    unsafe fn set(v: u64) {
        unsafe { std::arch::asm!("msr fpsr, {}",in(reg)v) };
    }
    struct Reset(u64);
    impl Drop for Reset {
        fn drop(&mut self) {
            unsafe { set(self.0) }
        }
    }
    let original = unsafe { fpsr() };
    let _reset = Reset(original);
    const QC: u64 = 1 << 27;
    macro_rules! run {
        ($op:ident,$ty:ty,$n:literal) => {{
            unsafe extern "C" {
                fn $op(a: *const [$ty; $n], b: *const [$ty; $n], out: *mut [$ty; $n]);
            }
            unsafe { set(original & !QC) };
            for round in 0..3 {
                let mut a: [$ty; $n] =
                    std::array::from_fn(|i| [<$ty>::MAX, -3, 1, <$ty>::MIN][i % 4]);
                let b: [$ty; $n] = std::array::from_fn(|i| [<$ty>::MIN, 1, -3, <$ty>::MAX][i % 4]);
                if round == 1 {
                    a[0] = <$ty>::MIN;
                }
                let expected: [$ty; $n] = std::array::from_fn(|i| {
                    let doubled = i128::from(a[i]) * i128::from(b[i]) * 2;
                    (doubled >> <$ty>::BITS).clamp(i128::from(<$ty>::MIN), i128::from(<$ty>::MAX))
                        as $ty
                });
                unsafe { $op(&raw const a, &b, &raw mut a) };
                let sticky = unsafe { fpsr() } & QC;
                assert_eq!(a, expected, stringify!($op));
                assert_eq!(sticky != 0, round != 0, stringify!($op));
            }
        }};
    }
    run!(qdmul4h, i16, 4);
    run!(qdmul8h, i16, 8);
    run!(qdmul2s, i32, 2);
    run!(qdmul4s, i32, 4);
}

#[cfg(target_arch = "aarch64")]
#[test]
fn neon_narrow_vector_multiply_accumulate_wraps_per_lane() {
    macro_rules! run {
        ($op:ident,$ty:ty,$n:literal) => {{
            unsafe extern "C" {
                fn $op(
                    acc: *const [$ty; $n],
                    a: *const [$ty; $n],
                    b: *const [$ty; $n],
                    out: *mut [$ty; $n],
                );
            }
            let mut acc: [$ty; $n] = std::array::from_fn(|i| <$ty>::MAX - i as $ty);
            let a: [$ty; $n] =
                std::array::from_fn(|i| if i % 2 == 0 { <$ty>::MIN + 1 } else { -17 });
            let b: [$ty; $n] = std::array::from_fn(|i| 3 + i as $ty);
            let expected: [$ty; $n] =
                std::array::from_fn(|i| acc[i].wrapping_add(a[i].wrapping_mul(b[i])));
            unsafe { $op(&raw const acc, &a, &b, &raw mut acc) };
            assert_eq!(acc, expected, stringify!($op));
        }};
    }
    run!(mla8b, i8, 8);
    run!(mla4h, i16, 4);
    run!(mla2s, i32, 2);
}

#[cfg(target_arch = "aarch64")]
#[test]
fn neon_shift_and_truncate() {
    unsafe extern "C" {
        fn shift_narrow(src: *const [u16; 8], dst: *mut [u8; 8]);
    }
    let a = [
        0x4321, 0x0123, 0x0fff, 0x1000, 0xdead, 0x8000, 0x7ffe, 0x0010,
    ];
    let mut out = [0; 8];
    unsafe {
        shift_narrow(&a, &mut out);
    }
    assert_eq!(out, a.map(|x| (x >> 4) as u8));
}

#[cfg(target_arch = "aarch64")]
#[test]
fn neon_adjacent_unsigned_pairs_with_aliased_output() {
    macro_rules! pair {
        ($f:ident, $ty:ty, $n:literal) => {{
            unsafe extern "C" {
                fn $f(a: *const [$ty; $n], b: *const [$ty; $n], out: *mut [$ty; $n]);
            }
            let mut a: [$ty; $n] = std::array::from_fn(|i| {
                if i % 4 < 2 {
                    <$ty>::MAX - i as $ty
                } else {
                    i as $ty * 3
                }
            });
            let mut b: [$ty; $n] = std::array::from_fn(|i| {
                if i % 3 == 0 {
                    19 + i as $ty
                } else {
                    <$ty>::MAX / 2 + i as $ty
                }
            });
            let expected: [$ty; $n] = std::array::from_fn(|i| {
                let src = if i < $n / 2 { &a } else { &b };
                let lane = (2 * i) % $n;
                src[lane].max(src[lane + 1])
            });
            let original = a;
            unsafe {
                $f(&raw const a, &raw const b, &raw mut a);
            }
            assert_eq!(a, expected, stringify!($f));
            unsafe {
                $f(&original, &raw const b, &raw mut b);
            }
            assert_eq!(b, expected, stringify!($f));
        }};
    }
    pair!(pairs_u8, u8, 8);
    pair!(pairs_q_u8, u8, 16);
    pair!(pairs_u16, u16, 4);
    pair!(pairs_q_u16, u16, 8);
    pair!(pairs_u32, u32, 2);
    pair!(pairs_q_u32, u32, 4);
}

#[cfg(target_arch = "aarch64")]
#[test]
fn neon_single_table_checks_full_byte_index_before_lookup() {
    unsafe extern "C" {
        fn lookup8(table: *const [u8; 16], indices: *const [u8; 8], out: *mut [u8; 8]);
        fn lookup16(table: *const [u8; 16], indices: *const [u8; 16], out: *mut [u8; 16]);
    }
    fn check<const N: usize>(
        lookup: unsafe extern "C" fn(*const [u8; 16], *const [u8; N], *mut [u8; N]),
    ) {
        let table: [u8; 16] = std::array::from_fn(|i| 0x81 + i as u8 * 7);
        for base in (0..256).step_by(N) {
            // 奇数乘法置换全部 256 个索引；同一批可同时含有效字节和边界外字节。
            let mut indices: [u8; N] =
                std::array::from_fn(|i| ((base + i) as u8).wrapping_mul(17).wrapping_add(15));
            let expected = indices.map(|i| table.get(usize::from(i)).copied().unwrap_or(0));
            let mut aliased = table;
            unsafe {
                lookup(&raw const aliased, &indices, (&raw mut aliased).cast());
            }
            assert_eq!(aliased[..N], expected);
            assert_eq!(aliased[N..], table[N..]);
            unsafe {
                lookup(&table, &raw const indices, &raw mut indices);
            }
            assert_eq!(indices, expected);
        }
    }
    check(lookup8);
    check(lookup16);
}

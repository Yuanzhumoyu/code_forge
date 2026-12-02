//! 标量参考逐一覆盖全部控制字节、多个 16 字节组和目的地重叠。
unsafe extern "C" {
    fn shuffle16(data: *const u8, indices: *const u8, output: *mut u8);
    fn shuffle32(data: *const u8, indices: *const u8, output: *mut u8);
    fn shuffle64(data: *const u8, indices: *const u8, output: *mut u8);
    fn mul_high16(a: *const u16, b: *const u16, out: *mut u16, signed: bool);
    fn spin_hint_roundtrip(value: *const std::sync::atomic::AtomicU32, rounds: u32) -> u32;
}

fn main() {
    use std::sync::atomic::{AtomicU32, Ordering};
    for initial in [0, 1, u32::MAX - 3] {
        for rounds in [0, 1, 31] {
            let value = AtomicU32::new(initial);
            let expected = initial.wrapping_add(rounds);
            assert_eq!(unsafe { spin_hint_roundtrip(&value, rounds) }, expected);
            assert_eq!(value.load(Ordering::Acquire), expected);
        }
    }
    for (bytes, shuffle) in [
        (
            16,
            shuffle16 as unsafe extern "C" fn(*const u8, *const u8, *mut u8),
        ),
        (32, shuffle32),
        (64, shuffle64),
    ] {
        for control in 0..=255u8 {
            let data: [u8; 66] = std::array::from_fn(|i| (i as u8).wrapping_mul(37));
            let indices: [u8; 66] = std::array::from_fn(|i| control.wrapping_add(i as u8));
            let mut expected = [0u8; 66];
            for lane in 0..bytes {
                let index = indices[lane + 1];
                expected[lane + 1] = if index & 0x80 != 0 {
                    0
                } else {
                    data[1 + lane / 16 * 16 + usize::from(index & 15)]
                };
            }
            // 前后守卫与非对齐地址同时验证，输入和控制对象分别与输出重叠。
            let mut output = [0xa5u8; 66];
            unsafe {
                shuffle(
                    data.as_ptr().add(1),
                    indices.as_ptr().add(1),
                    output.as_mut_ptr().add(1),
                )
            };
            assert_eq!(&output[1..=bytes], &expected[1..=bytes]);
            assert_eq!((output[0], output[bytes + 1]), (0xa5, 0xa5));
            let mut aliased = data;
            unsafe {
                shuffle(
                    aliased.as_ptr().add(1),
                    indices.as_ptr().add(1),
                    aliased.as_mut_ptr().add(1),
                )
            };
            assert_eq!(&aliased[1..=bytes], &expected[1..=bytes]);
            assert_eq!((aliased[0], aliased[bytes + 1]), (data[0], data[bytes + 1]));
            let mut aliased = indices;
            unsafe {
                shuffle(
                    data.as_ptr().add(1),
                    aliased.as_ptr().add(1),
                    aliased.as_mut_ptr().add(1),
                )
            };
            assert_eq!(&aliased[1..=bytes], &expected[1..=bytes]);
            assert_eq!(
                (aliased[0], aliased[bytes + 1]),
                (indices[0], indices[bytes + 1])
            );
        }
    }
    // 运行时lane输入覆盖符号、最大积、非对齐对象与两侧别名；独立标量参照。
    let values = [0, 1, 3, 0x7fff, 0x8000, 0x8001, 0xfffe, 0xffff];
    for base in 0..values.len() {
        let a: [u16; 10] = std::array::from_fn(|i| values[(base + i) % values.len()]);
        let b: [u16; 10] = std::array::from_fn(|i| values[(base + 3 * i) % values.len()]);
        for signed in [false, true] {
            let expected: [u16; 8] = std::array::from_fn(|i| {
                if signed {
                    ((i32::from(a[i + 1] as i16) * i32::from(b[i + 1] as i16)) >> 16) as u16
                } else {
                    ((u32::from(a[i + 1]) * u32::from(b[i + 1])) >> 16) as u16
                }
            });
            let mut out = [0xa5a5; 10];
            let mut left = a;
            let mut right = b;
            unsafe {
                mul_high16(
                    a.as_ptr().add(1),
                    b.as_ptr().add(1),
                    out.as_mut_ptr().add(1),
                    signed,
                );
                mul_high16(
                    left.as_ptr().add(1),
                    b.as_ptr().add(1),
                    left.as_mut_ptr().add(1),
                    signed,
                );
                mul_high16(
                    a.as_ptr().add(1),
                    right.as_ptr().add(1),
                    right.as_mut_ptr().add(1),
                    signed,
                );
            }
            assert_eq!(&out[1..9], &expected);
            assert_eq!(&left[1..9], &expected);
            assert_eq!(&right[1..9], &expected);
            assert_eq!((out[0], out[9]), (0xa5a5, 0xa5a5));
            assert_eq!((left[0], left[9]), (a[0], a[9]));
            assert_eq!((right[0], right[9]), (b[0], b[9]));
        }
    }
    println!("all_byte_shuffle_controls_ok=true");
}

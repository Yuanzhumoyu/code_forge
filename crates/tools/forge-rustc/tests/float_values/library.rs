#![no_std]

macro_rules! integers {
    ($name:ident, $ty:ty) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(input: *const $ty, a: *mut f32, b: *mut f64) {
            unsafe {
                let x = input.read();
                a.write(x as f32);
                b.write(x as f64);
            }
        }
    };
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
    ($name:ident, $ty:ty) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(input: *const $ty, out: *mut u128) {
            unsafe {
                let x = input.read();
                out.write((x as u8) as u128);
                out.add(1).write((x as i8) as i128 as u128);
                out.add(2).write((x as u16) as u128);
                out.add(3).write((x as i16) as i128 as u128);
                out.add(4).write((x as u32) as u128);
                out.add(5).write((x as i32) as i128 as u128);
                out.add(6).write((x as u64) as u128);
                out.add(7).write((x as i64) as i128 as u128);
                out.add(8).write(x as u128);
                out.add(9).write((x as i128) as u128);
                out.add(10).write((x as usize) as u128);
                out.add(11).write((x as isize) as i128 as u128);
            }
        }
    };
}
floats!(f32_int, f32);
floats!(f64_int, f64);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn float_resize(a: *const f32, b: *const f64, x: *mut f64, y: *mut f32) {
    unsafe {
        x.write(a.read() as f64);
        y.write(b.read() as f32);
    }
}

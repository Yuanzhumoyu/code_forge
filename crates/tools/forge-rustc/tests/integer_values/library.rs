#![no_std]

// 真实 MIR 运算：编译驱动关闭可选溢出检查，普通移位仍应按 Rust 规则掩码计数。
// 参数用对象地址传递，使 LLVM 观察者独立核对数值和写入范围。
macro_rules! arithmetic {
    ($name:ident, $ty:ty) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(
            input: *const $ty,
            count: *const u128,
            small: i8,
            output: *mut $ty,
            flags: *mut u8,
        ) {
            unsafe {
                let a = input.read();
                let b = input.add(1).read();
                let n = count.read();
                output.write(a.wrapping_add(b));
                output.add(1).write(a.wrapping_sub(b));
                output.add(2).write(a.wrapping_mul(b));
                output.add(3).write(a & b);
                output.add(4).write(a | b);
                output.add(5).write(a ^ b);
                output.add(6).write(!a);
                output.add(7).write(a << n);
                output.add(8).write(a >> n);
                output.add(9).write(a << small);
                output.add(10).write(a >> small);
                flags.write((a < b) as u8);
                flags.add(1).write((a <= b) as u8);
                flags.add(2).write((a == b) as u8);
                flags.add(3).write((a != b) as u8);
                flags.add(4).write((a > b) as u8);
                flags.add(5).write((a >= b) as u8);
                flags.add(6).write(a.cmp(&b) as i8 as u8);
            }
        }
    };
}
arithmetic!(unsigned8, u8);
arithmetic!(unsigned16, u16);
arithmetic!(unsigned32, u32);
arithmetic!(unsigned64, u64);
arithmetic!(unsigned128, u128);
arithmetic!(unsigned_size, usize);
arithmetic!(signed8, i8);
arithmetic!(signed16, i16);
arithmetic!(signed32, i32);
arithmetic!(signed64, i64);
arithmetic!(signed128, i128);
arithmetic!(signed_size, isize);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn conversions(input: *const i128, out: *mut u128, flag: bool) {
    unsafe {
        let value = input.read();
        // 宽值先从内存读出；截断后必须按目标类型重新解释符号，不能取首个机器字。
        out.write((value as i8) as i128 as u128);
        out.add(1).write((value as u8) as u128);
        out.add(2).write((value as i16) as i128 as u128);
        out.add(3).write((value as u16) as u128);
        out.add(4).write((value as i32) as i128 as u128);
        out.add(5).write((value as u32) as u128);
        out.add(6).write((value as i64) as i128 as u128);
        out.add(7).write((value as u64) as u128);
        out.add(8).write((-value) as u128);
        out.add(9).write((-(value as i8)) as i128 as u128);
        out.add(10).write((-(value as i16)) as i128 as u128);
        out.add(11).write((-(value as i32)) as i128 as u128);
        out.add(12).write((-(value as i64)) as i128 as u128);
        out.add(13).write(((flag as u8).wrapping_add(2)) as u128);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn offset_values(p: *const [u8; 3], count: isize) -> *const [u8; 3] {
    unsafe { p.offset(count) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn negate_floats(a: *const f32, b: *const f64, x: *mut f32, y: *mut f64) {
    unsafe {
        x.write(-a.read());
        y.write(-b.read());
    }
}

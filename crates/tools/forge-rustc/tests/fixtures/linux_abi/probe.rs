#![no_std]
#[repr(C)]
#[derive(Clone, Copy)]
struct Mixed {
    float: f64,
    integer: u64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Triple {
    a: u64,
    b: u64,
    c: u64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Hfa {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
}
#[repr(C)]
struct Guarded {
    before: u64,
    value: Triple,
    after: u64,
}
unsafe extern "C" {
    fn abi_mixed(value: Mixed, integer: u64, float: f64) -> Mixed;
    fn abi_wide(value: u128) -> u128;
    fn abi_triple(float: f64, integer: u64) -> Triple;
    fn abi_hfa(value: Hfa, extra: f64) -> Hfa;
    fn abi_stack(
        a: u64,
        b: f64,
        c: u64,
        d: f64,
        e: u64,
        f: f64,
        g: u64,
        h: f64,
        i: u64,
        j: f64,
        k: u64,
        l: f64,
        m: u64,
        n: f64,
        o: u64,
        p: f64,
        q: u64,
        r: f64,
        s: u64,
        t: f64,
    ) -> f64;
    fn abi_nested_variadic() -> f64;
}
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

// 独立调用者核对字段、完整位模式、间接调用和投影结果，不比较后端内部分类。
#[unsafe(no_mangle)]
pub extern "C" fn abi_probe() -> u32 {
    unsafe {
        let mixed = abi_mixed(
            Mixed {
                float: 1.5,
                integer: 17,
            },
            25,
            2.25,
        );
        if mixed.float != 3.75 || mixed.integer != 42 {
            return 1;
        }
        let wide = (0xfedcba0123456789_u128 << 64) | 0xabcdef9876543210;
        if abi_wide(wide) != (wide ^ ((0x123456789abcdef0_u128 << 64) | 0xfedcba9876543210)) {
            return 2;
        }
        let mut guarded = Guarded {
            before: 0x11223344,
            value: Triple { a: 0, b: 0, c: 0 },
            after: 0x55667788,
        };
        guarded.value = abi_triple(71.0, 72);
        if guarded.value.a != 71
            || guarded.value.b != 72
            || guarded.value.c != 73
            || guarded.before != 0x11223344
            || guarded.after != 0x55667788
        {
            return 3;
        }
        let indirect =
            core::hint::black_box(abi_triple as unsafe extern "C" fn(f64, u64) -> Triple)(71.0, 72);
        if indirect.a != 71 || indirect.b != 72 || indirect.c != 73 {
            return 4;
        }
        let hfa = abi_hfa(
            Hfa {
                a: 1.0,
                b: 2.0,
                c: 3.0,
                d: 4.0,
            },
            0.5,
        );
        if hfa.a != 1.5 || hfa.b != 2.5 || hfa.c != 3.5 || hfa.d != 4.5 {
            return 5;
        }
        if abi_stack(
            1, 1.5, 2, 2.5, 3, 3.5, 4, 4.5, 5, 5.5, 6, 6.5, 7, 7.5, 8, 8.5, 9, 9.5, 10, 10.5,
        ) != 797.5
        {
            return 6;
        }
        if abi_nested_variadic() != 797.5 {
            return 7;
        }
        0
    }
}

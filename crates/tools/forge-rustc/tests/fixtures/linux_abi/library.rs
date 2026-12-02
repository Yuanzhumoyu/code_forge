#![no_std]

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Mixed {
    pub float: f64,
    pub integer: u64,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Triple {
    pub a: u64,
    pub b: u64,
    pub c: u64,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Hfa {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
}

unsafe extern "C" {
    fn abi_leaf(value: u64) -> u64;
    fn abi_variadic(count: u32, ...) -> f64;
}

#[unsafe(no_mangle)]
pub extern "C" fn abi_mixed(value: Mixed, integer: u64, float: f64) -> Mixed {
    Mixed {
        float: value.float + float,
        integer: value.integer + integer,
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn abi_wide(value: u128) -> u128 {
    value ^ ((0x123456789abcdef0_u128 << 64) | 0xfedcba9876543210)
}
// 大结构返回跨越独立 C 叶调用，验证隐藏结果地址在调用后仍然有效。
#[unsafe(no_mangle)]
pub extern "C" fn abi_triple(float: f64, integer: u64) -> Triple {
    let leaf = unsafe { abi_leaf(integer) };
    Triple {
        a: float as u64,
        b: integer,
        c: leaf,
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn abi_hfa(value: Hfa, extra: f64) -> Hfa {
    Hfa {
        a: value.a + extra,
        b: value.b + extra,
        c: value.c + extra,
        d: value.d + extra,
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn abi_stack(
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
) -> f64 {
    (a + 2 * c + 3 * e + 4 * g + 5 * i + 6 * k + 7 * m + 8 * o + 9 * q + 10 * s) as f64
        + b
        + 2.0 * d
        + 3.0 * f
        + 4.0 * h
        + 5.0 * j
        + 6.0 * l
        + 7.0 * n
        + 8.0 * p
        + 9.0 * r
        + 10.0 * t
}
// 两个混链方向都执行 Rust 到独立 C 不定长参数调用；不定长定义由 Clang 提供。
#[unsafe(no_mangle)]
pub extern "C" fn abi_nested_variadic() -> f64 {
    unsafe {
        abi_variadic(
            10, 1_u64, 1.5_f64, 2_u64, 2.5_f64, 3_u64, 3.5_f64, 4_u64, 4.5_f64, 5_u64, 5.5_f64,
            6_u64, 6.5_f64, 7_u64, 7.5_f64, 8_u64, 8.5_f64, 9_u64, 9.5_f64, 10_u64, 10.5_f64,
        )
    }
}

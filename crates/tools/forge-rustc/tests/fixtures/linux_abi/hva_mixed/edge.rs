//! 分别编译为调用方（--cfg caller）或接收方；链接之前任何一端都没有对端函数体。
#![no_std]
#![feature(repr_simd, simd_ffi)]
#![allow(improper_ctypes, improper_ctypes_definitions)]

#[repr(simd)]
#[derive(Clone, Copy)]
pub struct U4([u32; 4]);
#[repr(simd)]
#[derive(Clone, Copy)]
pub struct F4([f32; 4]);
#[repr(simd)]
#[derive(Clone, Copy)]
pub struct U2([u32; 2]);
#[repr(simd)]
#[derive(Clone, Copy)]
pub struct S4([u16; 4]);
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Pair(U4, U4);
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DifferentLanes(U4, F4);
#[repr(C)]
#[derive(Clone, Copy)]
struct Inner([U2; 2]);
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NestedFour(Inner, [S4; 2]);

#[cfg(not(any(caller, hva_bridge)))]
unsafe extern "C" {
    static mut seen: [u8; size_of::<Pair>()];
    static reply: [u8; size_of::<Pair>()];
    static mut selected: u32;
}

// 适配实验复用完全相同的源类型；普通边界仍走下面原有的按值函数。
#[cfg(hva_bridge)]
include!("bridge_impl.rs");
#[cfg(not(hva_bridge))]
macro_rules! edge {
    ($t:ty, $direct:ident, $pointer:ident, $recv:ident, $alt:ident) => {
        const _: () = assert!(size_of::<$t>() == size_of::<Pair>());
        #[cfg(caller)]
        unsafe extern "C" {
            fn $recv(a: $t) -> $t;
        }
        #[cfg(caller)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $direct(src: *const $t, dst: *mut $t) {
            unsafe { dst.write_unaligned($recv(src.read_unaligned())) };
        }
        // 函数指针作为真正的第三个参数从另一翻译单元传入，不从常量符号恢复。
        #[cfg(caller)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $pointer(
            src: *const $t,
            dst: *mut $t,
            f: unsafe extern "C" fn($t) -> $t,
        ) {
            unsafe { dst.write_unaligned(f(src.read_unaligned())) };
        }
        #[cfg(not(caller))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $recv(a: $t) -> $t {
            unsafe {
                selected = 1;
                (&raw mut seen).cast::<$t>().write_unaligned(a);
                (&raw const reply).cast::<$t>().read_unaligned()
            }
        }
        #[cfg(not(caller))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $alt(a: $t) -> $t {
            unsafe {
                selected = 2;
                (&raw mut seen).cast::<$t>().write_unaligned(a);
                (&raw const reply).cast::<$t>().read_unaligned()
            }
        }
    };
}
edge!(Pair, direct_pair, pointer_pair, recv_pair, alt_pair);
edge!(
    DifferentLanes,
    direct_lanes,
    pointer_lanes,
    recv_lanes,
    alt_lanes
);
edge!(
    NestedFour,
    direct_nested,
    pointer_nested,
    recv_nested,
    alt_nested
);

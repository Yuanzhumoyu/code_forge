//! TypeId 比较与普通聚合使用同一对象位重解释；所有偏移和指针宽度由目标布局决定。
#![no_std]
#![cfg_attr(not(llvm_oracle), feature(custom_mir, core_intrinsics))]
#![allow(internal_features)]
use core::any::{Any, TypeId};
#[cfg(not(llvm_oracle))]
use core::intrinsics::mir::*;

#[unsafe(no_mangle)]
pub extern "C" fn any_u32(value: u32) -> u32 {
    let erased: &dyn Any = &value;
    u32::from(erased.is::<u32>())
        | (u32::from(erased.is::<u64>()) << 1)
        | (u32::from(erased.downcast_ref::<u32>() == Some(&value)) << 2)
}

#[unsafe(no_mangle)]
pub extern "C" fn any_u64(value: u64) -> u32 {
    let erased: &dyn Any = &value;
    u32::from(erased.is::<u64>())
        | (u32::from(erased.is::<u32>()) << 1)
        | (u32::from(erased.downcast_ref::<u64>() == Some(&value)) << 2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn constant_type_id(out: *mut u128) {
    // 当前 core 的运行时 TypeId 契约是完整的 128 位哈希，不能只取第一个指针载体。
    unsafe { out.write(core::mem::transmute::<TypeId, u128>(TypeId::of::<u32>())) };
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Odd {
    a: [u8; 3],
    b: [u8; 16],
}
const ODD: Odd = Odd {
    a: [0x91, 0x82, 0x73],
    b: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
};

#[unsafe(no_mangle)]
pub unsafe extern "C" fn constant_odd(out: *mut [u8; 19]) {
    unsafe { out.write(core::mem::transmute::<Odd, [u8; 19]>(ODD)) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn local_odd(out: *mut [u8; 19], first: u8) {
    let mut value = ODD;
    value.a[0] = first;
    unsafe { out.write(core::mem::transmute::<Odd, [u8; 19]>(value)) };
}

// 固定优化后MIR保留调用形态，确保测试 intrinsic 入口，而非只验 rustc 改写后的 Cast。
#[custom_mir(dialect = "runtime", phase = "optimized")]
#[cfg(not(llvm_oracle))]
fn intrinsic_odd() -> [u8; 19] {
    mir! {
        {
            Call(RET = core::intrinsics::transmute::<Odd, [u8; 19]>(ODD), ReturnTo(done), UnwindUnreachable())
        }
        done = { Return() }
    }
}

// LLVM只接受经MIR转换的transmute；参照使用同一对象的普通Rust表达式。
// Forge路径保留调用形态单独验收，双方最终字节均由独立调用者核对。
#[cfg(llvm_oracle)]
fn intrinsic_odd() -> [u8; 19] {
    unsafe { core::mem::transmute::<Odd, [u8; 19]>(ODD) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn called_odd(out: *mut [u8; 19]) {
    unsafe { out.write(intrinsic_odd()) };
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Pointers {
    data: *const u8,
    function: fn(u32) -> u32,
}
fn callback(value: u32) -> u32 {
    value.wrapping_mul(3)
}
static DATA: u8 = 91;
const POINTERS: Pointers = Pointers {
    data: &DATA,
    function: callback,
};

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pointer_roundtrip(value: u32, out: *mut *const u8) -> u32 {
    // 两个 usize 属于被编译目标；含重定位的常量往返不能把数据地址当对象内容。
    let bits = unsafe { core::mem::transmute::<Pointers, [usize; 2]>(POINTERS) };
    let restored = unsafe { core::mem::transmute::<[usize; 2], Pointers>(bits) };
    unsafe { out.write(restored.data) };
    (restored.function)(value)
}

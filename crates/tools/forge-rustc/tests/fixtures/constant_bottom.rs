//! TypeId 值与真实指针共享分配；不可居住分支只编译，不构造或执行非法值。
#![no_std]
#![feature(custom_mir, core_intrinsics)]
#![allow(internal_features, dead_code)]
use core::any::TypeId;
use core::intrinsics::mir::*;

const IDS: [TypeId; 4] = [
    TypeId::of::<u8>(),
    TypeId::of::<[u16; 7]>(),
    TypeId::of::<Option<&'static str>>(),
    TypeId::of::<Result<u32, core::convert::Infallible>>(),
];
#[unsafe(no_mangle)]
pub static TYPE_IDS: [TypeId; 4] = IDS;

#[repr(C)]
pub struct Record {
    before: u8,
    id: TypeId,
    data: &'static u32,
    callback: fn(u32) -> u32,
    after: u8,
}

fn callback(value: u32) -> u32 {
    value.wrapping_mul(3)
}
static NUMBER: u32 = 91;
#[unsafe(no_mangle)]
pub static MIXED_TYPE_ID: Record = Record {
    before: 7,
    id: IDS[2],
    data: &NUMBER,
    callback,
    after: 19,
};

#[unsafe(no_mangle)]
pub unsafe extern "C" fn type_id_bytes(which: u32, constant: bool, out: *mut u8) {
    let id = if constant {
        IDS[which as usize]
    } else {
        TYPE_IDS[which as usize]
    };
    unsafe {
        core::ptr::copy_nonoverlapping(
            (&id as *const TypeId).cast::<u8>(),
            out,
            core::mem::size_of::<TypeId>(),
        )
    };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn mixed_type_id(out: *mut u8) -> u32 {
    unsafe {
        core::ptr::copy_nonoverlapping(
            (&MIXED_TYPE_ID.id as *const TypeId).cast::<u8>(),
            out,
            core::mem::size_of::<TypeId>(),
        )
    };
    (MIXED_TYPE_ID.callback)(*MIXED_TYPE_ID.data)
        + u32::from(MIXED_TYPE_ID.before)
        + u32::from(MIXED_TYPE_ID.after)
}

#[inline(never)]
fn infallible<T>(value: Result<T, !>) -> Result<T, !> {
    Ok(value?)
}
#[unsafe(no_mangle)]
pub extern "C" fn infallible_result(value: u32) -> u32 {
    infallible(Ok(value)).unwrap()
}

pub enum Empty {}
pub enum SingleBottom {
    Only(!),
}
// 固定 runtime MIR 确保两种布局都进入判别读取。终止后不能再发射 RET 赋值。
#[custom_mir(dialect = "runtime", phase = "optimized")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn empty_discriminant(p: *const Empty) -> isize {
    mir! { { RET = Discriminant(*p); Return() } }
}
#[custom_mir(dialect = "runtime", phase = "optimized")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn single_bottom_discriminant(p: *const SingleBottom) -> isize {
    mir! { { RET = Discriminant(*p); Return() } }
}

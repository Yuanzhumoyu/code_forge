//! 内存比较和不展开回调的源契约；机器架构与操作系统由调用者选择。
#![no_std]
#![feature(core_intrinsics)]
#![allow(internal_features)]

#[unsafe(no_mangle)]
pub unsafe extern "C" fn compare_bytes(left: *const u8, right: *const u8, bytes: usize) -> i32 {
    unsafe { core::intrinsics::compare_bytes(left, right, bytes) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn equal_three(left: *const [u8; 3], right: *const [u8; 3]) -> bool {
    unsafe { core::intrinsics::raw_eq(&*left, &*right) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn equal_empty(left: *const [u8; 0], right: *const [u8; 0]) -> bool {
    unsafe { core::intrinsics::raw_eq(&*left, &*right) }
}

unsafe fn attempt(data: *mut [u64; 2]) {
    unsafe { (*data)[0] += 7 };
}

unsafe fn caught(data: *mut [u64; 2], _: *mut u8) {
    unsafe { (*data)[1] += 1 };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn abort_strategy_callback(data: *mut [u64; 2]) -> bool {
    let callback = core::hint::black_box(attempt as unsafe fn(*mut [u64; 2]));
    unsafe { core::intrinsics::catch_unwind(callback, data, caught) }
}

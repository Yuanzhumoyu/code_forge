#![no_std]

pub const BYTES: usize = 128 * 1024 - 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Large {
    pub bytes: [u8; BYTES],
}

#[unsafe(no_mangle)]
pub extern "C" fn large_value(value: Large) -> Large {
    value
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn large_place(dst: *mut Large, src: *const Large) {
    // 原始指针承担可访问性契约；完整值赋值不能扩大末次访问。
    unsafe { *dst = *src };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn overlapping_copy(dst: *mut u8, src: *const u8, count: usize) {
    unsafe { core::ptr::copy(src, dst, count) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn disjoint_copy(dst: *mut u8, src: *const u8, count: usize) {
    unsafe { core::ptr::copy_nonoverlapping(src, dst, count) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn zero_sized_copy(count: usize) {
    let address = core::ptr::NonNull::<()>::dangling().as_ptr();
    unsafe { core::ptr::copy(address, address, count) };
}

#![no_std]
#![feature(unsized_fn_params)]
#![allow(internal_features)]

#[repr(C)]
pub struct Tail<T: ?Sized> {
    pub tag: u16,
    pub tail: T,
}
#[repr(C, align(32))]
pub struct Payload {
    pub bytes: [u8; 32],
}
pub trait Read {
    fn read(&self) -> u32;
}
impl Read for Payload {
    #[inline(never)]
    fn read(&self) -> u32 {
        u32::from(self.bytes[0])
    }
}
pub struct Empty;
impl Read for Empty {
    fn read(&self) -> u32 {
        0
    }
}
#[repr(C)]
pub struct Independent<'a> {
    pub tag: u16,
    pub first: &'a [u32],
    pub second: &'a [u32],
}
#[repr(C)]
pub struct PointerArray<'a> {
    pub pointers: [&'a [u32]; 2],
}

unsafe extern "C" {
    fn observe_runtime_layout(metadata: *const usize);
    fn observe_case(
        case: u32,
        data: *const u8,
        other: *const u8,
        size: usize,
        align: usize,
        length: usize,
        tail_offset: usize,
    );
}

#[unsafe(no_mangle)]
#[inline(never)]
pub fn consume_two(left: Tail<[u32]>, right: Tail<[u32]>) -> u32 {
    unsafe {
        observe_case(
            1,
            &left as *const Tail<[u32]> as *const u8,
            &right as *const Tail<[u32]> as *const u8,
            core::mem::size_of_val(&left),
            core::mem::align_of_val(&left),
            left.tail.len(),
            left.tail.as_ptr() as usize - (&left as *const Tail<[u32]> as *const u8 as usize),
        );
    }
    left.tag as u32
        + right.tag as u32
        + unsafe { left.tail.as_ptr().add(2).read() + right.tail.as_ptr().add(4).read() }
}

#[unsafe(no_mangle)]
#[inline(never)]
pub fn consume_empty(value: Tail<[u32]>) -> usize {
    unsafe {
        observe_case(
            2,
            &value as *const Tail<[u32]> as *const u8,
            core::ptr::null(),
            core::mem::size_of_val(&value),
            core::mem::align_of_val(&value),
            value.tail.len(),
            value.tail.as_ptr() as usize - (&value as *const Tail<[u32]> as *const u8 as usize),
        );
    }
    value.tail.len()
}

#[unsafe(no_mangle)]
#[inline(never)]
pub fn consume_zst(value: Tail<[()]>) -> usize {
    unsafe {
        observe_case(
            3,
            &value as *const Tail<[()]> as *const u8,
            core::ptr::null(),
            core::mem::size_of_val(&value),
            core::mem::align_of_val(&value),
            value.tail.len(),
            value.tail.as_ptr() as usize - (&value as *const Tail<[()]> as *const u8 as usize),
        );
    }
    value.tail.len()
}

#[unsafe(no_mangle)]
#[inline(never)]
pub fn consume_dynamic(value: Tail<dyn Read>, case: u32) -> u32 {
    // 测试向独立观察器公开实际描述符，调试器才能校验运行时布局失效。
    let (_, metadata): (*const u8, *const usize) =
        unsafe { core::mem::transmute(&value as *const Tail<dyn Read>) };
    let data = &value as *const Tail<dyn Read> as *const u8;
    let tail = &value.tail as *const dyn Read as *const u8;
    unsafe {
        observe_case(
            case,
            data,
            core::ptr::null(),
            core::mem::size_of_val(&value),
            core::mem::align_of_val(&value),
            0,
            tail as usize - data as usize,
        );
        if case == 4 {
            observe_runtime_layout(metadata);
        }
    }
    value.tail.read() + u32::from(value.tag)
}

#[unsafe(no_mangle)]
#[inline(never)]
pub fn inspect_independent(value: &Independent<'_>) -> u32 {
    unsafe {
        observe_case(
            6,
            value as *const Independent<'_> as *const u8,
            core::ptr::null(),
            core::mem::size_of_val(value),
            core::mem::align_of_val(value),
            value.first.len(),
            0,
        );
    }
    value.tag as u32
        + unsafe { value.first.as_ptr().add(2).read() + value.second.as_ptr().add(4).read() }
}

#[unsafe(no_mangle)]
#[inline(never)]
pub fn inspect_pointer_array(value: &PointerArray<'_>) -> u32 {
    unsafe {
        observe_case(
            7,
            value as *const PointerArray<'_> as *const u8,
            core::ptr::null(),
            core::mem::size_of_val(value),
            core::mem::align_of_val(value),
            2,
            0,
        );
    }
    unsafe {
        value.pointers.as_ptr().read().as_ptr().add(2).read()
            + value.pointers.as_ptr().add(1).read().as_ptr().add(4).read()
    }
}

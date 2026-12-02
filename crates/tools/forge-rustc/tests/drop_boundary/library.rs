//! 跨后端析构夹具；仅用 core，可由原生和交叉执行驱动复用。
#![no_std]

pub struct Trace {
    pub order: u32,
    pub count: u32,
}

#[repr(align(32))]
pub struct Token {
    pub trace: *mut Trace,
    pub id: u32,
}

impl Drop for Token {
    #[inline(never)]
    fn drop(&mut self) {
        // 每个 Token 的观察者在整个显式析构期间存活，且在单线程中顺序使用。
        unsafe {
            (*self.trace).order = (*self.trace).order * 10 + self.id;
            (*self.trace).count += 1;
        }
    }
}

pub trait Marker {}
impl Marker for Token {}
impl Marker for u32 {}

pub struct Tail<T: ?Sized> {
    pub head: Token,
    pub tail: T,
}

#[inline(never)]
pub unsafe fn drop_slice(value: *mut [Token]) {
    unsafe { core::ptr::drop_in_place(value) }
}

#[inline(never)]
pub unsafe fn drop_dyn(value: *mut dyn Marker) {
    unsafe { core::ptr::drop_in_place(value) }
}

#[inline(never)]
pub unsafe fn drop_tail(value: *mut Tail<[Token]>) {
    unsafe { core::ptr::drop_in_place(value) }
}

#[inline(never)]
pub fn drop_local(trace: &mut Trace) {
    let _first = Token { trace, id: 1 };
    let _second = Token { trace, id: 2 };
}

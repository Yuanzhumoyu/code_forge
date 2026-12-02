use boundary::{Marker, Tail, Token, Trace};
use core::mem::ManuallyDrop;

pub fn probe() -> u32 {
    let mut trace = Trace { order: 0, count: 0 };
    boundary::drop_local(&mut trace);
    if trace.order != 21 || trace.count != 2 {
        return 1;
    }
    trace.order = 0;
    trace.count = 0;
    let mut array = ManuallyDrop::new([
        Token {
            trace: &mut trace,
            id: 1,
        },
        Token {
            trace: &mut trace,
            id: 2,
        },
        Token {
            trace: &mut trace,
            id: 3,
        },
    ]);
    // ManuallyDrop 让每个对象恰好析构一次；空切片沿同一边界但不访问元素。
    unsafe {
        boundary::drop_slice(&mut array[..0]);
    }
    if trace.count != 0 {
        return 2;
    }
    unsafe {
        boundary::drop_slice(&mut array[..]);
    }
    if trace.order != 123 || trace.count != 3 {
        return 3;
    }
    trace.order = 0;
    trace.count = 0;
    let mut token = ManuallyDrop::new(Token {
        trace: &mut trace,
        id: 4,
    });
    let dynamic: *mut dyn Marker = &mut *token;
    unsafe {
        boundary::drop_dyn(core::hint::black_box(dynamic));
    }
    if trace.order != 4 || trace.count != 1 {
        return 4;
    }
    let mut plain = 37u32;
    let no_drop: *mut dyn Marker = &mut plain;
    // rustc 用空虚表槽表示无析构；不得跳到零地址，也不得读取普通方法槽。
    unsafe {
        boundary::drop_dyn(core::hint::black_box(no_drop));
    }
    if plain != 37 || trace.count != 1 {
        return 5;
    }
    trace.order = 0;
    trace.count = 0;
    let mut value = ManuallyDrop::new(Tail {
        head: Token {
            trace: &mut trace,
            id: 5,
        },
        tail: [
            Token {
                trace: &mut trace,
                id: 6,
            },
            Token {
                trace: &mut trace,
                id: 7,
            },
        ],
    });
    let tail: *mut Tail<[Token]> = &mut *value;
    unsafe {
        boundary::drop_tail(core::hint::black_box(tail));
    }
    if trace.order != 567 || trace.count != 3 {
        return 6;
    }
    0
}

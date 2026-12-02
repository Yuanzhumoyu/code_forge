#![feature(unsized_fn_params)]
#![allow(internal_features)]
use boundary::{Empty, Independent, Payload, PointerArray, Read, Tail};
unsafe extern "C" {
    fn expect_case(
        case: u32,
        data: *const u8,
        other: *const u8,
        other_size: usize,
        size: usize,
        align: usize,
        length: usize,
        tail_offset: usize,
    );
    fn finish_cases() -> u32;
}
fn expect<T: ?Sized>(
    case: u32,
    value: &T,
    other: *const u8,
    other_size: usize,
    length: usize,
    offset: usize,
) {
    unsafe {
        expect_case(
            case,
            value as *const T as *const u8,
            other,
            other_size,
            std::mem::size_of_val(value),
            std::mem::align_of_val(value),
            length,
            offset,
        );
    }
}
fn main() {
    let first = [7u32, 11, 19];
    let second = [23u32, 29, 31, 37, 41];
    let left: Box<Tail<[u32]>> = Box::new(Tail {
        tag: 17,
        tail: first,
    });
    let right: Box<Tail<[u32]>> = Box::new(Tail {
        tag: 43,
        tail: second,
    });
    let offset = left.tail.as_ptr() as usize - (&*left as *const Tail<[u32]> as *const u8 as usize);
    expect(
        1,
        &*left,
        &*right as *const Tail<[u32]> as *const u8,
        std::mem::size_of_val(&*right),
        first.len(),
        offset,
    );
    assert_eq!(boundary::consume_two(*left, *right), 120);
    let empty: Box<Tail<[u32]>> = Box::new(Tail { tag: 5, tail: [] });
    let offset =
        empty.tail.as_ptr() as usize - (&*empty as *const Tail<[u32]> as *const u8 as usize);
    expect(2, &*empty, std::ptr::null(), 0, 0, offset);
    assert_eq!(boundary::consume_empty(*empty), 0);
    let zst: Box<Tail<[()]>> = Box::new(Tail {
        tag: 9,
        tail: [(); 9],
    });
    let offset = zst.tail.as_ptr() as usize - (&*zst as *const Tail<[()]> as *const u8 as usize);
    expect(3, &*zst, std::ptr::null(), 0, 9, offset);
    assert_eq!(boundary::consume_zst(*zst), 9);
    let dynamic: Box<Tail<dyn Read>> = Box::new(Tail {
        tag: 13,
        tail: Payload { bytes: [37; 32] },
    });
    // 固定编译器的该 trait 虚表含三个公共头槽和一个方法槽。
    // 保留原始值的可写副本，仅供调试器暂时改写并恢复对齐。
    let raw = Box::into_raw(dynamic);
    let (data, table): (*mut u8, *const [usize; 4]) = unsafe { std::mem::transmute(raw) };
    let mut runtime_table = unsafe { table.read() };
    let table = std::hint::black_box(&mut runtime_table) as *mut [usize; 4];
    let raw: *mut Tail<dyn Read> = unsafe { std::mem::transmute((data, table)) };
    let dynamic = unsafe { Box::from_raw(raw) };
    let offset = (&dynamic.tail as *const dyn Read as *const u8 as usize)
        - (&*dynamic as *const Tail<dyn Read> as *const u8 as usize);
    expect(4, &*dynamic, std::ptr::null(), 0, 0, offset);
    assert_eq!(boundary::consume_dynamic(*dynamic, 4), 50);
    let zero: Box<Tail<dyn Read>> = Box::new(Tail {
        tag: 7,
        tail: Empty,
    });
    let offset = (&zero.tail as *const dyn Read as *const u8 as usize)
        - (&*zero as *const Tail<dyn Read> as *const u8 as usize);
    expect(5, &*zero, std::ptr::null(), 0, 0, offset);
    assert_eq!(boundary::consume_dynamic(*zero, 5), 7);
    let independent = Independent {
        tag: 47,
        first: &first,
        second: &second,
    };
    expect(6, &independent, std::ptr::null(), 0, first.len(), 0);
    assert_eq!(boundary::inspect_independent(&independent), 107);
    let array = PointerArray {
        pointers: [&first, &second],
    };
    expect(7, &array, std::ptr::null(), 0, 2, 0);
    assert_eq!(boundary::inspect_pointer_array(&array), 60);
    assert_eq!(unsafe { finish_cases() }, 7);
    println!("FRESH_NATIVE_CASES_OK|7");
}

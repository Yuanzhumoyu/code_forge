const BYTES: usize = 128 * 1024 - 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct Large {
    bytes: [u8; BYTES],
}

unsafe extern "C" {
    fn large_value(value: Large) -> Large;
    fn large_place(dst: *mut Large, src: *const Large);
    fn overlapping_copy(dst: *mut u8, src: *const u8, count: usize);
    fn disjoint_copy(dst: *mut u8, src: *const u8, count: usize);
    fn zero_sized_copy(count: usize);
}

fn main() {
    let mut source = Large { bytes: [0; BYTES] };
    for (index, byte) in source.bytes.iter_mut().enumerate() {
        *byte = index.wrapping_mul(37).wrapping_add(index / 251) as u8;
    }
    let returned = unsafe { large_value(source) };
    assert_eq!(returned.bytes, source.bytes);

    // 两端均保留守卫，目的地从第二字节开始；对象只有字节对齐且长度非整倍数。
    let mut destination = vec![0x5a; BYTES + 2];
    unsafe { large_place(destination.as_mut_ptr().add(1).cast(), &source) };
    assert_eq!(&destination[1..BYTES + 1], &source.bytes);
    assert_eq!((destination[0], destination[BYTES + 1]), (0x5a, 0x5a));

    let before = source.bytes;
    unsafe { large_place(&mut source, &returned) };
    assert_eq!(source.bytes, before);

    for (dst, src) in [(7, 1), (1, 7)] {
        let mut actual: Vec<u8> = (0..79).collect();
        let mut expected = actual.clone();
        expected.copy_within(src..src + 57, dst);
        unsafe { overlapping_copy(actual.as_mut_ptr().add(dst), actual.as_ptr().add(src), 57) };
        assert_eq!(actual, expected);
    }

    let mut disjoint = [0x3c; 35];
    unsafe { disjoint_copy(disjoint.as_mut_ptr().add(1), source.bytes.as_ptr(), 33) };
    assert_eq!(&disjoint[1..34], &source.bytes[..33]);
    assert_eq!((disjoint[0], disjoint[34]), (0x3c, 0x3c));

    let before = disjoint;
    unsafe { overlapping_copy(disjoint.as_mut_ptr(), disjoint.as_ptr(), 0) };
    assert_eq!(disjoint, before);

    // ZST 的巨大元素数仍是零字节，不得按 count 发起读写或生成循环。
    unsafe { zero_sized_copy(usize::MAX) };
    println!("aggregate_copy_checks=8 all_copy_controls_ok=true");
}

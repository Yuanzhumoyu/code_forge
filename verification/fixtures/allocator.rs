//! 标准库默认分配器的聚焦契约；完整标准库集合仍由stdlib.rs单独验收。

#[test]
fn default_allocator_owns_aligned_box_and_reallocation() {
    #[repr(align(256))]
    struct Aligned(u64);

    let value = Box::new(Aligned(std::hint::black_box(42)));
    assert_eq!(value.0, 42);
    assert_eq!((&*value as *const Aligned as usize) % 256, 0);
    let mut values = Vec::with_capacity(1);
    values.push(7u64);
    values.reserve(1024);
    values.push(11);
    assert_eq!(values.len(), 2);
    assert_eq!(values[0] + values[1], 18);
}

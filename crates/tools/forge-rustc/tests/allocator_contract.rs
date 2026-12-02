//! 直接验证实际参与 no_std 执行的分配器源码，覆盖对齐、扩容、容量与并发契约。

#[allow(dead_code)]
#[path = "../../../../verification/fixtures/arena.rs"]
mod arena;

use arena::{Arena, AuditArena, GUARD_BYTES, GUARD_VALUE};
use std::alloc::{GlobalAlloc, Layout};
use std::sync::Arc;

#[test]
fn actual_addresses_follow_layout_from_an_offset() {
    let heap = Arena::<16384>::new(1);
    for align in [1, 2, 4, 8, 32, 64, 256, 4096] {
        let layout = Layout::from_size_align(13, align).unwrap();
        let pointer = unsafe { heap.alloc(layout) };
        assert!(!pointer.is_null());
        assert_eq!((pointer as usize) % align, 0);
        let offset = unsafe { pointer.offset_from(heap.base_ptr()) } as usize;
        assert!(offset >= 1 && offset + layout.size() <= 16384);
    }
}

#[test]
fn live_allocations_keep_independent_contents() {
    let heap = Arena::<128>::new(0);
    let layout = Layout::from_size_align(16, 8).unwrap();
    let first = unsafe { heap.alloc(layout) };
    let second = unsafe { heap.alloc(layout) };
    assert!(!first.is_null() && !second.is_null());
    assert!((first as usize + 16 <= second as usize) || (second as usize + 16 <= first as usize));
    unsafe {
        first.write_bytes(0x36, 16);
        second.write_bytes(0xA7, 16);
        assert_eq!(std::slice::from_raw_parts(first, 16), &[0x36; 16]);
        assert_eq!(std::slice::from_raw_parts(second, 16), &[0xA7; 16]);
        heap.dealloc(first, layout);
        heap.dealloc(second, layout);
    }
}

#[test]
fn default_realloc_moves_and_preserves_existing_bytes() {
    let heap = Arena::<128>::new(0);
    let layout = Layout::from_size_align(16, 8).unwrap();
    let first = unsafe { heap.alloc(layout) };
    assert!(!first.is_null());
    unsafe { first.write_bytes(0x5B, 16) };
    let grown = unsafe { heap.realloc(first, layout, 32) };
    assert!(!grown.is_null());
    assert!(first as usize + 16 <= grown as usize);
    unsafe {
        assert_eq!(std::slice::from_raw_parts(grown, 16), &[0x5B; 16]);
        heap.dealloc(grown, Layout::from_size_align(32, 8).unwrap());
    }
}

#[test]
fn oom_and_overflow_do_not_consume_capacity() {
    let heap = Arena::<128>::new(1);
    let impossible = Layout::from_size_align(isize::MAX as usize, 1).unwrap();
    assert!(unsafe { heap.alloc(impossible) }.is_null());
    let small = Layout::from_size_align(1, 1).unwrap();
    assert!(unsafe { heap.reserve(small, usize::MAX) }.is_null());
    let remaining = Layout::from_size_align(127, 1).unwrap();
    let pointer = unsafe { heap.alloc(remaining) };
    assert_eq!(pointer, unsafe { heap.base_ptr().add(1) });
    assert!(unsafe { heap.alloc(small) }.is_null());
}

#[test]
fn concurrent_allocations_reserve_disjoint_ranges() {
    let heap = Arc::new(Arena::<65536>::new(3));
    let threads: Vec<_> = (0..8)
        .map(|worker| {
            let heap = Arc::clone(&heap);
            std::thread::spawn(move || {
                (0..32)
                    .map(|index| {
                        let align = 1 << (index % 8);
                        let layout = Layout::from_size_align(17, align).unwrap();
                        let pointer = unsafe { heap.alloc(layout) };
                        assert!(!pointer.is_null());
                        assert_eq!((pointer as usize) % align, 0);
                        unsafe { pointer.write_bytes(worker + 1, layout.size()) };
                        (pointer as usize, layout.size(), worker + 1)
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    let mut ranges: Vec<_> = threads
        .into_iter()
        .flat_map(|thread| thread.join().unwrap())
        .collect();
    ranges.sort_unstable();
    for pair in ranges.windows(2) {
        assert!(pair[0].0 + pair[0].1 <= pair[1].0);
    }
    for (address, size, value) in ranges {
        // 从仍存活的堆基址恢复偏移；不从整数重建丢失来源信息的指针。
        let pointer = unsafe { heap.base_ptr().add(address - heap.base_ptr() as usize) };
        assert!(
            unsafe { std::slice::from_raw_parts(pointer, size) }
                .iter()
                .all(|byte| *byte == value)
        );
    }
}

#[test]
fn audit_records_include_alignment_and_separate_guards() {
    let heap = AuditArena::<1024, 2>::new(1);
    for (index, align) in [4, 64, 8].into_iter().enumerate() {
        let layout = Layout::from_size_align(16, align).unwrap();
        let pointer = unsafe { heap.alloc(layout) };
        assert!(!pointer.is_null());
        unsafe { pointer.write_bytes(index as u8, 16) };
        if index < 2 {
            let record = heap.record(index).unwrap();
            assert_eq!(record.pointer, pointer);
            assert_eq!(record.size, 16);
            assert_eq!(record.align, align);
        }
        assert!(
            unsafe { std::slice::from_raw_parts(pointer.add(16), GUARD_BYTES) }
                .iter()
                .all(|byte| *byte == GUARD_VALUE)
        );
    }
    assert_eq!(heap.count(), 3);
    assert!(heap.record(2).is_none());
    assert!(unsafe { heap.alloc(Layout::from_size_align(1024, 1).unwrap()) }.is_null());
    assert_eq!(heap.count(), 3);
}

use super::*;

#[test]
fn target_alignment_zero_fill_and_mapping_independence() {
    for size in [0, 3, 8193] {
        for alignment in [1, 32, 64, 4096, 65536] {
            let initial = if size == 0 { &[][..] } else { &[7u8, 8][..] };
            let first = DataMemory::new(size, alignment, initial).unwrap();
            let second = DataMemory::new(size, alignment, initial).unwrap();
            assert_eq!(first.as_ptr() as usize % alignment as usize, 0);
            assert_ne!(first.as_ptr(), second.as_ptr());
            // SAFETY: 独占、已初始化的映射，范围在请求大小内，无 JIT 并发访问。
            unsafe {
                let bytes = std::slice::from_raw_parts(first.as_ptr(), size as usize);
                assert_eq!(&bytes[..initial.len()], initial);
                assert!(bytes[initial.len()..].iter().all(|&b| b == 0));
                if size != 0 {
                    first.as_ptr().add(size as usize - 1).write(91);
                    assert_eq!(second.as_ptr().add(size as usize - 1).read(), 0);
                }
            }
        }
    }
}

#[test]
fn invalid_requests_fail_before_os_allocation() {
    for alignment in [0, 3, 65] {
        assert!(DataMemory::new(8, alignment, &[]).is_err());
    }
    assert!(DataMemory::new(1, 1, &[1, 2]).is_err());
    assert!(DataMemory::new(u64::MAX, 1, &[]).is_err());
    assert!(DataMemory::new(isize::MAX as u64, 4096, &[]).is_err());
}

#[cfg(windows)]
#[test]
fn os_page_permissions_are_read_only_or_read_write_and_never_executable() {
    use windows_sys::Win32::System::Memory::{
        MEMORY_BASIC_INFORMATION, PAGE_READONLY, PAGE_READWRITE, VirtualQuery,
    };
    for read_only in [false, true] {
        let mut memory = DataMemory::new(8193, 65536, &[13, 14]).unwrap();
        memory.write(8192, &[42]).unwrap();
        assert!(memory.write(8193, &[1]).is_err());
        if read_only {
            memory.seal().unwrap();
            assert!(memory.write(0, &[0]).is_err());
        }
        for offset in [0, 8192] {
            let mut info = std::mem::MaybeUninit::<MEMORY_BASIC_INFORMATION>::uninit();
            // SAFETY: 查询存活映射；SDK 结构针对当前目标编译，不猜指针宽度或填充。
            let written = unsafe {
                VirtualQuery(
                    memory.as_ptr().add(offset).cast(),
                    info.as_mut_ptr(),
                    std::mem::size_of_val(&info),
                )
            };
            assert_eq!(written, std::mem::size_of_val(&info));
            let info = unsafe { info.assume_init() };
            assert_eq!(
                info.Protect,
                if read_only {
                    PAGE_READONLY
                } else {
                    PAGE_READWRITE
                }
            );
        }
        assert_eq!(unsafe { memory.as_ptr().read() }, 13);
        assert_eq!(unsafe { memory.as_ptr().add(8192).read() }, 42);
    }
}

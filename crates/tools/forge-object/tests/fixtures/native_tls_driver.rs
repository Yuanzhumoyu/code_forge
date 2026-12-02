//! 独立 LLVM 调用者消费 Forge 数据对象，核对系统 TLS 初始化、对齐和线程身份。
#![feature(thread_local)]

use std::sync::{Arc, Barrier};

unsafe extern "C" {
    #[cfg(forge_native_tls_addresses)]
    fn forge_native_tls_initialized() -> *mut u8;
    #[cfg(forge_native_tls_addresses)]
    fn forge_native_tls_zero() -> *mut u8;
    #[cfg(forge_native_tls_addresses)]
    fn forge_native_tls_pointer() -> *const *const u8;
    #[cfg(forge_native_tls_addresses)]
    fn forge_native_tls_zst() -> *const u8;
    #[thread_local]
    static mut forge_tls_initialized: [u8; 17];
    #[thread_local]
    static mut forge_tls_zero: [u8; 32];
    #[thread_local]
    static forge_tls_pointer: *const u8;
    #[thread_local]
    static forge_tls_zst: u8;
    static forge_tls_marker: u8;
}

fn addresses() -> [usize; 4] {
    let addresses = [
        (&raw const forge_tls_initialized) as usize,
        (&raw const forge_tls_zero) as usize,
        (&raw const forge_tls_pointer) as usize,
        (&raw const forge_tls_zst) as usize,
    ];
    // LLVM 独立取址与 Forge 返回地址必须相同；只比较初值无法发现重复 TLS 定义。
    #[cfg(forge_native_tls_addresses)]
    unsafe {
        assert_eq!(
            addresses,
            [
                forge_native_tls_initialized() as usize,
                forge_native_tls_zero() as usize,
                forge_native_tls_pointer() as usize,
                forge_native_tls_zst() as usize,
            ]
        );
    }
    addresses
}

#[test]
fn initializers_padding_pointer_edges_and_alignment() {
    unsafe {
        let initialized = (&raw const forge_tls_initialized).read();
        let pointer = (&raw const forge_tls_pointer).read();
        assert_eq!(&initialized[..3], &[0x91, 0x23, 0x45]);
        assert!(initialized[3..].iter().all(|&b| b == 0));
        assert_eq!((&raw const forge_tls_zero).read(), [0; 32]);
        assert_eq!((&raw const forge_tls_zst).read(), 0);
        assert_eq!(pointer, &raw const forge_tls_marker);
        assert_eq!(*pointer, 7);
    }
    let address = addresses();
    // 常规布局与高对齐布局分别验收；链接器或加载器的高对齐失败保留独立证据。
    let (initialized_alignment, zero_alignment) = if cfg!(forge_tls_regular_alignment) {
        (16, 16)
    } else {
        (64, 65536)
    };
    assert_eq!(address[0] % initialized_alignment, 0);
    assert_eq!(address[1] % zero_alignment, 0);
    assert_eq!(address[2] % std::mem::align_of::<*const u8>(), 0);
    for (i, a) in address.iter().enumerate() {
        for b in &address[i + 1..] {
            assert_ne!(a, b);
        }
    }
}

#[test]
fn concurrent_threads_have_stable_disjoint_tls_instances() {
    let barrier = Arc::new(Barrier::new(5));
    let threads = (1..=4)
        .map(|value| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                initializers_padding_pointer_edges_and_alignment();
                let before = addresses();
                unsafe {
                    forge_tls_initialized[0] = value;
                    forge_tls_zero[31] = value + 10;
                }
                barrier.wait();
                // 同时存活的线程先完成写入，再验证互不覆盖；不能靠顺序退出证明隔离。
                barrier.wait();
                assert_eq!(addresses(), before);
                unsafe {
                    assert_eq!((&raw const forge_tls_initialized).read()[0], value);
                    assert_eq!((&raw const forge_tls_zero).read()[31], value + 10);
                    assert_eq!(
                        (&raw const forge_tls_pointer).read(),
                        &raw const forge_tls_marker
                    );
                }
                before
            })
        })
        .collect::<Vec<_>>();
    barrier.wait();
    initializers_padding_pointer_edges_and_alignment();
    let main = addresses();
    barrier.wait();
    let addresses = threads
        .into_iter()
        .map(|t| t.join().unwrap())
        .collect::<Vec<_>>();
    for (i, address) in addresses.iter().enumerate() {
        for slot in 0..4 {
            assert_ne!(address[slot], main[slot]);
            for other in &addresses[i + 1..] {
                assert_ne!(address[slot], other[slot]);
            }
        }
    }
}

#[test]
fn later_threads_receive_fresh_initializers() {
    for value in 1..=16 {
        std::thread::spawn(move || {
            initializers_padding_pointer_edges_and_alignment();
            unsafe {
                forge_tls_initialized[0] = value;
                forge_tls_zero[0] = value;
            }
        })
        .join()
        .unwrap();
    }
}

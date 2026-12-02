//! LLVM 和 Forge 调用者必须读取同一个外部 TLS 实例，不能只比较初值。

use external_tls_provider::{EMPTY, INITIALIZED, MARKER, POINTER, ZERO};
use std::sync::{Arc, Barrier};

unsafe extern "C" {
    fn forge_external_tls_initialized() -> *mut u8;
    fn forge_external_tls_zero() -> *mut u8;
    fn forge_external_tls_empty() -> *const u8;
    fn forge_external_tls_pointer() -> *const *const u32;
}

fn addresses() -> [usize; 4] {
    unsafe {
        let actual = [
            forge_external_tls_initialized() as usize,
            forge_external_tls_zero() as usize,
            forge_external_tls_empty() as usize,
            forge_external_tls_pointer() as usize,
        ];
        assert_eq!(
            actual,
            [
                (&raw mut INITIALIZED).cast::<u8>() as usize,
                (&raw mut ZERO) as usize,
                (&raw const EMPTY) as usize,
                (&raw const POINTER) as usize,
            ]
        );
        actual
    }
}

#[test]
fn identity_initializers_alignment_and_pointer_edges() {
    let address = addresses();
    assert_eq!(address[0] % 256, 0);
    assert_eq!(address[2] % 64, 0);
    unsafe {
        assert_eq!((address[0] as *const [u8; 13]).read(), [17; 13]);
        assert_eq!((address[1] as *const [u8; 32]).read(), [0; 32]);
        let pointer = (address[3] as *const *const u32).read();
        assert_eq!(pointer, &raw const MARKER);
        assert_eq!(*pointer, 73);
    }
}

#[test]
fn concurrent_writes_share_identity_with_llvm_and_isolate_threads() {
    let barrier = Arc::new(Barrier::new(5));
    let threads = (1..=4)
        .map(|value| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                identity_initializers_alignment_and_pointer_edges();
                let before = addresses();
                unsafe {
                    (before[0] as *mut u8).write(value);
                    (before[1] as *mut u8).add(31).write(value + 10);
                }
                barrier.wait();
                barrier.wait();
                assert_eq!(addresses(), before);
                unsafe {
                    assert_eq!((&raw const INITIALIZED).read().0[0], value);
                    assert_eq!((&raw const ZERO).read()[31], value + 10);
                    INITIALIZED.0[1] = value + 20;
                    assert_eq!((before[0] as *const u8).add(1).read(), value + 20);
                }
                before
            })
        })
        .collect::<Vec<_>>();
    barrier.wait();
    identity_initializers_alignment_and_pointer_edges();
    let main = addresses();
    barrier.wait();
    let all = threads
        .into_iter()
        .map(|t| t.join().unwrap())
        .collect::<Vec<_>>();
    for (i, address) in all.iter().enumerate() {
        for slot in [0, 1, 3] {
            assert_ne!(address[slot], main[slot]);
            for other in &all[i + 1..] {
                assert_ne!(address[slot], other[slot]);
            }
        }
    }
}

#[test]
fn later_threads_reinitialize_the_shared_external_tls() {
    for value in 1..=16 {
        std::thread::spawn(move || {
            identity_initializers_alignment_and_pointer_edges();
            unsafe {
                forge_external_tls_initialized().write(value);
            }
        })
        .join()
        .unwrap();
    }
}

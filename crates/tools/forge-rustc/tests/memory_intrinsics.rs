//! 独立 LLVM 调用者验证边界字节、零尺寸对象和真实回调；保护页暴露越界读取。
#![cfg(windows)]

#[path = "common/numeric_values.rs"]
mod numeric_values;

#[test]
fn intrinsic_memory_ranges_and_callback_match_llvm() {
    numeric_values::run_fixture(
        "rust-memory-intrinsics",
        include_str!("fixtures/intrinsic_memory.rs"),
        DRIVER,
    );
}

const DRIVER: &str = r#"
use std::ffi::c_void;

unsafe extern "C" {
    fn compare_bytes(left: *const u8, right: *const u8, bytes: usize) -> i32;
    fn equal_three(left: *const [u8; 3], right: *const [u8; 3]) -> bool;
    fn equal_empty(left: *const [u8; 0], right: *const [u8; 0]) -> bool;
    fn abort_strategy_callback(data: *mut [u64; 2]) -> bool;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualAlloc(address: *mut c_void, bytes: usize, kind: u32, protect: u32) -> *mut c_void;
    fn VirtualProtect(address: *mut c_void, bytes: usize, protect: u32, old: *mut u32) -> i32;
    fn VirtualFree(address: *mut c_void, bytes: usize, kind: u32) -> i32;
}

struct Guarded(*mut u8);
impl Guarded {
    fn new() -> Self {
        let base = unsafe { VirtualAlloc(std::ptr::null_mut(), 8192, 0x3000, 4) }.cast::<u8>();
        assert!(!base.is_null());
        let result = Self(base);
        let mut old = 0;
        // 尾页禁止访问；所有受检字节紧贴页边界，任何扩宽读取都会实际异常退出。
        assert_ne!(unsafe { VirtualProtect(base.add(4096).cast(), 4096, 1, &mut old) }, 0);
        result
    }
}
impl Drop for Guarded {
    fn drop(&mut self) {
        assert_ne!(unsafe { VirtualFree(self.0.cast(), 0, 0x8000) }, 0);
    }
}

fn probe() -> u32 {
    let left = Guarded::new();
    let right = Guarded::new();
    unsafe {
        for bytes in 1..=32 {
            let a = left.0.add(4096 - bytes);
            let b = right.0.add(4096 - bytes);
            for index in 0..bytes {
                a.add(index).write(index as u8);
                b.add(index).write(index as u8);
            }
            assert_eq!(compare_bytes(a, b, bytes), 0);
            b.add(bytes - 1).write(255);
            assert!(compare_bytes(a, b, bytes) < 0);
            a.add(bytes - 1).write(255);
            assert_eq!(compare_bytes(a, b, bytes), 0);
            b.add(bytes - 1).write(0);
            assert!(compare_bytes(a, b, bytes) > 0);
        }
        let a = left.0.add(4093);
        let b = right.0.add(4093);
        for index in 0..3 {
            a.add(index).write(7 + index as u8);
            b.add(index).write(7 + index as u8);
        }
        assert!(equal_three(a.cast(), b.cast()));
        b.add(2).write(19);
        assert!(!equal_three(a.cast(), b.cast()));
        b.add(2).write(9);
        b.write(19);
        assert!(!equal_three(a.cast(), b.cast()));
        // 零字节输入直接位于禁止访问的页，不能通过读取一个机器字实现相等。
        let a = left.0.add(4096);
        let b = right.0.add(4096);
        assert_eq!(compare_bytes(a, b, 0), 0);
        assert!(equal_empty(a.cast(), b.cast()));
        let mut state = [11, 29];
        assert!(!abort_strategy_callback(&mut state));
        assert_eq!(state, [18, 29]);
    }
    0
}
"#;

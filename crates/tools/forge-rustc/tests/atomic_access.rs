//! LLVM 编译驱动与 Forge 原子函数共享对象，独立检验数据范围与线程同步。
#![cfg(all(windows, target_arch = "x86_64"))]
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn checked(command: &mut Command) {
    // 轮询同步出错会永久自旋；超时回收子进程，并持续排空两个输出管道。
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let drain = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes).unwrap();
            bytes
        })
    };
    let stdout = drain(Box::new(child.stdout.take().unwrap()));
    let stderr = drain(Box::new(child.stderr.take().unwrap()));
    let start = Instant::now();
    let (status, timed_out) = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break (status, false);
        }
        if start.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            break (child.wait().unwrap(), true);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let stdout = stdout.join().unwrap();
    let stderr = stderr.join().unwrap();
    assert!(
        !timed_out && status.success(),
        "{command:?}: {status}, timeout={timed_out}\n{}\n{}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    );
}

#[test]
fn llvm_driver_observes_atomic_accesses_at_o0_and_o2() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    for opt in [0, 2] {
        let dir = root.join(format!("target/atomic-access/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("access.rs");
        let object = dir.join("access.obj");
        std::fs::write(&source, SOURCE).unwrap();
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .arg(format!(
                    "-Zcodegen-backend={}",
                    root.join("target/debug/forge_rustc.dll").display()
                ))
                .args([
                    "--edition=2024",
                    "--crate-type=lib",
                    "-C",
                    "panic=abort",
                    "-C",
                    &format!("opt-level={opt}"),
                ])
                .arg(format!("--emit=obj={}", object.display()))
                .arg(source),
        );
        let driver = dir.join("driver.rs");
        let executable = dir.join("driver.exe");
        std::fs::write(&driver, DRIVER).unwrap();
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .args(["--edition=2024", "-C", "opt-level=2", "-C"])
                .arg(format!("link-arg={}", object.display()))
                .arg(driver)
                .arg("-o")
                .arg(&executable),
        );
        checked(&mut Command::new(executable));
    }
}

const SOURCE: &str = r#"
#![no_std]
use core::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, AtomicPtr, Ordering, fence, compiler_fence};
macro_rules! access { ($name:ident, $atomic:ty, $ty:ty) => {
    #[unsafe(no_mangle)] pub unsafe extern "C" fn $name(p: *mut $ty, value: $ty) -> $ty {
        let a = unsafe { &*(p as *const $atomic) };
        a.store(value, Ordering::SeqCst);
        a.load(Ordering::Acquire)
    }
}; }
access!(access8, AtomicU8, u8);
access!(access16, AtomicU16, u16);
access!(access32, AtomicU32, u32);
access!(access64, AtomicU64, u64);
access!(access_size, AtomicUsize, usize);
macro_rules! rmw { ($name:ident, $atomic:ty, $ty:ty) => {
    #[unsafe(no_mangle)] pub unsafe extern "C" fn $name(p: *mut $ty, value: $ty) -> $ty {
        let a = unsafe { &*(p as *const $atomic) }; a.fetch_add(value, Ordering::AcqRel)
    }
}; }
rmw!(rmw8, AtomicU8, u8); rmw!(rmw16, AtomicU16, u16); rmw!(rmw32, AtomicU32, u32); rmw!(rmw64, AtomicU64, u64);
#[unsafe(no_mangle)] pub extern "C" fn min8(a: &core::sync::atomic::AtomicI8, v: i8) -> i8 { a.fetch_min(v, Ordering::SeqCst) }
#[unsafe(no_mangle)] pub extern "C" fn cas32(a: &AtomicU32, expected: u32, v: u32) -> bool {
    a.compare_exchange(expected, v, Ordering::Release, Ordering::Acquire).is_ok()
}
#[unsafe(no_mangle)] pub extern "C" fn ptr_add(a: &AtomicPtr<u8>, v: usize) -> *mut u8 { a.fetch_byte_add(v, Ordering::AcqRel) }
#[unsafe(no_mangle)] pub extern "C" fn ptr_cas(a: &AtomicPtr<u8>, expected: *mut u8, v: *mut u8) -> bool {
    a.compare_exchange_weak(expected, v, Ordering::SeqCst, Ordering::Acquire).is_ok()
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn access_ptr(p: *mut *mut u8, value: *mut u8) -> *mut u8 {
    let a = unsafe { &*(p as *const AtomicPtr<u8>) }; a.store(value, Ordering::Release); a.load(Ordering::Acquire)
}
#[unsafe(no_mangle)] pub extern "C" fn read32(a: &AtomicU32) -> u32 { a.load(Ordering::Acquire) }
#[unsafe(no_mangle)] pub extern "C" fn write32(a: &AtomicU32, value: u32) { a.store(value, Ordering::Release); }
#[unsafe(no_mangle)] pub extern "C" fn seq_pair(a: &AtomicU32, b: &AtomicU32) -> u32 {
    a.store(1, Ordering::SeqCst); b.load(Ordering::SeqCst)
}
#[unsafe(no_mangle)] pub extern "C" fn barriers() { fence(Ordering::AcqRel); compiler_fence(Ordering::SeqCst); }
"#;

const DRIVER: &str = r#"
use std::sync::{Barrier, atomic::{AtomicI8, AtomicU32, AtomicPtr, Ordering}};
use std::cell::UnsafeCell;
unsafe extern "C" {
    fn access8(p: *mut u8, v: u8) -> u8; fn access16(p: *mut u16, v: u16) -> u16;
    fn access32(p: *mut u32, v: u32) -> u32; fn access64(p: *mut u64, v: u64) -> u64;
    fn access_size(p: *mut usize, v: usize) -> usize; fn access_ptr(p: *mut *mut u8, v: *mut u8) -> *mut u8;
    fn read32(a: &AtomicU32) -> u32; fn write32(a: &AtomicU32, value: u32);
    fn seq_pair(a: &AtomicU32, b: &AtomicU32) -> u32; fn barriers();
    fn rmw8(p: *mut u8, v: u8) -> u8; fn rmw16(p: *mut u16, v: u16) -> u16;
    fn rmw32(p: *mut u32, v: u32) -> u32; fn rmw64(p: *mut u64, v: u64) -> u64;
    fn min8(a: &AtomicI8, v: i8) -> i8; fn cas32(a: &AtomicU32, expected: u32, v: u32) -> bool;
    fn ptr_add(a: &AtomicPtr<u8>, v: usize) -> *mut u8;
    fn ptr_cas(a: &AtomicPtr<u8>, expected: *mut u8, v: *mut u8) -> bool;
}
struct Payload(UnsafeCell<u32>);
// Only the producer writes; release/acquire flag handshakes establish exclusive turns.
unsafe impl Sync for Payload {}
impl Payload { fn ptr(&self) -> *mut u32 { self.0.get() } }
fn main() {
    macro_rules! check { ($name:ident, $ty:ty) => {{
        let mut data = [<$ty>::MAX; 3];
        assert_eq!(unsafe { $name(&mut data[1], 37) }, 37);
        assert_eq!(data, [<$ty>::MAX, 37, <$ty>::MAX]);
    }}; }
    check!(access8, u8); check!(access16, u16); check!(access32, u32); check!(access64, u64); check!(access_size, usize);
    let mut byte = 0u8; let ptr = &mut byte as *mut u8; let mut saved = core::ptr::null_mut();
    assert_eq!(unsafe { access_ptr(&mut saved, ptr) }, ptr); assert_eq!(saved, ptr);
    macro_rules! check_rmw { ($name:ident, $ty:ty) => {{
        let mut data = [<$ty>::MAX; 3];
        assert_eq!(unsafe { $name(&mut data[1], 2) }, <$ty>::MAX);
        assert_eq!(data, [<$ty>::MAX, 1, <$ty>::MAX]);
    }}; }
    check_rmw!(rmw8, u8); check_rmw!(rmw16, u16); check_rmw!(rmw32, u32); check_rmw!(rmw64, u64);
    let signed = AtomicI8::new(-50);
    assert_eq!(unsafe { min8(&signed, 20) }, -50); assert_eq!(signed.load(Ordering::Relaxed), -50);
    assert_eq!(unsafe { min8(&signed, -90) }, -50); assert_eq!(signed.load(Ordering::Relaxed), -90);
    let cas = AtomicU32::new(3);
    assert!(!unsafe { cas32(&cas, 2, 7) }); assert_eq!(cas.load(Ordering::Relaxed), 3);
    assert!(unsafe { cas32(&cas, 3, 7) }); assert_eq!(cas.load(Ordering::Relaxed), 7);
    let mut bytes = [0u8; 4]; let base = bytes.as_mut_ptr(); let pointer = AtomicPtr::new(base);
    assert_eq!(unsafe { ptr_add(&pointer, 2) }, base);
    assert_eq!(pointer.load(Ordering::Relaxed), base.wrapping_add(2));
    assert!(!unsafe { ptr_cas(&pointer, base, base.wrapping_add(1)) });
    assert!(unsafe { ptr_cas(&pointer, base.wrapping_add(2), base) });
    // 真并发竞争迫使重试，校验返回旧值的总和与最终计数。
    let counter = AtomicU32::new(0);
    let sum = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4).map(|_| scope.spawn(|| {
            (0..10000).map(|_| unsafe { rmw32(counter.as_ptr(), 1) } as u64).sum::<u64>()
        })).collect();
        workers.into_iter().map(|w| w.join().unwrap()).sum::<u64>()
    });
    assert_eq!(counter.load(Ordering::Relaxed), 40000); assert_eq!(sum, 39999 * 40000 / 2);
    unsafe { barriers(); }
    let payload = Payload(UnsafeCell::new(0)); let flag = AtomicU32::new(0);
    std::thread::scope(|scope| {
        scope.spawn(|| for n in 1..=20000 {
            while unsafe { read32(&flag) } != 0 { std::hint::spin_loop(); }
            unsafe { payload.ptr().write(n); write32(&flag, 1); }
        });
        for n in 1..=20000 {
            while unsafe { read32(&flag) } == 0 { std::hint::spin_loop(); }
            assert_eq!(unsafe { payload.ptr().read() }, n); unsafe { write32(&flag, 0); }
        }
    });
    // Store-buffering litmus: two seq_cst stores followed by opposite loads cannot both read 0.
    let a = AtomicU32::new(0); let b = AtomicU32::new(0); let result = AtomicU32::new(0); let barrier = Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| for _ in 0..10000 {
            barrier.wait(); result.store(unsafe { seq_pair(&a, &b) }, Ordering::Relaxed); barrier.wait();
        });
        for _ in 0..10000 {
            a.store(0, Ordering::Relaxed); b.store(0, Ordering::Relaxed); barrier.wait();
            let right = unsafe { seq_pair(&b, &a) }; barrier.wait();
            assert_ne!((result.load(Ordering::Relaxed), right), (0, 0));
        }
    });
}
"#;

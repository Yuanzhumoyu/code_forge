//! 独立 LLVM 驱动并发调用 Forge TLS：验证索引唯一、线程隔离、fiber 身份和退出回收。
#![cfg(all(windows, target_arch = "x86_64"))]
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "tls_runtime/failures.rs"]
mod failures;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}
fn checked(command: &mut Command) {
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{command:?}: {}\n{}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn tls_concurrency_fibers_and_reclamation_at_o0_and_o2() {
    for opt in [0, 2] {
        let dir = root().join(format!("target/tls-runtime/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let driver = dir.join("driver.rs");
        std::fs::write(&driver, DRIVER).unwrap();
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .args([
                    "--edition=2024",
                    "--crate-type=rlib",
                    "-C",
                    "panic=abort",
                    "-C",
                    "opt-level=1",
                    "-C",
                    "target-feature=+crt-static",
                ])
                .arg(&driver)
                .arg("-o")
                .arg(dir.join("libdriver.rlib")),
        );
        let library = dir.join("library.rs");
        std::fs::write(&library, LIBRARY).unwrap();
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .arg(format!(
                    "-Zcodegen-backend={}",
                    root().join("target/debug/forge_rustc.dll").display()
                ))
                .args([
                    "--edition=2024",
                    "--crate-type=bin",
                    "-C",
                    "panic=abort",
                    "-C",
                    "save-temps=yes",
                    "-C",
                    "link-args=/ENTRY:mainCRTStartup /SUBSYSTEM:CONSOLE /DEFAULTLIB:kernel32.lib /DEFAULTLIB:libucrt.lib /DEFAULTLIB:libvcruntime.lib",
                    "-C", "target-feature=+crt-static",
                    "-C",
                    &format!("opt-level={opt}"),
                ])
                .args(["--extern", &format!("driver={}", dir.join("libdriver.rlib").display())])
                .arg(&library)
                .arg("-o")
                .arg(dir.join("library.exe")),
        );
        checked(&mut Command::new(dir.join("library.exe")));
    }
}

const LIBRARY: &str = r#"
#![feature(thread_local)]
#![no_main]
unsafe extern "system" { fn ExitProcess(code: u32) -> !; }
#[unsafe(no_mangle)] pub extern "C" fn mainCRTStartup() -> ! { driver::run(); unsafe { ExitProcess(0) } }
#[repr(C, align(65536))]
struct Value([u8; 13]);
#[thread_local] static mut VALUE: Value = Value([17; 13]);
#[thread_local] static mut COUNT: u32 = 9;
#[repr(align(64))] struct Empty;
#[thread_local] static EMPTY: Empty = Empty;
static TARGET: u32 = 73;
#[thread_local] static POINTER: &u32 = &TARGET;
#[unsafe(no_mangle)] pub extern "C" fn tls_value() -> *mut u8 { core::ptr::addr_of_mut!(VALUE).cast() }
#[unsafe(no_mangle)] pub extern "C" fn tls_count() -> *mut u32 { core::ptr::addr_of_mut!(COUNT) }
#[unsafe(no_mangle)] pub extern "C" fn tls_empty() -> *const u8 { (&EMPTY as *const Empty).cast() }
#[unsafe(no_mangle)] pub extern "C" fn tls_pointer() -> *const *const u32 { core::ptr::addr_of!(POINTER).cast() }
"#;

const DRIVER: &str = r#"
use std::sync::{Arc, Barrier};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
unsafe extern "C" { fn tls_value() -> *mut u8; fn tls_count() -> *mut u32; fn tls_empty() -> *const u8; fn tls_pointer() -> *const *const u32; }
unsafe extern "system" {
    fn VirtualQuery(p: *const u8, info: *mut MemoryInfo, size: usize) -> usize;
    fn ConvertThreadToFiber(p: *mut u8) -> *mut u8;
    fn ConvertFiberToThread() -> i32;
    fn CreateFiber(size: usize, callback: unsafe extern "system" fn(*mut u8), p: *mut u8) -> *mut u8;
    fn SwitchToFiber(fiber: *mut u8);
    fn DeleteFiber(fiber: *mut u8);
    fn GetProcessHandleCount(process: *mut u8, count: *mut u32) -> i32;
    fn GetCurrentProcess() -> *mut u8;
}
// 通过强符号包装 OS TlsAlloc，实际并发路径必须只调用一次，不能靠最终值碰巧一致通过。
// DLL import 的不同名字避免包装器递归调用自己。
#[link(name="kernel32")] unsafe extern "system" {
    #[link_name="GetProcAddress"] fn proc_address(module: *mut u8, name: *const u8) -> *mut u8;
    fn GetModuleHandleA(name: *const u8) -> *mut u8;
}
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
#[unsafe(no_mangle)] unsafe extern "system" fn TlsAlloc() -> u32 { unsafe {
    ALLOCATIONS.fetch_add(1, Ordering::SeqCst);
    let module = GetModuleHandleA(c"kernel32.dll".as_ptr().cast());
    let address = proc_address(module, c"TlsAlloc".as_ptr().cast());
    let call: unsafe extern "system" fn() -> u32 = core::mem::transmute(address);
    call()
} }
#[repr(C)] #[derive(Default)] struct MemoryInfo {
    base: *mut u8, allocation_base: *mut u8, allocation_protect: u32, partition: u16,
    region_size: usize, state: u32, protection: u32, kind: u32,
}
fn allocated(p: usize) -> bool { unsafe {
    let mut info = MemoryInfo::default();
    assert_ne!(VirtualQuery(p as *const u8, &mut info, core::mem::size_of::<MemoryInfo>()), 0);
    info.state != 0x10000
} }
fn wait_released(addresses: &[usize]) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while addresses.iter().any(|p| allocated(*p)) {
        assert!(Instant::now() < deadline, "TLS payload was not reclaimed after thread exit");
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[repr(C)] struct FiberContext { main: *mut u8, value: *mut u8, count: *mut u32 }
unsafe extern "system" fn fiber(context: *mut u8) { unsafe {
    let context = &*(context as *const FiberContext);
    assert_eq!(tls_value(), context.value);
    assert_eq!(tls_count(), context.count);
    *context.count = 1234;
    SwitchToFiber(context.main);
    std::process::abort();
} }
fn handles() -> u32 { unsafe {
    let mut count = 0; assert_ne!(GetProcessHandleCount(GetCurrentProcess(), &mut count), 0); count
} }
fn batch() -> Vec<usize> {
    let barrier = Arc::new(Barrier::new(17));
    let mut workers = Vec::new();
    for n in 0..16 {
        let barrier = barrier.clone();
        workers.push(std::thread::spawn(move || unsafe {
            barrier.wait();
            let p = tls_value(); let count = tls_count(); let empty = tls_empty();
            let pointer = tls_pointer();
            assert_eq!(**pointer, 73, "TLS template must retain static pointer relocations");
            assert!(!p.is_null() && p as usize % 65536 == 0);
            assert!(!empty.is_null() && empty as usize % 64 == 0);
            assert_eq!(*count, 9);
            for i in 0..13 { assert_eq!(*p.add(i), 17); *p.add(i) = n + 21; }
            *count = n as u32;
            barrier.wait();
            for _ in 0..64 {
                assert_eq!(tls_value(), p); assert_eq!(tls_empty(), empty);
                assert_eq!(*tls_count(), n as u32);
                for i in 0..13 { assert_eq!(*p.add(i), n + 21); }
            }
            vec![p as usize, count as usize, empty as usize, pointer as usize]
        }));
    }
    barrier.wait(); barrier.wait();
    let addresses: Vec<_> = workers.into_iter().flat_map(|w| w.join().unwrap()).collect();
    let mut sorted = addresses.clone(); sorted.sort_unstable(); sorted.dedup();
    assert_eq!(sorted.len(), addresses.len(), "live threads must own distinct payloads");
    addresses
}
pub fn run() { unsafe {
    wait_released(&batch());
    assert_eq!(ALLOCATIONS.load(Ordering::SeqCst), 1, "runtime must allocate one TLS index for all statics/threads");
    let baseline = handles();
    for _ in 0..4 { wait_released(&batch()); }
    let deadline = Instant::now() + Duration::from_secs(10);
    while handles() > baseline + 4 {
        assert!(Instant::now() < deadline, "thread or wait handles leaked");
        std::thread::sleep(Duration::from_millis(10));
    }
    let addresses = std::thread::spawn(|| {
        let p = tls_value(); let count = tls_count(); let empty = tls_empty();
        let main = ConvertThreadToFiber(core::ptr::null_mut()); assert!(!main.is_null());
        let mut context = FiberContext { main, value: p, count };
        let other = CreateFiber(0, fiber, (&mut context as *mut FiberContext).cast());
        assert!(!other.is_null()); SwitchToFiber(other); DeleteFiber(other);
        assert_eq!(tls_value(), p); assert_eq!(*count, 1234);
        assert_ne!(ConvertFiberToThread(), 0);
        vec![p as usize, count as usize, empty as usize]
    }).join().unwrap();
    wait_released(&addresses);
} }
"#;

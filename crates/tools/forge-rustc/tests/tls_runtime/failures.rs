//! LLVM 驱动在 OS 边界注入失败；观察调用顺序、释放基址与回调所有权转移。
use super::{checked, root};
use std::process::Command;

#[test]
fn tls_failure_paths_and_cleanup_at_o0_and_o2() {
    for opt in [0, 2] {
        let dir = root().join(format!("target/tls-runtime/failures-o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let seed = dir.join("seed.rs");
        std::fs::write(
            &seed,
            r#"
#![no_std]
#![no_main]
#[panic_handler] fn panic(_: &core::panic::PanicInfo) -> ! { loop {} }
#[unsafe(no_mangle)] pub extern "C" fn mainCRTStartup() -> i32 { 0 }
"#,
        )
        .unwrap();
        let link = "link-args=/ENTRY:mainCRTStartup /SUBSYSTEM:CONSOLE /DEFAULTLIB:kernel32.lib /DEFAULTLIB:vcruntime.lib";
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .arg(format!(
                    "-Zcodegen-backend={}",
                    root().join("target/debug/forge_rustc.dll").display()
                ))
                .args([
                    "--edition=2024",
                    "-C",
                    "panic=abort",
                    "-C",
                    "save-temps=yes",
                    "-C",
                    &format!("opt-level={opt}"),
                    "-C",
                    link,
                ])
                .arg(seed)
                .arg("-o")
                .arg(dir.join("seed.exe")),
        );
        let driver = dir.join("driver.rs");
        std::fs::write(&driver, DRIVER).unwrap();
        let exe = dir.join("driver.exe");
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .args([
                    "--edition=2024",
                    "-C",
                    "panic=abort",
                    "-C",
                    "opt-level=1",
                    "-C",
                    link,
                ])
                .args([
                    "-C",
                    &format!("link-arg={}", dir.join("forge_link_runtime.o").display()),
                ])
                .arg(driver)
                .arg("-o")
                .arg(&exe),
        );
        for case in 0..=12 {
            let out = Command::new(&exe)
                .env("FORGE_TLS_FAILURE_CASE", case.to_string())
                .output()
                .unwrap();
            assert_eq!(
                out.status.code(),
                Some(42),
                "O{opt} case {case}: {}",
                out.status
            );
        }
    }
}

const DRIVER: &str = r#"
#![no_std]
#![no_main]
#[panic_handler] fn panic(_: &core::panic::PanicInfo) -> ! { die(100) }
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut u8;
    fn TerminateProcess(process: *mut u8, code: u32) -> i32;
    fn GetEnvironmentVariableA(name: *const u8, value: *mut u8, size: u32) -> u32;
}
unsafe extern "C" {
    fn __forge_tls_addr(template: *const u8, size: usize, align: usize) -> *mut u8;
    fn __forge_tls_cleanup(state: *mut u8, timeout: u8);
}
fn die(code: u32) -> ! { unsafe { TerminateProcess(GetCurrentProcess(), code); } loop {} }
fn check(ok: bool) { if !ok { die(101); } }
static mut CASE: u32 = 0;
static mut EVENTS: [u32; 64] = [0; 64];
static mut COUNT: usize = 0;
static mut ALLOCS: usize = 0;
static mut LIVE: u32 = 0;
static mut STATE: *mut u8 = core::ptr::null_mut();
static mut INITIALIZED: bool = false;
#[repr(align(64))] struct Blocks([[u8; 1024]; 8]);
static mut BLOCKS: Blocks = Blocks([[0; 1024]; 8]);
fn event(n: u32) { unsafe { EVENTS[COUNT] = n; COUNT += 1; } }
#[unsafe(no_mangle)] unsafe extern "system" fn InitOnceBeginInitialize(_: *mut u8, flags: u32, pending: *mut u32, context: *mut u8) -> i32 { unsafe {
    event(1); check(flags == 0 && context.is_null()); *pending = u32::from(!INITIALIZED); i32::from(CASE != 1)
} }
#[unsafe(no_mangle)] unsafe extern "system" fn GetModuleHandleExW(flags: u32, callback: *mut u8, module: *mut *mut u8) -> i32 { unsafe {
    event(2); check(flags == 5 && !callback.is_null()); *module = 1usize as *mut u8; i32::from(CASE != 2)
} }
#[unsafe(no_mangle)] unsafe extern "system" fn TlsAlloc() -> u32 { unsafe { event(3); if CASE == 3 { u32::MAX } else { 19 } } }
#[unsafe(no_mangle)] unsafe extern "system" fn InitOnceComplete(_: *mut u8, flags: u32, context: *mut u8) -> i32 { unsafe {
    event(4); check(context.is_null()); check(flags == if CASE == 2 || CASE == 3 { 4 } else { 0 }); INITIALIZED = true; i32::from(CASE != 4)
} }
#[unsafe(no_mangle)] unsafe extern "system" fn TlsGetValue(index: u32) -> *mut u8 { unsafe { event(5); check(index == 19); STATE } }
#[unsafe(no_mangle)] unsafe extern "system" fn GetLastError() -> u32 { unsafe { event(6); if CASE == 5 { 87 } else { 0 } } }
#[unsafe(no_mangle)] unsafe extern "system" fn VirtualAlloc(p: *mut u8, size: usize, flags: u32, protection: u32) -> *mut u8 { unsafe {
    event(7); check(p.is_null() && size <= 1024 && flags == 0x3000 && protection == 4);
    ALLOCS += 1;
    if (CASE == 6 && ALLOCS == 1) || (CASE == 10 && ALLOCS == 2) || (CASE == 11 && ALLOCS == 3) { return core::ptr::null_mut(); }
    LIVE |= 1 << (ALLOCS - 1); core::ptr::addr_of_mut!(BLOCKS.0).cast::<u8>().add((ALLOCS - 1) * 1024)
} }
#[unsafe(no_mangle)] unsafe extern "system" fn VirtualFree(p: *mut u8, size: usize, flags: u32) -> i32 { unsafe {
    event(13); check(size == 0 && flags == 0x8000);
    let base = core::ptr::addr_of_mut!(BLOCKS.0).cast::<u8>() as usize;
    let offset = p as usize - base; check(offset < 8192 && offset % 1024 == 0);
    let bit = 1 << (offset / 1024); check(LIVE & bit != 0); LIVE &= !bit; 1
} }
#[unsafe(no_mangle)] unsafe extern "system" fn GetCurrentThreadId() -> u32 { 123 }
#[unsafe(no_mangle)] unsafe extern "system" fn OpenThread(access: u32, inherit: i32, id: u32) -> *mut u8 { unsafe {
    event(8); check(access == 0x100000 && inherit == 0 && id == 123); if CASE == 7 { core::ptr::null_mut() } else { 31usize as *mut u8 }
} }
#[unsafe(no_mangle)] unsafe extern "system" fn RegisterWaitForSingleObject(out: *mut *mut u8, thread: *mut u8, callback: *mut u8, state: *mut u8, timeout: u32, flags: u32) -> i32 { unsafe {
    event(9); check(thread as usize == 31 && !callback.is_null() && !state.is_null() && timeout == u32::MAX && flags == 8);
    *out = 41usize as *mut u8; i32::from(CASE != 8)
} }
#[unsafe(no_mangle)] unsafe extern "system" fn TlsSetValue(index: u32, state: *mut u8) -> i32 { unsafe {
    event(10); check(index == 19 && !state.is_null()); STATE = state; i32::from(CASE != 9 && CASE != 12)
} }
#[unsafe(no_mangle)] unsafe extern "system" fn UnregisterWaitEx(wait: *mut u8, completion: *mut u8) -> i32 { unsafe {
    event(11); check(wait as usize == 41);
    check(completion as usize == if CASE == 0 { 0 } else { usize::MAX });
    // 回调中返回 ERROR_IO_PENDING 也不能阻止释放已退出线程的状态。
    i32::from(CASE != 12 && CASE != 0)
} }
#[unsafe(no_mangle)] unsafe extern "system" fn CloseHandle(thread: *mut u8) -> i32 { event(12); check(thread as usize == 31); 1 }
#[unsafe(no_mangle)] unsafe extern "system" fn ExitProcess(code: u32) -> ! { unsafe {
    let expected: &[u32] = match CASE {
        1 => &[1], 2 => &[1,2,4], 3 => &[1,2,3,4], 4 => &[1,2,3,4],
        5 => &[1,2,3,4,5,6], 6 => &[1,2,3,4,5,6,7],
        7 => &[1,2,3,4,5,6,7,8,13], 8 => &[1,2,3,4,5,6,7,8,9,12,13],
        9 => &[1,2,3,4,5,6,7,8,9,10,11,12,13],
        10 => &[1,2,3,4,5,6,7,8,9,10,7],
        11 => &[1,2,3,4,5,6,7,8,9,10,7,7,13],
        12 => &[1,2,3,4,5,6,7,8,9,10,11], _ => die(102),
    };
    check(code == 3 && COUNT == expected.len());
    for i in 0..COUNT { check(EVENTS[i] == expected[i]); }
    // 进程终止路径只保留已交给回调的状态；注销失败时不得提前释放它。
    check(LIVE == if CASE >= 10 { 1 } else { 0 }); die(42)
} }
#[unsafe(no_mangle)] pub extern "C" fn mainCRTStartup() -> ! { unsafe {
    let mut buf = [0u8; 4]; let count = GetEnvironmentVariableA(c"FORGE_TLS_FAILURE_CASE".as_ptr().cast(), buf.as_mut_ptr(), 4);
    for i in 0..count as usize { CASE = CASE * 10 + u32::from(buf[i] - b'0'); }
    let template = [17u8; 13]; let second = [29u8; 3];
    let p = __forge_tls_addr(template.as_ptr(), 13, 64);
    check(CASE == 0 && !p.is_null() && p as usize % 64 == 0);
    for i in 0..13 { check(*p.add(i) == 17); }
    *p = 99; check(__forge_tls_addr(template.as_ptr(), 13, 64) == p && *p == 99);
    let q = __forge_tls_addr(second.as_ptr(), 3, 8); check(*q == 29 && ALLOCS == 5);
    COUNT = 0; __forge_tls_cleanup(STATE, 0);
    check(LIVE == 0 && COUNT == 7);
    for i in 0..7 { check(EVENTS[i] == [13,13,13,13,11,12,13][i]); }
    die(42)
} }
"#;

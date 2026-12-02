//! 用独立 LLVM 调用者验证 Forge 生成的堆运行时，覆盖真实 Windows 分配与可观察的 OS 边界。
#![cfg(all(windows, target_arch = "x86_64"))]

use std::path::{Path, PathBuf};
use std::process::Command;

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
fn heap_contract_at_o0_and_o2() {
    let root = root();
    let backend = root.join("target/debug/forge_rustc.dll");
    assert!(backend.is_file(), "先构建 forge-rustc 后端");
    for opt in [0, 2] {
        let dir = root.join(format!("target/heap-runtime/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let seed = dir.join("seed.rs");
        std::fs::write(&seed, format!("{PRELUDE}\n#[unsafe(no_mangle)] pub extern \"C\" fn mainCRTStartup() -> ! {{ unsafe {{ ExitProcess(42) }} }}")).unwrap();
        // 经真实最终链接构建并保留运行时，测试不复制生产 IR，也不使用测试专属构建入口。
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .arg(format!("-Zcodegen-backend={}", backend.display()))
                .args([
                    "--edition=2024",
                    "-C",
                    "panic=abort",
                    "-C",
                    "save-temps=yes",
                ])
                .args(["-C", &format!("opt-level={opt}"), "-C", LINK_ARGS])
                .arg(&seed)
                .arg("-o")
                .arg(dir.join("seed.exe")),
        );
        for (name, body) in [("windows", WINDOWS), ("observed", OBSERVED)] {
            let source = dir.join(format!("{name}.rs"));
            std::fs::write(&source, format!("{PRELUDE}\n{body}")).unwrap();
            let exe = dir.join(format!("{name}.exe"));
            // LLVM 编译调用方，避免调用方与运行时相同的 lowering 缺陷互相抵消。
            checked(
                Command::new("rustc")
                    .current_dir(&dir)
                    .args(["--edition=2024", "-C", "panic=abort", "-C", "opt-level=0"])
                    .args([
                        "-C",
                        LINK_ARGS,
                        "-C",
                        &format!("link-arg={}", dir.join("forge_link_runtime.o").display()),
                    ])
                    .arg(&source)
                    .arg("-o")
                    .arg(&exe),
            );
            let out = Command::new(&exe).output().unwrap();
            assert_eq!(
                out.status.code(),
                Some(42),
                "{name} / O{opt}: {}",
                out.status
            );
        }
    }
}

const LINK_ARGS: &str = "link-args=/ENTRY:mainCRTStartup /SUBSYSTEM:CONSOLE /DEFAULTLIB:kernel32.lib /DEFAULTLIB:vcruntime.lib";

const PRELUDE: &str = r#"
#![no_std]
#![no_main]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { unsafe { ExitProcess(101) } }
unsafe extern "system" { fn ExitProcess(code: u32) -> !; }
unsafe extern "C" {
    fn __rust_alloc(size: usize, align: usize) -> *mut u8;
    fn __rust_alloc_zeroed(size: usize, align: usize) -> *mut u8;
    fn __rust_realloc(p: *mut u8, old: usize, align: usize, new: usize) -> *mut u8;
    fn __rust_dealloc(p: *mut u8, size: usize, align: usize);
}
fn check(ok: bool, code: u32) { if !ok { unsafe { ExitProcess(code) } } }
"#;

const WINDOWS: &str = r#"
#[repr(C)]
#[derive(Default)]
struct MemoryInfo {
    base: *mut u8, allocation_base: *mut u8, allocation_protect: u32,
    partition_id: u16, region_size: usize, state: u32, protect: u32, kind: u32,
}
unsafe extern "system" {
    fn VirtualQuery(p: *const u8, info: *mut MemoryInfo, size: usize) -> usize;
}
unsafe fn query(p: *const u8) -> MemoryInfo { unsafe {
    let mut info = MemoryInfo::default();
    check(VirtualQuery(p, &mut info, core::mem::size_of::<MemoryInfo>()) != 0, 2);
    info
} }
#[unsafe(no_mangle)]
pub extern "C" fn mainCRTStartup() -> ! { unsafe {
    for align in [1usize, 2, 8, 4096, 65536, 1048576] {
        for size in [1usize, 13, 4097] {
            let p = __rust_alloc_zeroed(size, align);
            check(!p.is_null() && p as usize % align == 0, 3);
            let info = query(p);
            check(info.state == 0x1000 && !info.allocation_base.is_null(), 4);
            for i in 0..size { check(p.add(i).read_volatile() == 0, 5); p.add(i).write_volatile(0xA7); }
            __rust_dealloc(p, size, align);
            // MEM_RELEASE 必须释放 OS 保留区基址；只检查函数返回无法发现释放用户地址的泄漏。
            check(query(info.allocation_base).state == 0x10000, 6);
        }
    }
    for (size, align) in [(0, 8), (13, 0), (13, 3), (13, 1usize << 63),
                          (usize::MAX, 8), (isize::MAX as usize, 8)] {
        check(__rust_alloc(size, align).is_null(), 7);
        check(__rust_alloc_zeroed(size, align).is_null(), 8);
    }
    __rust_dealloc(core::ptr::null_mut(), 0, 0);
    let p = __rust_alloc(13, 65536);
    check(!p.is_null(), 9);
    for i in 0..13 { p.add(i).write_volatile((i + 17) as u8); }
    // 2^62 小于尺寸运算上界，却超出 Windows x64 用户地址空间，验证真实 OS 失败返回。
    for new in [0usize, usize::MAX, 1usize << 62] {
        check(__rust_realloc(p, 13, 65536, new).is_null(), 10);
        check(query(p).state == 0x1000, 11);
        for i in 0..13 { check(p.add(i).read_volatile() == (i + 17) as u8, 12); }
    }
    let q = __rust_realloc(p, 13, 65536, 29);
    check(!q.is_null() && q as usize % 65536 == 0, 13);
    for i in 0..13 { check(q.add(i).read_volatile() == (i + 17) as u8, 14); }
    let r = __rust_realloc(q, 29, 65536, 9);
    check(!r.is_null() && r as usize % 65536 == 0, 15);
    for i in 0..9 { check(r.add(i).read_volatile() == (i + 17) as u8, 16); }
    __rust_dealloc(r, 9, 65536);
    ExitProcess(42)
} }
"#;

const OBSERVED: &str = r#"
// OS 边界替身仍把整块 backing storage 交给运行时；payload 之外的字节可由观察者合法检查。
// 这能揭示页面 slack 掩盖的复制越界，以及失败路径中的提前释放。
#[repr(align(4096))]
struct Storage([u8; 4096]);
static mut A: Storage = Storage([0; 4096]);
static mut B: Storage = Storage([0; 4096]);
static mut CALLS: usize = 0;
static mut FREES: usize = 0;
static mut FAIL: bool = false;
static mut EXPECT_BASE: *mut u8 = core::ptr::null_mut();
static mut LAST_BASE: *mut u8 = core::ptr::null_mut();
static mut LAST_SIZE: usize = 0;
#[unsafe(no_mangle)]
pub unsafe extern "system" fn VirtualAlloc(p: *mut u8, size: usize, flags: u32, protect: u32) -> *mut u8 { unsafe {
    check(p.is_null() && flags == 0x3000 && protect == 4 && size <= 4096, 20);
    CALLS += 1;
    if FAIL { return core::ptr::null_mut(); }
    let base = if CALLS % 2 == 1 { core::ptr::addr_of_mut!(A.0).cast::<u8>() }
               else { core::ptr::addr_of_mut!(B.0).cast::<u8>() };
    for i in 0..4096 { base.add(i).write_volatile(0); }
    LAST_BASE = base; LAST_SIZE = size;
    base
} }
#[unsafe(no_mangle)]
pub unsafe extern "system" fn VirtualFree(p: *mut u8, size: usize, flags: u32) -> i32 { unsafe {
    check(p == EXPECT_BASE && size == 0 && flags == 0x8000 && !FAIL, 21);
    FREES += 1;
    // 提前释放会污染随后复制的数据，只有完成复制后才能转移旧块所有权。
    for i in 0..4096 { p.add(i).write_volatile(0xDD); }
    1
} }
#[unsafe(no_mangle)]
pub extern "C" fn mainCRTStartup() -> ! { unsafe {
    let p = __rust_alloc(13, 8);
    check(!p.is_null(), 22);
    let first = LAST_BASE;
    for i in 0..13 { p.add(i).write_volatile((i + 17) as u8); }
    // 原块尾后的 backing 字节非零；若 grow 多读尾字节，将污染新 payload 的零区。
    for i in 13..20 { p.add(i).write_volatile(0xE7); }
    FAIL = true;
    check(__rust_realloc(p, 13, 8, 29).is_null(), 23);
    check(CALLS == 2 && FREES == 0, 24);
    for i in 0..20 { check(p.add(i).read_volatile() == if i < 13 { (i + 17) as u8 } else { 0xE7 }, 25); }
    FAIL = false;
    // 失败调用也计数；下面选 B，保证成功的新旧分配不重叠。
    CALLS = 1; EXPECT_BASE = first;
    let q = __rust_realloc(p, 13, 8, 29);
    check(!q.is_null() && FREES == 1, 26);
    for i in 0..29 { check(q.add(i).read_volatile() == if i < 13 { (i + 17) as u8 } else { 0 }, 27); }
    EXPECT_BASE = LAST_BASE;
    let r = __rust_realloc(q, 29, 8, 9);
    check(!r.is_null() && FREES == 2, 28);
    for i in 0..9 { check(r.add(i).read_volatile() == (i + 17) as u8, 29); }
    // shrink 只许写新长度，尾后直到本次 OS 分配末尾都必须保留零值。
    let end = LAST_BASE.add(LAST_SIZE);
    let mut tail = r.add(9);
    while tail < end { check(tail.read_volatile() == 0, 30); tail = tail.add(1); }
    EXPECT_BASE = LAST_BASE;
    __rust_dealloc(r, 9, 8);
    __rust_dealloc(core::ptr::null_mut(), 0, 0);
    check(FREES == 3 && CALLS == 3, 31);
    ExitProcess(42)
} }
"#;

//! 独立 LLVM 调用者检验最终链接对象里的 C 内存函数。
//! 此处执行 Windows x64；非 64 位数据模型由生产 IR 语义测试覆盖，不能混称原生支持。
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
fn memory_contract_with_independent_caller_and_guard_pages() {
    let root = root();
    let backend = root.join("target/debug/forge_rustc.dll");
    assert!(backend.is_file(), "先构建 forge-rustc 后端");
    for opt in [0, 2] {
        let dir = root.join(format!("target/memory-runtime/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let seed = dir.join("seed.rs");
        std::fs::write(&seed, format!("{PRELUDE}\n#[unsafe(no_mangle)] pub extern \"C\" fn mainCRTStartup() -> ! {{ unsafe {{ ExitProcess(42) }} }}")).unwrap();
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
        let source = dir.join("driver.rs");
        std::fs::write(&source, format!("{PRELUDE}\n{DRIVER}")).unwrap();
        let exe = dir.join("driver.exe");
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .args(["--edition=2024", "-C", "panic=abort", "-C", "opt-level=2"])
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
        let status = Command::new(&exe).status().unwrap();
        assert_eq!(status.code(), Some(42), "memory runtime O{opt}: {status}");
    }
}

const LINK_ARGS: &str = "link-args=/ENTRY:mainCRTStartup /SUBSYSTEM:CONSOLE /DEFAULTLIB:kernel32.lib /DEFAULTLIB:vcruntime.lib";
const PRELUDE: &str = r#"
#![no_std]
#![no_main]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { unsafe { ExitProcess(101) } }
unsafe extern "system" { fn ExitProcess(code: u32) -> !; }
fn check(ok: bool, code: u32) { if !ok { unsafe { ExitProcess(code) } } }
"#;

const DRIVER: &str = r#"
unsafe extern "C" {
    fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8;
    fn memmove(dst: *mut u8, src: *const u8, n: usize) -> *mut u8;
    fn memset(dst: *mut u8, c: i32, n: usize) -> *mut u8;
    fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32;
    fn strlen(s: *const u8) -> usize;
}
unsafe extern "system" {
    fn VirtualAlloc(p: *mut u8, n: usize, flags: u32, protect: u32) -> *mut u8;
    fn VirtualFree(p: *mut u8, n: usize, flags: u32) -> i32;
    fn VirtualProtect(p: *mut u8, n: usize, protect: u32, old: *mut u32) -> i32;
}
unsafe fn guarded() -> *mut u8 { unsafe {
    let p = VirtualAlloc(core::ptr::null_mut(), 8192, 0x3000, 4);
    check(!p.is_null(), 2);
    let mut old = 0;
    check(VirtualProtect(p.add(4096), 4096, 1, &mut old) != 0, 3);
    p
} }
#[unsafe(no_mangle)]
pub extern "C" fn mainCRTStartup() -> ! { unsafe {
    // opaque 函数指针阻止 LLVM 将调用替换为 intrinsic 或内联实现；
    // 参考数据用 volatile 字节操作建立，不能再次调用被测函数计算期望值。
    let copy = core::hint::black_box(memcpy as unsafe extern "C" fn(*mut u8, *const u8, usize) -> *mut u8);
    let mov = core::hint::black_box(memmove as unsafe extern "C" fn(*mut u8, *const u8, usize) -> *mut u8);
    let set = core::hint::black_box(memset as unsafe extern "C" fn(*mut u8, i32, usize) -> *mut u8);
    let cmp = core::hint::black_box(memcmp as unsafe extern "C" fn(*const u8, *const u8, usize) -> i32);
    let len = core::hint::black_box(strlen as unsafe extern "C" fn(*const u8) -> usize);
    let a = guarded();
    let b = guarded();
    for n in [0usize, 1, 7, 31, 255, 1023] {
        let src = a.add(4096 - n);
        let dst = b.add(4096 - n);
        for i in 0..n { src.add(i).write_volatile((i * 37 + 11) as u8); dst.add(i).write_volatile(0); }
        dst.sub(1).write_volatile(0xA7);
        check(copy(dst, src, n) == dst, 4);
        for i in 0..n { check(dst.add(i).read_volatile() == (i * 37 + 11) as u8, 5); }
        check(dst.sub(1).read_volatile() == 0xA7, 6);
        check(cmp(dst, src, n) == 0, 7);
        for c in [0i32, -1, 0x180] {
            check(set(dst, c, n) == dst, 8);
            for i in 0..n { check(dst.add(i).read_volatile() == c as u8, 9); }
            check(dst.sub(1).read_volatile() == 0xA7, 10);
        }
        check(mov(dst, src, n) == dst, 11);
        for i in 0..n { check(dst.add(i).read_volatile() == (i * 37 + 11) as u8, 12); }
    }
    for offset in [0usize, 1, 7, 15, 16, 17, 31] {
        for n in [0usize, 1, 7, 31, 255] {
            for i in 0..320 { a.add(i).write_volatile((i * 37 + 11) as u8); }
            check(mov(a.add(offset), a.add(16), n) == a.add(offset), 13);
            for i in 0..320 {
                let original = if i >= offset && i < offset + n { 16 + i - offset } else { i };
                check(a.add(i).read_volatile() == (original * 37 + 11) as u8, 14);
            }
        }
    }
    let tail_a = a.add(4095);
    let tail_b = b.add(4095);
    // 第一个不同字节之后就是不可访问页，验证提前返回和 unsigned char 比较。
    tail_a.write_volatile(255); tail_b.write_volatile(0);
    check(cmp(tail_a, tail_b, 1) > 0, 15);
    check(cmp(tail_b, tail_a, 1) < 0, 16);
    tail_a.write_volatile(0);
    check(len(tail_a) == 0, 17);
    for n in [1usize, 7, 255, 1023] {
        let start = tail_a.sub(n);
        for i in 0..n { start.add(i).write_volatile(128 + (i % 127) as u8); }
        check(len(start) == n, 18);
    }
    check(VirtualFree(a, 0, 0x8000) != 0 && VirtualFree(b, 0, 0x8000) != 0, 19);
    ExitProcess(42)
} }
"#;

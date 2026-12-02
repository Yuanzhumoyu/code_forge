//! LLVM 驱动校验 Forge volatile 的值、投影和保护页边界；窄目标另由 IR 执行矩阵覆盖。
#![cfg(all(windows, target_arch = "x86_64"))]
use std::path::Path;
use std::process::Command;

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
fn volatile_accesses_preserve_values_and_object_extent_at_o0_and_o2() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    for opt in [0, 2] {
        let dir = root.join(format!("target/volatile-access/o{opt}"));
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
#![feature(core_intrinsics)]
use core::ptr::{read_volatile, write_volatile};
macro_rules! access { ($name:ident, $ty:ty) => {
    #[unsafe(no_mangle)] pub unsafe extern "C" fn $name(p: *mut $ty, v: $ty) -> $ty { unsafe {
        write_volatile(p, v); read_volatile(p)
    } }
}; }
access!(access8, u8); access!(access16, u16); access!(access32, u32); access!(access64, u64);
access!(access_size, usize); access!(access_bool, bool); access!(access_ptr, *mut u8);
access!(access_f32, f32); access!(access_f64, f64);
#[unsafe(no_mangle)] pub unsafe extern "C" fn wide(src: *const u128, dst: *mut u128) { unsafe {
    let v = read_volatile(src); write_volatile(dst, v);
} }
#[unsafe(no_mangle)] pub unsafe extern "C" fn odd(src: *const [u8; 17], dst: *mut [u8; 17]) { unsafe {
    let v = read_volatile(src); write_volatile(dst, v);
} }
#[repr(C)] pub struct Pair { pub a: u16, pub b: u16 }
#[unsafe(no_mangle)] pub unsafe extern "C" fn pair(src: *const Pair, dst: *mut Pair) { unsafe {
    let v = read_volatile(src); write_volatile(dst, v);
} }
#[unsafe(no_mangle)] pub unsafe extern "C" fn fat<'a>(src: *const &'a [u8], dst: *mut &'a [u8]) { unsafe {
    let v = read_volatile(src); write_volatile(dst, v);
} }
#[unsafe(no_mangle)] pub unsafe extern "C" fn unaligned(src: *const u32, dst: *mut u32) { unsafe {
    let v = core::intrinsics::unaligned_volatile_load(src);
    core::intrinsics::unaligned_volatile_store(dst, v);
} }
#[unsafe(no_mangle)] pub unsafe extern "C" fn projected(src: *const u16, dst: *mut Pair) { unsafe {
    (*dst).b = read_volatile(src);
} }
#[unsafe(no_mangle)] pub unsafe extern "C" fn zero(p: *mut ()) { unsafe {
    write_volatile(p, ()); read_volatile(p);
} }
"#;

const DRIVER: &str = r#"
#[repr(C)] struct Pair { a: u16, b: u16 }
unsafe extern "C" {
    fn access8(p: *mut u8, v: u8) -> u8; fn access16(p: *mut u16, v: u16) -> u16;
    fn access32(p: *mut u32, v: u32) -> u32; fn access64(p: *mut u64, v: u64) -> u64;
    fn access_size(p: *mut usize, v: usize) -> usize; fn access_bool(p: *mut bool, v: bool) -> bool;
    fn access_ptr(p: *mut *mut u8, v: *mut u8) -> *mut u8;
    fn access_f32(p: *mut f32, v: f32) -> f32; fn access_f64(p: *mut f64, v: f64) -> f64;
    fn wide(src: *const u128, dst: *mut u128); fn odd(src: *const [u8; 17], dst: *mut [u8; 17]);
    fn pair(src: *const Pair, dst: *mut Pair); fn fat(src: *const &[u8], dst: *mut &[u8]);
    fn unaligned(src: *const u32, dst: *mut u32); fn projected(src: *const u16, dst: *mut Pair);
    fn zero(p: *mut ());
}
#[link(name="kernel32")] unsafe extern "system" {
    fn VirtualAlloc(p: *mut u8, n: usize, flags: u32, protect: u32) -> *mut u8;
    fn VirtualProtect(p: *mut u8, n: usize, protect: u32, old: *mut u32) -> i32;
    fn VirtualFree(p: *mut u8, n: usize, flags: u32) -> i32;
}
fn main() { unsafe {
    // 最后一页不可访问，所有输入/输出紧邻边界，额外读写会使进程失败。
    let page = VirtualAlloc(core::ptr::null_mut(), 8192, 0x3000, 4);
    assert!(!page.is_null()); let mut old = 0;
    assert_ne!(VirtualProtect(page.add(4096), 4096, 1, &mut old), 0);
    macro_rules! check { ($f:ident, $ty:ty, $v:expr) => {{
        let n = core::mem::size_of::<$ty>(); let at = page.add(4096 - n).cast::<$ty>();
        page.add(4096 - n - 1).write(0xab);
        assert_eq!($f(at, $v), $v); assert_eq!(at.read(), $v);
        assert_eq!(page.add(4096 - n - 1).read(), 0xab);
    }}; }
    check!(access8, u8, 0xa3); check!(access16, u16, 0xa123); check!(access32, u32, 0x89abcdef);
    check!(access64, u64, 0xfedcba9876543210); check!(access_size, usize, usize::MAX - 3);
    check!(access_bool, bool, true); check!(access_bool, bool, false);
    check!(access_ptr, *mut u8, page); check!(access_f32, f32, -3.25); check!(access_f64, f64, 9.125);
    let value = (0xfedc_ba98_7654_3210u128 << 64) | 0x1234_5678_9abc_def0u128;
    let at = page.add(4080).cast::<u128>(); wide(&value, at); assert_eq!(at.read(), value);
    let mut saved = 0; wide(at, &mut saved); assert_eq!(saved, value);
    let bytes: [u8; 17] = core::array::from_fn(|i| (i * 13 + 7) as u8);
    let at = page.add(4096 - 17).cast::<[u8; 17]>(); odd(&bytes, at); assert_eq!(at.read(), bytes);
    let mut saved = [0; 17]; odd(at, &mut saved); assert_eq!(saved, bytes);
    let value = Pair { a: 0x12ab, b: 0x89cd }; let at = page.add(4092).cast::<Pair>();
    pair(&value, at); assert_eq!(((*at).a, (*at).b), (value.a, value.b));
    let v = 0x7654; projected(&v, at); assert_eq!(((*at).a, (*at).b), (value.a, v));
    let value: &[u8] = &bytes[3..11]; let mut saved: &[u8] = &[]; fat(&value, &mut saved);
    assert_eq!(saved.as_ptr(), value.as_ptr()); assert_eq!(saved.len(), value.len());
    let input = [0xa5u8, 0x12, 0x34, 0x56, 0x78, 0xa5]; let mut output = [0xccu8; 6];
    unaligned(input.as_ptr().add(1).cast(), output.as_mut_ptr().add(1).cast());
    assert_eq!(output, [0xcc, 0x12, 0x34, 0x56, 0x78, 0xcc]);
    zero(core::ptr::dangling_mut());
    assert_ne!(VirtualFree(page, 0, 0x8000), 0);
} }
"#;

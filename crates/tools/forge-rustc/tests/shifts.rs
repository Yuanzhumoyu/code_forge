//! Rust 旋转、funnel shift 及 wrapping shift 由 LLVM 驱动逐项核对。
//! 宽值用指针交换，u32 计数与目标整数/指针宽度独立。
#![cfg(all(windows, target_arch = "x86_64"))]
use std::path::Path;
use std::process::Command;
fn checked(cmd: &mut Command) {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}: {}\n{}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
#[test]
fn rust_shifts_match_llvm_at_o0_and_o2() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    for opt in [0, 2] {
        let dir = root.join(format!("target/rust-shifts/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("shifts.rs");
        let object = dir.join("shifts.obj");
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
#![feature(core_intrinsics, funnel_shifts)]
macro_rules! shifts { ($name:ident, $ty:ty, $signed:ty) => {
    #[unsafe(no_mangle)] pub unsafe extern "C" fn $name(p: *const $ty, n: u32, dst: *mut $ty) { unsafe {
        let a = p.read(); let b = p.add(1).read();
        dst.write(a.rotate_left(n)); dst.add(1).write(a.rotate_right(n));
        dst.add(2).write(a.wrapping_shl(n)); dst.add(3).write(a.wrapping_shr(n));
        dst.add(4).write((a as $signed).wrapping_shr(n) as $ty);
        let k = n % <$ty>::BITS;
        dst.add(5).write(core::intrinsics::unchecked_funnel_shl(a, b, k));
        dst.add(6).write(core::intrinsics::unchecked_funnel_shr(a, b, k));
    } }
}; }
shifts!(s8,u8,i8); shifts!(s16,u16,i16); shifts!(s32,u32,i32);
shifts!(s64,u64,i64); shifts!(s128,u128,i128); shifts!(ssize,usize,isize);
"#;
const DRIVER: &str = r#"
unsafe extern "C" {
    fn s8(p:*const u8,n:u32,d:*mut u8); fn s16(p:*const u16,n:u32,d:*mut u16);
    fn s32(p:*const u32,n:u32,d:*mut u32); fn s64(p:*const u64,n:u32,d:*mut u64);
    fn s128(p:*const u128,n:u32,d:*mut u128); fn ssize(p:*const usize,n:u32,d:*mut usize);
}
fn main() { unsafe {
    macro_rules! check { ($f:ident,$ty:ty,$signed:ty) => {{
        for a in [0, 1, <$ty>::MAX, 1 << (<$ty>::BITS-1), 0xa35cf0719b2468ed0123456789abcdefu128 as $ty] {
            let b = !a;
            for n in [0,1,7,8,15,16,31,32,63,64,127,128,<$ty>::BITS-1,<$ty>::BITS,<$ty>::BITS+1,u32::MAX] {
                let mut out = [0xabu8 as $ty; 8]; $f([a,b].as_ptr(),n,out.as_mut_ptr());
                let k = n % <$ty>::BITS;
                let left = if k == 0 { a } else { (a << k) | (b >> (<$ty>::BITS-k)) };
                let right = if k == 0 { b } else { (a << (<$ty>::BITS-k)) | (b >> k) };
                assert_eq!(out, [a.rotate_left(n),a.rotate_right(n),a.wrapping_shl(n),a.wrapping_shr(n),
                    (a as $signed).wrapping_shr(n) as $ty,left,right,0xabu8 as $ty],
                    "{} a={a:#x} n={n}",stringify!($ty));
            }
        }
    }}; }
    check!(s8,u8,i8); check!(s16,u16,i16); check!(s32,u32,i32);
    check!(s64,u64,i64); check!(s128,u128,i128); check!(ssize,usize,isize);
} }
"#;

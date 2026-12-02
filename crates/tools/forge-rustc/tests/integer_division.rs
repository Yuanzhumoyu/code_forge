//! LLVM 编译驱动核对 Rust 除法，整数通过指针交换以独立验证数值语义。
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
fn rust_division_matches_llvm_at_o0_and_o2() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    for opt in [0, 2] {
        let dir = root.join(format!("target/rust-integer-division/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("division.rs");
        let object = dir.join("division.obj");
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
macro_rules! operation { ($f:ident, $t:ty) => {
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn $f(a: *const $t, b: *const $t, out: *mut $t) { unsafe {
        let (a,b) = (*a,*b);
        // 源语言零除仍由 MIR 控制流处理；总 IR 契约不允许删除 Rust 的检查。
        if b == 0 { out.write(17); out.add(1).write(19); return; }
        out.write(a.wrapping_div(b)); out.add(1).write(a.wrapping_rem(b));
    } }
}; }
operation!(u8_div,u8); operation!(u16_div,u16); operation!(u32_div,u32);
operation!(u64_div,u64); operation!(u128_div,u128); operation!(usize_div,usize);
operation!(i8_div,i8); operation!(i16_div,i16); operation!(i32_div,i32);
operation!(i64_div,i64); operation!(i128_div,i128); operation!(isize_div,isize);
#[unsafe(no_mangle)]
pub unsafe extern "C" fn powers(a: *const u128, out: *mut u128) { unsafe {
    out.write(*a / (1u128 << 65)); out.add(1).write(*a % (1u128 << 65));
} }
// 内存布局是 ScalarPair 不代表返回能放进两个寄存器。跨 LLVM 验证 FnAbi，
// 同时保留直接调用与函数指针调用，防止调用两侧采用同一种错误规则而自洽。
#[unsafe(no_mangle)]
pub fn forge_pair(a: i128, b: i128) -> (i128, bool) { (a ^ b, a < b) }
unsafe extern "Rust" { fn llvm_pair(a: i128, b: i128) -> (i128, bool); }
#[unsafe(no_mangle)]
pub fn forge_from_llvm(a: i128, b: i128) -> (i128, bool) { unsafe { llvm_pair(a,b) } }
#[unsafe(no_mangle)]
pub fn forge_apply(f: fn(i128,i128)->(i128,bool), a: i128, b: i128) -> (i128, bool) { f(a,b) }
"#;

const DRIVER: &str = r#"
unsafe extern "C" {
    fn u8_div(a:*const u8,b:*const u8,out:*mut u8); fn i8_div(a:*const i8,b:*const i8,out:*mut i8);
    fn u16_div(a:*const u16,b:*const u16,out:*mut u16); fn i16_div(a:*const i16,b:*const i16,out:*mut i16);
    fn u32_div(a:*const u32,b:*const u32,out:*mut u32); fn i32_div(a:*const i32,b:*const i32,out:*mut i32);
    fn u64_div(a:*const u64,b:*const u64,out:*mut u64); fn i64_div(a:*const i64,b:*const i64,out:*mut i64);
    fn u128_div(a:*const u128,b:*const u128,out:*mut u128); fn i128_div(a:*const i128,b:*const i128,out:*mut i128);
    fn usize_div(a:*const usize,b:*const usize,out:*mut usize); fn isize_div(a:*const isize,b:*const isize,out:*mut isize);
    fn powers(a:*const u128,out:*mut u128);
}
unsafe extern "Rust" {
    fn forge_pair(a:i128,b:i128)->(i128,bool);
    fn forge_from_llvm(a:i128,b:i128)->(i128,bool);
    fn forge_apply(f:fn(i128,i128)->(i128,bool),a:i128,b:i128)->(i128,bool);
}
#[unsafe(no_mangle)]
pub fn llvm_pair(a:i128,b:i128)->(i128,bool) { (a ^ b, a < b) }
fn main() { unsafe {
    macro_rules! check { ($f:ident,$t:ty) => {{
        let values: [$t;7] = [0,1,3,<$t>::MIN,<$t>::MAX,(-1i128) as $t,0xa35cf0719b2468ed0123456789abcdefu128 as $t];
        for a in values { for b in values {
            let mut out = [41 as $t;3];
            $f(&a,&b,out.as_mut_ptr());
            let (q,r) = if b==0 { (17,19) } else { (a.wrapping_div(b),a.wrapping_rem(b)) };
            assert_eq!(out,[q,r,41],"{} {a}/{b}",stringify!($t));
        } }
    }}; }
    check!(u8_div,u8); check!(u16_div,u16); check!(u32_div,u32); check!(u64_div,u64);
    check!(u128_div,u128); check!(usize_div,usize);
    check!(i8_div,i8); check!(i16_div,i16); check!(i32_div,i32); check!(i64_div,i64);
    check!(i128_div,i128); check!(isize_div,isize);
    for a in [0,1,u128::MAX,1u128 << 127] {
        let mut out = [41u128;3]; powers(&a,out.as_mut_ptr());
        assert_eq!(out,[a/(1u128<<65),a%(1u128<<65),41]);
    }
    for a in [0,1,i128::MIN,i128::MAX,0x13572468abcdef0123456789abcdef01] {
        for b in [0,-1,i128::MIN,i128::MAX] {
            let expected = llvm_pair(a,b);
            assert_eq!(forge_pair(a,b),expected,"Forge direct");
            let indirect: unsafe fn(i128,i128)->(i128,bool) = core::hint::black_box(forge_pair);
            assert_eq!(indirect(a,b),expected,"Forge indirect");
            assert_eq!(forge_from_llvm(a,b),expected,"LLVM direct");
            assert_eq!(forge_apply(core::hint::black_box(llvm_pair),a,b),expected,"LLVM indirect");
        }
    }
} }
"#;

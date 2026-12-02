//! LLVM 驱动检查 Forge 常量存储；外部只使用 C 指针/标量，避免双方共享 ABI 缺陷。
#![cfg(all(windows, target_arch = "x86_64"))]
use std::path::Path;
use std::process::Command;

fn checked(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn aggregate_constants_preserve_bytes_pointers_and_argument_ownership() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    for opt in [0, 2] {
        let dir = root.join(format!("target/constant-values/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("values.rs");
        std::fs::write(&source, SOURCE).unwrap();
        let obj = dir.join("values.obj");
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
                .arg(format!("--emit=obj={}", obj.display()))
                .arg(source),
        );
        let driver = dir.join("driver.rs");
        std::fs::write(&driver, DRIVER).unwrap();
        let exe = dir.join("driver.exe");
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .args(["--edition=2024", "-C", "opt-level=2", "-C"])
                .arg(format!("link-arg={}", obj.display()))
                .arg(driver)
                .arg("-o")
                .arg(&exe),
        );
        checked(&mut Command::new(exe));
    }
}

const SOURCE: &str = r#"
#![no_std]
#[derive(Clone, Copy)] #[repr(C, packed)]
pub struct Odd { a: [u8; 3], b: [u8; 6] }
const ODD: Odd = Odd { a: [0x91, 0x82, 0x73], b: [4, 5, 6, 7, 8, 9] };
#[unsafe(no_mangle)] pub unsafe extern "C" fn write_odd(p: *mut Odd) { unsafe { *p = ODD; } }
#[unsafe(no_mangle)] pub unsafe extern "C" fn write_small(p: *mut [u8; 3]) { unsafe { *p = ODD.a; } }
#[unsafe(no_mangle)] pub unsafe extern "C" fn repeat_odd(p: *mut [Odd; 3]) { unsafe { *p = [ODD; 3]; } }
#[inline(never)] fn consume(mut a: [u8; 41], b: [u8; 41], c: [u8; 41]) -> u32 {
    a[0] = a[0].wrapping_add(1);
    a[0] as u32 + 3 * a[40] as u32 + 5 * b[0] as u32 + 7 * b[40] as u32
        + 11 * c[0] as u32 + 13 * c[40] as u32
}
#[unsafe(no_mangle)] pub extern "C" fn multiple_args() -> u32 { consume([17; 41], [29; 41], [43; 41]) }
static BYTES: [u8; 4] = [31, 47, 83, 97];
fn callback(x: u32) -> u32 { x + 19 }
#[derive(Clone, Copy)] #[repr(C)] pub struct Refs { data: &'static [u8], f: fn(u32)->u32, opt: Option<&'static u8> }
const REFS: Refs = Refs { data: &BYTES, f: callback, opt: Some(&BYTES[2]) };
#[inline(never)] fn consume_refs(r: Refs) -> u32 {
    (r.f)(r.data[1] as u32) + *r.opt.unwrap() as u32
}
#[unsafe(no_mangle)] pub extern "C" fn reference_args() -> u32 { consume_refs(REFS) }
#[unsafe(no_mangle)] pub unsafe extern "C" fn write_refs(p: *mut Refs) { unsafe { *p = REFS; } }
#[inline(never)] fn consume_option(r: Option<&u8>) -> u8 { *r.unwrap() }
#[unsafe(no_mangle)] pub extern "C" fn niche_arg() -> u8 { consume_option(Some(&BYTES[2])) }
#[inline(never)] fn consume_small(value: Option<u8>) -> u8 { value.unwrap() }
#[unsafe(no_mangle)] pub extern "C" fn small_arg() -> u8 { consume_small(Some(193)) }
#[unsafe(no_mangle)] pub extern "C" fn repeated_refs() -> u32 {
    let refs = [REFS; 3]; consume_refs(refs[2]) + consume_refs(refs[0])
}
"#;

const DRIVER: &str = r#"
#[repr(C)] struct Refs { data: *const u8, len: usize, f: usize, opt: *const u8 }
unsafe extern "C" {
    fn write_odd(p: *mut u8); fn write_small(p: *mut u8); fn repeat_odd(p: *mut u8);
    fn multiple_args() -> u32; fn reference_args() -> u32; fn niche_arg() -> u8; fn write_refs(p: *mut Refs);
    fn small_arg() -> u8; fn repeated_refs() -> u32;
}
fn main() { unsafe {
    let odd = [0x91, 0x82, 0x73, 4, 5, 6, 7, 8, 9];
    for (size, f) in [(3, write_small as unsafe extern "C" fn(*mut u8)), (9, write_odd), (27, repeat_odd)] {
        let mut buffer = [0xa7; 64]; let mut expected = buffer;
        for i in 0..size { expected[17 + i] = odd[i % odd.len()]; }
        f(buffer.as_mut_ptr().add(17)); assert_eq!(buffer, expected);
    }
    assert_eq!(multiple_args(), 1 + 4*17 + 12*29 + 24*43);
    assert_eq!(reference_args(), 47 + 19 + 83); assert_eq!(niche_arg(), 83);
    assert_eq!(small_arg(), 193); assert_eq!(repeated_refs(), 2 * (47 + 19 + 83));
    let mut r = Refs { data: core::ptr::null(), len: 0, f: 0, opt: core::ptr::null() };
    write_refs(&mut r); assert_eq!(r.len, 4); assert_ne!(r.f, 0);
    assert_eq!(core::slice::from_raw_parts(r.data, r.len), &[31,47,83,97]);
    assert_eq!(r.opt, r.data.add(2));
} }
"#;

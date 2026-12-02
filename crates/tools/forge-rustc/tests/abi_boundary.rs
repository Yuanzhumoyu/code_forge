//! 独立 LLVM 边界真值：调用双方使用不同后端，避免错误的自编自调相互抵消。
//! 当前执行驱动使用 Windows DLL；测试程序不依赖指针宽度或物理寄存器编号。
#![cfg(windows)]

use std::path::Path;
use std::process::Command;

const LIBRARY: &str = r#"
#![feature(unboxed_closures, fn_traits, repr_simd)]
#[repr(simd)]
#[derive(Clone, Copy)]
pub struct Bytes(pub [u8; 32]);
#[repr(simd)]
#[derive(Clone, Copy)]
pub struct Words(pub [u16; 16]);
// 两种旧固定目录以外的 SIMD 形状；函数内驻留顺序不同仍须正确跨边界。
#[inline(never)]
pub fn vector_mix(a: Bytes, b: Words) -> Bytes {
    let mut bytes: [u8; 32] = unsafe { core::mem::transmute(a) };
    let words: [u16; 16] = unsafe { core::mem::transmute(b) };
    bytes[0] = bytes[0].wrapping_add(words[0] as u8);
    bytes[31] = bytes[31].wrapping_add(words[15] as u8);
    Bytes(bytes)
}
#[inline(never)]
pub fn vector_words(a: Words) -> Words { a }
#[inline(never)]
pub extern "rust-call" fn spread(args: (&mut u32, u8, (), u64, String)) -> u64 {
    *args.0 += args.1 as u32;
    args.3 + args.4.len() as u64 + *args.0 as u64
}
#[inline(never)]
pub extern "rust-call" fn empty(_: ()) -> u32 { 14 }
#[inline(never)]
pub fn run_mut(f: &mut dyn FnMut(u32, String) -> u64) -> u64 {
    f(7, String::from("boundary"))
}
#[inline(never)]
pub fn run_once(f: Box<dyn FnOnce(u32, String) -> u64>) -> u64 {
    f(9, String::from("owned"))
}
#[inline(never)]
pub fn pair(a: (f32, u16), b: bool, c: i8) -> (f32, bool) {
    (a.0 + 1.0, b && a.1 == 7 && c == -3)
}
#[inline(never)]
pub fn wide(a: u128, b: i128) -> u128 { a ^ (b as u128) }
#[inline(never)]
pub fn aggregate(mut a: [u32; 7]) -> [u32; 7] { a[6] += a[0]; a }
// 与 Windows 默认约定不同；覆盖整数／浮点独立计数与超出寄存器池后的栈参数。
#[inline(never)]
pub extern "sysv64" fn explicit(a: u64, b: f64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64) -> f64 {
    b + (a + c * 2 + d * 3 + e * 4 + f * 5 + g * 6 + h * 7) as f64
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Mixed { pub integer: u64, pub float: f64 }
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Tiny { pub a: u16, pub b: u16, pub c: u16 }
// 混合 Cast 前缀及单载体短整数；参数和返回均跨 LLVM / Forge 边界。
#[inline(never)]
pub extern "sysv64" fn mixed(mut a: Mixed, b: Tiny) -> Mixed {
    a.integer += (b.a as u64) + 3 * (b.c as u64);
    a.float += b.b as f64;
    a
}
#[inline(never)]
pub extern "sysv64" fn tiny(mut a: Tiny) -> Tiny {
    a.c = a.c.wrapping_add(a.a).wrapping_add(a.b);
    a
}
// 整数组遇到整数寄存器压力时完整回退，后续标量使用尚可用的槽。
#[inline(never)]
pub extern "sysv64" fn pressure(a: u64, b: u64, c: u64, d: u64, e: u64, pair: [u64; 2], after: u64) -> u64 {
    a + b * 2 + c * 3 + d * 4 + e * 5 + pair[0] * 6 + pair[1] * 7 + after * 8
}
#[inline(never)]
#[track_caller]
pub fn location() -> &'static std::panic::Location<'static> {
    std::panic::Location::caller()
}
"#;

const CALLER: &str = r#"
#![feature(unboxed_closures, fn_traits)]
// 失败以源行号退出，避免 ABI 测试又依赖尚未覆盖的 panic 格式化边界。
macro_rules! assert_eq { ($left:expr, $right:expr) => {
    if $left != $right { std::process::exit(line!() as i32); }
}; }
#[inline(never)]
#[track_caller]
fn forward() -> &'static std::panic::Location<'static> { boundary::location() }
fn main() {
    let mut bytes = [0u8; 32];
    let mut words = [0u16; 16];
    for i in 0..32 { bytes[i] = (i * 7 + 3) as u8; }
    for i in 0..16 { words[i] = (i * 17 + 259) as u16; }
    let vector_words: fn(boundary::Words) -> boundary::Words = std::hint::black_box(boundary::vector_words);
    let words = vector_words(boundary::Words(std::hint::black_box(words)));
    let vector_mix: fn(boundary::Bytes, boundary::Words) -> boundary::Bytes = std::hint::black_box(boundary::vector_mix);
    let actual: [u8; 32] = unsafe { core::mem::transmute(vector_mix(boundary::Bytes(bytes), words)) };
    bytes[0] = bytes[0].wrapping_add(3);
    bytes[31] = bytes[31].wrapping_add(2);
    for i in 0..32 { assert_eq!(actual[i], bytes[i]); }
    let actual: [u16; 16] = unsafe { core::mem::transmute(words) };
    for i in 0..16 { assert_eq!(actual[i], (i * 17 + 259) as u16); }
    let mut state = std::hint::black_box(11);
    assert_eq!(boundary::spread((&mut state, 3, (), 20, String::from("abcde"))), 39);
    let empty: extern "rust-call" fn(()) -> u32 = std::hint::black_box(boundary::empty);
    assert_eq!(empty(()), 14);
    let seed = std::hint::black_box(17u64);
    let mut closure = |n: u32, s: String| { state += n; seed + state as u64 + s.len() as u64 };
    assert_eq!(boundary::run_mut(&mut closure), 46);
    assert_eq!(state, 21);
    let owned = String::from("capture");
    assert_eq!(boundary::run_once(Box::new(move |n, s| seed + owned.len() as u64 + n as u64 + s.len() as u64)), 38);
    let pair: fn((f32, u16), bool, i8) -> (f32, bool) = std::hint::black_box(boundary::pair);
    assert_eq!(pair((1.25, 7), true, -3), (2.25, true));
    assert_eq!(pair((2.5, 4), false, -1), (3.5, false));
    let wide = std::hint::black_box((37u128 << 100) | 19);
    assert_eq!(boundary::wide(wide, -13), wide ^ (-13i128 as u128));
    let actual = boundary::aggregate([2, 3, 5, 7, 11, 13, 17]);
    let expected = [2, 3, 5, 7, 11, 13, 19];
    for i in 0..7 { assert_eq!(actual[i], expected[i]); }
    assert_eq!(boundary::explicit(1, 0.5, 2, 3, 4, 5, 6, 7), 140.5);
    let explicit: extern "sysv64" fn(u64, f64, u64, u64, u64, u64, u64, u64) -> f64 = std::hint::black_box(boundary::explicit);
    assert_eq!(explicit(2, 1.5, 3, 4, 5, 6, 7, 8), 169.5);
    let small = boundary::Tiny { a: 0x1234, b: 7, c: 0x5678 };
    let actual = boundary::tiny(small);
    assert_eq!(actual.a, small.a);
    assert_eq!(actual.b, small.b);
    assert_eq!(actual.c, small.c.wrapping_add(small.a).wrapping_add(small.b));
    let tiny: extern "sysv64" fn(boundary::Tiny) -> boundary::Tiny = std::hint::black_box(boundary::tiny);
    let actual = tiny(small);
    assert_eq!(actual.c, small.c.wrapping_add(small.a).wrapping_add(small.b));
    let input = boundary::Mixed { integer: 0x123456789abcdef0, float: -0.25 };
    let actual = boundary::mixed(input, small);
    assert_eq!(actual.integer, input.integer + small.a as u64 + 3 * small.c as u64);
    assert_eq!(actual.float, 6.75);
    let mixed: extern "sysv64" fn(boundary::Mixed, boundary::Tiny) -> boundary::Mixed = std::hint::black_box(boundary::mixed);
    let actual = mixed(input, small);
    assert_eq!(actual.integer, input.integer + small.a as u64 + 3 * small.c as u64);
    assert_eq!(actual.float, 6.75);
    assert_eq!(boundary::pressure(1, 2, 3, 4, 5, [6, 7], 8), 204);
    let pressure: extern "sysv64" fn(u64, u64, u64, u64, u64, [u64; 2], u64) -> u64 = std::hint::black_box(boundary::pressure);
    assert_eq!(pressure(2, 3, 4, 5, 6, [7, 8], 9), 240);
    // 同行宏是源位置真值；跨 track_caller 链必须保留调用者的文件、行和列。
    let line = line!(); let location = forward();
    assert_eq!(location.line(), line);
    assert_eq!(location.column(), 40);
    let actual = location.file().as_bytes();
    let expected = file!().as_bytes();
    assert_eq!(actual.len(), expected.len());
    for i in 0..actual.len() { assert_eq!(actual[i], expected[i]); }
}
"#;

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
fn undeclared_conventions_fail_for_definition_direct_and_indirect_calls() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let dir = root.join("target/abi-boundary/unmapped");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, body) in [
        (
            "definition",
            "pub extern \"vectorcall\" fn f(a: i32) -> i32 { a + 1 }",
        ),
        (
            "direct",
            "unsafe extern \"vectorcall\" { fn f(a: i32) -> i32; } pub unsafe fn invoke(a: i32) -> i32 { unsafe { f(a) } }",
        ),
        (
            "indirect",
            "pub fn invoke(f: extern \"vectorcall\" fn(i32) -> i32, a: i32) -> i32 { f(a) }",
        ),
    ] {
        let source = dir.join(format!("{name}.rs"));
        std::fs::write(
            &source,
            format!("#![no_std]\n#![feature(abi_vectorcall)]\n{body}"),
        )
        .unwrap();
        let out = Command::new("rustc")
            .current_dir(&dir)
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "--emit=obj",
                "-Cpanic=abort",
            ])
            .arg(format!(
                "-Zcodegen-backend={}",
                root.join("target/debug/forge_rustc.dll").display()
            ))
            .arg(&source)
            .arg("-o")
            .arg(dir.join(format!("{name}.obj")))
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success()
                && stderr.contains("[cap:CALL_CONV]")
                && stderr.contains("vectorcall"),
            "{name}: {stderr}"
        );
    }
}

#[test]
fn rust_abi_matches_llvm_in_both_directions() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let backend = format!(
        "-Zcodegen-backend={}",
        root.join("target/debug/forge_rustc.dll").display()
    );
    for forge_library in [false, true] {
        for opt in [0, 2] {
            let dir = root.join(format!("target/abi-boundary/lib-{forge_library}-o{opt}"));
            std::fs::create_dir_all(&dir).unwrap();
            let library = dir.join("boundary.rs");
            let caller = dir.join("caller.rs");
            let rlib = dir.join("libboundary.rlib");
            let exe = dir.join("caller.exe");
            std::fs::write(&library, LIBRARY).unwrap();
            std::fs::write(&caller, CALLER).unwrap();
            let options = ["--edition=2024", "-Cpanic=abort", "-Ccodegen-units=1"];
            let mut lib = Command::new("rustc");
            lib.current_dir(&dir)
                .args(options)
                .arg(format!("-Copt-level={opt}"))
                .args(["--crate-type=rlib", "--crate-name=boundary"]);
            if forge_library {
                lib.arg(&backend);
            }
            checked(lib.arg(&library).arg("-o").arg(&rlib));
            let mut main = Command::new("rustc");
            main.current_dir(&dir)
                .args(options)
                .arg(format!("-Copt-level={opt}"))
                .arg("--extern")
                .arg(format!("boundary={}", rlib.display()));
            if !forge_library {
                main.arg(&backend);
            }
            checked(main.arg(&caller).arg("-o").arg(&exe));
            checked(&mut Command::new(exe));
        }
    }
}

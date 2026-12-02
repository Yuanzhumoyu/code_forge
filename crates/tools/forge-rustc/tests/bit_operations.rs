//! LLVM 驱动验证 Rust 位操作签名；宽值通过指针交换，避免共用宽整数调用约定掩盖错误。
//! 此处为宿主执行；8/16/32 位计算肢和大小端另由 codegen 模型覆盖。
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
fn rust_bit_operations_match_llvm_at_o0_and_o2() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    for opt in [0, 2] {
        let dir = root.join(format!("target/rust-bit-operations/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("operations.rs");
        let object = dir.join("operations.obj");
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
macro_rules! operations { ($name:ident, $ty:ty) => {
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn $name(src: *const $ty, counts: *mut u32, reversed: *mut $ty) { unsafe {
        let x = *src;
        counts.write(x.leading_zeros());
        counts.add(1).write(x.trailing_zeros());
        counts.add(2).write(x.count_ones());
        reversed.write(x.reverse_bits());
        reversed.add(1).write(x.swap_bytes());
    } }
}; }
operations!(bits8, u8); operations!(bits16, u16); operations!(bits32, u32);
operations!(bits64, u64); operations!(bits128, u128); operations!(bits_size, usize);
"#;

const DRIVER: &str = r#"
unsafe extern "C" {
    fn bits8(src: *const u8, counts: *mut u32, reversed: *mut u8);
    fn bits16(src: *const u16, counts: *mut u32, reversed: *mut u16);
    fn bits32(src: *const u32, counts: *mut u32, reversed: *mut u32);
    fn bits64(src: *const u64, counts: *mut u32, reversed: *mut u64);
    fn bits128(src: *const u128, counts: *mut u32, reversed: *mut u128);
    fn bits_size(src: *const usize, counts: *mut u32, reversed: *mut usize);
}
fn main() { unsafe {
    macro_rules! check { ($f:ident, $ty:ty) => {{
        let mut inputs: Vec<$ty> = vec![0, <$ty>::MAX, 0xa35cf0719b2468ed0123456789abcdefu128 as $ty];
        for bit in 0..<$ty>::BITS { inputs.push((1 as $ty) << bit); }
        for x in inputs {
            let mut counts = [0xababababu32; 4];
            let mut reversed = [0xabu8 as $ty; 3];
            $f(&x, counts.as_mut_ptr(), reversed.as_mut_ptr());
            assert_eq!(counts, [x.leading_zeros(), x.trailing_zeros(), x.count_ones(), 0xabababab],
                "{} counts {x:#x}", stringify!($ty));
            assert_eq!(reversed, [x.reverse_bits(), x.swap_bytes(), 0xabu8 as $ty],
                "{} reversed {x:#x}", stringify!($ty));
        }
    }}; }
    check!(bits8, u8); check!(bits16, u16); check!(bits32, u32);
    check!(bits64, u64); check!(bits128, u128); check!(bits_size, usize);
} }
"#;

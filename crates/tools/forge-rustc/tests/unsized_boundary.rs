//! 不定长参数通过独立 LLVM 边界真实执行；文件名和动态库后缀取宿主工具协议。
use std::path::{Path, PathBuf};
use std::process::Command;

const LIBRARY: &str = r#"
#![feature(unsized_fn_params)]
#![allow(internal_features)]
#[inline(never)]
pub fn slice(mut value: [u32]) -> u64 {
    let len = value.len();
    value[len - 1] = value[len - 1].wrapping_add(value[0]);
    value[len - 1] as u64 * 100 + len as u64
}
#[inline(never)]
pub fn forward(value: [u32]) -> u64 { slice(value) }
#[inline(never)]
pub fn text(value: str) -> usize { value.len() }
#[inline(never)]
pub fn zero_sized(value: [()]) -> usize { value.len() }
#[inline(never)]
pub fn identity(value: [u32]) -> usize { value.as_ptr() as usize }
pub trait Read { fn read(&self) -> u64; }
#[repr(C, align(32))]
pub struct Payload { pub value: u64, pub dropped: *mut u32 }
impl Read for Payload {
    #[inline(never)]
    fn read(&self) -> u64 { self.value }
}
impl Drop for Payload {
    #[inline(never)]
    fn drop(&mut self) { unsafe { *self.dropped += 1; } }
}
pub struct Zero;
impl Read for Zero {
    #[inline(never)]
    fn read(&self) -> u64 { 777 }
}
#[inline(never)]
pub fn dynamic(value: dyn Read) -> u64 {
    value.read() + core::mem::size_of_val(&value) as u64 + core::mem::align_of_val(&value) as u64
}
#[repr(C)]
pub struct Tail<T: ?Sized> { pub tag: u16, pub tail: T }
#[repr(C, packed)]
pub struct PackedTail<T: ?Sized> { pub tag: u8, pub tail: core::mem::ManuallyDrop<T> }
#[inline(never)]
pub fn packed(value: PackedTail<[u8]>) -> usize {
    value.tag as usize + value.tail.len() + value.tail[2] as usize + core::mem::size_of_val(&value)
}
#[inline(never)]
pub fn tail(mut value: Tail<[u32]>) -> u64 {
    value.tail[1] += value.tag as u32;
    value.tag as u64 + value.tail.len() as u64 + value.tail[1] as u64
}
#[inline(never)]
pub fn dynamic_tail(value: Tail<dyn Read>) -> u64 {
    let base = &value as *const Tail<dyn Read> as *const u8 as usize;
    let tail = &value.tail as *const dyn Read as *const u8 as usize;
    value.tail.read() + value.tag as u64 + core::mem::size_of_val(&value) as u64
        + core::mem::align_of_val(&value) as u64 + (tail - base) as u64
}
"#;

const CALLER: &str = r#"
#![feature(unsized_fn_params)]
#![allow(internal_features)]
macro_rules! assert_eq { ($left:expr, $right:expr) => {
    if $left != $right { std::process::exit(line!() as i32); }
}; }
fn main() {
    let call: fn([u32]) -> u64 = std::hint::black_box(boundary::slice);
    for values in [[7u32, 11, 19], [0x8000_0001, 9, 0x8000_0002]] {
        let expected = values[2].wrapping_add(values[0]) as u64 * 100 + 3;
        assert_eq!(boundary::slice(*Box::<[u32]>::from(values)), expected);
        assert_eq!(call(*Box::<[u32]>::from(values)), expected);
        assert_eq!(boundary::forward(*Box::<[u32]>::from(values)), expected);
    }
    let call: fn(str) -> usize = std::hint::black_box(boundary::text);
    for text in ["", "metadata", "元数据"] {
        assert_eq!(boundary::text(*text.to_owned().into_boxed_str()), text.len());
        assert_eq!(call(*text.to_owned().into_boxed_str()), text.len());
    }
    assert_eq!(boundary::zero_sized(*Box::<[()]>::from([(); 9])), 9);
    let empty: Box<[u32]> = Vec::new().into_boxed_slice();
    let expected = empty.as_ptr() as usize;
    assert_eq!(boundary::identity(*empty), expected);
    let owned: Box<[u32]> = Box::new([11, 19, 29]);
    let expected = owned.as_ptr() as usize;
    assert_eq!(boundary::identity(*owned), expected);
    let mut dropped = 0u32;
    let call: fn(dyn boundary::Read) -> u64 = std::hint::black_box(boundary::dynamic);
    for indirect in [false, true] {
        let payload: Box<dyn boundary::Read> = Box::new(boundary::Payload { value: 1003, dropped: &mut dropped });
        let actual = if indirect { call(*payload) } else { boundary::dynamic(*payload) };
        assert_eq!(actual, 1067);
        let zero: Box<dyn boundary::Read> = Box::new(boundary::Zero);
        assert_eq!(call(*zero), 778);
    }
    assert_eq!(dropped, 2);
    let packed: Box<boundary::PackedTail<[u8]>> = Box::new(boundary::PackedTail { tag: 7, tail: core::mem::ManuallyDrop::new([3u8, 5, 11]) });
    assert_eq!(boundary::packed(*packed), 25);
    let call: fn(boundary::Tail<[u32]>) -> u64 = std::hint::black_box(boundary::tail);
    for indirect in [false, true] {
        let value: Box<boundary::Tail<[u32]>> = Box::new(boundary::Tail { tag: 17, tail: [7u32, 11, 19] });
        assert_eq!(if indirect { call(*value) } else { boundary::tail(*value) }, 48);
    }
    let call: fn(boundary::Tail<dyn boundary::Read>) -> u64 = std::hint::black_box(boundary::dynamic_tail);
    for indirect in [false, true] {
        let value: Box<boundary::Tail<dyn boundary::Read>> = Box::new(boundary::Tail {
            tag: 17, tail: boundary::Payload { value: 1003, dropped: &mut dropped },
        });
        assert_eq!(if indirect { call(*value) } else { boundary::dynamic_tail(*value) }, 1148);
    }
    assert_eq!(dropped, 4);
}
"#;

fn checked(command: &mut Command, directory: &Path, name: &str) {
    let output = command.output().expect("启动真实 ABI 边界工具");
    std::fs::write(directory.join(format!("{name}.stdout")), &output.stdout).unwrap();
    std::fs::write(directory.join(format!("{name}.stderr")), &output.stderr).unwrap();
    std::fs::write(
        directory.join(format!("{name}.status")),
        output.status.to_string(),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

#[test]
fn unsized_parameters_match_llvm_in_both_directions() {
    let root = root();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = root.join(format!(
        "target/tmp/rustc-unsized/{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let backend = format!(
        "-Zcodegen-backend={}",
        root.join("target/debug")
            .join(format!(
                "{}forge_rustc{}",
                std::env::consts::DLL_PREFIX,
                std::env::consts::DLL_SUFFIX
            ))
            .display(),
    );
    for forge_library in [false, true] {
        for opt in [0, 2] {
            let fixture = directory.join(format!("lib-{forge_library}-o{opt}"));
            std::fs::create_dir(&fixture).unwrap();
            let library = fixture.join("boundary.rs");
            let caller = fixture.join("caller.rs");
            let rlib = fixture.join("libboundary.rlib");
            let executable = fixture.join(format!("caller{}", std::env::consts::EXE_SUFFIX));
            std::fs::write(&library, LIBRARY).unwrap();
            std::fs::write(&caller, CALLER).unwrap();
            let options = ["--edition=2024", "-Cpanic=abort", "-Ccodegen-units=1"];
            let mut lib = Command::new("rustc");
            lib.current_dir(&fixture)
                .args(options)
                .arg(format!("-Copt-level={opt}"))
                .args(["--crate-type=rlib", "--crate-name=boundary"]);
            if forge_library {
                lib.arg(&backend);
            }
            checked(lib.arg(&library).arg("-o").arg(&rlib), &fixture, "library");
            let mut main = Command::new("rustc");
            main.current_dir(&fixture)
                .args(options)
                .arg(format!("-Copt-level={opt}"))
                .arg("--extern")
                .arg(format!("boundary={}", rlib.display()));
            if !forge_library {
                main.arg(&backend);
            }
            checked(
                main.arg(&caller).arg("-o").arg(&executable),
                &fixture,
                "caller",
            );
            checked(&mut Command::new(&executable), &fixture, "execution");
        }
    }
    eprintln!("unsized-boundary: fixture={}", directory.display());
}

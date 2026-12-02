//! 独立 LLVM 驱动只通过 C 标量/指针接口观察 Forge 的胖指针语义。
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
fn pointer_values_and_slice_projections_at_o0_and_o2() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    for opt in [0, 2] {
        let dir = root.join(format!("target/pointer-values/o{opt}"));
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
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pattern(p: *const u16, n: usize) -> u64 {
    let s = unsafe { core::slice::from_raw_parts(p, n) };
    match s { [first, middle @ .., penultimate, last] =>
        (*first as u64) + ((middle.len() as u64) << 16) + ((*penultimate as u64) << 32) + ((*last as u64) << 48), _ => 0 }
}
#[repr(C)] struct Holder<'a> { tag: u64, slice: &'a [u16] }
#[inline(never)] fn nested(h: &Holder<'_>) -> usize {
    match h.slice { [_, middle @ .., _] => middle.len(), _ => 0 }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn field_slice(p: *const u16, n: usize) -> usize {
    nested(&Holder { tag: 91, slice: unsafe { core::slice::from_raw_parts(p, n) } })
}
#[unsafe(no_mangle)]
pub extern "C" fn const_offset() -> u8 {
    const P: *const u8 = unsafe { b"abcd".as_ptr().add(2) }; unsafe { *P }
}
#[unsafe(no_mangle)]
pub extern "C" fn array_slice() -> u32 {
    let a = [11u16, 23, 37, 59, 83]; let [_, ref middle @ .., _] = a;
    let s: &[u16] = middle; (s.len() as u32) * 100 + s[0] as u32
}
#[unsafe(no_mangle)]
pub extern "C" fn const_slice() -> usize { "abcde".as_bytes().len() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn raw_slice(p: *const u16, n: usize) -> usize {
    let raw = core::ptr::slice_from_raw_parts(p, n);
    let wrapped = unsafe { core::ptr::NonNull::new_unchecked(raw as *mut [u16]) };
    let again: *mut [u16] = unsafe { core::mem::transmute(wrapped) };
    unsafe { (&*again).len() }
}
#[unsafe(no_mangle)]
pub extern "C" fn zst_slice() -> usize {
    let a = [(); 9]; let s: &[()] = &a;
    match s { [_, middle @ .., _] => middle.len(), _ => 0 }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mutate_tail(p: *mut u16, n: usize) -> usize {
    let s = unsafe { core::slice::from_raw_parts_mut(p, n) };
    match s { [_, middle @ .., last] => { *last = 211; middle.len() }, _ => 0 }
}
#[repr(C)] struct Tail<T: ?Sized> { tag: u64, values: T }
#[unsafe(no_mangle)]
pub extern "C" fn unsized_tail() -> usize {
    let a = Tail { tag: 123, values: [17u16, 31, 43, 67] };
    let s: &Tail<[u16]> = &a;
    match &s.values { [_, middle @ .., _] => middle.len() * 100 + middle[0] as usize, _ => 0 }
}
trait Left { fn left(&self) -> u32; }
trait Right { fn right(&self) -> u32; }
trait Both: Left + Right {}
struct Number(u32);
impl Left for Number { fn left(&self) -> u32 { self.0 + 3 } }
impl Right for Number { fn right(&self) -> u32 { self.0 + 17 } }
impl Both for Number {}
#[inline(never)] fn upcast(p: &dyn Both) -> u32 { let r: &dyn Right = p; r.right() }
#[unsafe(no_mangle)]
pub extern "C" fn trait_upcast(x: u32) -> u32 { upcast(&Number(x)) }
#[inline(never)] fn auto_only(x: &dyn Send) -> usize { core::mem::size_of_val(x) }
#[unsafe(no_mangle)]
pub extern "C" fn auto_trait() -> usize { auto_only(&Number(53)) }
#[repr(align(32))] struct Aligned(u32);
impl Right for Aligned { fn right(&self) -> u32 { self.0 } }
#[repr(C)] struct DynTail<T: ?Sized> { tag: u8, value: T }
#[inline(never)] fn read_tail(p: &DynTail<dyn Right>) -> usize {
    core::mem::size_of_val(p) * 1000 + core::mem::align_of_val(p) * 10 + p.value.right() as usize
}
#[unsafe(no_mangle)]
pub extern "C" fn aligned_tail() -> usize { read_tail(&DynTail { tag: 9, value: Aligned(71) }) }
"#;

const DRIVER: &str = r#"
unsafe extern "C" {
    fn pattern(p: *const u16, n: usize) -> u64;
    fn field_slice(p: *const u16, n: usize) -> usize;
    fn const_offset() -> u8; fn array_slice() -> u32; fn const_slice() -> usize;
    fn trait_upcast(x: u32) -> u32;
    fn raw_slice(p: *const u16, n: usize) -> usize; fn zst_slice() -> usize;
    fn mutate_tail(p: *mut u16, n: usize) -> usize; fn unsized_tail() -> usize;
    fn auto_trait() -> usize;
    fn aligned_tail() -> usize;
}
fn main() { unsafe {
    let a = [11u16, 23, 37, 59, 83, 101, 131];
    for n in 3..=a.len() {
        let expected = a[0] as u64 + (((n - 3) as u64) << 16) + ((a[n-2] as u64) << 32) + ((a[n-1] as u64) << 48);
        assert_eq!(pattern(a.as_ptr(), n), expected, "slice length {n}");
        assert_eq!(field_slice(a.as_ptr(), n), n - 2);
        assert_eq!(raw_slice(a.as_ptr(), n), n);
    }
    assert_eq!(const_offset(), b'c'); assert_eq!(array_slice(), 323);
    assert_eq!(const_slice(), 5); assert_eq!(trait_upcast(25), 42);
    assert_eq!(zst_slice(), 7); assert_eq!(unsized_tail(), 231); assert_eq!(auto_trait(), 4);
    assert_eq!(aligned_tail(), 64391);
    let mut b = a; assert_eq!(mutate_tail(b.as_mut_ptr(), b.len()), b.len() - 2);
    assert_eq!(&b[..6], &a[..6]); assert_eq!(b[6], 211);
} }
"#;

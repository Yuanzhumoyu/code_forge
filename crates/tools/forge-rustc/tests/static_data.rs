//! 独立 LLVM 调用者读取 Forge 的静态指针图；检查对象重定位和最终只读映射。
#![cfg(all(windows, target_arch = "x86_64"))]
use object_file::{Object, ObjectSection, ObjectSymbol};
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
fn static_pointer_graph_survives_independent_link_at_o0_and_o2() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    for opt in [0, 2] {
        let dir = root.join(format!("target/static-data/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("data.rs");
        std::fs::write(&source, SOURCE).unwrap();
        let object = dir.join("data.obj");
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
                    "codegen-units=4",
                    "-Z",
                    "threads=4",
                ])
                .env("FORGE_CODEGEN_THREADS", "4")
                .args(["-C", &format!("opt-level={opt}")])
                .arg(format!("--emit=obj={}", object.display()))
                .arg(&source),
        );
        let bytes = std::fs::read(&object).unwrap();
        let file = object_file::File::parse(bytes.as_slice()).unwrap();
        for name in ["OFFSET", "CALLBACK", "NESTED", "CYCLE", "OBJECT"] {
            let symbol = file
                .symbols()
                .find(|s| s.name().ok() == Some(name))
                .unwrap();
            let section = file
                .section_by_index(symbol.section_index().unwrap())
                .unwrap();
            assert_eq!(
                section.kind(),
                object_file::SectionKind::ReadOnlyData,
                "{name}"
            );
            assert!(
                section
                    .relocations()
                    .any(|(offset, _)| offset == symbol.address()),
                "{name} has no pointer relocation"
            );
        }
        let zero = file
            .symbols()
            .find(|s| s.name() == Ok("ZERO_STATE"))
            .unwrap();
        let zero_section = file
            .section_by_index(zero.section_index().unwrap())
            .unwrap();
        assert_eq!(
            zero_section.kind(),
            object_file::SectionKind::UninitializedData
        );
        assert!(zero_section.data().unwrap().is_empty());
        assert!(zero_section.align() >= 256);
        assert!(zero_section.size() >= 65536);
        assert!(
            bytes.len() < 65536,
            "zero static must not inflate the object payload"
        );
        // 清零的 provenance 槽仍包含符号引用，必须保留在有初始化内容的数据段。
        let pointer = file
            .symbols()
            .find(|s| s.name() == Ok("MUTABLE_PTR"))
            .unwrap();
        let pointer_section = file
            .section_by_index(pointer.section_index().unwrap())
            .unwrap();
        assert_eq!(pointer_section.kind(), object_file::SectionKind::Data);
        assert!(
            pointer_section
                .relocations()
                .any(|(o, _)| o == pointer.address())
        );
        assert!(
            file.symbols()
                .all(|s| !s.name().unwrap_or_default().contains("$forge_data_root_"))
        );
        let driver = dir.join("driver.rs");
        std::fs::write(&driver, DRIVER).unwrap();
        let exe = dir.join("driver.exe");
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .args(["--edition=2024", "-C", "panic=abort", "-C", "opt-level=2"])
                .arg("-C")
                .arg(format!("link-arg={}", object.display()))
                .arg(&driver)
                .arg("-o")
                .arg(&exe),
        );
        let status = Command::new(exe).status().unwrap();
        assert!(status.success(), "O{opt}: {status}");
    }
}

#[test]
fn weak_and_odr_statics_survive_multicgu_output_and_independent_link() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    for opt in [0, 2] {
        for cgu in [1, 4] {
            let dir = root.join(format!(
                "target/static-data/weak-{}-{nonce}-o{opt}-cgu{cgu}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let source = dir.join("data.rs");
            std::fs::write(&source, r#"
                #![no_std]
                #![feature(linkage)]
                #[linkage = "weak"] #[unsafe(no_mangle)] pub static WEAK_VALUE: u32 = 17;
                #[linkage = "weak_odr"] #[unsafe(no_mangle)] pub static ODR_VALUE: u32 = 23;
                #[linkage = "linkonce_odr"] #[unsafe(no_mangle)] pub static LINKONCE_VALUE: u32 = 31;
            "#).unwrap();
            let object = dir.join("data.obj");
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
                        "-Cpanic=abort",
                        "-Zthreads=4",
                    ])
                    .arg(format!("-Ccodegen-units={cgu}"))
                    .arg(format!("-Copt-level={opt}"))
                    .arg(format!("--emit=obj={}", object.display()))
                    .arg(source),
            );
            let bytes = std::fs::read(&object).unwrap();
            let file = object_file::File::parse(bytes.as_slice()).unwrap();
            for name in ["ODR_VALUE", "LINKONCE_VALUE"] {
                let symbol = file.symbols().find(|s| s.name() == Ok(name)).unwrap();
                assert!(symbol.is_definition() && !symbol.is_weak());
            }
            assert!(
                file.symbols()
                    .any(|s| s.name() == Ok("WEAK_VALUE") && s.is_weak())
            );
            let driver = dir.join("driver.rs");
            std::fs::write(&driver, r#"
                #[cfg(strong)] #[unsafe(no_mangle)] pub static WEAK_VALUE: u32 = 29;
                unsafe extern "C" {
                    #[link_name = "WEAK_VALUE"] static imported: u32;
                    static ODR_VALUE: u32;
                    static LINKONCE_VALUE: u32;
                }
                fn main() {
                    // 独立 LLVM 调用者通过真实静态导入读取，核对普通弱覆盖与 ODR 合并。
                    unsafe {
                        assert_eq!(std::ptr::read_volatile(&raw const imported), if cfg!(strong) { 29 } else { 17 });
                        assert_eq!(std::ptr::read_volatile(&raw const ODR_VALUE), 23);
                        assert_eq!(std::ptr::read_volatile(&raw const LINKONCE_VALUE), 31);
                    }
                }
            "#).unwrap();
            // 复制的对象只含 ODR 定义；普通 WeakAny 的回退实体不能重复作为强定义。
            // 两个不同路径的纯 LLVM WeakAny 对象在 MSVC/LLD 也报同样的回退冲突。
            // 此处分别验证一次弱定义的强覆盖，以及两份 ODR 定义的原生去重。
            let duplicate = dir.join("duplicate.obj");
            let duplicate_source = dir.join("duplicate.rs");
            std::fs::write(&duplicate_source, r#"
                #![no_std]
                #![feature(linkage)]
                #[linkage = "weak_odr"] #[unsafe(no_mangle)] pub static ODR_VALUE: u32 = 23;
                #[linkage = "linkonce_odr"] #[unsafe(no_mangle)] pub static LINKONCE_VALUE: u32 = 31;
            "#).unwrap();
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
                        "-Cpanic=abort",
                        "-Zthreads=4",
                    ])
                    .arg(format!("-Ccodegen-units={cgu}"))
                    .arg(format!("-Copt-level={opt}"))
                    .arg(format!("--emit=obj={}", duplicate.display()))
                    .arg(duplicate_source),
            );
            for strong in [false, true] {
                let exe = dir.join(format!("driver-{strong}.exe"));
                let mut command = Command::new("rustc");
                // 关闭调试输出即可；/PDB:NONE 是文件名参数，会遗留名为 NONE 的文件。
                command
                    .current_dir(&dir)
                    .args(["--edition=2024", "-Cpanic=abort", "-Clink-arg=/DEBUG:NONE"])
                    .arg(format!("-Clink-arg={}", object.display()))
                    .arg(format!("-Clink-arg={}", duplicate.display()))
                    .arg(&driver)
                    .arg("-o")
                    .arg(&exe);
                if strong {
                    command.args(["--cfg", "strong"]);
                }
                checked(&mut command);
                checked(&mut Command::new(exe));
            }
        }
    }
}

const SOURCE: &str = r#"
#![no_std]
#[repr(transparent)] pub struct Ptr(pub *const u8);
unsafe impl Sync for Ptr {}
#[unsafe(no_mangle)] pub static VALUES: [u8; 4] = [11, 29, 73, 97];
#[unsafe(no_mangle)] pub static OFFSET: Ptr = Ptr(unsafe { VALUES.as_ptr().add(2) });
#[unsafe(no_mangle)] pub static BACKWARD: Ptr = Ptr(VALUES.as_ptr().wrapping_sub(1));
#[unsafe(no_mangle)] pub static mut MUTABLE_PTR: Ptr = Ptr(VALUES.as_ptr());
#[repr(C, align(256))] pub struct ZeroState(pub [u8; 65536]);
#[unsafe(no_mangle)] pub static mut ZERO_STATE: ZeroState = ZeroState([0; 65536]);
#[unsafe(no_mangle)] pub extern "C" fn zero_roundtrip() -> u8 {
    unsafe { ZERO_STATE.0[65535] = ZERO_STATE.0[0] + 73; ZERO_STATE.0[65535] }
}
#[unsafe(no_mangle)] pub static DUP_A: [u8; 4] = [11, 29, 73, 97];
#[unsafe(no_mangle)] pub static DUP_B: [u8; 4] = [11, 29, 73, 97];
#[unsafe(no_mangle)] pub static DISTINCT: [Ptr; 2] = [Ptr(DUP_A.as_ptr()), Ptr(DUP_B.as_ptr())];
#[unsafe(no_mangle)] pub static CALLBACK: extern "C" fn(u32) -> u32 = leaf::callback;
mod leaf { pub extern "C" fn callback(x: u32) -> u32 { x + 17 } }
#[unsafe(no_mangle)] pub static NESTED: &[&[u8]] = &[b"alpha", b"beta"];
#[repr(C)] pub struct Node { pub next: &'static Node, pub value: u32 }
#[unsafe(no_mangle)] pub static CYCLE: Node = Node { next: &CYCLE, value: 89 };
pub trait Read: Sync { fn read(&self) -> u32; }
pub struct Number(u32);
impl Read for Number { fn read(&self) -> u32 { self.0 } }
#[unsafe(no_mangle)] pub static OBJECT: &dyn Read = &Number(101);
#[unsafe(no_mangle)] pub extern "C" fn virtual_read() -> u32 { OBJECT.read() }
#[unsafe(no_mangle)] pub extern "C" fn promoted_read(i: usize) -> u8 { let v: &[&[u8]] = &[b"delta", b"echo"]; v[i][0] }
"#;

const DRIVER: &str = r#"
#[repr(C)] struct Node { next: *const Node, value: u32 }
unsafe extern "C" {
    static VALUES: [u8; 4]; static OFFSET: *const u8; static BACKWARD: *const u8;
    static mut MUTABLE_PTR: *const u8; static DISTINCT: [*const u8; 2];
    static CALLBACK: extern "C" fn(u32) -> u32;
    static NESTED: &'static [&'static [u8]]; static CYCLE: Node;
    fn virtual_read() -> u32; fn promoted_read(i: usize) -> u8;
    static mut ZERO_STATE: [u8; 65536]; fn zero_roundtrip() -> u8;
}
#[repr(C)] #[derive(Default)] struct MemoryInfo {
    base: *mut u8, allocation_base: *mut u8, allocation_protect: u32,
    partition: u16, region_size: usize, state: u32, protect: u32, kind: u32,
}
#[link(name="kernel32")] unsafe extern "system" {
    fn VirtualQuery(p: *const u8, out: *mut MemoryInfo, size: usize) -> usize;
}
fn main() { unsafe {
    let zero = core::ptr::addr_of_mut!(ZERO_STATE).cast::<u8>();
    assert_eq!(zero as usize % 256, 0);
    assert_eq!(core::slice::from_raw_parts(zero, 65536), &[0; 65536]);
    assert_eq!(zero_roundtrip(), 73); assert_eq!(*zero.add(65535), 73);
    *zero = 11; assert_eq!(zero_roundtrip(), 84);
    assert_eq!(OFFSET, core::ptr::addr_of!(VALUES).cast::<u8>().add(2));
    assert_eq!(*OFFSET, 73); assert_eq!(CALLBACK(25), 42);
    assert_eq!(BACKWARD.wrapping_add(1), core::ptr::addr_of!(VALUES).cast());
    assert_ne!(DISTINCT[0], DISTINCT[1], "distinct named statics must preserve identity");
    MUTABLE_PTR = OFFSET; assert_eq!(*MUTABLE_PTR, 73);
    assert_eq!(NESTED, &[b"alpha".as_slice(), b"beta".as_slice()]);
    assert_eq!(CYCLE.next, core::ptr::addr_of!(CYCLE)); assert_eq!((*CYCLE.next).value, 89);
    assert_eq!(virtual_read(), 101); assert_eq!(promoted_read(0), b'd'); assert_eq!(promoted_read(1), b'e');
    let mut info = MemoryInfo::default();
    assert_ne!(VirtualQuery(core::ptr::addr_of!(OFFSET).cast(), &mut info, core::mem::size_of::<MemoryInfo>()), 0);
    assert_eq!(info.protect, 2, "relocated pointer must stay PAGE_READONLY");
} }
"#;

//! 两个独立库共享最终链接的运行时；同时检查符号归属，避免仅靠链接器丢弃重复对象而通过。
#![cfg(windows)]

use object_file::{Object, ObjectSymbol};
#[macro_use]
#[path = "../../../../verification/fixtures/allocator_source.rs"]
mod allocator_source;

use std::path::{Path, PathBuf};
use std::process::Command;

const LIB: &str = r#"
#![no_std]
#![feature(thread_local)]
#[thread_local]
static mut COUNT: u64 = 0;
unsafe extern "C" {
    fn __rust_alloc(size: usize, align: usize) -> *mut u8;
    fn __rust_dealloc(p: *mut u8, size: usize, align: usize);
    fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8;
}
#[unsafe(no_mangle)]
pub extern "C" fn ENTRY() -> u64 {
    unsafe {
        let p = __rust_alloc(64, 8);
        if p.is_null() { return 0; }
        let input = 19u64;
        memcpy(p, &input as *const u64 as *const u8, 8);
        let value = *(p as *const u64);
        __rust_dealloc(p, 64, 8);
        COUNT += 1;
        value + COUNT
    }
}
"#;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn compile(dir: &Path, src: &Path, args: &[String]) {
    let dll = root().join("target/debug/forge_rustc.dll");
    assert!(dll.is_file(), "先构建 forge-rustc 后端");
    let out = Command::new("rustc")
        .current_dir(dir)
        .arg(format!("-Zcodegen-backend={}", dll.display()))
        .args(["--edition=2024", "-C", "panic=abort", "-Z", "threads=1"])
        .args(args)
        .arg(src)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn assert_library_has_no_runtime(bytes: &[u8]) {
    let file = object_file::File::parse(bytes).unwrap();
    for name in [
        "__rust_alloc",
        "__rust_dealloc",
        "memcpy",
        "__forge_tls_addr",
        "__forge_tls_process",
        "__forge_tls_thread",
        "__forge_tls_cleanup",
    ] {
        assert!(
            !file
                .symbols()
                .any(|s| s.name() == Ok(name) && s.is_definition()),
            "普通库不应定义进程级运行时符号 {name}"
        );
    }
}

#[test]
fn two_libraries_use_one_final_runtime_for_objects_and_rlibs() {
    let dir = root().join("target/link-runtime");
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["alpha", "beta"] {
        let libdir = dir.join(name);
        std::fs::create_dir_all(&libdir).unwrap();
        let src = libdir.join(format!("{name}.rs"));
        std::fs::write(&src, LIB.replace("ENTRY", &format!("{name}_entry"))).unwrap();
        let obj = libdir.join(format!("{name}.obj"));
        let rlib = libdir.join(format!("lib{name}.rlib"));
        compile(
            &libdir,
            &src,
            &[
                "--crate-type=rlib".into(),
                format!("--emit=obj={},link={}", obj.display(), rlib.display()),
            ],
        );
        assert_library_has_no_runtime(&std::fs::read(&obj).unwrap());
        let bytes = std::fs::read(&rlib).unwrap();
        let archive = object_file::read::archive::ArchiveFile::parse(bytes.as_slice()).unwrap();
        for member in archive.members() {
            let member = member.unwrap();
            assert!(!String::from_utf8_lossy(member.name()).contains("forge_link_runtime"));
            let data = member.data(bytes.as_slice()).unwrap();
            if object_file::File::parse(data).is_ok() {
                assert_library_has_no_runtime(data);
            }
        }
    }
    for (label, objects, links_std, staticlib) in [
        ("objects", true, false, false),
        ("rlibs", false, false, false),
        ("std", false, true, false),
        ("staticlib", false, false, true),
    ] {
        let case = dir.join(label);
        std::fs::create_dir_all(&case).unwrap();
        let src = case.join("caller.rs");
        let imports = if objects {
            "unsafe extern \"C\" { fn alpha_entry() -> u64; fn beta_entry() -> u64; }"
        } else {
            "extern crate alpha; extern crate beta; use alpha::alpha_entry; use beta::beta_entry;"
        };
        let runtime = if links_std { "extern crate std;" } else { "" };
        let allocator_check = if links_std {
            "let boxed = std::boxed::Box::new(core::hint::black_box(42u64)); let ok = ok && *boxed == 42; drop(boxed);"
        } else {
            ""
        };
        let panic_handler = if links_std {
            ""
        } else {
            "#[panic_handler] fn panic(_: &core::panic::PanicInfo) -> ! { unsafe { ExitProcess(101) } }"
        };
        std::fs::write(
            &src,
            format!(
                r#"
#![no_std]
#![no_main]
{imports}
{runtime}
{panic_handler}
unsafe extern "system" {{ fn ExitProcess(code: u32) -> !; }}
#[unsafe(no_mangle)]
pub extern "C" fn mainCRTStartup() -> ! {{
    // 两个库的静态模板键不同，共享进程索引；第二次调用验证各自状态保留。
    let ok = unsafe {{ alpha_entry() == 20 && beta_entry() == 20
        && alpha_entry() == 21 && beta_entry() == 21 }};
    {allocator_check}
    unsafe {{ ExitProcess(if ok {{ 42 }} else {{ 1 }}) }}
}}
"#
            ),
        )
        .unwrap();
        let exe = case.join("caller.exe");
        let artifact = case.join(if staticlib {
            "caller.lib"
        } else {
            "caller.exe"
        });
        let mut args = vec![
            "-o".into(),
            artifact.display().to_string(),
            "-C".into(),
            "save-temps=yes".into(),
            "-C".into(),
            "link-args=/ENTRY:mainCRTStartup /SUBSYSTEM:CONSOLE /DEFAULTLIB:kernel32.lib".into(),
        ];
        if links_std {
            args.extend([
                "-C".into(),
                "target-feature=+crt-static".into(),
                "-C".into(),
                "link-args=/DEFAULTLIB:libucrt.lib /DEFAULTLIB:libvcruntime.lib".into(),
            ]);
        } else {
            args.extend(["-C".into(), "link-args=/DEFAULTLIB:vcruntime.lib".into()]);
        }
        if staticlib {
            args.push("--crate-type=staticlib".into());
        }
        for name in ["alpha", "beta"] {
            if objects {
                args.extend([
                    "-C".into(),
                    format!(
                        "link-arg={}",
                        dir.join(name).join(format!("{name}.obj")).display()
                    ),
                ]);
            } else {
                args.extend([
                    "--extern".into(),
                    format!(
                        "{name}={}",
                        dir.join(name).join(format!("lib{name}.rlib")).display()
                    ),
                ]);
            }
        }
        compile(&case, &src, &args);
        if staticlib {
            let bytes = std::fs::read(&artifact).unwrap();
            let archive = object_file::read::archive::ArchiveFile::parse(bytes.as_slice()).unwrap();
            assert_eq!(
                archive
                    .members()
                    .filter(|m| String::from_utf8_lossy(m.as_ref().unwrap().name())
                        .contains("forge_link_runtime"))
                    .count(),
                1
            );
            // 由 LLVM 驱动独立链接交付的静态库，不能读取 Forge 遗留的独立运行时对象。
            let driver = case.join("driver.rs");
            // no_core 避免驱动 crate 再要求定义 panic handler；库已提供 panic 与 core。
            // LLVM 的 core 对象仍有 CRT 标记引用，由静态 CRT 提供，不能伪造 _fltused。
            std::fs::write(&driver, "#![feature(no_core)]\n#![no_core]\n#![no_main]\n").unwrap();
            let out = Command::new("rustc").current_dir(&case)
                .args(["--edition=2024", "-C", "panic=abort"])
                .arg(&driver).arg("-o").arg(&exe)
                .args(["-C", &format!("link-arg={}", artifact.display()), "-C",
                    "link-args=/ENTRY:mainCRTStartup /SUBSYSTEM:CONSOLE /DEFAULTLIB:kernel32.lib /DEFAULTLIB:libcmt.lib /DEFAULTLIB:libvcruntime.lib /DEFAULTLIB:libucrt.lib"])
                .output().unwrap();
            assert!(
                out.status.success(),
                "LLVM staticlib link: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        assert_eq!(Command::new(&exe).status().unwrap().code(), Some(42));
        let runtime = std::fs::read(case.join("forge_link_runtime.o")).unwrap();
        let runtime = object_file::File::parse(runtime.as_slice()).unwrap();
        for name in [
            "__rust_alloc",
            "__forge_tls_addr",
            "__forge_tls_process",
            "__forge_tls_thread",
            "__forge_tls_cleanup",
        ] {
            assert_eq!(
                runtime
                    .symbols()
                    .filter(|s| s.name() == Ok(name) && s.is_definition())
                    .count(),
                1
            );
        }
        assert_eq!(
            runtime
                .symbols()
                .filter(|s| s.name() == Ok("memcpy") && s.is_definition())
                .count(),
            usize::from(!links_std)
        );
    }
}

#[test]
fn user_global_allocator_controls_allocations() {
    let dir = root().join("target/link-runtime-user-allocator");
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("caller.rs");
    // 返回地址必须来自用户堆，计数必须反映真实分配与释放；只读回 Box 内容不能证明
    // 后端尊重了用户的分配器（替换成系统分配器也能得到相同内容）。
    std::fs::write(
        &src,
        concat!("#![no_std]\n#![no_main]\n", allocator_source!(r#"use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicUsize, Ordering};
static HEAP: fixture_arena::Arena<256> = fixture_arena::Arena::new(0);
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static DEALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
struct User;
unsafe impl GlobalAlloc for User {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { HEAP.alloc(layout) };
        if !pointer.is_null() { ALLOCATIONS.fetch_add(1, Ordering::Relaxed); }
        pointer
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { HEAP.dealloc(pointer, layout) };
        DEALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    }
}
#[global_allocator]
static ALLOCATOR: User = User;
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { unsafe { ExitProcess(101) } }
unsafe extern "system" { fn ExitProcess(code: u32) -> !; }
#[unsafe(no_mangle)]
pub extern "C" fn mainCRTStartup() -> ! {
    let value = alloc::boxed::Box::new(42u64);
    let base = HEAP.base_ptr();
    let expected = unsafe { base.add(base.align_offset(core::mem::align_of::<u64>())).cast::<u64>() };
    let ok = (&*value as *const u64) == expected && *value == 42;
    drop(value);
    let ok = ok && (ALLOCATIONS.load(Ordering::Relaxed) == 1 && DEALLOCATIONS.load(Ordering::Relaxed) == 1);
    unsafe { ExitProcess(if ok { 42 } else { 1 }) }
}
"#)),
    )
    .unwrap();
    let exe = dir.join("caller.exe");
    compile(&dir, &src, &[
        "-o".into(), exe.display().to_string(), "-C".into(),
        "link-args=/ENTRY:mainCRTStartup /SUBSYSTEM:CONSOLE /DEFAULTLIB:kernel32.lib /DEFAULTLIB:vcruntime.lib".into(),
    ]);
    assert_eq!(Command::new(&exe).status().unwrap().code(), Some(42));
}

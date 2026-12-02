//! 普通 Rust 入口必须经过 start/Termination；库与 no_main 的同名函数不能产生入口。
#![cfg(all(windows, target_arch = "x86_64"))]
use object_file::{Object, ObjectSymbol};
use std::path::Path;
use std::process::{Command, Output};

fn checked(command: &mut Command) -> Output {
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{command:?}: {}\n{}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

#[test]
fn rust_entry_initializes_arguments_and_returns_termination_status() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    for opt in [0, 2] {
        let dir = root.join(format!("target/entry/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("program.rs");
        // 独立 LLVM 观察者与 Forge 的 Args::count 核对同一份入口状态。
        let observer = dir.join("observer.rs");
        std::fs::write(
            &observer,
            "pub fn argument_count() -> usize { std::env::args().count() }",
        )
        .unwrap();
        let observer_lib = dir.join("libobserver.rlib");
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .args([
                    "--crate-type=rlib",
                    "--crate-name=observer",
                    "-C",
                    "panic=abort",
                ])
                .arg(&observer)
                .arg("-o")
                .arg(&observer_lib),
        );
        std::fs::write(
            &source,
            r#"
struct Done;
impl std::process::Termination for Done {
    fn report(self) -> std::process::ExitCode { std::process::ExitCode::from(37) }
}
mod nested {
    #[inline(never)] pub fn main() -> u32 { 42 }
}
fn main() -> Done {
    assert_eq!(observer::argument_count(), 3);
    assert_eq!(std::env::args().count(), 3);
    assert_eq!(nested::main(), 42);
    println!("runtime entry reached");
    Done
}
"#,
        )
        .unwrap();
        let exe = dir.join("program.exe");
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .arg(format!(
                    "-Zcodegen-backend={}",
                    root.join("target/debug/forge_rustc.dll").display()
                ))
                .args([
                    "--edition=2024",
                    "-C",
                    "panic=abort",
                    "-C",
                    "codegen-units=4",
                ])
                .args(["-C", &format!("opt-level={opt}")])
                .arg("--extern")
                .arg(format!("observer={}", observer_lib.display()))
                .arg(&source)
                .arg("-o")
                .arg(&exe),
        );
        let out = Command::new(&exe).args(["alpha", "beta"]).output().unwrap();
        assert_eq!(out.status.code(), Some(37), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "runtime entry reached"
        );
    }
}

#[test]
fn libraries_and_no_main_do_not_export_guessed_entries() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let dir = root.join("target/entry/symbols");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, kind, prefix) in [("library", "lib", ""), ("manual", "bin", "#![no_main]")] {
        let source = dir.join(format!("{name}.rs"));
        std::fs::write(
            &source,
            format!(
                r#"{prefix}
#[inline(never)] pub fn main() -> i32 {{ 7 }}
mod nested {{ #[inline(never)] pub fn main() -> i32 {{ 9 }} }}
#[unsafe(no_mangle)] pub extern "C" fn probe() -> i32 {{ main() + nested::main() }}
"#
            ),
        )
        .unwrap();
        let object = dir.join(format!("{name}.obj"));
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .arg(format!(
                    "-Zcodegen-backend={}",
                    root.join("target/debug/forge_rustc.dll").display()
                ))
                .args([
                    "--edition=2024",
                    "--crate-type",
                    kind,
                    "-C",
                    "panic=abort",
                    "-C",
                    "codegen-units=4",
                ])
                .arg(format!("--emit=obj={}", object.display()))
                .arg(source),
        );
        let bytes = std::fs::read(object).unwrap();
        let file = object_file::File::parse(bytes.as_slice()).unwrap();
        assert!(
            !file
                .symbols()
                .any(|s| s.is_definition() && s.name() == Ok("main"))
        );
        assert!(
            file.symbols()
                .any(|s| s.is_definition() && s.name() == Ok("probe"))
        );
    }
}

#[test]
fn generated_entry_rejects_a_user_definition_of_the_platform_symbol() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let dir = root.join("target/entry/conflict");
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("conflict.rs");
    std::fs::write(
        &source,
        r#"
#[unsafe(export_name = "main")]
pub extern "C" fn conflicting_entry() -> i32 { 0 }
fn main() {}
"#,
    )
    .unwrap();
    let out = Command::new("rustc")
        .current_dir(&dir)
        .arg(format!(
            "-Zcodegen-backend={}",
            root.join("target/debug/forge_rustc.dll").display()
        ))
        .args([
            "--edition=2024",
            "-C",
            "panic=abort",
            "-C",
            "codegen-units=4",
            "--emit=obj",
        ])
        .arg(source)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("入口符号 'main' 与用户定义冲突"), "{error}");
}

#[test]
fn reexported_main_gets_a_local_runtime_entry() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let dir = root.join("target/entry/external");
    std::fs::create_dir_all(&dir).unwrap();
    // 主函数来自独立 rlib，当前 crate 只有 re-export；入口仍必须在当前对象定义。
    let library = dir.join("external.rs");
    std::fs::write(
        &library,
        "pub fn main() -> std::process::ExitCode { std::process::ExitCode::from(29) }",
    )
    .unwrap();
    let rlib = dir.join("libexternal.rlib");
    checked(
        Command::new("rustc")
            .current_dir(&dir)
            .args([
                "--crate-type=rlib",
                "--crate-name=external",
                "-C",
                "panic=abort",
            ])
            .arg(library)
            .arg("-o")
            .arg(&rlib),
    );
    let source = dir.join("program.rs");
    std::fs::write(&source, "pub use external::main;").unwrap();
    let exe = dir.join("program.exe");
    checked(
        Command::new("rustc")
            .current_dir(&dir)
            .arg(format!(
                "-Zcodegen-backend={}",
                root.join("target/debug/forge_rustc.dll").display()
            ))
            .args([
                "--edition=2024",
                "-C",
                "panic=abort",
                "-C",
                "codegen-units=4",
            ])
            .arg("--extern")
            .arg(format!("external={}", rlib.display()))
            .arg(source)
            .arg("-o")
            .arg(&exe),
    );
    let out = Command::new(exe).output().unwrap();
    assert_eq!(out.status.code(), Some(29), "{out:?}");
}

#[test]
fn rust_call_arguments_are_expanded_before_abi_packing() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let dir = root.join("target/entry/rust-call");
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("program.exe");
    checked(
        Command::new("rustc")
            .current_dir(&dir)
            .arg(format!(
                "-Zcodegen-backend={}",
                root.join("target/debug/forge_rustc.dll").display()
            ))
            .args(["--edition=2024", "-C", "panic=abort", "-C", "opt-level=0"])
            .arg(root.join("crates/tools/forge-rustc/tests/entry/args_count.rs"))
            .arg("-o")
            .arg(&exe),
    );
    let out = Command::new(exe).args(["alpha", "beta"]).output().unwrap();
    assert_eq!(out.status.code(), Some(3), "{out:?}");
}
